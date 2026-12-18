//! What a job learns about its toolchain once `rust-toolchain.toml` is the only
//! place the nightly is named, run through the `hosted-rust` action's own steps.
//!
//! Source: #1282 (PR #1365). The action's `toolchain` input became optional and a
//! first step resolves it. Requirement proved: a job that asks for nothing gets
//! the file's one channel in whatever shape the file is saved; a job that asks
//! gets its string untouched and unexecuted; no pin is guessed when the file
//! cannot be read; and the install step admits the nightly and the release and
//! refuses every other name before it touches the runner's toolchains.

use crate::replay::{refuse, replay_sweep};
use crate::sim::Rng;
use crate::toolchain_box::{
    Scratch, TestResult, another, nightly, pinned_body, read, release, resolve_body, toolchain_toml,
};

/// Seeds per sweep. Each seed spawns a bash.
const SEEDS: u64 = 40;

#[test]
fn sim_resolve_reads_the_one_channel_in_every_shape_it_is_written() -> TestResult {
    // Story: a Windows checkout turns the file to CRLF, a person drops the
    // spaces or the final newline, a comment above quotes an older date. The
    // output must still be the one channel, once, with nothing else.
    let body = resolve_body()?;
    replay_sweep("resolve-shapes", SEEDS, |rng, trace| {
        let channel = nightly(rng);
        let shape = rng.below(6);
        let scratch = Scratch::new("resolve-shapes")?;
        scratch.put("rust-toolchain.toml", &toolchain_toml(shape, &channel))?;
        let ran = scratch.run(&body, &[("ASKED", "")])?;
        trace.record(&format!("{shape} {channel} {:?}", ran.code));
        scratch.finish()?;
        if ran.code != Some(0) || ran.output != format!("toolchain={channel}\n") {
            return refuse(format!(
                "shape {shape}: code {:?}, output {:?}, wanted toolchain={channel}",
                ran.code, ran.output
            ));
        }
        if !ran.stdout.is_empty() || !ran.stderr.is_empty() || !ran.env_file.is_empty() {
            return refuse(format!(
                "shape {shape}: it said or exported more than the pin"
            ));
        }
        Ok(())
    })
}

#[test]
fn sim_resolve_passes_an_asked_toolchain_through_untouched() -> TestResult {
    // Story: a release job asks for a release with no rust-toolchain.toml in
    // reach, another asks with a name no shell may expand; the answer is the
    // asked string byte for byte, and no file appears on the runner.
    let body = resolve_body()?;
    let hostile = [
        "$(touch PWNED)",
        "`touch PWNED`",
        "a;touch PWNED",
        "x y",
        "-n",
        "*",
        "%s%n",
        "'quoted'",
        "nightly",
    ];
    replay_sweep("resolve-asked", SEEDS, |rng, trace| {
        let wanted = if rng.coin() {
            (*rng.pick_named("hostile", &hostile)?).to_owned()
        } else {
            release(rng)
        };
        let scratch = Scratch::new("resolve-asked")?;
        if rng.coin() {
            let other = nightly(rng);
            scratch.put("rust-toolchain.toml", &toolchain_toml(0, &other))?;
        }
        let ran = scratch.run(&body, &[("ASKED", &wanted)])?;
        let pwned = scratch.has("PWNED");
        trace.record(&format!("{wanted} {:?}", ran.code));
        scratch.finish()?;
        if pwned {
            return refuse(format!("{wanted:?} was run as a command"));
        }
        if ran.code != Some(0) || ran.output != format!("toolchain={wanted}\n") {
            return refuse(format!(
                "{wanted:?} came back as {:?} ({:?})",
                ran.output, ran.code
            ));
        }
        Ok(())
    })
}

