//! A frame whose length prefix lies is refused, and an interrupted append is
//! repaired (#262). The file is built frame by frame with the store's own framing,
//! then one prefix is changed: the bytes are the acknowledged ones, so nothing but
//! the stored head can say whether the length is the writer's.

#[cfg(test)]
use super::record::frame;
use super::*;
use crate::journal::frame::HEAD_BYTES;
use crate::journal::frame::probe::{Scratch, declared_at, frame_starts, with_prefix};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The store file of `count` records, written to `path`, and its bytes.
fn written(path: &Path, count: u8) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let run = RunId::from_hex(&format!("a{}", "0".repeat(31)))?;
    let identity =
        DefinitionIdentity::new("tail", 1, Digest::from_bytes([1; 32]), usize::from(count));
    let mut bytes = STORE_HEADER.to_vec();
    let mut previous = genesis_head();
    for step in 0..count {
        let stored = Stored {
            run,
            key: vec![step; 32],
            tenant: "acme".to_owned(),
            path: format!("s{step}"),
            definition: StoredDefinition::of(&identity),
            value: vec![step; 40 + usize::from(step)],
        };
        let (framed, head) = frame(&stored, &previous)?;
        bytes.extend_from_slice(&framed);
        previous = head;
    }
    std::fs::write(path, &bytes)?;
    Ok(bytes)
}

/// Open `path` and require a refusal as `Corrupt` at frame `at`, with the file
/// byte-identical to `before`.
fn require_refused(path: &Path, before: &[u8], at: u64, why: &str) -> TestResult {
    let outcome: TestResult = match RunStore::open(path) {
        Err(StoreError::Corrupt { at: named }) => {
            assert_eq!(named, at, "{why}");
            Ok(())
        }
        Err(other) => Err(format!("{why}: expected Corrupt, got {other}").into()),
        Ok(opened) => Err(format!(
            "{why}: reopened at {} committed bytes, so an acknowledged frame was lost",
            opened.committed_bytes()
        )
        .into()),
    };
    outcome?;
    assert_eq!(std::fs::read(path)?, before, "{why}: refused bytes move");
    Ok(())
}

/// The acknowledged final record whose prefix grows is the defect: `extra` up to
/// 32 leaves the payload whole and the head short, more ends inside the payload.
#[test]
fn a_lengthened_acknowledged_final_record_is_refused_not_trimmed() -> TestResult {
    let scratch = Scratch::new("store-lengthened")?;
    let bytes = written(scratch.path(), 3)?;
    let last = *frame_starts(&bytes, STORE_HEADER.len())?
        .get(2)
        .ok_or("three records were written")?;
    let declared = declared_at(&bytes, last);
    for extra in (1u32..=40).chain([100, 255, 1024, 4096]) {
        let lied = with_prefix(&bytes, last, declared + extra);
        std::fs::write(scratch.path(), &lied)?;
        require_refused(scratch.path(), &lied, 2, &format!("final record L+{extra}"))?;
    }
    Ok(())
}

/// An inflated length on a record with records behind it: the true record is still
/// first behind the prefix, so it authenticates and the frames after it are kept.
#[test]
fn an_inflated_record_with_records_behind_it_is_refused_untouched() -> TestResult {
    let scratch = Scratch::new("store-inflated")?;
    let bytes = written(scratch.path(), 3)?;
    let middle = *frame_starts(&bytes, STORE_HEADER.len())?
        .get(1)
        .ok_or("three records were written")?;
    let remaining = u32::try_from(bytes.len() - middle)?;
    for declared in [remaining, remaining + 1, remaining + 31, remaining + 500] {
        let lied = with_prefix(&bytes, middle, declared);
        std::fs::write(scratch.path(), &lied)?;
        require_refused(scratch.path(), &lied, 1, &format!("declared {declared}"))?;
    }
    Ok(())
}

