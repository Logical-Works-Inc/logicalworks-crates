//! VBA module-source (de)compression, MS-OVBA §2.4.1.
//!
//! A container starts with the `0x01` signature byte, then holds chunks:
//! a 2-byte header whose high bit marks compression and whose low 12 bits
//! hold the data size minus three, then either 4 KiB of raw bytes or flag
//! bytes over literal bytes and 2-byte copy tokens per MS-OVBA §2.4.1.3.4-5.
//! The current position in each decompressed chunk selects the length and
//! offset bit widths per [MS-OVBA §2.4.1.3.19.1](https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-ovba/220bde4c-02b5-41ef-9f9a-8608718ce913).
//! `decompress` reads containers; `compress` writes containers for
//! `lgwks legacy vba compress`, keeping every chunk within its size field.

use std::fmt;

use crate::legacy::limits::{LimitError, Limits};

/// The container signature byte every compressed VBA module starts with.
const SIGNATURE: u8 = 0x01;

/// The flag bit marking a compressed chunk in its 2-byte header.
const COMPRESSED_FLAG: u16 = 0x8000;

/// The mask holding a compressed chunk's data size minus three.
const SIZE_MASK: u16 = 0x0fff;

/// The bias between a stored chunk size and its real data size.
const SIZE_BIAS: usize = 3;

/// The bias between a stored copy length and its real length.
const LENGTH_BIAS: usize = 3;

/// The bias between a stored copy offset and its real distance back.
const OFFSET_BIAS: usize = 1;

/// The widest offset a copy token reaches back.
const MAX_OFFSET: usize = 4096;

/// Decompressed bytes one chunk holds at most.
const CHUNK_OUTPUT: usize = 4096;

/// Coded bytes one chunk holds at most: the 12-bit size field plus its bias.
const CHUNK_CODED: usize = 4098;

/// Why a VBA container could not be decompressed or compressed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum VbaError {
    /// The container does not start with the `0x01` signature.
    BadSignature {
        /// The observed first byte, when the container holds one.
        byte: Option<u8>,
    },
    /// The container ends inside a header, token or literal.
    Truncated {
        /// Byte offset where the container ended.
        offset: usize,
        /// Bytes the structure needed.
        need: usize,
    },
    /// A copy token reaches before the window start.
    BadOffset {
        /// Byte offset of the offending token in the output.
        at: usize,
        /// The requested distance back.
        offset: usize,
    },
    /// The input or output passed a [`Limits`] ceiling.
    Limit(LimitError),
}

impl fmt::Display for VbaError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::BadSignature { byte } => match byte {
                Some(drawn) => write!(
                    formatter,
                    "VBA container signature {drawn:#04x} is not 0x01"
                ),
                None => formatter.write_str("VBA container is empty"),
            },
            Self::Truncated { offset, need } => write!(
                formatter,
                "VBA container ends at {offset} short of {need} bytes"
            ),
            Self::BadOffset { at, offset } => write!(
                formatter,
                "VBA copy at output {at} reaches {offset} back past the window"
            ),
            Self::Limit(ref cause) => {
                write!(formatter, "VBA limits refused the input: {cause}")
            }
        }
    }
}

crate::legacy::limits::limit_carrying_error!(VbaError);

/// Reads one little-endian `u16` out of a chunk window that starts at
/// container offset `at`, which a truncation names.
fn chunk_u16(window: &[u8], at: usize) -> Result<u16, VbaError> {
    let (Some(low), Some(high)) = (window.first(), window.get(1)) else {
        let refusal = Err(VbaError::Truncated {
            offset: at,
            need: at.saturating_add(2),
        });
        #[cfg(feature = "trace")]
        crate::trace::debug!("vba: refusing a two-byte read past a window");
        return refusal;
    };
    Ok(u16::from(*low).saturating_add(u16::from(*high).saturating_mul(256)))
}

/// `CopyToken` widths and length ceiling at one nonempty chunk position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CopyTokenWidths {
    /// The bits holding copy length minus three.
    length_mask: u16,
    /// The bits holding copy offset minus one.
    offset_mask: u16,
    /// The offset bit count, from four through twelve.
    bit_count: u32,
    /// The longest copy length the mask can encode.
    maximum_length: usize,
}

