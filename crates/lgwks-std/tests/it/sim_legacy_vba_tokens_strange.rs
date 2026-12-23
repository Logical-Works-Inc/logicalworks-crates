//! `lgwks_std::legacy::cfb::vba` against the strangest ways a person or an agent
//! meets a copy token: a token nobody wrote on purpose at every position a chunk
//! can hold, a module run through the codec again and again, a container another
//! tool wrote read and written back. Every verdict is held to the second reader
//! (`vba_reader`), which shares no line with the codec. One seed draws every
//! stream; a failure names its seed.

use lgwks_std::legacy::cfb::vba::{self, VbaError};
use lgwks_std::seeded::Seeded;

use crate::seeded_bytes::{below, next_byte, next_bytes};
use crate::seeded_sweep::{SWEEP_SEEDS, seeded_stream};
use crate::vba_reader::{
    ALWAYS_CODES, CHUNK, Op, WIDE, chunk_of, container, fill, lead, offset_bits, read_container,
    replay, said, spec_read_back, unrepeating,
};

/// What every journey here returns.
type Journey = Result<(), Box<dyn std::error::Error>>;

/// One unit of a chunk as it sits in the container.
enum Unit {
    /// A literal byte.
    Literal(u8),
    /// Two token bytes, valid or not.
    Token(u16),
}

/// A compressed chunk of seeded ops that decode to `difference` bytes, then one
/// copy `token` as the next unit, whatever it means there. The container bytes
/// after the signature, and the bytes decoded before the token.
fn ops_then_token(
    state: &mut Seeded,
    difference: usize,
    token: u16,
) -> Result<(Vec<u8>, Vec<u8>), String> {
    let ops = fill(state, difference);
    let mut units: Vec<Unit> = Vec::new();
    let mut at = 0_usize;
    for op in &ops {
        match *op {
            Op::Literal(byte) => {
                units.push(Unit::Literal(byte));
                at = at.saturating_add(1);
            }
            Op::Copy { offset, length } => {
                let bits = offset_bits(at);
                let stored = offset
                    .saturating_sub(1)
                    .unbounded_shl(16_u32.saturating_sub(bits));
                let word = u16::try_from(stored | length.saturating_sub(3))
                    .map_err(|error| error.to_string())?;
                units.push(Unit::Token(word));
                at = at.saturating_add(length);
            }
        }
    }
    units.push(Unit::Token(token));
    let mut data: Vec<u8> = Vec::new();
    for group in units.chunks(8) {
        let mut flags = 0_u8;
        let mut body: Vec<u8> = Vec::new();
        for (bit, unit) in group.iter().enumerate() {
            match *unit {
                Unit::Literal(byte) => body.push(byte),
                Unit::Token(word) => {
                    flags |=
                        1_u8.unbounded_shl(u32::try_from(bit).map_err(|error| error.to_string())?);
                    body.extend_from_slice(&word.to_le_bytes());
                }
            }
        }
        data.push(flags);
        data.extend_from_slice(&body);
    }
    if data.is_empty() || data.len() > CHUNK {
        lgwks_std::trace::debug!(
            len = data.len(),
            "tokens strange: coded bytes overflow one chunk"
        );
        return Err(format!("{} coded bytes cannot be one chunk", data.len()));
    }
    let size = u16::try_from(data.len().saturating_sub(1)).map_err(|error| error.to_string())?;
    let mut chunk = (0xb000_u16 | size).to_le_bytes().to_vec();
    chunk.extend_from_slice(&data);
    Ok((chunk, replay(&ops)))
}

/// The refusal MS-OVBA §2.4.1.3.19.1-2 earns for `token` met after `difference`
/// decoded bytes of a chunk that started the container, or `None` when the token
/// is a copy that fits: worked out here from the layout tables alone.
fn expected_refusal(difference: usize, token: u16) -> Option<VbaError> {
    if difference == 0 {
        return Some(VbaError::BadOffset {
            at: 0,
            offset: usize::from(token.unbounded_shr(12)).saturating_add(1),
        });
    }
    let bits = offset_bits(difference);
    let length_mask = u16::MAX.unbounded_shr(bits);
    let offset = usize::from((token & !length_mask).unbounded_shr(16_u32.saturating_sub(bits)))
        .saturating_add(1);
    let length = usize::from(token & length_mask).saturating_add(3);
    if offset > difference {
        Some(VbaError::BadOffset {
            at: difference,
            offset,
        })
    } else if difference.saturating_add(length) > CHUNK {
        Some(VbaError::ChunkTooLong { at: difference })
    } else {
        None
    }
}