/// A lengthened prefix over a record whose own bytes are also damaged still
/// refuses, because the record behind it authenticates.
#[test]
fn a_damaged_cut_record_with_an_acknowledged_one_behind_it_is_refused() -> TestResult {
    let scratch = Scratch::new("store-damaged")?;
    let bytes = written(scratch.path(), 3)?;
    let middle = *frame_starts(&bytes, STORE_HEADER.len())?
        .get(1)
        .ok_or("three records were written")?;
    let remaining = u32::try_from(bytes.len() - middle)?;
    let mut lied = with_prefix(&bytes, middle, remaining + 7);
    if let Some(byte) = lied.get_mut(middle + 12) {
        *byte ^= 0x55;
    }
    std::fs::write(scratch.path(), &lied)?;
    require_refused(scratch.path(), &lied, 1, "damaged middle, lengthened")
}

/// The control: an append cut at any place in the final record is still repaired,
/// back to exactly the acknowledged prefix. Sampled at each boundary and between
/// them, since each repair is an `fsync`.
#[test]
fn an_append_cut_inside_the_final_record_is_repaired() -> TestResult {
    let scratch = Scratch::new("store-cut")?;
    let bytes = written(scratch.path(), 3)?;
    let last = *frame_starts(&bytes, STORE_HEADER.len())?
        .get(2)
        .ok_or("three records were written")?;
    let kept = u64::try_from(last)?;
    let whole = bytes.len() - last;
    for cut in [
        1,
        3,
        4,
        5,
        whole >> 1,
        whole - 33,
        whole - 32,
        whole - 31,
        whole - 1,
    ] {
        std::fs::write(
            scratch.path(),
            bytes.get(..last + cut).ok_or("cut past the end")?,
        )?;
        let store = RunStore::open(scratch.path())?;
        assert_eq!(
            store.committed_bytes(),
            kept,
            "cut {cut}: the two records survive"
        );
        drop(store);
        assert_eq!(std::fs::metadata(scratch.path())?.len(), kept, "cut {cut}");
    }
    Ok(())
}

/// The worst tail a repair can be asked to examine, a full-ceiling prefix over
/// noise, is decided in bounded time: the first search tries a payload length per
/// byte and each try decodes, so the cost is the thing to bound.
#[test]
fn a_ceiling_sized_noise_tail_is_trimmed_in_bounded_time() -> TestResult {
    let scratch = Scratch::new("store-noise")?;
    let mut bytes = written(scratch.path(), 1)?;
    let kept = u64::try_from(bytes.len())?;
    bytes.extend_from_slice(&u32::try_from(MAX_RECORD_BYTES)?.to_be_bytes());
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    for _ in 0..MAX_RECORD_BYTES + HEAD_BYTES - 1 {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        bytes.push(state.to_be_bytes()[0]);
    }
    std::fs::write(scratch.path(), &bytes)?;
    // A search that rescanned the tail per offset would hang here; the suite's slow-timeout
    // (.config/nextest.toml) stops it, where a wall-clock assertion would measure the load.
    let store = RunStore::open(scratch.path())?;
    assert_eq!(
        store.committed_bytes(),
        kept,
        "noise holds no acknowledged record"
    );
    Ok(())
}

/// Append step `step` of `run` through the store's own door.
fn append_step(store: &RunStore, run: RunId, step: u8) -> Result<Appended, FlowError> {
    let identity = DefinitionIdentity::new("tail", 1, Digest::from_bytes([1; 32]), 3);
    RunRecords::append(
        store,
        "acme",
        run,
        StepKey::from_digest(Digest::from_bytes([step; 32])),
        &format!("s{step}"),
        &identity,
        vec![step; 40],
    )
}

