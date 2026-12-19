//! The steps that read `rust-toolchain.toml` over files whose first `channel` is not the
//! `[toolchain]` table's: the warm step, the resolve step and the image build.
//!
//! Source: #1282 (PR #1365). Requirement proved: the file is the one place the nightly
//! is named, so a step either answers with the channel of its `[toolchain]` table or
//! refuses; none answers with a channel from another table, and a warm that refuses
//! leaves the file's bytes alone.

use crate::replay::{refuse, replay_sweep};
use crate::sim::Rng;
use crate::sim_toolchain_image::{BUILT, build, image_scratch};
use crate::toolchain_box::{Scratch, TestResult, another, nightly, resolve_body};
use crate::warm_world::{self, Scratch as WarmScratch, real_date, warm_in};

/// Files that name a decoy channel `{D}` beside the real one `{R}`, as `(label, text)`.
/// The first is the committed shape.
const FILES: [(&str, &str); 9] = [
    (
        "the committed shape",
        "[toolchain]\nchannel = \"{R}\"\ncomponents = [\"clippy\"]\n",
    ),
    (
        "a metadata table above",
        "[metadata]\nchannel = \"{D}\"\n\n[toolchain]\nchannel = \"{R}\"\n",
    ),
    (
        "an array of tables above",
        "[[bin]]\nchannel = \"{D}\"\n[toolchain]\nchannel = \"{R}\"\n",
    ),
    (
        "a sub-table below",
        "[toolchain]\nchannel = \"{R}\"\n[toolchain.extra]\nchannel = \"{D}\"\n",
    ),
    (
        "a table that is not the toolchain",
        "[other]\nchannel = 'ignored'\n[toolchain]\nchannel = '{R}'\n",
    ),
    (
        "a key that only starts like channel",
        "[toolchain]\nchannels = \"{D}\"\nchannel = \"{R}\"\n",
    ),
    (
        "a note after the header",
        "[toolchain] # the one source\nchannel\t=\t\"{R}\" # not \"{D}\"\n",
    ),
    (
        "a header written inside a multi-line string",
        "[metadata]\nnote = \"\"\"\n[toolchain]\nchannel = \"{D}\"\n\"\"\"\n\n[toolchain]\nchannel = \"{R}\"\n",
    ),
    (
        "a header written inside a literal string",
        "[metadata]\nnote = '''\n[toolchain]\nchannel = \"{D}\"\n'''\n\n[toolchain]\nchannel = \"{R}\"\n",
    ),
];

/// The text of a [`FILES`] entry for a real channel and a decoy.
fn spelled(template: &str, real: &str, decoy: &str) -> String {
    template.replace("{R}", real).replace("{D}", decoy)
}

/// A channel pair from the seed: a real nightly, the decoy, and the one a warm moves to.
fn drawn(rng: &mut Rng) -> Result<(String, String, String), Box<dyn std::error::Error>> {
    let real = nightly(rng);
    let decoy = another(&real)?;
    let target = format!("nightly-{}", real_date(rng));
    if target == real || target == decoy {
        return refuse(format!("the draw {target} is one the story already uses"));
    }
    Ok((real, decoy, target))
}

#[test]
fn sim_a_warm_changes_the_channel_of_the_toolchain_table_or_refuses_and_touches_nothing()
-> TestResult {
    // Story: a dispatch on main warms a bump while the toolchain file carries another
    // table above the real one, or a header copied into a string. The warm rewrites the
    // first `channel` it meets, so the decoy moves and the real channel stays, and every
    // job that names no toolchain builds the old nightly beside a `toolchain=` output
    // that says the new one. Either the real channel moves (and nothing else does) or
    // the step refuses and the file is the bytes it was.
    let mut failures = Vec::new();
    replay_sweep("warm-tables", 3, |rng: &mut Rng, trace| {
        let (real, decoy, target) = drawn(rng)?;
        let scratch = WarmScratch::new("worst-day-tables")?;
        for (label, template) in FILES {
            let before = spelled(template, &real, &decoy);
            let after = before.replace(&real, &target);
            let warmed = warm_in(&scratch, Some(before.as_bytes()), &target)?;
            let moved = warmed.file.as_deref() == Some(after.as_bytes());
            let kept = warmed.file.as_deref() == Some(before.as_bytes());
            trace.record(&format!("{label} {} {moved}", warmed.ok));
            let right = if warmed.ok {
                moved && warmed.out == format!("toolchain={target}\n")
            } else {
                kept && warmed.out.is_empty()
            };
            if !right {
                failures.push(format!(
                    "{label}: ok {}, file {:?}, out {:?}, said {:?}",
                    warmed.ok,
                    warmed.file.as_deref().map(String::from_utf8_lossy),
                    warmed.out,
                    warmed.said
                ));
            }
        }
        std::fs::remove_dir_all(&scratch.root)?;
        Ok(())
    })?;
    warm_world::verdict(&failures)
}

/// The `NIGHTLY` build arguments and install names an image build was given.
fn channels_of(ran: &crate::toolchain_box::Ran) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    for args in ran.with_head("docker", &["build"]) {
        for pair in args.windows(2) {
            if let (Some(flag), Some(value)) = (pair.first(), pair.get(1))
                && flag == "--build-arg"
            {
                seen.extend(value.strip_prefix("NIGHTLY=").map(str::to_owned));
            }
        }
    }
    for args in ran.with_head("rustup", &["toolchain", "install"]) {
        seen.extend(args.get(2).cloned());
    }
    seen
}

#[test]
fn sim_no_reader_of_the_toolchain_file_answers_with_a_channel_from_another_table() -> TestResult {
    // Story: the toolchain file holds a `channel` in another table, or a `[toolchain]`
    // header that sits inside a string. A job that names no toolchain asks the resolve
    // step, and the image workflow's build asks the same file; each either answers with
    // the `[toolchain]` table's channel or stops, and neither builds or installs the
    // decoy. The committed shape resolves to the real channel in both.
    let mut failures = Vec::new();
    replay_sweep("readers-tables", 3, |rng: &mut Rng, trace| {
        let (real, decoy, _) = drawn(rng)?;
        for (index, (label, template)) in FILES.into_iter().enumerate() {
            let text = spelled(template, &real, &decoy);
            let control = index == 0;
            let scratch = Scratch::new("worst-day-resolve")?;
            scratch.put("rust-toolchain.toml", &text)?;
            let resolved = scratch.run(&resolve_body()?, &[("ASKED", ""), ("WARM", "")])?;
            scratch.finish()?;
            let image = image_scratch("worst-day-image", &real)?;
            image.put("rust-toolchain.toml", &text)?;
            let baked = build(&image, BUILT)?;
            image.finish()?;
            trace.record(&format!("{label} {:?} {:?}", resolved.code, baked.code));
            let answer = format!("toolchain={real}\n");
            let resolve_wrong = resolved.output.contains(&decoy)
                || (resolved.code == Some(0) && resolved.output != answer)
                || (control && resolved.code != Some(0));
            let built = channels_of(&baked);
            let image_wrong = built.iter().any(|name| *name != real)
                || (control && (baked.code != Some(0) || built.is_empty()));
            if resolve_wrong || image_wrong {
                failures.push(format!(
                    "{label}: resolve {:?} {:?}, image {:?} built {built:?}, stderr {:?}",
                    resolved.code, resolved.output, baked.code, baked.stderr
                ));
            }
        }
        Ok(())
    })?;
    warm_world::verdict(&failures)
}
