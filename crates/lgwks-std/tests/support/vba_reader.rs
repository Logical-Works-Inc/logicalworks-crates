//! A second reader and a hand builder for MS-OVBA §2.4.1, written from the
//! specification and sharing no line with the codec or with `vba_model`.
//!
//! The reader decodes whole containers the way §2.4.1.3.4 reads them, so a
//! codec that drifts from the standard disagrees with it. The builder packs
//! copy tokens by the §2.4.1.3.19.3 tables, so the codec meets containers it
//! never wrote. This module is `#[path]`-included by the consolidated `it`
//! binary; the families that draw from it are its tests.

use std::collections::HashSet;

use lgwks_std::legacy::cfb::vba::VbaError;
use lgwks_std::legacy::limits::Limits;
use lgwks_std::seeded::Seeded;

use crate::seeded_bytes::{below, next_byte, next_bytes};

/// Ceilings no test here reaches by accident.
pub(crate) const WIDE: Limits = Limits::new(64 << 20, 1024, 4096, 8, 256 << 20);

/// Decompressed bytes of one full chunk (MS-OVBA §2.4.1.1.2).
pub(crate) const CHUNK: usize = 4096;

/// One chunk the second reader met.
pub(crate) struct Shape {
    /// The header as written.
    pub(crate) header: u16,
    /// The bytes the chunk decodes to.
    pub(crate) decoded: usize,
    /// Where the chunk starts, counted after the container signature.
    pub(crate) start: usize,
    /// Where the chunk ends, counted after the container signature.
    pub(crate) end: usize,
}

/// A container as the second reader read it.
pub(crate) struct Seen {
    /// The decompressed source.
    pub(crate) source: Vec<u8>,
    /// Each chunk in order.
    pub(crate) shapes: Vec<Shape>,
}

/// The little-endian `u16` at `at`.
pub(crate) fn word_at(data: &[u8], at: usize) -> Result<u16, String> {
    let window = data
        .get(at..at.saturating_add(2))
        .ok_or_else(|| format!("no two bytes at {at}"))?;
    let [low, high] = <[u8; 2]>::try_from(window).map_err(|error| error.to_string())?;
    Ok(u16::from_le_bytes([low, high]))
}

/// `ceil(log2(difference))`, at least four (MS-OVBA §2.4.1.3.19.1), by loop.
pub(crate) fn offset_bits(difference: usize) -> u32 {
    let mut bits = 4_u32;
    while 1_usize.unbounded_shl(bits) < difference {
        bits = bits.saturating_add(1);
    }
    bits
}

/// The longest copy a token holds at `difference` (MS-OVBA §2.4.1.3.19.1).
pub(crate) fn longest_copy(difference: usize) -> usize {
    usize::from(u16::MAX.unbounded_shr(offset_bits(difference))).saturating_add(3)
}

/// The refusal `cause`, emitted before it is returned.
fn refuse<T, E: std::fmt::Debug>(cause: E) -> Result<T, E> {
    let refusal = Err(cause);
    lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "vba reader: refusing");
    refusal
}

/// One compressed chunk's data decoded onto `out`, as §2.4.1.3.4 reads it.
fn read_chunk(chunk: &[u8], out: &mut Vec<u8>) -> Result<(), String> {
    let start = out.len();
    let mut at = 0_usize;
    while at < chunk.len() {
        let Some(&flags) = chunk.get(at) else {
            return refuse(String::from("a flag byte"));
        };
        at = at.saturating_add(1);
        for bit in 0..8_u32 {
            if at >= chunk.len() {
                break;
            }
            if flags.unbounded_shr(bit) & 1 == 0 {
                let Some(&byte) = chunk.get(at) else {
                    return refuse(String::from("a literal"));
                };
                out.push(byte);
                at = at.saturating_add(1);
            } else {
                let token = word_at(chunk, at)?;
                at = at.saturating_add(2);
                let difference = out.len().saturating_sub(start);
                if difference == 0 {
                    return refuse(String::from("a copy as the first unit of a chunk"));
                }
                let bits = offset_bits(difference);
                let length_mask = u16::MAX.unbounded_shr(bits);
                let offset =
                    usize::from((token & !length_mask).unbounded_shr(16_u32.saturating_sub(bits)))
                        .saturating_add(1);
                let length = usize::from(token & length_mask).saturating_add(3);
                if offset > difference {
                    return refuse(format!("offset {offset} past {difference} decoded"));
                }
                for _ in 0..length {
                    let Some(&byte) = out.get(out.len().saturating_sub(offset)) else {
                        return refuse(String::from("a copy source"));
                    };
                    out.push(byte);
                }
            }
            if out.len().saturating_sub(start) > CHUNK {
                return refuse(String::from("a chunk past 4096 bytes"));
            }
        }
    }
    Ok(())
}

