//! The verifier's issuer bound: 1,024 admitted issuers, and no more.

use super::{Admitted, MAX_ISSUERS, Trust};
use crate::error::AuthError;
use crate::{Entropy, RootSigningKey, RootVerifyingKey, SigningKey, VerifyingKey, Window};

/// A verifier holding `count` filler issuers, each under its own serial.
fn filled(root: RootVerifyingKey, key: &VerifyingKey, window: Window, count: usize) -> Trust {
    let mut trust = Trust::new(root);
    for index in (0..=u16::MAX).take(count) {
        let serial = u128::from(index).to_be_bytes();
        let filler = Admitted {
            name: "filler".to_owned(),
            key: key.clone(),
            window,
            key_digest: [0; 32],
        };
        trust.issuers.insert(serial, filler);
    }
    trust
}

/// Source: ADR 0102 (every table a verifier keeps is bounded) and the ADR's
/// adversarial review (a trust directory that grows without bound). Proves: a
/// verifier one under 1,024 issuers admits a new one and re-admits it when
/// full, and a full verifier refuses a new one. Filling the table directly
/// costs no root signatures; the one real issuer costs one.
#[test]
fn the_1025th_issuer_is_refused() -> Result<(), AuthError> {
    let mut draws = Entropy::insecure_from_seed([0xCA; 32]);
    let root = RootSigningKey::generate(&mut draws)?;
    let key = SigningKey::generate(&mut draws)?;
    let year = Window::new(1_800_000_000, 1_831_536_000)?;
    let certified = root.certify("billing", &key.verifying_key(), year, &mut draws)?;
    let below = MAX_ISSUERS.saturating_sub(1);
    let mut trust = filled(root.verifying_key(), &key.verifying_key(), year, below);
    trust.admit(&certified)?;
    trust.admit(&certified)?;
    assert_eq!(trust.issuers.len(), MAX_ISSUERS, "the table must be full");
    let mut full = filled(
        root.verifying_key(),
        &key.verifying_key(),
        year,
        MAX_ISSUERS,
    );
    assert_eq!(
        full.admit(&certified),
        Err(AuthError::TooLarge {
            field: "admitted issuers",
            limit: MAX_ISSUERS,
        }),
        "a 1,025th issuer must be refused"
    );
    Ok(())
}

/// A key digest that starts with `index`, one per filler.
fn numbered(index: u16) -> [u8; 32] {
    let [high, low] = index.to_be_bytes();
    std::array::from_fn(|at| match at {
        0 => high,
        1 => low,
        _ => 0,
    })
}

/// A filler issuer valid in `window` with key digest `key_digest`.
fn filler(key: &VerifyingKey, window: Window, key_digest: [u8; 32]) -> Admitted {
    Admitted {
        name: "filler".to_owned(),
        key: key.clone(),
        window,
        key_digest,
    }
}

/// The serial of filler `index`.
fn serial(index: u16) -> [u8; 16] {
    u128::from(index).to_be_bytes()
}

