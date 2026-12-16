//! One call per answer the app edge writes (#1177, ADR 0095).
//!
//! The edge has one exit. There it makes an owned record of the answer and queues
//! it without waiting; one thread of its own hands each record to the app's
//! observer. So the observer never holds a driver worker and never sees the
//! response it could change. The queue holds 4,096 records: an answer past that
//! is counted, not queued. A panic ends the thread that ran the call, and a new
//! one takes the next record.

use std::sync::Arc;
use std::thread::{Builder, JoinHandle};
use std::time::Duration;

use lgwks_deps::axum::body::HttpBody as _;
use lgwks_deps::axum::response::Response as HttpResponse;

use super::{Method, Principal, normalise_path};
use crate::cell::{Mailbox, PushRefused};
use crate::clock::Clock;
use crate::rt::edge::tenant_of;

/// Answers the observer has not yet taken; one past this is counted and dropped.
pub(super) const OBSERVE_BOUND: usize = 4_096;

/// The function an app has called once for each answer.
pub(super) type Observer = Arc<dyn Fn(&Answered<'_>) + Send + Sync>;

/// One answer the edge wrote, as [`App::observe`](super::App::observe) is told of it.
///
/// It names no raw path, header or body, so no secret or tenant data that a caller
/// typed can reach a log through it.
///
/// # Examples
///
/// ```
/// use lgwks_runtime::app::Answered;
///
/// fn access_line(answered: &Answered<'_>) -> String {
///     format!(
///         "{} {} {} {}us",
///         answered.method(),
///         answered.route().unwrap_or("-"),
///         answered.status(),
///         answered.elapsed().as_micros()
///     )
/// }
/// ```
#[derive(Debug, Clone, Copy)]
pub struct Answered<'answer> {
    /// The record the edge queued.
    record: &'answer Record,
    /// Answers dropped since the call before this one.
    missed: u64,
}

impl<'answer> Answered<'answer> {
    /// The request's method: one of the methods of RFC 9110 or `PATCH`, and
    /// `OTHER` for any other token, so a caller cannot mint metric labels.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_runtime::app::Answered;
    ///
    /// fn is_read(answered: &Answered<'_>) -> bool {
    ///     matches!(answered.method(), "GET" | "HEAD")
    /// }
    /// ```
    #[must_use]
    pub fn method(&self) -> &'static str {
        self.record.method
    }

    /// The registered path of the route the request's verb and path name, on a
    /// refusal too; `/healthz` for the probe; `None` when they name no route.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_runtime::app::Answered;
    ///
    /// fn label<'answer>(answered: &Answered<'answer>) -> &'answer str {
    ///     answered.route().unwrap_or("unmatched")
    /// }
    /// ```
    #[must_use]
    pub fn route(&self) -> Option<&'answer str> {
        self.record.route.as_deref()
    }

    /// The status the edge wrote.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_runtime::app::Answered;
    ///
    /// fn is_server_fault(answered: &Answered<'_>) -> bool {
    ///     answered.status() >= 500
    /// }
    /// ```
    #[must_use]
    pub fn status(&self) -> u16 {
        self.record.status
    }

    /// The tenant, once the edge admitted it: its name is valid and the app's
    /// authenticator, if it has one, accepted the request. `None` for a refusal
    /// made before that, so an unknown caller's choice of name is not reported.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_runtime::app::Answered;
    ///
    /// fn belongs_to(answered: &Answered<'_>, tenant: &str) -> bool {
    ///     answered.tenant() == Some(tenant)
    /// }
    /// ```
    #[must_use]
    pub fn tenant(&self) -> Option<&'answer str> {
        self.record.tenant.as_deref()
    }

    /// Who the authenticator said asked, when it admitted the request.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_runtime::app::Answered;
    ///
    /// fn caller<'answer>(answered: &Answered<'answer>) -> Option<&'answer str> {
    ///     answered.principal().map(|who| who.as_str())
    /// }
    /// ```
    #[must_use]
    pub fn principal(&self) -> Option<&'answer Principal> {
        self.record.principal.as_ref()
    }

    /// The body bytes of the answer; `0` for the answer to a `HEAD`.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_runtime::app::Answered;
    ///
    /// fn is_large(answered: &Answered<'_>) -> bool {
    ///     answered.bytes() > 64 * 1_024
    /// }
    /// ```
    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.record.bytes
    }

    /// From the request head reaching the edge to its answer, on the clock of
    /// [`App::observe_clock`](super::App::observe_clock).
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use lgwks_runtime::app::Answered;
    ///
    /// fn is_slow(answered: &Answered<'_>) -> bool {
    ///     answered.elapsed() > Duration::from_secs(1)
    /// }
    /// ```
    #[must_use]
    pub fn elapsed(&self) -> Duration {
        self.record.elapsed
    }

    /// Answers dropped, because the observer was behind, since the call before
    /// this one. Calls plus every `missed` is the count of answers.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_runtime::app::Answered;
    ///
    /// fn answers_this_call_stands_for(answered: &Answered<'_>) -> u64 {
    ///     answered.missed().saturating_add(1)
    /// }
    /// ```
    #[must_use]
    pub fn missed(&self) -> u64 {
        self.missed
    }
}

