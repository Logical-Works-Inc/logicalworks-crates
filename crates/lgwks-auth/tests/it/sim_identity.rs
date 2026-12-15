//! Credentials, revocation and sign-in (ADR 0102), driven through the public
//! API under the seed walk. Every key, serial, nonce and signature comes from
//! one seeded stream, so a failing case names its seed and replays. A root
//! signature costs seconds (SLH-DSA-SHAKE-256s), so each test builds one world
//! and walks many cheap cases inside it.

use crate::support::{Outcome, TestError, check, entropy, flip};
use lgwks_auth::{
    AuthError, Challenge, Credential, Entropy, Issuer, Proof, Revocations, RootSigningKey,
    SigningKey, Trust, Window,
};

/// The suite's seed root.
const ROOT: u64 = 0x1D_E7;

/// A wall-clock second in 2027, the start of every case's timeline.
pub(crate) const T0: u64 = 1_800_000_000;

/// One day in seconds.
pub(crate) const DAY: u64 = 86_400;

/// Tampered credentials and proofs walked per world.
const FLIPS: usize = 32;

/// One world: a root, one issuer, one holder, and a verifier that has
/// admitted the issuer and loaded both revocation lists.
pub(crate) struct World {
    /// The draws of every key, serial and signature.
    pub(crate) stream: Entropy,
    /// The root key, kept to sign the root's own lists.
    pub(crate) root: RootSigningKey,
    /// The issuer, signing the holder's credential and its own lists.
    pub(crate) issuer: Issuer,
    /// The holder's key.
    pub(crate) holder: SigningKey,
    /// The holder's credential.
    pub(crate) credential: Credential,
    /// The verifier.
    pub(crate) trust: Trust,
    /// The root's first list, kept so a test can bend a root envelope
    /// without paying another root signature.
    pub(crate) root_list: Revocations,
}

/// A year from `T0`.
pub(crate) fn year() -> Result<Window, AuthError> {
    Window::new(T0, T0 + 365 * DAY)
}

/// Builds the world of seed `case`, at two root signatures.
pub(crate) fn world(case: u64) -> Result<World, TestError> {
    let mut stream = entropy(ROOT, case);
    let root = RootSigningKey::generate(&mut stream)?;
    let issuer_key = SigningKey::generate(&mut stream)?;
    let certified = root.certify("billing", &issuer_key.verifying_key(), year()?, &mut stream)?;
    let issuer = Issuer::new(issuer_key, &certified)?;
    let holder = SigningKey::generate(&mut stream)?;
    let credential = issuer.issue("alice", &holder.verifying_key(), year()?, &mut stream)?;
    let mut trust = Trust::new(root.verifying_key());
    trust.admit(&certified)?;
    let week = Window::new(T0, T0 + 7 * DAY)?;
    let root_list = root.revoke(&[], week, &mut stream)?;
    trust.update(&root_list, T0)?;
    trust.update(&issuer.revoke(&[], week, &mut stream)?, T0)?;
    Ok(World {
        stream,
        root,
        issuer,
        holder,
        credential,
        trust,
        root_list,
    })
}

/// A fresh challenge for `audience`, open five minutes from `at`.
pub(crate) fn challenge(
    stream: &mut Entropy,
    audience: &str,
    at: u64,
) -> Result<Challenge, TestError> {
    let window = Window::new(at, at.saturating_add(300))?;
    Ok(Challenge::new(audience, window, stream)?)
}

/// Fails unless every one of `results` refused with `wanted`.
pub(crate) fn all_refused<T>(
    results: impl IntoIterator<Item = Result<T, AuthError>>,
    wanted: AuthError,
    what: &str,
) -> Outcome {
    results
        .into_iter()
        .try_for_each(|result| refused(result, wanted, what))
}

/// Fails unless `result` refused with `wanted`.
pub(crate) fn refused<T>(result: Result<T, AuthError>, wanted: AuthError, what: &str) -> Outcome {
    match result {
        Err(error) if error == wanted => Ok(()),
        Err(error) => Err(TestError::Check(format!(
            "{what}: {error}, wanted {wanted}"
        ))),
        Ok(accepted) => {
            drop(accepted);
            Err(TestError::Check(format!(
                "{what}: accepted, wanted {wanted}"
            )))
        }
    }
}

/// Signs the world's holder in at `at` against a fresh challenge.
fn sign_in(w: &mut World, at: u64) -> Result<lgwks_auth::Identity, AuthError> {
    let open = Challenge::new(
        "forge",
        Window::new(at, at.saturating_add(300))?,
        &mut w.stream,
    )?;
    let proof = Proof::create(&w.holder, &w.credential, &open, "forge", at, &mut w.stream)?;
    w.trust.sign_in(open, &proof, at)
}

