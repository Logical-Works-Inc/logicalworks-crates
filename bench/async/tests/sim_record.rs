//! The JSON record `lgwks-bench-async --json=` writes, read as a reader reads it.
//!
//! The promise: a record is a result a reader can parse, never an empty or
//! non-JSON file left behind by a run that measured nothing. A run that cannot
//! measure is refused by name before it starts, and leaves nothing behind. Every
//! run happens in a scratch directory of its own, which the test removes.

mod common;

use common::{Cwd, Run, argv, run, slurp};

/// What a test fails with.
type TestResult = Result<(), String>;

/// `outcome` is a refusal naming `words`, made before the run began: exit 1,
/// nothing on stdout, no host line logged and no file left in `dir`.
fn refused_before_running(dir: &Cwd, outcome: &Run, words: &str) -> TestResult {
    let said = outcome.messages().join("\n");
    assert_eq!(outcome.code, Some(1), "not refused:\n{said}");
    assert!(
        outcome.last_line().contains(words),
        "the refusal does not name {words:?}: {:?}",
        outcome.last_line()
    );
    assert!(outcome.stdout.is_empty(), "a refusal wrote to stdout");
    assert!(
        !said.contains("host cores"),
        "refused only after the run began:\n{said}"
    );
    assert_eq!(dir.names()?, Vec::<String>::new(), "a refusal left files");
    Ok(())
}

/// A tier that is not one of the five the rig measures is never a quiet success:
/// exit 0 with an empty record is a run nobody asked for, dressed as a result.
#[test]
fn sim_an_in_flight_tier_the_rig_does_not_have_is_refused_by_name() -> TestResult {
    for tier in ["0", "1", "99", "101", "7", "18446744073709551615"] {
        let dir = Cwd::fresh("tier")?;
        let json = format!("--json={}", dir.file("record.json").display());
        let tier_flag = format!("--tier={tier}");
        let outcome = run(&dir, &argv(&["--inflight", &tier_flag, &json]))?;
        refused_before_running(&dir, &outcome, &format!("tier {tier} is not one"))?;
    }
    Ok(())
}

/// The record is JSON or it is not written: a run with no rounds measures nothing,
/// and a record that carries `NaN` is a file no JSON reader will open.
#[test]
fn sim_a_run_with_no_rounds_is_refused_and_writes_no_record() -> TestResult {
    let dir = Cwd::fresh("rounds")?;
    let json = format!("--json={}", dir.file("record.json").display());
    let outcome = run(&dir, &argv(&["--rounds=0", &json]))?;
    refused_before_running(&dir, &outcome, "rounds must be at least 1")
}

/// The fewest rounds the rig takes still writes numbers a JSON reader opens: one
/// sample has a median and no spread, never a `NaN` or an infinity.
#[test]
fn sim_one_round_writes_a_record_of_finite_numbers() -> TestResult {
    let dir = Cwd::fresh("one-round")?;
    let record = dir.file("record.json");
    let json = format!("--json={}", record.display());
    let outcome = run(&dir, &argv(&["--rounds=1", &json]))?;
    assert_eq!(outcome.code, Some(0), "{}", outcome.stderr);
    let written = slurp(&record)?;
    assert!(written.contains("\"rounds\":1"), "no record: {written:?}");
    assert!(
        !written.contains("NaN") && !written.contains("inf"),
        "a record with non-JSON numbers:\n{written}"
    );
    Ok(())
}
