//! The committed `rust-toolchain.toml` as a bump leaves it, held to the one reader
//! nobody here wrote: `rustup` itself.
//!
//! Source: the bump of the nightly pin (`nightly-2026-12-14` to `nightly-2026-12-19`)
//! rewrites one line of one file, and every promise about it rests on the readers
//! of that line agreeing with the program that really selects the compiler. The
//! readers of this repository (the gate, the resolve step, the warm step) were each
//! proved against the others; none was proved against `rustup show active-toolchain`.
//! Requirement proved: the committed file, every spelling of it a hurried person or
//! a Windows checkout leaves, and every date a bump can land on name, to the gate and
//! to the resolve step, the nightly `rustup` selects, or are refused; and a green
//! gate never stands over a file `rustup` reads differently.

use std::collections::BTreeSet;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::ci_two_speed::step_body;
use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim::Rng;
use crate::sim_toolchain_gate::{Outcome, Tree};
use crate::toolchain_box::{Scratch, TestResult, another, read, repo, resolve_body};

const WARM: &str = ".github/actions/warm-toolchain/action.yml";
const WARM_STEP: &str = "Take the toolchain a warm run names";
const PIN_FILE: &str = "rust-toolchain.toml";

/// The channel the committed file names, read as the plain file spells it.
fn committed_channel() -> Result<String, Box<dyn Error>> {
    let text = read(PIN_FILE)?;
    let line = text
        .lines()
        .find(|line| line.trim_start().starts_with("channel"))
        .ok_or("rust-toolchain.toml names no channel")?;
    let value = line
        .split('"')
        .nth(1)
        .ok_or("the committed channel is not a double-quoted string")?;
    Ok(value.to_owned())
}

/// A scratch directory of this file, fresh, under the test target directory.
fn fresh(label: &str) -> Result<PathBuf, Box<dyn Error>> {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("pin-bump-{label}"));
    if root.exists() {
        fs::remove_dir_all(&root)?;
    }
    fs::create_dir_all(&root)?;
    Ok(root)
}

/// What `rustup show active-toolchain` says of a directory holding `bytes` as its
/// toolchain file: the nightly's `nightly-YYYY-MM-DD` without the host triple, or
/// the words it refused with. It runs with no network, no auto-install and its own
/// homes, so it can neither fetch a compiler nor read the developer's settings.
fn rustup_reads(label: &str, bytes: &[u8]) -> Result<Result<String, String>, Box<dyn Error>> {
    let root = fresh(label)?;
    for dir in ["work", "home", "rustup", "cargo"] {
        fs::create_dir_all(root.join(dir))?;
    }
    fs::write(root.join("work").join(PIN_FILE), bytes)?;
    let mut command = Command::new("rustup");
    command
        .args(["show", "active-toolchain"])
        .current_dir(root.join("work"))
        .env_clear()
        .env("HOME", root.join("home"))
        .env("RUSTUP_HOME", root.join("rustup"))
        .env("CARGO_HOME", root.join("cargo"))
        .env("RUSTUP_AUTO_INSTALL", "0")
        .env("RUSTUP_DIST_SERVER", "http://127.0.0.1:9")
        .env("RUSTUP_UPDATE_ROOT", "http://127.0.0.1:9");
    if let Some(path) = std::env::var_os("PATH") {
        command.env("PATH", path);
    }
    let output = command.output()?;
    fs::remove_dir_all(&root)?;
    let said = String::from_utf8_lossy(&output.stdout).into_owned();
    let complaint = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    // Newer rustups refuse an override that names a nightly nobody installed, and
    // say which one in the refusal; older ones print it. Both are a reading.
    let uninstalled = complaint
        .split('\'')
        .nth(1)
        .filter(|_| complaint.contains("specifies an uninstalled toolchain"));
    let name = match (output.status.success(), uninstalled) {
        (false, None) => return Ok(Err(complaint)),
        (false, Some(named)) => named,
        (true, _) => said
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().next())
            .ok_or("rustup printed no toolchain")?,
    };
    // `nightly-2026-12-19-aarch64-apple-darwin`: the date is the first 18 bytes.
    let dated = match (name.get(..18), name.get(18..19)) {
        (Some(head), Some("-")) if name.starts_with("nightly-") => head,
        _ => name,
    };
    Ok(Ok(dated.to_owned()))
}

