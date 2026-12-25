//! Unit tests for the CAS record store, run against the persisted file.

use super::*;

/// The crate's test idiom: `Result` and `?`, real values in every assert.
type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A store on a temp file this test owns, removed on the way out.
///
/// The file is the point: the unit tests below run against the persisted
/// form, not a memory image, so a reopen reads what a crash would leave.
/// Named by 64 bits from `lgwks_std::random` (INV-RANDOM-1), with no wall
/// clock (SD-4) and no process id, which the OS reuses.
fn scratch(name: &str) -> Result<PathBuf, lgwks_std::random::EntropyError> {
    let unique = u64::from_le_bytes(lgwks_std::random::bytes::<8>()?);
    let mut path = std::env::temp_dir();
    path.push(format!("lgwks-runtime-cas-test-{name}-{unique:016x}.json"));
    Ok(path)
}

/// Remove a scratch store's two files, saying so when it was already gone.
fn remove(path: &Path) {
    let mut log = path.as_os_str().to_os_string();
    log.push(".lgwks-conflicts");
    for file in [path, Path::new(&log)] {
        if let Err(error) = std::fs::remove_file(file) {
            lgwks_std::trace::debug!(%error, "cas test: the scratch file was not there");
        }
    }
}

#[test]
fn a_first_write_names_zero_and_installs_one() -> TestResult {
    let path = scratch("first")?;
    let store = RecordStore::open(&path)?;
    let version = store.write("record", NO_VERSION, "one")?;
    assert_eq!(version, 1, "a first write installs version one");
    assert_eq!(
        store.state().records()["record"].value(),
        "one",
        "the winning value is what the write left"
    );
    remove(&path);
    Ok(())
}

#[test]
fn a_late_write_is_a_typed_conflict_and_leaves_the_winner() -> TestResult {
    let path = scratch("late")?;
    let store = RecordStore::open(&path)?;
    store.write("record", NO_VERSION, "winner")?;
    let Err(CasError::Conflict {
        expected, found, ..
    }) = store.write("record", NO_VERSION, "loser")
    else {
        return Err("a write against a moved record must conflict".into());
    };
    assert_eq!(expected, 0, "the conflict names the version the write saw");
    assert_eq!(found, 1, "the conflict names the version the store holds");
    assert_eq!(
        store.state().records()["record"].value(),
        "winner",
        "a conflicted write changes nothing"
    );
    remove(&path);
    Ok(())
}

#[test]
fn a_conflict_stamp_survives_a_reopen() -> TestResult {
    let path = scratch("stamp")?;
    let store = RecordStore::open(&path)?;
    store.write("record", NO_VERSION, "winner")?;
    // A losing write records its conflict; the stamp it carries is the
    // instant the loss was recorded, and a reopen must read back that
    // same instant rather than the epoch.
    let Err(CasError::Conflict { .. }) = store.write("record", NO_VERSION, "loser") else {
        remove(&path);
        return Err("a stale write must conflict".into());
    };
    let stamped = store
        .state()
        .conflicts()
        .back()
        .ok_or("a conflict was recorded")?
        .stamped();
    assert_ne!(
        stamped.get(),
        SystemTime::UNIX_EPOCH,
        "a live conflict is stamped when it lost"
    );
    drop(store);
    let back = RecordStore::open(&path)?
        .state()
        .conflicts()
        .back()
        .ok_or("the conflict survives a reopen")?
        .stamped();
    assert_eq!(
        back, stamped,
        "a reopen reads back the recorded instant, not the epoch"
    );
    remove(&path);
    Ok(())
}

/// The file as the `Value` tree wrote it before the state was encoded
/// directly: the bytes the direct encoding must keep.
fn tree_encoding(state: &StoreState) -> Result<String, lgwks_std::json::Error> {
    let mut records = lgwks_std::json::Map::new();
    let mut entries: Vec<_> = state.records.iter().collect();
    entries.sort_by(|left, right| left.0.cmp(right.0));
    for (name, record) in entries {
        records.insert(
            name.clone(),
            lgwks_std::json::json!({"version": record.version, "value": record.value}),
        );
    }
    let mut conflicts: Vec<lgwks_std::json::Value> = Vec::new();
    for entry in &state.conflicts {
        conflicts.push(lgwks_std::json::json!({
            "record": entry.record,
            "expected": entry.expected,
            "found": entry.found,
            "stamped": stamp_text(entry.stamped.get())?,
        }));
    }
    let document = lgwks_std::json::json!({
        "cas": "lgwks-bot-cas/1",
        "records": lgwks_std::json::Value::Object(records),
        "conflicts": conflicts,
        "evicted": state.evicted,
    });
    lgwks_std::json::to_string_pretty(&document)
}

