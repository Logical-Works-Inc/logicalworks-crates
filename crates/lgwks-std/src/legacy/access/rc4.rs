//! RC4 over a four-byte key: the cipher Jet and ACE use for the page-0 mask
//! and for every page of an encrypted Jet 3 or Jet 4 file.
//!
//! Std-only and fixed to the four-byte key both uses carry, so no key length
//! can be zero. Every table access is a checked `get`: a failure is `None`,
//! never a panic, although a `u8` index into 256 slots cannot miss.

/// Slots in the RC4 state: one per `u8` value.
const STATE_LEN: usize = 256;

/// The RC4 stream, keyed once and consumed in order.
#[derive(Debug, Clone)]
pub(crate) struct Rc4 {
    /// The permutation of `0..=255`.
    state: [u8; STATE_LEN],
    /// The first running index.
    first: u8,
    /// The second running index.
    second: u8,
}

impl Rc4 {
    /// Runs the key schedule for `key`.
    pub(crate) fn new(key: &[u8; 4]) -> Option<Self> {
        let mut state = [0_u8; STATE_LEN];
        for (slot, value) in state.iter_mut().zip(0..=u8::MAX) {
            *slot = value;
        }
        let mut cipher = Self {
            state,
            first: 0,
            second: 0,
        };
        let mut mix: u8 = 0;
        for index in 0..=u8::MAX {
            let slot = cipher.at(index)?;
            let key_byte = *key.get(usize::from(index) & 3)?;
            mix = mix.wrapping_add(slot).wrapping_add(key_byte);
            cipher.swap(index, mix);
        }
        Some(cipher)
    }

    /// The state byte at `index`.
    fn at(&self, index: u8) -> Option<u8> {
        self.state.get(usize::from(index)).copied()
    }

    /// Swaps two state slots; both indices are `u8`, so both are below 256.
    fn swap(&mut self, left: u8, right: u8) {
        self.state.swap(usize::from(left), usize::from(right));
    }

    /// XORs the next keystream bytes over `data` in place.
    pub(crate) fn apply(&mut self, data: &mut [u8]) -> Option<()> {
        for byte in data.iter_mut() {
            self.first = self.first.wrapping_add(1);
            let seen = self.at(self.first)?;
            self.second = self.second.wrapping_add(seen);
            self.swap(self.first, self.second);
            let sum = self.at(self.first)?.wrapping_add(self.at(self.second)?);
            *byte ^= self.at(sum)?;
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::Rc4;

    /// The first sixteen bytes of the Jet base-header mask.
    const MASK_HEAD: [u8; 16] = [
        0xB5, 0x6F, 0x03, 0x62, 0x61, 0x08, 0xC2, 0x55, 0xEB, 0xA9, 0x67, 0x72, 0x43, 0x3F, 0x00,
        0x9C,
    ];

    #[test]
    fn the_jet_header_key_makes_the_published_mask() -> Result<(), Box<dyn std::error::Error>> {
        let mut cipher = Rc4::new(&[0xC7, 0xDA, 0x39, 0x6B]).ok_or("key schedule")?;
        let mut stream = [0_u8; 16];
        cipher.apply(&mut stream).ok_or("keystream")?;
        assert_eq!(stream, MASK_HEAD, "the keystream must be the Jet mask");
        Ok(())
    }

    #[test]
    fn applying_twice_restores_the_bytes() -> Result<(), Box<dyn std::error::Error>> {
        let plain: Vec<u8> = (0..=u8::MAX).cycle().take(1000).collect();
        let mut data = plain.clone();
        Rc4::new(&[1, 2, 3, 4])
            .ok_or("key schedule")?
            .apply(&mut data)
            .ok_or("encrypt")?;
        assert_ne!(data, plain, "the cipher must change the bytes");
        Rc4::new(&[1, 2, 3, 4])
            .ok_or("key schedule")?
            .apply(&mut data)
            .ok_or("decrypt")?;
        assert_eq!(data, plain, "the same key must decrypt");
        Ok(())
    }
}