/// Widths and `MaximumLength` from [MS-OVBA §2.4.1.3.19.1](https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-ovba/220bde4c-02b5-41ef-9f9a-8608718ce913).
///
/// A difference is the decoded position in the current chunk, never its container position.
#[must_use]
fn copy_token_widths(difference: usize) -> Option<CopyTokenWidths> {
    if difference < OFFSET_BIAS || difference > CHUNK_OUTPUT {
        return None;
    }
    let bit_count = usize::BITS
        .saturating_sub(difference.saturating_sub(1).leading_zeros())
        .max(4);
    let length_mask = u16::MAX.checked_shr(bit_count)?;
    Some(CopyTokenWidths {
        length_mask,
        offset_mask: !length_mask,
        bit_count,
        maximum_length: usize::from(length_mask).saturating_add(LENGTH_BIAS),
    })
}

/// Decompresses a VBA module container into its source bytes.
///
/// # Errors
///
/// [`VbaError`] for a bad signature, truncation or a copy past the
/// window, or [`VbaError::Limit`] past a ceiling.
pub fn decompress(data: &[u8], limits: &Limits) -> Result<Vec<u8>, VbaError> {
    limits.check_bytes(data.len())?;
    let Some((&signature, rest)) = data.split_first() else {
        let refusal = Err(VbaError::BadSignature { byte: None });
        #[cfg(feature = "trace")]
        crate::trace::debug!("vba: refusing an empty container");
        return refusal;
    };
    if signature != SIGNATURE {
        let refusal = Err(VbaError::BadSignature {
            byte: Some(signature),
        });
        #[cfg(feature = "trace")]
        crate::trace::debug!(signature, "vba: refusing a bad signature");
        return refusal;
    }
    let mut out: Vec<u8> = Vec::new();
    let mut cursor: usize = 0;
    while cursor < rest.len() {
        let Some(window) = rest.get(cursor..cursor.saturating_add(2)) else {
            let refusal = Err(VbaError::Truncated {
                offset: cursor,
                need: cursor.saturating_add(2),
            });
            #[cfg(feature = "trace")]
            crate::trace::debug!(cursor, "vba: refusing a chunk past the header");
            return refusal;
        };
        let header = chunk_u16(window, cursor)?;
        cursor = cursor.saturating_add(2);
        if header & COMPRESSED_FLAG == 0 {
            let Some(raw) = rest.get(cursor..cursor.saturating_add(CHUNK_OUTPUT)) else {
                let refusal = Err(VbaError::Truncated {
                    offset: cursor,
                    need: cursor.saturating_add(CHUNK_OUTPUT),
                });
                #[cfg(feature = "trace")]
                crate::trace::debug!(cursor, "vba: refusing a raw chunk past the input");
                return refusal;
            };
            limits.check_decompressed(out.len().saturating_add(raw.len()))?;
            out.extend_from_slice(raw);
            cursor = cursor.saturating_add(CHUNK_OUTPUT);
        } else {
            let data_len = usize::from(header & SIZE_MASK).saturating_add(SIZE_BIAS);
            let Some(chunk) = rest.get(cursor..cursor.saturating_add(data_len)) else {
                let refusal = Err(VbaError::Truncated {
                    offset: cursor,
                    need: cursor.saturating_add(data_len),
                });
                #[cfg(feature = "trace")]
                crate::trace::debug!(cursor, "vba: refusing a chunk past the input");
                return refusal;
            };
            decompress_chunk(chunk, &mut out, limits)?;
            cursor = cursor.saturating_add(data_len);
        }
    }
    Ok(out)
}