/// What the resolve step of `hosted-rust` answers for a toolchain file holding
/// `text` and nothing asked: its exit code and the nightly it wrote.
fn resolve_reads(label: &str, text: &str) -> Result<(Option<i32>, String), Box<dyn Error>> {
    let scratch = Scratch::new(label)?;
    scratch.put(PIN_FILE, text)?;
    let ran = scratch.run(&resolve_body()?, &[("ASKED", ""), ("WARM", "")])?;
    scratch.finish()?;
    let answer = match ran.output.strip_prefix("toolchain=") {
        Some(rest) => rest.trim_end_matches('\n').to_owned(),
        None => String::new(),
    };
    Ok((ran.code, answer))
}

/// Puts `text` in the copy as the toolchain file and returns the gate's verdict.
fn gate_on(tree: &Tree, text: &str) -> Result<Outcome, Box<dyn Error>> {
    fs::write(tree.root.join(PIN_FILE), text)?;
    tree.parity()
}

#[test]
fn sim_rustup_the_gate_the_resolve_and_the_warm_name_one_nightly_for_the_committed_file()
-> TestResult {
    // Story: Dependabot lands the bump, a person on a plane merges it, and the
    // programs that read the file (the gate, rustup, the resolve step, the warm) must
    // each end on the one nightly it names, with nothing rewritten behind anyone's back.
    let channel = committed_channel()?;
    let committed = read(PIN_FILE)?;

    let rustup = rustup_reads("committed", committed.as_bytes())?;
    assert_eq!(
        rustup,
        Ok(channel.clone()),
        "rustup selects the nightly the file names"
    );

    let (code, answer) = resolve_reads("pin-bump-committed", &committed)?;
    assert_eq!(code, Some(0), "the resolve step reads the committed file");
    assert_eq!(answer, channel, "the resolve step answers rustup's nightly");

    let tree = Tree::new("pin-bump-committed")?;
    let verdict = tree.parity()?;
    tree.finish()?;
    assert_eq!(verdict.code, Some(0), "the gate: {}", verdict.stderr);
    assert!(
        verdict.stdout.contains("toolchain agree"),
        "the gate says what agreed: {:?}",
        verdict.stdout
    );

    // The warm asked for the nightly the file already names changes no byte, and
    // says so: a re-dispatch of a merged bump must be a no-op.
    let scratch = Scratch::new("pin-bump-warm")?;
    scratch.put(PIN_FILE, &committed)?;
    let warmed = scratch.run(
        &step_body(&read(WARM)?, WARM_STEP)?,
        &[("WARM", channel.as_str())],
    )?;
    let kept = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("one-source-pin-bump-warm")
        .join(PIN_FILE);
    let after = fs::read_to_string(kept)?;
    scratch.finish()?;
    assert_eq!(warmed.code, Some(0), "the warm of the pinned day passes");
    assert_eq!(
        after, committed,
        "the warm of the pinned day changes no byte"
    );
    assert_eq!(
        warmed.output,
        format!("toolchain={channel}\n"),
        "the warm names the nightly the file names"
    );
    Ok(())
}

