//! `script!`: orchestration written the way it is said.
//!
//! Re-exported as `lgwks_runtime::script!`; use it from there. This crate writes
//! the Rust. The language is read by `lgwks_ast::script::parse`, the one
//! parser every tool that reads a script also calls, and the semantics live in
//! `lgwks_runtime::script`, where every block below expands to one call.
//!
//! ```text
//! lgwks_runtime::script! {
//!     /// Fetch every page for a tenant and report their sizes.
//!     pub flow crawl(site: &Site, paths: Vec<String>) -> Vec<usize>:
//!         let pages = each path in paths:
//!             retry up to 3 times, waiting 200ms:
//!                 within 5s:
//!                     site.fetch(scope.key(), &path).await.or_retry()?
//!         give back pages.iter().map(|page| page.len()).collect()
//! }
//! ```
//!
//! # The blocks
//!
//! | Written | Means |
//! |---|---|
//! | `[pub] flow name(inputs) [-> Output]:` | an `async fn` taking the tenant [`Scope`] first and returning `Result<Output, FlowError>` |
//! | `each x in xs:` | every item, as many at once as the machine sustains, results in input order, first failure stops the rest |
//! | `each x in xs, at most (limit) at once:` | the same, under a limit that comes from somewhere named (an upstream's quota) |
//! | `within 2s:` | the block, or `TimedOut` when the deadline passes |
//! | `retry up to 3 times[, waiting 100ms]:` | the block again while it fails transiently, same key each attempt, within the run's retry budget |
//! | `together:` | each line underneath concurrently; `let x = ..` lines bind their result |
//! | `step name:` | a named scope: its own key and error location |
//! | `for x in xs:` | every item in turn, each in its own scope |
//! | `if cond:` / `else if cond:` / `else:` | as written |
//! | `let x = <block>:` | the block's last line becomes `x` |
//! | `run other(args)` | call another flow in this scope, await it, propagate its failure |
//! | `observe domain::id of target` | poll the source the host's registry declares under `domain::id`, built from `target`, as a step of its own; bind it with a type, `let n: u16 = ..` |
//! | `act domain::id on target with value` | run the action the host's registry declares under `domain::id`, built from `target`, on `value`, as a step of its own |
//! | `give back value` | return from the flow |
//! | `fail with reason` / `fail transiently with reason` | stop with a permanent / retryable failure |
//! | `graph:` with `node name[ needs a, b]:` under it | every node once, each as soon as the nodes it needs have succeeded, longest remaining chain first, as many at once as the machine sustains; the value is the run's `GraphReport` |
//! | `graph, at most (limit) at once:` | the same, under a limit that comes from somewhere named |
//! | `node name[ needs a, b]:` | one node of the enclosing `graph`: its body runs once, after `a` and `b` have succeeded |
//! | `saga name:` with `compensate step:` after the steps it undoes | a named scope whose finished steps are undone, newest first, when a later line fails; its value is the body's |
//! | `compensate step:` | the undo of `step`, registered once that step has finished, run only if the saga later fails |
//! | `whenever x in batches, buffering N, drop oldest:` (or `drop newest`, `refuse`) | each event of a live feed in arrival order, each in its own scope; `batches` is awaited for the next `Option<Vec<_>>` and `None` ends the feed; at most `N` events wait, and past that the policy decides; the value is the run's `PumpReport` |
//! | `justify with (rules):` | the block in a scope that answers to `rules`: every step, node and retry attempt inside asks them first, and is slowed, parked or stopped as they decide |
//! | `remember name:` | the block once per run; a resume reads its value back |
//! | `admit from model through (gate):` (or `tool`, `document`) | the block's bytes admitted as a `Plan`; a refusal fails the step |
//! | `ready x from (readiness) within 30s:` | the block once `readiness` is signalled, `x` bound to it |
//! | `await approval <label> within 30s:` | the block's bytes parked for a human decision, bound as `Approved`; the payload returns once decided |
//! | `fetch <url> with (options)` | one HTTP exchange under `options`: deadline, attempt budget and body bound declared in the word |
//! | `fetch <url>` | the same under defaults, inheriting the deadline and retries of the enclosing `within` and `retry` |
//! | `ask <model> with (request)` | one model call under `request`: token budget and deadline, decoded into the declared type |
//! | `send <receiver> with <payload>` | one outbound effect through `receiver`: intent first, dispatched once, settled from evidence |
//! | `serve on port from env PORT, at most (limit) runs in flight:` | the tenant HTTP edge on that port, at most `limit` runs in flight, every `route` under it served with idempotency |
//! | `serve on port (port), at most (limit) runs in flight:` | the same on a literal port expression |
//! | `route POST /drafts (body: DraftRequest) -> Draft:` | one typed route of the enclosing `serve`: the body decodes as the named type and the value answers as the named output |
//!
//! Every step keys by tenant, run and path (`Scope::key`): one run's attempts
//! and restarts share a key, two runs of one flow never do, and work that is
//! one act across runs names itself with `Scope::business_key`.
//!
//! Any other line is Rust, passed through as written. Inside every flow
//! `scope` is the current [`Scope`], and `.or_fail()` / `.or_retry()` turn a
//! foreign error into a flow failure.
//!
//! # What it refuses
//!
//! Each of these is a compile error naming the replacement: a concurrency
//! bound typed as a number (the runtime sizes fan-out to the host); attempts
//! outside `1..=1000`; zero durations; `unwrap`, `expect`, `unwrap_err` and
//! `expect_err`, as a method or by path (`Option::unwrap(x)`); `panic!`,
//! every `assert*!` and `debug_assert*!`, and the rest of the panicking
//! macros; indexing and slicing (`xs[i]`); `loop`, `while`, `spawn`,
//! `unbounded_channel`, `block_on`, `thread::sleep`, `process::exit`,
//! `process::abort`, `mem::forget`, `unsafe`; a `use` inside a flow that would
//! rename any of those; absolute paths from one machine anywhere in a string;
//! `give back` from inside a block whose value is its own last line; a flow
//! that promises an output but ends without one; a `graph` whose needs repeat,
//! name no node or form a cycle; a `node` outside a `graph`; a `compensate`
//! outside a `saga` or naming no step before it; a `whenever` with no buffer
//! or no overflow policy; and a `justify` with no rules.
//!
//! A macro sees tokens, not resolved names, so a call imported *outside* the
//! script under another spelling is invisible to those refusals. Every
//! generated flow therefore also carries `#[forbid(..)]` on `unsafe_code` and
//! on the clippy lints for the same defects (`unwrap_used`, `expect_used`,
//! `panic`, `indexing_slicing`, `exit`, `mem_forget`, `panic_in_result_fn`,
//! ...), which the consumer's own compiler and `cargo clippy` enforce by path.
//! It is placed after the author's attributes, so an `#[allow]` written above
//! a flow cannot lower it.
//!
//! Every script also emits `ARCHITECTURE`: the flows it declares and the tree
//! of blocks inside each, compiled from the same tokens.
//!
//! [`Scope`]: https://docs.rs/lgwks_runtime/latest/lgwks_runtime/script/struct.Scope.html

