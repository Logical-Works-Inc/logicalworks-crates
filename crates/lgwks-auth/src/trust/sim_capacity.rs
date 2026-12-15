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

/// A filler issuer valid in `window` whose key digest starts with `digest`.
fn filler(key: &VerifyingKey, window: Window, digest: u16) -> Admitted {
    let [high, low] = digest.to_be_bytes();
    let key_digest = std::array::from_fn(|at| match at {
        0 => high,
        1 => low,
        _ => 0,
    });
    Admitted {
        name: "filler".to_owned(),
        key: key.clone(),
        window,
        key_digest,
    }
}

/// Source: #1270 (a verifier wedged for good at 1,024 issuers). Proves: a
/// full table of expired issuers is freed by `prune(now)`, after which a new
/// issuer is admitted; an expired issuer the root's list names, or whose key
/// a live issuer shares, is kept, so revoking it still revokes that key; and a
/// pruned issuer's list goes with it.
#[test]
fn an_expired_issuer_frees_its_slot_and_a_revoked_key_stays_revoked() -> Result<(), AuthError> {
    let mut draws = Entropy::insecure_from_seed([0xCB; 32]);
    let root = RootSigningKey::generate(&mut draws)?;
    let key = SigningKey::generate(&mut draws)?;
    let year = Window::new(1_800_000_000, 1_831_536_000)?;
    let week = Window::new(1_800_000_000, 1_800_604_800)?;
    let old = Window::new(1_000, 2_000)?;
    let now = 1_800_000_100;
    let certified = root.certify("billing", &key.verifying_key(), year, &mut draws)?;
    let mut trust = Trust::new(root.verifying_key());
    let held = |serial| super::Held {
        window: week,
        serials: std::collections::BTreeSet::from([serial]),
        digest: [0; 32],
    };
    let serial = |index: u16| u128::from(index).to_be_bytes();
    for index in (0..=u16::MAX).take(MAX_ISSUERS) {
        // Issuer 0 is expired but shares issuer 1's live key.
        let entry = match index {
            0 => filler(&key.verifying_key(), old, 1),
            1 => filler(&key.verifying_key(), year, 1),
            _ => filler(&key.verifying_key(), old, index),
        };
        trust.issuers.insert(serial(index), entry);
    }
    trust.update(&root.revoke(&[serial(2)], week, &mut draws)?, now)?;
    trust.lists.insert(serial(1), held(serial(9)));
    trust.lists.insert(serial(5), held(serial(9)));
    assert!(
        matches!(trust.admit(&certified), Err(AuthError::TooLarge { .. })),
        "the table is full before the prune"
    );

    assert_eq!(trust.prune(now), MAX_ISSUERS.saturating_sub(3));
    for kept in [0, 1, 2] {
        assert!(
            trust.issuers.contains_key(&serial(kept)),
            "issuer {kept} must be kept"
        );
    }
    assert!(trust.lists.contains_key(&serial(1)));
    assert!(
        !trust.lists.contains_key(&serial(5)),
        "a pruned issuer's list stays"
    );
    trust.admit(&certified)?;
    assert_eq!(
        trust.prune(now),
        0,
        "a second prune at the same time frees nothing"
    );
    Ok(())
}
