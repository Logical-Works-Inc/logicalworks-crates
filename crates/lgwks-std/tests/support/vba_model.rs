//! A model of MS-OVBA §2.4.1 written from the specification, not from the codec.
//!
//! It encodes seeded token streams with the §2.4.1.3.19.3 packing, so the
//! decoder meets containers this crate never wrote, and it reads whatever the
//! codec writes chunk by chunk. This module is `#[path]`-included by the
//! consolidated `it` binary; the families that draw from it are its tests.

use lgwks_std::legacy::cfb::vba::VbaError;
use lgwks_std::seeded::Seeded;

use crate::seeded_bytes::{below, next_byte, next_bytes};
// One hand-built chunk, its container and its verdict, shared with the second reader.
pub(crate) use crate::vba_reader::{
    Op, chunk_of as build_chunk, container, replay_onto as replay, said,
};

/// Decompressed bytes of one chunk (MS-OVBA §2.4.1.1.2).
pub(crate) const CHUNK: usize = 4096;

/// How a reference decode refused, in the words of the specification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Class {
    /// The container does not start with `0x01`.
    Signature,
    /// A chunk header's three signature bits are not `0b011`.
    ChunkSignature,
    /// A raw chunk's size field is not 4095 (MS-OVBA §2.4.1.1.5).
    RawSize,
    /// The container ends inside a header, token, literal or payload.
    Truncated,
    /// A copy reaches before the start of its chunk.
    Offset,
    /// A chunk decodes past 4096 bytes.
    Oversize,
}

/// A reference decode and where each chunk ended.
#[derive(Debug)]
pub(crate) struct Walk {
    /// The decompressed source.
    pub(crate) out: Vec<u8>,
    /// For each chunk: its end in the container, and its end in the output.
    pub(crate) ends: Vec<(usize, usize)>,
    /// Each chunk's header.
    pub(crate) headers: Vec<u16>,
}

/// The refusal `cause`, emitted before it is returned.
fn refuse<T, E: std::fmt::Debug>(cause: E) -> Result<T, E> {
    let refusal = Err(cause);
    lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "vba model: refusing");
    refusal
}

/// `ceil(log2(difference))`, at least four (MS-OVBA §2.4.1.3.19.1), by loop.
fn spec_bit_count(difference: usize) -> u32 {
    let mut bits = 4_u32;
    while 1_usize.unbounded_shl(bits) < difference {
        bits = bits.saturating_add(1);
    }
    bits
}

/// `MaximumLength` at `difference` (MS-OVBA §2.4.1.3.19.1).
pub(crate) fn spec_max_length(difference: usize) -> usize {
    usize::from(u16::MAX.unbounded_shr(spec_bit_count(difference))).saturating_add(3)
}

/// Seeded ops that decode to exactly `target` bytes, with copies of every size
/// the width at each position allows.
pub(crate) fn reach(state: &mut Seeded, target: usize) -> Vec<Op> {
    let mut ops = Vec::new();
    let mut at = 0_usize;
    while at < target {
        let left = target.saturating_sub(at);
        let room = if at >= 1 {
            spec_max_length(at).min(left)
        } else {
            0
        };
        if room >= 3 && below(state, 3) != 0 {
            let length = 3_usize.saturating_add(below(state, room.saturating_sub(2)));
            let offset = 1_usize.saturating_add(below(state, at));
            ops.push(Op::Copy { offset, length });
            at = at.saturating_add(length);
        } else {
            ops.push(Op::Literal(next_byte(state)));
            at = at.saturating_add(1);
        }
    }
    ops
}

/// What precedes the chunk under test: nothing, a raw chunk, or a compressed
/// one of seeded size, so the chunk starts at a position no multiple of 4096
/// names. Returns the container bytes after the signature and their output.
pub(crate) fn prefix(variant: usize, state: &mut Seeded) -> Result<(Vec<u8>, Vec<u8>), String> {
    match variant {
        0 => Ok((Vec::new(), Vec::new())),
        1 => {
            let raw = next_bytes(state, CHUNK);
            let mut coded = vec![0xff, 0x3f];
            coded.extend_from_slice(&raw);
            Ok((coded, raw))
        }
        _ => {
            let size = 1_usize.saturating_add(below(state, 3000));
            let ops = reach(state, size);
            let mut out = Vec::new();
            replay(&mut out, &ops);
            Ok((build_chunk(&ops)?, out))
        }
    }
}

