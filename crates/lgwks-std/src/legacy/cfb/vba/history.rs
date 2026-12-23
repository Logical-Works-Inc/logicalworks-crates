//! The bytes a VBA chunk has already coded, searched for the longest copy.

use super::CHUNK_OUTPUT;
use super::token::{LENGTH_BIAS, copy_token_widths};

/// How many lists the positions are filed under: one per 12-bit prefix hash.
const BUCKETS: usize = 4096;

/// The multiplier that spreads a prefix over the hash's top bits (2^32 / phi).
const SPREAD: u32 = 0x9E37_79B1;

/// One chunk's positions, each filed under the hash of its first three bytes:
/// a copy token names at least three, so no other position can start one.
///
/// A link is a position in the chunk plus one, and zero ends a list.
pub(super) struct History {
    /// Where the chunk starts in the source.
    start: usize,
    /// The latest position filed under each hash.
    latest: Vec<u16>,
    /// For each filed position, the one filed before it under the same hash.
    earlier: Vec<u16>,
}

/// The list the position `at` belongs to, when three bytes are left there.
fn bucket(data: &[u8], at: usize) -> Option<usize> {
    let &[first, second, third] = data.get(at..)?.first_chunk::<LENGTH_BIAS>()?;
    let prefix = u32::from_le_bytes([first, second, third, 0]);
    usize::try_from(prefix.wrapping_mul(SPREAD).unbounded_shr(20)).ok()
}

/// How many bytes from `candidate` and from `at` are the same, up to `most`.
fn shared(data: &[u8], candidate: usize, at: usize, most: usize) -> usize {
    match (data.get(candidate..), data.get(at..)) {
        (Some(left), Some(right)) => left
            .iter()
            .zip(right)
            .take(most)
            .take_while(|pair| pair.0 == pair.1)
            .count(),
        _ => 0,
    }
}

/// The longest copy a token may name once `decoded` bytes of the chunk are
/// out: the position width's ceiling and the chunk's remaining output
/// (MS-OVBA §2.4.1.3.19.4). None where no token fits.
fn longest_copy(decoded: usize) -> Option<usize> {
    let room = CHUNK_OUTPUT.saturating_sub(decoded);
    let most = copy_token_widths(decoded)?.maximum_length.min(room);
    (most >= LENGTH_BIAS).then_some(most)
}

impl History {
    /// The empty history of the chunk that starts at `start`.
    pub(super) fn new(start: usize) -> Self {
        Self {
            start,
            latest: vec![0; BUCKETS],
            earlier: Vec::with_capacity(CHUNK_OUTPUT),
        }
    }

    /// Files every position before `at` that is not filed yet.
    fn file_before(&mut self, data: &[u8], at: usize) {
        while self.start.saturating_add(self.earlier.len()) < at {
            let position = self.start.saturating_add(self.earlier.len());
            let Ok(link) = u16::try_from(self.earlier.len().saturating_add(1)) else {
                return;
            };
            let slot = bucket(data, position).and_then(|list| self.latest.get_mut(list));
            self.earlier.push(match slot {
                Some(slot) => std::mem::replace(slot, link),
                None => 0,
            });
        }
    }

    /// The nearest longest copy for `at` in its chunk as `(length, distance)`;
    /// zero length means a literal.
    pub(super) fn longest_match(&mut self, data: &[u8], at: usize) -> (usize, usize) {
        self.file_before(data, at);
        let mut best = (0, 0);
        let Some(most) = longest_copy(at.saturating_sub(self.start)) else {
            return best;
        };
        let mut link = bucket(data, at)
            .and_then(|list| self.latest.get(list))
            .copied();
        while let Some(place) = link.and_then(|link| usize::from(link).checked_sub(1)) {
            if best.0 >= most {
                break;
            }
            let candidate = self.start.saturating_add(place);
            let next = (candidate.saturating_add(best.0), at.saturating_add(best.0));
            if data.get(next.0) == data.get(next.1) {
                let length = shared(data, candidate, at, most);
                if length >= LENGTH_BIAS && length > best.0 {
                    best = (length, at.saturating_sub(candidate));
                }
            }
            link = self.earlier.get(place).copied();
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::{CHUNK_OUTPUT, History, LENGTH_BIAS, longest_copy, shared};
    use crate::seeded::Seeded;

    /// Every earlier position tried, nearest first: the search as MS-OVBA
    /// §2.4.1.3.19.4 writes it. A match too short for a token is a literal.
    fn full_search(data: &[u8], at: usize, start: usize) -> (usize, usize) {
        let mut best = (0, 0);
        let Some(most) = longest_copy(at.saturating_sub(start)) else {
            return best;
        };
        for candidate in (start..at).rev() {
            let length = shared(data, candidate, at, most);
            if length >= LENGTH_BIAS && length > best.0 {
                best = (length, at.saturating_sub(candidate));
            }
        }
        best
    }

    /// MS-OVBA 2.4.1.3.19.1 and 2.4.1.3.19.4: the width caps each match, and
    /// the last position of a chunk has no room for a copy.
    #[test]
    fn a_match_fits_the_position_width() {
        let source = vec![0x78; 12_288];
        for start in [0_usize, 8192] {
            for (position, length) in [
                (1_usize, 4095_usize),
                (16, 4080),
                (17, 2050),
                (1024, 66),
                (1025, 34),
                (2048, 34),
                (2049, 18),
                (4095, 0),
                (4096, 0),
            ] {
                assert_eq!(
                    History::new(start).longest_match(&source, start.saturating_add(position)),
                    (length, usize::from(length > 0)),
                    "chunk start {start}, position {position}"
                );
            }
        }
    }

    /// The index never changes what `compress` writes: over text of one bit to
    /// eight bits a byte, at every position of a second chunk cut short by the
    /// end of the source, it finds the copy a full search finds.
    #[test]
    fn the_index_finds_the_match_a_full_search_finds() {
        let start = CHUNK_OUTPUT;
        for mask in [0x01_u8, 0x07, 0x3f, 0xff] {
            let mut stream = Seeded::from_seed(u64::from(mask));
            let source: Vec<u8> = (0..700)
                .flat_map(|_| stream.next_u64().to_le_bytes())
                .map(|byte| byte & mask)
                .collect();
            let mut history = History::new(start);
            for at in start..source.len() {
                assert_eq!(
                    history.longest_match(&source, at),
                    full_search(&source, at, start),
                    "mask {mask:#04x}, position {at}"
                );
            }
        }
    }
}
