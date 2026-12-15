//! The shipped `lgwks-auth` binary, driven as an operator drives it (ADR 0099,
//! SD-10). Messages and tamper positions come from the seed walk, and the
//! signers take `--insecure-seed`, so a failing case names its seed and a
//! signature replays byte for byte. Keys, seals and encapsulations draw from
//! the OS, as the binary refuses a seed for them. The library reads every
//! file the binary writes, so the file format is the crate's own bytes.

use crate::support::{Outcome, TestError, check, draw, entropy, flip, seed};
use lgwks_auth::{Signature, VerifyingKey};
use lgwks_std::process::Command;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The suite's seed root.
const ROOT: u64 = 0x11_C1;

/// What one run of the binary ended with.
pub(crate) struct Ran {
    /// The exit code; `None` when a signal ended it.
    pub(crate) code: Option<i32>,
    /// What it wrote to stdout.
    pub(crate) out: String,
    /// What it wrote to stderr: a refusal names its cause there.
    pub(crate) err: String,
}

/// An I/O failure in the harness, named by what it touched.
pub(crate) fn harness(what: &str, cause: &io::Error) -> TestError {
    TestError::Check(format!("{what}: {cause}"))
}

/// An empty directory for one case, under cargo's per-target scratch root.
pub(crate) fn scratch(name: &str) -> Result<PathBuf, TestError> {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("lgwks-auth-cli")
        .join(name);
    match fs::remove_dir_all(&dir) {
        Err(cause) if cause.kind() != io::ErrorKind::NotFound => {
            Err(harness("clearing the scratch directory", &cause))
        }
        _ => Ok(()),
    }?;
    fs::create_dir_all(&dir).map_err(|cause| harness("making the scratch directory", &cause))?;
    Ok(dir)
}

