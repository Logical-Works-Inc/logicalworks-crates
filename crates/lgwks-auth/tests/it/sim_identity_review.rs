//! The attacks the adversarial review of ADR 0102 named, each driven through
//! the public API on `sim_identity`'s seeded world and each refused.

use crate::sim_identity::{DAY, T0, World, all_refused, challenge, refused, world, year};
use crate::support::{Outcome, TestError, check, entropy};
use lgwks_auth::{AuthError, Challenge, Credential, Proof, Revocations, Trust, Window};
use lgwks_deps::coset::cbor::value::Value;
use lgwks_deps::coset::cwt::ClaimsSet;
use lgwks_deps::coset::{
    CborSerializable as _, CoseError, CoseSign1, CoseSignature, Label, RegisteredLabel,
    RegisteredLabelWithPrivate, TaggedCborSerializable as _,
    iana::{Algorithm, CoapContentFormat},
};

/// One smuggling edit: what it plants, and the plant.
type Smuggle = (&'static str, fn(&mut CoseSign1));

/// The header label a proof carries its credential under.
const CREDENTIAL_LABEL: i64 = -65_601;

/// The seed two issues replay, so both credentials draw one serial: the
/// splice the review named, where only the credential's fingerprint differs.
const SPLICE_SEED: u64 = 0x5_1CE;

/// A CBOR step that refused, as a test failure naming it.
fn cbor(what: &'static str) -> impl FnOnce(CoseError) -> TestError {
    move |cause| TestError::Check(format!("{what}: {cause}"))
}

/// `bytes`, a tagged COSE_Sign1, with `edit` applied to its parsed form.
fn reshaped(bytes: &[u8], edit: impl FnOnce(&mut CoseSign1)) -> Result<Vec<u8>, TestError> {
    let mut envelope = CoseSign1::from_tagged_slice(bytes).map_err(cbor("parse"))?;
    edit(&mut envelope);
    envelope.to_tagged_vec().map_err(cbor("encode"))
}

/// Source: the ADR 0102 adversarial review, findings 2, 3, 5, 6, 7 and 8;
/// RFC 9052 §4.4 (only the protected header and payload are signed) and
/// RFC 8471 §1 (a proof bound to what it presents). Proves: no public signer
/// mints an envelope signature, a holder never answers another verifier's or
/// a closed challenge, a credential spliced into a proof refuses before the
/// chain is consulted, unsigned bytes refuse, and a name cannot pose as
/// another or as the root.
#[test]
fn sim_a_spliced_phished_or_padded_sign_in_refuses() -> Outcome {
    let mut w = world(4)?;
    let at = T0 + DAY;
    let reserved = [&b"lgwks-auth sign-in v1"[..], b"lgwks-auth credential v1"];
    let signed = reserved.map(|context| w.holder.sign(b"tbs", context, &mut w.stream));
    all_refused(signed, AuthError::ReservedContext, "reserved sign")?;
    let honest = w.holder.sign(b"tbs", b"app", &mut w.stream)?;
    let key = w.holder.verifying_key();
    let verified = key.verify(b"tbs", b"lgwks-auth revocations v1", &honest);
    refused(verified, AuthError::ReservedContext, "reserved verify")?;

    let asked = challenge(&mut w.stream, "forge", at)?;
    let phished = Proof::create(&w.holder, &w.credential, &asked, "evil", at, &mut w.stream);
    refused(
        phished,
        AuthError::Mismatch("challenge audience"),
        "phished",
    )?;
    let closed = Proof::create(
        &w.holder,
        &w.credential,
        &asked,
        "forge",
        at + 300,
        &mut w.stream,
    );
    refused(closed, AuthError::Window("challenge"), "a closed challenge")?;

    let same_draws = || entropy(SPLICE_SEED, 0);
    let held = w.issuer.issue("alice", &key, year()?, &mut same_draws())?;
    let twin = w
        .issuer
        .issue("mallory", &key, year()?, &mut same_draws())?;
    check(held.serial() == twin.serial(), || {
        "the twin must share the serial, or a serial check alone refuses it".to_owned()
    })?;
    let proof = Proof::create(&w.holder, &held, &asked, "forge", at, &mut w.stream)?;
    let spliced = reshaped(&proof.to_bytes(), |envelope| {
        let carried = Value::Bytes(twin.to_bytes());
        envelope.unprotected.rest = vec![(Label::Int(CREDENTIAL_LABEL), carried)];
    })?;
    let verdict = w.trust.sign_in(asked, &Proof::from_bytes(&spliced)?, at);
    refused(
        verdict,
        AuthError::Mismatch("proof key id"),
        "a spliced credential",
    )?;

    let outsider = Trust::new(w.root.verifying_key());
    let probe = challenge(&mut w.stream, "forge", at)?;
    let made = Proof::create(&w.holder, &w.credential, &probe, "forge", at, &mut w.stream)?;
    let forged = reshaped(&made.to_bytes(), |envelope| {
        envelope.signature = vec![0; envelope.signature.len()];
    })?;
    let verdict = outsider.sign_in(probe, &Proof::from_bytes(&forged)?, at);
    refused(
        verdict,
        AuthError::Verification,
        "a keyless probe of the chain",
    )?;

    let padded = reshaped(&w.credential.to_bytes(), |envelope| {
        envelope.unprotected.rest = vec![(Label::Int(7), Value::Bytes(vec![0; 64]))];
    })?;
    let parsed = Credential::from_bytes(&padded);
    refused(
        parsed,
        AuthError::Encoding("credential"),
        "unsigned padding",
    )?;
    let posed = [
        "x issued by root",
        "a\u{202e}b",
        "zero\u{200b}width",
        "\u{430}lice",
        "",
    ];
    let issued = posed.map(|name| w.issuer.issue(name, &key, year()?, &mut w.stream));
    all_refused(issued, AuthError::Encoding("subject"), "a posing subject")?;
    let rooted = ["root", "ROOT"].map(|name| w.root.certify(name, &key, year()?, &mut w.stream));
    all_refused(
        rooted,
        AuthError::Encoding("issuer name"),
        "an issuer named root",
    )?;
    bent_envelopes_refuse(&w)?;
    let who = w.trust.check(&w.credential, at)?;
    check(who.issuer_serial() == w.issuer.serial(), || {
        "the identity does not name the issuer's serial".to_owned()
    })
}

/// `credential` with one more parameter on its cnf key: a key the parser
/// must refuse rather than read its first parameter and ignore the rest.
fn widened_key(credential: &Credential) -> Result<Vec<u8>, TestError> {
    let bytes = credential.to_bytes();
    let mut envelope = CoseSign1::from_tagged_slice(&bytes).map_err(cbor("parse"))?;
    let payload = envelope
        .payload
        .take()
        .ok_or_else(|| TestError::Check("no payload".to_owned()))?;
    let mut set = ClaimsSet::from_slice(&payload).map_err(cbor("claims"))?;
    let widened = set.rest.iter_mut().any(|&mut (_, ref mut cnf)| {
        let Value::Map(ref mut outer) = *cnf else {
            return false;
        };
        outer.iter_mut().any(|&mut (_, ref mut key)| match *key {
            Value::Map(ref mut params) => {
                params.push((Value::Integer((-2).into()), Value::Bytes(vec![0])));
                true
            }
            Value::Integer(_)
            | Value::Bytes(_)
            | Value::Float(_)
            | Value::Text(_)
            | Value::Bool(_)
            | Value::Null
            | Value::Tag(..)
            | Value::Array(_)
            | _ => false,
        })
    });
    check(widened, || "the credential carries no cnf key".to_owned())?;
    envelope.payload = Some(set.to_vec().map_err(cbor("claims"))?);
    envelope.to_tagged_vec().map_err(cbor("encode"))
}

/// Source: RFC 9052 §3 (the protected header is what binds), RFC 8747 §3.1
/// (a cnf key is one COSE_Key), and the 1 KiB challenge bound. Proves: a
/// root-signed list that names a key id, a cnf key with an extra parameter,
/// and a challenge past 1 KiB each refuse, and 1 KiB itself is in bounds.
fn bent_envelopes_refuse(w: &World) -> Outcome {
    let with_kid = reshaped(&w.root_list.to_bytes(), |envelope| {
        envelope.protected.header.key_id = vec![1; 16];
        envelope.protected.original_data = None;
    })?;
    let parsed = Revocations::from_bytes(&with_kid);
    refused(
        parsed,
        AuthError::Encoding("revocation key id"),
        "a root list with a kid",
    )?;
    let parsed = Credential::from_bytes(&widened_key(&w.credential)?);
    refused(
        parsed,
        AuthError::Encoding("cnf key"),
        "a cnf key with two parameters",
    )?;
    let at_bound = Challenge::from_bytes(&[0; 1_024]);
    refused(
        at_bound,
        AuthError::Encoding("challenge"),
        "a 1 KiB challenge",
    )?;
    let past = Challenge::from_bytes(&[0; 1_025]);
    let too_large = AuthError::TooLarge {
        field: "challenge",
        limit: 1_024,
    };
    refused(past, too_large, "a challenge past 1 KiB")
}

/// Source: the ADR 0102 adversarial review, findings 1, 9 and 11; RFC 5280
/// §5.1.2.5 (nextUpdate bounds how long a CRL is trusted). Proves: a list
/// cannot outlive 31 days (an issuer's) or 366 (the root's), a list dated
/// ahead of the verifier's clock is refused rather than freezing it, and
/// revoking one serial of an issuer key revokes that key under every serial.
#[test]
fn sim_lists_are_short_lived_and_revoke_the_key() -> Outcome {
    let mut w = world(5)?;
    let issuer_key = w.issuer.credential().key().clone();
    let second = w
        .root
        .certify("billing", &issuer_key, year()?, &mut w.stream)?;
    w.trust.admit(&second)?;

    let long = w
        .issuer
        .revoke(&[], Window::new(T0, T0 + 32 * DAY)?, &mut w.stream);
    refused(
        long,
        AuthError::Window("revocation list lifetime"),
        "32 days",
    )?;
    let long = w
        .root
        .revoke(&[], Window::new(T0, T0 + 367 * DAY)?, &mut w.stream);
    refused(
        long,
        AuthError::Window("revocation list lifetime"),
        "367 days",
    )?;
    let month = Window::new(T0 + DAY, T0 + 31 * DAY)?;
    let ahead = w.issuer.revoke(&[], month, &mut w.stream)?;
    let early = w.trust.update(&ahead, T0 + DAY - 301);
    refused(
        early,
        AuthError::Window("revocation list start"),
        "a list from ahead",
    )?;
    w.trust.update(&ahead, T0 + DAY - 300)?;

    let week = Window::new(T0 + DAY, T0 + 8 * DAY)?;
    let out = w.root.revoke(&[second.serial()], week, &mut w.stream)?;
    w.trust.update(&out, T0 + DAY)?;
    let verdict = w.trust.check(&w.credential, T0 + 2 * DAY);
    refused(
        verdict,
        AuthError::Revoked,
        "a key revoked under its other serial",
    )
}

/// Source: RFC 9052 section 4.4 (only the protected header is signed) and
/// INV-AUTH-13 (unsigned header bytes refuse). Proves: a proof that smuggles
/// any field of the COSE header into the unprotected bucket (alg, content
/// type, key id, iv, partial iv, counter signature) refuses as an encoding
/// error, so unauthenticated bytes cannot ride beside the credential.
#[test]
fn sim_a_proof_with_smuggled_unprotected_header_refuses() -> Outcome {
    let mut w = world(6)?;
    let at = T0.saturating_add(DAY);
    let asked = challenge(&mut w.stream, "forge", at)?;
    let honest = Proof::create(&w.holder, &w.credential, &asked, "forge", at, &mut w.stream)?;
    let smuggles: [Smuggle; 6] = [
        ("a smuggled alg", |envelope| {
            envelope.unprotected.alg = Some(RegisteredLabelWithPrivate::Assigned(Algorithm::EdDSA));
        }),
        ("a smuggled content type", |envelope| {
            // An assigned format: coset's parser refuses a free-text type that is
            // not `type/subtype` before the proof's own check is reached.
            envelope.unprotected.content_type =
                Some(RegisteredLabel::Assigned(CoapContentFormat::Cbor));
        }),
        ("a smuggled key id", |envelope| {
            envelope.unprotected.key_id = vec![1; 8];
        }),
        ("a smuggled iv", |envelope| {
            envelope.unprotected.iv = vec![2; 12];
        }),
        ("a smuggled partial iv", |envelope| {
            envelope.unprotected.partial_iv = vec![3; 4];
        }),
        ("a smuggled counter signature", |envelope| {
            envelope.unprotected.counter_signatures = vec![CoseSignature::default()];
        }),
    ];
    for (what, smuggle) in smuggles {
        let forged = reshaped(&honest.to_bytes(), smuggle)?;
        refused(
            Proof::from_bytes(&forged),
            AuthError::Encoding("proof unprotected header"),
            what,
        )?;
    }
    // The two fields judged elsewhere: `crit` when the envelope opens, and a
    // second `rest` label beside the credential by the lone-credential check.
    let with_crit = reshaped(&honest.to_bytes(), |envelope| {
        envelope.unprotected.crit = vec![RegisteredLabelWithPrivate::PrivateUse(-65_602)];
    })?;
    refused(
        Proof::from_bytes(&with_crit),
        AuthError::Encoding("proof"),
        "a smuggled crit",
    )?;
    let with_label = reshaped(&honest.to_bytes(), |envelope| {
        envelope
            .unprotected
            .rest
            .push((Label::Int(-65_700), Value::Bytes(vec![4; 4])));
    })?;
    refused(
        Proof::from_bytes(&with_label),
        AuthError::Encoding("proof credential"),
        "a second unprotected label",
    )
}
