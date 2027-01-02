//! What happens to the kept toolchain of #1475 after it is kept: the pruner that
//! runs behind every main push, a restore that dies in a home with neighbours,
//! and inputs nobody meant to write into a step's output file.

use std::fs;
use std::os::unix::fs::symlink;

use crate::cache_budget_world::{Entry, Scene, Stamp, prune};
use crate::ci_two_speed::step_body;
use crate::replay::{refuse, replay_sweep};
use crate::toolchain_box::{ACTION, Scratch, TestResult, read};

/// The step that names the entry.
const NAME: &str = "Name the pinned toolchain's cache entry";

/// The step that clears a cut-short restore and looks for the toolchain.
const LOOK: &str = "Look for the baked toolchain and nextest";

// windows-sandbox.yml runs on main once a week, and cache-budget deletes on the
// next push whatever ci.yml and logical_ci.yml did not touch. An entry for its
// ARM Windows would be uploaded, never restored and deleted, so none is named;
// an entry the push workflows restore outlives the same pruning.
#[test]
fn a_toolchain_is_kept_only_where_the_pruner_lets_it_live() -> TestResult {
    let sandbox = read(".github/workflows/windows-sandbox.yml")?;
    assert!(
        sandbox.contains("runs-on: windows-11-arm") && !sandbox.contains("push:"),
        "the sandbox job moved: its toolchain may now be worth an entry"
    );
    let scratch = Scratch::new("kept-pruned")?;
    scratch.logging_bin("rustup", "echo /opt/rustup\n")?;
    let body = step_body(&read(ACTION)?, NAME)?;
    let mut keys = Vec::new();
    for arch in ["ARM64", "X64"] {
        let env = [
            ("RUNNER_OS", "Windows"),
            ("RUNNER_ARCH", arch),
            ("PIN", "nightly-2026-12-19"),
            ("WANT", "clippy"),
        ];
        let ran = scratch.run(&body, &env)?;
        assert_eq!(ran.code, Some(0), "{arch}: {}", ran.stderr);
        keys.extend(
            ran.output
                .lines()
                .filter_map(|line| line.strip_prefix("key=").map(str::to_owned)),
        );
    }
    scratch.finish()?;
    assert_eq!(
        keys.len(),
        1,
        "the push runner alone names an entry: {keys:?}"
    );
    let key = keys.pop().ok_or("no entry is named")?;
    // ci.yml's latest main run started on day 12 and read the kept entry; the
    // other was last read on day 9.
    let kept = Entry {
        accessed: Stamp::noon(12),
        ..Entry::main(1, &key, 500_000_000)
    };
    let stale = Entry {
        accessed: Stamp::noon(9),
        ..Entry::main(2, "v0-toolchain-nightly-2026-12-01-old", 500_000_000)
    };
    let seen = prune("kept-pruned", &Scene::calm(vec![kept, stale]))?;
    assert_eq!(seen.code, Some(0), "{}{}", seen.stdout, seen.stderr);
    assert_eq!(seen.deleted, vec![2], "{}", seen.stdout);
    Ok(())
}