/// Runs the binary in `dir` with `args`, after `--insecure-seed` from case
/// `seeded` when one is given.
pub(crate) fn run(seeded: Option<u64>, dir: &Path, args: &[&str]) -> Result<Ran, TestError> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lgwks-auth"));
    if let Some(case) = seeded {
        command
            .arg("--insecure-seed")
            .arg(lgwks_std::hex::encode(seed(ROOT, case)));
    }
    let output = command
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|cause| harness("starting lgwks-auth", &cause))?;
    Ok(Ran {
        code: output.status.code(),
        out: String::from_utf8_lossy(&output.stdout).into_owned(),
        err: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

/// Fails unless the run ended with `code`.
pub(crate) fn ended(ran: &Ran, code: i32, what: &str) -> Outcome {
    check(ran.code == Some(code), || {
        format!("{what}: exit {:?}, wanted {code}", ran.code)
    })
}

/// The bytes of `name` in `dir`.
pub(crate) fn bytes(dir: &Path, name: &str) -> Result<Vec<u8>, TestError> {
    fs::read(dir.join(name)).map_err(|cause| harness(name, &cause))
}

/// Writes `data` to `name` in `dir`.
fn put(dir: &Path, name: &str, data: &[u8]) -> Outcome {
    fs::write(dir.join(name), data).map_err(|cause| harness(name, &cause))
}

/// Source: draft-ietf-lamps-pq-composite-sigs-19 §4 (a signature binds the
/// message and context) and SD-10. Proves: the binary's signature verifies in
/// the binary and in the library, one flipped message bit or another context
/// exits 1, never 0, and one seed signs the same bytes twice.
#[test]
fn sim_cli_signs_verifies_and_refuses_tampering() -> Outcome {
    for case in 0..4 {
        let dir = scratch(&format!("sign-{case}"))?;
        let mut stream = entropy(ROOT ^ 1, case);
        let message = draw(&mut stream, 64)?;
        put(&dir, "message", &message)?;
        ended(&run(None, &dir, &["keygen", "sign", "alice"])?, 0, "keygen")?;
        let sign = ["sign", "alice.secret", "ctx", "message"];
        ended(
            &run(Some(case), &dir, &[&sign[..], &["sig"]].concat())?,
            0,
            "sign",
        )?;
        ended(
            &run(Some(case), &dir, &[&sign[..], &["again"]].concat())?,
            0,
            "re-sign",
        )?;
        check(bytes(&dir, "sig")? == bytes(&dir, "again")?, || {
            format!("case {case}: one seed signed two byte forms")
        })?;
        let valid = run(
            None,
            &dir,
            &["verify", "alice.public", "ctx", "message", "sig"],
        )?;
        ended(&valid, 0, "verify")?;
        check(valid.out.trim() == "valid", || {
            format!("case {case}: {:?}", valid.out)
        })?;
        let key = VerifyingKey::from_bytes(&bytes(&dir, "alice.public")?)?;
        key.verify(
            &message,
            b"ctx",
            &Signature::from_bytes(&bytes(&dir, "sig")?)?,
        )?;
        put(&dir, "tampered", &flip(&mut stream, &message)?)?;
        let tampered = run(
            None,
            &dir,
            &["verify", "alice.public", "ctx", "tampered", "sig"],
        )?;
        ended(&tampered, 1, "tampered message")?;
        let elsewhere = run(
            None,
            &dir,
            &["verify", "alice.public", "other", "message", "sig"],
        )?;
        ended(&elsewhere, 1, "another context")?;
        owner_only(&dir, &["alice.secret"])?;
        shareable(&dir, &["alice.public", "sig"])?;
    }
    Ok(())
}

/// Source: #1184 (larry held a 207 MB report whole to verify it) and
/// draft-ietf-lamps-pq-composite-sigs-19 §2.2 (only `SHA-512(M)` is signed).
/// Proves: the binary signs and verifies a message one byte past the 16 MiB
/// bound it used to read whole, by streaming it, and its signature is byte for
/// byte the library's whole-message signature under the same seed.
#[test]
fn sim_cli_streams_a_message_past_the_old_bound_and_signs_as_the_library() -> Outcome {
    let dir = scratch("stream")?;
    let mut stream = entropy(ROOT ^ 4, 0);
    let head = draw(&mut stream, 4_096)?;
    let mut message = Vec::with_capacity(lgwks_auth::MAX_SEALED_PLAINTEXT + 1);
    while message.len() <= lgwks_auth::MAX_SEALED_PLAINTEXT {
        message.extend_from_slice(&head);
    }
    message.truncate(lgwks_auth::MAX_SEALED_PLAINTEXT + 1);
    put(&dir, "big", &message)?;
    ended(&run(None, &dir, &["keygen", "sign", "big"])?, 0, "keygen")?;
    let signed = run(Some(7), &dir, &["sign", "big.secret", "ctx", "big", "sig"])?;
    ended(&signed, 0, "sign past the old bound")?;
    let valid = run(None, &dir, &["verify", "big.public", "ctx", "big", "sig"])?;
    ended(&valid, 0, "verify past the old bound")?;
    let key = lgwks_auth::SigningKey::from_bytes(&bytes(&dir, "big.secret")?)?;
    let library = key.sign(
        &message,
        b"ctx",
        &mut lgwks_auth::Entropy::insecure_from_seed(seed(ROOT, 7)),
    )?;
    check(bytes(&dir, "sig")? == library.to_bytes(), || {
        "the streamed CLI signature is not the library's whole-message signature".to_owned()
    })?;
    put(&dir, "bent", &flip(&mut stream, &message)?)?;
    ended(
        &run(None, &dir, &["verify", "big.public", "ctx", "bent", "sig"])?,
        1,
        "a flipped bit past the old bound",
    )
}

/// Source: draft-ietf-lamps-pq-composite-kem-23 §3 and NIST SP 800-38D (the AAD
/// is authenticated). Proves: what the binary seals it opens, the wrong AAD
/// exits 1 and writes nothing, both halves of an encapsulation agree, and
/// every secret file is owner-only on Unix.
#[test]
fn sim_cli_seals_opens_and_agrees() -> Outcome {
    for case in 0..4 {
        let dir = scratch(&format!("seal-{case}"))?;
        let plaintext = draw(&mut entropy(ROOT ^ 2, case), 300)?;
        put(&dir, "plain", &plaintext)?;
        ended(&run(None, &dir, &["keygen", "kem", "bob"])?, 0, "keygen")?;
        ended(
            &run(None, &dir, &["seal", "bob.public", "inv 7", "plain", "box"])?,
            0,
            "seal",
        )?;
        ended(
            &run(None, &dir, &["open", "bob.secret", "inv 7", "box", "back"])?,
            0,
            "open",
        )?;
        check(bytes(&dir, "back")? == plaintext, || {
            format!("case {case}: opened bytes differ")
        })?;
        ended(
            &run(None, &dir, &["open", "bob.secret", "inv 8", "box", "no"])?,
            1,
            "wrong aad",
        )?;
        check(!dir.join("no").exists(), || {
            format!("case {case}: a refused open wrote")
        })?;
        ended(
            &run(None, &dir, &["encap", "bob.public", "ct", "ss.a"])?,
            0,
            "encap",
        )?;
        ended(
            &run(None, &dir, &["decap", "bob.secret", "ct", "ss.b"])?,
            0,
            "decap",
        )?;
        check(bytes(&dir, "ss.a")? == bytes(&dir, "ss.b")?, || {
            format!("case {case}: secrets differ")
        })?;
        owner_only(&dir, &["bob.secret", "back", "ss.a", "ss.b"])?;
        shareable(&dir, &["bob.public", "box", "ct"])?;
    }
    Ok(())
}

/// The permission bits of `name` in `dir`.
#[cfg(unix)]
fn mode(dir: &Path, name: &str) -> Result<u32, TestError> {
    use std::os::unix::fs::PermissionsExt as _;
    Ok(fs::metadata(dir.join(name))
        .map_err(|cause| harness(name, &cause))?
        .permissions()
        .mode()
        & 0o777)
}

/// Fails unless each named file has the mode any new file gets under this
/// process's umask: a public key or ciphertext is meant to be handed out.
#[cfg(unix)]
fn shareable(dir: &Path, names: &[&str]) -> Outcome {
    put(dir, "umask-probe", b"")?;
    let usual = mode(dir, "umask-probe")?;
    for name in names {
        let found = mode(dir, name)?;
        check(found == usual, || {
            format!("{name} has mode {found:o}, not {usual:o}")
        })?;
    }
    Ok(())
}

/// No mode bits to check off Unix.
#[cfg(not(unix))]
fn shareable(_dir: &Path, _names: &[&str]) -> Outcome {
    Ok(())
}

/// Fails unless each named file is mode 0600.
#[cfg(unix)]
fn owner_only(dir: &Path, names: &[&str]) -> Outcome {
    for name in names {
        let mode = mode(dir, name)?;
        check(mode & 0o777 == 0o600, || {
            format!("{name} has mode {mode:o}")
        })?;
    }
    Ok(())
}

/// No mode bits to check off Unix.
#[cfg(not(unix))]
fn owner_only(_dir: &Path, _names: &[&str]) -> Outcome {
    Ok(())
}

/// Source: the 2026-12-03 adversarial review (a known seed on `seal` reuses
/// an AES-GCM nonce and on `keygen` publishes the key) and CWE-73 (a key file
/// overwritten by a later run). Proves: a seed is refused for keygen, seal,
/// encap and random; two keygens give two keys; an existing stem is refused
/// with exit 2 and its secret is unchanged; `random` draws fresh bytes.
#[test]
fn cli_refuses_a_seed_for_secrets_and_never_overwrites() -> Outcome {
    let dir = scratch("refusals")?;
    ended(
        &run(None, &dir, &["keygen", "kem", "a"])?,
        0,
        "first keygen",
    )?;
    ended(
        &run(None, &dir, &["keygen", "kem", "b"])?,
        0,
        "second keygen",
    )?;
    check(bytes(&dir, "a.public")? != bytes(&dir, "b.public")?, || {
        "two keygens gave one key".to_owned()
    })?;
    put(&dir, "plain", b"payroll")?;
    for args in [
        &["keygen", "sign", "c"][..],
        &["seal", "a.public", "x", "plain", "box"],
        &["encap", "a.public", "ct", "ss"],
        &["random", "32"],
    ] {
        ended(
            &run(Some(9), &dir, args)?,
            2,
            &format!("seeded {}", args.join(" ")),
        )?;
    }
    check(
        !dir.join("box").exists() && !dir.join("c.secret").exists(),
        || "a refused seeded run wrote".to_owned(),
    )?;
    let secret = bytes(&dir, "a.secret")?;
    ended(&run(None, &dir, &["keygen", "kem", "a"])?, 2, "overwrite")?;
    check(bytes(&dir, "a.secret")? == secret, || {
        "the secret changed".to_owned()
    })?;
    let first = run(None, &dir, &["random", "32"])?;
    ended(&first, 0, "random")?;
    check(first.out.trim().len() == 64, || {
        format!("random printed {:?}", first.out)
    })?;
    check(run(None, &dir, &["random", "32"])?.out != first.out, || {
        "random repeated".to_owned()
    })?;
    let most = run(None, &dir, &["random", "1048576"])?;
    ended(&most, 0, "random at its bound")?;
    check(most.out.trim().len() == 2 * 1_048_576, || {
        "random at its bound printed short".to_owned()
    })?;
    ended(
        &run(None, &dir, &["random", "1048577"])?,
        2,
        "random past its bound",
    )?;
    ended(
        &run(None, &dir, &["keygen", "dsa", "d"])?,
        2,
        "unknown kind",
    )
}

/// Source: ADR 0098 (a root signature adds SLH-DSA-SHAKE-256s). Proves: the
/// binary's root signature verifies, and a flipped message bit exits 1.
#[test]
fn cli_root_signs_and_refuses_tampering() -> Outcome {
    let dir = scratch("root")?;
    let mut stream = entropy(ROOT ^ 3, 0);
    let message = draw(&mut stream, 48)?;
    put(&dir, "message", &message)?;
    put(&dir, "tampered", &flip(&mut stream, &message)?)?;
    ended(&run(None, &dir, &["keygen", "root", "ca"])?, 0, "keygen")?;
    let sign = ["root-sign", "ca.secret", "", "message", "sig"];
    ended(&run(Some(0), &dir, &sign)?, 0, "root-sign")?;
    let verify = ["root-verify", "ca.public", "", "message", "sig"];
    ended(&run(None, &dir, &verify)?, 0, "root-verify")?;
    let tampered = ["root-verify", "ca.public", "", "tampered", "sig"];
    ended(&run(None, &dir, &tampered)?, 1, "tampered")
}
