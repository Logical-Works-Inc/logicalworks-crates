//! The one entropy source every key, signature, seal and public draw takes.
//!
//! In production every operation, and every [`Entropy::fill`], starts from 32
//! fresh bytes of the operating system's generator, read through
//! `lgwks_std::random`, the estate's one OS source (INV-RANDOM-1). The kernel
//! mixes the hardware sources (RDSEED, interrupt timing, jitter) and reseeds
//! itself, so no state of ours lives from one operation to the next and a
//! forked process has nothing to replay (ADR 0100). A restored VM snapshot is
//! covered only where the kernel reseeds on a clone: Linux with a `vmgenid`
//! device, once its notification lands. macOS and other targets do not reseed.
//!
//! Inside one operation those bytes key a SHAKE256 stream (FIPS 202), and each
//! draw ratchets it to a fresh 32-byte key. A VM snapshot taken inside one
//! operation still restores two copies of that operation's stream. A simulation
//! seeds the stream once and never refreshes it, so the same seed replays every
//! key and signature byte for byte (SD-4).

use crate::error::{AuthError, fail};
use core::convert::Infallible;
use lgwks_deps::ml_dsa::common::rand_core::{TryCryptoRng, TryRng};
use lgwks_deps::shake::{ExtendableOutput, Shake256, Shake256Reader, Update, XofReader};
use lgwks_deps::zeroize::Zeroizing;
use std::fmt;

#[cfg(test)]
mod sim_fork;

/// Domain separator, so this stream never equals another SHAKE256 use.
const DOMAIN: &[u8] = b"lgwks_auth/entropy/v1\0";

/// Domain separator of the restart after each draw.
const RATCHET: &[u8] = b"lgwks_auth/entropy/ratchet/v1\0";

/// Domain separator of the restart from fresh OS bytes at each operation.
const FRESH: &[u8] = b"lgwks_auth/entropy/fresh/v1\0";

/// Width of the key each draw restarts the stream from.
const RATCHET_BYTES: usize = 32;

/// Where a stream's keys come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    /// The operating system, read again at the start of every operation.
    Os,
    /// A test's seed, read once, so a simulation replays.
    Seeded,
}

/// A SHAKE256 reader over `domain || key`.
fn sponge(domain: &[u8], key: &[u8]) -> Shake256Reader {
    let mut sponge = Shake256::default();
    sponge.update(domain);
    sponge.update(key);
    sponge.finalize_xof()
}

/// 32 fresh bytes of the OS generator, written in place into a buffer that
/// wipes itself, or [`AuthError::Entropy`].
fn os_key() -> Result<Zeroizing<[u8; RATCHET_BYTES]>, AuthError> {
    let mut key = Zeroizing::new([0_u8; RATCHET_BYTES]);
    lgwks_std::random::fill_bytes(key.as_mut_slice()).map_err(|cause| {
        lgwks_std::trace::error!(target: "lgwks_auth", %cause, "entropy source refused");
        fail(AuthError::Entropy)
    })?;
    Ok(key)
}

/// The randomness behind every operation: fresh OS bytes in production, a
/// fixed seed in a simulation. It is not a `rand_core` generator: every draw
/// goes through [`Entropy::fill`] or an operation, and each starts fresh.
///
/// ```
/// # fn main() -> Result<(), lgwks_auth::AuthError> {
/// use lgwks_auth::Entropy;
/// let mut first = Entropy::insecure_from_seed([7; 32]);
/// let mut second = Entropy::insecure_from_seed([7; 32]);
/// let (mut a, mut b) = ([0_u8; 16], [0_u8; 16]);
/// first.fill(&mut a)?;
/// second.fill(&mut b)?;
/// assert_eq!(a, b);
/// # Ok(()) }
/// ```
pub struct Entropy {
    /// The squeezing half of the sponge; its state is the only secret.
    reader: Shake256Reader,
    /// Whether each operation rekeys from the OS.
    source: Source,
}

impl Entropy {
    /// A source that takes 32 fresh OS bytes at the start of every key
    /// generation, signature, encapsulation, seal and [`Entropy::fill`], so
    /// one can serve a whole process and its forked children.
    ///
    /// # Errors
    ///
    /// [`AuthError::Entropy`] when the operating system refuses.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// let mut entropy = lgwks_auth::Entropy::os()?;
    /// let mut nonce = [0_u8; 12];
    /// entropy.fill(&mut nonce)?;
    /// # Ok(()) }
    /// ```
    pub fn os() -> Result<Self, AuthError> {
        let key = os_key()?;
        Ok(Self {
            reader: sponge(FRESH, key.as_slice()),
            source: Source::Os,
        })
    }

    /// A stream fixed by `seed`, for simulations and test vectors only. The
    /// same seed gives the same bytes, so a key or a sealed message made from
    /// a known seed is known to anyone who has it. It never reads the OS.
    /// Production uses [`Entropy::os`].
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([1; 32]);
    /// let mut bytes = [0_u8; 4];
    /// entropy.fill(&mut bytes)?;
    /// assert_ne!(bytes, [0; 4]);
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub fn insecure_from_seed(seed: [u8; 32]) -> Self {
        Self {
            reader: sponge(DOMAIN, &seed),
            source: Source::Seeded,
        }
    }

    /// Starts an operation: an OS source drops its state and rekeys from 32
    /// fresh OS bytes, a seeded one is left as it is. The draws of the
    /// operation come from the [`Draws`] it returns.
    ///
    /// # Errors
    ///
    /// [`AuthError::Entropy`] when the operating system refuses.
    pub(crate) fn begin(&mut self) -> Result<Draws<'_>, AuthError> {
        if self.source == Source::Os {
            let key = os_key()?;
            self.reader = sponge(FRESH, key.as_slice());
        }
        Ok(Draws(self))
    }

    /// Fills `out` with fresh random bytes: an OS source rekeys from the OS
    /// first, so a forked copy draws other bytes.
    ///
    /// # Errors
    ///
    /// [`AuthError::Entropy`] when the operating system refuses.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([2; 32]);
    /// let (mut a, mut b) = ([0_u8; 8], [0_u8; 8]);
    /// entropy.fill(&mut a)?;
    /// entropy.fill(&mut b)?;
    /// assert_ne!(a, b);
    /// # Ok(()) }
    /// ```
    pub fn fill(&mut self, out: &mut [u8]) -> Result<(), AuthError> {
        self.begin()?.fill(out);
        Ok(())
    }
}

impl fmt::Debug for Entropy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Entropy")
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

/// The draws of one operation, after [`Entropy::begin`]. Only this type is a
/// `rand_core` generator, and only the crate can make one, so no engine draw
/// skips the refresh.
pub(crate) struct Draws<'e>(&'e mut Entropy);

impl Draws<'_> {
    /// Fills `out` with the next bytes of the stream, then restarts the
    /// stream from a fresh key, so the live state alone does not give back the
    /// bytes drawn. Moves of the sponge can leave unwiped copies on the stack.
    pub(crate) fn fill(&mut self, out: &mut [u8]) {
        self.0.reader.read(out);
        let mut key = Zeroizing::new([0_u8; RATCHET_BYTES]);
        self.0.reader.read(key.as_mut_slice());
        self.0.reader = sponge(RATCHET, key.as_slice());
    }

    /// The next `N` bytes of the stream.
    pub(crate) fn array<const N: usize>(&mut self) -> [u8; N] {
        let mut out = [0_u8; N];
        self.fill(&mut out);
        out
    }
}

impl TryRng for Draws<'_> {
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

impl TryCryptoRng for Draws<'_> {}
