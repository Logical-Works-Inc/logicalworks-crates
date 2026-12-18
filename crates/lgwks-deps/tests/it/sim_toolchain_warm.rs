//! The `warm-toolchain` step run under bash in a scratch checkout, over what a
//! person, an agent or an attacker can hand a dispatched run.
//!
//! Source: #1365, a bump's merge queue compiled every job cold because only
//! `main` saves the dependency cache. Requirement proved: a dispatched run that
//! names a dated nightly rewrites the channel as the bump itself would, and
//! changes nothing else; a value that is not a nightly the calendar has is
//! refused in words, with the checkout exactly as it was and no file left
//! behind; a second run of the step says and does the same thing; nothing a
//! caller types reaches the output file or the log as a command.

use std::collections::BTreeSet;
use std::fs;

use crate::replay::{Failure, replay_sweep};
use crate::sim::{Rng, Trace};
use crate::warm_world::{
    COMMON_YEAR, Scratch, Warmed, days_in, is_real_nightly, name_set, real_date, verdict, warm_in,
};

/// Seeds per sweep.
const SEEDS: u64 = 64;

/// The refusal a value that is not a dated nightly meets.
const REFUSAL: &str = "::error::toolchain must be a dated nightly such as nightly-2026-12-14";

/// A file shape: which of four extras surround the channel line, one bit each.
struct Shape {
    /// Bit 0 a comment above the channel, 1 a blank line below it, 2 a `profile` key, 3 a later
    /// table with a `channel` key of its own.
    bits: u32,
}

impl Shape {
    /// A shape drawn from `rng`.
    fn draw(rng: &mut Rng) -> Self {
        Self {
            bits: rng.below(16),
        }
    }

    /// Whether the extra at `bit` is there.
    fn has(&self, bit: u32) -> bool {
        self.bits
            .checked_shr(bit)
            .is_some_and(|shifted| shifted & 1 == 1)
    }

    /// The file this shape makes with `date` as its channel.
    fn render(&self, date: &str) -> String {
        let mut lines = vec!["[toolchain]".to_owned()];
        if self.has(0) {
            lines.push("# held with the gate".to_owned());
        }
        lines.push(format!("channel = \"{date}\""));
        if self.has(1) {
            lines.push(String::new());
        }
        lines.push("components = [\"clippy\", \"rustfmt\"]".to_owned());
        if self.has(2) {
            lines.push("profile = \"minimal\"".to_owned());
        }
        if self.has(3) {
            lines.push("[override]".to_owned());
            lines.push("channel = \"left-alone\"".to_owned());
        }
        let mut text = lines.join("\n");
        text.push('\n');
        text
    }
}

/// The names a warm leaves in a checkout that held the toolchain file.
fn kept() -> BTreeSet<String> {
    name_set(&["out", "rust-toolchain.toml"])
}

