//! Deterministic simulation of the evidence rule of unlogged-err-return and
//! unlogged-err-raise: generated functions held to a model written from the
//! rules' contract rather than from the detector (#699, #946).
//!
//! A failure the function makes is spelled in many ways, and every one is judged
//! alike: `return Err(..)` by the first rule, any other by the second. A failure
//! a callee made (`step()?`, `.map_err(refused)?`) is never a finding, and
//! neither is one in a `const fn`, where no log can run.
//!
//! The model is three statements. A `return Err(..)` is evidenced only by a log
//! statement that runs on the way into it: in its own block before it, or in an
//! enclosing block before the statement that encloses it; a log inside a sibling
//! branch is on no path to the return, and a statement between a log and the
//! return does not take the log away. A log evidences an error that carries
//! values when it names one of them (a format capture, a field, an argument) or
//! carries a value of its own beside its message; its macro path, the prose of
//! its message, a doubled brace, a literal and a keyword name nothing. An error
//! that carries no value is evidenced by any log on the path.
//!
//! Sources: the field and argument syntax of `tracing::event!` and
//! `tracing::error!` (tokio-rs/tracing, `tracing::field`); implicit named
//! arguments in format strings, `{e}` and `{{` (Rust RFC 2795, `std::fmt`); and
//! the reviewed defect of #699 where a log was forgotten by the next statement
//! and a macro path or a word of prose was counted as a mention.
//!
//! | Family | Property it pins |
//! |---|---|
//! | `an_unlogged_return_is_found_as_the_model_finds_it` | 1,024 seeded functions agree with the model, replay to one trace, and reach every outcome |
//! | `one_line_or_many_the_verdict_is_the_same` | reflowing a program never changes what it reports |
//! | `two_tenants_scan_their_own_functions` | no state crosses between calls |
//! | `a_seed_replays_and_distinct_seeds_diverge` | same seed, same trace; different seeds, different programs |

#![cfg(feature = "scan")]

use std::collections::BTreeMap;
use std::error::Error;

use lgwks_ast::scan::{Rule, scan_source_with};

use crate::sim::{Rng, Trace, receipt};

/// Seeds the family sweeps.
const SEEDS: u64 = 1_024;

/// The odd multiplier that spreads consecutive indices across the seed space.
const SPREAD: u64 = 0x9e37_79b9_7f4a_7c15;

/// One log statement a generated function may write: its text, the values the
/// rule's contract says it names, and whether it carries a value of its own
/// beside its message.
struct Log {
    /// The statement as written.
    text: &'static str,
    /// The values it names.
    names: &'static [&'static str],
    /// Whether it carries context of its own.
    context: bool,
}

/// A log row: the statement, the values it names, and its context.
const fn log(text: &'static str, names: &'static [&'static str], context: bool) -> Log {
    Log {
        text,
        names,
        context,
    }
}

/// Every log the generator writes. The first eight name the error or carry a
/// value of their own; the rest are shapes that look like evidence and are not.
static LOGS: [Log; 19] = [
    log("tracing::error!(\"failed: {e}\");", &["e"], false),
    log("tracing::error!(%e, \"failed\");", &["e"], true),
    log("tracing::error!(error = ?e);", &["e"], true),
    log("tracing::warn!(\"{e:?}\");", &["e"], false),
    log("log::warn!(\"failed {}\", e.kind());", &["e"], true),
    log("tracing::event!(Level::ERROR, %e, \"x\");", &["e"], true),
    log("tracing::debug!(index, \"decoded\");", &["index"], true),
    log("tracing::warn!(found = e[0], \"refused\");", &["e"], true),
    log("eprintln!(\"zero\");", &[], false),
    log("eprintln!(\"saw {other}\");", &["other"], false),
    log("eprintln!(\"no errors today\");", &[], false),
    log("tracing::error!(\"request failed\");", &[], false),
    log("tracing::error!(error = \"boom\");", &[], false),
    log("eprintln!(\"failed {}\", 0);", &[], false),
    log("eprintln!(\"failed {}\", true);", &[], false),
    log("eprintln!(\"{{e}}\");", &[], false),
    log("tracing::event!(Level::ERROR, \"x\");", &[], false),
    log(
        "tracing::debug!(target: \"frames\", \"decoded\");",
        &[],
        false,
    ),
    log("tracing::warn!(found = count(), \"refused\");", &[], false),
];

/// Statements that are not logs and say nothing about the failure.
static OTHERS: [&str; 6] = [
    "let count = 1_u32;",
    "drop(count);",
    "step();",
    "let hint = \"tracing::error!(%e)\";",
    "my_info!(\"x\");",
    "catalog::emit!(\"x\");",
];

/// The failures a generated function makes, with the values each carries.
static ERRORS: [(&str, &[&str]); 3] = [("e", &["e"]), ("E::Wrapped(e)", &["e"]), ("E::Flat", &[])];

/// How a generated function hands a failure back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    /// `return Err(..);`
    Return,
    /// `Err(..)?;`
    Raise,
    /// `Err(..)` as the value the function, or its last `if`, ends in.
    Tail,
    /// `match flag { .. => Err(..) }` as that value.
    Arm,
    /// `return match flag { .. => Err(..) };`
    ReturnedArm,
    /// `step().map_err(..)?;` with a closure or a constructor.
    Map,
    /// A failure a callee made.
    Callee,
}