/// Decompresses one compressed chunk with position-dependent copy tokens, per
/// MS-OVBA §2.4.1.3.4-5 and §2.4.1.3.19.1.
fn decompress_chunk(chunk: &[u8], out: &mut Vec<u8>, limits: &Limits) -> Result<(), VbaError> {
    let chunk_start = out.len();
    let mut cursor: usize = 0;
    while cursor < chunk.len() {
        let Some(&flags) = chunk.get(cursor) else {
            break;
        };
        cursor = cursor.saturating_add(1);
        for bit in 0..8_u32 {
            if cursor >= chunk.len() {
                break;
            }
            if (flags & flag_bit(bit)) == 0 {
                let Some(&byte) = chunk.get(cursor) else {
                    let refusal = Err(VbaError::Truncated {
                        offset: cursor,
                        need: cursor.saturating_add(1),
                    });
                    #[cfg(feature = "trace")]
                    crate::trace::debug!(cursor, "vba: refusing a literal past the chunk");
                    return refusal;
                };
                cursor = cursor.saturating_add(1);
                limits.check_decompressed(out.len().saturating_add(1))?;
                out.push(byte);
            } else {
                let Some(window) = chunk.get(cursor..cursor.saturating_add(2)) else {
                    let refusal = Err(VbaError::Truncated {
                        offset: cursor,
                        need: cursor.saturating_add(2),
                    });
                    #[cfg(feature = "trace")]
                    crate::trace::debug!(cursor, "vba: refusing a token past the chunk");
                    return refusal;
                };
                cursor = cursor.saturating_add(2);
                let token = chunk_u16(window, cursor.saturating_sub(2))?;
                let decoded = out.len().saturating_sub(chunk_start);
                let Some(widths) = copy_token_widths(decoded) else {
                    let refusal = Err(VbaError::BadOffset {
                        at: out.len(),
                        offset: OFFSET_BIAS,
                    });
                    #[cfg(feature = "trace")]
                    crate::trace::debug!("vba: refusing a copy with no current chunk position");
                    return refusal;
                };
                let length = usize::from(token & widths.length_mask).saturating_add(LENGTH_BIAS);
                let shift = 16_u32.saturating_sub(widths.bit_count);
                let Some(offset_code) = usize::from(token & widths.offset_mask).checked_shr(shift)
                else {
                    let refusal = Err(VbaError::BadOffset {
                        at: out.len(),
                        offset: OFFSET_BIAS,
                    });
                    #[cfg(feature = "trace")]
                    crate::trace::debug!("vba: refusing an offset past the token width");
                    return refusal;
                };
                let offset = offset_code.saturating_add(OFFSET_BIAS);
                if offset > decoded || offset > MAX_OFFSET {
                    let refusal = Err(VbaError::BadOffset {
                        at: out.len(),
                        offset,
                    });
                    #[cfg(feature = "trace")]
                    crate::trace::debug!(offset, "vba: refusing a copy past the window");
                    return refusal;
                }
                limits.check_decompressed(out.len().saturating_add(length))?;
                for _ in 0..length {
                    let from = out.len().saturating_sub(offset);
                    let Some(&byte) = out.get(from) else {
                        let refusal = Err(VbaError::BadOffset {
                            at: out.len(),
                            offset,
                        });
                        #[cfg(feature = "trace")]
                        crate::trace::debug!("vba: refusing a copy past the output");
                        return refusal;
                    };
                    out.push(byte);
                }
            }
        }
    }
    Ok(())
}

/// One flag bit: bit `position` of a flag byte.
fn flag_bit(position: u32) -> u8 {
    1_u8 << position
}

/// Compresses source bytes into a VBA container, for round-trip tests.
///
/// Greedy matches of three or more bytes in the 4 KiB window become copy
/// tokens; every other byte is a literal. Chunks are capped so the 12-bit
/// size field always holds, and the output decompresses to the input under
/// [`decompress`]. Copy tokens use MS-OVBA §2.4.1.3.19.1's position widths.
///
/// # Errors
///
/// [`VbaError::Limit`] past a ceiling.
pub fn compress(data: &[u8], limits: &Limits) -> Result<Vec<u8>, VbaError> {
    limits.check_bytes(data.len())?;
    let mut out: Vec<u8> = Vec::new();
    out.push(SIGNATURE);
    let mut cursor: usize = 0;
    while cursor < data.len() {
        let consumed = code_chunk(data, cursor, &mut out, limits)?;
        cursor = cursor.saturating_add(consumed);
    }
    limits.check_bytes(out.len())?;
    Ok(out)
}