/// A whole container read chunk by chunk, refusing what MS-OVBA refuses.
pub(crate) fn read_container(data: &[u8]) -> Result<Seen, String> {
    let (&first, rest) = data.split_first().ok_or("an empty container")?;
    if first != 0x01 {
        return refuse(format!("container signature {first:#04x}"));
    }
    let mut seen = Seen {
        source: Vec::new(),
        shapes: Vec::new(),
    };
    let mut at = 0_usize;
    while at < rest.len() {
        let header = word_at(rest, at)?;
        if header.unbounded_shr(12) & 0b111 != 0b011 {
            return refuse(format!("chunk signature of {header:#06x} at {at}"));
        }
        let body = at.saturating_add(2);
        let before = seen.source.len();
        let end = if header & 0x8000 == 0 {
            if header & 0x0fff != 4095 {
                return refuse(format!("raw chunk header {header:#06x}"));
            }
            let end = body.saturating_add(CHUNK);
            let Some(raw) = rest.get(body..end) else {
                return refuse(String::from("a raw chunk cut short"));
            };
            seen.source.extend_from_slice(raw);
            end
        } else {
            let end = at
                .saturating_add(usize::from(header & 0x0fff))
                .saturating_add(3);
            let Some(chunk) = rest.get(body..end) else {
                return refuse(String::from("a compressed chunk cut short"));
            };
            read_chunk(chunk, &mut seen.source)?;
            end
        };
        seen.shapes.push(Shape {
            header,
            decoded: seen.source.len().saturating_sub(before),
            start: at,
            end,
        });
        at = end;
    }
    Ok(seen)
}

/// One unit of a chunk built by hand.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Op {
    /// One literal byte.
    Literal(u8),
    /// A copy of `length` bytes from `offset` back.
    Copy {
        /// The distance back.
        offset: usize,
        /// The bytes copied.
        length: usize,
    },
}

/// The two token bytes for a copy at `difference` (MS-OVBA §2.4.1.3.19.3).
fn pack(difference: usize, offset: usize, length: usize) -> Result<[u8; 2], String> {
    let bits = offset_bits(difference);
    let stored_offset = offset.checked_sub(1).ok_or("an offset of zero")?;
    let stored_length = length.checked_sub(3).ok_or("a length under three")?;
    if stored_offset >= 1_usize.unbounded_shl(bits)
        || stored_length > usize::from(u16::MAX.unbounded_shr(bits))
    {
        return refuse(format!(
            "copy ({offset}, {length}) does not fit {bits} bits at {difference}"
        ));
    }
    let word =
        u16::try_from(stored_offset.unbounded_shl(16_u32.saturating_sub(bits)) | stored_length)
            .map_err(|error| error.to_string())?;
    Ok(word.to_le_bytes())
}

/// One compressed chunk of `ops`, header and all.
pub(crate) fn chunk_of(ops: &[Op]) -> Result<Vec<u8>, String> {
    let mut data: Vec<u8> = Vec::new();
    let mut difference = 0_usize;
    for group in ops.chunks(8) {
        let mut flags = 0_u8;
        let mut body: Vec<u8> = Vec::new();
        for (bit, op) in group.iter().enumerate() {
            match *op {
                Op::Literal(byte) => {
                    body.push(byte);
                    difference = difference.saturating_add(1);
                }
                Op::Copy { offset, length } => {
                    flags |=
                        1_u8.unbounded_shl(u32::try_from(bit).map_err(|error| error.to_string())?);
                    body.extend_from_slice(&pack(difference, offset, length)?);
                    difference = difference.saturating_add(length);
                }
            }
        }
        data.push(flags);
        data.extend_from_slice(&body);
    }
    if data.is_empty() || data.len() > CHUNK {
        return refuse(format!("{} coded bytes cannot be one chunk", data.len()));
    }
    let size = u16::try_from(data.len().saturating_sub(1)).map_err(|error| error.to_string())?;
    let mut chunk = (0xb000_u16 | size).to_le_bytes().to_vec();
    chunk.extend_from_slice(&data);
    Ok(chunk)
}

/// What `ops` decode to, copied byte by byte.
pub(crate) fn replay(ops: &[Op]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    replay_onto(&mut out, ops);
    out
}

