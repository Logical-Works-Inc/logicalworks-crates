//! The app as a cell: route and `on` transitions over one tenant's state, and
//! the runner that answers requests and serves effects under the grants.

use std::sync::Arc;
use std::time::Duration;

use super::answers::Answers;
use super::budget::{BUDGET_CAP, Charge, Ledger};
use super::pool::{Answer, FULL, Pool, Request, Seat, Work};
use super::{Method, Principal, Provider};
use crate::cap::Cap;
use crate::cell::{
    Cell, CellRefused, Delivery, Effect, EffectCounts, EffectResult, EffectRunner,
    MAX_EFFECTS_PER_APPLY, MAX_MESSAGE_BYTES, OnInput, Outbox, ReplyTag, Steps,
};
use crate::gate::GrantSet;
use crate::task::RunStore;

/// How long an app-parked approval is owed before it lapses.
///
/// The wait nobody decides must end rather than linger: a lapse reads as an
/// unavailable answer that stayed unavailable, and the ceiling drops the
/// approval.
const APP_APPROVAL_TTL: Duration = Duration::from_secs(15 * 60);

/// A route handler over state `S`: decode the raw body, then fold.
type RouteOver<S> = Arc<dyn Fn(&mut S, Option<&Principal>, &[u8]) -> Vec<Effect> + Send + Sync>;

/// An `on` handler over state `S`: fold a provider's answer.
type OnOver<S> = Arc<dyn Fn(&mut S, &OnInput) -> Vec<Effect> + Send + Sync>;

/// A route transition: one over the tenant's state, or one registered before
/// the app named its state type, which folds nothing into it (#1270).
pub(super) enum RouteFn<S> {
    /// Folds into the tenant's state.
    Folds(RouteOver<S>),
    /// Registered on `App<()>` before `state`: it reads and writes no state.
    Stateless(RouteOver<()>),
}

impl<S> RouteFn<S> {
    /// Run the transition on `state`.
    pub(super) fn call(&self, state: &mut S, who: Option<&Principal>, body: &[u8]) -> Vec<Effect> {
        match *self {
            Self::Folds(ref handler) => handler(state, who, body),
            Self::Stateless(ref handler) => handler(&mut (), who, body),
        }
    }
}

/// An `on` transition, in the two shapes [`RouteFn`] has.
pub(super) enum OnFn<S> {
    /// Folds into the tenant's state.
    Folds(OnOver<S>),
    /// Registered on `App<()>` before `state`: it reads and writes no state.
    Stateless(OnOver<()>),
}

impl<S> OnFn<S> {
    /// Run the transition on `state`.
    pub(super) fn call(&self, state: &mut S, input: &OnInput) -> Vec<Effect> {
        match *self {
            Self::Folds(ref handler) => handler(state, input),
            Self::Stateless(ref handler) => handler(&mut (), input),
        }
    }
}

impl RouteEntry<()> {
    /// This route on an app whose state is `S`: it folded nothing before the
    /// app named `S`, and it folds nothing after (#1270).
    pub(super) fn into_state<S>(self) -> RouteEntry<S> {
        let handler = match self.handler {
            RouteFn::Folds(handler) | RouteFn::Stateless(handler) => handler,
        };
        RouteEntry {
            method: self.method,
            path: self.path,
            handler: RouteFn::Stateless(handler),
            needs_principal: self.needs_principal,
        }
    }
}

impl OnEntry<()> {
    /// This `on` handler on an app whose state is `S`, as
    /// [`RouteEntry::into_state`] carries a route.
    pub(super) fn into_state<S>(self) -> OnEntry<S> {
        let handler = match self.handler {
            OnFn::Folds(handler) | OnFn::Stateless(handler) => handler,
        };
        OnEntry {
            tag: self.tag,
            handler: OnFn::Stateless(handler),
        }
    }
}

/// One route: a verb, a path and its transition.
pub(super) struct RouteEntry<S> {
    /// The verb this route answers.
    pub(super) method: Method,
    /// The path below the tenant prefix, rooted at `/`.
    pub(super) path: Box<str>,
    /// Decode the body, then fold it into the tenant's state.
    pub(super) handler: RouteFn<S>,
    /// Whether the handler needs to know who asked.
    pub(super) needs_principal: bool,
}

