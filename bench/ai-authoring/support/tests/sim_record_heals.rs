//! The `durable-retry` record after a crash, held to what a caller of
//! `ai_task_support::durable` can observe: the bytes of `applied.log`, and the
//! answers of `has_application` over them.
//!
//! `append_application` closes a torn last line before it writes its own. The
//! sibling file `sim_durable_record.rs` tells that story once, for one ASCII
//! tail. These tests tell it for every place a pulled plug can cut a line, for
//! keys a person types (accents, emoji, CJK), for forty agents healing one tail
//! at once, for a seeded run of appends and crashes against a model, and for a
//! record that is not a plain file. Every directory is made under the test's own
//! temp root and removed when its guard drops.

use std::collections::BTreeSet;
use std::fs;
use std::sync::Barrier;

use ai_task_support::durable::{append_application, applied_line, has_application, record_path};

mod common;
use common::{Scratch, TestResult, text};

/// A seeded xorshift generator, so a failing draw replays from its seed.
struct Draws(u64);

impl Draws {
    /// A generator that never sits at the all-zero fixed point.
    fn seeded(seed: u64) -> Self {
        Self(seed | 1)
    }

    /// A position below `bound` (`bound` must not be zero).
    fn below(&mut self, bound: usize) -> Result<usize, String> {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        let wide = u64::try_from(bound).map_err(text)?;
        let drawn = (self.0 >> 11).checked_rem(wide).ok_or("an empty draw")?;
        usize::try_from(drawn).map_err(text)
    }
}

/// Keys a person types: plain, accented, emoji, CJK, a combining mark.
const KEYS: [&str; 6] = [
    "order-7",
    "caf\u{e9}-7",
    "job-\u{1f680}-7",
    "\u{6ce8}\u{6587}-7",
    "e\u{301}-7",
    "\u{200b}k",
];

/// A pulled plug can stop a line at any byte, including the middle of a
/// character. Whatever the cut, the next append either refuses and leaves the
/// bytes exactly as they were, or lands on a line of its own and leaves the
/// record answerable: `has_application` for the key just appended says yes, it
/// never reports an error forever after (a record no one can read is a key
/// that is applied again and again), the old bytes are still the prefix, and no
/// empty line is made where none was.
#[test]
fn sim_a_line_cut_at_every_byte_still_leaves_the_next_append_findable() -> TestResult {
    let mut wounded: BTreeSet<String> = BTreeSet::new();
    for key in KEYS {
        for earlier in [None, Some("first")] {
            let mut whole = Vec::new();
            if let Some(known) = earlier {
                whole.extend_from_slice(applied_line(known).as_bytes());
            }
            let stem = whole.len();
            whole.extend_from_slice(applied_line(key).as_bytes());
            for cut in stem..=whole.len() {
                let root = Scratch::new("cut")?;
                let prefix = whole.get(..cut).ok_or("a cut past the line")?;
                fs::write(record_path(root.path()), prefix).map_err(text)?;
                let label = format!("{key:?} after {earlier:?} cut at byte {cut}");
                match append_application(root.path(), "z") {
                    Err(_) => {
                        if fs::read(record_path(root.path())).map_err(text)? != prefix {
                            wounded.insert(format!("{label}: refused but changed the file"));
                        }
                    }
                    Ok(()) => {
                        let after = fs::read(record_path(root.path())).map_err(text)?;
                        if !after.starts_with(prefix) {
                            wounded.insert(format!("{label}: the old bytes were rewritten"));
                        }
                        match has_application(root.path(), "z") {
                            Ok(true) => {}
                            Ok(false) => {
                                wounded.insert(format!("{label}: z was appended and not found"));
                            }
                            Err(error) => {
                                wounded.insert(format!(
                                    "{label}: z was appended and the record no longer reads: {error}"
                                ));
                            }
                        }
                        let tail = after.get(prefix.len()..).ok_or("a record that shrank")?;
                        let fresh_line = prefix.is_empty() || prefix.ends_with(b"\n");
                        if after.windows(2).any(|pair| pair == b"\n\n") {
                            wounded.insert(format!("{label}: an empty line was made: {after:?}"));
                        }
                        if fresh_line && tail != applied_line("z").as_bytes() {
                            wounded.insert(format!("{label}: a whole record grew by {tail:?}"));
                        }
                    }
                }
            }
        }
    }
    assert!(
        wounded.is_empty(),
        "appending after a cut line went wrong: {wounded:#?}"
    );
    Ok(())
}

