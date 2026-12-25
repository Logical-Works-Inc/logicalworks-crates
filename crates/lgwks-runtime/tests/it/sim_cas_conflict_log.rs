//! The record store's conflict log: what one lost write costs, and what a
//! crash at any byte of its on-disk steps leaves (#899, ADR 0133).
//!
//! The store is the shipped [`RecordStore`] on real files. The cost is counted
//! in bytes, read from the files outside the store: a file whose identity
//! changed was written whole, one that kept it grew by what was appended. The
//! crash images are built from the files before and after each operation: the
//! operation must have changed one file, so its crash points are every prefix
//! of an append, a torn scratch and the finished rename of a replace, or, for a
//! log replaced before its append, the one and then the other. Each image opens
//! to the reference model before the operation or after it.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use lgwks_runtime::cas::{CasError, MAX_CONFLICTS, NO_VERSION, RecordStore, StoreState};
use lgwks_std::fs::FileId;

use crate::scratch::Scratch;
use crate::sim::Rng;
use crate::sim_cas_disk::{TestResult, store_path, sweep};
use crate::sweep_fixtures::refuse;

/// The conflict log beside the store file at `path`.
fn log_path(path: &Path) -> PathBuf {
    beside(path, ".lgwks-conflicts")
}

/// `path` with `suffix` added to its whole name.
fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// The bytes of the file at `path`, or `None` when nothing is there.
fn bytes_at(path: &Path) -> Result<Option<Vec<u8>>, std::io::Error> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => {
            lgwks_std::trace::warn!(%error, "cas log test: cannot read {}", path.display());
            Err(error)
        }
    }
}

/// Where the last line of `log` starts.
fn last_line(log: &[u8]) -> Result<usize, Box<dyn std::error::Error>> {
    let last = log
        .split_inclusive(|byte| *byte == b'\n')
        .next_back()
        .ok_or("the log holds a line")?;
    Ok(log.len().saturating_sub(last.len()))
}

/// Make one write that must lose.
fn lose(store: &RecordStore, name: &str, expected: u64) -> TestResult {
    match store.write(name, expected, "loser") {
        Err(CasError::Conflict { .. }) => Ok(()),
        other => refuse(format!("a stale write to {name} returned {other:?}")),
    }
}

/// What the store must answer: each record, and every conflict ever reported.
#[derive(Debug, Default, Clone)]
struct Reference {
    /// Version and value by name.
    records: BTreeMap<String, (u64, String)>,
    /// Every conflict in order: the record, the expected and the found version.
    conflicts: Vec<(String, u64, u64)>,
}

impl Reference {
    /// The version the record `name` is at.
    fn version(&self, name: &str) -> u64 {
        match self.records.get(name) {
            Some(record) => record.0,
            None => NO_VERSION,
        }
    }

    /// Refuse unless `state` is this reference: records, conflicts in order,
    /// the ring bound and the eviction count.
    fn check(&self, state: &StoreState) -> TestResult {
        let held: BTreeMap<String, (u64, String)> = state
            .records()
            .iter()
            .map(|(name, record)| (name.clone(), (record.version(), record.value().to_owned())))
            .collect();
        if held != self.records {
            return refuse(format!("records {held:?}, expected {:?}", self.records));
        }
        let evicted = self.conflicts.len().saturating_sub(MAX_CONFLICTS);
        let retained: Vec<(String, u64, u64)> = state
            .conflicts()
            .iter()
            .map(|entry| (entry.record().to_owned(), entry.expected(), entry.found()))
            .collect();
        if self.conflicts.get(evicted..) != Some(retained.as_slice()) {
            return refuse(format!(
                "{} conflicts retained, of {} reported: not the newest in order",
                retained.len(),
                self.conflicts.len()
            ));
        }
        if state.evicted() != u64::try_from(evicted)? {
            return refuse(format!("{} evicted, expected {evicted}", state.evicted()));
        }
        Ok(())
    }
}