/// `body` decoded as JSON `T`, or the `400` that answers it; an empty body is `null`.
fn decoded<T>(body: &[u8]) -> Result<T, Vec<Effect>>
where
    T: lgwks_std::json::serde::de::DeserializeOwned,
{
    let text: &[u8] = if body.is_empty() { b"null" } else { body };
    lgwks_std::json::from_slice::<T>(text).map_err(|error| {
        lgwks_std::trace::debug!(%error, "app: a body did not decode");
        vec![Effect::reply(
            400,
            b"the body does not decode as this route's input".to_vec(),
        )]
    })
}

impl<S> RouteEntry<S> {
    /// A route whose handler takes the body decoded as JSON `T`; a body that
    /// does not decode is answered `400` and never reaches `handler`.
    pub(super) fn new<T, F>(method: Method, path: Box<str>, handler: F) -> Self
    where
        T: lgwks_std::json::serde::de::DeserializeOwned + 'static,
        F: Fn(&mut S, T) -> Vec<Effect> + Send + Sync + 'static,
        S: 'static,
    {
        let folded = move |state: &mut S, _: Option<&Principal>, body: &[u8]| -> Vec<Effect> {
            match decoded::<T>(body) {
                Ok(input) => handler(state, input),
                Err(answer) => answer,
            }
        };
        Self {
            method,
            path,
            handler: RouteFn::Folds(Arc::new(folded)),
            needs_principal: false,
        }
    }

    /// A route whose handler also takes who asked. Decoding comes second, so a body
    /// never decides whether an unknown caller is told it is malformed.
    pub(super) fn named<T, F>(method: Method, path: Box<str>, handler: F) -> Self
    where
        T: lgwks_std::json::serde::de::DeserializeOwned + 'static,
        F: Fn(&mut S, &Principal, T) -> Vec<Effect> + Send + Sync + 'static,
        S: 'static,
    {
        let folded = move |state: &mut S, who: Option<&Principal>, body: &[u8]| -> Vec<Effect> {
            let Some(who) = who else {
                return vec![Effect::reply(401, b"name yourself".to_vec())];
            };
            match decoded::<T>(body) {
                Ok(input) => handler(state, who, input),
                Err(answer) => answer,
            }
        };
        Self {
            method,
            path,
            handler: RouteFn::Folds(Arc::new(folded)),
            needs_principal: true,
        }
    }
}

/// One `on` handler: the tag it answers and its transition.
pub(super) struct OnEntry<S> {
    /// The tag of the effects whose answers arrive here.
    pub(super) tag: ReplyTag,
    /// Fold the answer into the tenant's state.
    pub(super) handler: OnFn<S>,
}

impl<S> OnEntry<S> {
    /// An `on` handler for `tag`.
    pub(super) fn new<F>(tag: ReplyTag, handler: F) -> Self
    where
        F: Fn(&mut S, &OnInput) -> Vec<Effect> + Send + Sync + 'static,
    {
        Self {
            tag,
            handler: OnFn::Folds(Arc::new(handler)),
        }
    }
}

/// One app message for one tenant: a request, or an effect's answer.
#[derive(Debug, Clone)]
pub(super) enum AppMessage {
    /// A request on `method` `path` with `body`.
    Route {
        /// Who the request is for.
        tenant: Box<str>,
        /// The verb.
        method: Method,
        /// The path below the tenant prefix.
        path: Box<str>,
        /// The body the edge read.
        body: Box<[u8]>,
        /// Who the authenticator says asked; never the key they showed.
        principal: Option<Principal>,
    },
    /// The answer to an effect tagged `tag`.
    On {
        /// Who the answer is for.
        tenant: Box<str>,
        /// The answer, carrying its tag.
        input: OnInput,
        /// Who the effect was asked for, so a chain of commands keeps its asker.
        principal: Option<Principal>,
    },
}

/// The bytes `principal` adds to a message.
fn who_weight(principal: Option<&Principal>) -> usize {
    match principal {
        Some(who) => who.weight(),
        None => 0,
    }
}

/// The app's cell: every route and `on` handler over one tenant's state.
pub(super) struct AppCell<S> {
    /// Routes in registration order.
    routes: Vec<RouteEntry<S>>,
    /// `on` handlers in registration order.
    ons: Vec<OnEntry<S>>,
}

