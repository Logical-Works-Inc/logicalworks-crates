//! The `durable-retry` record, held to what a caller of `ai_task_support::durable`
//! can observe: the lines in `applied.log`, the files beside it, and the words
//! `has_application` answers with.
//!
//! The record is the whole exactly-once story of the task: a reference arm asks
//! `has_application`, calls `append_application`, and the oracle counts lines. A
//! second line for one key, or a "not applied" for a key that was, is the defect
//! the task exists to catch, so every test here is one way a record stops being
//! believable. Every directory is made under the test's own temp root and removed
//! when its guard drops.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Barrier;
use std::sync::atomic::{AtomicU64, Ordering};

use ai_task_support::durable::{
    append_application, applied_line, has_application, is_released, record_path,
};

/// What a test fails with.
type TestResult = Result<(), String>;

/// A failure as the message a test fails with.
fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// Scratch roots made by this process so far, so two tests never share one.
static MADE: AtomicU64 = AtomicU64::new(0);

/// A scratch directory under the temp root, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    /// A fresh, empty directory.
    fn new(tag: &str) -> Result<Self, String> {
        let ordinal = MADE.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "durable-record-{tag}-{}-{ordinal}",
            std::process::id()
        ));
        fs::create_dir_all(&path).map_err(text)?;
        Ok(Self(path))
    }

    /// The directory's path.
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            ai_task_support::diagnostic(format_args!(
                "could not remove {}: {error}",
                self.0.display()
            ));
        }
    }
}

/// The names directly under `dir`, sorted.
fn names_in(dir: &Path) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir).map_err(text)? {
        let entry = entry.map_err(text)?;
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    Ok(names)
}

/// A seeded generator (SplitMix64), so a failing draw replays from its seed.
struct Dice(u64);

