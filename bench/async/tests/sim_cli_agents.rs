//! The `lgwks-bench-async` command line as an agent that guesses drives it: flags
//! spelled the way other tools spell them, values pasted with quotes and marks,
//! the same flag twice, and a terminal that has stopped listening.
//!
//! The sibling file `sim_cli.rs` tells the near-miss, wrong-dash, garbage-number
//! and ordering stories. These are the ones it does not: a value given as the next
//! word (`--rounds 5`), a word that is no flag at all (`help`, `-h`, an empty
//! string, a byte-order mark), a switch handed a value, a flag a hundred thousand
//! letters long, the last of two `--rounds`, and a refusal or a run whose standard
//! error is a full disk. Every refusal must name what it refused, exit 1, print
//! nothing to standard output, write nothing, and happen before the run begins;
//! the `--json=` record a run does write holds only numbers a reader parses.

mod common;

use common::{Cwd, argv, run, slurp, text};

/// What a test fails with.
type TestResult = Result<(), String>;

/// Asserts the refusal contract for `args` and returns the last line it wrote.
fn refused(tag: &str, args: &[&str]) -> Result<String, String> {
    let dir = Cwd::fresh(tag)?;
    let outcome = run(&dir, &argv(args))?;
    assert_eq!(
        outcome.code,
        Some(1),
        "{args:?} was not refused with exit 1:\n{}",
        outcome.stderr
    );
    assert!(
        outcome.stdout.is_empty(),
        "{args:?} wrote to standard output"
    );
    assert!(
        !outcome.stderr.contains("host cores"),
        "{args:?} was refused only after the run began"
    );
    assert_eq!(dir.names()?, Vec::<String>::new(), "{args:?} left files");
    Ok(outcome.last_line().to_owned())
}

/// Other tools write `--rounds 5` and `--json out.json`. This rig writes `=`, so
/// the first half is a flag it does not have: the refusal names it, and the number
/// that followed is never taken for a stray word or a value.
#[test]
fn sim_a_value_given_as_the_next_word_is_refused_as_the_flag_it_is_not() -> TestResult {
    for flag in [
        "rounds",
        "json",
        "window",
        "tier",
        "workers",
        "body-kind",
        "cpu-rounds",
        "bound",
    ] {
        for value in ["5", "out.json", "cpu"] {
            let spelled = format!("--{flag}");
            let line = refused("space", &[&spelled, value])?;
            assert_eq!(
                line,
                format!("Error: unknown flag --{flag}"),
                "`{spelled} {value}`"
            );
        }
    }
    Ok(())
}

/// Words that are no flag: a help request in the three common spellings, an empty
/// string from an unset shell variable, a flag pasted with a leading space, a
/// byte-order mark, a no-break space, literal quotes. Each is refused as the stray
/// word it is and shown quoted, so the invisible ones can be seen.
#[test]
fn sim_a_word_that_is_not_a_flag_is_refused_and_shown_quoted() -> TestResult {
    for stray in [
        "-h",
        "-V",
        "help",
        "version",
        "",
        " --rounds=3",
        "\u{feff}--rounds=3",
        "\u{a0}--sim-open-loop",
        "'--rounds=3'",
        "\"--rounds=3\"",
        "5",
        "./out.json",
    ] {
        let line = refused("stray", &["--sim-open-loop", stray])?;
        let want = format!("Error: argument {stray:?} is not a --flag");
        assert!(
            line.starts_with(&want),
            "{stray:?}: the refusal was `{line}`"
        );
    }
    Ok(())
}

/// A switch takes no value, so `--sim-open-loop=true` is not the switch, and `--`
/// alone or with a stray dash is not any flag: each is refused by its own text. A
/// pasted flag a hundred thousand letters long is refused too, in one line, with
/// no panic and no truncation of the name it was refused for.
#[test]
fn sim_a_switch_handed_a_value_or_an_endless_flag_is_refused_by_its_own_text() -> TestResult {
    for spelled in [
        "--sim-open-loop=true",
        "--sim-open-loop=",
        "--tiers=1",
        "--",
        "---sim-open-loop",
        "--=5",
    ] {
        let line = refused("valued-switch", &[spelled])?;
        assert_eq!(
            line,
            format!("Error: unknown flag {spelled}"),
            "{spelled:?} was refused by another name"
        );
    }
    let endless = format!("--{}", "x".repeat(100_000));
    let line = refused("endless", &[&endless])?;
    assert_eq!(
        line,
        format!("Error: unknown flag {endless}"),
        "the long flag was cut or reworded"
    );
    Ok(())
}