/// A record acknowledged after a repair is still there at the next open. The
/// repair used to leave the cursor past the cut, so the next record landed after a
/// run of zeros and the open after that refused every record in the file.
#[test]
fn records_acknowledged_after_a_repair_survive_the_next_open() -> TestResult {
    let scratch = Scratch::new("store-after-repair")?;
    let bytes = written(scratch.path(), 3)?;
    let run = RunId::from_hex(&format!("a{}", "0".repeat(31)))?;
    let last = *frame_starts(&bytes, STORE_HEADER.len())?
        .get(2)
        .ok_or("three records were written")?;
    let whole = bytes.len() - last;
    for cut in [1, 4, whole >> 1, whole - 32, whole - 1] {
        std::fs::write(
            scratch.path(),
            bytes.get(..last + cut).ok_or("cut past the end")?,
        )?;
        let store = RunStore::open(scratch.path())?;
        for step in [2, 3] {
            assert_eq!(
                append_step(&store, run, step)?,
                Appended::Recorded,
                "cut {cut}: step {step} after the repair"
            );
        }
        drop(store);
        let reopened =
            RunStore::open(scratch.path()).map_err(|error| format!("cut {cut}: {error}"))?;
        assert_eq!(reopened.record_count(run), 4, "cut {cut}");
    }
    Ok(())
}

/// A store image holding `per_run` records for each run in `runs`.
fn image(runs: &[RunId], per_run: u64) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let identity = DefinitionIdentity::new("many", 1, Digest::from_bytes([1; 32]), 1);
    let mut bytes = STORE_HEADER.to_vec();
    let mut previous = genesis_head();
    for run in runs {
        for step in 0..per_run {
            let mut key = vec![0; 24];
            key.extend_from_slice(&step.to_be_bytes());
            let stored = Stored {
                run: *run,
                key,
                tenant: "acme".to_owned(),
                path: "s".to_owned(),
                definition: StoredDefinition::of(&identity),
                value: Vec::new(),
            };
            let (framed, head) = frame(&stored, &previous)?;
            bytes.extend_from_slice(&framed);
            previous = head;
        }
    }
    Ok(bytes)
}

/// The record ceiling is each run's, so a tenant's file may hold more records than
/// one run may, and an open refuses only what an append would have refused.
#[test]
fn a_store_past_one_runs_ceiling_in_total_still_opens() -> TestResult {
    let scratch = Scratch::new("store-many-runs")?;
    let first = RunId::from_hex(&format!("a{}", "0".repeat(31)))?;
    let second = RunId::from_hex(&format!("b{}", "0".repeat(31)))?;
    let per_run = (MAX_RECORDS_PER_RUN >> 1) + 1;
    std::fs::write(scratch.path(), image(&[first, second], per_run)?)?;
    let store = RunStore::open(scratch.path())?;
    let held = usize::try_from(per_run)?;
    assert_eq!(store.record_count(first), held);
    assert_eq!(store.record_count(second), held);
    drop(store);

    std::fs::write(scratch.path(), image(&[first], MAX_RECORDS_PER_RUN + 1)?)?;
    assert!(
        matches!(
            RunStore::open(scratch.path()),
            Err(StoreError::Limit {
                kind: StoreLimitKind::Records,
                ..
            })
        ),
        "one run past its own ceiling is still refused"
    );
    Ok(())
}

/// Records staged in one batch count against their run's ceiling, so a batch never
/// commits a record the next open would refuse.
#[test]
fn a_batch_cannot_carry_a_run_past_its_ceiling() -> TestResult {
    let scratch = Scratch::new("store-batch-ceiling")?;
    let run = RunId::from_hex(&format!("a{}", "0".repeat(31)))?;
    std::fs::write(scratch.path(), image(&[run], MAX_RECORDS_PER_RUN - 1)?)?;
    let mut file = OpenOptions::new()
        .read(true)
        .append(true)
        .open(scratch.path())?;
    let shared = Arc::new(Mutex::new(replay(&mut file)?));
    let identity = DefinitionIdentity::new("many", 1, Digest::from_bytes([1; 32]), 1);
    // Neither answer is settled, as inside one batch before its flush.
    let mut stage = |step: u8| {
        let key = StepKey::from_digest(Digest::from_bytes([step; 32]));
        append_on_owner(
            &mut file,
            &shared,
            &Staged {
                record: Stored {
                    run,
                    key: key.as_bytes().to_vec(),
                    tenant: "acme".to_owned(),
                    path: "s".to_owned(),
                    definition: StoredDefinition::of(&identity),
                    value: Vec::new(),
                },
                key,
                #[cfg(feature = "sealed")]
                sealed: None,
            },
        )
        .is_ok()
    };
    assert!(stage(0xfe), "the last record the run may hold");
    assert!(!stage(0xff), "one past it, in the same batch");
    drop(file);
    RunStore::open(scratch.path())?;
    Ok(())
}

