//! PackBits byte runs (TIFF 6.0 Section 9, Compression 32773).
//!
//! A header byte `n` read as signed: 0 to 127 copies the next `n + 1` bytes,
//! -127 to -1 repeats the next byte `1 - n` times, and -128 is a no-op. The
//! output is capped at the size the caller expects before any byte is
//! written, so a run header cannot grow the buffer past it.

use super::{Corrupt, cut};

/// The header that does nothing (-128 as a signed byte).
const NO_OP: u8 = 0x80;

/// The first header that repeats a byte (-127 as a signed byte).
const FIRST_REPEAT: u8 = 0x81;

/// Appends exactly `expected` decoded bytes of `data` to `out`. Input left
/// over once the output is full is padding and ignored; a strip that ends
/// first, or a run that would pass `expected`, is corrupt.
///
/// Every header consumes at least one input byte, so the loop is linear in
/// `data`. A no-op header (-128) still costs that step and emits nothing, so
/// a strip of them costs time in its stored bytes, not in `expected`; the
/// strips of one file may name the same bytes, and `page` caps the sum of the
/// stored bytes it reads at the input ceiling.
pub(crate) fn decode(data: &[u8], expected: usize, out: &mut Vec<u8>) -> Result<(), Corrupt> {
    let target = out.len().saturating_add(expected);
    let mut at: usize = 0;
    while out.len() < target {
        let Some(&header) = data.get(at) else {
            return cut();
        };
        at = at.saturating_add(1);
        if header == NO_OP {
            continue;
        }
        if header < FIRST_REPEAT {
            let count = usize::from(header).saturating_add(1);
            let end = at.saturating_add(count);
            let (Some(literal), true) =
                (data.get(at..end), out.len().saturating_add(count) <= target)
            else {
                return cut();
            };
            out.extend_from_slice(literal);
            at = end;
        } else {
            let count = usize::from(0_u8.wrapping_sub(header)).saturating_add(1);
            let (Some(&byte), true) = (data.get(at), out.len().saturating_add(count) <= target)
            else {
                return cut();
            };
            out.resize(out.len().saturating_add(count), byte);
            at = at.saturating_add(1);
        }
    }
    Ok(())
}
