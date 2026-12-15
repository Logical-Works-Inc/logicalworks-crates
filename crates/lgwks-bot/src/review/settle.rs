//! How a review run settles: the outcome each verification answer leads to.
//!
//! The publish step may land and lose its answer, so the run never decides
//! from the write alone. These classifiers turn the read-back (or its failure)
//! into a [`ReviewOutcome`], and none of them ever creates a second review.

use super::{CommitId, FlowError, ReviewOutcome, ReviewPayload, ReviewRecord};

/// An effect the run could not observe. With an id the create returned, the
/// effect is *applied* and the id is retained as [`ReviewOutcome::Unverified`];
/// with none, the effect is [`ReviewOutcome::Unknown`]. `applied` words the
/// first case from the id, `lost` the second; both close by saying no second
/// review was created, because none ever is.
fn unobserved(
    created_id: Option<u64>,
    reviewed: CommitId,
    applied: impl FnOnce(u64) -> String,
    lost: &str,
) -> ReviewOutcome {
    match created_id {
        Some(review_id) => ReviewOutcome::Unverified {
            review_id,
            commit_id: reviewed,
            reason: format!(
                "{}; the applied review id is retained and no second review was created",
                applied(review_id)
            ),
        },
        None => ReviewOutcome::Unknown {
            commit_id: reviewed,
            reason: format!("{lost}; no second review was created"),
        },
    }
}

/// The outcome when the verification read itself fails — a timeout or a stop —
/// rather than answering with a classifiable refusal.
///
/// A failed read is never a run failure, and it never retries the create.
pub(super) fn verify_failed_outcome(
    created_id: Option<u64>,
    reviewed: CommitId,
    error: &FlowError,
) -> ReviewOutcome {
    unobserved(
        created_id,
        reviewed,
        |review_id| {
            format!(
                "the review {review_id} was created but the verification read could not be \
                 completed ({error})"
            )
        },
        &format!(
            "the publication response was lost and the verification read could not be \
             completed ({error})"
        ),
    )
}

/// The outcome when the read-back lost permission.
pub(super) fn denied_outcome(
    id: Option<u64>,
    reviewed: CommitId,
    status: u16,
    why: &str,
) -> ReviewOutcome {
    unobserved(
        id,
        reviewed,
        |_| {
            format!(
                "the review was created but the read-back lost permission (HTTP {status}): {why}"
            )
        },
        &format!(
            "the publication outcome could not be established, because the read lost \
             permission (HTTP {status}): {why}"
        ),
    )
}

/// The outcome the reconciliation read established, with the commit it was about.
pub(super) fn settle(
    found: &Reconcile,
    created_id: Option<u64>,
    reviewed: CommitId,
) -> Result<ReviewOutcome, FlowError> {
    match *found {
        Reconcile::Verified(id) => Ok(ReviewOutcome::Published {
            review_id: id,
            commit_id: reviewed,
            verified: true,
        }),
        // A draft that landed is a distinct state, not a publication: it was
        // never submitted, and it is not "no effect" either.
        Reconcile::Pending(id) => Ok(ReviewOutcome::Pending {
            review_id: id,
            commit_id: reviewed,
        }),
        // A review whose comments landed only in part is reported with both
        // counts, so recovery targets only what remains rather than re-posting.
        Reconcile::Partial {
            id,
            applied,
            intended,
        } => Ok(ReviewOutcome::Partial {
            review_id: id,
            commit_id: reviewed,
            applied,
            intended,
        }),
        // An id the create returned that the read-back does not agree with is a
        // contradiction; no id at all means the response was lost and the effect
        // may or may not exist. Neither is fixed by posting again.
        Reconcile::None => match created_id {
            Some(id) => Err(FlowError::failed(format!(
                "GitHub accepted review {id} at {reviewed} but the read-back did not return \
                 it as published; no second review was created"
            ))),
            None => Ok(ReviewOutcome::Unknown {
                commit_id: reviewed,
                reason: String::from(
                    "the publication response was lost and the read-back found no matching \
                     review; the review may or may not exist, so nothing was created again",
                ),
            }),
        },
    }
}

/// What the reconciliation read established about this run's publication.
pub(super) enum Reconcile {
    /// The exact intended review was observed, submitted and whole.
    Verified(u64),
    /// A review about the subject landed as an unsubmitted draft.
    Pending(u64),
    /// A submitted review landed with fewer inline comments than intended.
    Partial {
        /// The review id.
        id: u64,
        /// Comments that landed.
        applied: usize,
        /// Comments the run intended.
        intended: usize,
    },
    /// Nothing about this publication was established.
    None,
}

/// Find what `payload` describes among `reviews`, preferring an id a create
/// returned.
///
/// The comparison is the verification: same subject commit, same body, same
/// state, and the intended inline comments all landed. The application marker is
/// deliberately absent — a matching marker locates a candidate, and treating it
/// as proof is the error PR-07 names. A review that landed as an unsubmitted
/// draft, or submitted with only some comments, is recognised as its own state
/// rather than reported as a match or as nothing.
pub(super) fn reconcile(
    reviews: &[ReviewRecord],
    payload: &ReviewPayload,
    created_id: Option<u64>,
) -> Reconcile {
    // A create that returned an id is matched against that exact record first:
    // if GitHub says this id exists and it says the wrong thing, the read-back
    // contradicts the write and no other record is substituted for it.
    if let Some(id) = created_id {
        let Some(record) = reviews.iter().find(|record| record.id() == id) else {
            return Reconcile::None;
        };
        if record.matches(payload) {
            return Reconcile::Verified(id);
        }
        if record.is_pending() && record.matches_subject_body(payload) {
            return Reconcile::Pending(id);
        }
        if record.matches_except_comments(payload) {
            return Reconcile::Partial {
                id,
                applied: record.applied_comments(),
                intended: payload.comments().len(),
            };
        }
        return Reconcile::None;
    }
    // Otherwise: the lost-response path. Find any review that is about this
    // commit, says this body, and is in this state. A review of another commit
    // or another body is not this publication, however similar its marker.
    if let Some(record) = reviews.iter().find(|record| record.matches(payload)) {
        return Reconcile::Verified(record.id());
    }
    if let Some(record) = reviews
        .iter()
        .find(|record| record.is_pending() && record.matches_subject_body(payload))
    {
        return Reconcile::Pending(record.id());
    }
    if let Some(record) = reviews
        .iter()
        .find(|record| record.matches_except_comments(payload))
    {
        return Reconcile::Partial {
            id: record.id(),
            applied: record.applied_comments(),
            intended: payload.comments().len(),
        };
    }
    Reconcile::None
}