/// A duplicate of a record in the same batch is owed the batch's flush too: when
/// that flush fails the record may not be on the device, so neither is told it is
/// recorded.
#[test]
fn a_duplicate_in_a_batch_whose_flush_failed_is_not_answered_recorded() -> TestResult {
    let scratch = Scratch::new("store-batch-duplicate")?;
    let store = RunStore::open_with_stalled_device(scratch.path())?;
    let run = RunId::from_hex(&format!("a{}", "0".repeat(31)))?;
    let identity = DefinitionIdentity::new("tail", 1, Digest::from_bytes([1; 32]), 1);
    let key = StepKey::from_digest(Digest::from_bytes([1; 32]));
    let append = || {
        let record = RunRecords::stage(&store, "acme", run, key, "s", &identity, vec![1; 40]);
        RunRecords::append_async(&store, record)
    };
    let mut both = [append(), append()];
    // The device is parked, so one poll each queues both into one batch.
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    for pending in &mut both {
        assert!(pending.as_mut().poll(&mut context).is_pending());
    }
    store.fail_next_flush();
    store.release_device();
    for (member, pending) in both.into_iter().enumerate() {
        let answered = crate::rt::runtime::block_on(pending);
        assert!(answered.is_err(), "member {member}: {answered:?}");
    }
    Ok(())
}

/// A duplicate behind a record whose write failed is refused, not answered recorded:
/// the record is not on the file, and the batch's flush says nothing about it.
#[test]
fn a_duplicate_of_a_record_whose_write_failed_is_not_answered_recorded() -> TestResult {
    let scratch = Scratch::new("store-write-failed")?;
    written(scratch.path(), 1)?;
    // Read-only, so the write is the step that fails.
    let mut file = std::fs::File::open(scratch.path())?;
    let shared = Arc::new(Mutex::new(replay(&mut file)?));
    let run = RunId::from_hex(&format!("a{}", "0".repeat(31)))?;
    let identity = DefinitionIdentity::new("tail", 1, Digest::from_bytes([1; 32]), 1);
    let key = StepKey::from_digest(Digest::from_bytes([1; 32]));
    let staged = Staged {
        record: Stored {
            run,
            key: key.as_bytes().to_vec(),
            tenant: "acme".to_owned(),
            path: "s".to_owned(),
            definition: StoredDefinition::of(&identity),
            value: vec![1; 40],
        },
        key,
        #[cfg(feature = "sealed")]
        sealed: None,
    };
    for member in 0..2 {
        assert!(
            append_on_owner(&mut file, &shared, &staged).is_err(),
            "member {member} of the batch was answered"
        );
    }
    Ok(())
}

/// The sealed store's own batches: what they write, the next open reads.
#[cfg(feature = "sealed")]
mod sealed {
    use super::*;
    use crate::sealed::keys::{KeyProvider, SoftwareProvider};
    use crate::task::store::record::replay_sealed;
    use crate::task::store::sealed_impl::SealedWrite;
    use crate::task::store::sealed_read::ShredOutcome;
    use crate::task::store::sealed_shred::{ShredJob, shred_on_owner};

    /// Fold what a step staged, as its batch's flush does.
    fn settle(stage: owner::Stage<Appended, Arc<Mutex<Index>>>, shared: &mut Arc<Mutex<Index>>) {
        if let owner::Stage::Unsynced { settle, .. } = stage {
            settle(shared);
        }
    }

