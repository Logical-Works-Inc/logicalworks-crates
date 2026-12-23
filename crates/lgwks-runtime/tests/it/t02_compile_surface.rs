//! T02's compile surface: a mismatched typed chain and a cross-schema result
//! binding must be refused by the compiler, and the equivalent local
//! borrowed/non-`Send` program must compile *and* run.
//!
//! A refusal cannot be written in this test binary, which must keep compiling,
//! so [`assert_verdicts`] type-checks each case as a downstream consumer.

#![cfg(feature = "script")]

use std::cell::RefCell;
use std::rc::Rc;

use lgwks_runtime::script::{FlowError, Scope};
use lgwks_runtime::task::{Disposition, Host, Report, task};

use crate::compile::{Case, assert_verdicts};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The positive control: a consumer whose source, condition and action all read
/// the same type, holding non-`Send` state, must compile.
const POSITIVE_CONSUMER: &str = r#"
use std::cell::RefCell;
use std::rc::Rc;
use lgwks_runtime::script::{FlowError, Scope};
use lgwks_runtime::task::{Host, task};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let host = Host::builder("probe")?.build()?;
    let seen: Rc<RefCell<u32>> = Rc::new(RefCell::new(0));
    let body_seen = Rc::clone(&seen);
    let work = task("count", move |_scope: Scope, bytes: &[u8]| {
        let len = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
        let seen = Rc::clone(&body_seen);
        async move {
            *seen.borrow_mut() = len;
            lgwks_runtime::rt::task::yield_now().await;
            Ok::<u32, FlowError>(len)
        }
    })?;
    let report = lgwks_runtime::script::block_on(host.run(&work, b"abc".as_slice()));
    assert!(report.disposition().is_success());
    Ok(())
}
"#;

/// A typed chain whose condition reads `String` against a source that yields
/// `u32`: the `.on` bound cannot hold.
const MISMATCHED_CHAIN: &str = r#"
use lgwks_runtime::cap::{Auth, Cap};
use lgwks_runtime::spec::Bot;
use lgwks_runtime::ecs::EcsError;
use lgwks_runtime::verb::{EffectLifetime, Evaluate, Execute, Observe};

// Every verb returns the traits' own `EcsError`, so the only refusals are the
// `.on` bounds: a wrong return type is E0053 or E0271 of its own, and nightly
// reports those in place of the bound.
struct Source;
impl Observe for Source {
    type Output = u32;
    fn required_caps(&self) -> &[Cap] { &[] }
    async fn poll(&self, call: (Auth, ())) -> Result<u32, EcsError> { call.0.check(&[])?; Ok(0) }
    fn domain_id(&self) -> &str { "probe::source" }
}

struct ReadsText;
impl Evaluate<String> for ReadsText {
    fn check(&self, _value: &String) -> Result<bool, EcsError> { Ok(true) }
    fn condition_id(&self) -> &str { "probe::reads_text" }
}

struct WritesText;
impl Execute for WritesText {
    type Input = String;
    type Output = ();
    fn required_caps(&self) -> &[Cap] { &[] }
    fn effect_lifetime(&self) -> EffectLifetime { EffectLifetime::Local }
    async fn execute_action(&self, call: (Auth, &String)) -> Result<(), EcsError> {
        call.0.check(&[])?;
        Ok(())
    }
    fn domain_id(&self) -> &str { "probe::writes_text" }
}

fn main() {
    let _builder = Bot::builder("probe").observe(Source).on(ReadsText, WritesText);
}
"#;

/// An action whose `Input` is `u32` after a source that yields `u16`: the `.on` bound
/// `A: Execute<Input = S::Output>` cannot hold.
const MISMATCHED_ACTION: &str = r#"
use lgwks_runtime::app_error::BotError;
use lgwks_runtime::cap::{Auth, Cap};
use lgwks_runtime::gate::GrantSet;
use lgwks_runtime::spec::Bot;
use lgwks_runtime::verb::{Execute, Observe};

struct Source;
impl Observe for Source {
    type Output = u16;
    fn required_caps(&self) -> &[Cap] { &[] }
    async fn poll(&self, call: (Auth, ())) -> Result<u16, BotError> { call.0.check(&[])?; Ok(3) }
    fn domain_id(&self) -> &str { "probe::source" }
}

