//! The identity journey through the shipped `lgwks-auth` binary (ADR 0102,
//! SD-10): a root certifies an issuer, the issuer issues alice a credential,
//! a verifier checks it and signs alice in, then the issuer revokes her and
//! the same journey refuses. Keys and serials draw from the OS, as the binary
//! refuses a seed for anything that names an identity.

use crate::sim_cli::{Ran, bytes, ended, harness, run, scratch};
use crate::support::{Outcome, TestError, check};
use lgwks_auth::{Credential, Proof};
use std::fs;
use std::path::Path;

/// Runs one command line, split on spaces, and fails unless it exits `code`.
fn step(dir: &Path, line: &str, code: i32) -> Result<Ran, TestError> {
    let args: Vec<&str> = line.split_whitespace().collect();
    let ran = run(None, dir, &args)?;
    ended(&ran, code, line)?;
    Ok(ran)
}

/// Fails unless `ran` printed `wanted` as its one line.
fn printed(ran: &Ran, wanted: &str) -> Outcome {
    check(ran.out.trim() == wanted, || {
        format!("printed {:?}, wanted {wanted:?}", ran.out)
    })
}

/// The operator's setup: three key pairs, the root certifies billing,
/// billing issues alice, and the trust directory gets the root key, the
/// issuer credential and both signers' lists.
fn establish(dir: &Path) -> Outcome {
    fs::create_dir(dir.join("trust")).map_err(|cause| harness("trust", &cause))?;
    for kind_stem in ["root root", "sign billing", "sign alice"] {
        step(dir, &format!("keygen {kind_stem}"), 0)?;
    }
    step(
        dir,
        "certify root.secret billing billing.public 365 billing.issuer",
        0,
    )?;
    let issued = step(
        dir,
        "issue billing.secret billing.issuer alice alice.public 30 alice.cred",
        0,
    )?;
    check(issued.out.contains("subject=alice issuer=billing"), || {
        format!("issue printed {:?}", issued.out)
    })?;
    for name in ["root.public", "billing.issuer"] {
        fs::copy(dir.join(name), dir.join("trust").join(name))
            .map_err(|cause| harness(name, &cause))?;
    }
    step(dir, "root-revoke root.secret 7 trust/root.revocations", 0)?;
    step(
        dir,
        "revoke billing.secret billing.issuer 7 trust/billing.revocations",
        0,
    )?;
    Ok(())
}

/// Whether `name` in `dir` is readable by its owner alone (mode `0o600`).
#[cfg(unix)]
fn owner_only(dir: &Path, name: &str) -> Result<bool, TestError> {
    use std::os::unix::fs::PermissionsExt as _;
    let meta = fs::metadata(dir.join(name)).map_err(|cause| harness(name, &cause))?;
    Ok(meta.permissions().mode() & 0o077 == 0)
}

/// Source: ADR 0099 (a secret is written owner-only), ADR 0102. Proves: a
/// list and a proof are written for others to read, as they are published,
/// and a challenge is written owner-only, as its nonce is the verifier's.
#[cfg(unix)]
fn published_and_private(dir: &Path) -> Outcome {
    for public in [
        "trust/root.revocations",
        "trust/billing.revocations",
        "proof",
    ] {
        check(!owner_only(dir, public)?, || {
            format!("{public} is owner-only")
        })?;
    }
    check(owner_only(dir, "asked")?, || {
        "the challenge is readable by others".to_owned()
    })
}

/// File modes are a Unix notion; elsewhere the journey checks none.
#[cfg(not(unix))]
fn published_and_private(_dir: &Path) -> Outcome {
    Ok(())
}

