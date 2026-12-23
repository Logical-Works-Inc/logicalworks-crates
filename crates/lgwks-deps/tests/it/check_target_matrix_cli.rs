//! `check-target-matrix --list`: the cargo commands the matrix runs, printed
//! without running them, so what each check enforces can be read and held.

use std::process::Command;

/// Source: CI run 47344169413, where `use child::trace_error;` was unused off
/// Unix, passed this matrix and broke main's Windows build, which denies
/// warnings. Proves: every check the shipped binary would run denies warnings
/// and names its target, so a target-only warning fails the matrix. With no
/// `PATH`, it also proves `--list` runs no tool: no rustup, rustc or cargo.
#[test]
fn every_check_denies_warnings() -> Result<(), Box<dyn std::error::Error>> {
    let target = "x86_64-unknown-freebsd";
    let output = Command::new(env!("CARGO_BIN_EXE_check-target-matrix"))
        .args(["--list", target])
        .env("PATH", "")
        .output()?;
    let printed = String::from_utf8(output.stdout)?;
    assert!(output.status.success(), "--list exited {}", output.status);
    let commands: Vec<&str> = printed
        .lines()
        .filter(|line| line.contains(&format!("--target {target}")))
        .collect();
    assert!(
        commands.len() >= 6,
        "the matrix lists {} checks for {target}: {printed}",
        commands.len()
    );
    for command in commands {
        assert!(
            command.starts_with("cargo check --locked")
                && command.contains("--config build.warnings=\"deny\""),
            "a check lets a warning pass: {command}"
        );
    }
    Ok(())
}

/// Source: queue run 51161778286, where each row checked the host after the one
/// target it named, 94 s a row. Proves: the named targets are the whole run, each
/// once, and a flag or an empty word is refused with the usage line, never handed
/// to rustup or cargo as a target. With no `PATH`, no tool runs.
#[test]
fn named_targets_are_the_whole_run_and_a_flag_is_no_target()
-> Result<(), Box<dyn std::error::Error>> {
    let run = |words: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_check-target-matrix"))
            .args(words)
            .env("PATH", "")
            .output()
    };
    let (first, second) = ("wasm32-wasip1", "aarch64-linux-android");
    let once = run(&["--list", first, second])?;
    let twice = run(&["--list", first, second, first])?;
    assert!(once.status.success() && !once.stdout.is_empty());
    assert_eq!(
        once.stdout, twice.stdout,
        "a target named twice is checked once"
    );
    let printed = String::from_utf8(once.stdout)?;
    assert!(
        printed
            .lines()
            .all(|line| line.contains(first) || line.contains(second)),
        "only the named targets are checked: {printed}"
    );
    for words in [
        &["--help"][..],
        &["-j4"],
        &[first, "--dry-run"],
        &["--list", "-h"],
        &[""],
    ] {
        let refused = run(words)?;
        assert_eq!(refused.status.code(), Some(2), "{words:?}");
        let said = String::from_utf8(refused.stderr)?;
        assert!(
            said.contains("usage: check-target-matrix"),
            "{words:?}: {said}"
        );
    }
    Ok(())
}
