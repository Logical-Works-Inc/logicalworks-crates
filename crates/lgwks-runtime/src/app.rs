//! The app SDK: one builder for routes, effects, approval and grants (#791).
//!
//! An [`App`] reads like an Express or ASP.NET minimal-API app and compiles to
//! ordinary Rust with no macro. Every route and `on` handler is a cell
//! transition on the #790 host: `Fn(&mut S, Input) -> Vec<Effect>`,
//! synchronous, with no await, no lock and no I/O, run on the worker that owns
//! the tenant. Effects are values. After a transition returns, the runner
//! answers the request from the first [`Effect::Reply`]. It serves every
//! other effect through the app's [`Provider`] only when the app was granted
//! the effect's cap, on a bounded pool off the workers, and feeds the answer
//! back as a message to the `on` handler the effect names, through the
//! tenant's own bounded mailbox. An ungranted effect is answered
//! [`EffectResult::Refused`] and never reaches the provider. So is one the pool
//! has no room for, and an answer that cannot be delivered (ADR 0134).
//!
//! A request does not wait for effects. It can be served before those of the requests
//! before it are answered, and its reply goes out before its own have run. So a reply
//! beside a [`Effect::Send`] does not say that it was sent. When the reply must mean
//! that something happened, return an [`Effect::Command`] with no reply beside it, and
//! reply from its `on` handler. A command starts only after the other effects in front
//! of it in the same `Vec` have ended or been refused.
//!
//! [`App::check`] refuses an app before it serves: a name, route or handler
//! count past its ceiling, two routes on one verb and path, or a handler that
//! returns an effect whose cap the app was not granted. [`App::from_plan`]
//! builds an app from a model-written plan through the same check.
//!
//! A request names its tenant in its path, `/t/{tenant}/{rest}`, as on the
//! world's edge. Each tenant owns its own `S`, so no handler can read another
//! tenant's state. `GET /healthz` names no tenant: the edge answers it itself.
//! A path no route has is `404`, and a verb its routes do not take is `405` with
//! the ones they do in `Allow`; neither reads the body nor wakes the tenant.
//!
//! [`App::authenticate`] judges every tenant request at the edge: a refusal is
//! `401` with nothing read or queued, and [`App::route_as`] hands the handler the
//! [`Principal`].
//!
//! [`Effect::Command`] hands a tenant's command to a durable service the host
//! owns, through [`Provider::command`] on a bounded pool of its own, and the
//! request stays open until an `on` handler answers it (ADR 0025).
//!
//! [`App::budget`] gives every tenant a unit allowance per window, spent by each
//! effect the dispatcher serves; one past it is answered
//! [`EffectResult::Refused`] and never served.
//!
//! [`App::observe`] is told of every answer the edge writes, refusals and the
//! probe included, so a host can log, count and time them (ADR 0095).

use core::fmt;
use std::net::TcpListener;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use crate::cap::Cap;
use crate::cell::{COMMAND_CAP, CellError, CellHost, DEFAULT_MAILBOX_BOUND, EffectRunner};
use crate::clock::Clock;
use crate::ecs::MAX_TENANTS;
use crate::gate::GrantSet;
use crate::rt::edge::EdgeStop;
use crate::task::RunStore;

mod answers;
mod auth;
mod budget;
mod check;
mod command;
mod error;
mod limits;
mod observe;
mod pool;
mod routes;
mod serve;
#[cfg(test)]
mod sim_app;
#[cfg(test)]
mod sim_budget;
#[cfg(test)]
mod sim_command;
#[cfg(test)]
mod sim_command_faults;
#[cfg(test)]
mod sim_effects;
#[cfg(test)]
mod sim_effects_order;
#[cfg(test)]
mod sim_observe;
#[cfg(feature = "tls")]
mod tls;
mod transition;

pub use crate::cell::{Effect, EffectResult, OnInput, ReplyTag};
pub use auth::{Principal, RequestHeaders};
pub use budget::BudgetLimits;
pub use command::CommandLimits;
pub use error::AppError;
pub use limits::EdgeLimits;
pub use observe::Answered;
#[cfg(feature = "tls")]
pub use tls::{Tls, TlsRefusal};

