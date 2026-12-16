//! Shared fixture for the model-written plan targets (`apps` and `sim_apps`,
//! #786): the demo handlers and the registry both paths admit against, so the
//! HTTP tests and the simulations run one set of operations.

use lgwks_runtime::cap::Cap;
use lgwks_runtime::rt::apps::OpRegistry;
use lgwks_runtime::script::{FlowError, Scope};

/// Fetch and return the input uppercased.
pub(crate) async fn fetch_step(_scope: Scope, input: Vec<u8>) -> Result<Vec<u8>, FlowError> {
    Ok(input.to_ascii_uppercase())
}

/// Reverse the input.
pub(crate) async fn render_step(_scope: Scope, input: Vec<u8>) -> Result<Vec<u8>, FlowError> {
    let mut out = input;
    out.reverse();
    Ok(out)
}

/// Mark the input reviewed.
pub(crate) async fn preview_step(_scope: Scope, input: Vec<u8>) -> Result<Vec<u8>, FlowError> {
    let mut out = input;
    out.extend_from_slice(b"?");
    Ok(out)
}

/// The demo registry: `fetch` and `render` free, `preview` needing `bot.net`.
pub(crate) fn demo_registry() -> Result<OpRegistry, String> {
    let registry = OpRegistry::new()
        .operation("fetch", &[], fetch_step)
        .map_err(|error| format!("the demo registry is refused: {error}"))?;
    let registry = registry
        .operation("render", &[], render_step)
        .map_err(|error| format!("the demo registry is refused: {error}"))?;
    let registry = registry
        .operation("preview", &[Cap::net()], preview_step)
        .map_err(|error| format!("the demo registry is refused: {error}"))?;
    Ok(registry)
}
