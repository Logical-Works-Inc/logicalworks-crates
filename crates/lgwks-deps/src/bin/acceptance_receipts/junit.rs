//! What the named tests did: read from the JUnit reports CI already wrote, or
//! from a nextest run of exactly the named tests.
//!
//! A map entry names its test as `binary::test`, and nextest names its own as
//! `lgwks_runtime::binary$test`, so the two never agree on a prefix. A tail that
//! follows any of the three separators the spellings use (`::`, `$`, a space)
//! joins them without accepting a different test whose name merely starts the
//! same way, and the reported binary must be the one the entry opens with. A
//! JUnit `<testcase>` is keyed the same way, as its `classname` and its `name`;
//! one with no `classname` names no binary and answers for no row.

mod xml;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use lgwks_std::json::{self, Value};

use super::{Failure, fail};
use xml::read_cases;

/// The separators a reported name may carry before a map entry's tail.
const TAIL_SEPARATORS: [&str; 3] = ["::", "$", " "];

/// What ends the binary half of a reported name.
const BINARY_END: char = '$';

/// One test's outcome: `ok`, `failed`, `ignored`, `timeout` or `aborted`, and its milliseconds.
#[derive(Clone)]
pub(super) struct Observed {
    /// What happened.
    pub(super) status: String,
    /// How long it took.
    pub(super) millis: f64,
}

/// Every reported test and its outcome, in the order reported.
pub(super) type Outcomes = Vec<(String, Observed)>;

/// How bad a status is: a pass, a skip, then every failure and any status not known.
fn badness(status: &str) -> u8 {
    match status {
        "ok" => 0,
        "ignored" => 1,
        _ => 2,
    }
}

/// Records `name` in `outcomes`; a repeat of the same name keeps the worse outcome, whatever the order.
fn record(outcomes: &mut Outcomes, name: String, observed: Observed) {
    match outcomes.iter_mut().find(|entry| entry.0 == name) {
        Some(entry) if badness(&observed.status) >= badness(&entry.1.status) => entry.1 = observed,
        Some(_) => {}
        None => outcomes.push((name, observed)),
    }
}

/// Every spelling of one map entry that a nextest report may carry, longest first.
pub(super) fn names_for(entry: &str) -> Vec<String> {
    let mut candidates = vec![entry.to_owned()];
    if let Some((_, rest)) = entry.split_once("::")
        && !rest.is_empty()
    {
        candidates.push(rest.to_owned());
    }
    candidates.sort_by_key(|name| std::cmp::Reverse(name.len()));
    candidates.dedup();
    candidates
}

/// Whether a reported name is `candidate` or ends in a separator and `candidate`.
fn reported_matches(reported: &str, candidate: &str) -> bool {
    reported == candidate
        || TAIL_SEPARATORS
            .iter()
            .any(|separator| reported.ends_with(&format!("{separator}{candidate}")))
}

/// Whether a reported name's binary is the one `entry` opens with, in `package`: the
/// library is `package` itself, and a test binary is `package::<head>`.
fn binary_agrees(reported: &str, entry: &str, package: &str) -> bool {
    let Some((binary, _)) = reported.split_once(BINARY_END) else {
        return false;
    };
    let named = match entry.split_once("::") {
        Some((head, _)) => head,
        None => entry,
    };
    if named == package {
        return binary == package;
    }
    binary
        .strip_prefix(package)
        .and_then(|rest| rest.strip_prefix("::"))
        == Some(named)
}

/// The observed outcome for a map entry, or `None` when the run never ran it.
pub(super) fn match_outcome(outcomes: &Outcomes, entry: &str, package: &str) -> Option<Observed> {
    for candidate in names_for(entry) {
        for reported in outcomes {
            if binary_agrees(&reported.0, entry, package)
                && reported_matches(&reported.0, &candidate)
            {
                return Some(reported.1.clone());
            }
        }
    }
    None
}

