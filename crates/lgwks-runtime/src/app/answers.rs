//! Where an effect's answer re-enters: the tenant's own mailbox, as an `on` message.
//!
//! Every effect is heard of once, as the provider's answer or as a refusal that says
//! why there is none. A pool thread waits for room in a full mailbox, for so long.
//! What no longer fits after that, or never could, becomes a refusal, which goes into
//! the mailbox whatever it holds. So a tenant hears of its effects in the order they
//! ended, lost answers included. An effect the worker refused is owed as a refusal on
//! a lane beside the mailbox. Only a closed host tells nobody.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use super::HostSlot;
use super::pool::{Answer, Feedback, Seat};
use super::transition::{AppCell, AppMessage};
use crate::cap::Cap;
use crate::cell::{AnswerRefused, CellHost, EffectCounts, EffectResult, OnInput, Room};

/// How long a pool thread waits for room in a full mailbox. Each message the worker
/// ends makes room for one answer that waits, so an answer is lost only when the worker
/// ends fewer messages in this time than there are answers waiting before it. An
/// estimate: a stuck worker holds each thread that waits on it this long.
pub(super) const ANSWER_PATIENCE: Duration = Duration::from_secs(1);

/// What a refusal names when the tenant's mailbox stayed full. The effect ran.
const MAILBOX_CAP: &str = "app.mailbox";

/// What a refusal names when the answer is past the host's ceiling. The effect ran.
const ANSWER_CAP: &str = "app.answer";

/// Where answers re-enter, and the count of them.
pub(super) struct Answers<S: Clone + Default + PartialEq + Send + 'static> {
    /// The host answers re-enter through. Weak, so the runner the host owns never
    /// keeps the host alive.
    host: HostSlot<S>,
    /// How long a pool thread waits for room.
    patience: Duration,
    /// Effects that owe an answer.
    dispatched: AtomicU64,
    /// Provider's answers queued.
    answered: AtomicU64,
    /// Effects refused, or answered to nobody.
    refused: AtomicU64,
}

impl<S> Answers<S>
where
    S: Clone + Default + PartialEq + Send + 'static,
{
    /// Answers with no host yet, each waiting at most `patience` for room.
    pub(super) fn new(patience: Duration) -> Self {
        Self {
            host: HostSlot::new(),
            patience,
            dispatched: AtomicU64::new(0),
            answered: AtomicU64::new(0),
            refused: AtomicU64::new(0),
        }
    }

    /// Feed answers back through `host`.
    pub(super) fn bind(&self, host: &Arc<CellHost<AppCell<S>>>) {
        if self.host.set(Arc::downgrade(host)).is_err() {
            lgwks_std::trace::debug!("app: the runner was bound twice; the first host stands");
        }
    }

    /// Count one effect that owes an answer.
    pub(super) fn dispatched(&self) {
        self.dispatched.fetch_add(1, Ordering::Relaxed);
    }

    /// What became of the effects so far. An answer is counted once it is queued,
    /// so a later request of its tenant is served after it.
    pub(super) fn counts(&self) -> EffectCounts {
        EffectCounts {
            answered: self.answered.load(Ordering::Acquire),
            refused: self.refused.load(Ordering::Acquire),
            dispatched: self.dispatched.load(Ordering::Acquire),
        }
    }

    /// The host, or `None` with `seat` settled when it has gone.
    fn host(&self, tenant: &str, seat: &Seat) -> Option<Arc<CellHost<AppCell<S>>>> {
        let host = self.host.get().and_then(Weak::upgrade);
        if host.is_none() {
            lgwks_std::trace::debug!(tenant, "app: the runner has no host to answer through");
            seat.slot.complete(crate::ecs::Response::new(
                503,
                b"the host has gone; retry with the request's key".to_vec(),
            ));
        }
        host
    }

    /// Tell the tenant that its effect was refused, without waiting. `room` bounds the
    /// refusal, or with none the caller has counted it against the tenant.
    pub(super) fn owe(&self, answer: Answer, room: Option<Room>) {
        if let Some(host) = self.host(&answer.tenant, &answer.seat) {
            self.owe_through(&host, answer, room);
        }
        self.refused.fetch_add(1, Ordering::Release);
    }

    /// Drop a refusal past what one tenant may be owed. Its handler asks for more
    /// with every refusal, so there is no end to what it would hear.
    pub(super) fn lose(&self, answer: &Answer) {
        lgwks_std::trace::warn!(
            tenant = &*answer.tenant,
            result = ?answer.result,
            "app: a tenant is owed too many refusals; one is dropped"
        );
        answer.seat.slot.complete(crate::ecs::Response::new(
            503,
            b"the tenant has too many refused effects".to_vec(),
        ));
        self.refused.fetch_add(1, Ordering::Release);
    }

    /// [`Answers::owe`] through `host`, uncounted.
    fn owe_through(&self, host: &CellHost<AppCell<S>>, answer: Answer, room: Option<Room>) {
        let slot = Arc::clone(&answer.seat.slot);
        let tenant = answer.tenant.clone();
        if let Err(refusal) = host.owe(&tenant, message(answer), slot, room) {
            lgwks_std::trace::debug!(%refusal, tenant = &*tenant, "app: nobody is left to hear a refusal");
        }
    }
}

/// `answer` as the message its `on` handler receives.
fn message(answer: Answer) -> AppMessage {
    AppMessage::On {
        tenant: answer.tenant,
        input: OnInput::new(answer.reply_to, answer.result),
        principal: answer.asker,
    }
}

impl<S> Feedback for Answers<S>
where
    S: Clone + Default + PartialEq + Send + 'static,
{
    fn feed(&self, answer: Answer, room: Room) {
        let Some(host) = self.host(&answer.tenant, &answer.seat) else {
            self.unfed();
            return;
        };
        let Answer {
            tenant,
            asker,
            reply_to,
            result,
            seat,
        } = answer;
        let sent = AppMessage::On {
            tenant: tenant.clone(),
            input: OnInput::new(reply_to.clone(), result),
            principal: asker.clone(),
        };
        let slot = Arc::clone(&seat.slot);
        let sent = host.answer(&tenant, sent, slot, room, self.patience);
        let (cap, room) = match sent {
            Ok(()) => {
                self.answered.fetch_add(1, Ordering::Release);
                return;
            }
            Err(AnswerRefused::Closed) => {
                self.unfed();
                return;
            }
            Err(AnswerRefused::TooLarge(room)) => {
                seat.settle(
                    502,
                    b"the answer is past the host's ceiling; retry with the request's key",
                );
                (ANSWER_CAP, room)
            }
            Err(AnswerRefused::Full(room)) => {
                seat.settle(
                    503,
                    b"the host could not take the answer; retry with the request's key",
                );
                (MAILBOX_CAP, room)
            }
        };
        let owed = Answer {
            tenant: tenant.clone(),
            asker,
            reply_to,
            result: EffectResult::Refused(Cap::new(cap)),
            seat,
        };
        self.owe_through(&host, owed, room);
        self.unfed();
        // Last, so that a subscriber that panics here takes no refusal with it.
        lgwks_std::trace::warn!(
            tenant = &*tenant,
            cap,
            "app: an effect ran and its answer was lost; its handler is told"
        );
    }

    fn refuse(&self, answer: Answer, room: Room) {
        self.owe(answer, Some(room));
    }

    fn unfed(&self) {
        self.refused.fetch_add(1, Ordering::Release);
    }
}
