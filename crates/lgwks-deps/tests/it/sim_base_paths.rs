//! The paths main's dependency build is restored under, held to what rust-cache
//! saved, on every OS, under seeded spellings of the home and the workspace.
//!
//! Source: run 50131816703 (#1362). rust-cache saves each path through Node's
//! `path.join` and `path.resolve`, and actions/cache hashes the strings it is
//! given, so one `/` where Node wrote `\`, one trailing separator, one `./` is
//! another cache version and the restore finds nothing. Requirement proved: the
//! `Name the paths of main's dependency build` step of the hosted-rust action
//! writes, for each spelling of `CARGO_HOME`, `GITHUB_WORKSPACE` and the
//! `workspace` input, the six strings Node would write, in rust-cache's order,
//! as one block appended after the job's earlier outputs.
//!
//! The oracle is the logical path: each case draws the segments of a home and a
//! workspace, writes them with separators and noise a person or a runner could
//! type, and expects the segments joined once with the OS's own separator. No
//! case asks the step to answer from its own text.

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::ci_two_speed::step_body;
use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim::{Rng, Trace};

/// Seeds per sweep. Each seed spawns a bash per OS family.
const SEEDS: u64 = 96;

/// The step under test.
const STEP: &str = "Name the paths of main's dependency build";

/// The line that opens the block the step writes.
const OPEN: &str = "paths<<LGWKS_PATHS";

/// The line that closes it.
const CLOSE: &str = "LGWKS_PATHS";

/// What an earlier step of the job left in `GITHUB_OUTPUT`.
const EARLIER: &str = "hash=0123456789ab\nbase=none\n";

/// The leaves under `CARGO_HOME` rust-cache saves, in its order.
const LEAVES: [&str; 5] = ["bin", ".crates.toml", ".crates2.json", "registry", "git"];

/// Directory names a Windows runner or a person could hold: spaces, parentheses,
/// shell words, a percent sign, and a letter spelled both NFC and NFD.
const WINDOWS_NAMES: [&str; 14] = [
    "runneradmin",
    "Users",
    "a b",
    "Program Files (x86)",
    "Zo\u{eb}",
    "Zoe\u{301}",
    "\u{65e5}\u{672c}\u{8a9e}",
    "a&b",
    "it's",
    "100%",
    "$HOME",
    "$(touch PWNED)",
    "`touch PWNED`",
    "a;b",
];

/// Directory names a POSIX host could hold: everything above, and a glob, a
/// backslash, a leading dash and quotes, which Windows forbids or reads apart.
const POSIX_NAMES: [&str; 19] = [
    "runner",
    "work",
    "a b",
    "Zo\u{eb}",
    "Zoe\u{301}",
    "\u{65e5}\u{672c}\u{8a9e}",
    "a&b",
    "it's",
    "100%",
    "$HOME",
    "$(touch PWNED)",
    "`touch PWNED`",
    "a;b",
    "*",
    "[ab]",
    "-n",
    "a\\b",
    "\"quoted\"",
    "%s%n",
];

/// What one run of the step left behind.
struct Ran {
    /// Whether bash exited zero.
    succeeded: bool,
    /// The whole `GITHUB_OUTPUT` file afterwards.
    output: String,
    /// What the step created in its working directory.
    leftovers: Vec<String>,
}

/// The hosted-rust action's text, as the repository holds it.
fn action_text() -> Result<String, Failure> {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/actions/hosted-rust/action.yml");
    Ok(fs::read_to_string(path)?)
}

/// Runs the step under bash as CI does, with exactly `env` in its environment
/// and `earlier` already in `GITHUB_OUTPUT`, and removes what it made.
fn run_step(label: &str, env: &[(&str, &str)], earlier: &str) -> Result<Ran, Failure> {
    let scratch = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("sim-base-paths-{label}"));
    if scratch.exists() {
        fs::remove_dir_all(&scratch)?;
    }
    let cwd = scratch.join("cwd");
    fs::create_dir_all(&cwd)?;
    let output = scratch.join("output");
    fs::write(&output, earlier)?;
    let status = Command::new("/bin/bash")
        .arg("-c")
        .arg(step_body(&action_text()?, STEP)?)
        .current_dir(&cwd)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GITHUB_OUTPUT", &output)
        .envs(env.iter().copied())
        .stderr(Stdio::null())
        .status()?;
    let written = fs::read_to_string(&output)?;
    let mut leftovers = Vec::new();
    for entry in fs::read_dir(&cwd)? {
        leftovers.push(entry?.file_name().to_string_lossy().into_owned());
    }
    fs::remove_dir_all(&scratch)?;
    Ok(Ran {
        succeeded: status.success(),
        output: written,
        leftovers,
    })
}