/// Source: #1270 (a verifier wedged for good at 1,024 issuers) and its risk
/// review (a pruned serial must still revoke its key). Proves: a full table of
/// expired issuers is freed by `prune(now)` and a pruned issuer's list goes
/// with it; the key of pruned issuer 0, certified again as a live issuer, signs
/// a holder in until the root lists serial 0, and then is revoked, as it would
/// be had issuer 0 never been pruned.
#[test]
fn an_expired_issuer_frees_its_slot_and_a_revoked_key_stays_revoked() -> Result<(), AuthError> {
    use lgwks_deps::sha3::{Digest as _, Sha3_256};
    let mut draws = Entropy::insecure_from_seed([0xCB; 32]);
    let root = RootSigningKey::generate(&mut draws)?;
    let key = SigningKey::generate(&mut draws)?;
    let public = key.verifying_key();
    let year = Window::new(1_800_000_000, 1_831_536_000)?;
    let week = Window::new(1_800_000_000, 1_800_604_800)?;
    let later = Window::new(1_800_000_050, 1_800_604_800)?;
    let old = Window::new(1_000, 2_000)?;
    let now = 1_800_000_100;
    let certified = root.certify("billing", &public, year, &mut draws)?;
    let issuer = crate::Issuer::new(key, &certified)?;
    let alice = SigningKey::generate(&mut draws)?;
    let credential = issuer.issue("alice", &alice.verifying_key(), year, &mut draws)?;

    let mut trust = Trust::new(root.verifying_key());
    let same_key: [u8; 32] = Sha3_256::digest(public.to_bytes()).into();
    for index in (0..=u16::MAX).take(MAX_ISSUERS) {
        let digest = if index == 0 {
            same_key
        } else {
            numbered(index)
        };
        trust
            .issuers
            .insert(serial(index), filler(&public, old, digest));
    }
    trust.lists.insert(
        serial(5),
        super::Held {
            window: week,
            serials: std::collections::BTreeSet::new(),
            digest: [0; 32],
        },
    );
    assert!(
        matches!(trust.admit(&certified), Err(AuthError::TooLarge { .. })),
        "the table is full before the prune"
    );
    assert_eq!(
        trust.admit_at(&certified, now)?,
        MAX_ISSUERS,
        "every expired issuer is pruned to admit the new one"
    );
    assert_eq!(trust.issuers.len(), 1, "only the new issuer stays");
    assert!(
        trust.lists.is_empty(),
        "a pruned issuer's list goes with it"
    );
    assert_eq!(
        trust.admit_at(&certified, now)?,
        0,
        "a re-admit prunes nothing"
    );

    trust.update(&root.revoke(&[], week, &mut draws)?, now)?;
    trust.update(&issuer.revoke(&[], week, &mut draws)?, now)?;
    assert_eq!(trust.check(&credential, now)?.subject(), "alice");
    trust.update(&root.revoke(&[serial(0)], later, &mut draws)?, now)?;
    assert_eq!(
        trust.check(&credential, now).err(),
        Some(AuthError::Revoked),
        "a root list naming the pruned serial revokes its key"
    );
    Ok(())
}

/// Source: #1270's risk review (every table a verifier keeps is bounded).
/// Proves: with room for one more pruned issuer, a prune frees one slot and
/// keeps the other expired issuer admitted, so no key link is ever dropped.
#[test]
fn a_full_retired_record_keeps_an_expired_issuer_admitted() -> Result<(), AuthError> {
    let mut draws = Entropy::insecure_from_seed([0xCC; 32]);
    let root = RootSigningKey::generate(&mut draws)?;
    let key = SigningKey::generate(&mut draws)?.verifying_key();
    let old = Window::new(1_000, 2_000)?;
    let mut trust = Trust::new(root.verifying_key());
    trust.retired = (0..=u32::MAX)
        .take(super::MAX_RETIRED.saturating_sub(1))
        .map(|index| ([0xEE; 32], u128::from(index).to_be_bytes()))
        .collect();
    trust
        .issuers
        .insert(serial(1), filler(&key, old, numbered(1)));
    trust
        .issuers
        .insert(serial(2), filler(&key, old, numbered(2)));
    assert_eq!(trust.prune(3_000), 1, "only the room left is pruned");
    assert_eq!(trust.issuers.len(), 1);
    assert_eq!(trust.retired.len(), super::MAX_RETIRED);
    assert_eq!(trust.prune(3_000), 0, "a full record prunes nothing");
    Ok(())
}

/// Source: #1270's third risk review (a trust directory read in another order
/// must load the same). Proves: with the table full of live issuers, an
/// issuer already expired at `now` is retired rather than refused, so it
/// costs no slot and the load does not fail.
#[test]
fn an_expired_issuer_arriving_last_at_the_bound_is_retired() -> Result<(), AuthError> {
    let mut draws = Entropy::insecure_from_seed([0xCD; 32]);
    let root = RootSigningKey::generate(&mut draws)?;
    let key = SigningKey::generate(&mut draws)?.verifying_key();
    let year = Window::new(1_800_000_000, 1_831_536_000)?;
    let old = Window::new(1_000, 2_000)?;
    let expired = root.certify("archive", &key, old, &mut draws)?;
    let mut trust = Trust::new(root.verifying_key());
    for index in (0..=u16::MAX).take(MAX_ISSUERS) {
        trust
            .issuers
            .insert(serial(index), filler(&key, year, numbered(index)));
    }
    assert_eq!(trust.admit_at(&expired, 1_800_000_100)?, 0);
    assert_eq!(
        trust.issuers.len(),
        MAX_ISSUERS,
        "no live issuer was retired"
    );
    assert!(trust.retired_serials.contains(&expired.serial()));
    Ok(())
}

