//! The saboteur: every variant a layer raises, sent up the real chain, must
//! land in exactly one arm of `BotError`, keep its name, and answer as the
//! table says. The tables below are the hand-written ones; a variant added to a
//! layer without a row here is a variant this sweep does not yet cover.

use std::time::Duration;

use lgwks_runtime::app_error::BotError;
use lgwks_runtime::ecs::EcsError;
use lgwks_runtime::error::{DispatchCertainty, RetryClass};
use lgwks_runtime::script::FlowError;

use super::{DRAWS, Hash, TestResult, arms, hostile, layer_of, path, reading, refuse, replays};
use crate::sim::{Rng, Trace};

/// One row a variant table yields: the error in its arm, the variant's name,
/// and whether the table says a plain retry is safe.
type Row = (BotError, &'static str, bool);

/// What a table builds a row over: text, a number and a clock reading.
struct Over<'a> {
    /// Free text for the variant's string fields.
    text: &'a str,
    /// A count or an index.
    number: u16,
    /// A clock reading.
    clock: Duration,
}

/// A variant table: row `row` built over `over`, or `None` past the table.
type Table = fn(u32, &Over<'_>) -> Option<Row>;

/// The world-layer variant `row`, or `None` past the table.
fn world(row: u32, over: &Over<'_>) -> Option<Row> {
    let owned = String::from(over.text);
    let (count, clock) = (usize::from(over.number), over.clock);
    let (error, name, retry) = match row {
        0 => (
            EcsError::IncompleteSpec {
                field: "name",
                cause: owned,
            },
            "IncompleteSpec",
            false,
        ),
        1 => (
            EcsError::UnregisteredDomain { domain: owned },
            "UnregisteredDomain",
            false,
        ),
        2 => (
            EcsError::DuplicateDomain {
                domain: owned,
                role: "source",
                first: 0,
                second: count,
            },
            "DuplicateDomain",
            false,
        ),
        3 => (
            EcsError::SpecTooLarge {
                bytes: count,
                limit: 1024,
            },
            "SpecTooLarge",
            false,
        ),
        4 => (
            EcsError::MalformedSpec { cause: owned },
            "MalformedSpec",
            false,
        ),
        5 => (
            EcsError::UnsupportedSpecVersion {
                found: u32::from(over.number),
                supported: 1,
            },
            "UnsupportedSpecVersion",
            false,
        ),
        6 => (
            EcsError::UnknownCondition {
                condition: owned.clone(),
                argument_parse: owned,
            },
            "UnknownCondition",
            false,
        ),
        7 => (EcsError::TickInsideRuntime, "TickInsideRuntime", false),
        8 => (
            EcsError::PollStalled {
                chain: count,
                deadline: clock,
            },
            "PollStalled",
            true,
        ),
        9 => (
            EcsError::PollDeadlineUnbounded { deadline: clock },
            "PollDeadlineUnbounded",
            false,
        ),
        10 => (
            EcsError::PollDeadlineExceeded {
                deadline: clock,
                ceiling: clock,
            },
            "PollDeadlineExceeded",
            false,
        ),
        11 => (
            EcsError::EvaluateError { cause: owned },
            "EvaluateError",
            false,
        ),
        12 => (
            EcsError::TypeMismatch {
                site: "saboteur",
                chain: Some(count),
                expected: "u32",
                observed: "String",
            },
            "TypeMismatch",
            false,
        ),
        _ => return None,
    };
    Some((BotError::from(error), name, retry))
}

/// The script-layer variant `row`, or `None` past the table.
fn flow(row: u32, over: &Over<'_>) -> Option<Row> {
    let owned = String::from(over.text);
    let at = path(&format!("sync/each:page#{}", over.number));
    let hex = format!("{:04x}", over.number);
    let (error, name, retry) = match row {
        0 => (FlowError::Cancelled { at }, "Cancelled", false),
        1 => (
            FlowError::TimedOut {
                at,
                after: over.clock,
            },
            "TimedOut",
            true,
        ),
        2 => (FlowError::Failed { at, reason: owned }, "Failed", false),
        3 => (
            FlowError::Transient { at, reason: owned },
            "Transient",
            true,
        ),
        4 => (
            FlowError::TooDeep {
                at,
                limit: over.number,
            },
            "TooDeep",
            false,
        ),
        5 => (
            FlowError::InvalidTenant { reason: "empty" },
            "InvalidTenant",
            false,
        ),
        6 => (
            FlowError::InvalidName { reason: "too long" },
            "InvalidName",
            false,
        ),
        7 => (
            FlowError::InvalidRequestKey { reason: "nul" },
            "InvalidRequestKey",
            false,
        ),
        8 => (
            FlowError::InvalidBusinessKey { reason: "empty" },
            "InvalidBusinessKey",
            false,
        ),
        9 => (
            FlowError::InvalidBound {
                what: "fan_out",
                value: u64::from(over.number),
                max: 64,
            },
            "InvalidBound",
            false,
        ),
        10 => (FlowError::Graph { at, reason: owned }, "Graph", false),
        11 => (
            FlowError::Justified {
                at,
                rule: owned.clone(),
                reason: owned,
            },
            "Justified",
            false,
        ),
        12 => (
            FlowError::ApprovalDenied { at, id: hex },
            "ApprovalDenied",
            false,
        ),
        13 => (
            FlowError::ApprovalExpired { at, id: hex },
            "ApprovalExpired",
            false,
        ),
        14 => (
            FlowError::NeedsApproval { at, want: hex },
            "NeedsApproval",
            false,
        ),
        15 => (
            FlowError::Parked {
                at,
                id: hex.clone(),
                digest: hex,
                expires_at: u64::from(over.number),
            },
            "Parked",
            false,
        ),
        _ => return None,
    };
    Some((BotError::from(error), name, retry))
}

/// One variant table, swept by seed: every row lands in `layer`'s arm alone,
/// keeps its name under `arm`, and answers as the table says.
fn sweep(seed: u64, table: Table, layer: &str, arm: &str) -> Hash {
    let mut rng = Rng::new(seed);
    let mut trace = Trace::new();
    let mut rows = 0_u32;
    let empty = Over {
        text: "",
        number: 0,
        clock: Duration::ZERO,
    };
    while table(rows, &empty).is_some() {
        rows = rows.saturating_add(1);
    }
    assert!(
        rows >= 11,
        "{arm}: the table names the whole layer, not {rows}"
    );
    for round in 0..DRAWS {
        for row in 0..rows {
            let text = hostile(&mut rng);
            let number = u16::try_from(rng.below(1 << 16))?;
            let clock = reading(&mut rng);
            let over = Over {
                text: &text,
                number,
                clock,
            };
            let Some((error, name, retry)) = table(row, &over) else {
                return refuse(format!("{arm}: row {row} vanished"));
            };
            let at = format!("seed {seed:#x} round {round} {arm}::{name}");
            let (certainty, class) = if retry {
                (DispatchCertainty::NotDelivered, RetryClass::Safe)
            } else {
                (DispatchCertainty::Refused, RetryClass::Never)
            };
            assert_eq!(arms(&error), 1, "{at}: one arm");
            assert_eq!(layer_of(&error), layer, "{at}: arm");
            let debug = format!("{error:?}");
            assert!(
                debug.starts_with(&format!("{arm}({name}")),
                "{at}: name kept"
            );
            assert_eq!(error.dispatch_certainty(), certainty, "{at}: certainty");
            assert_eq!(error.retry_class(), class, "{at}: class");
            let line = error.to_string();
            assert!(
                !line.chars().any(char::is_control),
                "{at}: one escaped line"
            );
            trace.record(name);
            trace.record(&line);
        }
    }
    Ok(trace.hash())
}

/// Every world variant lands in `BotError::World` and nowhere else.
pub(super) fn sim_saboteur_world(seed: u64) -> Hash {
    sweep(seed, world, "world", "World")
}

/// Every script variant lands in its own arm and nowhere else.
pub(super) fn sim_saboteur_flow(seed: u64) -> Hash {
    sweep(seed, flow, "script", "Script")
}

#[test]
/// The saboteur sends every world-layer variant up and finds none in two arms.
fn sim_error_layers_saboteur_every_world_variant_maps_to_one_arm() -> TestResult {
    replays(sim_saboteur_world)
}

#[test]
/// The saboteur sends every script variant up and finds none astray.
fn sim_error_layers_saboteur_every_flow_variant_maps_to_one_arm() -> TestResult {
    replays(sim_saboteur_flow)
}