/// The bytes 400 conflicts write into a store of `records` records, and the
/// most any one of them wrote.
fn conflict_cost(records: usize) -> Result<(u64, u64, u64), Box<dyn std::error::Error>> {
    let dir = Scratch::new("sim-cas-cost")?;
    let path = store_path(dir.path());
    let mut document = String::from("{\"cas\":\"lgwks-bot-cas/1\",\"evicted\":0,\"records\":{");
    for index in 0..records {
        let comma = if index == 0 { "" } else { "," };
        write!(
            document,
            "{comma}\"record-{index}\":{{\"value\":\"v\",\"version\":1}}"
        )?;
    }
    document.push_str("}}");
    std::fs::write(&path, document)?;
    let store = RecordStore::open(&path)?;
    // The first applied write leaves the document as this store encodes it.
    store.write("record-0", 1, "winner")?;
    let document_bytes = std::fs::metadata(&path)?.len();
    let files = [path.clone(), log_path(&path)];
    let look = || -> Result<Vec<Option<(FileId, u64)>>, std::io::Error> {
        files
            .iter()
            .map(|file| match std::fs::metadata(file) {
                Ok(meta) => Ok(Some((FileId::at(file)?, meta.len()))),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error),
            })
            .collect()
    };
    let (mut total, mut worst) = (0_u64, 0_u64);
    let mut before = look()?;
    for _ in 0..400 {
        lose(&store, "record-0", 1)?;
        let after = look()?;
        let mut cost = 0_u64;
        for (old, new) in before.iter().zip(&after) {
            cost = cost.saturating_add(match (*old, *new) {
                (Some((was, had)), Some((is, has))) if was == is => has.saturating_sub(had),
                (_, Some((_, has))) => has,
                (_, None) => 0,
            });
        }
        assert!(cost > 0, "a conflict was reported and no file was written");
        total = total.saturating_add(cost);
        worst = worst.max(cost);
        before = after;
    }
    Ok((total, worst, document_bytes))
}

/// A conflict writes the same amount beside 2 records and beside 5,000.
#[test]
fn a_conflict_costs_the_same_at_any_record_count() -> TestResult {
    let (small_total, _, _) = conflict_cost(2)?;
    let (large_total, large_worst, document) = conflict_cost(5_000)?;
    // A stamp's fraction may lose trailing digits, so the two are held to a
    // tenth of each other rather than to equality.
    assert!(
        large_total <= small_total.saturating_add(small_total.div_euclid(10)),
        "400 conflicts wrote {large_total} bytes beside 5,000 records and {small_total} beside 2"
    );
    assert!(
        large_worst < document,
        "one conflict wrote {large_worst} bytes, the document holds {document}"
    );
    assert!(
        large_total.div_euclid(400) < 1_024,
        "a conflict wrote {} bytes on average",
        large_total.div_euclid(400)
    );
    Ok(())
}

/// The two files of a store, as one instant left them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Image {
    /// The document's bytes.
    document: Option<Vec<u8>>,
    /// The conflict log's bytes.
    log: Option<Vec<u8>>,
}

impl Image {
    /// The files at `path` now.
    fn of(path: &Path) -> Result<Self, std::io::Error> {
        Ok(Self {
            document: bytes_at(path)?,
            log: bytes_at(&log_path(path))?,
        })
    }

    /// Put this image at `path`, with `scratch` (a name and its bytes) beside it.
    fn put(&self, path: &Path, scratch: Option<(&Path, &[u8])>) -> TestResult {
        let log = log_path(path);
        for leftover in [
            beside(path, ".lgwks-scratch"),
            beside(&log, ".lgwks-scratch"),
        ] {
            if leftover.exists() {
                std::fs::remove_file(leftover)?;
            }
        }
        for (file, bytes) in [(path, &self.document), (log.as_path(), &self.log)] {
            match *bytes {
                Some(ref bytes) => std::fs::write(file, bytes)?,
                None if file.exists() => std::fs::remove_file(file)?,
                None => {}
            }
        }
        if let Some((file, bytes)) = scratch {
            std::fs::write(beside(file, ".lgwks-scratch"), bytes)?;
        }
        Ok(())
    }
}

