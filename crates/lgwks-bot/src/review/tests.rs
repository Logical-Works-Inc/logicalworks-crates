//! Unit tests for how a review run settles when its verification read fails.

use super::*;

use std::sync::Arc;

/// The crate's test idiom: `Result` and `?`, real values in every assert.
type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The head a verify failure is about.
const HEAD: &str = "1111111111111111111111111111111111111111";

/// A verify step abandoned to its deadline, as the read-back reports it.
///
/// The exact failure the fix classifies: the read never answered, so the
/// outcome must retain what the publish proved rather than fail the run.
fn timed_out() -> FlowError {
    FlowError::TimedOut {
        at: Arc::from("verify"),
        after: Duration::from_secs(1),
    }
}

#[test]
fn a_verify_timeout_after_a_successful_publish_keeps_the_id() -> TestResult {
    let reviewed = CommitId::new(HEAD)?;
    let error = timed_out();
    let ReviewOutcome::Unverified {
        review_id,
        commit_id,
        reason,
    } = verify_failed_outcome(Some(9001), reviewed, &error)
    else {
        return Err("a verify timeout after a publish is Unverified, never a run failure".into());
    };
    assert_eq!(
        review_id, 9001,
        "the applied review id is retained for reconciliation"
    );
    assert_eq!(
        commit_id.as_str(),
        HEAD,
        "the outcome stays pinned to the reviewed commit"
    );
    assert!(
        reason.contains("no second review was created"),
        "the outcome forbids the duplicate the module exists to prevent"
    );
    Ok(())
}

#[test]
fn a_verify_timeout_with_no_publish_is_unknown() -> TestResult {
    let reviewed = CommitId::new(HEAD)?;
    let error = timed_out();
    let ReviewOutcome::Unknown { commit_id, reason } =
        verify_failed_outcome(None, reviewed, &error)
    else {
        return Err("a verify timeout with no publish is Unknown, never a run failure".into());
    };
    assert_eq!(
        commit_id.as_str(),
        HEAD,
        "the outcome stays pinned to the reviewed commit"
    );
    assert!(
        reason.contains("no second review was created"),
        "the outcome forbids the duplicate the module exists to prevent"
    );
    Ok(())
}