/// Source: RFC 8392 §4.1.4-4.1.5 (exp, nbf), RFC 5280 §6.3 (a revoked or
/// stale-listed certificate fails path validation), ADR 0102. Proves: the
/// holder signs in inside every window; then an expired credential, a stale
/// list, a revoked issuer and a revoked holder each refuse, and lifting the
/// issuer's revocation restores it.
#[test]
fn sim_a_revoked_or_expired_credential_never_signs_in() -> Outcome {
    let mut w = world(0)?;
    let who = sign_in(&mut w, T0 + DAY)?;
    check(
        who.subject() == "alice" && who.issuer() == "billing",
        || format!("signed in as {}/{}", who.issuer(), who.subject()),
    )?;
    check(who.serial() == w.credential.serial(), || {
        "the identity names another serial".to_owned()
    })?;
    refused(
        w.trust.check(&w.credential, T0 + 400 * DAY),
        AuthError::Window("credential"),
        "expired credential",
    )?;
    refused(
        w.trust.check(&w.credential, T0 + 8 * DAY),
        AuthError::StaleRevocations,
        "stale list",
    )?;
    refused(
        w.trust.check(&w.credential, T0 - 1),
        AuthError::Window("credential"),
        "a credential before its window",
    )?;

    let issuer_out = Window::new(T0 + 2 * DAY, T0 + 9 * DAY)?;
    let serial = w.issuer.serial();
    let roots = w.root.revoke(&[serial], issuer_out, &mut w.stream)?;
    w.trust.update(&roots, T0 + 2 * DAY)?;
    refused(
        sign_in(&mut w, T0 + 3 * DAY),
        AuthError::Revoked,
        "revoked issuer",
    )?;
    let lifted = Window::new(T0 + 3 * DAY, T0 + 9 * DAY)?;
    w.trust
        .update(&w.root.revoke(&[], lifted, &mut w.stream)?, T0 + 3 * DAY)?;
    sign_in(&mut w, T0 + 3 * DAY)?;

    let holder_out = Window::new(T0 + 2 * DAY, T0 + 9 * DAY)?;
    let revoked = w
        .issuer
        .revoke(&[w.credential.serial()], holder_out, &mut w.stream)?;
    w.trust.update(&revoked, T0 + 2 * DAY)?;
    refused(
        sign_in(&mut w, T0 + 4 * DAY),
        AuthError::Revoked,
        "revoked holder",
    )
}

/// Source: RFC 9052 §4.4 (the signature covers the protected header and the
/// payload) and RFC 5280 §4.2.1.9 (only a CA certificate issues). Proves: a
/// holder's credential cannot make an issuer, a flipped bit anywhere in a
/// credential or a proof refuses, a proof answers only the challenge it
/// signed, only by the key its credential names, and only in its window.
#[test]
fn sim_a_holder_cannot_issue_and_a_flipped_byte_refuses() -> Outcome {
    let mut w = world(1)?;
    let at = T0 + DAY;
    refused(
        Issuer::new(SigningKey::generate(&mut w.stream)?, &w.credential),
        AuthError::Mismatch("issuer credential"),
        "a holder credential as an issuer",
    )?;
    refused(
        w.trust.admit(&w.credential),
        AuthError::Mismatch("issuer credential"),
        "a holder credential admitted",
    )?;
    let bytes = w.credential.to_bytes();
    for flip_case in 0..FLIPS {
        let bent = flip(&mut w.stream, &bytes)?;
        let verdict = Credential::from_bytes(&bent).and_then(|parsed| w.trust.check(&parsed, at));
        check(verdict.is_err(), || {
            format!("flip {flip_case}: a bent credential checked")
        })?;
    }
    for flip_case in 0..FLIPS {
        let open = challenge(&mut w.stream, "forge", at)?;
        let honest = Proof::create(&w.holder, &w.credential, &open, "forge", at, &mut w.stream)?;
        let bent = flip(&mut w.stream, &honest.to_bytes())?;
        let verdict =
            Proof::from_bytes(&bent).and_then(|parsed| w.trust.sign_in(open, &parsed, at));
        check(verdict.is_err(), || {
            format!("flip {flip_case}: a bent proof signed in")
        })?;
    }

    let first = challenge(&mut w.stream, "forge", at)?;
    let second = challenge(&mut w.stream, "forge", at)?;
    let proof = Proof::create(&w.holder, &w.credential, &first, "forge", at, &mut w.stream)?;
    refused(
        w.trust.sign_in(second, &proof, at),
        AuthError::Mismatch("challenge"),
        "a proof for another challenge",
    )?;
    let other = SigningKey::generate(&mut w.stream)?;
    let third = challenge(&mut w.stream, "forge", at)?;
    refused(
        Proof::create(&other, &w.credential, &third, "forge", at, &mut w.stream),
        AuthError::Mismatch("holder key"),
        "a proof by a key the credential does not name",
    )?;
    let late = challenge(&mut w.stream, "forge", at)?;
    let proof = Proof::create(&w.holder, &w.credential, &late, "forge", at, &mut w.stream)?;
    refused(
        w.trust.sign_in(late, &proof, at + 300),
        AuthError::Window("challenge"),
        "an answer at the window's close",
    )
}