/// Open the crash image at `path`, hold it to `reference`, and when `go_on`
/// record one more conflict and one more write on top of it.
fn survives(path: &Path, reference: &Reference, go_on: bool) -> TestResult {
    let store = RecordStore::open(path)?;
    reference.check(&store.state())?;
    if go_on {
        let mut reference = reference.clone();
        let current = reference.version("record-0");
        lose(&store, "record-0", current.saturating_add(9))?;
        reference
            .conflicts
            .push(("record-0".to_owned(), current.saturating_add(9), current));
        reference.check(&RecordStore::open(path)?.state())?;
        let version = store.write("record-0", current, "after the crash")?;
        reference.records.insert(
            "record-0".to_owned(),
            (version, "after the crash".to_owned()),
        );
        reference.check(&RecordStore::open(path)?.state())?;
    }
    Ok(())
}

/// Open every crash image between `before` and `after`, two images one
/// operation apart, and hold each to the model on its side of the commit.
fn crash_everywhere(
    path: &Path,
    before: &Image,
    after: &Image,
    old: &Reference,
    new: &Reference,
) -> TestResult {
    if before.document != after.document {
        // A stale log is cleared only when there is no document to tie it to.
        if before.log != after.log && (before.document.is_some() || after.log.is_some()) {
            return refuse("an applied write changed the document and the log");
        }
        let written = after.document.as_deref().ok_or("the document vanished")?;
        for cut in [0, written.len().div_euclid(2), written.len()] {
            for log in [&before.log, &after.log] {
                let image = Image {
                    document: before.document.clone(),
                    log: log.clone(),
                };
                image.put(
                    path,
                    Some((path, written.get(..cut).ok_or("a cut in range")?)),
                )?;
                survives(path, old, cut == 0)?;
            }
        }
    } else {
        let written = after.log.as_deref().ok_or("the log vanished")?;
        let grown = before.log.as_deref().filter(|had| written.starts_with(had));
        // A log is replaced with what was reported before, so without the new
        // line; the line is then appended to it.
        let had = match grown {
            Some(had) => had,
            None => written
                .get(..last_line(written)?)
                .ok_or("a line ends the log")?,
        };
        if grown.is_none() {
            for cut in [0, had.len().div_euclid(2), had.len()] {
                before.put(
                    path,
                    Some((&log_path(path), had.get(..cut).ok_or("a cut in range")?)),
                )?;
                survives(path, old, cut == 0)?;
            }
        }
        for cut in had.len()..written.len() {
            let image = Image {
                document: before.document.clone(),
                log: Some(written.get(..cut).ok_or("a cut in range")?.to_vec()),
            };
            image.put(path, None)?;
            let go_on = cut.saturating_sub(had.len()) % 64 <= 1;
            if let Err(error) = survives(path, old, go_on) {
                return refuse(format!("cut {cut}: {error}"));
            }
        }
    }
    after.put(path, None)?;
    survives(path, new, true)
}