/// The block the step must append for `lines`.
fn block(lines: &[String]) -> String {
    format!("{OPEN}\n{}\n{CLOSE}\n", lines.join("\n"))
}

/// Owned copies of `items`.
fn owned(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

/// A path written with the separators of `windows`, joined once. `drive` is the
/// drive of a Windows path and is empty on POSIX.
fn joined(windows: bool, drive: &str, segments: &[String]) -> String {
    let sep = if windows { "\\" } else { "/" };
    format!("{drive}{sep}{}", segments.join(sep))
}

/// The six strings Node's `path.join` writes for a home, a workspace root and
/// the workspace under it, in rust-cache's order.
fn node_paths(
    windows: bool,
    home: (&str, &[String]),
    root: (&str, &[String]),
    workspace: &[String],
) -> Vec<String> {
    let mut lines: Vec<String> = LEAVES
        .iter()
        .map(|leaf| {
            let mut segments = home.1.to_vec();
            segments.push((*leaf).to_owned());
            joined(windows, home.0, &segments)
        })
        .collect();
    let mut target = root.1.to_vec();
    target.extend(workspace.iter().cloned());
    target.push("target".to_owned());
    lines.push(joined(windows, root.0, &target));
    lines
}

/// How a path is written: the host's separators, and whether it carries the
/// noise `path.join` removes.
#[derive(Clone, Copy)]
struct Style {
    /// A Windows spelling, which may mix `\` and `/`.
    windows: bool,
    /// Doubled separators, `.` segments, detours through `..` and a trailing
    /// separator.
    noisy: bool,
}

/// One separator in `style`.
fn separator(rng: &mut Rng, style: Style) -> char {
    if style.windows && rng.coin() {
        '\\'
    } else {
        '/'
    }
}

/// `segments` written under `lead` in `style`. An absolute path puts a
/// separator before every segment; a relative one before every segment but the
/// first.
fn render(rng: &mut Rng, style: Style, lead: &str, absolute: bool, segments: &[String]) -> String {
    let mut text = String::from(lead);
    for (at, segment) in segments.iter().enumerate() {
        if at > 0 || absolute {
            text.push(separator(rng, style));
            if style.noisy && rng.chance(300) {
                text.push(separator(rng, style));
            }
            if style.noisy && rng.chance(300) {
                text.push('.');
                text.push(separator(rng, style));
            }
            if style.noisy && rng.chance(200) {
                text.push_str("detour");
                text.push(separator(rng, style));
                text.push_str("..");
                text.push(separator(rng, style));
            }
        } else if style.noisy && rng.chance(300) {
            text.push('.');
            text.push(separator(rng, style));
        }
        text.push_str(segment);
    }
    if style.noisy && rng.chance(400) {
        text.push(separator(rng, style));
    }
    text
}

/// `count` names drawn from `pool`.
fn names(rng: &mut Rng, pool: &[&str], count: u32) -> Result<Vec<String>, Failure> {
    let mut drawn = Vec::new();
    for _ in 0..count {
        drawn.push((*rng.pick_named("directory names", pool)?).to_owned());
    }
    Ok(drawn)
}

/// A Windows drive's label, `C:` or `D:`.
fn drive(rng: &mut Rng) -> &'static str {
    if rng.coin() { "C:" } else { "D:" }
}

/// Which parts of a case are spelled with noise.
#[derive(Clone, Copy)]
struct Noise {
    /// The `CARGO_HOME` value.
    home: bool,
    /// The `workspace` input.
    workspace: bool,
}

