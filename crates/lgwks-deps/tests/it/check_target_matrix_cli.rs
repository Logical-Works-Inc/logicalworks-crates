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
