//! The markdown guard, proved from a child process.
//!
//! # What was measured
//!
//! tree-sitter's markdown grammar keeps its open block containers in an external
//! scanner whose state is serialized into a fixed 1 024-byte buffer. The release
//! #277 measured overflowed it and tripped an assertion, and an assertion in a C
//! parser is `abort()`: the process dies and `try_parse` never returns anything
//! a caller could handle. `"- "` repeated 255 times -- 510 bytes -- did it.
//! `tree-sitter-md` 0.5.3 and 0.5.4 save the containers that fit and drop the
//! rest (`serialize` in its `scanner.c`), so there the same sources lose state
//! instead of ending the process.
//!
//! Seventeen container shapes were bisected from a child process, one depth at a
//! time. **Every shape that aborted did so at 255 open containers**, whether it
//! spells them one per repetition (255 of `- `), two per repetition (128 of
//! `> - `) or three (85 of `>>> `). Three shapes -- tab runs and
//! indentation-nested blockquotes and ordered lists -- never aborted at all,
//! because markdown does not nest those by indentation.
//! `MAX_MARKDOWN_CONTAINERS_PER_LINE` is 64, about a quarter of 255, and
//! `lgwks_ast::markdown_containers` counts that quantity directly.
//!
//! # What is proved here
//!
//! Every shape at bound-1, bound and bound+1, every shape at its own measured
//! abort depth, and a thousand seeded mixes of container prefixes. One child
//! process parses them all, because a process that aborts cannot assert anything
//! afterwards. It prints each case's name before the parse, so the last name in
//! its output is the case that killed it.

use super::*;

use std::process::Command;

use lgwks_ast::MAX_MARKDOWN_CONTAINERS_PER_LINE;

/// What a case builder returns: the cases, or the refusal that stopped it.
type Built<T> = Result<T, Box<dyn Error>>;

/// Set in the child so a re-executed binary takes the child branch.
const CHILD_ENV: &str = "LGWKS_AST_MARKDOWN_GUARD_CHILD";

/// What the child prints once every case has answered.
const ALL_ANSWERED: &str = "every markdown case answered";

/// This test's own name, for the child's `--exact` filter.
///
/// Qualified by its module, because the child is this same binary and libtest
/// matches the full path: an unqualified name selects nothing, and the child
/// exits 0 having parsed nothing.
const GUARD_TEST_NAME: &str =
    "hostile::markdown::markdown_never_reaches_the_scanner_past_its_bound";

/// Seeded mixes in the mixed-prefix family, one seed each.
const SEEDED_CASES: usize = 1_000;

/// The base the seeded family's seeds are derived from.
const SEED_BASE: u64 = 0x0d0c_0000_0000_0277;

/// How a container shape spells one level of nesting.
#[derive(Clone, Copy)]
enum Form {
    /// The fragment repeated on a single line, then an item.
    Repeated,
    /// One item per level, indented by two spaces per level.
    Indented,
    /// A code block inside `depth` quote levels.
    Coded,
}

/// This shape's source at a nesting `depth`.
fn shape_source(form: Form, fragment: &str, depth: usize) -> String {
    match form {
        Form::Repeated => format!("{}x\n", fragment.repeat(depth)),
        Form::Indented => {
            let mut source = String::new();
            for level in 0..depth {
                source.push_str(&"  ".repeat(level));
                source.push_str(fragment);
                source.push('\n');
            }
            source
        }
        Form::Coded => format!("{}{}\n", "> ".repeat(depth), fragment),
    }
}

/// A markdown container shape: its name, the fragment it nests, how it spells a
/// level, and the smallest depth that aborted before the guard existed.
///
/// `None` for the last element means the shape never aborts, because markdown
/// does not nest it by indentation and the scanner's open-container count stays
/// flat however deep the source goes.
type Shape = (&'static str, &'static str, Form, Option<usize>);

/// Every container shape, with the depth at which it was measured to abort.
const SHAPES: [Shape; 17] = [
    ("dash-line", "- ", Form::Repeated, Some(255)),
    ("star-line", "* ", Form::Repeated, Some(255)),
    ("plus-line", "+ ", Form::Repeated, Some(255)),
    ("ordered-dot-line", "1. ", Form::Repeated, Some(255)),
    ("ordered-paren-line", "1) ", Form::Repeated, Some(255)),
    ("quote-space-line", "> ", Form::Repeated, Some(255)),
    ("quote-bare-line", ">", Form::Repeated, Some(255)),
    ("quote-triple-line", ">>> ", Form::Repeated, Some(85)),
    ("tab-line", "\t", Form::Repeated, None),
    ("indent-quote", "> x", Form::Indented, None),
    ("indent-ordered", "1. x", Form::Indented, None),
    ("indent-dash", "- x", Form::Indented, Some(255)),
    ("list-in-quote", "> - ", Form::Repeated, Some(128)),
    ("quote-in-list", "- > ", Form::Repeated, Some(128)),
    ("list-in-quote-in-list", "- > - ", Form::Repeated, Some(85)),
    ("fence-in-quotes", "```\nx\n```\n", Form::Coded, Some(255)),
    ("indented-code-in-quotes", "    x\n", Form::Coded, Some(255)),
];

