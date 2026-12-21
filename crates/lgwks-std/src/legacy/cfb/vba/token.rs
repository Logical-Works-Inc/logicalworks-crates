//! The bit layout of a VBA copy token, MS-OVBA §2.4.1.3.19.

use super::CHUNK_OUTPUT;

/// The bias between a stored copy length and its real length.
pub(super) const LENGTH_BIAS: usize = 3;

/// The bias between a stored copy offset and its real distance back.
const OFFSET_BIAS: usize = 1;

/// The smallest `Offset` bit count (MS-OVBA §2.4.1.3.19.1).
const MIN_OFFSET_BITS: u32 = 4;

/// The distance back a copy token names before any decoded byte sits in the
/// chunk (`Difference = 0`, at the 4-bit floor of MS-OVBA §2.4.1.3.19.1).
#[must_use]
pub(super) fn unpack_offset_at_start(token: u16) -> usize {
    let shift = u16::BITS.saturating_sub(MIN_OFFSET_BITS);
    usize::from(token.unbounded_shr(shift)).saturating_add(OFFSET_BIAS)
}

/// `CopyToken` widths and length ceiling at one nonempty chunk position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct CopyTokenWidths {
    /// The bits holding copy length minus three.
    length_mask: u16,
    /// The bits holding copy offset minus one.
    offset_mask: u16,
    /// The offset bit count, from four through twelve.
    bit_count: u32,
    /// The longest copy length the mask can encode.
    pub(super) maximum_length: usize,
}

/// Widths and `MaximumLength` from [MS-OVBA §2.4.1.3.19.1](https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-ovba/220bde4c-02b5-41ef-9f9a-8608718ce913).
///
/// A difference is the decoded position in the current chunk, never its container position.
#[must_use]
pub(super) fn copy_token_widths(difference: usize) -> Option<CopyTokenWidths> {
    if !(OFFSET_BIAS..=CHUNK_OUTPUT).contains(&difference) {
        return None;
    }
    let bit_count = usize::BITS
        .saturating_sub(difference.saturating_sub(1).leading_zeros())
        .max(MIN_OFFSET_BITS);
    let length_mask = u16::MAX.unbounded_shr(bit_count);
    Some(CopyTokenWidths {
        length_mask,
        offset_mask: !length_mask,
        bit_count,
        maximum_length: usize::from(length_mask).saturating_add(LENGTH_BIAS),
    })
}

impl CopyTokenWidths {
    /// The bits the offset sits above in a token.
    fn shift(self) -> u32 {
        u16::BITS.saturating_sub(self.bit_count)
    }

    /// The distance back and the length a token names (MS-OVBA §2.4.1.3.19.2).
    pub(super) fn unpack(self, token: u16) -> (usize, usize) {
        let offset = (token & self.offset_mask).unbounded_shr(self.shift());
        (
            usize::from(offset).saturating_add(OFFSET_BIAS),
            usize::from(token & self.length_mask).saturating_add(LENGTH_BIAS),
        )
    }

    /// The token for a copy, or `None` when it does not fit these widths
    /// (MS-OVBA §2.4.1.3.19.3).
    pub(super) fn pack(self, offset: usize, length: usize) -> Option<u16> {
        let (Ok(stored_offset), Ok(stored_length)) = (
            u16::try_from(offset.checked_sub(OFFSET_BIAS)?),
            u16::try_from(length.checked_sub(LENGTH_BIAS)?),
        ) else {
            return None;
        };
        let token = stored_offset.unbounded_shl(self.shift()) | stored_length;
        (self.unpack(token) == (offset, length)).then_some(token)
    }
}

#[cfg(test)]
mod tests {
    use super::{CHUNK_OUTPUT, CopyTokenWidths, copy_token_widths};

    /// MS-OVBA 2.4.1.3.19.1: every bit-count edge pins its exact masks and length ceiling.
    #[test]
    fn copy_token_widths_follow_the_spec_edges() {
        let cases = [
            (1_usize, 4_u32, 0x0fff_u16, 0xf000_u16, 4098_usize),
            (16, 4, 0x0fff, 0xf000, 4098),
            (17, 5, 0x07ff, 0xf800, 2050),
            (32, 5, 0x07ff, 0xf800, 2050),
            (33, 6, 0x03ff, 0xfc00, 1026),
            (64, 6, 0x03ff, 0xfc00, 1026),
            (65, 7, 0x01ff, 0xfe00, 514),
            (128, 7, 0x01ff, 0xfe00, 514),
            (129, 8, 0x00ff, 0xff00, 258),
            (256, 8, 0x00ff, 0xff00, 258),
            (257, 9, 0x007f, 0xff80, 130),
            (512, 9, 0x007f, 0xff80, 130),
            (513, 10, 0x003f, 0xffc0, 66),
            (1024, 10, 0x003f, 0xffc0, 66),
            (1025, 11, 0x001f, 0xffe0, 34),
            (2048, 11, 0x001f, 0xffe0, 34),
            (2049, 12, 0x000f, 0xfff0, 18),
            (4096, 12, 0x000f, 0xfff0, 18),
        ];
        for &(difference, bit_count, length_mask, offset_mask, maximum_length) in &cases {
            assert_eq!(
                copy_token_widths(difference),
                Some(CopyTokenWidths {
                    bit_count,
                    length_mask,
                    offset_mask,
                    maximum_length,
                }),
                "difference {difference}: widths must follow MS-OVBA CopyToken Help"
            );
        }
        for difference in [0, 4097] {
            assert_eq!(
                copy_token_widths(difference),
                None,
                "difference {difference} is outside a nonempty chunk"
            );
        }
    }

    /// MS-OVBA 2.4.1.3.19.3: a copy packs only when its offset and length fit
    /// the widths at its position, and then unpacks to itself. Catches a pack
    /// whose offset spills into the length bits, or a length past the ceiling.
    #[test]
    fn a_copy_that_does_not_fit_its_widths_packs_to_nothing() -> Result<(), String> {
        for difference in [1_usize, 16, 17, 2048, 2049, CHUNK_OUTPUT] {
            let widths = copy_token_widths(difference)
                .ok_or_else(|| format!("difference {difference} is a chunk position"))?;
            let longest = widths.maximum_length;
            for (offset, length) in [(1, 3), (difference, longest), (difference, 3), (1, longest)] {
                assert_eq!(
                    widths
                        .pack(offset, length)
                        .map(|token| widths.unpack(token)),
                    Some((offset, length)),
                    "difference {difference}: ({offset}, {length}) fits"
                );
            }
            let past_offset = 1_usize.unbounded_shl(widths.bit_count).saturating_add(1);
            for (offset, length) in [
                (0, 3),
                (1, 2),
                (1, longest.saturating_add(1)),
                (past_offset, 3),
            ] {
                assert_eq!(
                    widths.pack(offset, length),
                    None,
                    "difference {difference}: ({offset}, {length}) does not fit"
                );
            }
        }
        Ok(())
    }
}