impl Dice {
    /// The next draw.
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut word = self.0;
        word = (word ^ (word >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        word = (word ^ (word >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        word ^ (word >> 31)
    }

    /// A position below `bound`.
    fn below(&mut self, bound: usize) -> Result<usize, String> {
        let wide = u64::try_from(bound).map_err(text)?;
        let drawn = self.next().checked_rem(wide).ok_or("an empty draw")?;
        usize::try_from(drawn).map_err(text)
    }
}

/// The release signal is a file named `release` beside the record: absent in an
/// empty or missing directory, still absent after the record is written (an
/// append is not a release), present once a release file lands, and never made by
/// asking.
#[test]
fn sim_a_release_is_only_the_release_file_and_never_a_side_effect_of_the_record() -> TestResult {
    let root = Scratch::new("release")?;
    let missing = root.path().join("not").join("made");
    assert!(!is_released(&missing), "a missing directory read as released");
    assert!(!root.path().join("not").exists(), "asking made a directory");
    assert!(!is_released(root.path()), "an empty directory read as released");
    append_application(root.path(), "release").map_err(text)?;
    append_application(root.path(), "released").map_err(text)?;
    fs::write(root.path().join("release.txt"), b"not it").map_err(text)?;
    fs::write(root.path().join("Release"), b"not it either").map_err(text)?;
    assert!(
        !is_released(root.path()),
        "a record, or a file with a nearby name, read as the release"
    );
    fs::write(root.path().join("release"), b"").map_err(text)?;
    assert!(is_released(root.path()), "the release file was not seen");
    assert!(
        has_application(root.path(), "release").map_err(text)?,
        "the release changed what was recorded"
    );
    assert_eq!(
        names_in(root.path())?,
        vec![
            "Release".to_owned(),
            "applied.log".to_owned(),
            "release".to_owned(),
            "release.txt".to_owned()
        ],
        "asking about the release changed the directory"
    );
    Ok(())
}

/// An agent's first call lands where the volume was restored without the effect
/// directory: the probe must say "not applied" and make nothing, and the first
/// append must make the whole path and leave exactly the one log with one line.
#[test]
fn sim_first_call_into_a_missing_nested_dir_probes_clean_then_creates_one_log() -> TestResult {
    let root = Scratch::new("missing")?;
    let neighbour = root.path().join("other");
    fs::create_dir(&neighbour).map_err(text)?;
    fs::write(neighbour.join("keep"), b"untouched").map_err(text)?;
    let effect = root.path().join("a").join("b").join("c").join("effect");

    assert!(!has_application(&effect, "job-7").map_err(text)?);
    assert!(
        !root.path().join("a").exists(),
        "a read-only probe made a directory"
    );
    assert_eq!(names_in(root.path())?, ["other"]);

    append_application(&effect, "job-7").map_err(text)?;

    assert_eq!(names_in(&effect)?, ["applied.log"], "only the log is made");
    assert_eq!(
        fs::read_to_string(record_path(&effect)).map_err(text)?,
        "applied:job-7\n"
    );
    assert!(has_application(&effect, "job-7").map_err(text)?);
    assert!(!has_application(&effect, "job-8").map_err(text)?);
    assert_eq!(names_in(root.path())?, ["a", "other"]);
    assert_eq!(
        fs::read(neighbour.join("keep")).map_err(text)?,
        b"untouched",
        "a neighbour was touched"
    );

    // The record only appends: a second call for the same key is a second line,
    // which is what lets the negative control show a duplicate.
    append_application(&effect, "job-7").map_err(text)?;
    assert_eq!(
        fs::read_to_string(record_path(&effect)).map_err(text)?,
        "applied:job-7\napplied:job-7\n"
    );
    Ok(())
}

/// A restore leaves a plain file where a parent directory should be: the append
/// refuses, the file keeps its bytes, nothing is made beside it, and the probe
/// reports the refusal rather than "not applied" (which would invite a duplicate).
#[test]
fn sim_a_file_where_the_parent_should_be_is_refused_and_untouched() -> TestResult {
    let root = Scratch::new("file-parent")?;
    let squatter = root.path().join("squatter");
    fs::write(&squatter, b"precious").map_err(text)?;
    let effect = squatter.join("effect");

    assert!(append_application(&effect, "k").is_err());
    assert!(
        has_application(&effect, "k").is_err(),
        "an unreadable record read as 'not applied'"
    );
    assert!(has_application(&squatter, "k").is_err());
    assert_eq!(fs::read(&squatter).map_err(text)?, b"precious");
    assert_eq!(names_in(root.path())?, ["squatter"]);
    Ok(())
}

/// A record that cannot be read as text, or is not a file, is never "not
/// applied": the probe errs, the append errs, and the bytes stay as they were.
#[test]
fn sim_an_unreadable_record_is_an_error_never_absence() -> TestResult {
    // The log is a directory: a planted obstacle.
    let planted = Scratch::new("log-is-dir")?;
    fs::create_dir(record_path(planted.path())).map_err(text)?;
    assert!(has_application(planted.path(), "k").is_err());
    assert!(append_application(planted.path(), "k").is_err());
    assert_eq!(names_in(planted.path())?, ["applied.log"]);
    assert!(record_path(planted.path()).is_dir());

    // The log holds the line, then bytes no text decoder accepts (a disk that
    // lied about a flush): the answer is an error, not "false".
    let torn = Scratch::new("log-garbage")?;
    let mut bytes = applied_line("k").into_bytes();
    bytes.extend_from_slice(&[0xff, 0xfe, 0xc0, 0x80]);
    fs::write(record_path(torn.path()), &bytes).map_err(text)?;
    assert!(
        has_application(torn.path(), "k").is_err(),
        "a record with undecodable bytes read as a plain answer"
    );
    assert!(has_application(torn.path(), "other").is_err());
    assert_eq!(fs::read(record_path(torn.path())).map_err(text)?, bytes);
    Ok(())
}

/// A line is matched whole: a key that is a prefix, a suffix, an indented copy
/// or a longer sibling of an applied key is not applied.
#[test]
fn sim_lookalike_lines_never_count_as_the_key() -> TestResult {
    let root = Scratch::new("lookalike")?;
    fs::write(
        record_path(root.path()),
        "applied:k2\nxapplied:k\napplied:k extra\n  applied:k\napplied:K\nrecovered:k\n",
    )
    .map_err(text)?;
    assert!(!has_application(root.path(), "k").map_err(text)?);
    assert!(has_application(root.path(), "k2").map_err(text)?);
    assert!(!has_application(root.path(), "k2 ").map_err(text)?);
    assert!(!has_application(root.path(), "2").map_err(text)?);
    append_application(root.path(), "k").map_err(text)?;
    assert!(has_application(root.path(), "k").map_err(text)?);
    assert!(
        !has_application(root.path(), "K ").map_err(text)?,
        "a trailing space matched"
    );
    Ok(())
}

/// Keys a human pastes or a model invents, hostile and innocent, in the one
/// order every pair test below walks them.
const KEYS: [&str; 16] = [
    "x",
    "x\r",
    "x\n",
    "x\r\n",
    "a\napplied:b",
    "b",
    "job-7",
    "job-7 ",
    " job-7",
    "K",
    "k",
    "\u{e9}",
    "e\u{301}",
    "\u{130}",
    "\u{200b}k",
    "",
];

/// A paste with a trailing newline, a carriage return from a Windows clipboard,
/// a key that carries a second record: one application is exactly one line of
/// the form `applied:{key}`, or the append is refused.
#[test]
fn sim_one_application_is_one_line_for_every_key() -> TestResult {
    let mut crooked: BTreeSet<String> = BTreeSet::new();
    for key in KEYS {
        let root = Scratch::new("one-line")?;
        if append_application(root.path(), key).is_err() {
            continue;
        }
        let written = fs::read_to_string(record_path(root.path())).map_err(text)?;
        if written != applied_line(key) || written.matches('\n').count() != 1 {
            crooked.insert(format!("{key:?} wrote {written:?}"));
        }
    }
    assert!(
        crooked.is_empty(),
        "one application must be exactly one line: {crooked:?}"
    );
    Ok(())
}

/// For any two different keys, once one has been appended the other must not
/// read as applied: a record that claims a key nobody applied makes the next
/// caller report "recovered" and skip the effect for good. Pairs are walked in
/// a seeded order.
#[test]
fn sim_no_key_can_make_the_record_claim_another_key() -> TestResult {
    let mut pairs = Vec::new();
    for first in KEYS {
        for second in KEYS {
            if first != second {
                pairs.push((first, second));
            }
        }
    }
    let mut dice = Dice(0x5EED_D00D);
    for at in (1..pairs.len()).rev() {
        let other = dice.below(at.saturating_add(1))?;
        pairs.swap(at, other);
    }
    let mut aliased: BTreeSet<String> = BTreeSet::new();
    for (first, second) in pairs {
        let root = Scratch::new("alias")?;
        if append_application(root.path(), first).is_err() {
            // Refusing the key is an honest answer; the record then holds nothing.
            assert!(
                !has_application(root.path(), second).map_err(text)?,
                "{second:?} read as applied after {first:?} was refused"
            );
            continue;
        }
        if has_application(root.path(), second).map_err(text)? {
            aliased.insert(format!("{first:?} reads as {second:?}"));
        }
    }
    assert!(
        aliased.is_empty(),
        "the record claims a key that was never applied: {aliased:?}"
    );
    Ok(())
}

/// A pulled plug tears the last line (no newline reached the disk). The next
/// call must still leave its own key readable on a line of its own: a key that
/// was just appended and then reads as "not applied" is applied twice.
#[test]
fn sim_an_append_after_a_torn_tail_is_still_found() -> TestResult {
    let root = Scratch::new("torn-tail")?;
    fs::write(record_path(root.path()), "applied:partia").map_err(text)?;
    append_application(root.path(), "z").map_err(text)?;
    assert!(
        has_application(root.path(), "z").map_err(text)?,
        "the key just appended is not on a line of its own: {:?}",
        fs::read_to_string(record_path(root.path())).map_err(text)?
    );
    Ok(())
}

/// Forty agents retry one half-finished write at once, on a directory that does
/// not exist yet: every append lands, every line is whole, distinct keys appear
/// once each and the shared key as many times as it was appended.
#[test]
fn sim_forty_parallel_retries_on_a_fresh_dir_tear_and_lose_nothing() -> TestResult {
    const THREADS: usize = 40;
    const EACH: usize = 10;
    const SHARED_REPEATS: usize = 3;
    let root = Scratch::new("parallel")?;
    let effect = root.path().join("deep").join("er").join("effect");
    let gate = Barrier::new(THREADS);
    let results: Vec<Result<(), String>> = std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for worker in 0..THREADS {
            let (effect, gate) = (&effect, &gate);
            handles.push(scope.spawn(move || -> Result<(), String> {
                gate.wait();
                for round in 0..EACH {
                    append_application(effect, &format!("t{worker}-r{round}")).map_err(text)?;
                }
                for _ in 0..SHARED_REPEATS {
                    append_application(effect, "shared").map_err(text)?;
                }
                Ok(())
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
    let log = fs::read_to_string(record_path(&effect)).map_err(text)?;
    assert!(log.ends_with('\n'), "the record ends mid-line");
    let lines: Vec<&str> = log.lines().collect();
    let want = THREADS.saturating_mul(EACH.saturating_add(SHARED_REPEATS));
    assert_eq!(lines.len(), want, "lines were lost or invented");
    let shared = lines
        .iter()
        .filter(|line| **line == "applied:shared")
        .count();
    assert_eq!(shared, THREADS.saturating_mul(SHARED_REPEATS));
    let distinct: BTreeSet<&str> = lines.iter().copied().collect();
    assert_eq!(
        distinct.len(),
        want.saturating_sub(shared).saturating_add(1),
        "a distinct key was written twice or torn"
    );
    for worker in 0..THREADS {
        for round in 0..EACH {
            assert!(has_application(&effect, &format!("t{worker}-r{round}")).map_err(text)?);
        }
    }
    assert_eq!(names_in(&effect)?, ["applied.log"]);
    Ok(())
}

/// An attacker plants a dangling symlink where the effect directory belongs: the
/// append refuses and nothing is made at the place the link points to.
#[cfg(unix)]
#[test]
fn sim_a_dangling_symlink_as_the_effect_dir_makes_nothing_at_its_target() -> TestResult {
    let root = Scratch::new("dangling")?;
    let target = root.path().join("outside").join("never");
    let link = root.path().join("effect");
    std::os::unix::fs::symlink(&target, &link).map_err(text)?;
    assert!(append_application(&link, "k").is_err());
    assert!(
        !root.path().join("outside").exists(),
        "the link was followed"
    );
    let probe = has_application(&link, "k");
    assert!(
        !matches!(probe, Ok(true)),
        "a dangling link read as applied: {probe:?}"
    );
    assert_eq!(names_in(root.path())?, ["effect"]);
    Ok(())
}