/// Every crash point of every operation in a seeded history opens to the
/// state before that operation or after it, never less and never more.
#[test]
fn a_crash_at_every_step_neither_loses_nor_double_counts() -> TestResult {
    sweep("crash-points", 12, |seed, trace| {
        let mut rng = Rng::new(seed);
        let live = Scratch::new("sim-cas-crash-live")?;
        let crash = Scratch::new("sim-cas-crash-image")?;
        let path = store_path(live.path());
        let image = store_path(crash.path());
        let mut store = RecordStore::open(&path)?;
        let mut reference = Reference::default();
        // Half the seeds start next to a rewrite of the log or past the ring.
        if rng.chance(500) {
            reference
                .records
                .insert("record-0".to_owned(), (1, "first".to_owned()));
            store.write("record-0", NO_VERSION, "first")?;
            for _ in 0..rng.between(120, 270) {
                lose(&store, "record-0", 7)?;
                reference.conflicts.push(("record-0".to_owned(), 7, 1));
            }
        }
        for round in 0..rng.between(6, 14) {
            if rng.chance(200) {
                store = RecordStore::open(&path)?;
            }
            if rng.chance(60) {
                // The person deletes the document and leaves the log.
                if path.exists() {
                    std::fs::remove_file(&path)?;
                }
                store = RecordStore::open(&path)?;
                reference = Reference::default();
                reference.check(&store.state())?;
            }
            let before = Image::of(&path)?;
            let old = reference.clone();
            let name = format!("record-{}", rng.below(3));
            let current = reference.version(&name);
            if rng.chance(350) {
                let value = format!("v{round}\n\"");
                let version = store.write(&name, current, &value)?;
                reference.records.insert(name, (version, value));
            } else {
                let expected = current.saturating_add(u64::from(rng.between(1, 4)));
                lose(&store, &name, expected)?;
                reference.conflicts.push((name, expected, current));
            }
            let after = Image::of(&path)?;
            crash_everywhere(&image, &before, &after, &old, &reference)
                .map_err(|error| format!("round {round}: {error}"))?;
            trace.record_number("conflicts", reference.conflicts.len());
        }
        reference.check(&store.state())?;
        reference.check(&RecordStore::open(&path)?.state())
    })
}

/// The log stays bounded however many writes lose, and every one of them is
/// counted at every reopen across its rewrites.
#[test]
fn the_log_is_bounded_and_exact_across_its_rewrites() -> TestResult {
    let dir = Scratch::new("sim-cas-log-bound")?;
    let path = store_path(dir.path());
    let store = RecordStore::open(&path)?;
    let mut reference = Reference::default();
    store.write("hot", NO_VERSION, "winner")?;
    reference
        .records
        .insert("hot".to_owned(), (1, "winner".to_owned()));
    for round in 0..700_u64 {
        lose(&store, "hot", round.saturating_add(2))?;
        reference
            .conflicts
            .push(("hot".to_owned(), round.saturating_add(2), 1));
        reference
            .check(&RecordStore::open(&path)?.state())
            .map_err(|error| format!("after conflict {round}: {error}"))?;
        let log = bytes_at(&log_path(&path))?.ok_or("a lost write leaves a log")?;
        let lines = log.iter().filter(|byte| **byte == b'\n').count();
        assert!(
            lines <= MAX_CONFLICTS.saturating_mul(2).saturating_add(1),
            "the log grew to {lines} lines"
        );
    }
    Ok(())
}

