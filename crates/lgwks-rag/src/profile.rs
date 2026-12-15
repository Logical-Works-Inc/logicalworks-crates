//! The private interest profile and its sealed form.
//!
//! A [`Profile`] is an exponentially weighted centroid of the vectors of what a
//! person opened. It reranks results on the device. Off the device it exists
//! only as ChaCha20-Poly1305 ciphertext (RFC 8439) under a [`SealKey`] the
//! person's devices hold, with a fresh 96-bit nonce from the OS entropy source
//! per seal, so a sync server stores bytes it can neither read nor alter
//! undetected. The event count sealed inside is the profile's version: an
//! import offering fewer events than the device holds is refused, so a server
//! that replays an older blob cannot roll the profile back.

use lgwks_deps::chacha20poly1305::aead::{Aead, KeyInit, Payload};
use lgwks_deps::chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};

use crate::RagError;
use crate::embed::unit;
use crate::error::refuse;

/// Leading bytes of a sealed profile, version 1.
const SEALED_MAGIC: &[u8; 5] = b"LGRS1";

/// Leading bytes of a plaintext profile record, version 1.
const PLAIN_MAGIC: &[u8; 5] = b"LGRP1";

/// Associated data bound into every seal: a blob sealed for another purpose
/// under the same key does not open as a profile.
const AAD: &[u8] = b"lgwks_rag profile v1";

/// Bytes in a ChaCha20-Poly1305 nonce.
const NONCE_BYTES: usize = 12;

/// The floor of the update rate: after twenty events each new one still moves
/// the centroid by 5%, so interests can drift.
const MIN_RATE: f32 = 0.05;

/// A person's interest vector. Lives on the device; leaves only sealed.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Profile {
    /// Unit-length centroid of observed vectors; empty before the first event.
    centroid: Vec<f32>,
    /// How many events shaped it.
    events: u64,
}

impl Profile {
    /// A profile with no events.
    #[must_use]
    pub(crate) const fn empty() -> Self {
        Self {
            centroid: Vec::new(),
            events: 0,
        }
    }

    /// How many events shaped it: the profile's version, which an import
    /// compares so a replayed older blob is refused.
    pub(crate) const fn events(&self) -> u64 {
        self.events
    }

    /// Whether no event has shaped the profile yet.
    #[must_use]
    pub(crate) const fn is_empty(&self) -> bool {
        self.events == 0
    }

    /// Fold one unit vector into the centroid. A vector of another width
    /// (a new model) restarts the profile from it.
    pub(crate) fn observe(&mut self, vector: &[f32]) -> Result<(), RagError> {
        if self.centroid.len() != vector.len() {
            self.centroid = vector.to_vec();
            self.events = 1;
            unit(&mut self.centroid);
            return Ok(());
        }
        // The running mean's rate 1/(n+1), floored at MIN_RATE from the 20th event.
        let seen = u8::try_from(self.events.min(19)).map_err(RagError::store)?;
        let rate = f32::from(seen.saturating_add(1)).recip().max(MIN_RATE);
        let keep = 1.0 - rate;
        self.centroid
            .iter_mut()
            .zip(vector)
            .for_each(|(mean, value)| *mean = *mean * keep + value * rate);
        unit(&mut self.centroid);
        self.events = self.events.saturating_add(1);
        Ok(())
    }

    /// Cosine of `vector` with the centroid, floored at zero.
    pub(crate) fn affinity(&self, vector: &[f32]) -> f32 {
        if self.centroid.len() != vector.len() {
            return 0.0;
        }
        let dot: f32 = self
            .centroid
            .iter()
            .zip(vector)
            .map(|(left, right)| left * right)
            .sum();
        dot.max(0.0)
    }

    /// The plaintext record: magic, events, width, then the values, little-endian.
    pub(crate) fn to_bytes(&self) -> Result<Vec<u8>, RagError> {
        let width = u32::try_from(self.centroid.len()).map_err(RagError::input)?;
        let mut out = PLAIN_MAGIC.to_vec();
        out.extend_from_slice(&self.events.to_le_bytes());
        out.extend_from_slice(&width.to_le_bytes());
        self.centroid
            .iter()
            .for_each(|value| out.extend_from_slice(&value.to_le_bytes()));
        Ok(out)
    }