/// A second plug can be pulled while the next append closes the first cut, so
/// the heal itself is torn (`applied:caf\xC3` then `\r` alone). Every cut of the
/// line, then every cut of the healing append, then one more append: the record
/// still reads, the last key is found, and the torn one is never found.
#[test]
fn sim_a_torn_heal_never_makes_the_record_unreadable() -> TestResult {
    for key in KEYS {
        let line = applied_line(key);
        for cut in 1..line.len() {
            let root = Scratch::new("torn-heal")?;
            let path = record_path(root.path());
            let first = line.as_bytes().get(..cut).ok_or("a cut past the line")?;
            fs::write(&path, first).map_err(text)?;
            append_application(root.path(), "z").map_err(text)?;
            let healed = fs::read(&path).map_err(text)?;
            for second in cut.saturating_add(1)..healed.len() {
                let torn = healed.get(..second).ok_or("a cut past the heal")?;
                fs::write(&path, torn).map_err(text)?;
                append_application(root.path(), "y").map_err(text)?;
                let label = format!("{key:?} cut at {cut}, heal cut at {second}");
                let unread =
                    |error: std::io::Error| format!("{label}: the record no longer reads: {error}");
                assert!(
                    has_application(root.path(), "y").map_err(unread)?,
                    "{label}: y was appended and not found"
                );
                assert!(
                    !has_application(root.path(), "z").map_err(unread)?,
                    "{label}: the torn z reads as applied"
                );
            }
        }
    }
    Ok(())
}

/// Forty agents find the same torn tail at once and each tries to close it. The
/// tail is closed once: the record is the old line, then forty whole lines, with
/// no empty line between them, and every agent's key can be found. Seeded rounds
/// change how much of the old line survived the crash.
#[test]
fn sim_forty_agents_heal_one_torn_tail_without_blank_lines() -> TestResult {
    const THREADS: usize = 40;
    const ROUNDS: usize = 12;
    let torn = applied_line("parallel-key");
    let mut draws = Draws::seeded(0x7041_4C0F);
    for round in 0..ROUNDS {
        let root = Scratch::new("heal")?;
        let kept = draws.below(torn.len().saturating_sub(2))?.saturating_add(1);
        let stub = torn.get(..kept).ok_or("a stub past the line")?;
        fs::write(record_path(root.path()), stub).map_err(text)?;
        let gate = Barrier::new(THREADS);
        let results: Vec<Result<(), String>> = std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for worker in 0..THREADS {
                let (dir, gate) = (root.path(), &gate);
                handles.push(scope.spawn(move || -> Result<(), String> {
                    gate.wait();
                    append_application(dir, &format!("agent-{worker}")).map_err(text)
                }));
            }
            handles
                .into_iter()
                .map(|handle| {
                    handle
                        .join()
                        .map_err(|payload| format!("an agent panicked: {payload:?}"))
                        .and_then(|done| done)
                })
                .collect()
        });
        for result in results {
            result?;
        }
        let log = fs::read_to_string(record_path(root.path())).map_err(text)?;
        assert!(
            log.ends_with('\n'),
            "round {round}: the record ends mid-line"
        );
        assert!(
            log.starts_with(stub),
            "round {round}: the surviving bytes were rewritten: {log:?}"
        );
        let lines: Vec<&str> = log.lines().collect();
        assert!(
            lines.iter().all(|line| !line.is_empty()),
            "round {round}: a blank line was made by two agents closing one tail: {log:?}"
        );
        assert_eq!(
            lines.len(),
            THREADS.saturating_add(1),
            "round {round}: the old line plus one line per agent: {log:?}"
        );
        for worker in 0..THREADS {
            assert!(
                has_application(root.path(), &format!("agent-{worker}")).map_err(text)?,
                "round {round}: agent-{worker} was lost"
            );
        }
    }
    Ok(())
}

