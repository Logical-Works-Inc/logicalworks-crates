//! The fork and snapshot cases of ADR 0100: what a copied stream does.

use super::{Draws, Entropy, Source, sponge};
use crate::error::AuthError;
use crate::{DecapsulationKey, SigningKey, seal};

/// Two OS streams in one state: what a `fork()` or a restored VM snapshot
/// leaves behind.
fn twins() -> (Entropy, Entropy) {
    let mut origin = Entropy::insecure_from_seed([0x5F; 32]);
    let mut state = [0_u8; 32];
    Draws(&mut origin).fill(&mut state);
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
    Draws(&mut parent).fill(&mut before_parent);
    Draws(&mut child).fill(&mut before_child);
    assert_eq!(before_parent, before_child, "the twins must start equal");
    let (mut after_parent, mut after_child) = ([0_u8; 32], [0_u8; 32]);
    parent.begin()?.fill(&mut after_parent);
    child.begin()?.fill(&mut after_child);
    assert_ne!(
        after_parent, after_child,
        "a copied stream replayed its bytes"
    );
    Ok(())
}

/// Source: ADR 0100 and the adversarial review of 2026-12-03 (finding 2).
/// Proves: two forked copies of one OS stream never share a key, a signature,
/// a KEM ciphertext, a sealed message or a public `fill`, so each operation's
/// refresh is load-bearing: deleting one fails this test.
#[test]
fn sim_forked_twins_never_share_a_key_signature_or_seal() -> Result<(), AuthError> {
    let (mut parent, mut child) = twins();
    let (key, other) = (
        SigningKey::generate(&mut parent)?,
        SigningKey::generate(&mut child)?,
    );
    assert_ne!(
        key.to_bytes(),
        other.to_bytes(),
        "twins made one signing key"
    );
    let (mut parent, mut child) = twins();
    let (first, second) = (
        key.sign(b"m", b"", &mut parent)?.to_bytes(),
        key.sign(b"m", b"", &mut child)?.to_bytes(),
    );
    assert_ne!(first, second, "twins hedged one signature alike");
    let (mut parent, mut child) = twins();
    let (kem, kem_other) = (
        DecapsulationKey::generate(&mut parent)?,
        DecapsulationKey::generate(&mut child)?,
    );
    assert_ne!(
        kem.to_bytes(),
        kem_other.to_bytes(),
        "twins made one KEM key"
    );
    let to = kem.encapsulation_key();
    let (mut parent, mut child) = twins();
    let (sent, sent_other) = (to.encapsulate(&mut parent)?, to.encapsulate(&mut child)?);
    assert_ne!(
        sent.0.to_bytes(),
        sent_other.0.to_bytes(),
        "twins encapsulated alike"
    );
    let (mut parent, mut child) = twins();
    let (sealed, sealed_other) = (
        seal(&to, b"pay 10", b"", &mut parent)?,
        seal(&to, b"pay 99", b"", &mut child)?,
    );
    // The version byte and the KEM ciphertext: the part a replay would repeat.
    let (head, head_other) = (sealed.get(..1_666), sealed_other.get(..1_666));
    assert!(head.is_some(), "a sealed message shorter than its header");
    assert_ne!(head, head_other, "twins sealed under one key");
    let (mut parent, mut child) = twins();
    let (mut nonce, mut nonce_other) = ([0_u8; 12], [0_u8; 12]);
    parent.fill(&mut nonce)?;
    child.fill(&mut nonce_other)?;
    assert_ne!(nonce, nonce_other, "twins drew one nonce through fill");
    Ok(())
}

/// Source: SD-4 (one seed replays every draw). Proves: a refresh leaves a
/// seeded stream as it was, so simulations and golden vectors replay.
#[test]
fn a_seeded_stream_ignores_refresh() -> Result<(), AuthError> {
    let mut refreshed = Entropy::insecure_from_seed([9; 32]);
    let mut plain = Entropy::insecure_from_seed([9; 32]);
    let (mut after_refresh, mut untouched) = ([0_u8; 32], [0_u8; 32]);
    refreshed.begin()?.fill(&mut after_refresh);
    Draws(&mut plain).fill(&mut untouched);
    assert_eq!(
        after_refresh, untouched,
        "a refresh changed a seeded stream"
    );
    Ok(())
}