/// What one answer was, owned, until the observer thread takes it.
#[derive(Debug)]
struct Record {
    /// The method, from a closed set.
    method: &'static str,
    /// The matched route's registered path.
    route: Option<Arc<str>>,
    /// The status written.
    status: u16,
    /// The admitted tenant.
    tenant: Option<Box<str>>,
    /// The admitted principal.
    principal: Option<Principal>,
    /// The body bytes written.
    bytes: u64,
    /// Time from the request head to the answer.
    elapsed: Duration,
}

/// One route the app registered, as an answer names it.
#[derive(Debug)]
pub(super) struct RouteName {
    /// The verb it answers.
    pub(super) method: Method,
    /// Its path below the tenant prefix.
    pub(super) template: Arc<str>,
}

/// What the edge learns of one request while it answers it.
#[derive(Debug)]
pub(super) struct Arrival {
    /// The clock's reading when the request head reached the edge.
    at: Duration,
    /// The method, from a closed set.
    method: &'static str,
    /// The matched route's registered path.
    route: Option<Arc<str>>,
    /// The tenant, once admitted.
    tenant: Option<Box<str>>,
    /// The principal, once admitted.
    principal: Option<Principal>,
}

impl Arrival {
    /// The edge answered this as its liveness probe, whose `path` is the edge's own.
    pub(super) fn probed(&mut self, path: &str) {
        self.route = Some(path.into());
    }

    /// The edge admitted `tenant`, for `principal` when an authenticator named one.
    pub(super) fn admitted(&mut self, tenant: &str, principal: Option<&Principal>) {
        self.tenant = Some(tenant.into());
        self.principal = principal.cloned();
    }
}

/// `method` as one of a closed set of names.
fn named_method(method: &str) -> &'static str {
    match method {
        "GET" => "GET",
        "HEAD" => "HEAD",
        "POST" => "POST",
        "PUT" => "PUT",
        "DELETE" => "DELETE",
        "CONNECT" => "CONNECT",
        "OPTIONS" => "OPTIONS",
        "TRACE" => "TRACE",
        "PATCH" => "PATCH",
        _ => "OTHER",
    }
}

/// The edge's side of one serve's observer: what it reads and where it queues.
pub(super) struct Recorder {
    /// The app's routes, to name the one a request matches.
    routes: Box<[RouteName]>,
    /// The clock answers are timed on.
    clock: Clock,
    /// Records the observer thread has not yet taken.
    queue: Mailbox<Record>,
}

impl Recorder {
    /// A request head arrived as `method` `path`.
    pub(super) fn arrived(&self, method: &str, path: &str) -> Arrival {
        let at = self.clock.now();
        let route = Method::parse(method).and_then(|verb| {
            let (_, rest) = tenant_of(path)?;
            let rest = normalise_path(rest);
            self.routes
                .iter()
                .find(|named| named.method == verb && *named.template == *rest)
                .map(|named| Arc::clone(&named.template))
        });
        Arrival {
            at,
            method: named_method(method),
            route,
            tenant: None,
            principal: None,
        }
    }