use answers::{ANSWER_PATIENCE, Answers};
use auth::Authenticate;
use budget::Ledger;
use error::refused;
use observe::Observing;
use pool::Pool;
use transition::{AppCell, AppRunner, OnEntry, Parking, RouteEntry};

/// A plan may carry at most this many bytes.
const MAX_PLAN_BYTES: usize = 64 * 1_024;

/// An app or a plan holds at most this many routes, and as many `on` handlers.
const MAX_ROUTES: usize = 256;

/// An app name is 1..=64 bytes.
const MAX_NAME_BYTES: usize = 64;

/// A route path is at most this many bytes.
const MAX_PATH_BYTES: usize = 256;

/// The HTTP verb a route answers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Method {
    /// Read the tenant's state. The route answers `HEAD` too: the same status
    /// and headers, with no body.
    GET,
    /// Fold a typed body into it.
    POST,
}

impl Method {
    /// `GET` or `POST` as the request line spells it; `None` for any other verb.
    fn parse(text: &str) -> Option<Self> {
        match text {
            "GET" => Some(Self::GET),
            "POST" => Some(Self::POST),
            _ => None,
        }
    }
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::GET => f.write_str("GET"),
            Self::POST => f.write_str("POST"),
        }
    }
}

/// Serves the effects an app's handlers return: fetch, ask, send, approval and
/// timers.
///
/// The app calls it only for an effect whose cap the app was granted,
/// outside the cell and never for a replayed message. It feeds the answer back
/// to the `on` handler the effect names. `None` is answered
/// [`EffectResult::Unavailable`].
pub trait Provider: Send + Sync + 'static {
    /// Serve `effect` for `tenant`: the answer's bytes, or `None`.
    ///
    /// It runs on the app's effect pool, off every worker, so it may block without
    /// stalling a request. The reply returned beside `effect` does not wait for it
    /// either: the client can hear before this is called, and a process that dies in
    /// between never calls it.
    ///
    /// One tenant's effects run one at a time, in the order its handlers returned them,
    /// and their answers arrive in that order; one refused before it ran is heard of
    /// sooner. Tenants run beside each other, at most as many as [`CommandLimits`] has
    /// threads. A call that waits long therefore holds its tenant's later effects, any
    /// command returned after it, and one thread. A closing host waits for every effect
    /// it has taken.
    ///
    /// A panic is answered [`EffectResult::Unavailable`] and not tried again. An
    /// [`Effect::Command`] never arrives here: it goes to [`Provider::command`].
    fn dispatch(&self, tenant: &str, effect: &Effect) -> Option<Vec<u8>>;

    /// Serve a command for `tenant`, asked for by `principal`, and answer once it
    /// has landed; `None` is answered [`EffectResult::Unavailable`], and so is a panic.
    ///
    /// It runs on the app's command pool, off every worker, so it may block on a
    /// durable write without stalling a tenant. It is called once the other effects
    /// returned in front of the command in its message have ended or been refused, and
    /// beside everything else its tenant has out. The principal comes from the log and
    /// not from the handler, so it cannot be forged. A client that loses its answer
    /// retries, and this can run twice for one act: the body carries an idempotency
    /// key, and this method honours it (ADR 0025).
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_runtime::app::{Effect, Principal, Provider};
    ///
    /// struct Ledger;
    ///
    /// impl Provider for Ledger {
    ///     fn dispatch(&self, _: &str, _: &Effect) -> Option<Vec<u8>> {
    ///         None
    ///     }
    ///
    ///     fn command(&self, tenant: &str, _: Option<&Principal>, body: &[u8]) -> Option<Vec<u8>> {
    ///         Some(format!("{tenant} wrote {} bytes", body.len()).into_bytes())
    ///     }
    /// }
    ///
    /// assert_eq!(Ledger.command("a", None, b"xy"), Some(b"a wrote 2 bytes".to_vec()));
    /// ```
    fn command(&self, tenant: &str, principal: Option<&Principal>, body: &[u8]) -> Option<Vec<u8>> {
        lgwks_std::trace::debug!(
            tenant,
            named = principal.is_some(),
            bytes = body.len(),
            "app: this provider serves no command"
        );
        None
    }
}

