//! `vba::compress` parses its source the way MS-OVBA §2.4.1.3.19.4 reads it:
//! at every position of a chunk it takes the longest copy that fits the
//! position's width and the chunk's room, the nearest one on a tie, and a copy
//! shorter than three bytes is a literal.
//!
//! The oracle is a brute-force search written here from that sentence, run at
//! every token the codec wrote, over sources drawn to defeat an index: one to
//! eight bits a byte, periods across the width edges, echoes of earlier chunks,
//! and a text whose every three-byte prefix lands in one hash list of the
//! 12-bit multiplicative hash a prefix index would pick. The codec is reached
//! through `compress` and `decompress` alone, so any faster search that keeps
//! the promise leaves this file unchanged.

use lgwks_std::legacy::cfb::vba;
use lgwks_std::legacy::limits::Limits;
use lgwks_std::seeded::Seeded;

/// What every journey here returns.
type Journey = Result<(), Box<dyn std::error::Error>>;

/// The bounds every source here runs under.
const BOUNDS: Limits = Limits::new(1_048_576, 1024, 4096, 8, 4_194_304);

/// Decompressed bytes of one chunk.
const CHUNK: usize = 4096;

/// What one token of a compressed chunk says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token {
    /// One byte, as itself.
    Literal(u8),
    /// `length` bytes from `offset` back.
    Copy { offset: usize, length: usize },
}

/// `ceil(log2(position))`, at least four, by loop.
fn bits_at(position: usize) -> u32 {
    let mut bits = 4_u32;
    while 1_usize.unbounded_shl(bits) < position {
        bits = bits.saturating_add(1);
    }
    bits
}

/// The longest copy a token may name at `position` of a chunk.
fn width_ceiling(position: usize) -> usize {
    usize::from(u16::MAX.unbounded_shr(bits_at(position))).saturating_add(3)
}

/// The byte at `at`, or a refusal naming `what`.
fn byte(bytes: &[u8], at: usize, what: &str) -> Result<u8, String> {
    bytes
        .get(at)
        .copied()
        .ok_or_else(|| format!("{what} is cut at {at}"))
}

/// The tokens of each compressed chunk of `container`, and `None` for each raw
/// chunk, read the way the specification lays them out.
fn read_tokens(container: &[u8]) -> Result<Vec<Option<Vec<Token>>>, String> {
    let (&signature, rest) = container.split_first().ok_or("empty container")?;
    if signature != 1 {
        return Err(format!("signature {signature:#x}"));
    }
    let mut chunks = Vec::new();
    let mut at = 0_usize;
    while at < rest.len() {
        let header = u16::from_le_bytes([
            byte(rest, at, "a header")?,
            byte(rest, at.saturating_add(1), "a header")?,
        ]);
        at = at.saturating_add(2);
        if header & 0x8000 == 0 {
            at = at.saturating_add(CHUNK);
            chunks.push(None);
            continue;
        }
        let size = usize::from(header & 0x0fff).saturating_add(1);
        let body = rest
            .get(at..at.saturating_add(size))
            .ok_or("a chunk is cut")?;
        at = at.saturating_add(size);
        let mut tokens = Vec::new();
        let mut decoded = 0_usize;
        let mut cursor = 0_usize;
        while cursor < body.len() {
            let flags = byte(body, cursor, "a flag byte")?;
            cursor = cursor.saturating_add(1);
            for bit in 0..8_u32 {
                if cursor >= body.len() {
                    break;
                }
                if flags.unbounded_shr(bit) & 1 == 0 {
                    tokens.push(Token::Literal(byte(body, cursor, "a literal")?));
                    cursor = cursor.saturating_add(1);
                    decoded = decoded.saturating_add(1);
                } else {
                    let packed = u16::from_le_bytes([
                        byte(body, cursor, "a token")?,
                        byte(body, cursor.saturating_add(1), "a token")?,
                    ]);
                    cursor = cursor.saturating_add(2);
                    let bits = bits_at(decoded);
                    let length_mask = u16::MAX.unbounded_shr(bits);
                    let offset = usize::from(
                        (packed & !length_mask).unbounded_shr(16_u32.saturating_sub(bits)),
                    )
                    .saturating_add(1);
                    let length = usize::from(packed & length_mask).saturating_add(3);
                    tokens.push(Token::Copy { offset, length });
                    decoded = decoded.saturating_add(length);
                }
            }
        }
        chunks.push(Some(tokens));
    }
    Ok(chunks)
}

/// How many bytes from `left` and from `right` agree, up to `most`.
fn agree(source: &[u8], left: usize, right: usize, most: usize) -> usize {
    match (source.get(left..), source.get(right..)) {
        (Some(first), Some(second)) => first
            .iter()
            .zip(second)
            .take(most)
            .take_while(|pair| pair.0 == pair.1)
            .count(),
        _ => 0,
    }
}

/// The token the specification's search picks at `chunk_start + position`:
/// every earlier position of the chunk tried nearest first, a longer match
/// replacing a shorter one only when strictly longer.
fn expected_token(source: &[u8], chunk_start: usize, position: usize) -> Result<Token, String> {
    let at = chunk_start.saturating_add(position);
    let literal = Token::Literal(byte(source, at, "the source")?);
    if position == 0 {
        return Ok(literal);
    }
    let most = width_ceiling(position).min(CHUNK.saturating_sub(position));
    let mut best = (0_usize, 0_usize);
    for candidate in (chunk_start..at).rev() {
        if best.0 >= most {
            break;
        }
        let length = agree(source, candidate, at, most);
        if length > best.0 {
            best = (length, at.saturating_sub(candidate));
        }
    }
    Ok(if best.0 >= 3 {
        Token::Copy {
            offset: best.1,
            length: best.0,
        }
    } else {
        literal
    })
}

