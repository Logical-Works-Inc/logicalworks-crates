//! The app as a cell: route and `on` transitions over one tenant's state, and
//! the runner that answers requests and serves effects under the grants.

use std::sync::{Arc, Weak};
use std::time::Duration;

use super::budget::{BUDGET_CAP, Charge, Ledger};
use super::command::{CommandPool, CommandRequest, Feedback};
use super::{HostSlot, MAX_EFFECTS_PER_APPLY, Method, Principal, Provider};
use crate::cap::Cap;
use crate::cell::{
    COMMAND_CAP, Cell, CellHost, CellRefused, Delivery, DynHost, Effect, EffectResult,
    EffectRunner, MAX_MESSAGE_BYTES, OnInput, Outbox, ReplySlot, ReplyTag, Steps,
};
use crate::ecs::Response;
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

/// Where answers re-enter: the tenant's own mailbox, as `on` messages.
pub(super) struct Answers<S: Clone + Default + PartialEq + Send + 'static> {
    /// The host answers re-enter through.
    host: HostSlot<S>,
}

impl<S> Answers<S>
where
    S: Clone + Default + PartialEq + Send + 'static,
{
    /// Answers with no host yet.
    pub(super) fn new() -> Self {
        Self {
            host: HostSlot::new(),
        }
    }
}

/// Settle `slot`, if a request waits on it, with `status` and `body`.
fn settle(slot: Option<&Arc<ReplySlot>>, status: u16, body: &[u8]) {
    if let Some(waiting) = slot {
        waiting.complete(Response::new(status, body.to_vec()));
    }
}

impl<S> Feedback for Answers<S>
where
    S: Clone + Default + PartialEq + Send + 'static,
{
    fn feed(
        &self,
        tenant: &str,
        asker: Option<Principal>,
        reply_to: ReplyTag,
        result: EffectResult,
        slot: Option<Arc<ReplySlot>>,
    ) {
        let Some(host) = self.host.get().and_then(Weak::upgrade) else {
            lgwks_std::trace::debug!(tenant, "app: the runner has no host to answer through");
            settle(
                slot.as_ref(),
                503,
                b"the host has gone; retry with the request's key",
            );
            return;
        };
        let message = AppMessage::On {
            tenant: tenant.into(),
            input: OnInput::new(reply_to, result),
            principal: asker,
        };
        if <AppCell<S> as Cell>::weight(&message) > MAX_MESSAGE_BYTES {
            lgwks_std::trace::debug!(tenant, "app: a provider answer is past the host ceiling");
            settle(
                slot.as_ref(),
                502,
                b"the answer is past the host's ceiling; retry with the request's key",
            );
            return;
        }
        let target = match slot {
            Some(waiting) => waiting,
            None => Arc::new(ReplySlot::new()),
        };
        // A refusal settles the slot itself, so a waiter hears it from there.
        if let Err(refusal) = host.try_submit(tenant, message, target) {
            lgwks_std::trace::debug!(%refusal, tenant, "app: a provider answer was refused");
        }
    }
}

/// The app's runner: the first `Reply` answers the request; every other
/// effect is checked against the grants and served by the provider, a command
/// on a pool of its own, and its answer fed back through the tenant's mailbox.
pub(super) struct AppRunner<S: Clone + Default + PartialEq + Send + 'static> {
    /// The caps dispatch may run under.
    grants: GrantSet,
    /// Who serves the granted effects.
    provider: Arc<dyn Provider>,
    /// The store an `AwaitApproval` effect parks through, when the app was
    /// given one.
    store: Option<RunStore>,
    /// Where answers re-enter.
    answers: Arc<Answers<S>>,
    /// The pool commands run on, when the app was granted `app.command`.
    commands: Option<CommandPool>,
    /// What each tenant may still have served, when the app was given a budget.
    budget: Option<Arc<Ledger>>,
}