/// Any byte changed before the log's last line is refused as corrupt. In the
/// last line it reads as an append a crash left unfinished, which can reach the
/// disk with its newline and without its first bytes: that one conflict is
/// dropped and nothing else. Without the newline before it the last two lines
/// are one, so both are dropped. The open changes no file either way.
#[test]
fn damage_before_the_last_line_is_refused_and_in_it_drops_one_conflict() -> TestResult {
    let dir = Scratch::new("sim-cas-log-damage")?;
    let path = store_path(dir.path());
    let store = RecordStore::open(&path)?;
    store.write("record", NO_VERSION, "winner")?;
    lose(&store, "record", 2)?;
    let before_two = store.state();
    lose(&store, "record", 3)?;
    let before_last = store.state();
    lose(&store, "record", 4)?;
    drop(store);
    let whole = bytes_at(&log_path(&path))?.ok_or("a lost write leaves a log")?;
    let last = last_line(&whole)?;
    for at in 0..whole.len() {
        let mut damaged = whole.clone();
        *damaged.get_mut(at).ok_or("an offset in range")? ^= 0x01;
        std::fs::write(log_path(&path), &damaged)?;
        match RecordStore::open(&path) {
            Ok(opened) if at.saturating_add(1) == last => {
                assert_eq!(opened.state(), before_two, "byte {at}");
            }
            Err(CasError::Corrupt { .. }) if at < last => {}
            Ok(opened) if at >= last => assert_eq!(opened.state(), before_last, "byte {at}"),
            other => return refuse(format!("byte {at} changed gave {other:?}")),
        }
        if std::fs::read(log_path(&path))? != damaged {
            return refuse("an open rewrote the damaged log");
        }
    }
    // Not a changed byte but a hole: the line's first bytes never arrived.
    for hole in [1, 40, whole.len().saturating_sub(last).saturating_sub(1)] {
        let mut torn = whole.clone();
        torn.get_mut(last..last.saturating_add(hole))
            .ok_or("a hole in range")?
            .fill(0);
        std::fs::write(log_path(&path), &torn)?;
        let store = RecordStore::open(&path)?;
        assert_eq!(store.state(), before_last, "a hole of {hole} bytes");
        lose(&store, "record", 9)?;
        assert_eq!(
            RecordStore::open(&path)?.state(),
            store.state(),
            "the next conflict replaces the unfinished line"
        );
    }
    // The first line is never appended, so damage in it is not an append's.
    let first = whole
        .iter()
        .position(|byte| *byte == b'\n')
        .ok_or("the log has a first line")?;
    for at in 0..first {
        let mut alone = whole.get(..=first).ok_or("in range")?.to_vec();
        *alone.get_mut(at).ok_or("an offset in range")? ^= 0x01;
        std::fs::write(log_path(&path), &alone)?;
        if !matches!(RecordStore::open(&path), Err(CasError::Corrupt { .. })) {
            return refuse(format!("byte {at} of a log of one line was not refused"));
        }
    }
    // A whole line gone from the middle leaves lines that all check out.
    let kept: Vec<&[u8]> = whole
        .split_inclusive(|byte| *byte == b'\n')
        .enumerate()
        .filter_map(|(at, row)| (at != 2).then_some(row))
        .collect();
    std::fs::write(log_path(&path), kept.concat())?;
    assert!(
        matches!(RecordStore::open(&path), Err(CasError::Corrupt { .. })),
        "a log with a line missing must be refused"
    );
    std::fs::write(log_path(&path), b"")?;
    assert!(
        matches!(RecordStore::open(&path), Err(CasError::Corrupt { .. })),
        "an empty log was never written by this store"
    );
    Ok(())
}

/// A log the document has taken over is read no further than its first line,
/// so damage after that line refuses nothing. Damage in it still refuses: what
/// the log was started against is then unknown.
#[test]
fn damage_in_a_retired_log_refuses_nothing() -> TestResult {
    let dir = Scratch::new("sim-cas-log-retired")?;
    let path = store_path(dir.path());
    let store = RecordStore::open(&path)?;
    store.write("record", NO_VERSION, "winner")?;
    for expected in 2..4 {
        lose(&store, "record", expected)?;
    }
    store.write("record", 1, "second")?;
    let state = store.state();
    let whole = bytes_at(&log_path(&path))?.ok_or("an applied write leaves the retired log")?;
    let header = whole
        .iter()
        .position(|byte| *byte == b'\n')
        .ok_or("the log has a first line")?;
    for at in 0..whole.len() {
        let mut damaged = whole.clone();
        *damaged.get_mut(at).ok_or("an offset in range")? ^= 0x01;
        std::fs::write(log_path(&path), &damaged)?;
        match RecordStore::open(&path) {
            Ok(opened) if at > header => assert_eq!(opened.state(), state, "byte {at}"),
            Err(CasError::Corrupt { .. }) if at <= header => {}
            other => return refuse(format!("byte {at} changed gave {other:?}")),
        }
    }
    lose(&store, "record", 9)?;
    assert_eq!(RecordStore::open(&path)?.state(), store.state());
    Ok(())
}

