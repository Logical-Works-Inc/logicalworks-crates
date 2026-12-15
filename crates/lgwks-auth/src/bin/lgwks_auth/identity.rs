//! The identity commands of `lgwks-auth` (ADR 0102): certify an issuer, issue
//! a credential, revoke, inspect, check, and sign in by challenge and proof.
//!
//! A verifier's trust directory holds `root.public`, every admitted issuer's
//! credential as `*.issuer`, and every revocation list as `*.revocations`.
//! Time is the system clock, in seconds since the Unix epoch.

use super::{CliError, KEY_LIMIT, logged, read_bounded, read_secret, usage, within, write_new};
use lgwks_auth::{
    AuthError, Challenge, Credential, Entropy, Identity, Issuer, Proof, Revocations,
    RootSigningKey, RootVerifyingKey, SigningKey, Trust, VerifyingKey, Window,
};
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// The most bytes a revocation list file may hold.
const LIST_LIMIT: usize = 1_280 * 1024;
/// The most bytes of lists one trust directory may hold in all.
const TRUST_LIST_BYTES: usize = 32 * 1024 * 1024;
/// The most bytes a sign-in proof file may hold.
const PROOF_LIMIT: usize = 80 * 1024;
/// The most bytes a challenge file may hold.
const CHALLENGE_LIMIT: usize = 1_024;
/// The most entries a trust directory may hold.
const TRUST_ENTRIES: usize = 4_096;
/// The longest validity, in days: one hundred years.
const MAX_DAYS: u64 = 36_500;
/// The longest challenge, in seconds: one day.
const MAX_CHALLENGE_SECONDS: u64 = 86_400;
/// Seconds in a day.
const DAY: u64 = 86_400;

/// The system clock in whole seconds since the Unix epoch.
fn now() -> Result<u64, CliError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .map_err(|cause| logged(CliError::Clock(cause)))
}

/// A whole number from an argument, refused outside `1..=max`.
fn count(text: &str, max: u64, what: &str) -> Result<u64, CliError> {
    let value: u64 = text
        .parse()
        .map_err(|cause| logged(CliError::Count(cause)))?;
    (1..=max)
        .contains(&value)
        .then_some(value)
        .ok_or_else(|| usage(what))
}

/// A window from now for `seconds`.
fn from_now(seconds: u64) -> Result<Window, CliError> {
    let start = now()?;
    Ok(Window::new(start, start.saturating_add(seconds))?)
}

/// A window from now for `days` days, refused past a hundred years.
fn days(text: &str) -> Result<Window, CliError> {
    let days = count(text, MAX_DAYS, "DAYS is a whole number from 1 to 36500")?;
    from_now(days.saturating_mul(DAY))
}

/// The 16-byte serials named in hex.
fn serials(words: &[&str]) -> Result<Vec<[u8; 16]>, CliError> {
    words
        .iter()
        .map(|word| {
            let bytes =
                lgwks_std::hex::decode(word).map_err(|cause| logged(CliError::SerialHex(cause)))?;
            <[u8; 16]>::try_from(bytes.as_slice())
                .map_err(|cause| logged(CliError::SerialWidth(cause)))
        })
        .collect()
}

/// What a credential names, one line.
fn describe(credential: &Credential) -> String {
    format!(
        "subject={} issuer={} serial={} not_before={} expires={}",
        credential.subject(),
        credential.issuer(),
        lgwks_std::hex::encode(credential.serial()),
        credential.window().not_before(),
        credential.window().expires(),
    )
}

/// Who a check named, one line of `key=value` fields.
fn named(who: &Identity) -> String {
    format!(
        "subject={} issuer={} issuer_serial={} serial={}",
        who.subject(),
        who.issuer(),
        lgwks_std::hex::encode(who.issuer_serial()),
        lgwks_std::hex::encode(who.serial()),
    )
}

/// A credential file.
fn credential(path: &str) -> Result<Credential, CliError> {
    Ok(Credential::from_bytes(&read_bounded(path, KEY_LIMIT)?)?)
}

/// A trust directory entry's kind, from its extension; `None` for an entry
/// this binary does not read: another extension, or anything but a regular
/// file (a symlink, a FIFO that would block the read, a directory).
fn kind(path: &Path) -> Result<Option<&'static str>, CliError> {
    let wanted = match path.extension().and_then(|ext| ext.to_str()) {
        Some("issuer") => "issuer",
        Some("revocations") => "revocations",
        _ => return Ok(None),
    };
    let meta = fs::symlink_metadata(path).map_err(|cause| super::io_error(path, cause))?;
    if meta.is_file() {
        Ok(Some(wanted))
    } else {
        lgwks_std::trace::warn!(target: "lgwks_auth::cli", path = %path.display(), "skipped: not a regular file");
        Ok(None)
    }
}