/// Codes one chunk from `start`: literals and copy tokens until the coded
/// size or the 4 KiB output cap would overflow, returning bytes consumed.
fn code_chunk(
    data: &[u8],
    start: usize,
    out: &mut Vec<u8>,
    limits: &Limits,
) -> Result<usize, VbaError> {
    let mut coded: Vec<u8> = Vec::new();
    let mut group: Vec<u8> = Vec::new();
    let mut flags: u8 = 0;
    let mut flag_count: u32 = 0;
    let mut decoded: usize = 0;
    let mut at = start;
    while at < data.len() && decoded < CHUNK_OUTPUT {
        let Some(window) = data.get(at..) else {
            break;
        };
        let (length, offset) = longest_match(data, at, start);
        let unit_coded = if length >= LENGTH_BIAS {
            2_usize
        } else {
            1_usize
        };
        if coded
            .len()
            .saturating_add(group.len())
            .saturating_add(unit_coded)
            .saturating_add(1)
            > CHUNK_CODED
            || decoded.saturating_add(length.max(1)) > CHUNK_OUTPUT
        {
            break;
        }
        if length >= LENGTH_BIAS {
            let Some(widths) = copy_token_widths(decoded) else {
                let refusal = Err(VbaError::BadOffset {
                    at,
                    offset: OFFSET_BIAS,
                });
                #[cfg(feature = "trace")]
                crate::trace::debug!("vba: refusing a token with no current chunk position");
                return refusal;
            };
            if length > widths.maximum_length
                || offset == 0
                || OFFSET_BIAS
                    .checked_shl(widths.bit_count)
                    .is_none_or(|limit| offset > limit)
            {
                let refusal = Err(VbaError::BadOffset { at, offset });
                #[cfg(feature = "trace")]
                crate::trace::debug!("vba: refusing a copy outside the position width");
                return refusal;
            }
            let shift = 16_u32.saturating_sub(widths.bit_count);
            let Some(packed_offset) = offset.saturating_sub(OFFSET_BIAS).checked_shl(shift) else {
                let refusal = Err(VbaError::Truncated {
                    offset: at,
                    need: 2,
                });
                #[cfg(feature = "trace")]
                crate::trace::debug!("vba: refusing a packed offset past the token width");
                return refusal;
            };
            let token = packed_offset.saturating_add(length.saturating_sub(LENGTH_BIAS));
            let Ok(narrow) = u16::try_from(token) else {
                let refusal = Err(VbaError::Truncated {
                    offset: at,
                    need: 2,
                });
                #[cfg(feature = "trace")]
                crate::trace::debug!("vba: refusing a token past 16 bits");
                return refusal;
            };
            flags |= flag_bit(flag_count);
            group.extend_from_slice(&narrow.to_le_bytes());
            at = at.saturating_add(length);
            decoded = decoded.saturating_add(length);
        } else {
            let Some(&byte) = window.first() else {
                break;
            };
            group.push(byte);
            at = at.saturating_add(1);
            decoded = decoded.saturating_add(1);
        }
        flag_count = flag_count.saturating_add(1);
        if flag_count >= 8 {
            coded.push(flags);
            coded.extend_from_slice(&group);
            flags = 0;
            flag_count = 0;
            group.clear();
        }
    }
    if flag_count > 0 {
        coded.push(flags);
        coded.extend_from_slice(&group);
    }
    if coded.is_empty() || at == start {
        let refusal = Err(VbaError::Truncated {
            offset: at,
            need: 1,
        });
        #[cfg(feature = "trace")]
        crate::trace::debug!("vba: refusing an empty chunk");
        return refusal;
    }
    let header = COMPRESSED_FLAG.saturating_add(header_size(coded.len())?);
    out.extend_from_slice(&header.to_le_bytes());
    limits.check_bytes(out.len().saturating_add(coded.len()))?;
    out.extend_from_slice(&coded);
    Ok(at.saturating_sub(start))
}

/// The stored size field for `coded` bytes: length minus the bias, masked.
fn header_size(coded: usize) -> Result<u16, VbaError> {
    let Ok(drawn) = u16::try_from(coded.saturating_sub(SIZE_BIAS)) else {
        let refusal = Err(VbaError::Truncated {
            offset: coded,
            need: coded,
        });
        #[cfg(feature = "trace")]
        crate::trace::debug!("vba: refusing a chunk size past 16 bits");
        return refusal;
    };
    Ok(drawn & SIZE_MASK)
}

