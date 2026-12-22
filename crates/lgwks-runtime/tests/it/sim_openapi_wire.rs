//! Simulation family: the OpenAPI document's maturity words, as a client generator reads them.
//!
//! A route whose schemas are not pinned is `Undocumented`; a client reads that off the wire as
//! `x-doc-status: undocumented`, a `default` response, and the document's own summary of how
//! many operations are documented. Each seed registers a drawn set of routes at drawn
//! maturities, in a drawn order, and the oracle is the draw: every operation carries its own
//! route's word and response shape, the summary counts the draw, no operation or sentence of the
//! document speaks of a retired word, and the registration order moves no byte of the document.

#![cfg(all(feature = "edge", feature = "script"))]

use crate::sim;

use std::error::Error;

use lgwks_runtime::rt::serve::openapi::{AuthPosture, DocStatus, RouteDescriptor, emit_openapi};
use lgwks_runtime::rt::serve::{RouteMethod, TypedRoute};
use lgwks_std::json::Value;

/// What a scenario reports when a precondition did not hold.
type TestResult = Result<(), Box<dyn Error>>;

/// The seed space this family sweeps, and how many bands it is cut into.
const SEEDS: u64 = 64;
const PARTS: u64 = 4;

/// A handler answering `ok` to every request.
async fn ok_body(_tenant: String, _body: Vec<u8>) -> Result<Vec<u8>, (u16, String)> {
    Ok(b"ok".to_vec())
}

/// One drawn route: its path, whether it is a `GET`, and whether its schemas are pinned.
struct Drawn {
    path: String,
    get: bool,
    documented: bool,
}

impl Drawn {
    /// The route this draw describes.
    fn route(&self) -> Result<TypedRoute, Box<dyn Error>> {
        let method = if self.get {
            RouteMethod::Get
        } else {
            RouteMethod::Post
        };
        let status = if self.documented {
            DocStatus::Documented
        } else {
            DocStatus::Undocumented
        };
        let descriptor = RouteDescriptor::new(
            method,
            &self.path,
            &format!("sim_openapi_wire::{}", self.path.trim_start_matches('/')),
            "A route of the OpenAPI wire simulation.",
            AuthPosture::TenantEdge,
            status,
        )?;
        Ok(TypedRoute::new(method, &self.path, ok_body).describe(descriptor))
    }
}

/// One seed: draw routes, emit them twice in two orders, and judge the documents.
fn case(sim: &mut sim::Sim) -> TestResult {
    let count = sim.rng().below(24).saturating_add(1);
    let mut draws = Vec::new();
    for index in 0..count {
        draws.push(Drawn {
            path: format!("/r{index}"),
            get: sim.rng().below(2) == 0,
            documented: sim.rng().below(3) == 0,
        });
    }
    let routes = draws
        .iter()
        .map(Drawn::route)
        .collect::<Result<Vec<_>, _>>()?;
    let document = emit_openapi(&routes)?;
    sim.trace.record(&format!("routes {count}"));

    let mut pinned = 0_u32;
    for draw in &draws {
        let key = if draw.get { "get" } else { "post" };
        let operation = document
            .get("paths")
            .and_then(|paths| paths.get(draw.path.as_str()))
            .and_then(|item| item.get(key))
            .ok_or_else(|| format!("no operation for {key} {}", draw.path))?;
        let want = if draw.documented {
            pinned = pinned.saturating_add(1);
            "documented"
        } else {
            "undocumented"
        };
        assert_eq!(
            operation.get("x-doc-status").and_then(Value::as_str),
            Some(want),
            "{key} {} carries its own maturity word",
            draw.path
        );
        let responses = operation
            .get("responses")
            .ok_or_else(|| format!("{key} {} has no responses", draw.path))?;
        let (present, absent) = if draw.documented {
            ("200", "default")
        } else {
            ("default", "200")
        };
        assert!(
            responses.get(present).is_some() && responses.get(absent).is_none(),
            "{key} {} answers {present} and not {absent}: {responses}",
            draw.path
        );
    }

    let summary = document
        .get("info")
        .and_then(|info| info.get("description"))
        .and_then(Value::as_str)
        .ok_or("the document has no description")?;
    assert!(
        summary.contains(&format!("{pinned}/{count} operations fully documented")),
        "the summary counts the draw: {summary}"
    );
    let wire = document.to_string();
    assert!(
        !wire.to_lowercase().contains("stub"),
        "the document still speaks of a retired word: {wire}"
    );

    // The same registry in the opposite order is the same document, byte for byte.
    let mut reversed = draws
        .iter()
        .map(Drawn::route)
        .collect::<Result<Vec<_>, _>>()?;
    reversed.reverse();
    assert_eq!(
        emit_openapi(&reversed)?.to_string(),
        wire,
        "registration order moved a byte of the document"
    );
    sim.trace.record(&format!("pinned {pinned}"));
    Ok(())
}

/// One band of the family, swept twice for the replay receipt.
fn band(index: usize) -> TestResult {
    sim::assert_replays(sim::bands(SEEDS, PARTS).swap_remove(index), case)
}

/// Every band of drawn route sets, emitted and judged against its own draw.
#[test]
fn sim_the_openapi_wire_speaks_one_maturity_vocabulary() -> TestResult {
    for index in 0..usize::try_from(PARTS)? {
        band(index)?;
    }
    Ok(())
}