#[test]
fn the_direct_encoding_writes_the_tree_bytes() -> TestResult {
    let empty = StoreState {
        records: HashMap::new(),
        conflicts: VecDeque::new(),
        evicted: 0,
    };
    assert_eq!(encode(&empty)?, tree_encoding(&empty)?, "an empty store");
    let mut state = empty;
    for (name, version) in [
        ("b", 2),
        ("a\"q\u{1}", 1),
        ("ab", 7),
        ("B", u64::MAX),
        ("é", 3),
    ] {
        state.records.insert(
            name.to_owned(),
            Record {
                version,
                value: format!("{name} \\ \n value"),
            },
        );
    }
    for found in 0..3_u64 {
        state.conflicts.push_back(ConflictEntry {
            record: format!("r{found}"),
            expected: found.saturating_add(1),
            found,
            stamped: WallStamp::now(),
        });
    }
    state.evicted = 9;
    assert_eq!(encode(&state)?, tree_encoding(&state)?, "a populated store");
    Ok(())
}

/// RFC 3339 holds years 0000 to 9999 (RFC 3339 section 5.6): a clock past
/// that range must refuse the encode, never persist the epoch in its place.
#[test]
fn a_stamp_past_rfc3339_refuses_the_encode_instead_of_writing_the_epoch() -> TestResult {
    let far = SystemTime::UNIX_EPOCH
        .checked_add(std::time::Duration::from_secs(400_000_000_000))
        .ok_or("the platform clock holds year 14000")?;
    let mut state = StoreState {
        records: HashMap::new(),
        conflicts: VecDeque::new(),
        evicted: 0,
    };
    state.conflicts.push_back(ConflictEntry {
        record: String::from("record"),
        expected: 1,
        found: 0,
        stamped: WallStamp::at(far),
    });
    let refused = encode(&state);
    assert!(
        refused.is_err(),
        "a stamp in year 14000 refuses the encode, got {refused:?}"
    );
    Ok(())
}

/// A conflict that evicts the oldest entry and then cannot persist leaves
/// the log and the eviction count as they were, and a write that cannot
/// persist leaves the record it would have replaced.
#[test]
fn a_failed_persist_restores_an_eviction_and_a_replaced_record() -> TestResult {
    let path = scratch("restore")?;
    let store = RecordStore::open(&path)?;
    store.write("record", NO_VERSION, "winner")?;
    for _ in 0..=MAX_CONFLICTS {
        if store.write("record", NO_VERSION, "loser").is_ok() {
            return Err("a stale write must conflict".into());
        }
    }
    let before = store.state();
    assert_eq!(before.evicted(), 1, "the log must be past its cap");
    remove(&path);
    let unwritable = std::env::temp_dir().join("lgwks-runtime-cas-test-missing-dir-restore");
    let blocked = RecordStore {
        path: unwritable.join("store.json"),
        held: Mutex::new(Held {
            state: before.clone(),
            disk: Disk::default(),
        }),
    };
    assert!(
        matches!(
            blocked.write("record", NO_VERSION, "loser"),
            Err(CasError::Io { .. })
        ),
        "a conflict with no directory to persist into is an I/O refusal"
    );
    assert_eq!(
        blocked.state(),
        before,
        "a failed conflict persist evicts nothing"
    );
    assert!(
        matches!(blocked.write("record", 1, "next"), Err(CasError::Io { .. })),
        "a write with no directory to persist into is an I/O refusal"
    );
    assert_eq!(blocked.state(), before, "a failed write replaces nothing");
    assert!(
        matches!(
            blocked.write("fresh", NO_VERSION, "new"),
            Err(CasError::Io { .. })
        ),
        "a create with no directory to persist into is an I/O refusal"
    );
    assert_eq!(blocked.state(), before, "a failed create installs nothing");
    Ok(())
}
