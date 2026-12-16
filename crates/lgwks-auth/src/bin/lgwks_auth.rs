//! `lgwks-auth`: every operation of the crate on files, for an operator or an
//! agent.
//!
//! A key, signature, ciphertext or sealed message is a file of the crate's own
//! bytes, so a file this binary writes is one the library reads. A secret is
//! written once, readable by its owner only on Unix, and never overwritten.
//! Every input is read through a bound. Exit 0 is success; 1 a signature or
//! sealed message that did not verify, or an identity refused: revoked,
//! unknown issuer, stale or rolled-back list, outside its window, or parts
//! that do not match; 2 any other refusal. A message to sign or verify
//! streams through a fixed buffer, so it has no size bound (#1184).

use std::array::TryFromSliceError;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Write};
use std::num::{ParseIntError, TryFromIntError};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::SystemTimeError;
use std::{env, fmt};

/// The identity commands. A crate root resolves `mod` beside itself, and a
/// file beside it in `src/bin` would be a second binary, so the path is named.
#[path = "lgwks_auth/identity.rs"]
mod identity;

use lgwks_auth::{
    AuthError, Ciphertext, DecapsulationKey, EncapsulationKey, Entropy, MAX_ASSOCIATED_DATA,
    MAX_SEALED_PLAINTEXT, Prehash, RootSignature, RootSigningKey, RootVerifyingKey, SharedSecret,
    Signature, SigningKey, VerifyingKey, open, seal,
};
use lgwks_deps::zeroize::Zeroizing;

/// What `lgwks-auth help` prints.
const USAGE: &str = "usage: lgwks-auth [--insecure-seed HEX64] COMMAND
  keygen sign|kem|root STEM               write STEM.secret and STEM.public
  sign SECRET CONTEXT MESSAGE OUT         composite ML-DSA-87 + ECDSA-P384
  verify PUBLIC CONTEXT MESSAGE SIGNATURE exit 0 valid, 1 invalid
  root-sign SECRET CONTEXT MESSAGE OUT    adds SLH-DSA-SHAKE-256s
  root-verify PUBLIC CONTEXT MESSAGE SIGNATURE
  seal PUBLIC AAD INPUT OUT               to a kem key; AAD must match at open
  open SECRET AAD INPUT OUT
  encap PUBLIC CIPHERTEXT SECRET_OUT      composite ML-KEM-1024 + ECDH-P384
  decap SECRET CIPHERTEXT SECRET_OUT
  random COUNT                            COUNT bytes of the entropy stream, hex
identity (ADR 0102); DAYS is how long it stays valid, TRUST a directory of
root.public, *.issuer and *.revocations:
  certify ROOT_SECRET NAME ISSUER_PUBLIC DAYS OUT        root vouches for an issuer
  issue ISSUER_SECRET ISSUER_CRED SUBJECT PUBLIC DAYS OUT issuer vouches for a holder
  revoke ISSUER_SECRET ISSUER_CRED DAYS OUT [SERIAL...]  the issuer's list, DAYS <= 31
  root-revoke ROOT_SECRET DAYS OUT [SERIAL...]           the root's list, DAYS <= 366
  inspect CREDENTIAL                                     what it names, unchecked
  listed LIST [SERIAL...]                                a list's window; each serial revoked or absent
  check TRUST CREDENTIAL                                 exit 0 valid, 1 not
  challenge AUDIENCE SECONDS OUT                         a one-time sign-in challenge
  prove SECRET CREDENTIAL AUDIENCE CHALLENGE OUT         the holder answers it
  sign-in TRUST CHALLENGE PROOF                          spends the challenge; exit 0 or 1
--insecure-seed fixes the signers' draws for a replayable test; it is refused for
every command that makes a key, a secret, a seal, random bytes or an identity.";

/// The bound on a key, signature or ciphertext file; the largest, a root
/// signature, is under 35 KiB.
const KEY_LIMIT: usize = 64 * 1024;

/// What a sealed message adds to its plaintext: a version byte, the KEM
/// ciphertext and the AEAD tag, with room to spare.
const SEAL_OVERHEAD: usize = 4 * 1024;

/// The most bytes `random` prints.
const RANDOM_LIMIT: usize = 1024 * 1024;

