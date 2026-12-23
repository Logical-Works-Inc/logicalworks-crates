//! One typed error per layer (#990, ADR 0061): a lower layer's failure rides up
//! through each layer that wraps it by `From`, unchanged, and the app layer's
//! `BotError` names the layer that raised it.
//!
//! The tables are written from the documented vocabulary: which failure a caller
//! may repeat, and which one is final.

use std::error::Error;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use lgwks_runtime::app_error::BotError;
use lgwks_runtime::ecs::EcsError;
use lgwks_runtime::error::{DispatchCertainty, KernelError, RetryClass};
use lgwks_runtime::script::FlowError;
use lgwks_runtime::task::StoreError;

/// Untrusted text holding every control a log line or a terminal acts on.
const HOSTILE: &str = "a\nb\rc\td\u{1b}[2J\u{0}\u{7f}\u{85} é✓";

/// Hold `error` to its answer, and its line to one line with no live control.
fn answers(error: &BotError, certainty: DispatchCertainty, class: RetryClass) {
    assert_eq!(error.dispatch_certainty(), certainty, "{error:?}");
    assert_eq!(error.retry_class(), class, "{error:?}");
    let line = error.to_string();
    assert!(!line.is_empty(), "{error:?}");
    assert!(!line.chars().any(char::is_control), "{line:?}");
}

#[test]
/// A kernel failure that `?` carries into the app layer is the same failure:
/// same variant inside, same class, same certainty, same line.
fn a_kernel_failure_wraps_into_the_app_error_unchanged() {
    let kernel = KernelError::EffectIndeterminate {
        domain: String::from("gh::merge"),
        cause: String::from("timed out"),
    };
    let line = kernel.to_string();
    let wrapped = BotError::from(kernel);
    assert!(
        matches!(
            wrapped,
            BotError::Kernel(KernelError::EffectIndeterminate { .. })
        ),
        "the kernel failure must ride in the Kernel arm: {wrapped}"
    );
    assert_eq!(wrapped.to_string(), line);
    assert_eq!(wrapped.retry_class(), RetryClass::RequiresEvidence);
    assert_eq!(wrapped.dispatch_certainty(), DispatchCertainty::Unsettled);
}

#[test]
/// The world layer wraps into its own arm, never the kernel's, so a consumer
/// matches on the layer first.
fn a_world_failure_wraps_into_the_app_error_by_layer() {
    let world = BotError::from(EcsError::TickInsideRuntime);
    assert!(matches!(
        world,
        BotError::World(EcsError::TickInsideRuntime)
    ));
    assert_eq!(world.retry_class(), RetryClass::Never);
}

#[test]
/// A flow failure wraps into the script arm with its location and class.
fn a_flow_failure_wraps_into_the_app_error_by_layer() {
    let flow = FlowError::transient("the peer hung up");
    let line = flow.to_string();
    let wrapped = BotError::from(flow);
    assert!(
        matches!(wrapped, BotError::Script(FlowError::Transient { .. })),
        "a flow failure must ride in the Script arm: {wrapped}"
    );
    assert_eq!(wrapped.to_string(), line);
    assert_eq!(wrapped.retry_class(), RetryClass::Safe);
    assert_eq!(
        wrapped.dispatch_certainty(),
        DispatchCertainty::NotDelivered
    );
}

#[test]
/// A kernel failure `?`-carried into a flow rides through the world layer, so
/// the flow reports what the verb reported and the class it had.
fn a_kernel_failure_reaches_a_flow_through_the_world_layer() {
    let kernel = KernelError::DomainError {
        domain: String::from("gh::pr_status"),
        certainty: DispatchCertainty::NotDelivered,
        cause: String::from("connection refused"),
    };
    let line = kernel.to_string();
    let flow = FlowError::from(kernel);
    let carried = if let FlowError::Bot { ref source, .. } = flow {
        matches!(**source, EcsError::Kernel(_))
    } else {
        false
    };
    assert!(
        carried,
        "the kernel failure must ride through the world: {flow}"
    );
    assert_eq!(flow.at(), "", "unlocated until the boundary fills the path");
    assert!(
        flow.is_retryable(),
        "a not-delivered failure is a plain retry"
    );
    assert_eq!(flow.retry_class(), RetryClass::Safe);
    assert!(flow.to_string().ends_with(&line), "{flow}");
}