/// Source: RFC 5280 §6 (path validation from a trust anchor), RFC 8392 and
/// RFC 9052 (the envelope the library reads), ADR 0102. Proves: the journey
/// an operator runs signs alice in exactly once per challenge, a wrong
/// audience or a revoked credential exits 1, a seed is refused, and every
/// file the binary writes is one the library reads.
#[test]
fn sim_cli_identity_certifies_issues_signs_in_and_revokes() -> Outcome {
    let dir = scratch("identity")?;
    establish(&dir)?;
    let credential = Credential::from_bytes(&bytes(&dir, "alice.cred")?)?;
    let serial = lgwks_std::hex::encode(credential.serial());
    let issuer = Credential::from_bytes(&bytes(&dir, "billing.issuer")?)?;
    let named = format!(
        "subject=alice issuer=billing issuer_serial={} serial={serial}",
        lgwks_std::hex::encode(issuer.serial())
    );
    fs::create_dir(dir.join("trust/odd.revocations"))
        .map_err(|cause| harness("a directory posing as a list", &cause))?;
    let valid = step(&dir, "check trust alice.cred", 0)?;
    printed(&valid, &format!("valid: {named}"))?;
    step(&dir, "challenge forge 300 asked", 0)?;
    step(&dir, "prove alice.secret alice.cred mail asked wrong", 1)?;
    step(&dir, "prove alice.secret alice.cred forge asked proof", 0)?;
    Proof::from_bytes(&bytes(&dir, "proof")?)?;
    published_and_private(&dir)?;
    let signed = step(&dir, "sign-in trust asked proof", 0)?;
    printed(&signed, &format!("signed in: {named}"))?;
    step(&dir, "sign-in trust asked proof", 2)?;
    step(&dir, "revoke billing.secret billing.issuer 32 long", 1)?;
    let reserved = [
        "sign",
        "alice.secret",
        "lgwks-auth sign-in v1",
        "alice.cred",
        "sig",
    ];
    ended(
        &run(None, &dir, &reserved)?,
        2,
        "a sign under a reserved context",
    )?;
    let inspected = step(&dir, "inspect alice.cred", 0)?;
    check(inspected.out.contains(&format!("serial={serial}")), || {
        format!("inspect printed {:?}", inspected.out)
    })?;
    fs::remove_file(dir.join("trust/billing.revocations"))
        .map_err(|cause| harness("the old list", &cause))?;
    let revoke =
        format!("revoke billing.secret billing.issuer 7 trust/billing.revocations {serial}");
    step(&dir, &revoke, 0)?;
    let other = "00".repeat(16);
    let listed = step(
        &dir,
        &format!("listed trust/billing.revocations {serial} {other}"),
        0,
    )?;
    check(
        listed
            .out
            .contains(&format!(" {serial}=revoked {other}=absent")),
        || format!("listed printed {:?}", listed.out),
    )?;
    step(&dir, "check trust alice.cred", 1)?;
    step(&dir, "challenge forge 300 again", 0)?;
    step(&dir, "prove alice.secret alice.cred forge again late", 0)?;
    step(&dir, "sign-in trust again late", 1)?;

    let seeded = run(
        Some(1),
        &dir,
        &["certify", "root.secret", "x", "alice.public", "1", "y"],
    )?;
    ended(&seeded, 2, "a seeded certify")
}

/// Writes `bytes` to `name` under `dir`.
fn put(dir: &Path, name: &str, bytes: &[u8]) -> Outcome {
    fs::write(dir.join(name), bytes).map_err(|cause| harness(name, &cause))
}

/// Source: #1270's risk review (the binary must admit through `admit_at`, or
/// a trust directory at 1,024 issuers fails by read order). Proves: an issuer
/// already expired at `now` is retired as the binary loads it, so `check`
/// names an unknown issuer; an issuer admitted by `admit` would refuse on
/// its window instead. Three signatures, so the wiring is proven below the
/// bound that `trust/sim_capacity.rs` proves at it.
#[test]
fn sim_cli_check_retires_an_issuer_expired_before_now() -> Outcome {
    let dir = scratch("expired-issuer")?;
    fs::create_dir(dir.join("trust")).map_err(|cause| harness("trust", &cause))?;
    let mut draws = lgwks_auth::Entropy::insecure_from_seed([0x51; 32]);
    let root = lgwks_auth::RootSigningKey::generate(&mut draws)?;
    let key = lgwks_auth::SigningKey::generate(&mut draws)?;
    let holder = lgwks_auth::SigningKey::generate(&mut draws)?;
    let old = lgwks_auth::Window::new(1_000_000_000, 1_000_086_400)?;
    let certified = root.certify("archive", &key.verifying_key(), old, &mut draws)?;
    let issuer = lgwks_auth::Issuer::new(key, &certified)?;
    let held = issuer.issue("alice", &holder.verifying_key(), old, &mut draws)?;
    put(&dir, "trust/root.public", &root.verifying_key().to_bytes())?;
    put(&dir, "trust/archive.issuer", &certified.to_bytes())?;
    put(&dir, "alice.cred", &held.to_bytes())?;
    let refused = step(&dir, "check trust alice.cred", 1)?;
    check(refused.err.contains("the issuer is not admitted"), || {
        format!("check refused with {:?}", refused.err)
    })
}