/// Why a command refused.
#[derive(Debug)]
enum CliError {
    /// The command line does not name a command this binary runs.
    Usage(String),
    /// A file could not be read or written.
    Io {
        /// The file.
        path: PathBuf,
        /// What the operating system said.
        cause: io::Error,
    },
    /// An input is past its bound.
    TooLarge {
        /// The input.
        what: String,
        /// The bound in bytes.
        limit: usize,
    },
    /// The crate refused.
    Auth(AuthError),
    /// An argument is not UTF-8; the bytes are kept as they came.
    Argument(OsString),
    /// The `--insecure-seed` value is not hex.
    SeedHex(lgwks_std::hex::DecodeError),
    /// The `--insecure-seed` value is not 32 bytes.
    SeedWidth(TryFromSliceError),
    /// The `random` count is not a number.
    Count(ParseIntError),
    /// A bound does not fit a `u64` on this target.
    Width(TryFromIntError),
    /// A serial argument is not hex.
    SerialHex(lgwks_std::hex::DecodeError),
    /// A serial argument is not 16 bytes.
    SerialWidth(TryFromSliceError),
    /// The system clock reads before the Unix epoch.
    Clock(SystemTimeError),
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Usage(ref what) => f.write_str(what),
            Self::Io {
                ref path,
                ref cause,
            } => write!(f, "{}: {cause}", path.display()),
            Self::TooLarge { ref what, limit } => {
                write!(f, "{what} is past its {limit}-byte bound")
            }
            Self::Auth(ref error) => write!(f, "{error}"),
            Self::Argument(ref arg) => write!(f, "argument {arg:?} is not UTF-8"),
            Self::SeedHex(ref cause) => write!(f, "--insecure-seed is not hex: {cause}"),
            Self::SeedWidth(ref cause) => write!(f, "--insecure-seed is not 32 bytes: {cause}"),
            Self::Count(ref cause) => write!(f, "random takes a byte count: {cause}"),
            Self::Width(ref cause) => write!(f, "a bound does not fit u64: {cause}"),
            Self::SerialHex(ref cause) => write!(f, "a serial is not hex: {cause}"),
            Self::SerialWidth(ref cause) => write!(f, "a serial is not 16 bytes: {cause}"),
            Self::Clock(ref cause) => write!(f, "the clock reads before 1970: {cause}"),
        }
    }
}

impl std::error::Error for CliError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match *self {
            Self::Io { ref cause, .. } => Some(cause),
            Self::Auth(ref error) => Some(error),
            Self::SeedHex(ref cause) => Some(cause),
            Self::SeedWidth(ref cause) => Some(cause),
            Self::Count(ref cause) => Some(cause),
            Self::Width(ref cause) => Some(cause),
            Self::SerialHex(ref cause) => Some(cause),
            Self::SerialWidth(ref cause) => Some(cause),
            Self::Clock(ref cause) => Some(cause),
            Self::Usage(_) | Self::TooLarge { .. } | Self::Argument(_) => None,
        }
    }
}

impl From<AuthError> for CliError {
    fn from(error: AuthError) -> Self {
        Self::Auth(error)
    }
}

/// `refusal`, logged where it is made.
fn logged(refusal: CliError) -> CliError {
    lgwks_std::trace::warn!(target: "lgwks_auth::cli", %refusal, "refused");
    refusal
}

/// A usage refusal, logged where it is made.
fn usage(what: &str) -> CliError {
    lgwks_std::trace::warn!(target: "lgwks_auth::cli", what, "usage refused");
    CliError::Usage(what.to_owned())
}

/// An I/O refusal on `path`, logged where it is made.
fn io_error(path: &Path, cause: io::Error) -> CliError {
    lgwks_std::trace::warn!(target: "lgwks_auth::cli", path = %path.display(), %cause, "io refused");
    CliError::Io {
        path: path.to_owned(),
        cause,
    }
}

/// Refuses `what` when `len` is past `limit`.
fn within(what: &str, len: usize, limit: usize) -> Result<(), CliError> {
    if len <= limit {
        Ok(())
    } else {
        lgwks_std::trace::warn!(target: "lgwks_auth::cli", what, limit, "past its bound");
        Err(CliError::TooLarge {
            what: what.to_owned(),
            limit,
        })
    }
}