/// Source: RFC 5280 §5.1.2.4-5 (thisUpdate, nextUpdate) and RFC 6960
/// §4.2.2.1 (a responder's time). Proves: a verifier with no admitted issuer
/// or no list refuses, a list from an unadmitted issuer is refused, an older
/// list or a different one of the same instant never replaces the held one,
/// and the same list's bytes load again.
#[test]
fn sim_revocations_fail_closed_and_never_roll_back() -> Outcome {
    let mut w = world(2)?;
    let mut bare = Trust::new(w.root.verifying_key());
    refused(
        bare.check(&w.credential, T0 + DAY),
        AuthError::UnknownIssuer,
        "no admitted issuer",
    )?;
    let newer_window = Window::new(T0 + 2 * DAY, T0 + 9 * DAY)?;
    let newer = w.issuer.revoke(&[[7; 16]], newer_window, &mut w.stream)?;
    refused(
        bare.update(&newer, T0 + 2 * DAY),
        AuthError::UnknownIssuer,
        "a list before admission",
    )?;
    let older_window = Window::new(T0 + DAY, T0 + 9 * DAY)?;
    let older = w.issuer.revoke(&[], older_window, &mut w.stream)?;
    w.trust.update(&newer, T0 + 2 * DAY)?;
    refused(
        w.trust.update(&older, T0 + 2 * DAY),
        AuthError::Rollback,
        "an older list",
    )?;
    let twin = w.issuer.revoke(&[], newer_window, &mut w.stream)?;
    refused(
        w.trust.update(&twin, T0 + 2 * DAY),
        AuthError::Rollback,
        "another list of the same instant",
    )?;
    let again = Revocations::from_bytes(&newer.to_bytes())?;
    check(
        again.names([7; 16]) && again.window() == newer_window,
        || "a list's bytes did not round-trip".to_owned(),
    )?;
    w.trust.update(&again, T0 + 2 * DAY)?;
    bare.admit(w.issuer.credential())?;
    refused(
        bare.check(&w.credential, T0 + DAY),
        AuthError::StaleRevocations,
        "no list held",
    )
}

/// Source: SD-4 (one seed, one trace). Proves: one seed issues the same
/// credential, challenge and proof bytes twice, and each one signs in. The
/// world is built once, as a root signature costs seconds.
#[test]
fn sim_one_seed_replays_one_sign_in() -> Outcome {
    let w = world(3)?;
    let mut runs = Vec::new();
    for _ in 0..2 {
        let mut stream = entropy(ROOT ^ 3, 0);
        let issued = w
            .issuer
            .issue("bob", &w.holder.verifying_key(), year()?, &mut stream)?;
        let open = challenge(&mut stream, "forge", T0 + DAY)?;
        let proof = Proof::create(&w.holder, &issued, &open, "forge", T0 + DAY, &mut stream)?;
        runs.push((issued.to_bytes(), open.to_bytes(), proof.to_bytes()));
        w.trust.sign_in(open, &proof, T0 + DAY)?;
    }
    check(runs.first() == runs.get(1), || {
        "one seed issued two byte forms".to_owned()
    })
}

/// Source: #1270 and its risk reviews. Proves, on the public path: an issuer
/// expired at `now` is retired, its list is ignored rather than failing the
/// load, and its key certified again as a live issuer signs alice's peer in
/// until the root lists the retired serial, which then revokes that key. The
/// full table is driven in `trust::sim_capacity`, which fills it without
/// 1,024 root signatures.
#[test]
fn sim_admit_at_retires_an_expired_issuer_and_keeps_its_key_revocable() -> Outcome {
    let mut w = world(0)?;
    let now = T0 + DAY;
    let key = SigningKey::generate(&mut w.stream)?;
    let public = key.verifying_key();
    let old = Window::new(T0 - 30 * DAY, T0 - DAY)?;
    let retired = w.root.certify("payroll", &public, old, &mut w.stream)?;
    let live = w.root.certify("payroll", &public, year()?, &mut w.stream)?;
    let expired_issuer = Issuer::new(SigningKey::from_bytes(&key.to_bytes())?, &retired)?;
    let week = Window::new(T0, T0 + 7 * DAY)?;
    let stale_list = expired_issuer.revoke(&[], week, &mut w.stream)?;

    let pruned = w.trust.admit_at(&retired, now)?;
    check(pruned == 0, || {
        format!("{pruned} live issuers were retired")
    })?;
    w.trust.update(&stale_list, now)?;
    check(
        w.trust.check(&w.credential, now)?.subject() == "alice",
        || "a retired issuer disturbed another issuer's holder".to_owned(),
    )?;
    let payroll = Issuer::new(key, &live)?;
    let bob = SigningKey::generate(&mut w.stream)?;
    let bobs = payroll.issue("bob", &bob.verifying_key(), year()?, &mut w.stream)?;
    w.trust.admit_at(&live, now)?;
    w.trust
        .update(&payroll.revoke(&[], week, &mut w.stream)?, now)?;
    check(w.trust.check(&bobs, now)?.subject() == "bob", || {
        "the live issuer's holder does not check".to_owned()
    })?;
    let later = Window::new(T0 + 1, T0 + 7 * DAY)?;
    w.trust.update(
        &w.root.revoke(&[retired.serial()], later, &mut w.stream)?,
        now,
    )?;
    refused(
        w.trust.check(&bobs, now),
        AuthError::Revoked,
        "a root list naming the retired serial",
    )
}