/// The same flag twice: the later one wins, so `--rounds=0 --rounds=2` is a run of
/// two rounds and `--rounds=2 --rounds=0` is the refusal for none. A bad flag
/// anywhere is named before the rounds count is judged, so `--rounds=0 --bogus`
/// names `--bogus` and not the zero.
#[test]
fn sim_the_last_of_two_rounds_wins_and_a_bad_flag_is_named_before_the_count() -> TestResult {
    let dir = Cwd::fresh("twice")?;
    let accepted = run(
        &dir,
        &argv(&["--rounds=0", "--rounds=2", "--sim-open-loop"]),
    )?;
    assert_eq!(accepted.code, Some(0), "{}", accepted.stderr);
    assert!(
        accepted.stderr.contains("seeded open-loop simulation"),
        "the model did not run:\n{}",
        accepted.stderr
    );
    assert!(accepted.stdout.is_empty(), "the model wrote to stdout");
    assert_eq!(dir.names()?, Vec::<String>::new(), "the model left files");

    assert_eq!(
        refused("none", &["--rounds=2", "--rounds=0", "--sim-open-loop"])?,
        "Error: rounds must be at least 1: a run with no rounds measures nothing"
    );
    assert_eq!(
        refused("zero-then-bogus", &["--rounds=0", "--bogus"])?,
        "Error: unknown flag --bogus"
    );
    assert_eq!(
        refused("bogus-then-zero", &["--bogus", "--rounds=0"])?,
        "Error: unknown flag --bogus"
    );
    Ok(())
}

/// A terminal that stopped listening (a full disk behind a redirect) must not turn
/// a refusal into a crash or a good run into a failure: the refusal still exits 1,
/// the model still exits 0, and neither dies of a panic (exit 101).
#[cfg(target_os = "linux")]
#[test]
fn sim_a_full_disk_behind_standard_error_changes_no_exit_code() -> TestResult {
    use std::process::{Command, Stdio};
    let mut wrong = Vec::new();
    for (args, want) in [
        (["--bogus"], Some(1)),
        (["--sim-open-loop"], Some(0)),
        (["--rounds=0"], Some(1)),
    ] {
        let dir = Cwd::fresh("full")?;
        let full = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .map_err(text)?;
        let status = Command::new(env!("CARGO_BIN_EXE_lgwks-bench-async"))
            .args(args)
            .current_dir(dir.path())
            .env_remove("LGWKS_LOG")
            .env_remove("RUST_LOG")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(full)
            .status()
            .map_err(text)?;
        if status.code() != want {
            wrong.push(format!("{args:?} exited {:?}, not {want:?}", status.code()));
        }
        assert_eq!(dir.names()?, Vec::<String>::new(), "{args:?} left files");
    }
    assert!(
        wrong.is_empty(),
        "standard error on a full disk changed an exit code: {wrong:#?}"
    );
    Ok(())
}

/// A tier that is not one of the five the rig measures is never a quiet success:
/// exit 0 with an empty record is a run nobody asked for, dressed as a result.
#[test]
fn sim_an_in_flight_tier_the_rig_does_not_have_is_refused_by_name() -> TestResult {
    for tier in ["0", "1", "99", "101", "7", "18446744073709551615"] {
        let tier_flag = format!("--tier={tier}");
        let said = refused("tier", &["--inflight", &tier_flag, "--json=record.json"])?;
        assert!(
            said.contains(&format!("tier {tier} is not one")),
            "the refusal does not name tier {tier}: {said:?}"
        );
    }
    Ok(())
}

/// The record is JSON or it is not written: a run with no rounds measures nothing,
/// and a record that carries `NaN` is a file no JSON reader will open.
#[test]
fn sim_a_run_with_no_rounds_is_refused_and_writes_no_record() -> TestResult {
    let said = refused("rounds", &["--rounds=0", "--json=record.json"])?;
    assert!(
        said.contains("rounds must be at least 1"),
        "the refusal does not say why: {said:?}"
    );
    Ok(())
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
    assert!(
        outcome.messages().iter().all(|said| !said.contains("NaN")),
        "the report printed a number that is not one"
    );
    Ok(())
}
