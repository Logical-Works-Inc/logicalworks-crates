//! Staged files and second names meet a sweeper (#1385): what a sweep takes,
//! what it leaves, and what it must never read or follow.

use std::error::Error;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::os::unix::ffi::OsStringExt as _;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

use super::ENTRY;
use super::roles::{
    Case, HEADER, Owner, POLL, Swept, TestResult, names_in, plant, run_sweeper, shown_in,
    trap_line, wait_record_gone, wait_unlocked,
};
use crate::seeded_bytes::poll_within;

/// A sweep by a fresh process, which must be held, and whose own record must
/// be gone before the next look at the ledger.
pub(crate) fn sweep_clean(case: &Case, tag: &str, leases: &Path) -> Result<Swept, Box<dyn Error>> {
    let swept = run_sweeper(case, ENTRY, tag, leases)?;
    if !swept.held() {
        lgwks_std::trace::debug!(tag, "sweep_clean: returning an error to the caller");
        return Err(format!("{tag}: the sweeper said {:?}, ok {}", swept.said, swept.ok).into());
    }
    if !wait_record_gone(leases, swept.pid)? {
        lgwks_std::trace::debug!(tag, "sweep_clean: returning an error to the caller");
        return Err(format!("{tag}: the sweeper's own record was never removed").into());
    }
    Ok(swept)
}

/// What the planted journey put in the ledger, and what must become of it.
struct Planted {
    /// Unlocked staged files a sweep removes.
    removed: Vec<OsString>,
    /// Names that only look staged, left alone.
    looks: Vec<OsString>,
    /// What every lookalike holds.
    look_text: String,
    /// The staged file a process locks.
    locked_path: PathBuf,
    /// What it holds.
    locked_text: String,
    /// The lock on it.
    locker: File,
    /// A file outside the ledger a staged name links to.
    victim: PathBuf,
    /// A file outside the ledger a staged name is a second name of.
    victim_two: PathBuf,
}

/// Plant every shape of staged file, lookalike, link and pipe in `case`.
fn plant_all(case: &Case) -> Result<Planted, Box<dyn Error>> {
    let leases = case.leases();
    let outside = case.0.join("outside");
    fs::create_dir(&outside)?;
    let victim = plant(&outside, OsStr::new("victim"), "keep me\n")?;
    let victim_two = plant(&outside, OsStr::new("victim-two"), "keep me too\n")?;
    let removed: Vec<OsString> = [
        OsString::from("1-1-0.lease-staged"),
        OsString::from("2-2-0.lease-staged"),
        OsString::from(".lease-staged"),
        OsString::from("9-9-0.lease-staged"),
        OsString::from("torn.lease-staged"),
        OsString::from("new\nline.lease-staged"),
        OsString::from(format!("{}.lease-staged", "l".repeat(200))),
    ]
    .into_iter()
    .chain(not_utf8(b"\xff\xfe-bytes.lease-staged"))
    .collect();
    for (n, name) in removed.iter().enumerate() {
        let text = match n {
            0 => format!("{HEADER}\n"),
            3 => String::new(),
            4 => format!("{HEADER}\n+ 1 r /bin/mkdir,/torn"),
            _ => format!("{HEADER}\nboot kinfo:1.2\n{}", trap_line(case, n)),
        };
        plant(&leases, name, &text)?;
    }
    let looks: Vec<OsString> = [
        "x.lease-stage",
        "x.lease-staged.bak",
        "x.LEASE-STAGED",
        "x.lease-staged ",
        "x.lease-staged\u{200b}",
        "x.lease\u{2010}staged",
        "x.lease-stag\u{e9}d",
        "lease-staged",
        "x.lease-staged~",
    ]
    .iter()
    .map(OsString::from)
    .collect();
    let look_text = format!("{HEADER}\n{}", trap_line(case, 99));
    for name in &looks {
        plant(&leases, name, &look_text)?;
    }
    let locked_text = format!("{HEADER}\n{}", trap_line(case, 77));
    let locked_path = plant(&leases, OsStr::new("3-3-0.lease-staged"), &locked_text)?;
    let locker = File::open(&locked_path)?;
    locker.try_lock()?;
    symlink(&victim, leases.join("4-4-0.lease-staged"))?;
    symlink(
        "/nonexistent-lgwks-staged",
        leases.join("5-5-0.lease-staged"),
    )?;
    fs::hard_link(&victim_two, leases.join("6-6-0.lease-staged"))?;
    let made = Command::new("/usr/bin/mkfifo")
        .arg(leases.join("7-7-0.lease-staged"))
        .status()?;
    assert!(made.success(), "a pipe could not be made");
    fs::create_dir(leases.join("8-8-0.lease-staged"))?;
    fs::write(leases.join("8-8-0.lease-staged").join("inner"), "inside\n")?;
    Ok(Planted {
        removed,
        looks,
        look_text,
        locked_path,
        locked_text,
        locker,
        victim,
        victim_two,
    })
}