/// The longest window match at `at`, bounded by the position width and
/// this chunk's remaining output; zero length means a literal.
fn longest_match(data: &[u8], at: usize, start: usize) -> (usize, usize) {
    let decoded = at.saturating_sub(start);
    let Some(widths) = copy_token_widths(decoded) else {
        return (0, 0);
    };
    let max_match = widths
        .maximum_length
        .min(CHUNK_OUTPUT.saturating_sub(decoded));
    let mut best: (usize, usize) = (0, 0);
    let earliest = at.saturating_sub(MAX_OFFSET).max(start);
    let mut candidate = earliest;
    while candidate < at && best.0 < max_match {
        let mut length: usize = 0;
        while length < max_match {
            let left = data.get(candidate.saturating_add(length));
            let right = data.get(at.saturating_add(length));
            match (left, right) {
                (Some(first), Some(second)) if first == second => {
                    length = length.saturating_add(1);
                }
                _ => break,
            }
        }
        if length > best.0 {
            best = (length, at.saturating_sub(candidate));
        }
        candidate = candidate.saturating_add(1);
    }
    best
}

#[cfg(test)]
mod tests {
    use super::{CopyTokenWidths, compress, copy_token_widths, decompress, longest_match};
    use crate::legacy::limits::Limits;

    /// The bounds the unit tests run under.
    const BOUNDS: Limits = Limits::new(1_048_576, 1024, 4096, 8, 4_194_304);

    /// What every fallible unit test returns.
    type UnitResult = Result<(), super::VbaError>;

    #[test]
    fn vba_source_round_trips() -> UnitResult {
        let source = b"Sub Hello()\r\n    MsgBox \"Hi\"\r\nEnd Sub\r\n";
        let coded = compress(source, &BOUNDS)?;
        assert_eq!(
            decompress(&coded, &BOUNDS)?,
            source,
            "compressed VBA source must decompress to itself"
        );
        Ok(())
    }

    #[test]
    fn vba_rejects_a_bad_signature() {
        assert!(
            matches!(
                decompress(&[0x02, 0x00, 0x00], &BOUNDS),
                Err(super::VbaError::BadSignature { .. })
            ),
            "a container without the 0x01 signature must be refused"
        );
    }

    #[test]
    fn incompressible_source_still_round_trips() -> UnitResult {
        use crate::seeded::Seeded;
        let mut source = vec![0_u8; 6000];
        let mut stream = Seeded::from_seed(0x5eed_0344);
        for slot in source.iter_mut() {
            let wide = stream.next_u64().to_le_bytes();
            let Some(&drawn) = wide.last() else {
                break;
            };
            *slot = drawn;
        }
        let coded = compress(&source, &BOUNDS)?;
        assert_eq!(
            decompress(&coded, &BOUNDS)?,
            source,
            "incompressible source must still round-trip"
        );
        Ok(())
    }

    /// MS-OVBA 3.2.1-3.2.3: published compressed Office bytes and source text.
    #[test]
    fn published_vba_examples_decompress() -> UnitResult {
        assert_eq!(
            decompress(
                &[
                    0x01, 0x19, 0xb0, 0x00, 0x61, 0x62, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x00,
                    0x69, 0x6a, 0x6b, 0x6c, 0x6d, 0x6e, 0x6f, 0x70, 0x00, 0x71, 0x72, 0x73, 0x74,
                    0x75, 0x76, 0x2e,
                ],
                &BOUNDS
            )?,
            b"abcdefghijklmnopqrstuv.",
            "MS-OVBA 3.2.1 no compression must decode its published source"
        );
        assert_eq!(
            decompress(
                &[
                    0x01, 0x2f, 0xb0, 0x00, 0x23, 0x61, 0x61, 0x61, 0x62, 0x63, 0x64, 0x65, 0x82,
                    0x66, 0x00, 0x70, 0x61, 0x67, 0x68, 0x69, 0x6a, 0x01, 0x38, 0x08, 0x61, 0x6b,
                    0x6c, 0x00, 0x20, 0x6d, 0x6e, 0x6f, 0x70, 0x06, 0x71, 0x02, 0x70, 0x04, 0x00,
                    0x72, 0x73, 0x74, 0x75, 0x76, 0x10, 0x77, 0x78, 0x79, 0x7a, 0x00, 0x2c,
                ],
                &BOUNDS
            )?,
            b"#aaabcdefaaaaghijaaaaaklaaamnopqaaaaaaaaaaaarstuvwxyzaaa",
            "MS-OVBA 3.2.2 normal compression must decode its published source"
        );
        assert_eq!(
            decompress(&[0x01, 0x03, 0xb0, 0x02, 0x61, 0x45, 0x00], &BOUNDS)?,
            b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "MS-OVBA 3.2.3 maximum compression must decode its published source"
        );
        Ok(())
    }