#[test]
fn the_pin_file_is_one_table_of_two_keys_in_plain_bytes_and_no_other_file_pins_a_directory()
-> TestResult {
    // Story: an agent regenerates the toolchain file from a template with a BOM, a
    // `path` key or a `targets` list, or a person drops a second `rust-toolchain.toml`
    // beside a crate to make one build easier: rustup picks the nearest file, so a
    // build run from that directory compiles on another compiler than every gate read.
    let bytes = fs::read(repo().join(PIN_FILE))?;
    assert!(
        bytes.is_ascii(),
        "the pin file is ASCII: a BOM or a lookalike digit is no pin"
    );
    assert!(
        !bytes.contains(&b'\r'),
        "the pin file ends its lines with LF"
    );
    assert!(!bytes.contains(&b'\t'), "the pin file holds no tab");
    assert_eq!(
        bytes.last(),
        Some(&b'\n'),
        "the pin file ends with a newline"
    );
    let text = String::from_utf8(bytes)?;
    let mut tables = 0_usize;
    let mut keys = BTreeSet::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            tables = tables.saturating_add(1);
            assert_eq!(line, "[toolchain]", "the only table is [toolchain]");
        } else if let Some((key, _)) = line.split_once('=') {
            assert!(keys.insert(key.trim().to_owned()), "{key} is set once");
        } else {
            assert!(
                line.is_empty() || line.starts_with('#'),
                "unread line {line:?}"
            );
        }
    }
    assert_eq!(tables, 1, "one [toolchain] table");
    assert_eq!(
        keys,
        BTreeSet::from(["channel".to_owned(), "components".to_owned()]),
        "rustup reads `path`, `profile` and `targets` too; the pin sets none"
    );

    let mut found = Vec::new();
    let mut open = vec![repo()];
    while let Some(dir) = open.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.file_type()?.is_dir() {
                if !matches!(
                    name.as_str(),
                    "target" | ".git" | "node_modules" | ".codegraph"
                ) {
                    open.push(entry.path());
                }
            } else if (name == "rust-toolchain" || name == "rust-toolchain.toml")
                && entry.path() != repo().join(PIN_FILE)
            {
                found.push(entry.path());
            }
        }
    }
    found.sort();
    assert_eq!(
        found,
        Vec::<PathBuf>::new(),
        "a second toolchain file pins a directory"
    );
    Ok(())
}

/// The components of a toolchain file's `components = [..]` line.
fn components(text: &str) -> BTreeSet<String> {
    match text
        .lines()
        .find(|line| line.trim_start().starts_with("components"))
    {
        Some(line) => line
            .split('"')
            .skip(1)
            .step_by(2)
            .map(str::to_owned)
            .collect(),
        None => BTreeSet::new(),
    }
}

/// The components a Dockerfile installs with `--component NAME`.
fn baked(text: &str) -> BTreeSet<String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    words
        .windows(2)
        .filter(|pair| pair.first() == Some(&"--component"))
        .filter_map(|pair| pair.get(1).map(|name| (*name).to_owned()))
        .collect()
}

#[test]
fn the_components_the_pin_asks_rustup_for_are_the_ones_the_image_already_holds() -> TestResult {
    // Story: a bump regenerates the file with `rust-src` or `miri` added. Rustup
    // installs a listed component on first use, so every row that starts in the baked
    // image downloads it cold, and a row with no network fails far from the cause.
    let wanted = components(&read(PIN_FILE)?);
    let held = baked(&read(".github/ci-image/Dockerfile")?);
    assert!(!wanted.is_empty(), "the pin names its components");
    let missing: Vec<&String> = wanted.difference(&held).collect();
    assert!(
        missing.is_empty(),
        "components the pin wants and the image does not bake: {missing:?}"
    );
    // The check itself must see a stranger: one component more than the image holds.
    let stranger = components("[toolchain]\ncomponents = [\"clippy\", \"rust-src\"]\n");
    assert_eq!(
        stranger.difference(&held).cloned().collect::<Vec<_>>(),
        vec!["rust-src".to_owned()],
        "an unbaked component is seen"
    );
    Ok(())
}

/// How one file of the draw is spelled.
const HEADERS: [&str; 6] = [
    "[toolchain]",
    "[toolchain] # note",
    "[ toolchain ]",
    "[\"toolchain\"]",
    "['toolchain']",
    "[toolchain]   ",
];
const KEYS: [&str; 4] = ["channel", "\"channel\"", "'channel'", "channel  "];
const SEPARATORS: [&str; 3] = [" = ", "=", " =\t"];
/// What may sit above the table; `{X}` is a decoy channel.
const BEFORE: [&str; 6] = [
    "",
    "# a note\n",
    "[metadata]\nname = \"x\"\n",
    "[metadata]\nchannel = \"{X}\"\n",
    "toolchain.channel = \"{X}\"\n",
    "note = \"\"\"\n[toolchain]\nchannel = \"{X}\"\n\"\"\"\n",
];
/// What may sit below the key.
const AFTER: [&str; 6] = [
    "components = [\"clippy\", \"rustfmt\"]\n",
    "",
    "[profile.ci]\nchannel = \"{X}\"\n",
    "channel = \"{X}\"\n",
    "path = \"/tmp\"\n",
    "[toolchain]\nchannel = \"{X}\"\n",
];

