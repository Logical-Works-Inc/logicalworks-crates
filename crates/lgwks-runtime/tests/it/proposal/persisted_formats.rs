//! What a release wrote stays readable, and stays the same bytes, whatever the crate is called.
//!
//! A crate's name is a word in its sources and nothing in its data: a record store, a content key,
//! a plan digest and a repair ticket's identity are bytes a user's disk and a user's ledger already
//! hold. A rename that reaches into those bytes leaves every build green and every file written the
//! day before foreign to the program that wrote it. The tests below hold the persisted forms to the
//! values a release wrote, through the public entries that write and read them:
//!
//! - the record store writes the document tag it always wrote, reopens a file a release wrote, and
//!   keeps the tag across every seeded history;
//! - a tenant's artifact key and a payload's plan digest are the digests the domain tags of a
//!   release yield, for tenants a person can paste in strange ways.

#![cfg(feature = "script")]

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::path::Path;

use lgwks_runtime::cas::{CasError, NO_VERSION, RecordStore};
use lgwks_runtime::proposal::{ArtifactKey, payload_digest};
use lgwks_std::hash::{Digest, Hasher};
use lgwks_std::json::Value;

use crate::scratch::Scratch;
use crate::sim::Rng;

/// A test's result type.
type TestResult = Result<(), Box<dyn Error>>;

/// The document tag a record-store file has carried since the store was written.
const CAS_TAG: &str = "lgwks-bot-cas/1";

/// The domain a release framed an artifact key under.
const ARTIFACT_DOMAIN: &[u8] = b"lgwks-bot/proposal/artifact";

/// The domain a release framed a plan payload's digest under.
const PLAN_DOMAIN: &[u8] = b"lgwks-bot/proposal/plan";

/// The seeds each family sweeps.
const SEEDS: u64 = 256;

/// The first seed of a sweep.
const FIRST_SEED: u64 = 0x5eed_0052;

/// The digest of `parts` framed one by one under `domain`, as a release computed its identities.
fn framed(domain: &[u8], parts: &[&[u8]]) -> Digest {
    let mut hasher = Hasher::new();
    hasher.write_framed(domain);
    for part in parts {
        hasher.write_framed(part);
    }
    hasher.finalize()
}

/// The tag a record-store file at `path` carries, read as JSON.
fn tag_of(path: &Path) -> Result<String, Box<dyn Error>> {
    let document: Value = lgwks_std::json::from_str(&std::fs::read_to_string(path)?)?;
    let tag = document
        .get("cas")
        .and_then(Value::as_str)
        .ok_or("the store file carries no document tag")?;
    Ok(tag.to_owned())
}

/// A value a person might paste: a newline, a zero-width space, a quote, a combining mark, or plain text.
fn pasted(rng: &mut Rng, round: u32) -> String {
    let tail = match rng.below(6) {
        0 => "\n",
        1 => "\u{200b}",
        2 => "\"quoted\"",
        3 => "e\u{301}",
        4 => "\u{e9}",
        _ => "",
    };
    format!("value-{round}-{}{tail}", rng.below(1000))
}

/// A store a release wrote opens with every record and conflict it held, a write keeps the tag it
/// found, and a stale write is a typed conflict that leaves the document well formed.
#[test]
fn a_store_written_before_the_rename_still_opens_and_is_written_back_the_same_way() -> TestResult {
    // The file below is what a release wrote, byte for byte in its keys: an upgrade opens it, a person
    // writes one record and the next release still reads what this one wrote.
    let dir = Scratch::new("persisted-cas-old")?;
    let path = dir.path().join("store.json");
    let before = format!(
        "{{\n  \"cas\": \"{CAS_TAG}\",\n  \"conflicts\": [\n    {{\n      \"expected\": 1,\n      \"found\": 3,\n      \"record\": \"alpha\",\n      \"stamped\": \"2026-11-02T09:30:00Z\"\n    }}\n  ],\n  \"evicted\": 4,\n  \"records\": {{\n    \"alpha\": {{\n      \"value\": \"caf\u{e9}\\nline\",\n      \"version\": 3\n    }},\n    \"beta\": {{\n      \"value\": \"b\",\n      \"version\": 1\n    }}\n  }}\n}}\n"
    );
    std::fs::write(&path, &before)?;
    let store = RecordStore::open(&path)?;
    let state = store.state();
    let alpha = state
        .records()
        .get("alpha")
        .ok_or("a record a release wrote is gone")?;
    assert_eq!(
        alpha.value(),
        "caf\u{e9}\nline",
        "alpha's value changed on open"
    );
    assert_eq!(
        state.records().len(),
        2,
        "a record appeared or vanished on open"
    );
    assert_eq!(
        state.conflicts().len(),
        1,
        "the conflict a release kept is gone"
    );
    assert_eq!(
        std::fs::read_to_string(&path)?,
        before,
        "opening a store rewrote its file"
    );

    let version = store.write("alpha", 3, "next")?;
    assert_eq!(
        version, 4,
        "a current write did not install the next version"
    );
    assert_eq!(tag_of(&path)?, CAS_TAG, "a write changed the document tag");
    let stale = store.write("alpha", 1, "late");
    assert!(
        matches!(stale, Err(CasError::Conflict { .. })),
        "a stale write is not a typed conflict: {stale:?}"
    );
    assert_eq!(
        tag_of(&path)?,
        CAS_TAG,
        "a conflict changed the document tag"
    );
    drop(store);
    let reopened = RecordStore::open(&path)?;
    let again = reopened.state();
    assert_eq!(
        again.records().get("alpha").map(|record| record.value()),
        Some("next"),
        "the write did not survive a reopen"
    );
    assert_eq!(
        again.records().get("beta").map(|record| record.value()),
        Some("b"),
        "an untouched record changed"
    );
    assert_eq!(
        again.conflicts().len(),
        2,
        "the old conflict and the new one are both kept"
    );
    Ok(())
}