/// The whole of `path`, refused past `limit` bytes without reading further.
/// The buffer is sized from the file's length before the read, so it does
/// not grow and leave an unwiped copy behind, and it is wiped when dropped.
fn read_bounded(path: impl AsRef<Path>, limit: usize) -> Result<Zeroizing<Vec<u8>>, CliError> {
    let path = path.as_ref();
    let file = File::open(path).map_err(|cause| io_error(path, cause))?;
    let cap =
        u64::try_from(limit.saturating_add(1)).map_err(|cause| logged(CliError::Width(cause)))?;
    let len = file
        .metadata()
        .map_err(|cause| io_error(path, cause))?
        .len()
        .min(cap);
    let room = usize::try_from(len).map_err(|cause| logged(CliError::Width(cause)))?;
    let mut bytes = Zeroizing::new(Vec::with_capacity(room.saturating_add(1)));
    file.take(cap)
        .read_to_end(&mut bytes)
        .map_err(|cause| io_error(path, cause))?;
    within(&path.display().to_string(), bytes.len(), limit)?;
    Ok(bytes)
}

/// The message at `path`, streamed through `io::copy`'s fixed buffer into its
/// SHA-512, so a message of any length signs in fixed memory (#1184).
fn prehash_file(path: &str) -> Result<Prehash, CliError> {
    let path = Path::new(path);
    let mut file = File::open(path).map_err(|cause| io_error(path, cause))?;
    let mut prehash = Prehash::new();
    io::copy(&mut file, &mut prehash).map_err(|cause| io_error(path, cause))?;
    Ok(prehash)
}

/// A secret file's bytes, wiped when dropped.
fn read_secret(path: &str) -> Result<Zeroizing<Vec<u8>>, CliError> {
    read_bounded(path, KEY_LIMIT)
}

/// Owner-only permissions for a secret file.
#[cfg(unix)]
fn restrict(options: &mut OpenOptions) {
    use std::os::unix::fs::OpenOptionsExt as _;
    options.mode(0o600);
}

/// No mode bits to set off Unix; the directory's ACL governs the file.
#[cfg(not(unix))]
fn restrict(_options: &mut OpenOptions) {}

/// A new file at `path`, refused when one exists; owner-only when `secret`.
fn create(path: &Path, secret: bool) -> Result<File, CliError> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    if secret {
        restrict(&mut options);
    }
    options.open(path).map_err(|cause| io_error(path, cause))
}

/// Writes `bytes` to the new file `file` at `path`, syncs it, then syncs its
/// directory: a key or signature whose name never reached the disk is lost to a
/// power loss though its bytes did (POSIX `fsync(2)`, #1141).
fn fill(mut file: File, path: &Path, bytes: &[u8]) -> Result<(), CliError> {
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| lgwks_std::fs::sync_parent(path))
        .map_err(|cause| io_error(path, cause))
}

/// Writes `bytes` to a new file at `path`.
fn write_new(path: &str, bytes: &[u8], secret: bool) -> Result<(), CliError> {
    let path = Path::new(path);
    fill(create(path, secret)?, path, bytes)
}

/// `stem` with `.suffix` appended, keeping any dot already in it.
fn sibling(stem: &str, suffix: &str) -> PathBuf {
    let mut name = OsString::from(stem);
    name.push(suffix);
    PathBuf::from(name)
}

/// A key pair as bytes: the secret, wiped on drop, and the public half.
type Pair = (Zeroizing<Vec<u8>>, Vec<u8>);

/// A fresh key pair of `kind`.
fn generate(kind: &str, entropy: &mut Entropy) -> Result<Pair, CliError> {
    match kind {
        "sign" => {
            let key = SigningKey::generate(entropy)?;
            Ok((key.to_bytes(), key.verifying_key().to_bytes()))
        }
        "kem" => {
            let key = DecapsulationKey::generate(entropy)?;
            Ok((key.to_bytes()?, key.encapsulation_key().to_bytes()))
        }
        "root" => {
            let key = RootSigningKey::generate(entropy)?;
            Ok((key.to_bytes(), key.verifying_key().to_bytes()))
        }
        _ => Err(usage("keygen takes sign, kem or root")),
    }
}

/// Writes a fresh pair to `stem.secret` and `stem.public`. Both files are
/// claimed before either is written, so an existing file leaves no half pair.
fn keygen(kind: &str, stem: &str, entropy: &mut Entropy) -> Result<String, CliError> {
    let (secret, public) = generate(kind, entropy)?;
    let (secret_path, public_path) = (sibling(stem, ".secret"), sibling(stem, ".public"));
    let secret_file = create(&secret_path, true)?;
    let (secret_file, public_file) = match create(&public_path, false) {
        Ok(file) => Ok((secret_file, file)),
        Err(refusal) => {
            drop(secret_file);
            fs::remove_file(&secret_path).map_err(|cause| io_error(&secret_path, cause))?;
            Err(refusal)
        }
    }?;
    fill(secret_file, &secret_path, &secret)?;
    fill(public_file, &public_path, &public)?;
    Ok(format!(
        "wrote {} and {}",
        secret_path.display(),
        public_path.display()
    ))
}