/// The value of the channel key, spelled one of nine ways; any other `kind` is
/// the plain one.
fn value(kind: u32, date: &str) -> Result<String, Failure> {
    Ok(match kind {
        1 => format!("'{date}'"),
        2 => format!("\"\"\"{date}\"\"\""),
        3 => format!("'''{date}'''"),
        4 => format!("\"{date}\" # note"),
        5 => {
            // The last digit as a TOML unicode escape: the same nightly to a TOML
            // reader, a different string to a line reader.
            let mut head: Vec<char> = date.chars().collect();
            let Some(last) = head.pop() else {
                return refuse("an empty date");
            };
            format!(
                "\"{}\\u{:04X}\"",
                head.into_iter().collect::<String>(),
                u32::from(last)
            )
        }
        6 => format!("\"{date} \""),
        7 => format!("\"{date}-x86_64-unknown-linux-gnu\""),
        8 => format!("\"{}\"", date.to_uppercase()),
        _ => format!("\"{date}\""),
    })
}

/// One drawn toolchain file for the nightly `date` and a decoy, and whether it is
/// the plain committed file.
fn drawn(rng: &mut Rng, plain: bool, date: &str, decoy: &str) -> Result<(String, bool), Failure> {
    if plain {
        return Ok((read(PIN_FILE)?, true));
    }
    let before = *rng.pick_named("before", &BEFORE)?;
    let header = *rng.pick_named("header", &HEADERS)?;
    let key = *rng.pick_named("key", &KEYS)?;
    let separator = *rng.pick_named("separator", &SEPARATORS)?;
    let after = *rng.pick_named("after", &AFTER)?;
    let kind = rng.below(9);
    let ending = rng.below(4);
    let mut text = format!(
        "{before}{header}\n{key}{separator}{}\n{after}",
        value(kind, date)?
    )
    .replace("{X}", decoy);
    match ending {
        1 => text = text.replace('\n', "\r\n"),
        2 => text = text.trim_end_matches('\n').to_owned(),
        3 => text.insert(0, '\u{feff}'),
        _ => {}
    }
    Ok((text, false))
}

#[test]
fn sim_a_green_gate_never_stands_over_a_file_rustup_reads_as_another_nightly() -> TestResult {
    // Story: a Windows editor adds a BOM and CRLF, a person writes the header as
    // `[ toolchain ]`, an agent quotes the key, pastes a decoy table above it, spells
    // the last digit as a TOML escape or leaves a second `channel` below. TOML allows
    // some of these and refuses others; the gate, the resolve step and rustup each
    // read the file their own way. Whatever the gate passes, rustup must select the
    // nightly the bump named, and whatever the resolve step answers must be the one
    // rustup selects.
    let date = committed_channel()?;
    let decoy = another(&date)?;
    let tree = Tree::new("pin-bump-differential")?;
    let mut silent: Vec<String> = Vec::new();
    let mut loud: Vec<String> = Vec::new();
    replay_sweep("pin-bump-differential", 6, |rng: &mut Rng, trace| {
        for round in 0..12_u32 {
            let (text, plain) = drawn(rng, round == 0, &date, &decoy)?;
            let gate = gate_on(&tree, &text)?;
            let rustup = rustup_reads("differential", text.as_bytes())?;
            let (code, answer) = resolve_reads("pin-bump-differential-resolve", &text)?;
            trace.record(&format!(
                "{round} {:?} {rustup:?} {code:?} {answer}",
                gate.code
            ));
            let shown = format!("{text:?}");
            if plain && !(gate.code == Some(0) && rustup.as_ref() == Ok(&date) && code == Some(0))
            {
                silent.push(format!(
                    "{shown}: the committed file was refused or misread"
                ));
            }
            // A wrong compiler, silently: a green gate over a file rustup reads as
            // another nightly, or a resolve step that answers one nightly where
            // rustup selects another. A refusal by the resolve step is the designed
            // fail-closed answer to a spelling it cannot read and is no finding.
            if let Ok(selected) = rustup.as_ref().map(String::as_str)
                && ((gate.code == Some(0) && selected != date)
                    || (code == Some(0) && answer != selected))
            {
                silent.push(format!(
                    "{shown}: gate {:?}, resolve {answer:?}, rustup {selected}",
                    gate.code
                ));
            }
            if gate.code == Some(0) && code == Some(0) && answer != date {
                silent.push(format!("{shown}: gate green, resolve answered {answer:?}"));
            }
            // Loud: the gate says "toolchain agree" and rustup refuses the file, so
            // every job fails later and elsewhere than the gate.
            if gate.code == Some(0)
                && let Some(words) = rustup.as_ref().err()
            {
                loud.push(format!("{shown}: gate green, rustup refuses: {words}"));
            }
            if gate.code != Some(0) && gate.code != Some(1) {
                silent.push(format!("{shown}: the gate ended with {:?}", gate.code));
            }
        }
        Ok(())
    })?;
    fs::write(tree.root.join(PIN_FILE), read(PIN_FILE)?)?;
    let control = tree.parity()?;
    tree.finish()?;
    assert_eq!(control.code, Some(0), "the committed file passes again");
    silent.sort();
    silent.dedup();
    assert!(
        silent.is_empty(),
        "readers that select another nightly than rustup:\n{}",
        silent.join("\n")
    );
    loud.sort();
    loud.dedup();
    assert!(
        loud.is_empty(),
        "a green gate over a file rustup refuses:\n{}",
        loud.join("\n")
    );
    Ok(())
}