impl<S> AppRunner<S>
where
    S: Clone + Default + PartialEq + Send + 'static,
{
    /// A runner over `grants` and `provider`, bound to its host later.
    pub(super) fn new(
        budget: Option<Arc<Ledger>>,
        grants: GrantSet,
        provider: Arc<dyn Provider>,
        store: Option<RunStore>,
        answers: Arc<Answers<S>>,
        commands: Option<CommandPool>,
    ) -> Self {
        Self {
            grants,
            provider,
            store,
            answers,
            commands,
            budget,
        }
    }

    /// Spend a unit of `tenant`'s budget; the refusal to answer with when it
    /// cannot be spent, `None` when the effect may run or the app has no budget.
    ///
    /// The refusal names the budget cap, as an ungranted effect names its own, so
    /// an `on` handler reads one kind of answer for both.
    fn overspent(&self, tenant: &str) -> Option<EffectResult> {
        let ledger = self.budget.as_ref()?;
        let charge = ledger.charge(tenant);
        match charge {
            Charge::Granted => return None,
            Charge::Spent | Charge::BadTenant => {
                lgwks_std::trace::debug!(tenant, ?charge, "app: an effect was refused its budget");
            }
            Charge::TableFull => {
                lgwks_std::trace::warn!(
                    tenant,
                    "app: the budget ledger is full; refusing a new tenant"
                );
            }
        }
        Some(EffectResult::Refused(Cap::new(BUDGET_CAP)))
    }

    /// Feed answers back through `host`. Weak, so the runner the host owns
    /// never keeps the host alive.
    pub(super) fn bind(&self, host: &Arc<CellHost<AppCell<S>>>) {
        if self.answers.host.set(Arc::downgrade(host)).is_err() {
            lgwks_std::trace::debug!("app: the runner was bound twice; the first host stands");
        }
    }

    /// Serve `effect` under the grants and feed its answer back for `tenant`.
    fn dispatch(&self, tenant: &str, asker: Option<&Principal>, effect: &Effect) {
        let Some(reply_to) = effect.reply_to().cloned() else {
            return;
        };
        let result = match effect.required_cap() {
            Some(needed) if !self.grants.grants(&needed) => {
                lgwks_std::trace::debug!(%needed, tenant, "app: an effect was denied its cap");
                EffectResult::Refused(needed)
            }
            _ => match self.overspent(tenant) {
                Some(refusal) => refusal,
                None => match self.provider.dispatch(tenant, effect) {
                    Some(bytes) => EffectResult::Value(bytes.into_boxed_slice()),
                    None => {
                        self.park_approval(tenant, effect);
                        EffectResult::Unavailable
                    }
                },
            },
        };
        self.answers
            .feed(tenant, asker.cloned(), reply_to, result, None);
    }

    /// Hand one command to the pool, under the grants, with the waiter it holds.
    ///
    /// None of this waits: every refusal goes back through the tenant's mailbox as
    /// an answer, and whoever waits on `slot` is settled whatever happens to it.
    fn command(
        &self,
        tenant: &str,
        asker: Option<&Principal>,
        body: Box<[u8]>,
        reply_to: ReplyTag,
        slot: Option<Arc<ReplySlot>>,
    ) {
        let needed = Cap::new(COMMAND_CAP);
        if !self.grants.grants(&needed) {
            lgwks_std::trace::debug!(%needed, tenant, "app: a command was denied its cap");
            let refused = EffectResult::Refused(needed);
            self.answers
                .feed(tenant, asker.cloned(), reply_to, refused, slot);
            return;
        }
        let pool = self.commands.as_ref();
        let Some(pool) = pool.filter(|_| body.len() <= MAX_MESSAGE_BYTES) else {
            lgwks_std::trace::debug!(tenant, bytes = body.len(), "app: a command was not run");
            let answer = EffectResult::Unavailable;
            self.answers
                .feed(tenant, asker.cloned(), reply_to, answer, slot);
            return;
        };
        if let Some(refusal) = self.overspent(tenant) {
            self.answers
                .feed(tenant, asker.cloned(), reply_to, refusal, slot);
            return;
        }
        let request = CommandRequest {
            tenant,
            asker: asker.cloned(),
            body,
            reply_to,
            slot,
        };
        if let Err(back) = pool.hand(request) {
            settle(
                back.slot.as_ref(),
                503,
                b"the command queue is full and nothing ran; retry with the request's key",
            );
            let answer = EffectResult::Unavailable;
            self.answers
                .feed(tenant, back.asker, back.reply_to, answer, back.slot);
        }
    }

    /// Park an `AwaitApproval` effect the provider could not answer, when the
    /// app is served with a store.
    ///
    /// The park is decidable through [`Host::decide`](crate::task::Host::decide)
    /// over the same file, so an app wait and a flow wait answer to one path.
    /// Anything else — an answered effect, or an app with no store — is left
    /// alone.
    fn park_approval(&self, tenant: &str, effect: &Effect) {
        let Effect::AwaitApproval { ref what, .. } = *effect else {
            return;
        };
        let Some(store) = self.store.as_ref() else {
            return;
        };
        if let Err(refusal) =
            crate::script::approval::park_app_approval(store, tenant, what, APP_APPROVAL_TTL)
        {
            lgwks_std::trace::debug!(
                ?refusal,
                tenant,
                "app: an approval the provider left open could not be parked"
            );
        }
    }
}

impl<S> EffectRunner for AppRunner<S>
where
    S: Clone + Default + PartialEq + Send + 'static,
{
    fn run(&self, outbox: &mut Outbox) -> Delivery {
        // The provider ended the last worker on this effect. It may have run in
        // part, so it is answered as unavailable and never tried again.
        if let Some(lost) = outbox.cut_off() {
            lgwks_std::trace::warn!(
                tenant = outbox.tenant(),
                "app: the provider panicked; its effect is unavailable"
            );
            self.answers.feed(
                outbox.tenant(),
                outbox.asker().cloned(),
                lost.reply_to,
                EffectResult::Unavailable,
                lost.slot,
            );
        }
        while let Some(effect) = outbox.next() {
            match effect {
                Effect::Command { body, reply_to } => {
                    let slot = outbox.hold();
                    self.command(outbox.tenant(), outbox.asker(), body, reply_to, slot);
                }
                other @ Effect::Reply(_)
                | other @ Effect::Fetch { .. }
                | other @ Effect::Ask { .. }
                | other @ Effect::Send { .. }
                | other @ Effect::AwaitApproval { .. }
                | other @ Effect::After { .. } => {
                    self.dispatch(outbox.tenant(), outbox.asker(), &other);
                }
            }
        }
        outbox.delivery()
    }

    fn close(&self) {
        if let Some(pool) = self.commands.as_ref() {
            pool.close();
        }
    }
}