/// A document whose name leaves no room for the log's works without a log: 225
/// bytes is the longest that has one, 239 the longest whose log can be named
/// but not replaced, 241 the longest document a replace can write.
#[test]
fn a_name_too_long_for_a_log_still_records_conflicts() -> TestResult {
    let dir = Scratch::new("sim-cas-log-name")?;
    for (length, logged) in [(225, true), (226, false), (239, false), (241, false)] {
        let path = dir.path().join("n".repeat(length));
        let store = RecordStore::open(&path)?;
        lose(&store, "record", 3)?;
        store.write("record", NO_VERSION, "winner")?;
        for expected in 2..5 {
            lose(&store, "record", expected)?;
            assert_eq!(
                RecordStore::open(&path)?.state(),
                store.state(),
                "{length} bytes: a reported conflict is on disk"
            );
        }
        assert_eq!(store.state().conflicts().len(), 4);
        assert_eq!(
            log_path(&path).exists(),
            logged,
            "{length} bytes: whether there is a log"
        );
    }
    Ok(())
}

/// A log counts only beside the document it was started against: a copy of
/// the document alone, a document another program rewrote, and a document
/// deleted and made again byte for byte each open without its lines.
#[test]
fn a_log_never_speaks_for_another_document() -> TestResult {
    let dir = Scratch::new("sim-cas-log-tie")?;
    let path = store_path(dir.path());
    let store = RecordStore::open(&path)?;
    store.write("record", NO_VERSION, "winner")?;
    let first = std::fs::read(&path)?;
    lose(&store, "record", 5)?;
    store.write("record", 1, "second")?;
    lose(&store, "record", 6)?;
    drop(store);

    let copy = dir.path().join("copy.json");
    std::fs::copy(&path, &copy)?;
    let copied = RecordStore::open(&copy)?.state();
    assert_eq!(copied.records()["record"].value(), "second");
    assert_eq!(
        copied.conflicts().len(),
        1,
        "the document alone holds the conflicts up to its last applied write"
    );

    let rewritten = std::fs::read_to_string(&path)?.replace("second", "edited");
    std::fs::write(&path, rewritten)?;
    let edited = RecordStore::open(&path)?.state();
    assert_eq!(edited.records()["record"].value(), "edited");
    assert_eq!(
        edited.conflicts().len(),
        1,
        "the log was not started against this document"
    );

    // The log left behind is the one tied to these very bytes.
    std::fs::remove_file(&path)?;
    std::fs::remove_file(log_path(&path))?;
    let store = RecordStore::open(&path)?;
    store.write("record", NO_VERSION, "winner")?;
    lose(&store, "record", 5)?;
    drop(store);
    std::fs::remove_file(&path)?;
    let store = RecordStore::open(&path)?;
    store.write("record", NO_VERSION, "winner")?;
    assert_eq!(std::fs::read(&path)?, first, "the same bytes come back");
    assert_eq!(
        RecordStore::open(&path)?.state().conflicts().len(),
        0,
        "a deleted store's conflicts do not return with its bytes"
    );
    Ok(())
}

/// A conflict stays durable when something else took a file away or cut the
/// log short under a live store.
#[test]
fn a_conflict_survives_a_file_taken_from_a_live_store() -> TestResult {
    let dir = Scratch::new("sim-cas-log-taken")?;
    let path = store_path(dir.path());
    let store = RecordStore::open(&path)?;
    let mut reference = Reference::default();
    store.write("record", NO_VERSION, "winner")?;
    reference
        .records
        .insert("record".to_owned(), (1, "winner".to_owned()));
    for step in 0..12_u64 {
        match step % 4 {
            0 => std::fs::remove_file(&path)?,
            1 => {}
            2 => std::fs::remove_file(log_path(&path))?,
            _ => {
                let log = bytes_at(&log_path(&path))?.ok_or("the last step left a log")?;
                std::fs::write(
                    log_path(&path),
                    log.get(..log.len().div_euclid(2)).ok_or("in range")?,
                )?;
            }
        }
        lose(&store, "record", step.saturating_add(2))?;
        reference
            .conflicts
            .push(("record".to_owned(), step.saturating_add(2), 1));
        reference
            .check(&RecordStore::open(&path)?.state())
            .map_err(|error| format!("step {step}: {error}"))?;
    }
    Ok(())
}