#[test]
fn sim_resolve_refuses_rather_than_guess_a_pin() -> TestResult {
    // Story: the file is missing, empty, names no channel, or names one in a
    // spelling the step cannot read (a single-quoted literal, an indented key, a
    // commented line). The step stops with an error that names the file and
    // writes no pin, so no job builds on a toolchain nobody chose.
    let body = resolve_body()?;
    let files: [Option<&str>; 8] = [
        None,
        Some(""),
        Some("[toolchain]\n"),
        Some("[toolchain]\nchannel = \"\"\n"),
        Some("[toolchain]\nchannel = 'nightly-2026-11-12'\n"),
        Some("[toolchain]\n  channel = \"nightly-2026-11-12\"\n"),
        Some("[toolchain]\ncomponents = [\"clippy\"]\n# channel = \"nightly-2026-11-12\"\n"),
        Some("\u{feff}[toolchain]\r\ncomponents = [\"clippy\"]\r\n"),
    ];
    for (index, file) in files.into_iter().enumerate() {
        let scratch = Scratch::new("resolve-refuses")?;
        if let Some(text) = file {
            scratch.put("rust-toolchain.toml", text)?;
        }
        let ran = scratch.run(&body, &[("ASKED", "")])?;
        scratch.finish()?;
        assert_ne!(ran.code, Some(0), "file {index} {file:?}: it must stop");
        assert_eq!(
            ran.output, "",
            "file {index} {file:?}: it must write no pin"
        );
        let said = format!("{}{}", ran.stdout, ran.stderr);
        assert!(
            said.contains("rust-toolchain.toml"),
            "file {index} {file:?}: the refusal names the file: {said:?}"
        );
        assert!(
            file.is_none() || ran.stdout.starts_with("::error::"),
            "file {index} {file:?}: a file with no channel is an annotated error: {:?}",
            ran.stdout
        );
    }
    Ok(())
}

/// The toolchains a runner holds: each one's channel, and the entry `rustup toolchain list` prints.
type Held = Vec<(String, String)>;

/// The lane table's `[toolchain]` in a shape with decoy `release` keys around it.
fn lanes_text(rng: &mut Rng, release: &str) -> String {
    let before = if rng.coin() {
        "[meta]\nrelease = \"0.0.1\"\n\n"
    } else {
        ""
    };
    let comment = if rng.coin() { " # the stable" } else { "" };
    // A longer key that starts with `release` sits beside it, as the committed
    // table's `release_jobs` does (run 50212029036 read both as the release).
    let longer = "release_jobs = [\"ci.yml docs\", \"pages.yml deploy\"]\nreleased=\"9.9.9\"\n";
    let (above, below) = if rng.coin() {
        (longer, "")
    } else {
        ("", longer)
    };
    let text = format!(
        "{before}[toolchain]\n# release = \"3.3.3\"\n{above}rust = \"nightly-2020-01-01\"\nrelease = \"{release}\"{comment}\n{below}\n[[lane]]\nid = \"x\"\nrelease = \"7.7.7\"\n"
    );
    if rng.coin() {
        text.replace('\n', "\r\n")
    } else {
        text
    }
}

/// The toolchains a runner might hold, as `(channel, entry)`, with the decoys a
/// prefix test mistakes: a release one digit longer, a date one character short.
fn installed(
    rng: &mut Rng,
    pinned: &str,
    release: &str,
) -> Result<Held, Box<dyn std::error::Error>> {
    let short: String = pinned
        .chars()
        .take(pinned.chars().count().saturating_sub(1))
        .collect();
    let channels = [
        pinned.to_owned(),
        release.to_owned(),
        another(pinned)?,
        format!("{release}0"),
        short,
        "stable".to_owned(),
        "beta".to_owned(),
    ];
    let triples = ["aarch64-apple-darwin", "x86_64-unknown-linux-gnu"];
    let mut held = Vec::new();
    for channel in channels {
        let keep = rng.coin() || channel == pinned || channel == release;
        let triple = *rng.pick_named("triples", &triples)?;
        if keep {
            held.push((channel.clone(), format!("{channel}-{triple}")));
        }
    }
    Ok(held)
}

/// A scratch holding the two files the step reads and a `rustup` that logs.
fn pinned_scratch(
    case: &str,
    rng: &mut Rng,
    pinned: &str,
    release: &str,
) -> Result<(Scratch, Held), Box<dyn std::error::Error>> {
    let scratch = Scratch::new(case)?;
    scratch.put("rust-toolchain.toml", &toolchain_toml(rng.below(6), pinned))?;
    scratch.put("scripts/gate-lanes.toml", &lanes_text(rng, release))?;
    let held = installed(rng, pinned, release)?;
    let list: String = held.iter().map(|pair| format!("{}\n", pair.1)).collect();
    scratch.put("installed", &list)?;
    scratch.logging_bin(
        "rustup",
        "if [ \"$1\" = toolchain ] && [ \"$2\" = list ]; then cat installed; fi\n",
    )?;
    Ok((scratch, held))
}