/// The entropy stream and the words after any `--insecure-seed HEX64`.
fn entropy(args: Vec<String>) -> Result<(Entropy, Vec<String>), CliError> {
    if args.first().map(String::as_str) != Some("--insecure-seed") {
        return Ok((Entropy::os()?, args));
    }
    let hex = args
        .get(1)
        .ok_or_else(|| usage("--insecure-seed takes 64 hex digits"))?;
    let bytes = lgwks_std::hex::decode(hex).map_err(|cause| logged(CliError::SeedHex(cause)))?;
    let seed = <[u8; 32]>::try_from(bytes.as_slice())
        .map_err(|cause| logged(CliError::SeedWidth(cause)))?;
    let mut rest = args;
    let rest = rest.split_off(2);
    // A signature stays safe under a known seed (both signers are hedged and
    // bind the nonce to the message); a key, an encapsulation, a seal or a
    // random draw made from one is known to whoever holds the seed.
    let seedable = matches!(
        rest.first().map(String::as_str),
        Some("sign" | "root-sign" | "verify" | "root-verify")
    );
    if seedable {
        Ok((Entropy::insecure_from_seed(seed), rest))
    } else {
        Err(usage(
            "--insecure-seed is refused except for sign, root-sign, verify and root-verify: \
             a key, encapsulation, seal or random draw from a known seed is known",
        ))
    }
}

/// Runs one command line and returns the line it reports.
fn run(args: Vec<String>) -> Result<String, CliError> {
    let (mut entropy, args) = entropy(args)?;
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match *words.as_slice() {
        ["help" | "--help" | "-h"] => Ok(USAGE.to_owned()),
        ["keygen", kind, stem] => keygen(kind, stem, &mut entropy),
        ["sign", secret, context, message, out] => {
            let key = SigningKey::from_bytes(&read_secret(secret)?)?;
            let message = prehash_file(message)?;
            let signature = key.sign_prehash(&message, context.as_bytes(), &mut entropy)?;
            write_new(out, &signature.to_bytes(), false)?;
            Ok(format!("signed into {out}"))
        }
        ["verify", public, context, message, signature] => {
            let key = VerifyingKey::from_bytes(&read_bounded(public, KEY_LIMIT)?)?;
            let signature = Signature::from_bytes(&read_bounded(signature, KEY_LIMIT)?)?;
            let message = prehash_file(message)?;
            key.verify_prehash(&message, context.as_bytes(), &signature)?;
            Ok("valid".to_owned())
        }
        ["root-sign", secret, context, message, out] => {
            let key = RootSigningKey::from_bytes(&read_secret(secret)?)?;
            let message = prehash_file(message)?;
            let signature = key.sign_prehash(&message, context.as_bytes(), &mut entropy)?;
            write_new(out, &signature.to_bytes(), false)?;
            Ok(format!("root-signed into {out}"))
        }
        ["root-verify", public, context, message, signature] => {
            let key = RootVerifyingKey::from_bytes(&read_bounded(public, KEY_LIMIT)?)?;
            let signature = RootSignature::from_bytes(&read_bounded(signature, KEY_LIMIT)?)?;
            let message = prehash_file(message)?;
            key.verify_prehash(&message, context.as_bytes(), &signature)?;
            Ok("valid".to_owned())
        }
        ["seal", public, aad, input, out] => {
            within("the AAD argument", aad.len(), MAX_ASSOCIATED_DATA)?;
            let key = EncapsulationKey::from_bytes(&read_bounded(public, KEY_LIMIT)?)?;
            let plaintext = read_bounded(input, MAX_SEALED_PLAINTEXT)?;
            let sealed = seal(&key, &plaintext, aad.as_bytes(), &mut entropy)?;
            write_new(out, &sealed, false)?;
            Ok(format!("sealed into {out}"))
        }
        ["open", secret, aad, input, out] => {
            within("the AAD argument", aad.len(), MAX_ASSOCIATED_DATA)?;
            let key = DecapsulationKey::from_bytes(&read_secret(secret)?)?;
            let limit = MAX_SEALED_PLAINTEXT.saturating_add(SEAL_OVERHEAD);
            let plaintext =
                Zeroizing::new(open(&key, &read_bounded(input, limit)?, aad.as_bytes())?);
            write_new(out, &plaintext, true)?;
            Ok(format!("opened into {out}"))
        }
        ["encap", public, ciphertext_out, secret_out] => {
            let key = EncapsulationKey::from_bytes(&read_bounded(public, KEY_LIMIT)?)?;
            let (ciphertext, shared) = key.encapsulate(&mut entropy)?;
            write_new(ciphertext_out, &ciphertext.to_bytes(), false)?;
            write_new(secret_out, SharedSecret::as_bytes(&shared), true)?;
            Ok(format!("encapsulated into {ciphertext_out}"))
        }
        ["decap", secret, ciphertext, secret_out] => {
            let key = DecapsulationKey::from_bytes(&read_secret(secret)?)?;
            let ciphertext = Ciphertext::from_bytes(&read_bounded(ciphertext, KEY_LIMIT)?)?;
            let shared = key.decapsulate(&ciphertext)?;
            write_new(secret_out, SharedSecret::as_bytes(&shared), true)?;
            Ok(format!("decapsulated into {secret_out}"))
        }
        ["random", count] => {
            let count: usize = count
                .parse()
                .map_err(|cause| logged(CliError::Count(cause)))?;
            within("the random count", count, RANDOM_LIMIT)?;
            let mut bytes = Zeroizing::new(Vec::with_capacity(count));
            bytes.resize(count, 0_u8);
            entropy.fill(&mut bytes)?;
            Ok(lgwks_std::hex::encode(&*bytes))
        }
        _ => identity::run(&words, &mut entropy)?.ok_or_else(|| usage(USAGE)),
    }
}

