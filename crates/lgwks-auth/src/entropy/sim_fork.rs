//! The fork and snapshot cases of ADR 0100: what a copied stream does.

use super::{Entropy, Source, sponge};
use crate::error::AuthError;

/// Two OS streams in one state: what a `fork()` or a restored VM snapshot
/// leaves behind.
fn twins() -> (Entropy, Entropy) {
    let mut origin = Entropy::insecure_from_seed([0x5F; 32]);
    let mut state = [0_u8; 32];
    origin.fill(&mut state);
    let twin = || Entropy {
        reader: sponge(b"twin", &state),
        source: Source::Os,
    };
    (twin(), twin())
}

/// Source: ADR 0100 and NIST SP 800-90A section 8.7 (prediction resistance).
/// Proves: an OS stream copied mid-life, as a fork or a VM snapshot copies
/// it, draws other bytes once the next operation starts, so the two copies
/// never seal under one AES-GCM key and nonce.
#[test]
fn an_os_stream_copied_mid_life_diverges_after_refresh() -> Result<(), AuthError> {
    let (mut parent, mut child) = twins();
    let (mut before_parent, mut before_child) = ([0_u8; 32], [0_u8; 32]);
    parent.fill(&mut before_parent);
    child.fill(&mut before_child);
    assert_eq!(before_parent, before_child, "the twins must start equal");
    parent.refresh()?;
    child.refresh()?;
    let (mut after_parent, mut after_child) = ([0_u8; 32], [0_u8; 32]);
    parent.fill(&mut after_parent);
    child.fill(&mut after_child);
    assert_ne!(
        after_parent, after_child,
        "a copied stream replayed its bytes"
    );
    Ok(())
}

/// Source: SD-4 (one seed replays every draw). Proves: a refresh leaves a
/// seeded stream as it was, so simulations and golden vectors replay.
#[test]
fn a_seeded_stream_ignores_refresh() -> Result<(), AuthError> {
    let mut refreshed = Entropy::insecure_from_seed([9; 32]);
    let mut plain = Entropy::insecure_from_seed([9; 32]);
    refreshed.refresh()?;
    let (mut after_refresh, mut untouched) = ([0_u8; 32], [0_u8; 32]);
    refreshed.fill(&mut after_refresh);
    plain.fill(&mut untouched);
    assert_eq!(
        after_refresh, untouched,
        "a refresh changed a seeded stream"
    );
    Ok(())
}
