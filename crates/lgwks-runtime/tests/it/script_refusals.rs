//! `script!`'s refusals, held by a real downstream consumer's compiler.
//!
//! The macro refuses banned calls by spelling (`lgwks_ast::script` reads them), and
//! those refusals are asserted by message in `lgwks_macros`' own tests. What a
//! token check cannot see is a name imported outside the script under another
//! spelling: `use std::process::exit;` above the macro, `exit(1)` inside it.
//! For that half every generated flow carries `#[forbid(..)]` lint attributes,
//! and this file proves a consumer's `cargo clippy` enforces them.

#![cfg(feature = "script")]

use crate::compile::{Case, assert_verdicts};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A consumer with `imports` above one script whose single flow runs `body`.
fn consumer(imports: &str, attribute: &str, body: &str) -> String {
    format!(
        "{imports}\nlgwks_runtime::script! {{\n    {attribute}\n    pub flow halt(code: i32, guard: String) -> i32:\n        {body}\n}}\n\nfn main() {{\n    let _ = halt;\n}}\n"
    )
}

/// The last case is the script tool's (#384): `lgwks-ast script check` reads the
/// source through the function the macro calls, so its refusal's line, column
/// and message are the ones the compiler prints for the same file.
#[test]
fn the_consumers_clippy_holds_what_the_macro_forbids() -> TestResult {
    let spelled = consumer("", "", "std::process::exit(code)");
    let invocations = lgwks_ast::script::read_source(&spelled)?;
    let [ref invocation] = *invocations.as_slice() else {
        return Err(format!("the consumer holds one script!: {invocations:?}").into());
    };
    let Err(refusal) = invocation.read() else {
        return Err("the tool must refuse an exit spelled in the script".into());
    };
    let location = format!(
        "src/bin/exit_spelled_inside.rs:{}:{}",
        refusal.line(),
        refusal.column().saturating_add(1)
    );
    let first = refusal
        .message()
        .lines()
        .next()
        .ok_or("the tool's refusal says why")?;
    let control = "let empty = guard.is_empty()\n        give back code + i32::from(empty)";
    let renamed = "keep(guard)\n        give back code";
    assert_verdicts(
        "clippy",
        &[],
        &[
            Case::compiles("correct_flow", consumer("", "", control)),
            Case::refused(
                "exit_imported_outside",
                consumer("use std::process::exit;", "", "exit(code)"),
                &["process::exit"],
            ),
            Case::refused(
                "allow_above_the_flow",
                consumer(
                    "use std::process::exit;",
                    "#[allow(clippy::exit)]",
                    "exit(code)",
                ),
                &["process::exit"],
            ),
            Case::refused(
                "forget_renamed_outside",
                consumer("use std::mem::forget as keep;", "", renamed),
                &["mem::forget"],
            ),
            Case::refused(
                "exit_spelled_inside",
                spelled,
                &[&location, &format!("error: {first}")],
            ),
        ],
    )
}