#[test]
fn sim_every_day_a_bump_can_land_on_is_read_alike_and_no_day_the_calendar_lacks_is() -> TestResult {
    // Story: the nightly of the 29th of February, of New Year's Eve and of the first
    // day of a year are real days; the 29th of 2027 and of 2100, the 31st of April and
    // a day written with a fullwidth digit are not. The gate must pass the real ones
    // with every reader on rustup's nightly, and refuse the others in words that name
    // the file, before any job builds.
    let committed = read(PIN_FILE)?;
    let channel = committed_channel()?;
    let tree = Tree::new("pin-bump-days")?;
    let mut failures: Vec<String> = Vec::new();
    for day in [
        "nightly-2028-02-29",
        "nightly-2000-02-29",
        "nightly-2027-01-01",
        "nightly-2026-12-31",
        "nightly-2026-04-30",
        "nightly-2099-12-31",
    ] {
        let text = committed.replace(&channel, day);
        let gate = gate_on(&tree, &text)?;
        let rustup = rustup_reads("days", text.as_bytes())?;
        let (code, answer) = resolve_reads("pin-bump-days-resolve", &text)?;
        if gate.code != Some(0)
            || rustup.as_ref() != Ok(&day.to_owned())
            || (code, answer.as_str()) != (Some(0), day)
        {
            failures.push(format!(
                "{day}: gate {:?} ({}), rustup {rustup:?}, resolve {code:?} {answer:?}",
                gate.code, gate.stderr
            ));
        }
    }
    for day in [
        "nightly-2027-02-29",
        "nightly-2100-02-29",
        "nightly-1900-02-29",
        "nightly-2026-12-32",
        "nightly-2026-04-31",
        "nightly-2026-00-05",
        "nightly-2026-12-00",
        "nightly-2026-13-01",
        "nightly-2026-12-019",
        "nightly-26-12-19",
        "nightly-\u{ff12}\u{ff10}\u{ff12}\u{ff16}-12-19",
        "nightly-2026-12-19\u{200b}",
        "nightly-2026-12-19-aarch64-apple-darwin",
        "nightly",
        "stable",
    ] {
        let text = committed.replace(&channel, day);
        let gate = gate_on(&tree, &text)?;
        if gate.code != Some(1) || !gate.stderr.contains(PIN_FILE) {
            failures.push(format!(
                "{day:?}: the gate answered {:?} ({:?}) instead of refusing the file by name",
                gate.code, gate.stderr
            ));
        }
        if gate.stdout.contains("toolchain agree") {
            failures.push(format!("{day:?}: the gate said the toolchains agree"));
        }
    }
    fs::write(tree.root.join(PIN_FILE), &committed)?;
    let control = tree.parity()?;
    tree.finish()?;
    assert_eq!(control.code, Some(0), "the committed file passes again");
    assert!(
        failures.is_empty(),
        "days read wrongly:\n{}",
        failures.join("\n")
    );
    Ok(())
}