/// A conflict reported after something else rewrote the document under a live
/// store is there at the next open: edited in place, or replaced by a file of
/// the same length.
#[test]
fn a_conflict_after_the_document_was_rewritten_is_on_disk() -> TestResult {
    let dir = Scratch::new("sim-cas-log-rewritten")?;
    let path = store_path(dir.path());
    let store = RecordStore::open(&path)?;
    store.write("record", NO_VERSION, "winner")?;
    for step in 0..6_u64 {
        lose(&store, "record", 20_u64.saturating_add(step))?;
        let mut document = std::fs::read_to_string(&path)?;
        if step % 2 == 0 {
            document.push('\n');
            std::fs::write(&path, document)?;
        } else {
            let restored = dir.path().join("restored.json");
            std::fs::write(&restored, document.replace("winner", "WINNER"))?;
            std::fs::rename(&restored, &path)?;
        }
        lose(&store, "record", 30_u64.saturating_add(step))?;
        assert_eq!(
            RecordStore::open(&path)?.state(),
            store.state(),
            "step {step}: every reported conflict is on disk"
        );
    }
    Ok(())
}

/// Two holders of one path are not fenced and can lose each other's writes, but
/// whatever they do the store opens. A holder's outcome is also there at the
/// next open, unless the other ran more than once in between: a file system may
/// then have given the number of the document it knew to a later one.
#[test]
fn two_holders_of_one_path_never_leave_a_store_that_cannot_open() -> TestResult {
    sweep("two-holders", 24, |seed, trace| {
        let mut rng = Rng::new(seed);
        let dir = Scratch::new("sim-cas-two-holders")?;
        let path = store_path(dir.path());
        RecordStore::open(&path)?.write("record-0", NO_VERSION, "first")?;
        let holders = [RecordStore::open(&path)?, RecordStore::open(&path)?];
        // How often the other holder ran since each one last did.
        let mut since = [0_u32; 2];
        for round in 0..rng.between(20, 60) {
            let turn = usize::from(rng.chance(500));
            let store = holders.get(turn).ok_or("one of two holders")?;
            let current = match store.state().records().get("record-0") {
                Some(record) => record.version(),
                None => NO_VERSION,
            };
            if rng.chance(300) {
                store.write("record-0", current, "value")?;
            } else {
                lose(store, "record-0", current.saturating_add(1))?;
            }
            let opened = RecordStore::open(&path)
                .map_err(|error| format!("round {round}, holder {turn}: {error}"))?;
            if since.get(turn).is_some_and(|others| *others <= 1) {
                assert_eq!(
                    opened.state(),
                    store.state(),
                    "seed {seed} round {round}: holder {turn}'s outcome is on disk"
                );
            }
            for (holder, others) in since.iter_mut().enumerate() {
                *others = if holder == turn {
                    0
                } else {
                    others.saturating_add(1)
                };
            }
            trace.record_number("holder", turn);
        }
        Ok(())
    })
}

/// A log that cannot be replaced refuses the conflict, and neither the live
/// store nor a reopen counts it.
#[test]
fn a_conflict_the_log_cannot_take_is_not_counted() -> TestResult {
    let dir = Scratch::new("sim-cas-log-refused")?;
    let path = store_path(dir.path());
    let store = RecordStore::open(&path)?;
    store.write("record", NO_VERSION, "winner")?;
    let before = store.state();
    std::fs::create_dir_all(log_path(&path).join("occupied"))?;
    let refused = store.write("record", 7, "loser");
    assert!(
        matches!(refused, Err(CasError::Io { .. })),
        "a directory at the log's name refuses the conflict, got {refused:?}"
    );
    assert_eq!(store.state(), before, "a refused conflict is not held");
    std::fs::remove_dir_all(log_path(&path))?;
    assert_eq!(
        RecordStore::open(&path)?.state(),
        before,
        "a refused conflict is not on disk"
    );
    lose(&store, "record", 7)?;
    assert_eq!(RecordStore::open(&path)?.state(), store.state());
    Ok(())
}