/// The verifier a trust directory describes, at `now`: the root key, every
/// issuer credential, then every list oldest first, so a newer one replaces
/// it. At most 4,096 entries and 32 MiB of lists are read.
fn trust(dir: &str, now: u64) -> Result<Trust, CliError> {
    let dir = Path::new(dir);
    let root = RootVerifyingKey::from_bytes(&read_bounded(dir.join("root.public"), KEY_LIMIT)?)?;
    let mut trust = Trust::new(root);
    let mut lists = Vec::new();
    let mut listed = 0_usize;
    let mut pruned = 0_usize;
    let entries = fs::read_dir(dir).map_err(|cause| super::io_error(dir, cause))?;
    for (index, entry) in entries.enumerate() {
        within(
            "the trust directory",
            index.saturating_add(1),
            TRUST_ENTRIES,
        )?;
        let path = entry.map_err(|cause| super::io_error(dir, cause))?.path();
        match kind(&path)? {
            Some("issuer") => {
                // A full table frees the issuers expired by `now`, which no
                // check at `now` accepts, before it admits this one.
                let issuer = Credential::from_bytes(&read_bounded(&path, KEY_LIMIT)?)?;
                pruned = pruned.saturating_add(trust.admit_at(&issuer, now)?);
            }
            Some(_) => {
                let bytes = read_bounded(&path, LIST_LIMIT)?;
                listed = listed.saturating_add(bytes.len());
                within("the trust directory's lists", listed, TRUST_LIST_BYTES)?;
                lists.push(Revocations::from_bytes(&bytes)?);
            }
            None => {}
        }
    }
    lists.sort_by_key(|list| list.window().not_before());
    for list in &lists {
        match trust.update(list, now) {
            // A pruned issuer's own list names no credential this verifier
            // still accepts, so it is skipped rather than failing the run.
            Err(AuthError::UnknownIssuer) if pruned > 0 => {
                lgwks_std::trace::warn!(target: "lgwks_auth::cli", pruned, "skipped: a list from an issuer pruned as expired");
            }
            updated => updated?,
        }
    }
    Ok(trust)
}

/// Runs `words` when it is an identity command; `None` when it is not one.
pub(super) fn run(words: &[&str], entropy: &mut Entropy) -> Result<Option<String>, CliError> {
    let line = match *words {
        ["certify", root, name, public, valid, out] => {
            let root = RootSigningKey::from_bytes(&read_secret(root)?)?;
            let key = VerifyingKey::from_bytes(&read_bounded(public, KEY_LIMIT)?)?;
            let issued = root.certify(name, &key, days(valid)?, entropy)?;
            write_new(out, &issued.to_bytes(), false)?;
            format!("certified into {out}: {}", describe(&issued))
        }
        ["issue", secret, issuer, subject, public, valid, out] => {
            let key = SigningKey::from_bytes(&read_secret(secret)?)?;
            let issuer = Issuer::new(key, &credential(issuer)?)?;
            let holder = VerifyingKey::from_bytes(&read_bounded(public, KEY_LIMIT)?)?;
            let issued = issuer.issue(subject, &holder, days(valid)?, entropy)?;
            write_new(out, &issued.to_bytes(), false)?;
            format!("issued into {out}: {}", describe(&issued))
        }
        ["listed", list, ref asked @ ..] => {
            let list = Revocations::from_bytes(&read_bounded(list, LIST_LIMIT)?)?;
            let window = list.window();
            let named = serials(asked)?
                .into_iter()
                .map(|serial| {
                    let state = if list.names(serial) {
                        "revoked"
                    } else {
                        "absent"
                    };
                    format!(" {}={state}", lgwks_std::hex::encode(serial))
                })
                .collect::<String>();
            let span = format!(
                "not_before={} expires={}",
                window.not_before(),
                window.expires()
            );
            format!("list {span}{named}")
        }
        ["revoke", secret, issuer, valid, out, ref revoked @ ..] => {
            let key = SigningKey::from_bytes(&read_secret(secret)?)?;
            let issuer = Issuer::new(key, &credential(issuer)?)?;
            let list = issuer.revoke(&serials(revoked)?, days(valid)?, entropy)?;
            write_new(out, &list.to_bytes(), false)?;
            format!("revoked {} into {out}", revoked.len())
        }
        ["root-revoke", root, valid, out, ref revoked @ ..] => {
            let root = RootSigningKey::from_bytes(&read_secret(root)?)?;
            let list = root.revoke(&serials(revoked)?, days(valid)?, entropy)?;
            write_new(out, &list.to_bytes(), false)?;
            format!("revoked {} into {out}", revoked.len())
        }
        ["inspect", file] => describe(&credential(file)?),
        ["check", dir, file] => {
            let now = now()?;
            let who = trust(dir, now)?.check(&credential(file)?, now)?;
            format!("valid: {}", named(&who))
        }
        ["challenge", audience, seconds, out] => {
            let span = count(seconds, MAX_CHALLENGE_SECONDS, "SECONDS is 1 to 86400")?;
            let challenge = Challenge::new(audience, from_now(span)?, entropy)?;
            write_new(out, &challenge.to_bytes(), true)?;
            format!("challenge for {audience} into {out}")
        }
        ["prove", secret, held, audience, asked, out] => {
            let key = SigningKey::from_bytes(&read_secret(secret)?)?;
            let challenge = Challenge::from_bytes(&read_bounded(asked, CHALLENGE_LIMIT)?)?;
            let held = credential(held)?;
            let proof = Proof::create(&key, &held, &challenge, audience, now()?, entropy)?;
            write_new(out, &proof.to_bytes(), false)?;
            format!("proved into {out}")
        }
        ["sign-in", dir, asked, answer] => {
            let challenge = Challenge::from_bytes(&read_bounded(asked, CHALLENGE_LIMIT)?)?;
            fs::remove_file(asked).map_err(|cause| super::io_error(Path::new(asked), cause))?;
            let proof = Proof::from_bytes(&read_bounded(answer, PROOF_LIMIT)?)?;
            let now = now()?;
            let who = trust(dir, now)?.sign_in(challenge, &proof, now)?;
            format!("signed in: {}", named(&who))
        }
        _ => return Ok(None),
    };
    Ok(Some(line))
}
