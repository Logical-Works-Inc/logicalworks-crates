//! The one way a shipped domain runs blocking work on the pool it owns
//! (ADR 0119), and reads a job that ended without its value (ADR 0120).

use lgwks_std::task::{BlockingPool, JoinError};

use crate::error::{DispatchCertainty, KernelError};

/// Run `job` on `pool` for `domain` and await its value.
///
/// A pool that refuses the job, or drops it unrun, ran nothing: `unrun` says
/// whether the domain reads a full pool as permanent or as the next tick's. A
/// job that panicked did run, so `panicked` builds the failure that says what
/// that establishes about the domain's effect: [`delivered_nothing`] for a
/// read, [`may_have_delivered`] for a post.
pub(crate) async fn run<T: Send + 'static>(
    pool: &BlockingPool,
    domain: &str,
    unrun: DispatchCertainty,
    panicked: impl FnOnce(String) -> KernelError,
    job: impl FnOnce() -> T + Send + 'static,
) -> Result<T, KernelError> {
    let handle = match pool.try_spawn_blocking(job) {
        Ok(handle) => handle,
        Err(error) => {
            let refusal = refused(
                domain,
                unrun,
                format!("no thread was available for the job: {error}"),
            );
            lgwks_std::trace::debug!(error = ?refusal, "domain: the blocking pool did not run the job");
            return Err(refusal);
        }
    };
    match handle.await {
        Ok(value) => Ok(value),
        Err(ended) => {
            let failure = ended_without_value(&ended, domain, unrun, panicked);
            lgwks_std::trace::debug!(error = ?failure, "domain: the blocking job ended without its value");
            Err(failure)
        }
    }
}

/// What a job that ended without its value establishes: a job the pool
/// refused or dropped unrun ran nothing, so it is the domain's `unrun`
/// refusal, and a job that panicked did run, so `panicked` says what that
/// means for the domain's effect.
pub(crate) fn ended_without_value(
    ended: &JoinError,
    domain: &str,
    unrun: DispatchCertainty,
    panicked: impl FnOnce(String) -> KernelError,
) -> KernelError {
    match *ended {
        JoinError::Refused(_) | JoinError::Abandoned => refused(domain, unrun, ended.to_string()),
        // A panic, a second poll, or an ending added later: the job may have
        // run, so the domain cannot claim it sent nothing.
        JoinError::Panicked | JoinError::Polled | _ => panicked(ended.to_string()),
    }
}

/// The domain's refusal of a job it never ran.
fn refused(domain: &str, unrun: DispatchCertainty, cause: String) -> KernelError {
    KernelError::DomainError {
        domain: domain.to_owned(),
        certainty: unrun,
        cause,
    }
}

/// The failure of a job that sends nothing (a stat, a read, a GET) and
/// panicked: nothing reached a peer, so a retry is a retry.
pub(crate) fn delivered_nothing(domain: &str) -> impl FnOnce(String) -> KernelError + '_ {
    move |cause| KernelError::DomainError {
        domain: domain.to_owned(),
        certainty: DispatchCertainty::NotDelivered,
        cause,
    }
}

/// Run an effect's job (a post) on `pool` for `domain`: a job the pool never
/// ran sent nothing, so it is the domain's `Refused`; a job that panicked may
/// have reached its peer, so it is [`KernelError::EffectIndeterminate`]. Every
/// shipped post runs through here, so no call site picks its own reading.
#[cfg(feature = "net")]
pub(crate) async fn run_effect<T: Send + 'static>(
    pool: &BlockingPool,
    domain: &str,
    job: impl FnOnce() -> T + Send + 'static,
) -> Result<T, KernelError> {
    run(
        pool,
        domain,
        DispatchCertainty::Refused,
        may_have_delivered(domain),
        job,
    )
    .await
}

/// The failure of a job that sends an effect (a post) and panicked: the peer
/// may hold the effect, so it is indeterminate, never a domain error.
#[cfg(feature = "net")]
pub(crate) fn may_have_delivered(domain: &str) -> impl FnOnce(String) -> KernelError + '_ {
    move |cause| KernelError::EffectIndeterminate {
        domain: domain.to_owned(),
        cause,
    }
}