/// What the codec and the second reader each say about `coded`, which must
/// agree with each other and with the refusal the layout tables name: both
/// refuse that way, or both give the same bytes.
fn verdicts_agree(coded: &[u8], difference: usize, token: u16, story: &str) -> Journey {
    let codec = vba::decompress(coded, &WIDE);
    let reader = read_container(coded);
    let expected = expected_refusal(difference, token);
    assert_eq!(
        codec.as_ref().err(),
        expected.as_ref(),
        "{story}: the codec's verdict: {}",
        said(&codec)
    );
    match (codec.as_ref(), reader.as_ref()) {
        (Ok(bytes), Ok(seen)) => assert_eq!(
            bytes, &seen.source,
            "{story}: the codec and the second reader must read the same bytes"
        ),
        (Err(_), Err(_)) => {}
        _ => {
            lgwks_std::trace::debug!(%story, "tokens strange: the codec and the second reader disagree");
            return Err(format!(
                "{story}: the codec said {} and the second reader said {:?}",
                said(&codec),
                reader.as_ref().map(|seen| seen.source.len())
            )
            .into());
        }
    }
    Ok(())
}

/// Positions in a chunk: every one below 32, each within two of a power of two,
/// where a token's halves change width and where the chunk ends, and every 16th.
fn positions() -> impl Iterator<Item = usize> {
    (0..=CHUNK).filter(|&at| {
        let edge = (at.saturating_sub(2)..=at.saturating_add(2)).any(usize::is_power_of_two);
        edge || at < 32 || at.rem_euclid(16) == 0
    })
}

/// A token nobody wrote on purpose, across a chunk: the all-zero token, the
/// all-one token, the ends of each half and seeded words. The codec and the
/// second reader read the same bytes or refuse together, and a refusal is for
/// the token (its offset, or a chunk grown past 4 KiB).
#[test]
fn sim_an_unwritten_token_across_a_chunk_is_read_as_the_standard_reads_it() -> Journey {
    for seed in SWEEP_SEEDS.iter().take(2) {
        let mut state = seeded_stream(*seed);
        for difference in positions() {
            let mut tokens: Vec<u16> = vec![0x0000, 0xffff, 0x0001, 0x8000, 0x7fff, 0xf000];
            for _ in 0..4 {
                let low = u16::from(next_byte(&mut state));
                let high = u16::from(next_byte(&mut state));
                tokens.push(low | high.unbounded_shl(8));
            }
            for token in tokens {
                let (chunk, _) = ops_then_token(&mut state, difference, token)?;
                let coded = container(&[&chunk]);
                verdicts_agree(
                    &coded,
                    difference,
                    token,
                    &format!("seed {seed:#x}, {difference} bytes then token {token:#06x}"),
                )?;
            }
        }
    }
    Ok(())
}

/// The token whose offset is exactly the room behind it and whose length is the
/// shortest is read at every position; one distance further back is refused,
/// naming the output place and the distance.
#[test]
fn sim_the_widest_reach_at_each_position_is_read_and_one_more_is_refused_by_name() -> Journey {
    let mut state = seeded_stream(0x0DD_70C3);
    for difference in 1..=CHUNK {
        let bits = offset_bits(difference);
        let shift = 16_u32.saturating_sub(bits);
        let stored = difference.saturating_sub(1);
        let token =
            u16::try_from(stored.unbounded_shl(shift)).map_err(|error| error.to_string())?;
        let (chunk, before) = ops_then_token(&mut state, difference, token)?;
        let read = vba::decompress(&container(&[&chunk]), &WIDE);
        let room = CHUNK.saturating_sub(difference);
        if room >= 3 {
            let mut expected = before;
            for _ in 0..3_usize {
                let byte = expected
                    .get(expected.len().saturating_sub(difference))
                    .copied()
                    .ok_or("the copy source")?;
                expected.push(byte);
            }
            assert_eq!(
                read.as_ref().ok(),
                Some(&expected),
                "position {difference}: the widest reach of three bytes: {}",
                said(&read)
            );
        } else {
            assert!(
                matches!(read, Err(VbaError::ChunkTooLong { at }) if at == difference),
                "position {difference}: no room for a copy of three: {}",
                said(&read)
            );
        }
        if difference < 1_usize.unbounded_shl(bits) {
            let far = u16::try_from(difference.unbounded_shl(shift))
                .map_err(|error| error.to_string())?;
            let (far_chunk, _) = ops_then_token(&mut state, difference, far)?;
            let far_read = vba::decompress(&container(&[&far_chunk]), &WIDE);
            let asked = difference.saturating_add(1);
            assert!(
                matches!(
                    far_read,
                    Err(VbaError::BadOffset { at, offset }) if at == difference && offset == asked
                ),
                "position {difference}: one byte past the window must be BadOffset naming \
                 output {difference} and distance {asked}: {}",
                said(&far_read)
            );
        }
    }
    Ok(())
}

