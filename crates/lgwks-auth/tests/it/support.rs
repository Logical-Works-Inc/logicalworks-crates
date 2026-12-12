//! What every suite here shares: the drafts' vectors, a typed test error, and
//! the seed walk every simulation draws from.

use lgwks_auth::{AuthError, Entropy};
use lgwks_std::encoding::base64;
use lgwks_std::json::{self, Value};
use std::fmt;

/// Why a test failed, typed so each refusal keeps its cause.
#[derive(Debug)]
pub(crate) enum TestError {
    /// The crate under test refused.
    Auth(AuthError),
    /// A vector file did not parse.
    Json(json::Error),
    /// A vector field was not base64.
    Base64(base64::DecodeError),
    /// A vector file is missing a field.
    Missing(&'static str),
    /// An expectation did not hold; the text names it and the seed.
    Check(String),
}

impl fmt::Display for TestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Auth(ref error) => write!(f, "lgwks_auth refused: {error}"),
            Self::Json(ref error) => write!(f, "a vector file did not parse: {error}"),
            Self::Base64(ref error) => write!(f, "a vector field was not base64: {error}"),
            Self::Missing(name) => write!(f, "a vector file has no `{name}`"),
            Self::Check(ref what) => f.write_str(what),
        }
    }
}

impl std::error::Error for TestError {}

impl From<AuthError> for TestError {
    fn from(error: AuthError) -> Self {
        Self::Auth(error)
    }
}

impl From<json::Error> for TestError {
    fn from(error: json::Error) -> Self {
        Self::Json(error)
    }
}

impl From<base64::DecodeError> for TestError {
    fn from(error: base64::DecodeError) -> Self {
        Self::Base64(error)
    }
}

/// The result every test returns.
pub(crate) type Outcome = Result<(), TestError>;

/// Fails the test with `what` unless `holds`.
pub(crate) fn check(holds: bool, what: impl FnOnce() -> String) -> Outcome {
    if holds {
        Ok(())
    } else {
        lgwks_std::trace::debug!("check: returns TestError::Check");
        Err(TestError::Check(what()))
    }
}

/// draft-ietf-lamps-pq-composite-kem-23, Appendix G, the Level 5 cases.
pub(crate) const KEM_VECTORS: &str = include_str!("../vectors/composite-kem-23.json");
/// draft-ietf-lamps-pq-composite-sigs-19, Appendix E, the Level 5 cases.
pub(crate) const SIG_VECTORS: &str = include_str!("../vectors/composite-sigs-19.json");

/// One parsed vector file.
pub(crate) fn vectors(text: &str) -> Result<Value, TestError> {
    Ok(json::from_str(text)?)
}

/// The test case named `id` in a parsed vector file.
pub(crate) fn case<'doc>(doc: &'doc Value, id: &str) -> Result<&'doc Value, TestError> {
    let tests = doc.get("tests").ok_or(TestError::Missing("tests"))?;
    let mut index = 0_usize;
    while let Some(test) = tests.get(index) {
        if test.get("tcId").and_then(Value::as_str) == Some(id) {
            return Ok(test);
        }
        index = index.saturating_add(1);
    }
    lgwks_std::trace::debug!("case: returns TestError::Missing");
    Err(TestError::Missing("tcId"))
}

/// The bytes of a base64 field of a vector object.
pub(crate) fn field(value: &Value, name: &'static str) -> Result<Vec<u8>, TestError> {
    let text = value
        .get(name)
        .and_then(Value::as_str)
        .ok_or(TestError::Missing(name))?;
    Ok(base64::decode(text)?)
}

/// The seed walk: case `n` of a suite rooted at `root` gets its own 32-byte
/// seed, so one root reproduces every case and a failing case names its own.
pub(crate) fn seed(root: u64, case: u64) -> [u8; 32] {
    let mut out = [0_u8; 32];
    let mut state = root ^ case.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    for chunk in out.chunks_mut(8) {
        state = splitmix(state);
        chunk.copy_from_slice(&state.to_le_bytes());
    }
    out
}

/// SplitMix64, the standard 64-bit seed expander (Steele, Lea, Flood 2014).
fn splitmix(state: u64) -> u64 {
    let mut z = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// A seeded entropy stream for case `n` of a suite.
pub(crate) fn entropy(root: u64, case: u64) -> Entropy {
    Entropy::insecure_from_seed(seed(root, case))
}

/// `len` bytes drawn from a seeded stream, for messages and tamper positions.
pub(crate) fn draw(entropy: &mut Entropy, len: usize) -> Result<Vec<u8>, TestError> {
    let mut out = vec![0_u8; len];
    entropy.fill(&mut out)?;
    Ok(out)
}

/// A position below `len`, drawn from the stream.
pub(crate) fn below(entropy: &mut Entropy, len: usize) -> Result<usize, TestError> {
    let mut raw = [0_u8; 8];
    entropy.fill(&mut raw)?;
    let wide = u64::from_le_bytes(raw);
    let bound = u64::try_from(len).map_err(|error| TestError::Check(error.to_string()))?;
    let at = wide
        .checked_rem(bound)
        .ok_or_else(|| TestError::Check("a draw below zero".to_owned()))?;
    usize::try_from(at).map_err(|error| TestError::Check(error.to_string()))
}

/// `bytes` with one bit flipped at a drawn position.
pub(crate) fn flip(entropy: &mut Entropy, bytes: &[u8]) -> Result<Vec<u8>, TestError> {
    let mut out = bytes.to_vec();
    let at = below(entropy, out.len())?;
    let bit = below(entropy, 8)?;
    let mask = 1_u8 << u32::try_from(bit).map_err(|error| TestError::Check(error.to_string()))?;
    let byte = out
        .get_mut(at)
        .ok_or_else(|| TestError::Check("a flip past the end".to_owned()))?;
    *byte ^= mask;
    Ok(out)
}