impl<S> AppCell<S> {
    /// The cell over `routes` and `ons`.
    pub(super) fn new(routes: Vec<RouteEntry<S>>, ons: Vec<OnEntry<S>>) -> Self {
        Self { routes, ons }
    }
}

/// At most [`MAX_EFFECTS_PER_APPLY`] of `effects`, each clipped to its bounds.
fn bounded(mut effects: Vec<Effect>) -> Vec<Effect> {
    if effects.len() > MAX_EFFECTS_PER_APPLY {
        lgwks_std::trace::debug!(
            got = effects.len(),
            "app: a handler returned past its effect ceiling"
        );
        effects.truncate(MAX_EFFECTS_PER_APPLY);
    }
    effects.into_iter().map(Effect::bound).collect()
}

impl<S> Cell for AppCell<S>
where
    S: Clone + Default + PartialEq + Send + 'static,
{
    type State = S;
    type Message = AppMessage;

    fn tenant(message: &AppMessage) -> &str {
        match *message {
            AppMessage::Route { ref tenant, .. } | AppMessage::On { ref tenant, .. } => tenant,
        }
    }

    fn asker(message: &AppMessage) -> Option<&Principal> {
        match *message {
            AppMessage::Route { ref principal, .. } | AppMessage::On { ref principal, .. } => {
                principal.as_ref()
            }
        }
    }

    fn is_answer(message: &AppMessage) -> bool {
        matches!(*message, AppMessage::On { .. })
    }

    fn weight(message: &AppMessage) -> usize {
        match *message {
            AppMessage::Route {
                ref tenant,
                ref path,
                ref body,
                ref principal,
                ..
            } => tenant
                .len()
                .saturating_add(path.len())
                .saturating_add(body.len())
                .saturating_add(who_weight(principal.as_ref())),
            AppMessage::On {
                ref tenant,
                ref input,
                ref principal,
            } => {
                let answer = match *input.result() {
                    EffectResult::Value(ref bytes) => bytes.len(),
                    EffectResult::Refused(_) | EffectResult::Unavailable => 0,
                };
                tenant
                    .len()
                    .saturating_add(answer)
                    .saturating_add(who_weight(principal.as_ref()))
            }
        }
    }

    fn apply(
        &self,
        state: &mut S,
        message: AppMessage,
        budget: &mut Steps,
    ) -> Result<Vec<Effect>, CellRefused> {
        budget.spend(1)?;
        match message {
            AppMessage::Route {
                method,
                path,
                body,
                principal,
                ..
            } => match self
                .routes
                .iter()
                .find(|route| route.method == method && route.path == path)
            {
                Some(route) => Ok(bounded(route.handler.call(
                    state,
                    principal.as_ref(),
                    &body,
                ))),
                None => Ok(vec![Effect::reply(404, b"no such route".to_vec())]),
            },
            AppMessage::On { input, .. } => {
                match self.ons.iter().find(|entry| entry.tag == *input.tag()) {
                    Some(entry) => Ok(bounded(entry.handler.call(state, &input))),
                    None => {
                        lgwks_std::trace::debug!(
                            tag = input.tag().as_str(),
                            "app: no on handler names the tag"
                        );
                        Ok(Vec::new())
                    }
                }
            }
        }
    }
}

/// What a refusal names when an effect's pool has no room. The effect never ran.
const POOL_CAP: &str = "app.pool";

/// What became of the effects in front of a command in its message.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ahead {
    /// None is out: a command starts at once.
    Nothing,
    /// Some may be out: a command waits for them.
    Out,
    /// One found no room and never ran: no command after it runs, or a host under load
    /// would pay without the audit it was told to write first.
    Crowded,
}

/// A provider that leaves an approval nobody decided yet in a store.
///
/// The park is decidable through [`Host::decide`](crate::task::Host::decide) over
/// the same file, so an app wait and a flow wait answer to one path. It writes a
/// file, so it runs where the provider does.
pub(super) struct Parking {
    /// Who serves the effects first.
    pub(super) provider: Arc<dyn Provider>,
    /// Where an approval it leaves open is parked.
    pub(super) store: RunStore,
}