/// Every shape, for the generator's draw.
static SHAPES: [Shape; 7] = [
    Shape::Return,
    Shape::Raise,
    Shape::Tail,
    Shape::Arm,
    Shape::ReturnedArm,
    Shape::Map,
    Shape::Callee,
];

/// What a `.map_err(..)` is given to build a failure from, with the values that
/// failure carries.
static BUILDERS: [(&str, &[&str]); 4] = [
    ("E::Wrapped", &[]),
    ("|_| E::Flat", &[]),
    ("|e| E::Named { e }", &["e"]),
    ("|_| { drop(1); format!(\"no {e}\").into() }", &[]),
];

/// A callee's failure, handed on with or without a conversion.
static CALLEES: [&str; 5] = [
    "step()?;",
    "step().map_err(refused)?;",
    "step().map_err(|cause| refused(cause))?;",
    "step().map_err(E::from)?;",
    "let value = step().map_err(|cause| cause.to_string())?;",
];

/// One generated function: its text and the lines the model expects a finding on.
struct Program {
    /// The file's text.
    text: String,
    /// The rule that owns the finding.
    rule: Rule,
    /// How the failure is spelled.
    shape: Shape,
    /// The finding lines, ascending.
    expected: Vec<usize>,
    /// Whether a log was on the path to the return.
    had_logs: bool,
}

/// A source text under construction, one numbered line at a time.
#[derive(Default)]
struct Builder {
    /// The text so far.
    text: String,
    /// Lines written.
    lines: usize,
}

impl Builder {
    /// Append a line at `indent` levels and return its 1-based number.
    fn push(&mut self, indent: usize, line: &str) -> usize {
        self.lines = self.lines.saturating_add(1);
        for _ in 0..indent {
            self.text.push_str("    ");
        }
        self.text.push_str(line);
        self.text.push('\n');
        self.lines
    }
}

/// Whether the model says a return carrying `carried` is evidenced by `path`.
fn evidenced(path: &[&Log], carried: &[&str]) -> bool {
    if path.is_empty() {
        return false;
    }
    if carried.is_empty() {
        return true;
    }
    path.iter()
        .any(|entry| entry.context || carried.iter().any(|name| entry.names.contains(name)))
}

/// Write one statement of a block at `indent`. A log written directly in the
/// block joins `path`; a log inside a branch or loop is written beside it and
/// does not.
fn statement(
    rng: &mut Rng,
    out: &mut Builder,
    indent: usize,
    path: &mut Vec<&'static Log>,
) -> Result<(), Box<dyn Error>> {
    let inner = indent.saturating_add(1);
    match rng.below(10) {
        0..=3 | 9 => {
            let entry = rng.pick_named("logs", &LOGS)?;
            out.push(indent, entry.text);
            path.push(entry);
        }
        4..=6 => {
            let other = *rng.pick_named("others", &OTHERS)?;
            out.push(indent, other);
        }
        7 => {
            let entry = rng.pick_named("logs", &LOGS)?;
            out.push(indent, "if flag {");
            out.push(inner, entry.text);
            out.push(indent, "}");
        }
        _ => {
            let other = *rng.pick_named("others", &OTHERS)?;
            out.push(indent, "while flag {");
            out.push(inner, other);
            out.push(indent, "}");
        }
    }
    Ok(())
}