/// The first `end` bytes of `data`.
pub(crate) fn head(data: &[u8], end: usize) -> Result<Vec<u8>, String> {
    data.get(..end)
        .map(<[u8]>::to_vec)
        .ok_or_else(|| format!("no {end} bytes in {}", data.len()))
}

/// Decodes one compressed chunk the way §2.4.1.3.4 reads token sequences,
/// refusing a chunk that outgrows 4096 bytes.
fn spec_chunk(chunk: &[u8], out: &mut Vec<u8>) -> Result<(), Class> {
    let start = out.len();
    let mut at = 0_usize;
    while at < chunk.len() {
        let Some(&flags) = chunk.get(at) else {
            return refuse(Class::Truncated);
        };
        at = at.saturating_add(1);
        for bit in 0..8_u32 {
            if at >= chunk.len() {
                break;
            }
            if flags.unbounded_shr(bit) & 1 == 0 {
                let Some(&byte) = chunk.get(at) else {
                    return refuse(Class::Truncated);
                };
                out.push(byte);
                at = at.saturating_add(1);
            } else {
                let (Some(&low), Some(&high)) = (chunk.get(at), chunk.get(at.saturating_add(1)))
                else {
                    return refuse(Class::Truncated);
                };
                at = at.saturating_add(2);
                let token = u16::from_le_bytes([low, high]);
                let difference = out.len().saturating_sub(start);
                let bits = spec_bit_count(difference);
                let length_mask = u16::MAX.unbounded_shr(bits);
                let shift = 16_u32.saturating_sub(bits);
                let offset =
                    usize::from((token & !length_mask).unbounded_shr(shift)).saturating_add(1);
                let length = usize::from(token & length_mask).saturating_add(3);
                if offset > difference {
                    return refuse(Class::Offset);
                }
                for _ in 0..length {
                    let Some(&byte) = out.get(out.len().saturating_sub(offset)) else {
                        return refuse(Class::Offset);
                    };
                    out.push(byte);
                }
            }
            if out.len().saturating_sub(start) > CHUNK {
                return refuse(Class::Oversize);
            }
        }
    }
    Ok(())
}

/// A container read by the model, chunk by chunk.
pub(crate) fn spec_walk(data: &[u8]) -> Result<Walk, Class> {
    let Some((&first, rest)) = data.split_first() else {
        return refuse(Class::Signature);
    };
    if first != 0x01 {
        return refuse(Class::Signature);
    }
    let mut walk = Walk {
        out: Vec::new(),
        ends: Vec::new(),
        headers: Vec::new(),
    };
    let mut at = 0_usize;
    while at < rest.len() {
        let (Some(&low), Some(&high)) = (rest.get(at), rest.get(at.saturating_add(1))) else {
            return refuse(Class::Truncated);
        };
        let header = u16::from_le_bytes([low, high]);
        if header.unbounded_shr(12) & 0b111 != 0b011 {
            return refuse(Class::ChunkSignature);
        }
        let body = at.saturating_add(2);
        if header & 0x8000 == 0 {
            if header & 0x0fff != 4095 {
                return refuse(Class::RawSize);
            }
            let Some(raw) = rest.get(body..body.saturating_add(CHUNK)) else {
                return refuse(Class::Truncated);
            };
            walk.out.extend_from_slice(raw);
            at = body.saturating_add(CHUNK);
        } else {
            let end = at
                .saturating_add(usize::from(header & 0x0fff))
                .saturating_add(3);
            let Some(chunk) = rest.get(body..end) else {
                return refuse(Class::Truncated);
            };
            spec_chunk(chunk, &mut walk.out)?;
            at = end;
        }
        walk.ends.push((at.saturating_add(1), walk.out.len()));
        walk.headers.push(header);
    }
    Ok(walk)
}

/// The class of a refusal the codec gave, `None` for a ceiling.
pub(crate) fn class_of(error: &VbaError) -> Option<Class> {
    if matches!(*error, VbaError::BadSignature { .. }) {
        Some(Class::Signature)
    } else if matches!(*error, VbaError::BadChunkHeader { .. }) {
        Some(Class::ChunkSignature)
    } else if matches!(*error, VbaError::Truncated { .. }) {
        Some(Class::Truncated)
    } else if matches!(*error, VbaError::BadOffset { .. }) {
        Some(Class::Offset)
    } else if matches!(*error, VbaError::BadRawSize { .. }) {
        Some(Class::RawSize)
    } else if matches!(*error, VbaError::ChunkTooLong { .. }) {
        Some(Class::Oversize)
    } else {
        None
    }
}