/// Whether the nextest filter ran a reported name for the map's entries. The filter
/// selects by test name alone, so a same-named test of another binary is one it asked for.
pub(super) fn is_asked_for(reported: &str, asked: &[String]) -> bool {
    asked
        .iter()
        .flat_map(|entry| names_for(entry))
        .any(|candidate| reported_matches(reported, &candidate))
}

/// The `classname` nextest gives a setup script's `<testcase>`, followed by the script's name.
const SETUP_SCRIPT_CLASS: &str = "@setup-script:";

/// Milliseconds in `seconds`, or `None` when no test could have taken that long:
/// NaN, infinite, negative, or too large to count in milliseconds.
fn duration_millis(seconds: f64) -> Option<f64> {
    let millis = seconds * 1000.0;
    (millis.is_finite() && !millis.is_sign_negative()).then_some(millis)
}

/// Milliseconds from a `time` attribute in seconds.
fn millis_of(path: &Path, time: Option<String>) -> Result<f64, Failure> {
    let Some(seconds) = time.filter(|seconds| !seconds.is_empty()) else {
        return Ok(0.0);
    };
    let parsed = match seconds.trim().parse::<f64>() {
        Ok(parsed) => parsed,
        Err(_) => {
            return fail(
                format!(
                    "{} has a testcase time {seconds:?} that is not a number",
                    path.display()
                ),
                "millis_of",
            );
        }
    };
    match duration_millis(parsed) {
        Some(millis) => Ok(millis),
        None => fail(
            format!(
                "{} has a testcase time {seconds:?} that is no duration; a time is finite and not negative",
                path.display()
            ),
            "millis_of",
        ),
    }
}

/// Reads one JUnit file into outcomes.
///
/// nextest writes one `<testcase>` per test, named `binary::module::test` for
/// this crate's shape, with a `<failure>`, `<skipped>` or `<error>` child carrying
/// the outcome. A malformed file is a refusal rather than a partial parse: a JUnit
/// file this reader could not finish is evidence of nothing, and treating it as an
/// empty one would turn every row's named test into "not run" while looking like a
/// clean report.
pub(super) fn parse_junit(path: &Path) -> Result<Outcomes, Failure> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) => {
            return fail(
                format!("{} is not readable JUnit XML: {error}", path.display()),
                "parse_junit",
            );
        }
    };
    let cases = match read_cases(&text) {
        Ok(cases) => cases,
        Err(problem) => {
            return fail(
                format!("{} is not readable JUnit XML: {problem}", path.display()),
                "parse_junit",
            );
        }
    };
    if cases.is_empty() {
        return fail(
            format!(
                "{} holds no <testcase> elements; it is not a test report",
                path.display()
            ),
            "parse_junit",
        );
    }
    let mut outcomes = Outcomes::new();
    for case in cases {
        // A setup script runs once in every shard and is no test: it answers for no row,
        // and its name repeats across shards by design.
        if case
            .classname
            .as_deref()
            .is_some_and(|class| class.starts_with(SETUP_SCRIPT_CLASS))
        {
            continue;
        }
        let Some(name) = case.name.filter(|name| !name.is_empty()) else {
            continue;
        };
        let status = if case.failed {
            "failed"
        } else if case.skipped {
            "ignored"
        } else {
            "ok"
        };
        let millis = millis_of(path, case.time)?;
        let key = match case.classname.as_deref().filter(|class| !class.is_empty()) {
            Some(binary) => format!("{binary}{BINARY_END}{name}"),
            None => name,
        };
        record(
            &mut outcomes,
            key,
            Observed {
                status: status.to_owned(),
                millis,
            },
        );
    }
    if outcomes.is_empty() {
        return fail(
            format!(
                "{} names no testcase, so it cannot answer for any row",
                path.display()
            ),
            "parse_junit",
        );
    }
    Ok(outcomes)
}