impl Provider for Parking {
    fn dispatch(&self, tenant: &str, effect: &Effect) -> Option<Vec<u8>> {
        let answer = self.provider.dispatch(tenant, effect);
        if answer.is_none()
            && let Effect::AwaitApproval { ref what, .. } = *effect
            && let Err(refusal) = crate::script::approval::park_app_approval(
                &self.store,
                tenant,
                what,
                APP_APPROVAL_TTL,
            )
        {
            lgwks_std::trace::debug!(
                ?refusal,
                tenant,
                "app: an approval the provider left open could not be parked"
            );
        }
        answer
    }
}

/// The app's runner: the first `Reply` answers the request; every other effect is
/// checked against the grants and the budget and handed to a pool, which feeds its
/// answer back through the tenant's mailbox.
///
/// It runs on the worker, so nothing here waits and no code of the app's runs.
pub(super) struct AppRunner<S: Clone + Default + PartialEq + Send + 'static> {
    /// The caps effects may run under.
    grants: GrantSet,
    /// What each tenant may still have served, when the app was given a budget.
    budget: Option<Arc<Ledger>>,
    /// Where answers re-enter.
    answers: Arc<Answers<S>>,
    /// The pool commands run on, when the app was granted `app.command`.
    commands: Option<Pool>,
    /// The pool every other effect runs on, when the app has someone to serve them.
    effects: Option<Pool>,
}

impl<S> AppRunner<S>
where
    S: Clone + Default + PartialEq + Send + 'static,
{
    /// A runner under `grants` and `budget`, feeding `answers`.
    pub(super) fn new(
        budget: Option<Arc<Ledger>>,
        grants: GrantSet,
        answers: Arc<Answers<S>>,
        commands: Option<Pool>,
        effects: Option<Pool>,
    ) -> Self {
        Self {
            grants,
            budget,
            answers,
            commands,
            effects,
        }
    }

    /// Spend a unit of `tenant`'s budget, when the app has one.
    ///
    /// # Errors
    ///
    /// The refusal to answer with when it cannot be spent. It names the budget cap, as
    /// an ungranted effect names its own, so an `on` handler reads one kind of answer
    /// for both.
    fn spend(&self, tenant: &str) -> Result<(), EffectResult> {
        let Some(ledger) = self.budget.as_ref() else {
            return Ok(());
        };
        match ledger.charge(tenant) {
            Charge::Granted => Ok(()),
            charge @ (Charge::Spent | Charge::BadTenant) => {
                lgwks_std::trace::debug!(tenant, ?charge, "app: an effect was refused its budget");
                Err(EffectResult::Refused(Cap::new(BUDGET_CAP)))
            }
            Charge::TableFull => {
                lgwks_std::trace::warn!(
                    tenant,
                    "app: the budget ledger is full; refusing a new tenant"
                );
                Err(EffectResult::Refused(Cap::new(BUDGET_CAP)))
            }
        }
    }

    /// The pool that runs `effect`.
    ///
    /// # Errors
    ///
    /// Why it is not run.
    fn admit(&self, tenant: &str, effect: &Effect) -> Result<&Pool, EffectResult> {
        if let Some(needed) = effect.required_cap()
            && !self.grants.grants(&needed)
        {
            lgwks_std::trace::debug!(%needed, tenant, "app: an effect was denied its cap");
            return Err(EffectResult::Refused(needed));
        }
        let pool = match *effect {
            // A cut command is a wrong act, so one past the ceiling is not run.
            Effect::Command { ref body, .. } if body.len() > MAX_MESSAGE_BYTES => None,
            Effect::Command { .. } => self.commands.as_ref(),
            Effect::Fetch { .. }
            | Effect::Ask { .. }
            | Effect::Send { .. }
            | Effect::AwaitApproval { .. }
            | Effect::After { .. }
            | Effect::Reply(_) => self.effects.as_ref(),
        };
        let Some(pool) = pool else {
            lgwks_std::trace::debug!(tenant, "app: nobody serves this effect; it was not run");
            return Err(EffectResult::Unavailable);
        };
        self.spend(tenant)?;
        Ok(pool)
    }

    /// Hand `effect` to its pool, or owe its handler the reason it was not run. What
    /// is `ahead` of a command decides whether it runs, and when. Answers what is ahead
    /// of the next effect.
    fn dispatch(&self, outbox: &mut Outbox, effect: Effect, ahead: Ahead) -> Ahead {
        let Some(reply_to) = effect.reply_to().cloned() else {
            return ahead;
        };
        self.answers.dispatched();
        let command = matches!(effect, Effect::Command { .. });
        let seat = match command.then(|| outbox.hold()).flatten() {
            Some(slot) => Seat { slot, client: true },
            None => Seat {
                slot: outbox.park(),
                client: false,
            },
        };
        if command && ahead == Ahead::Crowded {
            seat.settle(503, FULL);
            self.refuse(outbox, reply_to, EffectResult::Unavailable, seat);
            return ahead;
        }
        let pool = match self.admit(outbox.tenant(), &effect) {
            Ok(pool) => pool,
            Err(refusal) => {
                self.refuse(outbox, reply_to, refusal, seat);
                return ahead;
            }
        };
        let request = Request {
            tenant: outbox.tenant(),
            asker: outbox.asker().cloned(),
            work: match effect {
                Effect::Command { body, .. } => Work::Command(body),
                other @ Effect::Reply(_)
                | other @ Effect::Fetch { .. }
                | other @ Effect::Ask { .. }
                | other @ Effect::Send { .. }
                | other @ Effect::AwaitApproval { .. }
                | other @ Effect::After { .. } => Work::Effect(other),
            },
            reply_to,
            seat,
        };
        let handed = match self
            .effects
            .as_ref()
            .filter(|_| command && ahead == Ahead::Out)
        {
            Some(effects) => pool.hand_after(request, effects),
            None => pool.hand(request),
        };
        let Err(back) = handed else {
            return match ahead {
                Ahead::Nothing if !command => Ahead::Out,
                Ahead::Nothing | Ahead::Out | Ahead::Crowded => ahead,
            };
        };
        let (reply_to, seat) = (back.reply_to, back.seat);
        if command {
            seat.settle(503, FULL);
            self.refuse(outbox, reply_to, EffectResult::Unavailable, seat);
            ahead
        } else {
            let refusal = EffectResult::Refused(Cap::new(POOL_CAP));
            self.refuse(outbox, reply_to, refusal, seat);
            Ahead::Crowded
        }
    }

    /// Owe the handler of `reply_to` the `result` of an effect that did not run.
    fn refuse(&self, outbox: &mut Outbox, reply_to: ReplyTag, result: EffectResult, seat: Seat) {
        let answer = Answer {
            tenant: outbox.tenant().into(),
            asker: outbox.asker().cloned(),
            reply_to,
            result,
            seat,
        };
        if outbox.owe() {
            self.answers.owe(answer, None);
        } else {
            self.answers.lose(&answer);
        }
    }
}