/// The file bytes of a warm, as text.
fn file_text(warmed: &Warmed) -> String {
    match warmed.file.as_ref() {
        Some(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        None => "<no file>".to_owned(),
    }
}

/// Plants what a killed earlier attempt leaves behind, now and then.
fn plant_stale(scratch: &Scratch, rng: &mut Rng) -> Result<(), Failure> {
    if rng.coin() {
        fs::write(
            scratch.root.join("rust-toolchain.toml.warm"),
            "channel = \"half-written",
        )?;
    }
    Ok(())
}

/// The problems of one successful warm of `value` that should leave `want`.
fn accepted_problems(warmed: &Warmed, value: &str, want: &str, label: &str) -> Vec<String> {
    let mut problems = Vec::new();
    let got = file_text(warmed);
    if !warmed.ok {
        problems.push(format!("{label}: `{value}` was refused: {}", warmed.said));
    }
    if got != want {
        problems.push(format!("{label}: the file is {got:?}, wanted {want:?}"));
    }
    if warmed.out != format!("toolchain={value}\n") {
        problems.push(format!("{label}: the output is {:?}", warmed.out));
    }
    if !warmed.said.contains(&format!("warming {value}")) {
        problems.push(format!(
            "{label}: the log never says it warms: {:?}",
            warmed.said
        ));
    }
    if warmed.names != kept() {
        problems.push(format!("{label}: the checkout holds {:?}", warmed.names));
    }
    problems
}

/// A warm of a real nightly changes the date and no other byte; a second run
/// of the same step, after a killed first attempt or none, ends in the same file.
#[test]
fn sim_a_warm_changes_the_date_and_no_other_byte_and_a_rerun_changes_nothing() -> Result<(), Failure>
{
    // Story: an agent's retry reruns the step on a checkout where the first
    // attempt was killed between the write and the rename, and then once more.
    replay_sweep("warm_bump", SEEDS, |rng: &mut Rng, trace: &mut Trace| {
        let shape = Shape::draw(rng);
        let (old, new) = (real_date(rng), real_date(rng));
        let value = format!("nightly-{new}");
        let scratch = Scratch::new("bump")?;
        plant_stale(&scratch, rng)?;
        let before = shape.render(&format!("nightly-{old}"));
        let want = shape.render(&value);
        let first = warm_in(&scratch, Some(before.as_bytes()), &value)?;
        let mut problems = accepted_problems(&first, &value, &want, "first run");
        let second = warm_in(&scratch, None, &value)?;
        problems.extend(accepted_problems(&second, &value, &want, "rerun"));
        trace.record(&want);
        verdict(&problems)
    })
}

/// A channel line spelled any way a person might keep it keeps that spelling.
#[test]
fn sim_a_channel_line_spelled_another_way_keeps_its_spelling_through_a_warm() -> Result<(), Failure>
{
    // Story: the file has a comment after its channel, or was saved with
    // Windows line ends; a bump of the date changes the date and nothing more.
    const TEMPLATES: [&str; 8] = [
        "[toolchain]\nchannel = \"DATE\" # held with the gate\ncomponents = [\"clippy\"]\n",
        "[toolchain]\nchannel=\"DATE\"\ncomponents = [\"clippy\"]\n",
        "[toolchain]\nchannel = 'DATE'\ncomponents = [\"clippy\"]\n",
        "[toolchain]\n  channel = \"DATE\"\ncomponents = [\"clippy\"]\n",
        "[toolchain]\nchannel\t= \"DATE\"\ncomponents = [\"clippy\"]\n",
        "[toolchain]\nchannel = \"DATE\"  \ncomponents = [\"clippy\"]\n",
        "[toolchain]\r\nchannel = \"DATE\"\r\ncomponents = [\"clippy\"]\r\n",
        "[toolchain]\nchannel = \"DATE\"\ncomponents = [\"clippy\"]",
    ];
    replay_sweep("warm_spelling", 4, |rng: &mut Rng, trace: &mut Trace| {
        let (old, new) = (real_date(rng), real_date(rng));
        let value = format!("nightly-{new}");
        let mut problems = Vec::new();
        for (index, template) in TEMPLATES.iter().enumerate() {
            let scratch = Scratch::new("spelling")?;
            let before = template.replace("DATE", &format!("nightly-{old}"));
            let want = template.replace("DATE", &value);
            let warmed = warm_in(&scratch, Some(before.as_bytes()), &value)?;
            let got = file_text(&warmed);
            if got != want {
                problems.push(format!("spelling {index}: {got:?}, wanted {want:?}"));
            }
            trace.record(&got);
        }
        verdict(&problems)
    })
}

/// Characters a caller or a pasted page can put inside a value.
const NASTY: [&str; 31] = [
    " ", "\n", "\r", "\t", "\"", "'", "`", "$", ";", "&", "|", "\\", "/", ".", "*", "(", ")",
    "\u{200b}", "\u{202e}", "\u{feff}", "\u{131}", "\u{663}", "\u{ff0d}", "\u{2010}", "\u{2011}",
    "\u{2212}", "\u{ff4e}", "\u{e9}", "-", "_", "+",
];

/// Whole values that are not nightlies, or carry a forged log line or a TOML key.
const HOSTILE: [&str; 25] = [
    "",
    " ",
    "stable",
    "beta",
    "nightly",
    "nightly-",
    "1.100.1",
    "nightly-2026-12-14-x86_64-unknown-linux-gnu",
    "nightly-26-12-14",
    "nightly-2026-1-4",
    "nightly-20261-2-14",
    "nightly-2026-12-14\n",
    "nightly-2026-12-14\r",
    "nightly-2026-12-14 ",
    "nightly-2026-12-14\n::error::forged",
    "nightly-2026-12-14\n::set-output name=pwned::1",
    "nightly-2026-12-14\"\nchannel = \"pwned",
    "nightly-2026-12-14$(touch pwned)",
    "nightly-2026-12-14`touch pwned`",
    "nightly-2026-12-14;touch pwned",
    "nightly-2026-12-14\nnightly-2026-12-14",
    "../nightly-2026-12-14",
    "nightly-2026-12-1\u{663}",
    "Nightly-2026-12-14",
    "NIGHTLY-2026-12-14",
];

/// The uppercase of `ch`, or nothing for a missing one.
fn upper(ch: Option<&char>) -> String {
    match ch {
        Some(found) => found.to_uppercase().collect(),
        None => String::new(),
    }
}

/// A value drawn near a real nightly: one character inserted, replaced or cased.
fn near_miss(rng: &mut Rng) -> Result<String, Failure> {
    let real: Vec<char> = format!("nightly-{}", real_date(rng)).chars().collect();
    let nasty = rng.pick_named("nasty", &NASTY)?;
    let at = usize::try_from(rng.below(u32::try_from(real.len())?))?;
    let (head, tail) = real.split_at(at);
    let rest = tail.get(1..).ok_or("the cut is past the end")?;
    let (middle, rest_kept): (String, &[char]) = match rng.below(3) {
        0 => ((*nasty).to_owned(), tail),
        1 => ((*nasty).to_owned(), rest),
        _ => (upper(tail.first()), rest),
    };
    let mut text: String = head.iter().collect();
    text.push_str(&middle);
    text.extend(rest_kept.iter());
    Ok(text)
}

/// A value for the family that holds only what the oracle can judge.
fn draw_value(rng: &mut Rng) -> Result<String, Failure> {
    match rng.below(4) {
        0 => Ok(format!("nightly-{}", real_date(rng))),
        1 => near_miss(rng),
        _ => Ok((*rng.pick_named("hostile", &HOSTILE)?).to_owned()),
    }
}

/// Only a real dated nightly is taken; anything else is refused in words, the
/// checkout untouched, nothing left behind and nothing run.
#[test]
fn sim_only_a_real_dated_nightly_is_taken_and_a_refusal_leaves_the_checkout_as_it_was()
-> Result<(), Failure> {
    // Story: a pasted value with a zero-width space, a Turkish dotless i, a
    // forged log line or a command in it reaches the step from a dispatch form.
    let seeds = SEEDS.saturating_mul(2);
    replay_sweep("warm_values", seeds, |rng: &mut Rng, trace: &mut Trace| {
        let value = draw_value(rng)?;
        let shape = Shape::draw(rng);
        let scratch = Scratch::new("values")?;
        let before = shape.render("nightly-2026-11-12");
        let warmed = warm_in(&scratch, Some(before.as_bytes()), &value)?;
        trace.record(&value);
        if is_real_nightly(&value) {
            let want = shape.render(&value);
            return verdict(&accepted_problems(&warmed, &value, &want, "taken"));
        }
        let mut problems = Vec::new();
        if value.is_empty() {
            // No warm asked for: the step is a no-op, not a refusal.
            if !warmed.ok
                || file_text(&warmed) != before
                || !warmed.out.is_empty()
                || !warmed.said.is_empty()
            {
                problems.push(format!(
                    "an empty value changed something: {:?}",
                    warmed.said
                ));
            }
            return verdict(&problems);
        }
        let marks: Vec<&str> = warmed
            .said
            .lines()
            .filter(|line| line.starts_with("::"))
            .collect();
        if warmed.ok {
            problems.push(format!("{value:?} was taken"));
        }
        if marks != [REFUSAL] {
            problems.push(format!("{value:?}: the log is {:?}", warmed.said));
        }
        if file_text(&warmed) != before {
            problems.push(format!(
                "{value:?}: the file became {:?}",
                file_text(&warmed)
            ));
        }
        if !warmed.out.is_empty() {
            problems.push(format!("{value:?}: the output is {:?}", warmed.out));
        }
        if warmed.names != kept() {
            problems.push(format!("{value:?}: the checkout holds {:?}", warmed.names));
        }
        verdict(&problems)
    })
}

/// A date the calendar does not have is no nightly, so it is refused as one.
#[test]
fn sim_a_date_the_calendar_does_not_have_is_refused_before_it_reaches_the_file()
-> Result<(), Failure> {
    // Story: a person types the 31st of February, or month 13, into the
    // dispatch form; the run rewrites the pin to a nightly no one ever built
    // and every job of the run fails on it.
    replay_sweep(
        "warm_calendar",
        SEEDS,
        |rng: &mut Rng, trace: &mut Trace| {
            let year = rng.between(2015, 2099);
            let text = match rng.below(5) {
                0 => format!(
                    "{year:04}-{:02}-{:02}",
                    rng.between(13, 99),
                    rng.between(1, 28)
                ),
                1 => {
                    let month = rng.between(1, 12);
                    let day = rng.between(days_in(year, month).saturating_add(1), 99);
                    format!("{year:04}-{month:02}-{day:02}")
                }
                2 => format!("{year:04}-{:02}-00", rng.between(1, 12)),
                3 => format!("{year:04}-00-{:02}", rng.between(1, 28)),
                _ => format!("{COMMON_YEAR}-02-29"),
            };
            let value = format!("nightly-{text}");
            let scratch = Scratch::new("calendar")?;
            let before = Shape::draw(rng).render("nightly-2026-11-12");
            let warmed = warm_in(&scratch, Some(before.as_bytes()), &value)?;
            trace.record(&value);
            let mut problems = Vec::new();
            if is_real_nightly(&value) {
                problems.push(format!("{value}: the oracle holds this date real"));
            }
            if warmed.ok || file_text(&warmed) != before {
                problems.push(format!(
                    "{value}: exit ok={} and the file is {:?}",
                    warmed.ok,
                    file_text(&warmed)
                ));
            }
            verdict(&problems)
        },
    )
}

/// A toolchain file with no channel is refused in words and nothing is left behind.
#[test]
fn sim_a_toolchain_file_with_no_channel_is_refused_in_words_and_leaves_no_litter()
-> Result<(), Failure> {
    // Story: the file was edited to name a `path` toolchain, or `Channel`
    // with a capital, or is empty; the step must say so and leave no
    // half-written twin for the next job's checkout step to trip on.
    const FILES: [Option<&str>; 8] = [
        Some(""),
        Some("# nothing here\n"),
        Some("[toolchain]\ncomponents = [\"clippy\"]\n"),
        Some("[toolchain]\nchannels = [\"nightly-2026-11-12\"]\n"),
        Some("[toolchain]\nchannel_note = \"nightly-2026-11-12\"\n"),
        Some("[toolchain]\npath = \"/opt/rust\"\n"),
        Some("[toolchain]\nChannel = \"nightly-2026-11-12\"\n# channel = \"nightly-2026-11-12\"\n"),
        None,
    ];
    replay_sweep("warm_no_channel", 4, |rng: &mut Rng, trace: &mut Trace| {
        let value = format!("nightly-{}", real_date(rng));
        let mut problems = Vec::new();
        for (index, file) in FILES.iter().enumerate() {
            let scratch = Scratch::new("no-channel")?;
            let bytes = file.map(str::as_bytes);
            let warmed = warm_in(&scratch, bytes, &value)?;
            let mut want_names = name_set(&["out"]);
            if bytes.is_some() {
                want_names.insert("rust-toolchain.toml".to_owned());
            }
            if warmed.ok {
                problems.push(format!("file {index}: the step passed"));
            }
            if !warmed.said.contains("::error::") {
                problems.push(format!(
                    "file {index}: it failed without a word: {:?}",
                    warmed.said
                ));
            }
            if warmed.file.as_deref() != bytes || !warmed.out.is_empty() {
                problems.push(format!("file {index}: the file or the output changed"));
            }
            if warmed.names != want_names {
                problems.push(format!(
                    "file {index}: the checkout holds {:?}",
                    warmed.names
                ));
            }
            trace.record(&warmed.said);
        }
        verdict(&problems)
    })
}