/// One seeded case on one OS family: draws the logical paths, spells them,
/// runs the step beside an earlier output, and requires Node's six strings
/// appended after it, in one block, with nothing else made or changed.
fn check_case(
    label: &str,
    rng: &mut Rng,
    trace: &mut Trace,
    windows: bool,
    noise: Noise,
) -> Result<(), Failure> {
    let pool: &[&str] = if windows {
        &WINDOWS_NAMES
    } else {
        &POSIX_NAMES
    };
    let (home_drive, root_drive) = if windows {
        (drive(rng), drive(rng))
    } else {
        ("", "")
    };
    let home_count = rng.between(1, 3);
    let home = names(rng, pool, home_count)?;
    let root_count = rng.between(2, 4);
    let root = names(rng, pool, root_count)?;
    let workspace_count = if rng.coin() { 0 } else { rng.between(1, 3) };
    let workspace = names(rng, pool, workspace_count)?;
    let home_style = Style {
        windows,
        noisy: noise.home,
    };
    let home_text = render(rng, home_style, home_drive, true, &home);
    let root_style = Style {
        windows,
        noisy: false,
    };
    let root_text = render(rng, root_style, root_drive, true, &root);
    let workspace_style = Style {
        windows,
        noisy: noise.workspace,
    };
    let workspace_text = if workspace.is_empty() {
        ".".to_owned()
    } else {
        render(rng, workspace_style, "", false, &workspace)
    };
    let os = if windows {
        "Windows"
    } else if rng.coin() {
        "Linux"
    } else {
        "macOS"
    };
    let decoy_home = joined(false, "", &owned(&["decoy", "home"]));
    let decoy_profile = joined(true, "C:", &owned(&["decoy", "profile"]));
    let ran = run_step(
        label,
        &[
            ("RUNNER_OS", os),
            ("CARGO_HOME", &home_text),
            ("HOME", &decoy_home),
            ("USERPROFILE", &decoy_profile),
            ("GITHUB_WORKSPACE", &root_text),
            ("WORKSPACE", &workspace_text),
        ],
        EARLIER,
    )?;
    let lines = node_paths(
        windows,
        (home_drive, &home),
        (root_drive, &root),
        &workspace,
    );
    let wanted = format!("{EARLIER}{}", block(&lines));
    trace.record(&format!(
        "{os} {home_text:?} {root_text:?} {workspace_text:?}"
    ));
    trace.record(&lines.join("|"));
    if !ran.succeeded {
        return refuse(format!(
            "the step failed on {os} for {home_text:?} {root_text:?} {workspace_text:?}"
        ));
    }
    if ran.output != wanted {
        return refuse(format!(
            "on {os} with CARGO_HOME {home_text:?}, GITHUB_WORKSPACE {root_text:?}, workspace \
             {workspace_text:?}: the output is {:?}, rust-cache saved {wanted:?}",
            ran.output
        ));
    }
    if !ran.leftovers.is_empty() {
        return refuse(format!(
            "a directory name was run as a command: {:?} appeared beside the step",
            ran.leftovers
        ));
    }
    Ok(())
}

/// A sweep of `check_case` over both OS families, replayed per seed.
fn sweep(name: &str, noise: Noise) -> Result<(), Failure> {
    replay_sweep(name, SEEDS, |rng: &mut Rng, trace: &mut Trace| {
        check_case(name, rng, trace, true, noise)?;
        check_case(name, rng, trace, false, noise)
    })
}

#[test]
fn sim_every_clean_spelling_becomes_the_strings_rust_cache_saved() -> Result<(), Failure> {
    // A runner hands the step a home written with one separator or a mix, a
    // workspace root, and names with spaces, parentheses, `$(...)`, backticks, a
    // percent sign and both Unicode normal forms; on Windows each `/` must be
    // the `\` Node wrote, on Linux and macOS no byte may change, and no name may
    // run as a command.
    sweep(
        "clean",
        Noise {
            home: false,
            workspace: false,
        },
    )
}