/// Asserts the container parses `source` the way the specification's search does.
fn holds(story: &str, source: &[u8]) -> Journey {
    let coded = vba::compress(source, &BOUNDS)?;
    for (index, chunk) in read_tokens(&coded)?.iter().enumerate() {
        let Some(tokens) = chunk.as_ref() else {
            continue;
        };
        let chunk_start = index.saturating_mul(CHUNK);
        let mut position = 0_usize;
        for token in tokens {
            let want = expected_token(source, chunk_start, position)?;
            assert_eq!(
                *token,
                want,
                "{story}: chunk {index}, position {position} of {} source bytes",
                source.len()
            );
            position = position.saturating_add(match *token {
                Token::Literal(_) => 1,
                Token::Copy { length, .. } => length,
            });
        }
        assert_eq!(
            position,
            source.len().saturating_sub(chunk_start).min(CHUNK),
            "{story}: chunk {index} decodes to the bytes it covers"
        );
    }
    let back = vba::decompress(&coded, &BOUNDS)?;
    assert_eq!(
        back.get(..source.len()),
        Some(source),
        "{story}: the source comes back"
    );
    let padding = back
        .get(source.len()..)
        .ok_or("the source comes back short")?;
    assert!(
        padding.iter().all(|&each| each == 0) && padding.len() < CHUNK,
        "{story}: nothing but the last raw chunk's zero padding follows the source"
    );
    Ok(())
}

/// Bytes drawn from `seed` under `mask`.
fn drawn(seed: u64, len: usize, mask: u8) -> Vec<u8> {
    let mut stream = Seeded::from_seed(seed);
    let mut out = Vec::with_capacity(len.saturating_add(8));
    while out.len() < len {
        out.extend(stream.next_u64().to_le_bytes().map(|each| each & mask));
    }
    out.truncate(len);
    out
}

/// Three-byte prefixes that share one 12-bit multiplicative hash list.
fn colliding_prefixes(want: usize) -> Vec<[u8; 3]> {
    let bucket = |prefix: u32| prefix.wrapping_mul(0x9E37_79B1).unbounded_shr(20);
    let target = bucket(0x0001_0203);
    let mut found = Vec::new();
    for prefix in 0..(1_u32 << 22) {
        if bucket(prefix) == target {
            let [first, second, third, _] = prefix.to_le_bytes();
            found.push([first, second, third]);
            if found.len() == want {
                break;
            }
        }
    }
    found
}

/// A coder that indexes the past by a hash and misses a copy the hash list
/// should hold, or takes the farther of two equal ones, writes a different
/// parse than the specification's search, over sources of every entropy.
#[test]
fn sim_every_token_is_the_specifications_nearest_longest_copy() -> Journey {
    for mask in [0x01_u8, 0x07, 0x3f, 0xff] {
        for len in [3_usize, 4, 17, 300, 4099] {
            holds(
                &format!("mask {mask:#04x} len {len}"),
                &drawn(u64::from(mask), len, mask),
            )?;
        }
    }
    Ok(())
}

/// A period that straddles a width edge, an echo of the chunk before, and a
/// run that ends in one odd byte, each parsed as the specification's search
/// parses it, in the first chunk and in the next.
#[test]
fn sim_periods_echoes_and_runs_parse_like_the_specification() -> Journey {
    let periods = [1_usize, 2, 3, 16, 17, 256, 257, 2048, 2049, 4095];
    for (seed, period) in (100_u64..).zip(periods) {
        let cycle = drawn(seed, period, 0xff);
        for len in [4096_usize, 5000] {
            let tiled: Vec<u8> = cycle.iter().copied().cycle().take(len).collect();
            holds(&format!("period {period} len {len}"), &tiled)?;
            let mut odd = tiled;
            if let Some(last) = odd.last_mut() {
                *last ^= 0x5a;
            }
            holds(
                &format!("period {period} len {len} with a last odd byte"),
                &odd,
            )?;
        }
    }
    for gap in [0_usize, 3, 1000] {
        let block = drawn(7, 3000, 0xff);
        let mut echoed = block.clone();
        echoed.extend(drawn(8, gap, 0xff));
        echoed.extend(&block);
        echoed.extend(&block);
        holds(
            &format!("an echo of 3000 bytes after {gap} others"),
            &echoed,
        )?;
    }
    Ok(())
}

/// Every three-byte prefix in the text lands in one hash list, so a list holds
/// hundreds of positions of which almost none match: the search must walk past
/// every stranger and still find the one real copy, nearest first.
#[test]
fn sim_a_text_whose_prefixes_all_collide_still_finds_its_copies() -> Journey {
    let prefixes = colliding_prefixes(400);
    assert!(
        prefixes.len() >= 300,
        "{} colliding prefixes found",
        prefixes.len()
    );
    let mut stream = Seeded::from_seed(0);
    let mut text: Vec<u8> = Vec::new();
    while text.len() < 9000 {
        let pick = prefixes
            .get(stream.index(prefixes.len())?)
            .ok_or("no pick")?;
        for _ in 0..=stream.below(3)? {
            text.extend(pick);
        }
        if stream.below(4)? == 0 {
            text.extend(pick.iter().take(2));
        }
    }
    holds("colliding prefixes", &text)
}