#[test]
fn the_pinned_step_admits_the_committed_release() -> TestResult {
    // Story: the docs job asks for the release the committed lane table names,
    // on the committed rust-toolchain.toml, and builds on it.
    let lanes = read("scripts/gate-lanes.toml")?;
    let Some(release_pin) = lanes
        .lines()
        .find_map(|line| line.strip_prefix("release = \""))
        .and_then(|rest| rest.split('"').next())
    else {
        return refuse("scripts/gate-lanes.toml names no `release = \"...\"`".to_owned());
    };
    let scratch = Scratch::new("committed-release")?;
    scratch.put("rust-toolchain.toml", &read("rust-toolchain.toml")?)?;
    scratch.put("scripts/gate-lanes.toml", &lanes)?;
    scratch.logging_bin("rustup", "")?;
    let ran = scratch.run(&pinned_body()?, &[("PIN", release_pin)])?;
    scratch.finish()?;
    if ran.code != Some(0) || ran.env_file != format!("RUSTUP_TOOLCHAIN={release_pin}\n") {
        return refuse(format!(
            "the committed release {release_pin:?} must be admitted: code {:?}, env {:?}, stdout {:?}",
            ran.code, ran.env_file, ran.stdout
        ));
    }
    Ok(())
}

#[test]
fn sim_the_pinned_step_admits_the_nightly_and_the_release_and_refuses_every_other() -> TestResult {
    // Story: a job asks for the nightly, for the release, or for a date that
    // rust-toolchain.toml no longer names (a stale cache key, a copied snippet).
    // The two it may build on are installed alone, with every other toolchain on
    // the runner removed; any other is refused with the three names in the
    // message before rustup is touched, so the pinned toolchain is never removed.
    let body = pinned_body()?;
    replay_sweep("pinned-step", SEEDS, |rng, trace| {
        let nightly_pin = nightly(rng);
        let release_pin = release(rng);
        let kind = rng.below(3);
        let others = [
            another(&nightly_pin)?,
            "nightly".to_owned(),
            "stable".to_owned(),
            format!("{release_pin}0"),
            "$(touch PWNED)".to_owned(),
            "1.99.0".to_owned(),
        ];
        let asked = match kind {
            0 => nightly_pin.clone(),
            1 => release_pin.clone(),
            _ => rng.pick_named("others", &others)?.clone(),
        };
        let (scratch, held) = pinned_scratch("pinned-step", rng, &nightly_pin, &release_pin)?;
        let ran = scratch.run(&body, &[("PIN", &asked)])?;
        let pwned = scratch.has("PWNED");
        scratch.finish()?;
        trace.record(&format!("{kind} {asked} {:?}", ran.code));
        if pwned {
            return refuse(format!("{asked:?} was run as a command"));
        }
        if kind == 2 {
            let named = ["::error::", &nightly_pin, &release_pin, &asked]
                .iter()
                .all(|part| ran.stdout.contains(part));
            let untouched = ran.verbs("rustup").is_empty() && ran.env_file.is_empty();
            if ran.code != Some(1) || !named || !untouched {
                return refuse(format!(
                    "{asked:?} must be refused naming {nightly_pin}, {release_pin} and itself, before rustup: {:?} {:?} {:?}",
                    ran.code, ran.stdout, ran.calls
                ));
            }
            return Ok(());
        }
        let mut want: Vec<String> = held
            .iter()
            .filter(|pair| pair.0 != asked)
            .map(|pair| pair.1.clone())
            .collect();
        want.sort_unstable();
        let wanted_env = if kind == 1 {
            format!("RUSTUP_TOOLCHAIN={release_pin}\n")
        } else {
            String::new()
        };
        let defaults = ran.with_head("rustup", &["default"]);
        let one_default =
            defaults.len() == 1 && defaults.first().and_then(|args| args.get(1)) == Some(&asked);
        if ran.code != Some(0)
            || ran.env_file != wanted_env
            || !one_default
            || ran.uninstalled() != want
            || ran.stdout.contains("::error::")
        {
            return refuse(format!(
                "{asked:?}: code {:?}, env {:?}, uninstalled {:?} (wanted {want:?}), defaults {defaults:?}",
                ran.code,
                ran.env_file,
                ran.uninstalled()
            ));
        }
        Ok(())
    })
}