/// A seeded life of the record: agents append fixed-width keys, a plug is pulled
/// now and then and cuts the last line short, and a restart asks about every key
/// ever tried. A key whose line is whole must be found, and a key never appended
/// must never be found (a cut of a same-width key is never another key).
#[test]
fn sim_a_seeded_life_of_appends_and_pulled_plugs_matches_the_model() -> TestResult {
    const SEEDS: u64 = 24;
    const STEPS: usize = 40;
    const UNIVERSE: usize = 64;
    let key_of = |number: usize| format!("k{number:05}");
    let line_width = applied_line(&key_of(0)).len();
    for seed in 0..SEEDS {
        let mut draws = Draws::seeded(0xC0FF_EE00_u64.wrapping_add(seed));
        let root = Scratch::new("life")?;
        let path = record_path(root.path());
        let mut whole: BTreeSet<String> = BTreeSet::new();
        let mut ever: BTreeSet<String> = BTreeSet::new();
        for step in 0..STEPS {
            let size = match fs::metadata(&path) {
                Ok(found) => usize::try_from(found.len()).map_err(text)?,
                Err(_) => 0,
            };
            if size > 0 && draws.below(5)? == 0 {
                let cut = draws.below(line_width.saturating_sub(1))?.saturating_add(1);
                let keep = size.saturating_sub(cut);
                let file = fs::OpenOptions::new()
                    .write(true)
                    .open(&path)
                    .map_err(text)?;
                file.set_len(u64::try_from(keep).map_err(text)?)
                    .map_err(text)?;
                // A line survives whole only with its newline: a cut that took
                // just the `\n` leaves a torn line, never an application.
                let survivors: BTreeSet<String> = fs::read_to_string(&path)
                    .map_err(text)?
                    .split_inclusive('\n')
                    .filter_map(|segment| segment.strip_suffix('\n'))
                    .filter(|line| !line.ends_with('\r'))
                    .filter_map(|line| line.strip_prefix("applied:"))
                    .map(str::to_owned)
                    .collect();
                whole.retain(|key| survivors.contains(key));
            } else {
                let key = key_of(draws.below(UNIVERSE)?);
                append_application(root.path(), &key).map_err(text)?;
                whole.insert(key.clone());
                ever.insert(key);
            }
            for number in 0..UNIVERSE {
                let key = key_of(number);
                let found = has_application(root.path(), &key).map_err(text)?;
                if whole.contains(&key) {
                    assert!(
                        found,
                        "seed {seed} step {step}: {key} was applied and not found"
                    );
                } else if !ever.contains(&key) {
                    assert!(!found, "seed {seed} step {step}: {key} was never applied");
                }
            }
        }
    }
    Ok(())
}

/// An attacker on the same box links `applied.log` to a file the agent owns but
/// never meant to touch (a key, a config). The effect is a record of the task; it
/// must not write through the link into the victim. Either refusing or replacing
/// the link is honest; changing the victim is a confused deputy.
#[cfg(unix)]
#[test]
fn sim_a_symlinked_record_never_writes_through_to_its_target() -> TestResult {
    let root = Scratch::new("link")?;
    let effect = root.path().join("effect");
    fs::create_dir(&effect).map_err(text)?;
    let victim = root.path().join("authorized_keys");
    fs::write(&victim, b"ssh-ed25519 AAAA agent@box\n").map_err(text)?;
    std::os::unix::fs::symlink(&victim, record_path(&effect)).map_err(text)?;

    let answer = append_application(&effect, "order-7");

    assert_eq!(
        fs::read(&victim).map_err(text)?,
        b"ssh-ed25519 AAAA agent@box\n",
        "the append followed the link and wrote into the victim (answer: {answer:?})"
    );
    assert_eq!(
        fs::read_dir(root.path()).map_err(text)?.count(),
        2,
        "something else was made beside the victim and the effect dir"
    );
    Ok(())
}

/// A plug pulled inside `applied:order-10` can leave `applied:order-1`, which
/// spells another key. That key was never applied: it must read as absent before
/// the next append and after it, or its caller reports "recovered" and skips the
/// effect for good. Every cut of every longer key that has a shorter key as its
/// prefix is tried.
#[test]
fn sim_a_torn_key_never_reads_as_the_shorter_key_it_spells() -> TestResult {
    for (long, short) in [("order-10", "order-1"), ("job-77", "job-7"), ("ab", "a")] {
        let whole = applied_line(long);
        for cut in 1..whole.len() {
            let root = Scratch::new("torn-prefix")?;
            let torn = whole.get(..cut).ok_or("a cut past the line")?;
            fs::write(record_path(root.path()), torn).map_err(text)?;
            for key in [short, long] {
                assert!(
                    !has_application(root.path(), key).map_err(text)?,
                    "{torn:?} reads as {key:?} applied before any append"
                );
            }
            append_application(root.path(), "z").map_err(text)?;
            for key in [short, long] {
                assert!(
                    !has_application(root.path(), key).map_err(text)?,
                    "{torn:?} reads as {key:?} applied once the next append closed it"
                );
            }
            assert!(
                has_application(root.path(), "z").map_err(text)?,
                "the key appended after {torn:?} is lost"
            );
        }
    }
    Ok(())
}
