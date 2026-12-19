//! Every reader of `rust-toolchain.toml` over one drawn file: the resolve step, the image
//! build and the warm step, then the words each says when it will not read the file, the
//! pin check that reads the same file a fourth way, and the warm's own faults.
//!
//! Source: #1282 (PR #1365). Requirement proved: the toolchain file is the one place the
//! nightly is named, so every reader answers with the channel of its `[toolchain]` table
//! or refuses in the runner's words, the readers agree with each other, and a warm either
//! changes that one channel and no other byte or leaves the checkout as it found it.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::thread;

use crate::ci_two_speed::step_body;
use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim::Rng;
use crate::sim_toolchain_image::{BUILT, IMAGE_WORKFLOW, image_scratch};
use crate::toolchain_box::{Ran, Scratch, TestResult, pinned_body, read, resolve_body};
use crate::warm_world::{
    self, Scratch as WarmScratch, WARM_ACTION, WARM_STEP, bash, name_set, real_date, warm_in,
};

/// The channel the file really names.
const REAL: &str = "nightly-2026-12-14";

/// The channel every decoy table names.
const DECOY: &str = "nightly-2026-11-02";

/// The date a warm moves to.
const TARGET: &str = "nightly-2027-01-09";

/// The image workflow's build step.
const IMAGE_STEP: &str = "Build, run once and push the image when its tag is new";

/// What the runner reads as a failed step.
const WORDS: &str = "::error::";