#[test]
/// Whichever layers carry a kernel failure up, the answer is the kernel's, and
/// the words in its cause never change it.
fn a_kernel_failure_keeps_its_answer_on_every_route() {
    let table = [
        (DispatchCertainty::Refused, RetryClass::Never),
        (DispatchCertainty::NotDelivered, RetryClass::Safe),
        (DispatchCertainty::Unsettled, RetryClass::RequiresEvidence),
        (DispatchCertainty::Occurred, RetryClass::Never),
    ];
    for (certainty, class) in table {
        for cause in ["timed out, retry me", "PERMANENT: never retry", HOSTILE] {
            let failure = || KernelError::DomainError {
                domain: String::from("gh::merge"),
                certainty,
                cause: String::from(cause),
            };
            answers(&BotError::from(failure()), certainty, class);
            answers(&BotError::from(EcsError::from(failure())), certainty, class);
            answers(
                &BotError::from(FlowError::from(failure())),
                certainty,
                class,
            );
        }
    }
}

#[test]
/// A stalled poll may run again; every other refusal of the world is final.
fn every_world_refusal_but_a_stalled_poll_is_final() {
    let text = || String::from(HOSTILE);
    let second = Duration::from_secs(1);
    let stalled = EcsError::PollStalled {
        chain: 3,
        deadline: second,
    };
    answers(
        &BotError::from(stalled),
        DispatchCertainty::NotDelivered,
        RetryClass::Safe,
    );
    let refusals = [
        EcsError::IncompleteSpec {
            field: "name",
            cause: text(),
        },
        EcsError::UnregisteredDomain { domain: text() },
        EcsError::DuplicateDomain {
            domain: text(),
            role: "source",
            first: 0,
            second: 1,
        },
        EcsError::SpecTooLarge {
            bytes: 2048,
            limit: 1024,
        },
        EcsError::MalformedSpec { cause: text() },
        EcsError::UnsupportedSpecVersion {
            found: 2,
            supported: 1,
        },
        EcsError::UnknownCondition {
            condition: text(),
            argument_parse: text(),
        },
        EcsError::TickInsideRuntime,
        EcsError::PollDeadlineUnbounded { deadline: second },
        EcsError::PollDeadlineExceeded {
            deadline: second,
            ceiling: second,
        },
        EcsError::EvaluateError { cause: text() },
        EcsError::TypeMismatch {
            site: "a chain",
            chain: Some(3),
            expected: "u32",
            observed: "String",
        },
    ];
    for refusal in refusals {
        answers(
            &BotError::from(refusal),
            DispatchCertainty::Refused,
            RetryClass::Never,
        );
    }
}