/// The provider of an app that names none: every effect is unavailable.
struct NoProvider;

impl Provider for NoProvider {
    fn dispatch(&self, tenant: &str, effect: &Effect) -> Option<Vec<u8>> {
        lgwks_std::trace::debug!(tenant, ?effect, "app: no provider serves this effect");
        None
    }
}

/// A per-tenant app: routes and `on` handlers as cell transitions over `S`.
pub struct App<S = ()> {
    /// The app name, 1..=64 bytes once checked.
    name: Box<str>,
    /// The caps the runner may dispatch under.
    grants: GrantSet,
    /// Who serves the effects the handlers return, when the app names one.
    provider: Option<Arc<dyn Provider>>,
    /// The file store an `AwaitApproval` effect parks through, when the app
    /// was given one: the park is decidable through the same path as a flow's
    /// park, over the same file.
    approvals: Option<RunStore>,
    /// Who decides who a request is, when the app names one.
    authenticator: Option<Authenticate>,
    /// The bounds commands, and the other effects, run under.
    commands: CommandLimits,
    /// How long an effect's answer waits for room in a full mailbox.
    patience: Duration,
    /// The most tenants the host holds.
    tenants: usize,
    /// The per-tenant budget and the clock it is read on, when the app has one.
    budget: Option<(BudgetLimits, Clock)>,
    /// Who is told of each answer, when the app names one.
    observer: Option<observe::Observer>,
    /// The clock answers are timed on for the observer; the wall clock when none.
    observe_clock: Option<Clock>,
    /// Every tenant's edge limits, and the clock their rates refill on.
    limits: EdgeLimits,
    /// The clock edge rates refill on; the wall clock when none.
    limits_clock: Option<Clock>,
    /// A tenant's own edge limits, when the app names them.
    tenant_limits: Option<limits::TenantLimits>,
    /// Routes in registration order.
    routes: Vec<RouteEntry<S>>,
    /// `on` handlers in registration order.
    ons: Vec<OnEntry<S>>,
}

impl<S> std::fmt::Debug for App<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("App")
            .field("name", &self.name)
            .field("routes", &self.routes.len())
            .field("ons", &self.ons.len())
            .finish_non_exhaustive()
    }
}

impl App<()> {
    /// An app named `name`, holding no routes, grants or provider.
    #[must_use]
    pub fn new(name: &str) -> Self {
        Self {
            name: crate::cell::clip(name, MAX_NAME_BYTES.saturating_add(1)),
            grants: GrantSet::empty(),
            provider: None,
            approvals: None,
            authenticator: None,
            commands: CommandLimits::default(),
            patience: ANSWER_PATIENCE,
            tenants: MAX_TENANTS,
            budget: None,
            observer: None,
            observe_clock: None,
            limits: EdgeLimits::new(),
            limits_clock: None,
            tenant_limits: None,
            routes: Vec::new(),
            ons: Vec::new(),
        }
    }

    /// Fix the per-tenant state type this app folds: each tenant starts from
    /// `S::default()`.
    ///
    /// A route or `on` handler registered before this call keeps answering:
    /// it folded no state before, and it folds none after (#1270).
    #[must_use]
    pub fn state<S>(self) -> App<S> {
        App {
            name: self.name,
            grants: self.grants,
            provider: self.provider,
            approvals: self.approvals,
            authenticator: self.authenticator,
            commands: self.commands,
            patience: self.patience,
            tenants: self.tenants,
            budget: self.budget,
            observer: self.observer,
            observe_clock: self.observe_clock,
            limits: self.limits,
            limits_clock: self.limits_clock,
            tenant_limits: self.tenant_limits,
            routes: self
                .routes
                .into_iter()
                .map(RouteEntry::into_state)
                .collect(),
            ons: self.ons.into_iter().map(OnEntry::into_state).collect(),
        }
    }
}