/// A piece of a drawn file and whether it is one a reader may fail closed on.
type Piece = (&'static str, bool);

/// What may come before the `[toolchain]` header.
const BEFORE: [Piece; 17] = [
    ("", false),
    ("# the one source of the nightly\n", false),
    ("channel = \"{D}\"\n\n", false),
    ("[metadata]\nchannel = \"{D}\"\n\n", false),
    ("[[bin]]\nchannel = \"{D}\"\n", false),
    ("[ other ]\nchannel = \"{D}\"\n", false),
    ("[\"quoted\"]\nchannel = \"{D}\"\n", false),
    ("[[a.b]]\n  channel = \"{D}\"\n", false),
    ("[x]\nnote = \"[toolchain] channel = '{D}'\"\n\n", false),
    ("[x]\ninline = { channel = \"{D}\" }\n\n", false),
    ("a.channel = \"{D}\"\n", false),
    (
        "# \u{130}stanbul \u{200b}[toolchain] channel = \"{D}\"\n",
        false,
    ),
    (
        "[meta]\nnote = \"\"\"\n[toolchain]\nchannel = \"{D}\"\n\"\"\"\n\n",
        true,
    ),
    (
        "[meta]\nnote = '''\n[toolchain]\nchannel = \"{D}\"\n'''\n\n",
        true,
    ),
    ("[meta]\nnote = \"\"\"plain words\"\"\"\n\n", true),
    ("\u{feff}", true),
    ("[meta]\nnote = \"[toolchain]\"\n\n", false),
];

/// The header line.
const HEADER: [Piece; 9] = [
    ("[toolchain]\n", false),
    ("  [toolchain]\n", false),
    ("[toolchain] # the one source\n", false),
    ("[toolchain]\t\n", false),
    ("\t[toolchain]   # x\n", false),
    ("[ toolchain ]\n", true),
    ("[\"toolchain\"]\n", true),
    ("['toolchain']\n", true),
    ("[toolchain] # \"\"\"\n", true),
];

/// What may sit inside the table above the channel.
const INSIDE: [Piece; 9] = [
    ("", false),
    ("# components below\n", false),
    ("components = [\"clippy\", \"rustfmt\"]\n", false),
    ("channels = \"{D}\"\n", false),
    ("channel_x = \"{D}\"\n", false),
    ("Channel = \"{D}\"\n", false),
    ("targets = [\n  \"a\",\n  \"b\",\n]\n", false),
    ("profile = \"minimal\"\n", false),
    ("nested = [\n  [\"clippy\"],\n]\n", true),
];

/// The channel line.
const CHANNEL: [Piece; 7] = [
    ("channel = \"{R}\"\n", false),
    ("channel=\"{R}\"\n", false),
    ("  channel\t=\t\"{R}\"   \n", false),
    ("channel = '{R}'\n", false),
    ("channel = \"{R}\" # was \"{D}\"\n", false),
    ("\"channel\" = \"{R}\"\n", true),
    ("channel = \"{R}\" # \"\"\"\n", true),
];

/// What may follow the channel.
const AFTER: [Piece; 8] = [
    ("", false),
    ("channel = \"{D}\"\n", false),
    ("components = [\"clippy\"]\n", false),
    ("[toolchain.extra]\nchannel = \"{D}\"\n", false),
    ("[other]\nchannel = \"{D}\"\n", false),
    ("[[extra]]\nchannel = \"{D}\"\n", false),
    (
        "[meta]\nnote = \"\"\"\n[toolchain]\nchannel = \"{D}\"\n\"\"\"\n",
        true,
    ),
    (
        "[meta]\nnote = '''\n[toolchain]\nchannel = \"{D}\"\n'''\n",
        true,
    ),
];

/// The locales a runner or a laptop may have.
const LOCALES: [&str; 4] = ["C", "en_US.UTF-8", "tr_TR.UTF-8", "C.UTF-8"];

/// A drawn toolchain file: its text with `{R}` and `{D}` unspelled, and whether it is plain.
struct Drawn {
    /// The text before the channels are named.
    template: String,
    /// Whether no piece of it is one a reader may refuse.
    plain: bool,
    /// How the lines end: `0` LF, `1` CRLF, `2` LF and no final newline.
    ending: u32,
}

impl Drawn {
    /// The file's text for a real channel and a decoy.
    fn text(&self, real: &str, decoy: &str) -> String {
        let spelled = self.template.replace("{R}", real).replace("{D}", decoy);
        match self.ending {
            1 => spelled.replace('\n', "\r\n"),
            2 => spelled.trim_end_matches('\n').to_owned(),
            _ => spelled,
        }
    }
}

/// One piece of `table`, drawn; a refusable one only when `exotic` allows it.
fn piece(
    rng: &mut Rng,
    name: &'static str,
    table: &[Piece],
    exotic: bool,
) -> Result<Piece, Failure> {
    let drawn = *rng.pick_named(name, table)?;
    if drawn.1 && !exotic {
        return Ok(*table.first().ok_or("an empty piece table")?);
    }
    Ok(drawn)
}

/// A file drawn from the seed: plain when `exotic` is false.
fn draw(rng: &mut Rng, exotic: bool) -> Result<Drawn, Failure> {
    let mut parts: Vec<Piece> = Vec::new();
    for _ in 0..rng.below(3) {
        parts.push(piece(rng, "before", &BEFORE, exotic)?);
    }
    parts.push(piece(rng, "header", &HEADER, exotic)?);
    for _ in 0..rng.below(3) {
        parts.push(piece(rng, "inside", &INSIDE, exotic)?);
    }
    parts.push(piece(rng, "channel", &CHANNEL, exotic)?);
    parts.push(piece(rng, "after", &AFTER, exotic)?);
    let template: String = parts.iter().map(|part| part.0).collect();
    let plain = parts.iter().all(|part| !part.1);
    Ok(Drawn {
        template,
        plain,
        ending: rng.below(3),
    })
}

/// What a reader did with a file.
struct Reading {
    /// It exited zero.
    ok: bool,
    /// Everything it printed.
    said: String,
    /// The channel it answered with, empty when it gave none.
    answer: String,
    /// It pushed an image.
    pushed: bool,
    /// The channels it built.
    built: Vec<String>,
}

/// The resolve step over `text` under `locale`; `None` leaves no file at all.
fn ask_resolve(label: &str, text: Option<&str>, locale: &str) -> Result<Reading, Failure> {
    let scratch = Scratch::new(label)?;
    if let Some(bytes) = text {
        scratch.put("rust-toolchain.toml", bytes)?;
    }
    let ran = scratch.run(
        &resolve_body()?,
        &[("ASKED", ""), ("WARM", ""), ("LC_ALL", locale)],
    )?;
    scratch.finish()?;
    let answer = match ran.output.strip_prefix("toolchain=") {
        Some(rest) => rest.trim_end_matches('\n').to_owned(),
        None => String::new(),
    };
    Ok(Reading {
        ok: ran.code == Some(0),
        said: format!("{}{}", ran.stdout, ran.stderr),
        built: Vec::new(),
        answer,
        pushed: false,
    })
}

/// The image build step over `text` under `locale`; `None` leaves no file at all.
fn ask_image(label: &str, text: Option<&str>, locale: &str) -> Result<Reading, Failure> {
    let scratch = image_scratch(label, REAL)?;
    let body = step_body(&read(IMAGE_WORKFLOW)?, IMAGE_STEP)?;
    let body = match text {
        Some(bytes) => {
            scratch.put("rust-toolchain.toml", bytes)?;
            body
        }
        None => format!("rm -f rust-toolchain.toml\n{body}"),
    };
    let ran = scratch.run(&body, &[("IMAGE", BUILT), ("LC_ALL", locale)])?;
    scratch.finish()?;
    Ok(image_reading(&ran))
}

/// The channels a build was given as its `NIGHTLY` argument.
fn built_channels(ran: &Ran) -> Vec<String> {
    let mut seen = Vec::new();
    for args in ran.with_head("docker", &["build"]) {
        for pair in args.windows(2) {
            if let (Some(flag), Some(value)) = (pair.first(), pair.get(1))
                && flag == "--build-arg"
            {
                seen.extend(value.strip_prefix("NIGHTLY=").map(str::to_owned));
            }
        }
    }
    seen
}

/// What an image step run says about its file.
fn image_reading(ran: &Ran) -> Reading {
    let built = built_channels(ran);
    let answer = match built.first() {
        Some(first) => first.clone(),
        None => String::new(),
    };
    Reading {
        ok: ran.code == Some(0),
        said: format!("{}{}", ran.stdout, ran.stderr),
        answer,
        pushed: ran.verbs("docker").iter().any(|verb| verb == "push"),
        built,
    }
}

/// What is wrong with a reading of a file whose real channel is `real` and decoy `decoy`.
fn reading_problems(who: &str, reading: &Reading, real: &str, decoy: &str) -> Vec<String> {
    let mut problems = Vec::new();
    if !reading.answer.is_empty() && reading.answer != real {
        problems.push(format!("{who} answered {:?}, not {real:?}", reading.answer));
    }
    if reading.answer.contains(decoy) || reading.built.iter().any(|name| name.contains(decoy)) {
        problems.push(format!("{who} used the decoy {decoy:?}"));
    }
    if reading.ok && reading.answer.is_empty() {
        problems.push(format!("{who} exited zero and answered nothing"));
    }
    if !reading.ok && (reading.pushed || !reading.built.is_empty()) {
        problems.push(format!("{who} refused after it built or pushed"));
    }
    if reading.built.len() > 1 {
        problems.push(format!("{who} built {:?}", reading.built));
    }
    problems
}

#[test]
fn sim_no_step_answers_with_a_channel_of_another_table_and_the_steps_agree() -> TestResult {
    // Story: a person pastes a metadata table above the toolchain, a Windows editor adds
    // a BOM and CRLF, a laptop in Istanbul runs the step under a Turkish locale, a
    // header is copied into a string. The resolve step, the image build and the warm all
    // read one file: each answers with the `[toolchain]` table's channel or refuses, the
    // resolve step and the image never disagree, a plain file is always read and warmed,
    // and a warmed file reads as the new date.
    let mut failures = Vec::new();
    replay_sweep("table-readers", 8, |rng: &mut Rng, trace| {
        let scratch = WarmScratch::new("table-readers-warm")?;
        for round in 0..6_u32 {
            let exotic = rng.coin();
            let drawn = draw(rng, exotic)?;
            let locale = *rng.pick_named("locale", &LOCALES)?;
            let text = drawn.text(REAL, DECOY);
            let resolved = ask_resolve("table-readers-resolve", Some(&text), locale)?;
            let imaged = ask_image("table-readers-image", Some(&text), locale)?;
            let warmed = warm_in(&scratch, Some(text.as_bytes()), TARGET)?;
            trace.record(&format!(
                "{round} {} {} {} {locale}",
                resolved.ok, imaged.ok, warmed.ok
            ));
            let shown = format!("{text:?} under {locale}");
            for problem in reading_problems("resolve", &resolved, REAL, DECOY)
                .into_iter()
                .chain(reading_problems("image", &imaged, REAL, DECOY))
            {
                failures.push(format!("{shown}: {problem}"));
            }
            if resolved.ok != imaged.ok || resolved.answer != imaged.answer {
                failures.push(format!(
                    "{shown}: resolve said {:?} ({}) and the image {:?} ({})",
                    resolved.answer, resolved.ok, imaged.answer, imaged.ok
                ));
            }
            if drawn.plain && !(resolved.ok && imaged.ok && warmed.ok) {
                failures.push(format!(
                    "{shown}: a plain file was refused: resolve {:?}, image {:?}, warm {:?}",
                    resolved.said, imaged.said, warmed.said
                ));
            }
            let moved = text.replace(REAL, TARGET);
            if warmed.ok {
                let exact = warmed.file.as_deref() == Some(moved.as_bytes())
                    && warmed.out == format!("toolchain={TARGET}\n")
                    && warmed.names == name_set(&["out", "rust-toolchain.toml"]);
                if !exact {
                    failures.push(format!(
                        "{shown}: the warm said ok but left {:?}, out {:?}, names {:?}",
                        warmed.file.as_deref().map(String::from_utf8_lossy),
                        warmed.out,
                        warmed.names
                    ));
                }
                if !resolved.ok {
                    failures.push(format!("{shown}: the warm took a file resolve refuses"));
                }
                let again = ask_resolve("table-readers-again", Some(&moved), locale)?;
                if again.answer != TARGET {
                    failures.push(format!(
                        "{shown}: after the warm the resolve step answers {:?}",
                        again.answer
                    ));
                }
            } else {
                let kept = warmed.file.as_deref() == Some(text.as_bytes())
                    && warmed.out.is_empty()
                    && warmed.names == name_set(&["out", "rust-toolchain.toml"])
                    && warmed.said.contains(WORDS);
                if !kept {
                    failures.push(format!(
                        "{shown}: a refused warm left {:?}, out {:?}, said {:?}, names {:?}",
                        warmed.file.as_deref().map(String::from_utf8_lossy),
                        warmed.out,
                        warmed.said,
                        warmed.names
                    ));
                }
            }
        }
        fs::remove_dir_all(&scratch.root)?;
        Ok(())
    })?;
    warm_world::verdict(&failures)
}

/// Files no reader may take, as `(label, text)`.
fn refused_files() -> Vec<(&'static str, String)> {
    let (real, decoy) = (REAL, DECOY);
    vec![
        (
            "a header inside a multi-line string above the table",
            format!(
                "[m]\nnote = \"\"\"\n[toolchain]\nchannel = \"{decoy}\"\n\"\"\"\n[toolchain]\nchannel = \"{real}\"\n"
            ),
        ),
        (
            "a header inside a literal multi-line string above the table",
            format!(
                "[m]\nnote = '''\n[toolchain]\nchannel = \"{decoy}\"\n'''\n[toolchain]\nchannel = \"{real}\"\n"
            ),
        ),
        (
            "a multi-line string that holds no header",
            format!("[m]\nnote = \"\"\"words\"\"\"\n[toolchain]\nchannel = \"{real}\"\n"),
        ),
        ("an empty file", String::new()),
        ("a file of one newline", "\n".to_owned()),
        (
            "no toolchain table",
            format!("[metadata]\nchannel = \"{decoy}\"\n"),
        ),
        (
            "a channel only in a sub-table",
            format!("[toolchain]\ncomponents = []\n[toolchain.x]\nchannel = \"{decoy}\"\n"),
        ),
        (
            "a toolchain table with no channel",
            "[toolchain]\ncomponents = [\"clippy\"]\n".to_owned(),
        ),
        (
            "an unquoted channel",
            format!("[toolchain]\nchannel = {real}\n"),
        ),
        (
            "an empty channel",
            "[toolchain]\nchannel = \"\"\n".to_owned(),
        ),
        (
            "an unterminated channel",
            format!("[toolchain]\nchannel = \"{real}\n"),
        ),
        (
            "a header with spaces inside the brackets",
            format!("[ toolchain ]\nchannel = \"{real}\"\n"),
        ),
        (
            "a channel commented out",
            format!("[toolchain]\n# channel = \"{real}\"\n"),
        ),
        (
            "a channel spelled in capitals",
            format!("[toolchain]\nChannel = \"{real}\"\n"),
        ),
    ]
}

#[test]
fn a_step_that_will_not_read_the_toolchain_file_says_why_in_the_runners_words() -> TestResult {
    // Story: an agent folds a note into the toolchain file as a multi-line string, or
    // empties it, or commits only a metadata table. The resolve step and the image build
    // refuse; the person at the Actions page sees the refusal as an annotation and not
    // as a red step with an empty log, and the image builds and pushes nothing.
    let mut failures = Vec::new();
    for (label, text) in refused_files() {
        let resolved = ask_resolve("refused-resolve", Some(&text), "C")?;
        let imaged = ask_image("refused-image", Some(&text), "C")?;
        for (who, reading) in [("resolve", &resolved), ("image", &imaged)] {
            if reading.ok {
                failures.push(format!(
                    "{label}: {who} took the file and answered {:?}",
                    reading.answer
                ));
            } else if !reading.said.contains(WORDS) {
                failures.push(format!(
                    "{label}: {who} refused with no `{WORDS}` line, said {:?}",
                    reading.said
                ));
            }
            if reading.pushed || !reading.built.is_empty() {
                failures.push(format!("{label}: {who} built or pushed after a refusal"));
            }
        }
    }
    warm_world::verdict(&failures)
}

#[test]
fn a_job_with_no_toolchain_file_is_refused_in_the_actions_words() -> TestResult {
    // Story: a sparse checkout leaves out the root file, or a restore from last month's
    // backup lacks it. Both readers refuse and no image is built; the log carries a
    // `::error::` line, not awk's own complaint about a file it could not open.
    let mut failures = Vec::new();
    let resolved = ask_resolve("missing-resolve", None, "C")?;
    let imaged = ask_image("missing-image", None, "C")?;
    for (who, reading) in [("resolve", &resolved), ("image", &imaged)] {
        if reading.ok || !reading.answer.is_empty() {
            failures.push(format!("{who} answered {:?} with no file", reading.answer));
        }
        if !reading.said.contains(WORDS) {
            failures.push(format!(
                "{who} refused a missing file with no `{WORDS}` line, said {:?}",
                reading.said
            ));
        }
        if reading.pushed || !reading.built.is_empty() {
            failures.push(format!("{who} built or pushed with no file"));
        }
    }
    warm_world::verdict(&failures)
}

#[test]
fn the_pin_check_reads_the_table_as_the_resolve_step_does() -> TestResult {
    // Story: a job passes a hand-typed nightly, so the resolve step never reads the file,
    // and the install step checks the name against the file. A note kept in a multi-line
    // string carries an old `[toolchain]` header above the real one. The resolve step
    // refuses that file; the install step must not take the string's channel as the
    // file's and run `rustup default` on a nightly the file does not name.
    let mut failures = Vec::new();
    let lanes = "[toolchain]\nrelease = \"1.100.1\"\n";
    let files = [
        (
            "a decoy header in a multi-line string",
            format!(
                "[m]\nnote = \"\"\"\n[toolchain]\nchannel = \"{DECOY}\"\n\"\"\"\n[toolchain]\nchannel = \"{REAL}\"\n"
            ),
            DECOY,
            false,
        ),
        (
            "a decoy header in a literal multi-line string",
            format!(
                "[m]\nnote = '''\n[toolchain]\nchannel = \"{DECOY}\"\n'''\n[toolchain]\nchannel = \"{REAL}\"\n"
            ),
            DECOY,
            false,
        ),
        (
            "the plain file",
            format!("[toolchain]\nchannel = \"{REAL}\"\n"),
            REAL,
            true,
        ),
    ];
    for (label, text, pin, should_pass) in files {
        let scratch = Scratch::new("pin-check")?;
        scratch.put("rust-toolchain.toml", &text)?;
        scratch.put("scripts/gate-lanes.toml", lanes)?;
        scratch.logging_bin("rustup", "")?;
        let ran = scratch.run(&pinned_body()?, &[("PIN", pin)])?;
        scratch.finish()?;
        let defaulted = ran
            .with_head("rustup", &["default"])
            .iter()
            .any(|args| args.get(1).map(String::as_str) == Some(pin));
        if should_pass && (ran.code != Some(0) || !defaulted) {
            failures.push(format!(
                "{label}: the control was refused: {:?}",
                ran.stderr
            ));
        }
        if !should_pass && (defaulted || ran.code == Some(0)) {
            failures.push(format!(
                "{label}: ran `rustup default {pin}` for a nightly the file does not name (code {:?})",
                ran.code
            ));
        }
    }
    warm_world::verdict(&failures)
}

/// `text` as UTF-16 little endian bytes.
fn utf16le(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect()
}

#[test]
fn a_warm_keeps_a_nul_byte_or_refuses_and_never_drops_it_in_silence() -> TestResult {
    // Story: an editor saves the toolchain file as UTF-16, or a stray NUL lands in a
    // comment. A warm that says it succeeded changed the channel and kept every other
    // byte; bash drops NULs from a command substitution, so a step that says ok must
    // have kept them, and a step that cannot must refuse and leave the bytes.
    let mut failures = Vec::new();
    let mut with_nul = format!("[toolchain]\nchannel = \"{REAL}\" # a").into_bytes();
    with_nul.push(0);
    with_nul.extend_from_slice(b"b\n");
    let mut with_nul_after = format!("[toolchain]\nchannel = \"{TARGET}\" # a").into_bytes();
    with_nul_after.push(0);
    with_nul_after.extend_from_slice(b"b\n");
    let plain = format!("[toolchain]\nchannel = \"{REAL}\"\n");
    let plain_after = format!("[toolchain]\nchannel = \"{TARGET}\"\n");
    let cases: Vec<(&str, Vec<u8>, Vec<u8>)> = vec![
        ("a NUL in a comment", with_nul, with_nul_after),
        ("a UTF-16 file", utf16le(&plain), utf16le(&plain_after)),
    ];
    for (label, before, after) in cases {
        let scratch = WarmScratch::new("nul-warm")?;
        let warmed = warm_in(&scratch, Some(&before), TARGET)?;
        fs::remove_dir_all(&scratch.root)?;
        let right = if warmed.ok {
            warmed.file.as_deref() == Some(after.as_slice())
        } else {
            warmed.file.as_deref() == Some(before.as_slice()) && warmed.said.contains(WORDS)
        };
        if !right {
            failures.push(format!(
                "{label}: ok {}, file {:?}, said {:?}",
                warmed.ok, warmed.file, warmed.said
            ));
        }
    }
    warm_world::verdict(&failures)
}

#[test]
fn a_planted_link_at_the_warms_scratch_name_does_not_redirect_the_write() -> TestResult {
    // Story: a step earlier in the job, or a cache restore, leaves
    // `rust-toolchain.toml.warm` as a link to a file outside the checkout. The warm
    // writes its scratch file through that link, so a file the job never meant to touch
    // is overwritten with the toolchain text. The victim must keep its bytes.
    let scratch = WarmScratch::new("planted-link")?;
    let victim = scratch.root.join("victim.txt");
    fs::write(&victim, "precious\n")?;
    symlink(&victim, scratch.root.join("rust-toolchain.toml.warm"))?;
    let text = format!("[toolchain]\nchannel = \"{REAL}\"\n");
    let warmed = warm_in(&scratch, Some(text.as_bytes()), TARGET)?;
    let kept = fs::read_to_string(&victim)?;
    let linked = fs::symlink_metadata(scratch.root.join("rust-toolchain.toml"))?
        .file_type()
        .is_symlink();
    fs::remove_dir_all(&scratch.root)?;
    let mut failures = Vec::new();
    if kept != "precious\n" {
        failures.push(format!("the victim now holds {kept:?}"));
    }
    if linked {
        failures.push("rust-toolchain.toml is now a link".to_owned());
    }
    if warmed.ok && warmed.file.as_deref() != Some(text.replace(REAL, TARGET).as_bytes()) {
        failures.push(format!("the warm said ok and left {:?}", warmed.file));
    }
    warm_world::verdict(&failures)
}

#[test]
fn a_warm_that_cannot_write_its_scratch_file_claims_no_warm_and_keeps_the_file() -> TestResult {
    // Story: the scratch name is a directory, as a half-restored cache leaves it. The
    // warm cannot write there, so it must not say it warmed: the file keeps its bytes,
    // the output names no toolchain, and the step fails.
    let scratch = WarmScratch::new("blocked-scratch")?;
    fs::create_dir(scratch.root.join("rust-toolchain.toml.warm"))?;
    let text = format!("[toolchain]\nchannel = \"{REAL}\"\n");
    let warmed = warm_in(&scratch, Some(text.as_bytes()), TARGET)?;
    fs::remove_dir_all(&scratch.root)?;
    let mut failures = Vec::new();
    if warmed.ok {
        failures.push("the step exited zero".to_owned());
    }
    if warmed.file.as_deref() != Some(text.as_bytes()) {
        failures.push(format!("the file is now {:?}", warmed.file));
    }
    if !warmed.out.is_empty() {
        failures.push(format!("the step claimed {:?}", warmed.out));
    }
    warm_world::verdict(&failures)
}

/// One warm of `target` in `root`: whether it exited zero and what it wrote as output.
fn storm_run(
    root: &Path,
    body: &str,
    index: usize,
    target: &str,
) -> Result<(bool, String), String> {
    let out = root.join(format!("out-{index}"));
    fs::write(&out, "").map_err(|error| error.to_string())?;
    let out_path = out.display().to_string();
    let ran = bash(
        root,
        body,
        &[("WARM", target), ("GITHUB_OUTPUT", &out_path)],
        None,
    )
    .map_err(|error| error.to_string())?;
    let written = fs::read_to_string(&out).map_err(|error| error.to_string())?;
    Ok((ran.ok, written))
}

#[test]
fn sim_a_storm_of_warm_retries_in_one_checkout_leaves_one_whole_file_and_no_litter() -> TestResult {
    // Story: an agent retries a failed dispatch many times at once against one
    // checkout. Every warm asks for the same date; whichever order they run in, the file
    // at the end is the whole warmed file, no scratch file is left behind, and a warm
    // that says it warmed names the date.
    let body = step_body(&read(WARM_ACTION)?, WARM_STEP)?;
    let mut failures = Vec::new();
    replay_sweep("warm-storm", 4, |rng: &mut Rng, trace| {
        let scratch = WarmScratch::new("warm-storm")?;
        let real = format!("nightly-{}", real_date(rng));
        let target = format!("nightly-{}", real_date(rng));
        if real == target {
            return refuse("the draw names one date twice");
        }
        let text =
            format!("# a note\n[toolchain]\nchannel = \"{real}\"\ncomponents = [\"clippy\"]\n");
        fs::write(scratch.root.join("rust-toolchain.toml"), &text)?;
        let runs: Vec<Result<(bool, String), String>> = thread::scope(|scope| {
            let mut handles = Vec::new();
            for index in 0..16_usize {
                let root = scratch.root.as_path();
                let body = body.as_str();
                let target = target.as_str();
                handles.push(scope.spawn(move || storm_run(root, body, index, target)));
            }
            let mut joined = Vec::new();
            for handle in handles {
                joined.push(match handle.join() {
                    Ok(run) => run,
                    Err(_) => Err("a warm thread panicked".to_owned()),
                });
            }
            joined
        });
        let after = fs::read(scratch.root.join("rust-toolchain.toml"))?;
        let expect = text.replace(&real, &target);
        let litter: Vec<String> = warm_world::names_in(&scratch.root)?
            .into_iter()
            .filter(|name| name.ends_with(".warm"))
            .collect();
        trace.record(&format!("{real} {target}"));
        if after != expect.as_bytes() {
            failures.push(format!(
                "{real} to {target}: the file ended as {:?}",
                String::from_utf8_lossy(&after)
            ));
        }
        if !litter.is_empty() {
            failures.push(format!("{real} to {target}: left {litter:?}"));
        }
        for run in runs {
            match run {
                Ok((true, written)) if written != format!("toolchain={target}\n") => {
                    failures.push(format!("a warm said ok and wrote {written:?}"));
                }
                Ok((false, written)) if !written.is_empty() => {
                    failures.push(format!("a warm failed and still wrote {written:?}"));
                }
                Err(error) => failures.push(error),
                Ok(_) => {}
            }
        }
        fs::remove_dir_all(&scratch.root)?;
        Ok(())
    })?;
    warm_world::verdict(&failures)
}