#[test]
/// A timeout and a transient failure may be repeated; a stop, a spent retry, a
/// refused name, a withheld approval and a broken store are final.
fn every_flow_refusal_but_a_timeout_or_a_transient_is_final() {
    let at = || Arc::<str>::from("sync/each:page#7");
    let text = || String::from(HOSTILE);
    // An approval's id and digest are the runtime's own hex, never a caller's text.
    let hex = || String::from("00ff:0a1b");
    let repeatable = [
        FlowError::TimedOut {
            at: at(),
            after: Duration::from_secs(30),
        },
        FlowError::Transient {
            at: at(),
            reason: text(),
        },
    ];
    for failure in repeatable {
        answers(
            &BotError::from(failure),
            DispatchCertainty::NotDelivered,
            RetryClass::Safe,
        );
    }
    let refusals = [
        FlowError::Cancelled { at: at() },
        FlowError::Exhausted {
            at: at(),
            attempts: 3,
            last: Box::new(FlowError::transient(HOSTILE)),
        },
        FlowError::Throttled {
            at: at(),
            attempts: 3,
            last: Box::new(FlowError::transient(HOSTILE)),
        },
        FlowError::Failed {
            at: at(),
            reason: text(),
        },
        FlowError::TooDeep {
            at: at(),
            limit: 64,
        },
        FlowError::InvalidTenant { reason: "empty" },
        FlowError::InvalidName { reason: "too long" },
        FlowError::InvalidRequestKey { reason: "nul" },
        FlowError::InvalidBusinessKey { reason: "empty" },
        FlowError::InvalidBound {
            what: "fan_out",
            value: 65,
            max: 64,
        },
        FlowError::Graph {
            at: at(),
            reason: text(),
        },
        FlowError::Justified {
            at: at(),
            rule: text(),
            reason: text(),
        },
        FlowError::ApprovalDenied {
            at: at(),
            id: hex(),
        },
        FlowError::ApprovalExpired {
            at: at(),
            id: hex(),
        },
        FlowError::NeedsApproval {
            at: at(),
            want: hex(),
        },
        FlowError::Parked {
            at: at(),
            id: hex(),
            digest: hex(),
            expires_at: 1,
        },
        FlowError::from(StoreError::Corrupt { at: 9 }),
        FlowError::from(StoreError::ForeignTenant {
            owner: text(),
            asked: text(),
        }),
    ];
    for refusal in refusals {
        answers(
            &BotError::from(refusal),
            DispatchCertainty::Refused,
            RetryClass::Never,
        );
    }
}

#[test]
/// An io failure `?`-carried into a flow is repeated only when its kind names a
/// moment (a timeout, a dropped connection), never when it names a fact.
fn an_io_failure_is_repeated_only_when_its_kind_names_a_moment() {
    use io::ErrorKind as Kind;
    let moments = [
        Kind::TimedOut,
        Kind::Interrupted,
        Kind::WouldBlock,
        Kind::ConnectionReset,
        Kind::ConnectionAborted,
        Kind::ConnectionRefused,
        Kind::NotConnected,
        Kind::BrokenPipe,
        Kind::UnexpectedEof,
    ];
    let facts = [
        Kind::NotFound,
        Kind::PermissionDenied,
        Kind::InvalidData,
        Kind::AlreadyExists,
        Kind::InvalidInput,
        Kind::WriteZero,
        Kind::Other,
    ];
    let retryable = |kind: Kind| FlowError::from(io::Error::new(kind, HOSTILE)).is_retryable();
    for kind in moments {
        assert!(retryable(kind), "{kind:?} is a moment");
    }
    for kind in facts {
        assert!(!retryable(kind), "{kind:?} is a fact");
    }
}

#[test]
/// `source()` walks from a spent retry down to the disk's own error, so a caller
/// can read the io kind under every layer that wrapped it.
fn the_source_chain_reaches_the_disk_error_under_a_spent_retry() {
    let disk = StoreError::Storage {
        cause: io::Error::new(io::ErrorKind::StorageFull, "no space left"),
    };
    let spent = BotError::from(FlowError::Exhausted {
        at: Arc::from("retry"),
        attempts: 3,
        last: Box::new(FlowError::from(disk)),
    });
    let mut links = Vec::new();
    let mut next = spent.source();
    while let Some(link) = next {
        links.push(link);
        next = link.source();
    }
    assert_eq!(links.len(), 3, "the flow, the store, the disk: {links:?}");
    assert!(links.first().is_some_and(|link| link.is::<FlowError>()));
    assert!(links.get(1).is_some_and(|link| link.is::<StoreError>()));
    let kind = links
        .last()
        .and_then(|link| link.downcast_ref::<io::Error>())
        .map(io::Error::kind);
    assert_eq!(kind, Some(io::ErrorKind::StorageFull));
}