/// Source: #1270's fourth risk review (a forged expired issuer must not reach
/// the retired record). Proves: an expired credential certified by another
/// root is refused by `admit_at` and leaves both retired sets unchanged, so
/// no one can link a live key to a chosen serial or fill the record.
#[test]
fn an_expired_issuer_from_another_root_is_never_retired() -> Result<(), AuthError> {
    let mut draws = Entropy::insecure_from_seed([0xCE; 32]);
    let root = RootSigningKey::generate(&mut draws)?;
    let stranger = RootSigningKey::generate(&mut draws)?;
    let key = SigningKey::generate(&mut draws)?.verifying_key();
    let old = Window::new(1_000, 2_000)?;
    let forged = stranger.certify("archive", &key, old, &mut draws)?;
    let mut trust = Trust::new(root.verifying_key());
    assert_eq!(
        trust.admit_at(&forged, 1_800_000_100),
        Err(AuthError::Verification)
    );
    assert!(trust.retired.is_empty(), "no forged pair is retired");
    assert!(
        trust.retired_serials.is_empty(),
        "no forged serial is retired"
    );
    Ok(())
}

/// Source: #1270's fourth risk review (every table a verifier keeps is
/// bounded). Proves: with 65,536 issuers retired, a new expired serial is
/// refused with the record's own bound, and one already retired is accepted
/// again without growing it.
#[test]
fn a_full_retired_record_refuses_a_new_expired_serial() -> Result<(), AuthError> {
    use lgwks_deps::sha3::{Digest as _, Sha3_256};
    let mut draws = Entropy::insecure_from_seed([0xCF; 32]);
    let root = RootSigningKey::generate(&mut draws)?;
    let key = SigningKey::generate(&mut draws)?.verifying_key();
    let old = Window::new(1_000, 2_000)?;
    let known = root.certify("archive", &key, old, &mut draws)?;
    let fresh = root.certify("ledger", &key, old, &mut draws)?;
    let mut trust = Trust::new(root.verifying_key());
    let digest: [u8; 32] = Sha3_256::digest(key.to_bytes()).into();
    trust.retired = (0..=u32::MAX)
        .take(super::MAX_RETIRED.saturating_sub(1))
        .map(|index| ([0xEE; 32], u128::from(index).to_be_bytes()))
        .chain([(digest, known.serial())])
        .collect();
    trust.retired_serials = trust.retired.iter().map(|pair| pair.1).collect();
    assert_eq!(
        trust.admit_at(&fresh, 1_800_000_100),
        Err(AuthError::TooLarge {
            field: "retired issuers",
            limit: super::MAX_RETIRED,
        })
    );
    assert_eq!(trust.admit_at(&known, 1_800_000_100)?, 0);
    assert_eq!(trust.retired.len(), super::MAX_RETIRED, "nothing grew");
    assert_eq!(trust.retired_serials.len(), super::MAX_RETIRED);
    Ok(())
}

/// Source: #1270's fourth risk review (a refused issuer must say why).
/// Proves: a table full of live issuers refuses a live 1,025th through
/// `admit_at` with the issuer bound, and retires no live issuer.
#[test]
fn a_full_live_table_refuses_a_live_issuer_through_admit_at() -> Result<(), AuthError> {
    let mut draws = Entropy::insecure_from_seed([0xD0; 32]);
    let root = RootSigningKey::generate(&mut draws)?;
    let key = SigningKey::generate(&mut draws)?.verifying_key();
    let year = Window::new(1_800_000_000, 1_831_536_000)?;
    let live = root.certify("billing", &key, year, &mut draws)?;
    let mut trust = Trust::new(root.verifying_key());
    for index in (0..=u16::MAX).take(MAX_ISSUERS) {
        trust
            .issuers
            .insert(serial(index), filler(&key, year, numbered(index)));
    }
    assert_eq!(
        trust.admit_at(&live, 1_800_000_100),
        Err(AuthError::TooLarge {
            field: "admitted issuers",
            limit: MAX_ISSUERS,
        })
    );
    assert_eq!(trust.issuers.len(), MAX_ISSUERS);
    assert!(trust.retired.is_empty(), "no live issuer was retired");
    Ok(())
}