/// Whatever a seeded history of writes, conflicts and reopens did, the file's tag is the one a
/// release wrote, and a one-byte change of the tag is refused as corrupt and rewritten by nobody.
#[test]
fn sim_cas_tag_holds_across_every_seeded_history() -> TestResult {
    // A person double-clicks, two tabs write, a process restarts between: no history may be the one
    // that finds a different tag, and a damaged tag must stop the open rather than read as empty.
    for index in 0..SEEDS {
        let seed = FIRST_SEED.saturating_add(index);
        let mut rng = Rng::new(seed);
        let dir = Scratch::new("persisted-cas-seed")?;
        let path = dir.path().join("store.json");
        let mut store = RecordStore::open(&path)?;
        let mut versions: BTreeMap<String, u64> = BTreeMap::new();
        for round in 0..rng.between(3, 24) {
            let name = format!("record-{}", rng.below(4));
            let known = match versions.get(&name) {
                Some(version) => *version,
                None => NO_VERSION,
            };
            let offered = if rng.below(4) == 0 {
                known.saturating_add(u64::from(rng.between(1, 3)))
            } else {
                known
            };
            let value = pasted(&mut rng, round);
            if let Ok(next) = store.write(&name, offered, &value) {
                versions.insert(name, next);
            }
            if rng.below(5) == 0 {
                drop(store);
                store = RecordStore::open(&path)?;
            }
            assert_eq!(
                tag_of(&path)?,
                CAS_TAG,
                "seed {seed:#x}: round {round}: the tag moved"
            );
        }
        drop(store);
        let text = std::fs::read_to_string(&path)?;
        let damaged = text.replacen(CAS_TAG, "lgwks-bot-cas/2", 1);
        std::fs::write(&path, &damaged)?;
        let refused = RecordStore::open(&path);
        assert!(
            matches!(refused, Err(CasError::Corrupt { .. })),
            "seed {seed:#x}: a store whose tag is not the one a release wrote opened: {refused:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&path)?,
            damaged,
            "seed {seed:#x}: a refused open rewrote the file"
        );
    }
    Ok(())
}

/// A tenant's artifact key and a payload's plan digest are the digests a release minted, tenants
/// pasted in odd ways stay distinct, and the two domains never share a digest for the same bytes.
#[test]
fn an_artifact_key_and_a_plan_digest_are_the_digests_a_release_minted() -> TestResult {
    // A key minted before an upgrade names an artifact on disk and a digest recorded in a plan: both
    // must come out of the upgraded code byte for byte, or every stored artifact is unreachable.
    let payload: &[u8] = b"{\"steps\":[\"draft\",\"publish\"]}";
    let digest = payload_digest(payload);
    assert_eq!(
        digest,
        framed(PLAN_DOMAIN, &[payload]),
        "a plan digest is not the one a release minted"
    );
    let key = ArtifactKey::of("acme", &digest);
    let minted = framed(ARTIFACT_DOMAIN, &[b"acme", digest.as_bytes()]);
    assert_eq!(
        *key.digest(),
        minted,
        "an artifact key is not the one a release minted"
    );
    assert_eq!(
        key.to_hex(),
        minted.to_hex(),
        "the key's hex is not its digest's hex"
    );
    // The same bytes under the artifact domain are another digest: the domains separate.
    assert_ne!(
        framed(ARTIFACT_DOMAIN, &[payload]),
        digest,
        "the artifact and plan domains hash the same bytes alike"
    );

    // Tenants a person pastes: a trailing newline, a zero-width space, a composed and a decomposed
    // letter are five tenants, never one.
    let tenants = ["acme", "acme\n", "acme\u{200b}", "caf\u{e9}", "cafe\u{301}"];
    let mut seen = BTreeSet::new();
    for tenant in tenants {
        let tenant_key = ArtifactKey::of(tenant, &digest);
        assert_eq!(
            *tenant_key.digest(),
            framed(ARTIFACT_DOMAIN, &[tenant.as_bytes(), digest.as_bytes()]),
            "the key for {tenant:?} is not the one a release minted"
        );
        assert!(
            seen.insert(tenant_key.to_hex()),
            "{tenant:?} collides with another tenant on one digest"
        );
    }
    Ok(())
}