/// One seed's function.
fn generate(seed: u64) -> Result<Program, Box<dyn Error>> {
    let mut rng = Rng::new(seed);
    let mut out = Builder::default();
    let constant = rng.below(8) == 0;
    let qualifier = if constant { "const " } else { "" };
    out.push(
        0,
        &format!("{qualifier}fn f(flag: bool) -> Result<(), E> {{"),
    );
    out.push(1, "let e = E::Flat;");
    let mut path: Vec<&'static Log> = Vec::new();
    for _ in 0..rng.between(0, 4) {
        statement(&mut rng, &mut out, 1, &mut path)?;
    }
    let nested = rng.coin();
    let indent = if nested { 2 } else { 1 };
    if nested {
        out.push(1, "if flag {");
        for _ in 0..rng.between(0, 2) {
            statement(&mut rng, &mut out, indent, &mut path)?;
        }
    }
    let shape = *rng.pick_named("shapes", &SHAPES)?;
    let &(error, mut carried) = rng.pick_named("errors", &ERRORS)?;
    let line = match shape {
        Shape::Return => out.push(indent, &format!("return Err({error});")),
        Shape::Raise => out.push(indent, &format!("Err({error})?;")),
        Shape::Tail => out.push(indent, &format!("Err({error})")),
        Shape::Arm | Shape::ReturnedArm => {
            let returned = shape == Shape::ReturnedArm;
            out.push(
                indent,
                if returned {
                    "return match flag {"
                } else {
                    "match flag {"
                },
            );
            out.push(indent.saturating_add(1), "true => Ok(()),");
            let line = out.push(indent.saturating_add(1), &format!("false => Err({error}),"));
            out.push(indent, if returned { "};" } else { "}" });
            line
        }
        Shape::Map => {
            let &(builder, values) = rng.pick_named("builders", &BUILDERS)?;
            carried = values;
            out.push(indent, &format!("step().map_err({builder})?;"))
        }
        Shape::Callee => out.push(indent, rng.pick_named("callees", &CALLEES)?),
    };
    let is_value = matches!(shape, Shape::Tail | Shape::Arm);
    if nested && is_value {
        // The `if` is the function's value, so nothing may follow it.
        out.push(1, "} else {");
        out.push(2, "Ok(())");
        out.push(1, "}");
    } else {
        if nested {
            out.push(1, "}");
        }
        if !is_value {
            out.push(1, "Ok(())");
        }
    }
    out.push(0, "}");
    let had_logs = !path.is_empty();
    let excused = constant || shape == Shape::Callee || evidenced(&path, carried);
    let expected = if excused { Vec::new() } else { vec![line] };
    Ok(Program {
        text: out.text,
        rule: match shape {
            Shape::Return => Rule::UnloggedError,
            Shape::Raise
            | Shape::Tail
            | Shape::Arm
            | Shape::ReturnedArm
            | Shape::Map
            | Shape::Callee => Rule::UnloggedRaise,
        },
        shape,
        expected,
        had_logs,
    })
}

/// The lines the two rules report for `text`, each by the rule that owns it.
fn scanned(text: &str, owner: Rule) -> Result<Vec<usize>, Box<dyn Error>> {
    let rules = [Rule::UnloggedError, Rule::UnloggedRaise];
    let hits = scan_source_with(text, "sim.rs", &rules)?;
    for hit in &hits {
        assert_eq!(hit.rule(), owner.name(), "{text}");
    }
    Ok(hits.iter().map(|hit| hit.line()).collect())
}

/// Scans one generated function and refuses any disagreement with the model.
fn agree(seed: u64, program: &Program) -> Result<Vec<usize>, Box<dyn Error>> {
    let observed = scanned(&program.text, program.rule)?;
    if observed == program.expected {
        return Ok(observed);
    }
    Err(format!(
        "seed {seed:#x}: the detector reported {observed:?}\nthe model expects {:?}\nsource:\n{}",
        program.expected, program.text
    )
    .into())
}

/// The seed of the family's `index`-th scenario.
const fn seed_of(index: u64) -> u64 {
    0x5ca5_0000_0000_0000 ^ index.wrapping_mul(SPREAD)
}

/// One seed folded into a trace hash: the function and every finding.
fn receipt_of(seed: u64) -> Result<u64, Box<dyn Error>> {
    let program = generate(seed)?;
    let found = agree(seed, &program)?;
    let mut trace = Trace::new();
    trace.record(&program.text);
    for line in &found {
        trace.record_number("unlogged-err-return", line);
    }
    Ok(receipt(&trace)?)
}