    /// Read a plaintext record written by [`Profile::to_bytes`].
    pub(crate) fn from_bytes(bytes: &[u8]) -> Result<Self, RagError> {
        let corrupt = || RagError::store("profile record is malformed");
        let rest = bytes
            .strip_prefix(PLAIN_MAGIC.as_slice())
            .ok_or_else(corrupt)?;
        let (events, rest) = rest.split_first_chunk::<8>().ok_or_else(corrupt)?;
        let (width, rest) = rest.split_first_chunk::<4>().ok_or_else(corrupt)?;
        let width = usize::try_from(u32::from_le_bytes(*width)).map_err(RagError::store)?;
        if rest.len() != width.saturating_mul(4) {
            return refuse(corrupt());
        }
        let centroid = crate::embed::le_floats(rest).ok_or_else(corrupt)?;
        Ok(Self {
            centroid,
            events: u64::from_le_bytes(*events),
        })
    }

    /// Encrypt the profile under `key` with a fresh nonce.
    pub(crate) fn seal(&self, key: &SealKey) -> Result<Vec<u8>, RagError> {
        let nonce = lgwks_std::random::bytes::<NONCE_BYTES>().map_err(RagError::store)?;
        let plain = self.to_bytes()?;
        let cipher = ChaCha20Poly1305::new(&Key::from(key.bytes));
        let sealed = cipher
            .encrypt(
                &Nonce::from(nonce),
                Payload {
                    msg: &plain,
                    aad: AAD,
                },
            )
            .map_err(|error| RagError::store(format!("seal refused: {error}")))?;
        let mut out = SEALED_MAGIC.to_vec();
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&sealed);
        Ok(out)
    }

    /// Decrypt and authenticate a blob from [`Profile::seal`].
    pub(crate) fn open(blob: &[u8], key: &SealKey) -> Result<Self, RagError> {
        let rest = blob
            .strip_prefix(SEALED_MAGIC.as_slice())
            .ok_or(RagError::Sealed)?;
        let (nonce, sealed) = rest
            .split_first_chunk::<NONCE_BYTES>()
            .ok_or(RagError::Sealed)?;
        let cipher = ChaCha20Poly1305::new(&Key::from(key.bytes));
        let plain = cipher
            .decrypt(
                &Nonce::from(*nonce),
                Payload {
                    msg: sealed,
                    aad: AAD,
                },
            )
            .map_err(|error| {
                lgwks_std::trace::debug!(%error, "profile open: authentication failed");
                RagError::Sealed
            })?;
        Self::from_bytes(&plain)
    }
}

/// The 256-bit key a person's devices share to sync their profile.
///
/// Move-only and redacted: no `Clone`, a `Debug` that prints nothing secret,
/// and its bytes overwritten on drop.
///
/// # Examples
///
/// ```
/// use lgwks_rag::SealKey;
/// let key = SealKey::from_bytes([7; 32]);
/// assert!(format!("{key:?}").contains("redacted"));
/// ```
pub struct SealKey {
    /// The secret bytes, never printed.
    bytes: [u8; 32],
}

impl SealKey {
    /// Hold `bytes` as a key, e.g. one read from the platform keychain.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_rag::SealKey;
    /// // The 32 bytes come from the person's own key store, never from a constant.
    /// let key = SealKey::from_bytes([7; 32]);
    /// # drop(key);
    /// ```
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self { bytes }
    }

    /// A fresh key from the OS entropy source.
    ///
    /// # Errors
    ///
    /// [`RagError::Store`] when the entropy source is unavailable.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_rag::SealKey;
    /// let key = SealKey::generate()?;
    /// # drop(key);
    /// # Ok::<(), lgwks_rag::RagError>(())
    /// ```
    pub fn generate() -> Result<Self, RagError> {
        lgwks_std::random::bytes::<32>()
            .map(Self::from_bytes)
            .map_err(RagError::store)
    }
}

impl std::fmt::Debug for SealKey {
    /// Never the bytes.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SealKey(redacted)")
    }
}

impl Drop for SealKey {
    /// Overwrite the bytes; `black_box` keeps the store from being elided.
    fn drop(&mut self) {
        self.bytes = [0; 32];
        std::hint::black_box(&self.bytes);
    }
}