/// Every shard's results in one map, with a duplicate named rather than merged.
///
/// The shards partition one suite, so a name appearing twice means the
/// partitioning is wrong, and silently keeping the first would make the receipt
/// describe a run that could not have happened.
pub(super) fn merge_junit(paths: &[PathBuf]) -> Result<Outcomes, Failure> {
    let mut merged = Outcomes::new();
    let mut origin: Vec<(String, PathBuf)> = Vec::new();
    for path in paths {
        for reported in parse_junit(path)? {
            if let Some(first) = origin.iter().find(|entry| entry.0 == reported.0) {
                return fail(
                    format!(
                        "{} appears in both {} and {}; the shards partition one suite, so a name may not be reported twice",
                        reported.0,
                        first.1.display(),
                        path.display()
                    ),
                    "merge_junit",
                );
            }
            origin.push((reported.0.clone(), path.clone()));
            merged.push(reported);
        }
    }
    Ok(merged)
}

/// What the CI job it is reading from actually ran.
pub(super) fn junit_command(paths: &[PathBuf], package: &str, features: &str) -> String {
    let names: Vec<String> = paths
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    format!(
        "cargo nextest run --locked -p {package} --features {features} --profile ci --partition count:4 (JUnit reports: {})",
        names.join(", ")
    )
}

/// Reads one `libtest-json-plus` event line into a test's name and outcome.
fn read_event(line: &str) -> Option<(String, Observed)> {
    let event: Value = match json::from_str(line) {
        Ok(event) => event,
        Err(error) => {
            lgwks_std::trace::debug!(%error, "ignoring non-JSON stdout line from nextest");
            return None;
        }
    };
    if event.get("type").and_then(Value::as_str) != Some("test") {
        return None;
    }
    let kind = event.get("event").and_then(Value::as_str)?;
    let name = event.get("name").and_then(Value::as_str)?;
    if !["ok", "failed", "ignored", "timeout", "aborted"].contains(&kind) {
        return None;
    }
    let millis = match event.get("exec_time").and_then(Value::as_f64) {
        Some(seconds) => match duration_millis(seconds) {
            Some(millis) => millis,
            None => {
                lgwks_std::trace::debug!(
                    seconds,
                    name,
                    "ignoring a nextest event whose time is no duration"
                );
                return None;
            }
        },
        None => 0.0,
    };
    Some((
        name.to_owned(),
        Observed {
            status: kind.to_owned(),
            millis,
        },
    ))
}

/// Runs the selected tests once and returns each test's outcome and the seconds taken.
///
/// `libtest-json-plus` is the only nextest format that reports each test by name as
/// it finishes, so a crash or a kill cannot silently become a pass.
pub(super) fn run_nextest(
    root: &Path,
    expression: &str,
    package: &str,
    features: &str,
) -> Result<(Outcomes, f64), Failure> {
    let started = Instant::now();
    let done = Command::new("cargo")
        .args([
            "nextest",
            "run",
            "--locked",
            "-p",
            package,
            "--features",
            features,
        ])
        .args([
            "--message-format",
            "libtest-json-plus",
            "--no-fail-fast",
            "-E",
            expression,
        ])
        .env("NEXTEST_EXPERIMENTAL_LIBTEST_JSON", "1")
        .current_dir(root)
        .stdin(Stdio::null())
        .output();
    let output = match done {
        Ok(output) => output,
        Err(error) => {
            return fail(
                format!("cargo nextest could not run: {error}"),
                "run_nextest",
            );
        }
    };
    let elapsed = started.elapsed().as_secs_f64();
    let mut outcomes = Outcomes::new();
    let printed = String::from_utf8_lossy(&output.stdout).into_owned();
    for line in printed
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with('{'))
    {
        if let Some((name, observed)) = read_event(line) {
            record(&mut outcomes, name, observed);
        }
    }
    if outcomes.is_empty() {
        let code = output.status.code();
        let stderr: String = String::from_utf8_lossy(&output.stderr)
            .trim()
            .chars()
            .take(600)
            .collect();
        return fail(
            format!("nextest reported no per-test events; exit={code:?} stderr={stderr}"),
            "run_nextest",
        );
    }
    Ok((outcomes, elapsed))
}

