//! What a failed tick means, as a program rather than as prose.
//!
//! This is the example `docs/guides/lgwks-bot/failures-example.md` shows, kept where the
//! workspace gate compiles and runs it: the guide's claims about a partial run,
//! about an unchanged source, and about what is still owed are assertions here,
//! so a change in `tick`'s behaviour breaks the build instead of silently
//! invalidating the page an operator reads at three in the morning.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use lgwks_bot::cap::{Auth, Cap};
use lgwks_bot::ecs::EcsError;
use lgwks_bot::error::{DispatchCertainty, KernelError};
use lgwks_bot::gate::GrantSet;
use lgwks_bot::spec::Bot;
use lgwks_bot::spec::{AbandonReason, TransitionHold};
use lgwks_bot::verb::{EffectLifetime, Execute, Observe};

/// Why the program failed.
#[derive(Debug)]
enum TickFailure {
    /// The bot refused to build.
    Build(EcsError),
    /// The tick that had to fail reported success.
    Succeeded(usize),
}

impl std::fmt::Display for TickFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Build(ref cause) => write!(formatter, "the bot did not build: {cause}"),
            Self::Succeeded(fired) => {
                write!(formatter, "the second action was reported as {fired} fired")
            }
        }
    }
}

impl std::error::Error for TickFailure {}

impl From<EcsError> for TickFailure {
    fn from(cause: EcsError) -> Self {
        Self::Build(cause)
    }
}

/// A source whose value the test drives by hand.
struct Reading(Arc<AtomicU32>);

impl Observe for Reading {
    type Output = u32;

    fn required_caps(&self) -> &[Cap] {
        &[]
    }

    async fn poll(&self, call: (Auth, ())) -> Result<u32, EcsError> {
        call.0.check(self.required_caps())?;
        Ok(self.0.load(Ordering::SeqCst))
    }

    fn domain_id(&self) -> &str {
        "test::reading"
    }
}

/// Counts its own successful runs.
struct Count(Arc<AtomicU32>);

impl Execute for Count {
    type Input = u32;
    type Output = ();

    fn required_caps(&self) -> &[Cap] {
        &[]
    }

    fn effect_lifetime(&self) -> EffectLifetime {
        EffectLifetime::Local
    }

    async fn execute_action(&self, call: (Auth, &u32)) -> Result<(), EcsError> {
        call.0.check(self.required_caps())?;
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn domain_id(&self) -> &str {
        "test::count"
    }
}

/// Fails with `DomainError`: the effect did not happen, so a retry is a retry.
struct Fail;

impl Execute for Fail {
    type Input = u32;
    type Output = ();

    fn required_caps(&self) -> &[Cap] {
        &[]
    }

    fn effect_lifetime(&self) -> EffectLifetime {
        EffectLifetime::Local
    }

    async fn execute_action(&self, call: (Auth, &u32)) -> Result<(), EcsError> {
        call.0.check(self.required_caps())?;
        lgwks_std::trace::debug!("execute_action: returns EcsError::Kernel");
        Err(EcsError::Kernel(KernelError::DomainError {
            domain: "test::fail".into(),
            certainty: DispatchCertainty::NotDelivered,
            cause: "the second action refused".into(),
        }))
    }

    fn domain_id(&self) -> &str {
        "test::fail"
    }
}

fn main() -> Result<(), TickFailure> {
    let value = Arc::new(AtomicU32::new(0));
    let counted = Arc::new(AtomicU32::new(0));
    let mut bot = Bot::builder("two-actions")
        .observe(Reading(Arc::clone(&value)))
        .on(|_: &u32| true, Count(Arc::clone(&counted)))
        .on(|_: &u32| true, Fail)
        .build(&GrantSet::empty())?;

    // Deliberately not `expect_err`: the workspace forbids `expect` on a
    // recoverable path, and this is one — a tick that returns `Ok` here is the
    // assertion failing, which is what the arm reports.
    let error = match bot.tick() {
        Ok(fired) => {
            let refusal = Err(TickFailure::Succeeded(fired));
            lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "main: returning an error to the caller");
            return refusal;
        }
        Err(error) => error,
    };
    assert!(
        matches!(error, EcsError::Kernel(KernelError::DomainError { .. })),
        "got {error:?}"
    );
    assert_eq!(
        counted.load(Ordering::SeqCst),
        1,
        "the action before the failure already ran"
    );

    // The source holds still, and the refused entry is attempted again anyway:
    // the work is recorded, not re-derived from the change filter. The action
    // ahead of it has already succeeded and is not replayed to get there.
    assert!(
        matches!(
            bot.tick(),
            Err(EcsError::Kernel(KernelError::DomainError { .. }))
        ),
        "a refused action is retried while it has budget"
    );
    assert_eq!(
        counted.load(Ordering::SeqCst),
        1,
        "and the acknowledged effect is not replayed"
    );

    // Third attempt: the budget is spent, and the tick reports the action's own
    // error while `pending` names the entry it gave up on.
    assert!(
        matches!(
            bot.tick(),
            Err(EcsError::Kernel(KernelError::DomainError { .. }))
        ),
        "the last attempt of the budget still reports the refusal"
    );
    let pending = bot.pending();
    assert_eq!(
        pending.len(),
        1,
        "one entry is left owing an answer: {pending:?}"
    );
    let hold = pending.first().map(|entry| entry.hold());
    assert!(
        matches!(
            hold,
            Some(TransitionHold::Abandoned {
                reason: AbandonReason::AttemptsExhausted { .. },
                ..
            })
        ),
        "it was given up on, not quietly dropped: {hold:?}"
    );
    // And the chain is not clean while it stands. The abandoned entry asks the
    // tick for nothing — it will not be attempted again — but it is work nobody
    // resolved, and the entry behind a prerequisite that was given up on is not
    // work that may proceed either. A tick that returned `Ok` here would be
    // reporting a handled transition over a ledger that says otherwise.
    assert!(
        matches!(bot.tick(), Err(EcsError::PendingTransition { .. })),
        "an abandoned entry is never a clean tick"
    );

    // A new source value is new work — for the entries that were not given up
    // on. The abandoned entry is a barrier to what follows it: it is not
    // retried merely because the source moved, and nothing behind it is
    // attempted either, so the tick reports the chain as still unresolved even
    // though the first entry ran again.
    value.store(1, Ordering::SeqCst);
    assert!(
        matches!(bot.tick(), Err(EcsError::PendingTransition { .. })),
        "the new revision runs its work and still reports the abandonment"
    );
    assert_eq!(
        counted.load(Ordering::SeqCst),
        2,
        "the first entry ran once for each revision, and the abandoned second \
         entry was not retried"
    );
    Ok(())
}