#[test]
fn sim_a_workspace_typed_with_noise_names_the_path_rust_cache_resolved() -> Result<(), Failure> {
    // A person types `workspace: bench/async/` or `./bench//async`; rust-cache
    // resolves it to one path, the step writes another, and the restore asks for
    // a version nobody saved.
    sweep(
        "noisy-workspace",
        Noise {
            home: false,
            workspace: true,
        },
    )
}

#[test]
fn sim_a_cargo_home_with_noise_names_the_path_rust_cache_joined() -> Result<(), Failure> {
    // `CARGO_HOME` set by a person's profile with a trailing separator: Node
    // joins `bin` to it with one separator, the step writes two.
    sweep(
        "noisy-home",
        Noise {
            home: true,
            workspace: false,
        },
    )
}

/// Runs the step for `env` beside `EARLIER` and requires exactly `lines` as the
/// block it adds.
fn expect(label: &str, env: &[(&str, &str)], lines: &[String]) -> Result<(), Failure> {
    let ran = run_step(label, env, EARLIER)?;
    if !ran.succeeded {
        return refuse(format!("{label}: the step failed"));
    }
    let wanted = format!("{EARLIER}{}", block(lines));
    if ran.output != wanted {
        return refuse(format!(
            "{label}: the step wrote {:?}, rust-cache saved {wanted:?}",
            ran.output
        ));
    }
    Ok(())
}

#[test]
fn a_workspace_typed_with_a_trailing_slash_resolves_to_one_target() -> Result<(), Failure> {
    // Story: `workspace: bench/async/` in a caller's workflow. Node resolves the
    // root without the slash, so the saved target has one separator before
    // `target`; the step wrote two, on every OS.
    let home = owned(&["opt", "cargo"]);
    let root = owned(&["work", "r", "r"]);
    let workspace = owned(&["bench", "async"]);
    for (windows, drive) in [(false, ""), (true, "D:")] {
        let os = if windows { "Windows" } else { "Linux" };
        let home_text = joined(windows, drive, &home);
        let root_text = joined(windows, drive, &root);
        let lines = node_paths(windows, (drive, &home), (drive, &root), &workspace);
        expect(
            &format!("slash-{os}"),
            &[
                ("RUNNER_OS", os),
                ("CARGO_HOME", &home_text),
                ("GITHUB_WORKSPACE", &root_text),
                ("WORKSPACE", "bench/async/"),
            ],
            &lines,
        )?;
    }
    Ok(())
}

#[test]
fn a_windows_job_without_cargo_home_names_the_profile_rust_cache_reads() -> Result<(), Failure> {
    // Story: a runner whose image sets no CARGO_HOME. Git Bash's `$HOME` is an
    // MSYS path (`/c/Users/name`); Node's `os.homedir()` is the profile
    // (`C:\Users\name`), so rust-cache saved under the drive-letter spelling and
    // the step asked for `\c\Users\name\.cargo\bin`.
    let profile = owned(&["Users", "runneradmin"]);
    let msys_home = joined(false, "", &owned(&["c", "Users", "runneradmin"]));
    let profile_text = joined(true, "C:", &profile);
    let root = owned(&["a", "r", "r"]);
    let root_text = joined(true, "D:", &root);
    let mut cargo = profile;
    cargo.push(".cargo".to_owned());
    let lines = node_paths(true, ("C:", &cargo), ("D:", &root), &[]);
    expect(
        "no-cargo-home-windows",
        &[
            ("RUNNER_OS", "Windows"),
            ("HOME", &msys_home),
            ("USERPROFILE", &profile_text),
            ("GITHUB_WORKSPACE", &root_text),
            ("WORKSPACE", "."),
        ],
        &lines,
    )
}