/// The container fragments a seeded case mixes, drawn per line.
const FRAGMENTS: [&str; 10] = [
    "- ", "* ", "+ ", "1. ", "1) ", "> ", ">>> ", ">", "  ", "\t",
];

/// A seeded mix of container prefixes: per line, an indent and a fragment, so a
/// case can be shallow but dense, deep but sparse, or both at once.
///
/// Every draw is bounded by a count a sixteen-bit `usize` holds, and each is
/// converted rather than assumed: a host that cannot hold one is reported,
/// because a mix written from a substituted indent or fragment is still a
/// case and would still be run against the guard.
fn seeded_source(seed: u64) -> Built<String> {
    let mut rng = Rng::new(seed ^ SEED_BASE);
    let lines = rng.between(1, 24);
    let mut source = String::new();
    for _ in 0..lines {
        seeded_line(&mut rng, &mut source)?;
    }
    Ok(source)
}

/// One seeded line of a mix: an indent, then a fragment repeated, then `x`.
fn seeded_line(rng: &mut Rng, source: &mut String) -> Built<()> {
    let indent = usize::try_from(rng.between(0, 24))?;
    source.push_str(&"  ".repeat(indent));
    let count = u32::try_from(FRAGMENTS.len())?;
    let at = usize::try_from(rng.below(count))?;
    let fragment = FRAGMENTS
        .get(at)
        .copied()
        .ok_or("a draw from the fragment table names none of it")?;
    let count = usize::try_from(rng.between(1, 40))?;
    source.push_str(&fragment.repeat(count));
    source.push_str("x\n");
    Ok(())
}

/// Every case, named: the shapes at the bound and around it, the shapes at their
/// own measured abort depth, and [`SEEDED_CASES`] seeded mixes.
fn markdown_cases() -> Built<Vec<(String, String)>> {
    let bound = MAX_MARKDOWN_CONTAINERS_PER_LINE;
    let mut cases = Vec::new();
    for (name, fragment, form, aborts_at) in SHAPES {
        for depth in [bound.saturating_sub(1), bound, bound.saturating_add(1)] {
            cases.push((
                format!("{name} at depth {depth}"),
                shape_source(form, fragment, depth),
            ));
        }
        if let Some(depth) = aborts_at {
            cases.push((
                format!("{name} at its abort depth {depth}"),
                shape_source(form, fragment, depth),
            ));
        }
    }
    for index in 0..SEEDED_CASES {
        let seed = u64::try_from(index)?.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        cases.push((
            format!("seeded mix {index} (seed {seed:#x})"),
            seeded_source(seed)?,
        ));
    }
    Ok(cases)
}

/// The child: parse every case, and hold each one the guard counts past its
/// bound to the container refusal.
///
/// It prints through `Write` because `clippy::print_stdout` is forbidden
/// workspace-wide.
fn parse_every_case() -> TestResult {
    let mut stdout = std::io::stdout();
    let mut guarded = 0_usize;
    let mut passed_through = 0_usize;
    for (label, source) in markdown_cases()? {
        writeln!(stdout, "{label}")?;
        stdout.flush()?;
        let answer = try_parse(&source, Language::Markdown);
        if lgwks_ast::markdown_containers(&source, MAX_MARKDOWN_CONTAINERS_PER_LINE).is_none() {
            passed_through = passed_through.saturating_add(1);
            continue;
        }
        guarded = guarded.saturating_add(1);
        assert!(
            matches!(&answer, Err(refusal) if refusal_name(refusal).contains("block containers")),
            "{label}: the container bound must be what refuses this source"
        );
    }
    assert!(guarded >= 40, "only {guarded} cases were guarded");
    assert!(
        passed_through >= 20,
        "only {passed_through} cases passed the guard; a guard that refused every source would \
         pass this test"
    );
    writeln!(stdout, "{ALL_ANSWERED}")?;
    Ok(())
}

#[test]
fn markdown_never_reaches_the_scanner_past_its_bound() -> TestResult {
    if std::env::var_os(CHILD_ENV).is_some() {
        return parse_every_case();
    }
    let output = Command::new(std::env::current_exe()?)
        .args([GUARD_TEST_NAME, "--exact", "--nocapture"])
        .env(CHILD_ENV, "1")
        .output()?;
    let printed = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && printed.contains(ALL_ANSWERED),
        "the child ended with {:?}; the last line it printed: {:?}\n{}",
        output.status,
        printed.lines().last(),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

/// The guard's cases need the markdown grammar, so they are only meaningful
/// where it is compiled. Assert the guard rather than letting the module read as
/// covering markdown in a build without it.
#[cfg(all(not(feature = "lang-md"), feature = "lang-rust"))]
#[test]
fn the_markdown_guard_cases_are_absent_from_a_build_without_that_grammar() {
    assert!(
        Language::ALL
            .iter()
            .all(|language| language.name() != "markdown"),
        "this build compiles the markdown grammar, so the guard cases must be compiled in too; \\
         a module that skips them would read as coverage it does not have"
    );
}