#[cfg(test)]
mod tests {
    use super::{Observed, match_outcome, merge_junit, names_for, parse_junit, read_cases};
    use crate::fixture::Fixture;
    use std::error::Error;
    use std::fs;
    use std::path::PathBuf;

    type TestResult = Result<(), Box<dyn Error>>;

    /// A nextest-shaped JUnit report for `cases`, each `(name, status)`.
    fn junit_document(cases: &[(&str, &str)]) -> String {
        let body: Vec<String> = cases
            .iter()
            .map(|entry| {
                let child = match entry.1 {
                    "failed" => "<failure message=\"failed\">assertion failed</failure>",
                    "ignored" => "<skipped message=\"ignored\"/>",
                    _ => "",
                };
                format!("    <testcase classname=\"lgwks_runtime::it\" name=\"{}\" time=\"0.010\">{child}</testcase>", entry.0)
            })
            .collect();
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuites><testsuite name=\"lgwks_runtime\" tests=\"{}\">\n{}\n  </testsuite></testsuites>\n",
            cases.len(),
            body.join("\n")
        )
    }

    /// Writes a report into the fixture and returns its path.
    fn write_report(
        fixture: &Fixture,
        name: &str,
        cases: &[(&str, &str)],
    ) -> Result<PathBuf, Box<dyn Error>> {
        let path = fixture.path().join(name);
        fs::write(&path, junit_document(cases))?;
        Ok(path)
    }

    #[test]
    fn a_malformed_junit_file_is_refused() -> TestResult {
        let fixture = Fixture::claim(&std::env::temp_dir(), "lgwks-junit-test")?;
        let path = fixture.path().join("broken.xml");
        fs::write(&path, "<testsuites><testsuite><testcase name=\"a\"")?;
        let refused = parse_junit(&path).err().map(|failure| failure.0);
        assert_eq!(
            refused.map(|text| text.contains("not readable JUnit")),
            Some(true),
            "a truncated tag is a refusal"
        );
        Ok(())
    }

    #[test]
    fn junit_without_a_testcase_is_refused() -> TestResult {
        let fixture = Fixture::claim(&std::env::temp_dir(), "lgwks-junit-test")?;
        let path = fixture.path().join("empty.xml");
        fs::write(&path, "<?xml version=\"1.0\"?><testsuites/>")?;
        let refused = parse_junit(&path).err().map(|failure| failure.0);
        assert_eq!(
            refused.map(|text| text.contains("no <testcase>")),
            Some(true),
            "an empty report answers for nothing"
        );
        Ok(())
    }

    #[test]
    fn statuses_and_the_wellformedness_rules_are_read_as_a_parser_reads_them() -> TestResult {
        let fixture = Fixture::claim(&std::env::temp_dir(), "lgwks-junit-test")?;
        let path = write_report(
            &fixture,
            "one.xml",
            &[
                ("a::ok_case", "ok"),
                ("a::bad_case", "failed"),
                ("a::skipped_case", "ignored"),
            ],
        )?;
        let found = parse_junit(&path)?;
        let status = |name: &str| {
            found
                .iter()
                .find(|entry| entry.0 == format!("lgwks_runtime::it${name}"))
                .map(|entry| entry.1.status.clone())
        };
        assert_eq!(
            status("a::ok_case").as_deref(),
            Some("ok"),
            "a bare testcase passes"
        );
        assert_eq!(
            status("a::bad_case").as_deref(),
            Some("failed"),
            "a failure child fails it"
        );
        assert_eq!(
            status("a::skipped_case").as_deref(),
            Some("ignored"),
            "a skipped child ignores it"
        );
        assert!(read_cases("<a><b></a></b>").is_err(), "crossed tags");
        assert!(read_cases("<a></a><b></b>").is_err(), "two roots");
        let hidden = read_cases("<a><!-- <testcase name=\"x\"> --></a>")?;
        assert!(hidden.is_empty(), "a comment hides its tags");
        Ok(())
    }

    #[test]
    fn four_shards_merge_and_a_duplicate_is_refused() -> TestResult {
        let fixture = Fixture::claim(&std::env::temp_dir(), "lgwks-junit-test")?;
        let shards = vec![
            write_report(&fixture, "shard-1.xml", &[("a::one_t01", "ok")])?,
            write_report(&fixture, "shard-2.xml", &[("a::two_t01", "ok")])?,
            write_report(&fixture, "shard-3.xml", &[("b::one_t02", "ok")])?,
            write_report(&fixture, "shard-4.xml", &[("unrelated::elsewhere", "ok")])?,
        ];
        assert_eq!(merge_junit(&shards)?.len(), 4, "four shards, four tests");
        let twice = vec![
            write_report(&fixture, "dup-1.xml", &[("a::one_t01", "ok")])?,
            write_report(&fixture, "dup-2.xml", &[("a::one_t01", "ok")])?,
        ];
        let refused = merge_junit(&twice).err().map(|failure| failure.0);
        assert_eq!(
            refused.map(|text| text.contains("may not be reported twice")),
            Some(true),
            "a repeated name"
        );
        Ok(())
    }

    /// Run 39083433157 (2026-10-18): nextest 0.9 writes a setup script as a `<testcase>` of
    /// classname `@setup-script:<name>` in every shard, and the merge refused the repeat.
    #[test]
    fn a_setup_script_repeated_in_every_shard_is_no_test_and_no_duplicate() -> TestResult {
        let fixture = Fixture::claim(&std::env::temp_dir(), "lgwks-junit-test")?;
        let shard = |tag: &str, test: &str| -> Result<PathBuf, Box<dyn Error>> {
            let path = fixture.path().join(format!("setup-{tag}.xml"));
            fs::write(
                &path,
                format!(
                    "<?xml version=\"1.0\"?><testsuites>\n\
                     <testsuite name=\"@setup-script:build-churn-slot\" tests=\"1\">\
                     <testcase name=\"build-churn-slot\" classname=\"@setup-script:build-churn-slot\" time=\"0.261\"/>\
                     </testsuite>\n\
                     <testsuite name=\"lgwks_runtime\" tests=\"1\">\
                     <testcase name=\"{test}\" classname=\"lgwks_runtime::it\" time=\"0.010\"/>\
                     </testsuite></testsuites>"
                ),
            )?;
            Ok(path)
        };
        let merged = merge_junit(&[shard("a", "a::one")?, shard("b", "b::two")?])?;
        let names: Vec<&str> = merged.iter().map(|entry| entry.0.as_str()).collect();
        assert_eq!(
            names,
            vec!["lgwks_runtime::it$a::one", "lgwks_runtime::it$b::two"],
            "only the tests are reported, and the script is in neither shard's list"
        );
        Ok(())
    }

    #[test]
    fn a_map_entry_matches_its_nextest_spelling_and_nothing_longer() {
        assert_eq!(
            names_for("it::a::one"),
            vec!["it::a::one".to_owned(), "a::one".to_owned()],
            "longest first"
        );
        let outcomes = vec![
            (
                "lgwks_runtime::it$a::one".to_owned(),
                Observed {
                    status: "ok".to_owned(),
                    millis: 1.0,
                },
            ),
            (
                "lgwks_runtime::it$a::one_more".to_owned(),
                Observed {
                    status: "failed".to_owned(),
                    millis: 2.0,
                },
            ),
        ];
        assert_eq!(
            match_outcome(&outcomes, "it::a::one", "lgwks_runtime").map(|found| found.status),
            Some("ok".to_owned()),
            "its own spelling"
        );
        assert_eq!(
            match_outcome(&outcomes, "it::a::on", "lgwks_runtime").map(|found| found.status),
            None,
            "a prefix is not a match"
        );
        assert_eq!(
            match_outcome(&outcomes, "it::a::one", "lgwks_deps").map(|found| found.status),
            None,
            "another package's it binary answers for no row"
        );
    }
}