#[test]
fn an_unset_or_empty_cargo_home_falls_back_to_dot_cargo_under_home() -> Result<(), Failure> {
    // Story: a profile exports `CARGO_HOME=` (empty). rust-cache treats empty as
    // unset (`||`), so must the step; and a Windows home already in native form
    // is written with backslashes throughout.
    let root = owned(&["work", "r", "r"]);
    for (at, (windows, cargo_home)) in [
        (false, None),
        (false, Some("")),
        (true, None),
        (true, Some("")),
    ]
    .into_iter()
    .enumerate()
    {
        let drive = if windows { "D:" } else { "" };
        let os = if windows { "Windows" } else { "macOS" };
        let home = owned(&["Users", "runner"]);
        let home_text = joined(windows, drive, &home);
        let root_text = joined(windows, drive, &root);
        let mut cargo = home;
        cargo.push(".cargo".to_owned());
        let lines = node_paths(windows, (drive, &cargo), (drive, &root), &[]);
        let mut env = vec![
            ("RUNNER_OS", os),
            ("HOME", home_text.as_str()),
            ("USERPROFILE", home_text.as_str()),
            ("GITHUB_WORKSPACE", root_text.as_str()),
            ("WORKSPACE", "."),
        ];
        if let Some(value) = cargo_home {
            env.push(("CARGO_HOME", value));
        }
        expect(&format!("fallback-{at}"), &env, &lines)?;
    }
    Ok(())
}

#[test]
fn a_retried_step_appends_identical_blocks_and_keeps_every_earlier_output() -> Result<(), Failure> {
    // Story: the runner re-runs the step (a re-run of a failed job, an agent
    // that retries every step it sees fail), so the file already holds the first
    // block. Each run adds one whole block, byte for byte the first, and never
    // truncates the outputs before it.
    let home = owned(&["opt", "cargo"]);
    let root = owned(&["work", "r", "r"]);
    for (windows, drive) in [(true, "D:"), (false, "")] {
        let os = if windows { "Windows" } else { "Linux" };
        let home_text = joined(windows, drive, &home);
        let root_text = joined(windows, drive, &root);
        let mut file = EARLIER.to_owned();
        let mut first_block = String::new();
        for round in 0..4 {
            let ran = run_step(
                &format!("retry-{os}-{round}"),
                &[
                    ("RUNNER_OS", os),
                    ("CARGO_HOME", &home_text),
                    ("GITHUB_WORKSPACE", &root_text),
                    ("WORKSPACE", "bench/async"),
                ],
                &file,
            )?;
            if !ran.succeeded {
                return refuse(format!("{os} round {round}: the step failed"));
            }
            let Some(added) = ran.output.strip_prefix(&file) else {
                return refuse(format!(
                    "{os} round {round}: the output no longer starts with what was there: {:?}",
                    ran.output
                ));
            };
            if !added.starts_with(OPEN) || !added.ends_with(&format!("{CLOSE}\n")) {
                return refuse(format!(
                    "{os} round {round}: the step added {added:?}, not one whole block"
                ));
            }
            if round == 0 {
                first_block = added.to_owned();
            } else if added != first_block {
                return refuse(format!(
                    "{os} round {round}: the block changed from {first_block:?} to {added:?}"
                ));
            }
            file = ran.output;
        }
        if !file.starts_with(EARLIER) || file.matches(OPEN).count() != 4 {
            return refuse(format!("{os}: the file holds {file:?}, not four blocks"));
        }
    }
    Ok(())
}

#[test]
fn a_step_that_cannot_tell_the_os_never_leaves_half_a_block() -> Result<(), Failure> {
    // Story: a local runner that sets no RUNNER_OS. The step may refuse or it
    // may answer, but it must never open the block and not close it, because
    // the next step reads `paths` to the end of the file.
    let home = joined(false, "", &owned(&["opt", "cargo"]));
    let root = joined(false, "", &owned(&["work", "r", "r"]));
    let ran = run_step(
        "no-runner-os",
        &[
            ("CARGO_HOME", &home),
            ("GITHUB_WORKSPACE", &root),
            ("WORKSPACE", "."),
        ],
        EARLIER,
    )?;
    let Some(added) = ran.output.strip_prefix(EARLIER) else {
        return refuse(format!("the earlier outputs were lost: {:?}", ran.output));
    };
    if !ran.succeeded {
        if !added.is_empty() {
            return refuse(format!("the step failed and still wrote {added:?}"));
        }
        return Ok(());
    }
    if !added.starts_with(OPEN) || !added.ends_with(&format!("{CLOSE}\n")) {
        return refuse(format!("the step answered with half a block: {added:?}"));
    }
    Ok(())
}