/// A module that goes through the codec ten times in a row, as an agent that
/// retries on any doubt would run it: the first pass may add the padding the
/// standard asks for, and no pass after it changes a single byte.
#[test]
fn sim_a_module_run_through_the_codec_ten_times_settles_after_the_first_pass() -> Journey {
    let mut state = seeded_stream(0x10_7157);
    let mut sources: Vec<Vec<u8>> = Vec::new();
    for size in [
        0_usize,
        1,
        ALWAYS_CODES,
        ALWAYS_CODES.saturating_add(1),
        CHUNK.saturating_sub(1),
        CHUNK,
        CHUNK.saturating_add(ALWAYS_CODES.saturating_add(1)),
    ] {
        sources.push(unrepeating(&mut state, size));
        sources.push(next_bytes(&mut state, size));
        sources.push(vec![next_byte(&mut state); size]);
    }
    for source in &sources {
        let first = vba::decompress(&vba::compress(source, &WIDE)?, &WIDE)?;
        assert_eq!(
            first.get(..source.len()),
            Some(source.as_slice()),
            "a module of {} bytes comes back whole, then at most zero padding",
            source.len()
        );
        assert!(
            first
                .get(source.len()..)
                .is_some_and(|padding| padding.iter().all(|byte| *byte == 0)),
            "only zero padding may follow a module of {} bytes",
            source.len()
        );
        let mut current = first.clone();
        for round in 1..10_usize {
            let again = vba::decompress(&vba::compress(&current, &WIDE)?, &WIDE)?;
            assert_eq!(
                again,
                first,
                "a module of {} bytes: round {round} changed what round one settled on",
                source.len()
            );
            current = again;
        }
    }
    Ok(())
}

/// A container another tool wrote, with copies at every width and a chunk of
/// every size, is read, written back by this codec and read again: the module
/// is the same each time, and the second writing is the first writing.
#[test]
fn sim_a_foreign_container_comes_back_the_same_module_after_a_rewrite() -> Journey {
    for seed in SWEEP_SEEDS {
        let mut state = seeded_stream(seed);
        for round in 0..24_usize {
            let chunks = below(&mut state, 3).saturating_add(1);
            let mut parts: Vec<Vec<u8>> = Vec::new();
            let mut module: Vec<u8> = Vec::new();
            if round.rem_euclid(5) == 4 {
                let (raw, bytes) = lead(1, &mut state)?;
                parts.push(raw);
                module.extend_from_slice(&bytes);
            }
            for index in 0..chunks {
                let last = index.saturating_add(1) == chunks;
                let target = if last {
                    below(&mut state, ALWAYS_CODES).saturating_add(1)
                } else {
                    CHUNK
                };
                let ops = fill(&mut state, target);
                parts.push(chunk_of(&ops)?);
                module.extend_from_slice(&replay(&ops));
            }
            let refs: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
            let foreign = container(&refs);
            let story = format!("seed {seed:#x} round {round}");
            let read = vba::decompress(&foreign, &WIDE)?;
            assert_eq!(read, module, "{story}: the foreign container's module");
            let written = vba::compress(&read, &WIDE)?;
            assert_eq!(
                read_container(&written)?.source,
                module,
                "{story}: the second reader reads back what the codec wrote"
            );
            assert_eq!(
                vba::compress(&vba::decompress(&written, &WIDE)?, &WIDE)?,
                written,
                "{story}: writing a module the codec wrote gives the same container"
            );
        }
    }
    Ok(())
}

/// One byte of a module changed anywhere, as an agent edits a macro in place: the
/// matches shift across every width edge, and the module still comes back.
#[test]
fn sim_a_one_byte_edit_anywhere_in_a_module_still_round_trips() -> Journey {
    for seed in SWEEP_SEEDS.iter().take(2) {
        let mut state = seeded_stream(*seed);
        let period = below(&mut state, 40).saturating_add(2);
        let cycle = next_bytes(&mut state, period);
        let base: Vec<u8> = cycle.iter().copied().cycle().take(9000).collect();
        let mut at = 0_usize;
        while at < base.len() {
            let mut edited = base.clone();
            if let Some(slot) = edited.get_mut(at) {
                *slot = slot.wrapping_add(1);
            }
            let coded = vba::compress(&edited, &WIDE)?;
            let seen = read_container(&coded)?;
            let last_raw = seen
                .shapes
                .last()
                .is_some_and(|shape| shape.header & 0x8000 == 0);
            let expected = spec_read_back(&edited, last_raw)?;
            assert_eq!(
                seen.source, expected,
                "seed {seed:#x}, period {period}, edit at {at}: the second reader's module"
            );
            assert_eq!(
                vba::decompress(&coded, &WIDE)?,
                expected,
                "seed {seed:#x}, period {period}, edit at {at}: the codec's module"
            );
            at = at.saturating_add(below(&mut state, 97).saturating_add(1));
        }
    }
    Ok(())
}