// The restore dies in every way it can report, in a rustup home full of other
// things, some of them links into places nobody wants emptied. Whatever is left
// at the restored path goes; nothing beside it or behind it does.
#[test]
fn sim_a_failed_restore_removes_its_own_path_and_nothing_else() -> TestResult {
    let body = step_body(&read(ACTION)?, LOOK)?;
    replay_sweep("kept-clear", 8, |rng, trace| {
        let pick = |rng: &mut crate::sim::Rng, from: &[&'static str]| match rng.pick(from) {
            Some(value) => Ok(*value),
            None => refuse("an empty table"),
        };
        let home = pick(rng, &["rustup", "rust up", "rüstup *", "-r", "home;$(x)"])?;
        let report = pick(rng, &["", "false", "True", "true ", "true"])?;
        let shape = pick(rng, &["folder", "link", "file", "nothing"])?;
        let scratch = Scratch::new("kept-clear")?;
        let kept = format!("{home}/toolchains/nightly-2027-03-04-host");
        scratch.put(&format!("{home}/toolchains/neighbour/bin/rustc"), "n")?;
        scratch.put("precious/bin/rustc", "p")?;
        match shape {
            "folder" => scratch.put(&format!("{kept}/lib/rustlib/components"), "clippy")?,
            "file" => scratch.put(&kept, "half a tar")?,
            "link" => {
                let at =
                    std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("one-source-kept-clear");
                symlink(at.join("precious"), at.join(&kept))?;
            }
            _ => {}
        }
        let env = [
            ("PIN", "nightly-2027-03-04"),
            ("WANT", "clippy"),
            ("NEXTEST_WANT", "0.9.149"),
            ("KEPT", kept.as_str()),
            ("KEPT_WHOLE", report),
        ];
        let ran = scratch.run(&body, &env)?;
        let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("one-source-kept-clear");
        let left = fs::symlink_metadata(root.join(&kept)).is_ok();
        let stays = report == "true" && shape != "nothing";
        let others = scratch.has(&format!("{home}/toolchains/neighbour/bin/rustc"))
            && scratch.has("precious/bin/rustc");
        let case = format!("{home:?} {report:?} {shape}");
        trace.record(&format!("{case} {left} {others} {:?}", ran.code));
        if ran.code != Some(0) || left != stays || !others {
            return refuse(format!(
                "{case}: exit {:?}, left {left}, others {others}: {}",
                ran.code, ran.stderr
            ));
        }
        scratch.finish()?;
        Ok(())
    })
}

// An agent pastes a component list or a pin with a newline and a forged
// `path=` line in it. The step's output file must never gain a line the step did
// not mean, run nothing, and hand actions/cache no key it would refuse.
#[test]
fn sim_a_hostile_pin_or_component_list_forges_no_output() -> TestResult {
    let body = step_body(&read(ACTION)?, NAME)?;
    replay_sweep("kept-forge", 12, |rng, trace| {
        let atoms = [
            "clippy",
            ",",
            " ",
            "\n",
            "\r\n",
            "path=/",
            "key=v0-evil",
            "$(touch pwned)",
            "`touch pwned`",
            "../",
            "*",
            "<<EOF",
            "é",
        ];
        let mut drawn = String::new();
        for _ in 0..rng.between(1, 6) {
            match rng.pick(&atoms) {
                Some(atom) => drawn.push_str(atom),
                None => return refuse("an empty table"),
            }
        }
        let scratch = Scratch::new("kept-forge")?;
        scratch.logging_bin("rustup", "echo /opt/rustup\n")?;
        scratch.put("bait", "")?;
        let bad_pin = format!("nightly-2027-03-04\n{drawn}");
        let good = "nightly-2027-03-04";
        for (pin, want) in [(bad_pin.as_str(), "clippy"), (good, drawn.as_str())] {
            let env = [
                ("RUNNER_OS", "Linux"),
                ("RUNNER_ARCH", "X64"),
                ("PIN", pin),
                ("WANT", want),
            ];
            let ran = scratch.run(&body, &env)?;
            let lines: Vec<&str> = ran.output.split_terminator('\n').collect();
            let path = format!("path=/opt/rustup/toolchains/{good}-x86_64-unknown-linux-gnu");
            let key = format!("key=v0-toolchain-{good}-x86_64-unknown-linux-gnu-");
            let meant = if pin == good {
                matches!(lines.as_slice(), [first, second]
                    if *first == path && second.starts_with(&key) && !second.contains(','))
            } else {
                lines.is_empty()
            };
            trace.record(&format!("{:?} {}", ran.code, ran.output));
            if ran.code != Some(0) || !meant || scratch.has("pwned") {
                return refuse(format!(
                    "pin {pin:?} want {want:?}: exit {:?}, output {:?}",
                    ran.code, ran.output
                ));
            }
        }
        scratch.finish()?;
        Ok(())
    })
}