mod error;

use error::Error;
use lgwks_ast::error_derive::ErrorDeriveError;
use lgwks_deps::proc_macro2::TokenStream;

/// Expand an indented orchestration script into `async fn`s over
/// `lgwks_runtime::script` and an `ARCHITECTURE` map. See the crate
/// documentation for the language.
///
/// The language is read by `lgwks_ast::script::parse` and the Rust is written
/// by `lgwks_ast::script::emit::script`: this macro parses then calls that
/// one emitter, so what it compiles is byte-for-byte what `lgwks expand`
/// prints.
///
/// # Examples
///
/// Call it through `lgwks_runtime`, which re-exports it beside the runtime the
/// expansion calls. A flow takes the tenant `Scope` first and returns
/// `Result<Output, FlowError>`:
///
/// ```text
/// lgwks_runtime::script! {
///     /// Double every number, as many at once as the host allows.
///     pub flow double(numbers: Vec<u32>) -> Vec<u32>:
///         let doubled = each n in numbers:
///             within 1s:
///                 n.saturating_mul(2)
///         give back doubled
/// }
/// ```
#[proc_macro]
pub fn script(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    let expanded = lgwks_ast::script::parse(TokenStream::from(input))
        .map_err(|refusal| Error::new(refusal.span(), refusal.message()))
        .and_then(|script| {
            lgwks_ast::script::emit::script(&script)
                .map_err(|refusal| Error::new(refusal.span(), refusal.message()))
        });
    match expanded {
        Ok(tokens) => tokens.into(),
        Err(error) => error.to_compile_error().into(),
    }
}

/// Derive `Display`, `Error` (with `source`), and `From` for an enum or struct.
///
/// Supports `#[error("...")]`, `#[error(transparent)]`, `#[from]`, and `#[source]`.
///
/// # Examples
///
/// ```text
/// #[derive(lgwks_macros::Error, Debug)]
/// enum Diagnostic {
///     #[error("parse refused: {0}")]
///     Refused(String),
///     #[error(transparent)]
///     Io(#[from] std::io::Error),
/// }
/// ```
#[proc_macro_derive(Error, attributes(error, from, source))]
pub fn derive_error(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    match lgwks_ast::error_derive::expand(TokenStream::from(input)) {
        Ok(tokens) => tokens.into(),
        Err(error) => ErrorDeriveError::to_compile_error(&error).into(),
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod lexicon_docs;

#[cfg(test)]
mod sim_emit;