/// Every generated function agrees with the model and replays to one trace, and the
/// sweep reaches each outcome.
#[test]
fn an_unlogged_return_is_found_as_the_model_finds_it() -> Result<(), Box<dyn Error>> {
    let mut cleared = 0_usize;
    let mut reported = 0_usize;
    let mut misread = 0_usize;
    let mut shapes: BTreeMap<String, usize> = BTreeMap::new();
    for index in 0..SEEDS {
        let seed = seed_of(index);
        let program = generate(seed)?;
        let found = agree(seed, &program)?;
        if found.is_empty() {
            cleared = cleared.saturating_add(1);
        } else {
            let seen = shapes.entry(format!("{:?}", program.shape)).or_default();
            *seen = seen.saturating_add(1);
            reported = reported.saturating_add(1);
            if program.had_logs {
                // A log was on the path and still did not excuse the return.
                misread = misread.saturating_add(1);
            }
        }
        assert_eq!(
            receipt_of(seed)?,
            receipt_of(seed)?,
            "seed {seed:#x} replays to one trace"
        );
    }
    assert!(cleared > 0, "the sweep reached an evidenced return");
    assert!(reported > 0, "the sweep reached an unevidenced return");
    assert_eq!(
        shapes.len(),
        SHAPES.len().saturating_sub(1),
        "every shape but a callee's was reported: {shapes:?}"
    );
    assert!(
        misread > 0,
        "the sweep reached a log that is not evidence for the return it precedes"
    );
    Ok(())
}

/// Formatting is not evidence: the same function on one line reports the same
/// number of findings, because the verdict reads statements and not lines.
#[test]
fn one_line_or_many_the_verdict_is_the_same() -> Result<(), Box<dyn Error>> {
    for index in 0..256_u64 {
        let seed = seed_of(index ^ 0x0d0d);
        let program = generate(seed)?;
        let wrapped = program.text.replace('\n', " ");
        let found = scanned(&wrapped, program.rule)?;
        assert_eq!(
            found.len(),
            program.expected.len(),
            "seed {seed:#x}: one line changed the verdict of\n{}",
            program.text
        );
    }
    Ok(())
}

/// Sixty-four functions scanned on their own threads report exactly their own
/// findings: the detector keeps no state between calls.
#[test]
fn two_tenants_scan_their_own_functions() -> Result<(), Box<dyn Error>> {
    let mut programs = Vec::new();
    for index in 0..64_u64 {
        let seed = seed_of(index ^ 0x7ea4_0000);
        programs.push((seed, generate(seed)?));
    }
    let failures = std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for entry in &programs {
            let seed = entry.0;
            let program = &entry.1;
            handles.push(scope.spawn(move || -> Result<(), String> {
                for _ in 0..8 {
                    let observed = scanned(&program.text, program.rule)
                        .map_err(|failure| failure.to_string())?;
                    if observed != program.expected {
                        return Err(format!("seed {seed:#x}: {observed:?}"));
                    }
                }
                Ok(())
            }));
        }
        let mut failures = Vec::new();
        for handle in handles {
            match handle.join() {
                Ok(Ok(())) => {}
                Ok(Err(failure)) => failures.push(failure),
                Err(_) => failures.push("a detector thread panicked".to_owned()),
            }
        }
        failures
    });
    assert!(failures.is_empty(), "tenants disagreed: {failures:#?}");
    Ok(())
}

/// The same seed replays its trace; one text never yields two answers, and
/// distinct seeds write distinct programs.
#[test]
fn a_seed_replays_and_distinct_seeds_diverge() -> Result<(), Box<dyn Error>> {
    let mut by_text: BTreeMap<String, u64> = BTreeMap::new();
    for index in 0..64_u64 {
        let seed = seed_of(index ^ 0x5eed);
        let program = generate(seed)?;
        let first = receipt_of(seed)?;
        assert_eq!(
            first,
            receipt_of(seed)?,
            "seed {seed:#x} replayed differently"
        );
        if let Some(prior) = by_text.insert(program.text, first) {
            assert_eq!(prior, first, "seed {seed:#x}: one text, two receipts");
        }
    }
    assert!(
        by_text.len() >= 40,
        "64 seeds wrote only {} distinct functions",
        by_text.len()
    );
    Ok(())
}