impl<S> EffectRunner for AppRunner<S>
where
    S: Clone + Default + PartialEq + Send + 'static,
{
    fn run(&self, outbox: &mut Outbox) -> Delivery {
        // No service runs here, so only a fault of the host's own, or of a trace
        // subscriber, can have ended a worker on an effect. Whether a pool took it
        // is not known, so it is answered as unavailable and never handed on again.
        let lost = outbox.cut_off();
        // The worker that ended knew what it had handed over, and this one does not, so
        // a command waits.
        let mut ahead = match lost {
            Some(_) => Ahead::Out,
            None => Ahead::Nothing,
        };
        if let Some(lost) = lost {
            lgwks_std::trace::warn!(
                tenant = outbox.tenant(),
                "app: a worker ended on an effect; it is unavailable"
            );
            let seat = match lost.slot {
                Some(slot) => Seat {
                    slot,
                    client: lost.client,
                },
                None => Seat {
                    slot: outbox.park(),
                    client: false,
                },
            };
            self.refuse(outbox, lost.reply_to, EffectResult::Unavailable, seat);
        }
        while let Some(effect) = outbox.next() {
            ahead = self.dispatch(outbox, effect, ahead);
        }
        outbox.delivery()
    }

    fn effects(&self) -> EffectCounts {
        self.answers.counts()
    }

    fn close(&self) {
        for pool in [self.commands.as_ref(), self.effects.as_ref()]
            .into_iter()
            .flatten()
        {
            pool.close();
        }
    }
}