/// What went wrong with `planted` after one sweep, in words.
fn judge_planted(case: &Case, planted: &Planted) -> Result<Vec<String>, Box<dyn Error>> {
    let leases = case.leases();
    let (removed, looks) = (&planted.removed, &planted.looks);
    let (look_text, locked_text) = (planted.look_text.as_str(), planted.locked_text.as_str());
    let (locked_path, victim, victim_two) =
        (&planted.locked_path, &planted.victim, &planted.victim_two);
    let mut problems = Vec::new();
    for name in removed {
        if leases.join(name).symlink_metadata().is_ok() {
            problems.push(format!("{name:?}: unlocked, and not removed"));
        }
    }
    for name in looks {
        match fs::read_to_string(leases.join(name)) {
            Ok(text) if text == look_text => {}
            other => problems.push(format!("{name:?}: a lookalike was touched: {other:?}")),
        }
    }
    match fs::read_to_string(locked_path) {
        Ok(text) if text == locked_text => {}
        other => problems.push(format!(
            "a locked staged file was taken or changed: {other:?}"
        )),
    }
    match File::open(locked_path) {
        Ok(file) if file.try_lock().is_err() => {}
        _ => problems.push("a locked staged file lost its lock".to_owned()),
    }
    let victim_mode = fs::symlink_metadata(victim)?.permissions().mode() & 0o7777;
    if fs::read_to_string(victim)? != "keep me\n" || victim_mode != 0o600 {
        problems.push("a link's target was changed through the ledger".to_owned());
    }
    if fs::read_to_string(victim_two)? != "keep me too\n" {
        problems.push("a hard link's other name was emptied".to_owned());
    }
    match fs::read_to_string(leases.join("8-8-0.lease-staged").join("inner")) {
        Ok(text) if text == "inside\n" => {}
        other => problems.push(format!("a directory named like a staged file: {other:?}")),
    }
    let pwned = shown_in(&case.marks())?;
    if !pwned.is_empty() {
        problems.push(format!(
            "a staged file was read as a record, releasing {pwned:?}"
        ));
    }
    Ok(problems)
}

/// Planted `.lease-staged` files meet a sweeper (#1385). An unlocked one, from
/// whichever way a creator died (empty, torn, headed, carrying lease lines it
/// never could), is removed and never read as a record: no release it names
/// runs. One a process locks is left alone, and goes once it is unlocked. A
/// name that only looks like a staged one, a link, a pipe, a directory of
/// someone's files and a hard link to a file outside are never followed,
/// emptied or deleted through. Catches a staged file read as a record, a
/// suffix matched loosely, a lock not asked, a follow of a link, and a sweep
/// that stalls on a pipe.
#[test]
fn sim_ledger_staged_files_go_only_when_no_owner_locks_them_and_are_never_read() -> TestResult {
    let case = Case::new("planted")?;
    let leases = case.leases();
    let planted = plant_all(&case)?;
    sweep_clean(&case, "one", &leases)?;
    let problems = judge_planted(&case, &planted)?;
    assert!(problems.is_empty(), "{problems:#?}");

    // Once the lock is let go the next sweep takes the file, and only it.
    planted.locker.unlock()?;
    sweep_clean(&case, "two", &leases)?;
    assert!(
        planted.locked_path.symlink_metadata().is_err(),
        "an unlocked staged file outlived the next sweep"
    );
    for name in &planted.looks {
        assert_eq!(
            fs::read_to_string(leases.join(name))?,
            planted.look_text,
            "{name:?}"
        );
    }
    assert!(
        shown_in(&case.marks())?.is_empty(),
        "a staged file was released"
    );
    Ok(())
}

/// A flood of stale staged files, as forty crashed retries a day leave, and a
/// few held by live creators: each sweep is bounded and takes only what is
/// unlocked, the flood is gone within a few sweeps, and the held ones are
/// never taken. Catches a sweep that takes a locked file once the list is
/// long, one that never finishes a long list, and one that stops removing
/// after the first pass.
#[test]
fn sim_ledger_staged_a_flood_is_swept_in_bounded_passes_and_live_files_survive() -> TestResult {
    let case = Case::new("flood")?;
    let leases = case.leases();
    let flood = 4200_usize;
    for n in 0..flood {
        let name = format!("{n:05}-1-0.lease-staged");
        plant(&leases, OsStr::new(&name), &format!("{HEADER}\n"))?;
    }
    let mut lockers = Vec::new();
    let mut live = Vec::new();
    for n in [0_usize, 2100, 4199] {
        let path = leases.join(format!("{n:05}-1-0.lease-staged"));
        let file = File::open(&path)?;
        file.try_lock()?;
        lockers.push(file);
        live.push(path);
    }
    let mut left = flood;
    let mut passes = 0_usize;
    while left > live.len() {
        passes = passes.saturating_add(1);
        assert!(passes <= 3, "{left} staged files outlived three sweeps");
        sweep_clean(&case, &format!("pass{passes}"), &leases)?;
        let now = names_in(&leases)?.len();
        assert!(
            now < left,
            "pass {passes} removed nothing ({left} -> {now})"
        );
        left = now;
    }
    assert_eq!(left, live.len(), "only the locked files are left");
    for path in &live {
        let text = fs::read_to_string(path)?;
        assert_eq!(text, format!("{HEADER}\n"), "{}", path.display());
    }
    for locker in &lockers {
        locker.unlock()?;
    }
    Ok(())
}