    /// The edge is about to write `response` to `arrival`: queue it, never waiting.
    pub(super) fn answered(&self, arrival: Arrival, response: &HttpResponse) {
        let bytes = match response.body().size_hint().exact() {
            Some(bytes) if arrival.method != "HEAD" => bytes,
            Some(_) | None => 0,
        };
        let record = Record {
            method: arrival.method,
            route: arrival.route,
            status: response.status().as_u16(),
            tenant: arrival.tenant,
            principal: arrival.principal,
            bytes,
            elapsed: self.clock.now().saturating_sub(arrival.at),
        };
        // A full queue counts the loss itself, and the next call reports it.
        match self.queue.try_push(record) {
            Ok(()) | Err(PushRefused::Full(_)) => {}
            Err(PushRefused::Closed(refused) | PushRefused::Poisoned(refused)) => {
                lgwks_std::trace::warn!(
                    status = refused.status,
                    "app: an answer could not be queued for the observer"
                );
            }
        }
    }

    /// Hand each queued record to `observer` until the queue is closed and empty.
    fn drain(&self, observer: &Observer) {
        loop {
            match self.queue.take_one_counted() {
                Ok(Some((record, missed))) => observer(&Answered {
                    record: &record,
                    missed,
                }),
                Ok(None) => return,
                Err(error) => {
                    lgwks_std::trace::warn!(%error, "app: observing stops on a broken queue");
                    return;
                }
            }
        }
    }

    /// Drain on a thread of its own, and on a new one after each panic of the
    /// observer, so one bad call ends that call and nothing else.
    fn hear(&self, observer: &Observer) {
        loop {
            let ended = std::thread::scope(|scope| {
                Builder::new()
                    .name("lgwks-observe-call".to_owned())
                    .spawn_scoped(scope, || self.drain(observer))
                    .map(std::thread::ScopedJoinHandle::join)
            });
            match ended {
                Ok(Ok(())) => return,
                Ok(Err(_panic)) => {
                    lgwks_std::trace::warn!(
                        "app: the observer panicked; the next answer is still heard"
                    );
                }
                Err(cause) => {
                    lgwks_std::trace::warn!(%cause, "app: observing without panic isolation");
                    return self.drain(observer);
                }
            }
        }
    }
}

/// One serve's observer thread. Dropping it hears what is queued and joins it.
pub(super) struct Observing {
    /// What the edge queues through.
    recorder: Arc<Recorder>,
    /// The thread that calls the observer, taken on drop.
    thread: Option<JoinHandle<()>>,
}

impl Observing {
    /// Start calling `observer` for answers on `routes`, timed on `clock`, with at
    /// most `bound` waiting.
    ///
    /// # Errors
    ///
    /// The cause when the thread cannot start.
    pub(super) fn start(
        routes: Box<[RouteName]>,
        clock: Clock,
        observer: Observer,
        bound: usize,
    ) -> Result<Self, std::io::Error> {
        let recorder = Arc::new(Recorder {
            routes,
            clock,
            queue: Mailbox::new(bound),
        });
        let taken = Arc::clone(&recorder);
        let thread = Builder::new()
            .name("lgwks-observe".to_owned())
            .spawn(move || taken.hear(&observer))?;
        Ok(Self {
            recorder,
            thread: Some(thread),
        })
    }

    /// What the edge queues through.
    pub(super) fn recorder(&self) -> Arc<Recorder> {
        Arc::clone(&self.recorder)
    }
}

impl Drop for Observing {
    fn drop(&mut self) {
        self.recorder.queue.close();
        if let Some(thread) = self.thread.take()
            && let Err(_panic) = thread.join()
        {
            lgwks_std::trace::warn!("app: the observer thread panicked on the way out");
        }
    }
}