    /// MS-OVBA 2.4.1.3.19.1: each chunk starts with no copy history.
    #[test]
    fn vba_refuses_a_copy_before_the_chunk_start() {
        let mut container = vec![0x01, 0x00, 0x00];
        container.extend_from_slice(&[0x78; 4096]);
        container.extend_from_slice(&[0x04, 0xb0, 0x00, 0x79, 0x00, 0x00]);
        let refusal = decompress(&container, &BOUNDS);
        assert!(
            matches!(
                refusal,
                Err(super::VbaError::BadOffset {
                    at: 4097,
                    offset: 2
                })
            ),
            "an offset of two at chunk position one must be BadOffset even with earlier output: {refusal:?}"
        );
    }

    /// MS-OVBA 2.4.1.3.19.1 and 2.4.1.3.19.4: the width caps each match.
    #[test]
    fn vba_matching_uses_the_position_width() {
        let source = vec![0x78; 12_288];
        let cases = [
            (1_usize, 4095_usize),
            (16, 4080),
            (17, 2050),
            (1024, 66),
            (1025, 34),
            (2048, 34),
            (2049, 18),
            (4095, 1),
            (4096, 0),
        ];
        for start in [0_usize, 8192_usize] {
            for &(position, expected_length) in &cases {
                assert_eq!(
                    longest_match(&source, start.saturating_add(position), start),
                    (expected_length, position),
                    "chunk start {start}, position {position}: the match must fit the width and chunk"
                );
            }
        }
    }

    /// MS-OVBA 2.4.1.3.19.1 and 3.2.3: long copies must use the position width.
    #[test]
    fn vba_long_copy_tokens_follow_the_position_width() -> UnitResult {
        let source = vec![0x61; 67];
        let coded = compress(&source, &BOUNDS)?;
        assert_eq!(
            coded.len(),
            7,
            "sixty-seven equal bytes fit one literal and one long copy token"
        );
        assert_eq!(
            decompress(&coded, &BOUNDS)?,
            source,
            "the compressed long copy must decode to every source byte"
        );
        Ok(())
    }

    /// A bounded coded-byte trace over every width edge and both sides of each chunk edge.
    fn vba_width_trace(seed: u64) -> Result<Vec<u8>, super::VbaError> {
        use crate::seeded::Seeded;

        let mut stream = Seeded::from_seed(seed);
        let mut trace = Vec::new();
        let mut source = Vec::new();
        for size in [
            0_usize, 1, 16, 17, 32, 33, 256, 257, 512, 513, 1024, 1025, 2048, 2049, 4095, 4096,
            4097, 8192, 8193,
        ] {
            source.clear();
            while source.len() < size {
                let draw = stream.next_u64().to_le_bytes();
                let count = draw.len().min(size.saturating_sub(source.len()));
                let Some(bytes) = draw.get(..count) else {
                    return Err(super::VbaError::Truncated {
                        offset: 0,
                        need: count,
                    });
                };
                source.extend(bytes.iter().map(|byte| byte & 0x03));
            }
            let coded = compress(&source, &BOUNDS)?;
            trace.extend_from_slice(&coded);
            assert_eq!(
                decompress(&coded, &BOUNDS)?,
                source,
                "seed {seed}, source length {size}: coded and decoded bytes must preserve the source"
            );
        }
        Ok(trace)
    }

    /// MS-OVBA 2.4.1.3.19.1: width and chunk-edge inputs replay from a seed.
    #[test]
    fn sim_vba_round_trip_crosses_widths_and_chunks() -> UnitResult {
        for seed in [0x1270, 0x1271] {
            let first = vba_width_trace(seed)?;
            let replay = vba_width_trace(seed)?;
            assert_eq!(first, replay, "seed {seed}: the coded trace must replay");
        }
        assert_ne!(
            vba_width_trace(0x1270)?,
            vba_width_trace(0x1271)?,
            "two seeds must produce distinct coded traces"
        );
        Ok(())
    }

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
}