/// A creator that dies after it linked its record and before it removed the
/// staged name leaves one dead record under two names (#1385), and another
/// that dies before the link leaves a staged file alone. The next sweep
/// releases what the record held exactly once, removes both names, and takes
/// the lone staged file, whatever order the names list in. Catches a double
/// release through the second name, a second name left behind, and a record
/// that is not released because a staged name sits beside it.
#[test]
fn sim_ledger_staged_a_record_with_two_names_is_released_once_and_both_are_removed() -> TestResult {
    let case = Case::new("twonames")?;
    let leases = case.leases();
    let log = case.0.join("releases.log");
    let script = case.0.join("release.sh");
    fs::write(&script, format!("echo x >> '{}'\n", log.display()))?;
    let body = format!("{HEADER}\n+ 1 r /bin/sh,{}\n", script.display());
    for stem in ["10-5-0", "20-5-0", "30-5-0"] {
        let record = plant(&leases, OsStr::new(&format!("{stem}.lease")), &body)?;
        fs::hard_link(&record, leases.join(format!("{stem}.lease-staged")))?;
    }
    plant(&leases, OsStr::new("40-5-0.lease-staged"), &body)?;
    sweep_clean(&case, "two-names", &leases)?;
    assert_eq!(
        fs::read_to_string(&log)?,
        "x\nx\nx\n",
        "each dead record is released exactly once, a lone staged file never"
    );
    let left = shown_in(&leases)?;
    assert!(left.is_empty(), "names survived the sweep: {left:?}");
    Ok(())
}

/// A second name for a live owner's record, as `ln` or a backup tool makes
/// (#1385): the sweeper must leave both names, and the record's lock and
/// text, alone while its owner lives; after the owner ends, its lifeline
/// releases once, and the next sweep removes the name left over. Catches a
/// lock test made on the name instead of the file, and a live record read as
/// dead through its second name.
#[test]
fn sim_ledger_staged_a_second_name_for_a_live_record_never_takes_the_record() -> TestResult {
    let case = Case::new("livelink")?;
    let leases = case.leases();
    let mut owner = Owner::start(&case, ENTRY, "live", (&leases, None))?;
    owner.send("hold")?;
    let said = owner.hear()?;
    assert_eq!(owner.took(&said), None);
    let names = names_in(&leases)?;
    let (Some(name), 1) = (names.first(), names.len()) else {
        return Err(format!("one record expected, found {names:?}").into());
    };
    let record = leases.join(OsString::from_vec(name.clone()));
    let before = fs::read_to_string(&record)?;
    let alias = leases.join("99999-1-0.lease-staged");
    fs::hard_link(&record, &alias)?;
    sweep_clean(&case, "livelink", &leases)?;
    assert_eq!(
        fs::read_to_string(&record)?,
        before,
        "a live record changed"
    );
    assert!(alias.exists(), "a live record's second name was removed");
    assert!(
        File::open(&record)?.try_lock().is_err(),
        "a live record lost its lock"
    );
    assert!(
        !case.marks().join("live-0").exists(),
        "a live owner's hold was released by a sweep"
    );
    owner.send("quit")?;
    assert_eq!(owner.hear()?, "quitting");
    owner.child.wait()?;
    let released = poll_within(POLL, || {
        Ok(case.marks().join("live-0").is_dir().then_some(()))
    })?;
    assert!(
        released.is_some(),
        "the owner's hold was not released when it ended"
    );
    assert!(
        wait_unlocked(&leases)?,
        "the record stayed locked after its owner ended"
    );
    sweep_clean(&case, "livelink-last", &leases)?;
    let left = shown_in(&leases)?;
    assert!(left.is_empty(), "names survived: {left:?}");
    Ok(())
}

/// A name that is not UTF-8, on a volume that stores one: APFS refuses it
/// with EILSEQ, so there the planted set leaves it out.
fn not_utf8(bytes: &[u8]) -> Option<OsString> {
    (!cfg!(target_vendor = "apple")).then(|| OsString::from_vec(bytes.to_vec()))
}