/// The exit code a refusal ends with: 1 when a signature, credential or
/// sign-in did not check out, 2 for anything else.
fn code(refusal: &CliError) -> ExitCode {
    match *refusal {
        CliError::Auth(
            AuthError::Verification
            | AuthError::Revoked
            | AuthError::UnknownIssuer
            | AuthError::StaleRevocations
            | AuthError::Window(_)
            | AuthError::Mismatch(_),
        ) => ExitCode::from(1),
        CliError::Usage(_)
        | CliError::Io { .. }
        | CliError::TooLarge { .. }
        | CliError::Auth(_)
        | CliError::Argument(_)
        | CliError::SeedHex(_)
        | CliError::SeedWidth(_)
        | CliError::Count(_)
        | CliError::Width(_)
        | CliError::SerialHex(_)
        | CliError::SerialWidth(_)
        | CliError::Clock(_) => ExitCode::from(2),
    }
}

/// Writes `line` to the locked `stream`; `true` when it was written.
fn report(stream: &mut impl Write, line: &str) -> bool {
    match writeln!(stream, "{line}") {
        Ok(()) => true,
        Err(cause) => {
            lgwks_std::trace::error!(target: "lgwks_auth::cli", %cause, "report not written");
            false
        }
    }
}

fn main() -> ExitCode {
    let args: Result<Vec<String>, CliError> = env::args_os()
        .skip(1)
        .map(|arg| {
            arg.into_string()
                .map_err(|arg| logged(CliError::Argument(arg)))
        })
        .collect();
    match args.and_then(run) {
        Ok(line) => {
            let mut out = io::stdout().lock();
            if report(&mut out, &line) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(2)
            }
        }
        Err(refusal) => {
            let mut err = io::stderr().lock();
            report(&mut err, &format!("lgwks-auth: {refusal}"));
            code(&refusal)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::report;
    use std::io;

    /// A stream whose every write fails, as a closed pipe's does.
    struct Closed;

    impl io::Write for Closed {
        fn write(&mut self, _bytes: &[u8]) -> io::Result<usize> {
            Err(io::Error::from(io::ErrorKind::BrokenPipe))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Source: SIGPIPE and EPIPE on a closed pipe (POSIX `write`). Proves: a
    /// report that could not be written is a failure, so `main` exits 2 rather
    /// than claiming success with nothing printed.
    #[test]
    fn a_report_to_a_closed_stream_is_a_failure() {
        assert!(!report(&mut Closed, "valid"));
        assert!(report(&mut Vec::new(), "valid"));
    }
}
