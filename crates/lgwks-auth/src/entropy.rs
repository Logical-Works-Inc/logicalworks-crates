//! The one entropy stream every key, signature and seal draws from.
//!
//! A SHAKE256 stream (FIPS 202) over a 32-byte seed. In production the seed
//! comes from `lgwks_std::random`, the estate's one OS source
//! (INV-RANDOM-1); in a simulation it comes from the test's seed, so the same
//! seed replays every key and signature byte for byte (SD-4).
//!
//! After every draw the stream squeezes a fresh 32-byte key and restarts from
//! it, so a state read out of memory later cannot be run backwards to the
//! bytes already drawn (backtracking resistance, SP 800-90A section 8.8).

use crate::error::{AuthError, fail};
use core::convert::Infallible;
use lgwks_deps::ml_dsa::common::rand_core::{TryCryptoRng, TryRng};
use lgwks_deps::shake::{ExtendableOutput, Shake256, Shake256Reader, Update, XofReader};
use lgwks_deps::zeroize::Zeroizing;
use std::fmt;

/// Domain separator, so this stream never equals another SHAKE256 use.
const DOMAIN: &[u8] = b"lgwks_auth/entropy/v1\0";

/// Domain separator of the restart after each draw.
const RATCHET: &[u8] = b"lgwks_auth/entropy/ratchet/v1\0";

/// Width of the key each draw restarts the stream from.
const RATCHET_BYTES: usize = 32;

/// A SHAKE256 reader over `domain || key`.
fn sponge(domain: &[u8], key: &[u8]) -> Shake256Reader {
    let mut sponge = Shake256::default();
    sponge.update(domain);
    sponge.update(key);
    sponge.finalize_xof()
}

/// A seeded SHAKE256 stream: the randomness behind every operation.
///
/// ```
/// use lgwks_auth::Entropy;
/// let mut first = Entropy::insecure_from_seed([7; 32]);
/// let mut second = Entropy::insecure_from_seed([7; 32]);
/// let (mut a, mut b) = ([0_u8; 16], [0_u8; 16]);
/// first.fill(&mut a);
/// second.fill(&mut b);
/// assert_eq!(a, b);
/// ```
pub struct Entropy {
    /// The squeezing half of the sponge; its state is the only secret.
    reader: Shake256Reader,
}

impl Entropy {
    /// A stream seeded from the operating system. Draw one per process or
    /// per request; it never repeats.
    ///
    /// # Errors
    ///
    /// [`AuthError::Entropy`] when the operating system refuses.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// let mut entropy = lgwks_auth::Entropy::os()?;
    /// let mut nonce = [0_u8; 12];
    /// entropy.fill(&mut nonce);
    /// # Ok(()) }
    /// ```
    pub fn os() -> Result<Self, AuthError> {
        let seed = lgwks_std::random::bytes::<32>().map_err(|cause| {
            lgwks_std::trace::error!(target: "lgwks_auth", %cause, "entropy source refused");
            fail(AuthError::Entropy)
        })?;
        Ok(Self::insecure_from_seed(seed))
    }

    /// A stream fixed by `seed`, for simulations and test vectors only. The
    /// same seed gives the same bytes, so a key or a sealed message made from
    /// a known seed is known to anyone who has it. Production uses
    /// [`Entropy::os`].
    ///
    /// ```
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([1; 32]);
    /// let mut bytes = [0_u8; 4];
    /// entropy.fill(&mut bytes);
    /// assert_ne!(bytes, [0; 4]);
    /// ```
    #[must_use]
    pub fn insecure_from_seed(seed: [u8; 32]) -> Self {
        Self {
            reader: sponge(DOMAIN, &seed),
        }
    }

    /// Fills `out` with the next bytes of the stream, then restarts the
    /// stream from a fresh key so the bytes drawn cannot be recomputed later.
    ///
    /// ```
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([2; 32]);
    /// let (mut a, mut b) = ([0_u8; 8], [0_u8; 8]);
    /// entropy.fill(&mut a);
    /// entropy.fill(&mut b);
    /// assert_ne!(a, b);
    /// ```
    pub fn fill(&mut self, out: &mut [u8]) {
        self.reader.read(out);
        let mut key = Zeroizing::new([0_u8; RATCHET_BYTES]);
        self.reader.read(key.as_mut_slice());
        self.reader = sponge(RATCHET, key.as_slice());
    }

    /// The next `N` bytes of the stream.
    pub(crate) fn array<const N: usize>(&mut self) -> [u8; N] {
        let mut out = [0_u8; N];
        self.fill(&mut out);
        out
    }
}

impl fmt::Debug for Entropy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Entropy").finish_non_exhaustive()
    }
}

impl TryRng for Entropy {
    type Error = Infallible;

    fn try_next_u32(&mut self) -> Result<u32, Infallible> {
        Ok(u32::from_le_bytes(self.array()))
    }

    fn try_next_u64(&mut self) -> Result<u64, Infallible> {
        Ok(u64::from_le_bytes(self.array()))
    }

    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), Infallible> {
        self.fill(dst);
        Ok(())
    }
}

impl TryCryptoRng for Entropy {}