impl<S> App<S>
where
    S: Clone + Default + PartialEq + Send + 'static,
{
    /// Answer `method` `path` with `handler`, given the body decoded as JSON `T`.
    ///
    /// A body not declared JSON is answered `415` and one that does not decode as `T`
    /// `400`, without reaching the handler; an empty body decodes as JSON `null`.
    #[must_use]
    pub fn route<T, F>(mut self, method: Method, path: &str, handler: F) -> Self
    where
        T: lgwks_std::json::serde::de::DeserializeOwned + 'static,
        F: Fn(&mut S, T) -> Vec<Effect> + Send + Sync + 'static,
    {
        self.routes
            .push(RouteEntry::new(method, normalise_path(path), handler));
        self
    }

    /// Answer `method` `path` with `handler`, given who the request is from.
    ///
    /// [`App::check`] refuses such a route on an app with no authenticator.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_runtime::app::{App, Effect, Method, Principal, RequestHeaders};
    ///
    /// let app = App::new("whoami")
    ///     .state::<u64>()
    ///     .authenticate(|tenant: &str, headers: &RequestHeaders<'_>| {
    ///         let key = headers.bearer()?;
    ///         if key == format!("key-{tenant}") {
    ///             Principal::new(tenant)
    ///         } else {
    ///             None
    ///         }
    ///     })
    ///     .route_as(Method::GET, "/me", |_: &mut u64, who: &Principal, (): ()| {
    ///         vec![Effect::reply(200, who.as_str().as_bytes().to_vec())]
    ///     });
    /// assert!(app.check().is_ok());
    /// ```
    #[must_use]
    pub fn route_as<T, F>(mut self, method: Method, path: &str, handler: F) -> Self
    where
        T: lgwks_std::json::serde::de::DeserializeOwned + 'static,
        F: Fn(&mut S, &Principal, T) -> Vec<Effect> + Send + Sync + 'static,
    {
        self.routes
            .push(RouteEntry::named(method, normalise_path(path), handler));
        self
    }

    /// Decide who every tenant request is, at the edge, with `authenticator`.
    ///
    /// It runs on the driver after the tenant name is read and before the body is, so
    /// it is synchronous and does no I/O, like a transition. `None` is answered `401`
    /// with nothing queued. A head past 64 headers or 16 KiB is answered `431` without
    /// asking. It compares a secret however its author writes it, so it should compare
    /// a digest or in constant time.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_runtime::app::{App, Principal, RequestHeaders};
    ///
    /// let app = App::new("locked").authenticate(|_: &str, _: &RequestHeaders<'_>| {
    ///     None::<Principal>
    /// });
    /// assert!(app.check().is_ok());
    /// ```
    #[must_use]
    pub fn authenticate<F>(mut self, authenticator: F) -> Self
    where
        F: Fn(&str, &RequestHeaders<'_>) -> Option<Principal> + Send + Sync + 'static,
    {
        self.authenticator = Some(Arc::new(authenticator));
        self
    }

    /// Answer the effect results tagged `tag` with `handler`.
    #[must_use]
    pub fn on<F>(mut self, tag: ReplyTag, handler: F) -> Self
    where
        F: Fn(&mut S, &OnInput) -> Vec<Effect> + Send + Sync + 'static,
    {
        self.ons.push(OnEntry::new(tag, handler));
        self
    }

    /// Grant `cap` to the runner.
    #[must_use]
    pub fn grant(mut self, cap: Cap) -> Self {
        self.grants = self.grants.grant(cap);
        self
    }

    /// Serve the handlers' effects through `provider`.
    ///
    /// An app with a provider or an [`App::approvals`] store has a pool of threads for
    /// them, and an app with neither has none. [`App::command_limits`] sets its size.
    #[must_use]
    pub fn provider(mut self, provider: impl Provider) -> Self {
        self.provider = Some(Arc::new(provider));
        self
    }

    /// Park the handlers' `AwaitApproval` effects through `store`.
    ///
    /// Without a store an approval the provider cannot answer is
    /// [`EffectResult::Unavailable`] and nothing more. With one, the wait is
    /// parked under the tenant beside the answer, decidable through
    /// [`Host::decide`](crate::task::Host::decide) over the same file a flow's
    /// park is decided through — one decision path for flows and apps. A provider that
    /// panics parks nothing.
    ///
    /// The approval is parked off the worker, once the provider has left it open, so
    /// `decide` may not find it yet when the client hears the reply returned beside it.
    /// It is there when the effect's `on` handler hears that it is unavailable, and when
    /// an [`Effect::Command`] returned after it starts, unless a cap or the budget
    /// refused the approval.
    #[must_use]
    pub fn approvals(mut self, store: RunStore) -> Self {
        self.approvals = Some(store);
        self
    }

    /// Run commands under `limits`, and every other effect on a pool of its own with
    /// the same three bounds, but room for at least the 8 effects one message may have.
    ///
    /// Past a bound a command is answered `503`, and another effect
    /// [`EffectResult::Refused`] naming `app.pool`. A command after such a refusal in its
    /// message is not run either, and is answered `503`. Commands that wait for the effects
    /// in front of them are counted apart, under the same two ceilings, and their
    /// deadline runs. Each takes a place among the running commands when its turn
    /// comes, and is answered `503` then if there is none.
    /// Each pool costs its threads for as long as the app serves, 32 by default.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use lgwks_runtime::cap::Cap;
    /// use lgwks_runtime::app::{App, CommandLimits};
    ///
    /// let limits = CommandLimits::new(8, 64, 16, Duration::from_secs(5));
    /// let app = App::new("ledger").grant(Cap::new("app.command")).command_limits(limits);
    /// assert!(app.check().is_ok());
    /// ```
    #[must_use]
    pub fn command_limits(mut self, limits: CommandLimits) -> Self {
        self.commands = limits;
        self
    }

    /// Hold at most `tenants` tenants, for a sim of a full host.
    #[cfg(test)]
    fn tenants(mut self, tenants: usize) -> Self {
        self.tenants = tenants;
        self
    }

    /// Let an answer wait at most `patience` for room in a full mailbox.
    #[cfg(test)]
    fn patience(mut self, patience: Duration) -> Self {
        self.patience = patience;
        self
    }

    /// Give every tenant `limits` of effects to spend, windowed on `clock`.
    ///
    /// Each effect the dispatcher serves spends one unit of its tenant's budget,
    /// whether or not the provider answers. One past the budget is answered
    /// [`EffectResult::Refused`] naming `app.budget` and never reaches the
    /// provider. A tenant never spends another's budget. [`App::check`] refuses
    /// limits with a zero window or zero tenants.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use lgwks_runtime::app::{App, BudgetLimits};
    /// use lgwks_runtime::clock::Clock;
    ///
    /// let clock = Clock::virtual_at(Duration::ZERO);
    /// let limits = BudgetLimits::new(10, Duration::from_secs(1), 64);
    /// assert!(App::new("metered").budget(limits, clock).check().is_ok());
    ///
    /// let none = BudgetLimits::new(10, Duration::ZERO, 64);
    /// assert!(App::new("metered").budget(none, Clock::wall()).check().is_err());
    /// ```
    #[must_use]
    pub fn budget(mut self, limits: BudgetLimits, clock: Clock) -> Self {
        self.budget = Some((limits, clock));
        self
    }

    /// Call `observer` once for every answer the edge writes: each refusal, the
    /// probe, and each answer of a route or a command.
    ///
    /// The observer is synchronous and should do no I/O. It runs on one thread of
    /// its own, after the answer is decided, so it can neither change an answer
    /// nor hold a driver worker. Up to 4,096 answers wait for it; one past that is
    /// not heard, and [`Answered::missed`] on a later call counts it. A panic ends
    /// that call alone. [`App::serve`] returns once every waiting answer was heard,
    /// so an observer that never returns holds that return. An app with no observer
    /// starts no thread and reads no clock. A later call replaces the observer.
    ///
    /// Nothing is heard for a request the app never answered: a request head the
    /// HTTP layer refused itself, a connection whose authenticator panicked, or a
    /// caller that left while its request was held.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::sync::Arc;
    /// use std::sync::atomic::{AtomicU64, Ordering};
    ///
    /// use lgwks_runtime::app::{Answered, App};
    ///
    /// let faults = Arc::new(AtomicU64::new(0));
    /// let counted = Arc::clone(&faults);
    /// let app = App::new("counted").observe(move |answered: &Answered<'_>| {
    ///     if answered.status() >= 500 {
    ///         counted.fetch_add(1, Ordering::Relaxed);
    ///     }
    /// });
    /// assert!(app.check().is_ok());
    /// ```
    #[must_use]
    pub fn observe<F>(mut self, observer: F) -> Self
    where
        F: Fn(&Answered<'_>) + Send + Sync + 'static,
    {
        self.observer = Some(Arc::new(observer));
        self
    }

    /// Time each observed answer on `clock` instead of the wall clock.
    ///
    /// It governs [`Answered::elapsed`] alone: budgets read the clock
    /// [`App::budget`] was given, and a held command's deadline is the driver's.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use lgwks_runtime::app::{Answered, App};
    /// use lgwks_runtime::clock::Clock;
    ///
    /// let app = App::new("timed")
    ///     .observe_clock(Clock::virtual_at(Duration::ZERO))
    ///     .observe(|answered: &Answered<'_>| assert_eq!(answered.elapsed(), Duration::ZERO));
    /// assert!(app.check().is_ok());
    /// ```
    #[must_use]
    pub fn observe_clock(mut self, clock: Clock) -> Self {
        self.observe_clock = Some(clock);
        self
    }

    /// Check the app, then serve `listener` until `stop`, answering every
    /// tenant from its own state.
    ///
    /// # Errors
    ///
    /// Whatever [`App::check`] refuses, [`AppError::Spawn`] when no worker or
    /// observer thread could start, and [`AppError::ServeIo`] when the listener
    /// fails.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::net::TcpListener;
    ///
    /// use lgwks_runtime::app::{App, AppError};
    /// use lgwks_runtime::rt::edge::EdgeStop;
    ///
    /// fn run(listener: TcpListener, stop: &EdgeStop) -> Result<(), AppError> {
    ///     App::new("demo").serve(listener, stop)
    /// }
    /// ```
    pub fn serve(self, listener: TcpListener, stop: &EdgeStop) -> Result<(), AppError> {
        let (edge, observing) = self.edge(stop)?;
        serve::serve_host(edge, observing, serve::Wire::Plain(listener), stop)
    }

    /// Check the app, start its host and observer, and build the edge over them.
    fn edge(mut self, stop: &EdgeStop) -> Result<(serve::Edge<S>, Option<Observing>), AppError> {
        let authenticator = self.authenticator.clone();
        let gate = limits::Gate::new(
            self.limits,
            self.tenant_limits.take(),
            match self.limits_clock.take() {
                Some(clock) => clock,
                None => Clock::wall(),
            },
        );
        let held_for = self.runs_commands().then(|| self.commands.deadline());
        let observed = self.observer.take().map(|observer| {
            let clock = match self.observe_clock.take() {
                Some(clock) => clock,
                None => Clock::wall(),
            };
            (observer, clock)
        });
        let routes = self.route_table();
        let host = self.start(auto_workers(), DEFAULT_MAILBOX_BOUND)?;
        let observing = match observed {
            Some((observer, clock)) => {
                let named = Arc::clone(&routes);
                match Observing::start(named, clock, observer, observe::OBSERVE_BOUND) {
                    Ok(observing) => Some(observing),
                    Err(cause) => return refused(AppError::Spawn { cause }),
                }
            }
            None => None,
        };
        let recorder = observing.as_ref().map(Observing::recorder);
        let edge = serve::Edge::new(
            &host,
            routes,
            authenticator,
            held_for,
            stop.token().clone(),
            recorder,
        )
        .gated(gate);
        Ok((edge, observing))
    }

    /// Each route's verb and path, for the edge and the observer to look up.
    fn route_table(&self) -> Arc<routes::Routes> {
        let mut table = routes::Routes::default();
        for route in &self.routes {
            table.add(route.method, &route.path);
        }
        Arc::new(table)
    }

    /// Whether this app was granted commands, and so owns a pool to run them on.
    fn runs_commands(&self) -> bool {
        self.grants.grants(&Cap::new(COMMAND_CAP))
    }

    /// Check the app and start its cell host on `workers` threads, the runner
    /// bound to feed answers back through it.
    fn start(
        self,
        workers: usize,
        mailbox_bound: usize,
    ) -> Result<Arc<CellHost<AppCell<S>>>, AppError> {
        self.check()?;
        let answers = Arc::new(Answers::new(self.patience));
        let runs_commands = self.runs_commands();
        // With nobody to serve an effect and nowhere to park an approval there is
        // nothing to run, so such an app has no thread for it.
        let serves = self.provider.is_some() || self.approvals.is_some();
        let provider = match self.provider {
            Some(provider) => provider,
            None => Arc::new(NoProvider),
        };
        let pool = |name: &str, limits: CommandLimits, provider: Arc<dyn Provider>| {
            let feed: Arc<dyn pool::Feedback> = Arc::<Answers<S>>::clone(&answers);
            Pool::start(name, &limits, provider, feed)
                .or_else(|cause| refused(AppError::Spawn { cause }))
        };
        let commands = match runs_commands {
            true => Some(pool("command", self.commands, Arc::clone(&provider))?),
            false => None,
        };
        let service: Arc<dyn Provider> = match self.approvals {
            Some(store) => Arc::new(Parking { provider, store }),
            None => provider,
        };
        let effects = match serves {
            true => Some(pool("effect", self.commands.for_effects(), service)?),
            false => None,
        };
        let ledger = self
            .budget
            .map(|(limits, clock)| Arc::new(Ledger::new(limits, clock)));
        let bound = Arc::clone(&answers);
        let runner = AppRunner::new(ledger, self.grants, answers, commands, effects);
        let cell = AppCell::new(self.routes, self.ons);
        let erased: Arc<dyn EffectRunner> = Arc::new(runner);
        let host = match CellHost::start_under(
            cell,
            erased,
            workers,
            mailbox_bound,
            self.tenants,
            Clock::wall(),
        ) {
            Ok(host) => Arc::new(host),
            Err(CellError::Spawn(cause)) => return refused(AppError::Spawn { cause }),
            Err(error) => {
                lgwks_std::trace::warn!(%error, "app: the host could not start");
                return refused(AppError::Closed);
            }
        };
        bound.bind(&host);
        Ok(host)
    }
}

/// The host a runner feeds answers back through, set once the host starts.
type HostSlot<S> = OnceLock<std::sync::Weak<CellHost<AppCell<S>>>>;

/// Worker threads for the app host: the machine's parallelism.
fn auto_workers() -> usize {
    match std::thread::available_parallelism() {
        Ok(threads) => threads.get(),
        Err(error) => {
            lgwks_std::trace::warn!(%error, "app: parallelism is unreadable; serving on four workers");
            4
        }
    }
}

/// A stored path: rooted at `/` and clipped to [`MAX_PATH_BYTES`].
fn normalise_path(path: &str) -> Box<str> {
    let rooted = match path.strip_prefix('/') {
        Some(rest) => rest,
        None => path,
    };
    let mut stored = String::with_capacity(rooted.len().saturating_add(1));
    stored.push('/');
    stored.push_str(&crate::cell::clip(rooted, MAX_PATH_BYTES.saturating_sub(1)));
    stored.into_boxed_str()
}