    /// A record written in one batch before a shred keeps the ordinal of its own
    /// frame. It used to take the ordinal after the tombstone, so shredding it later
    /// wrote a tombstone naming the wrong frame and the store never opened again.
    #[test]
    fn a_record_batched_before_a_shred_can_be_shredded_and_reopened() -> TestResult {
        let scratch = Scratch::new("store-batch-shred")?;
        let keys = Scratch::new("store-batch-shred-keys")?;
        let provider: Arc<dyn KeyProvider> = Arc::new(SoftwareProvider::open(keys.path())?);
        let run = RunId::from_hex(&format!("a{}", "0".repeat(31)))?;
        let store = RunStore::open_sealed(scratch.path(), Arc::clone(&provider))?;
        append_step(&store, run, 1)?;
        drop(store);

        let mut file = OpenOptions::new()
            .read(true)
            .append(true)
            .open(scratch.path())?;
        let mut shared = Arc::new(Mutex::new(replay_sealed(&mut file, &provider)?));
        let shred = |file: &mut std::fs::File, shared: &mut Arc<Mutex<Index>>, step: u8| {
            let key_hex = Digest::from_bytes([step; 32]).to_hex();
            let held = owner::lock(shared)
                .runs
                .get(&run)
                .and_then(|held| held.steps.get(&key_hex))
                .and_then(|step| step.sealed.clone())
                .ok_or("the step is live")?;
            let job = ShredJob {
                run,
                key_hex,
                key_id: held.key_id,
                ordinal: held.ordinal,
                was_pending: false,
                tenant: "acme".to_owned(),
            };
            Ok::<_, Box<dyn std::error::Error>>(shred_on_owner(file, shared, job)?)
        };
        let identity = DefinitionIdentity::new("tail", 1, Digest::from_bytes([1; 32]), 3);
        let key = StepKey::from_digest(Digest::from_bytes([2; 32]));
        let appended = append_on_owner(
            &mut file,
            &shared,
            &Staged {
                record: Stored {
                    run,
                    key: key.as_bytes().to_vec(),
                    tenant: "acme".to_owned(),
                    path: "s2".to_owned(),
                    definition: StoredDefinition::of(&identity),
                    value: vec![2; 40],
                },
                key,
                sealed: Some(SealedWrite {
                    provider: Arc::clone(&provider),
                    expires_at: None,
                }),
            },
        )?;
        let shredded = shred(&mut file, &mut shared, 1)?;
        settle(appended, &mut shared);
        settle(shredded, &mut shared);
        // The next batch: shred the record the first one appended.
        let later = shred(&mut file, &mut shared, 2)?;
        settle(later, &mut shared);
        drop(file);

        let reopened = RunStore::open_sealed(scratch.path(), provider)?;
        assert_eq!(reopened.record_count(run), 0, "both steps are shredded");
        std::fs::remove_dir_all(keys.path())?;
        Ok(())
    }

    /// A step of a run whose every step is shredded stays refused, on this handle
    /// and after a reopen. It used to be answered recorded, though every read of it
    /// said erased and no shred could reach it.
    #[test]
    fn a_fully_shredded_run_refuses_its_burned_steps() -> TestResult {
        let scratch = Scratch::new("store-burned-run")?;
        let keys = Scratch::new("store-burned-run-keys")?;
        let provider: Arc<dyn KeyProvider> = Arc::new(SoftwareProvider::open(keys.path())?);
        let run = RunId::from_hex(&format!("a{}", "0".repeat(31)))?;
        let store = RunStore::open_sealed(scratch.path(), Arc::clone(&provider))?;
        append_step(&store, run, 1)?;
        let key = StepKey::from_digest(Digest::from_bytes([1; 32]));
        assert!(matches!(
            store.shred_record("acme", run, key)?,
            ShredOutcome::Shredded { .. }
        ));
        let refused = append_step(&store, run, 1);
        assert!(refused.is_err(), "on this handle: {refused:?}");
        drop(store);
        let store = RunStore::open_sealed(scratch.path(), provider)?;
        let refused = append_step(&store, run, 1);
        assert!(refused.is_err(), "after a reopen: {refused:?}");
        std::fs::remove_dir_all(keys.path())?;
        Ok(())
    }
}
