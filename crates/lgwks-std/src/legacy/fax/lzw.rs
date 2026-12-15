//! TIFF LZW (TIFF 6.0 Section 13, Compression 5): MSB-first codes of 9 to 12
//! bits, a ClearCode of 256 and an end code of 257, the code width growing
//! one code early.
//!
//! The string table is four vectors of 4,096 entries made once and reused
//! by every strip. A code is checked against the table before it is read as
//! a string, and the output is capped at the size the caller expects before
//! each string is written, so neither a code past the table nor a table of
//! long strings can reach past the bound. A code that emits nothing, a
//! ClearCode, still costs a step, so a strip decodes in time linear in the
//! stored bytes it reads plus what it expands to; the strips of one file may
//! name the same bytes, and `page` caps the sum of the stored bytes it reads
//! at the input ceiling.

use super::t4::BitReader;
use super::{Corrupt, cut};

/// The ClearCode (TIFF 6.0 Section 13): empties the table.
const CLEAR: u16 = 256;

/// The end-of-information code.
const END: u16 = 257;

/// The first table entry a string can take.
const FIRST_FREE: usize = 258;

/// Codes below this are the one-byte strings.
const LITERALS: u16 = 256;

/// Entries in the table: 12-bit codes.
const TABLE: usize = 4096;

/// The width of the first codes after a clear.
const MIN_WIDTH: u8 = 9;

/// The table size past which codes read 10 bits. The decoder's table runs one
/// entry behind the encoder's, so the width grows when the entry after 510
/// is next (TIFF 6.0: "switch to 10 bits after adding table entry 510").
const WIDTH_10_AT: usize = 511;

/// The table size from which codes read 11 bits.
const WIDTH_11_AT: usize = 1023;

/// The table size from which codes read 12 bits.
const WIDTH_12_AT: usize = 2047;

/// The code width a table of `next` entries reads.
const fn width_for(next: usize) -> u8 {
    if next >= WIDTH_12_AT {
        12
    } else if next >= WIDTH_11_AT {
        11
    } else if next >= WIDTH_10_AT {
        10
    } else {
        MIN_WIDTH
    }
}

/// The string table: each entry is its parent's string plus one byte.
pub(crate) struct Lzw {
    /// The entry each string extends.
    prefix: Vec<u16>,
    /// The last byte of each string.
    suffix: Vec<u8>,
    /// The length of each string; zero for an entry not yet made.
    len: Vec<u16>,
    /// The first entry not yet made.
    next: usize,
}

impl Lzw {
    /// A table holding the 256 one-byte strings.
    pub(crate) fn new() -> Self {
        let mut len = vec![0_u16; TABLE];
        for slot in len.iter_mut().take(usize::from(LITERALS)) {
            *slot = 1;
        }
        Self {
            prefix: vec![0_u16; TABLE],
            suffix: (0..TABLE)
                .map(|entry| {
                    let [low, ..] = entry.to_le_bytes();
                    low
                })
                .collect(),
            len,
            next: FIRST_FREE,
        }
    }

    /// The length of the string `code` names, or corrupt past the table.
    fn string_len(&self, code: u16) -> Result<usize, Corrupt> {
        match self.len.get(usize::from(code)) {
            Some(&held) if held > 0 => Ok(usize::from(held)),
            _ => cut(),
        }
    }

    /// Writes the string `code` names into `dst`, which is exactly its
    /// length: the chain is walked from its last byte back.
    fn write_string(&self, code: u16, dst: &mut [u8]) -> Result<(), Corrupt> {
        let mut cursor = usize::from(code);
        for slot in dst.iter_mut().rev() {
            let (Some(&byte), Some(&parent)) = (self.suffix.get(cursor), self.prefix.get(cursor))
            else {
                return cut();
            };
            *slot = byte;
            cursor = usize::from(parent);
        }
        Ok(())
    }

    /// Makes the entry `before`'s string plus `first`, unless the table is
    /// full: a full table keeps its entries until a clear.
    fn add(&mut self, before: u16, first: u8) -> Result<(), Corrupt> {
        if self.next >= TABLE {
            return Ok(());
        }
        let made = self.string_len(before)?.saturating_add(1);
        let Ok(made) = u16::try_from(made) else {
            return cut();
        };
        if let (Some(prefix), Some(suffix), Some(len)) = (
            self.prefix.get_mut(self.next),
            self.suffix.get_mut(self.next),
            self.len.get_mut(self.next),
        ) {
            *prefix = before;
            *suffix = first;
            *len = made;
        }
        self.next = self.next.saturating_add(1);
        Ok(())
    }

    /// Appends the string for `code`, given the code before it: the first
    /// code after a clear names a literal; a later code names an entry or
    /// the one the encoder is making (its string is the previous one plus
    /// that string's first byte). A code past those, or a string that would
    /// pass `target`, is corrupt.
    fn step(
        &mut self,
        code: u16,
        before: Option<u16>,
        target: usize,
        out: &mut Vec<u8>,
    ) -> Result<(), Corrupt> {
        let at = out.len();
        let Some(before) = before else {
            let Some(&byte) = self.suffix.get(usize::from(code)) else {
                return cut();
            };
            if code >= LITERALS || at >= target {
                return cut();
            }
            out.push(byte);
            return Ok(());
        };
        let index = usize::from(code);
        if index > self.next {
            return cut();
        }
        let made_now = index == self.next;
        let len = if made_now {
            self.string_len(before)?.saturating_add(1)
        } else {
            self.string_len(code)?
        };
        let end = at.saturating_add(len);
        if end > target {
            return cut();
        }
        out.resize(end, 0);
        let Some(dst) = out.get_mut(at..end) else {
            return cut();
        };
        if made_now {
            let Some((last, head)) = dst.split_last_mut() else {
                return cut();
            };
            self.write_string(before, head)?;
            let Some(&first) = head.first() else {
                return cut();
            };
            *last = first;
        } else {
            self.write_string(code, dst)?;
        }
        let Some(&first) = dst.first() else {
            return cut();
        };
        self.add(before, first)
    }

    /// Appends exactly `expected` decoded bytes of `data` to `out`. The strip
    /// must hold them before its input ends or an end code: a short strip,
    /// a code past the table and a string past `expected` are corrupt.
    pub(crate) fn decode(
        &mut self,
        data: &[u8],
        expected: usize,
        out: &mut Vec<u8>,
    ) -> Result<(), Corrupt> {
        let target = out.len().saturating_add(expected);
        let mut reader = BitReader::new(data);
        let mut width = MIN_WIDTH;
        let mut before: Option<u16> = None;
        self.next = FIRST_FREE;
        while out.len() < target {
            let (bits, held) = reader.peek(width);
            if held < usize::from(width) {
                return cut();
            }
            reader.skip(width);
            let Ok(code) = u16::try_from(bits) else {
                return cut();
            };
            match code {
                END => return cut(),
                CLEAR => {
                    self.next = FIRST_FREE;
                    width = MIN_WIDTH;
                    before = None;
                }
                _ => {
                    self.step(code, before, target, out)?;
                    before = Some(code);
                    width = width_for(self.next);
                }
            }
        }
        Ok(())
    }
}