/// `ops` decoded onto the end of `out`, copied byte by byte as §2.4.1.3.5
/// does, so a copy may reach back into what `out` already held.
pub(crate) fn replay_onto(out: &mut Vec<u8>, ops: &[Op]) {
    for op in ops {
        match *op {
            Op::Literal(byte) => out.push(byte),
            Op::Copy { offset, length } => {
                for _ in 0..length {
                    if let Some(&byte) = out.get(out.len().saturating_sub(offset)) {
                        out.push(byte);
                    }
                }
            }
        }
    }
}

/// Seeded ops that decode to exactly `target` bytes, copies of every size the
/// width at each position allows.
pub(crate) fn fill(state: &mut Seeded, target: usize) -> Vec<Op> {
    let mut ops = Vec::new();
    let mut at = 0_usize;
    while at < target {
        let room = if at >= 1 {
            longest_copy(at).min(target.saturating_sub(at))
        } else {
            0
        };
        if room >= 3 && below(state, 3) != 0 {
            let length = below(state, room.saturating_sub(2)).saturating_add(3);
            let offset = below(state, at).saturating_add(1);
            ops.push(Op::Copy { offset, length });
            at = at.saturating_add(length);
        } else {
            ops.push(Op::Literal(next_byte(state)));
            at = at.saturating_add(1);
        }
    }
    ops
}

/// What precedes a chunk under test: nothing, a raw chunk or a short compressed
/// one, so the chunk starts where no multiple of 4096 says. The container bytes
/// after the signature, and their output.
pub(crate) fn lead(variant: usize, state: &mut Seeded) -> Result<(Vec<u8>, Vec<u8>), String> {
    match variant.rem_euclid(3) {
        0 => Ok((Vec::new(), Vec::new())),
        1 => {
            let raw = next_bytes(state, CHUNK);
            let mut chunk = vec![0xff, 0x3f];
            chunk.extend_from_slice(&raw);
            Ok((chunk, raw))
        }
        _ => {
            let size = below(state, 3000).saturating_add(1);
            let ops = fill(state, size);
            Ok((chunk_of(&ops)?, replay(&ops)))
        }
    }
}

/// The signature byte, then `parts` in order.
pub(crate) fn container(parts: &[&[u8]]) -> Vec<u8> {
    let mut whole = vec![0x01];
    for part in parts {
        whole.extend_from_slice(part);
    }
    whole
}

/// A source of `length` bytes in which no three bytes in a row ever repeat, so
/// no copy token can code any of it.
pub(crate) fn unrepeating(state: &mut Seeded, length: usize) -> Vec<u8> {
    let mut seen: HashSet<[u8; 3]> = HashSet::new();
    let mut out: Vec<u8> = Vec::with_capacity(length);
    let mut before: Option<u8> = None;
    let mut last: Option<u8> = None;
    while out.len() < length {
        let byte = next_byte(state);
        let fresh = match (before, last) {
            (Some(one), Some(two)) => seen.insert([one, two, byte]),
            _ => true,
        };
        if fresh {
            out.push(byte);
            before = last;
            last = Some(byte);
        }
    }
    out
}

/// What a codec verdict says, for a failure message.
pub(crate) fn said(result: &Result<Vec<u8>, VbaError>) -> String {
    match *result {
        Ok(ref bytes) => format!("Ok of {} bytes", bytes.len()),
        Err(ref error) => format!("Err({error})"),
    }
}

/// The longest last chunk that always codes within 4,096 bytes as literals:
/// `n + ceil(n / 8) <= 4096` holds up to 3,640 (MS-OVBA §2.4.1.1.6).
pub(crate) const ALWAYS_CODES: usize = 3640;

/// What a reader may give back for `source` (MS-OVBA §2.4.1.3.10): the source
/// itself, or, when its last chunk is stored raw, the source followed by `0x00`
/// up to the chunk edge. A raw last chunk of [`ALWAYS_CODES`] bytes or fewer,
/// or padding on a source that ends on a chunk edge, is the codec padding what
/// it could have coded, and is refused by name.
pub(crate) fn spec_read_back(source: &[u8], last_raw: bool) -> Result<Vec<u8>, String> {
    let Some(tail) = source.len().checked_rem(CHUNK) else {
        return refuse(String::from("a chunk of zero bytes"));
    };
    if !last_raw || tail == 0 {
        return Ok(source.to_vec());
    }
    if tail <= ALWAYS_CODES {
        return refuse(format!(
            "a last chunk of {tail} bytes always codes within {CHUNK}, yet it was stored raw"
        ));
    }
    let mut padded = source.to_vec();
    padded.resize(source.len().saturating_add(CHUNK.saturating_sub(tail)), 0);
    Ok(padded)
}
