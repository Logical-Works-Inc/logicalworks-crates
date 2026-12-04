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
