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
    let refused = |cause: String| {
        let refusal = KernelError::DomainError {
            domain: domain.to_owned(),
            certainty: unrun,
            cause,
        };
        lgwks_std::trace::debug!(error = ?refusal, "domain: the blocking pool did not run the job");
        refusal
    };
    let handle = pool
        .try_spawn_blocking(job)
        .map_err(|error| refused(format!("no thread was available for the job: {error}")))?;
    match handle.await {
        Ok(value) => Ok(value),
        Err(ended @ (JoinError::Refused(_) | JoinError::Abandoned)) => {
            Err(refused(ended.to_string()))
        }
        Err(ended) => {
            let failure = panicked(ended.to_string());
            lgwks_std::trace::debug!(error = ?failure, "domain: the blocking job ended without its value");
            Err(failure)
        }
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

/// The failure of a job that sends an effect (a post) and panicked: the peer
/// may hold the effect, so it is indeterminate, never a domain error.
#[cfg(feature = "net")]
pub(crate) fn may_have_delivered(domain: &str) -> impl FnOnce(String) -> KernelError + '_ {
    move |cause| KernelError::EffectIndeterminate {
        domain: domain.to_owned(),
        cause,
    }
}