struct Courier;
impl Execute for Courier {
    type Input = u32;
    type Output = ();
    fn required_caps(&self) -> &[Cap] { &[] }
    async fn execute_action(&self, call: (Auth, &u32)) -> Result<(), BotError> {
        call.0.check(&[])?;
        Ok(())
    }
    fn domain_id(&self) -> &str { "probe::courier" }
}

fn main() {
    let _built = Bot::builder("probe")
        .observe(Source)
        .on(|ticks: &u16| *ticks >= 3, Courier)
        .build(&GrantSet::empty());
}
"#;

/// A task that yields a `String` bound into a `Report<u32>`: the two schemas do
/// not line up.
const CROSS_SCHEMA_BINDING: &str = r#"
use lgwks_runtime::script::{FlowError, Scope};
use lgwks_runtime::task::{Host, Report, task};

fn host() -> Result<Host, Box<dyn std::error::Error>> {
    Ok(Host::builder("probe")?.build()?)
}

async fn bind(host: &Host) -> Result<(), Box<dyn std::error::Error>> {
    let text = task("text", |_scope: Scope, _: ()| async {
        Ok::<_, FlowError>(String::from("x"))
    })?;
    let _bound: Report<u32> = host.run(&text, ()).await;
    Ok(())
}

fn main() {
    let _ = host;
    let _ = bind;
}
"#;

/// A type mismatch in the typed chain, or a result bound into another schema, is
/// a compile error and not a downcast miss discovered on a tick.
///
/// Which code rustc files the condition's unmet bound under is the toolchain's
/// choice (E0277 on stable, E0271 on the nightly), so that case holds the bound
/// with its generics and not the code (ADR 0066).
#[test]
fn a_source_condition_action_mismatch_is_refused_t02() -> TestResult {
    assert_verdicts(
        "check",
        &[],
        &[
            Case::compiles("positive_consumer", POSITIVE_CONSUMER),
            Case::refused("condition", MISMATCHED_CHAIN, &["error[E", "Evaluate<"]),
            Case::refused("action", MISMATCHED_ACTION, &["error[E0271]", "Input"]),
            Case::refused(
                "cross_schema",
                CROSS_SCHEMA_BINDING,
                &["error[E0308]", "Report"],
            ),
        ],
    )
}

/// The equivalent correct program — an `Rc<RefCell<_>>` body over a borrowed
/// `&[u8]`, with a real await crossing the `Rc` — compiles and runs on the host.
#[test]
fn a_local_borrowed_non_send_body_runs_on_the_host() -> TestResult {
    let host = Host::builder("acme")?.build()?;
    let seen: Rc<RefCell<Vec<u32>>> = Rc::new(RefCell::new(Vec::new()));
    let body_seen = Rc::clone(&seen);

    let work = task("sum-bytes", move |_scope: Scope, bytes: &[u8]| {
        // Read the borrow synchronously; the future below owns what it needs and
        // keeps the `Rc` alive across its await, which makes it non-`Send`.
        let values: Vec<u32> = bytes.iter().map(|byte| u32::from(*byte)).collect();
        let seen = Rc::clone(&body_seen);
        async move {
            seen.borrow_mut().push(
                u32::try_from(values.len()).map_err(|excess| {
                    FlowError::failed(format!("more bytes than a u32: {excess}"))
                })?,
            );
            lgwks_runtime::rt::task::yield_now().await;
            let sum = values.iter().copied().sum::<u32>();
            seen.borrow_mut().push(sum);
            Ok::<u32, FlowError>(sum)
        }
    })?;

    let input: Vec<u8> = vec![1, 2, 3];
    let report: Report<u32> = lgwks_runtime::script::block_on(host.run(&work, input.as_slice()));
    assert_eq!(
        report.disposition(),
        Disposition::Succeeded,
        "a non-Send body over a borrowed input runs: {:?}",
        report.error()
    );
    assert_eq!(report.output().copied(), Some(6), "the bytes were summed");
    assert_eq!(
        *seen.borrow(),
        vec![3, 6],
        "the `Rc` the body kept across its await is the caller's own"
    );
    Ok(())
}
