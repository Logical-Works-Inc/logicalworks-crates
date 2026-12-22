//! `lgwks_std::legacy::cfb::vba` against the strangest modules a person or an
//! agent hands it, held to tokens assembled by hand from MS-OVBA, to the size
//! an unambiguous module must code to, and to a second reader (`vba_reader`)
//! that shares no line with the codec. One seed draws every stream.

use lgwks_std::legacy::cfb::vba::{self, VbaError};

use crate::seeded_bytes::{below, next_bytes};
use crate::seeded_sweep::{SWEEP_SEEDS, seeded_stream};
use crate::vba_reader::{
    CHUNK, Op, WIDE, chunk_of, container, fill, lead, longest_copy, offset_bits, read_container,
    replay, said, spec_read_back, unrepeating,
};

/// What every journey here returns.
type Journey = Result<(), Box<dyn std::error::Error>>;

/// Copy tokens assembled by hand from the §2.4.1.3.19 tables, at the widths
/// either side of the edges where a codec built on one reading goes wrong.
#[test]
fn sim_hand_assembled_tokens_decode_at_the_width_edges() -> Journey {
    // A person with the specification and a hex editor builds a module by hand.
    let mut sixteen = vec![0x01, 0x14, 0xb0, 0x00];
    sixteen.extend_from_slice(b"abcdefgh");
    sixteen.push(0x00);
    sixteen.extend_from_slice(b"ijklmnop");
    sixteen.extend_from_slice(&[0x01, 0x00, 0xf0]);
    let mut seventeen = vec![0x01, 0x15, 0xb0, 0x00];
    seventeen.extend_from_slice(b"abcdefgh");
    seventeen.push(0x00);
    seventeen.extend_from_slice(b"ijklmnop");
    seventeen.extend_from_slice(&[0x02, b'q', 0x00, 0x80]);
    let alternating: Vec<u8> = b"ab".iter().copied().cycle().take(2082).collect();
    let mut tiled: Vec<u8> = b"abcde".iter().copied().cycle().take(2049).collect();
    tiled.extend_from_slice(b"bcd");
    let vectors: [(&str, Vec<u8>, Vec<u8>); 5] = [
        (
            "sixteen decoded: four offset bits, 0xf000 is sixteen back",
            sixteen,
            b"abcdefghijklmnopabc".to_vec(),
        ),
        (
            "seventeen decoded: five offset bits, 0x8000 is seventeen back",
            seventeen,
            b"abcdefghijklmnopqabc".to_vec(),
        ),
        (
            "2048 decoded: eleven offset bits, 0xffff is 2048 back and 34 long",
            vec![0x01, 0x06, 0xb0, 0x0c, 0x61, 0x62, 0xfb, 0x17, 0xff, 0xff],
            alternating,
        ),
        (
            "2049 decoded: twelve offset bits, 0x7ff0 is 2048 back",
            vec![
                0x01, 0x09, 0xb0, 0x60, 0x61, 0x62, 0x63, 0x64, 0x65, 0xf9, 0x47, 0xf0, 0x7f,
            ],
            tiled,
        ),
        (
            "one decoded: twelve length bits, a copy of 4095 fills the chunk",
            vec![0x01, 0x03, 0xb0, 0x02, 0x61, 0xfc, 0x0f],
            vec![b'a'; CHUNK],
        ),
    ];
    for (story, data, source) in vectors {
        let read = vba::decompress(&data, &WIDE);
        assert_eq!(
            read.as_ref().ok(),
            Some(&source),
            "{story}: the codec read {}",
            said(&read)
        );
        let model = read_container(&data).map(|seen| seen.source);
        assert_eq!(
            model.as_ref().ok(),
            Some(&source),
            "{story}: the hand-built bytes must also read through the second reader: {model:?}"
        );
        let coded = vba::compress(&source, &WIDE)?;
        assert_eq!(
            vba::decompress(&coded, &WIDE)?,
            source,
            "{story}: the codec must give the source back from its own container"
        );
    }
    Ok(())
}

/// Every position a chunk can hold a copy at, with an earlier chunk of each
/// kind in front of it: the widest reach is read, one byte further is refused
/// naming the output place, and one byte past the chunk is too long.
#[test]
fn sim_a_copy_at_every_chunk_position_reaches_exactly_as_far_as_it_may() -> Journey {
    let mut state = seeded_stream(0xC0DE_1270);
    for position in 1..=4093_usize {
        let (head, before) = lead(position, &mut state)?;
        let mut ops = fill(&mut state, position);
        let widest = longest_copy(position).min(CHUNK.saturating_sub(position));
        let middle = below(&mut state, position).saturating_add(1);
        let place = before.len().saturating_add(position);
        for (offset, length) in [(position, 3), (middle, 3), (1, widest)] {
            let mut with = ops.clone();
            with.push(Op::Copy { offset, length });
            let mut expected = before.clone();
            expected.extend_from_slice(&replay(&with));
            let read = vba::decompress(&container(&[&head, &chunk_of(&with)?]), &WIDE);
            assert_eq!(
                read.as_ref().ok(),
                Some(&expected),
                "position {position} copy ({offset}, {length}): {}",
                said(&read)
            );
        }
        if position < 1_usize.unbounded_shl(offset_bits(position)) {
            let mut past = ops.clone();
            past.push(Op::Copy {
                offset: position.saturating_add(1),
                length: 3,
            });
            let read = vba::decompress(&container(&[&head, &chunk_of(&past)?]), &WIDE);
            assert_eq!(
                read,
                Err(VbaError::BadOffset {
                    at: place,
                    offset: position.saturating_add(1),
                }),
                "position {position}: a copy one byte before its own chunk: {}",
                said(&read)
            );
        }
        if CHUNK.saturating_sub(position) < longest_copy(position) {
            ops.push(Op::Copy {
                offset: 1,
                length: CHUNK.saturating_sub(position).saturating_add(1),
            });
            let read = vba::decompress(&container(&[&head, &chunk_of(&ops)?]), &WIDE);
            assert_eq!(
                read,
                Err(VbaError::ChunkTooLong { at: place }),
                "position {position}: a copy one byte past the chunk: {}",
                said(&read)
            );
        }
    }
    Ok(())
}

/// A module that is one byte over and over, in every length that changes how it
/// codes, is as small as the specification lets it be, byte for byte.
#[test]
fn sim_a_flat_module_codes_to_the_floor_the_specification_implies() -> Journey {
    let mut lengths: Vec<usize> = (0..=12).collect();
    lengths.extend([
        4094, 4095, 4096, 4097, 4098, 4099, 4100, 8191, 8192, 8193, 8196,
    ]);
    lengths.extend([12_289, 1 << 20]);
    for byte in [0x00_u8, 0xff, 0x61, 0x01, 0xb0, 0x3f] {
        for &length in &lengths {
            let mut expected = vec![0x01];
            for _ in 0..length.saturating_div(CHUNK) {
                expected.extend_from_slice(&[0x03, 0xb0, 0x02, byte, 0xfc, 0x0f]);
            }
            match length.rem_euclid(CHUNK) {
                0 => {}
                1 => expected.extend_from_slice(&[0x01, 0xb0, 0x00, byte]),
                2 => expected.extend_from_slice(&[0x02, 0xb0, 0x00, byte, byte]),
                3 => expected.extend_from_slice(&[0x03, 0xb0, 0x00, byte, byte, byte]),
                rest => {
                    let [low, high] = u16::try_from(rest.saturating_sub(4))?.to_le_bytes();
                    expected.extend_from_slice(&[0x03, 0xb0, 0x02, byte, low, high]);
                }
            }
            let source = vec![byte; length];
            let coded = vba::compress(&source, &WIDE)?;
            assert_eq!(
                coded,
                expected,
                "{length} bytes of {byte:#04x} must code to one literal and one copy per chunk \
                 ({} bytes, not {})",
                expected.len(),
                coded.len()
            );
            assert_eq!(
                vba::decompress(&coded, &WIDE)?,
                source,
                "{length} bytes of {byte:#04x} must come back"
            );
        }
    }
    Ok(())
}

/// A module that is a short text repeated, at every period that sits on or
/// beside a width edge, in every order the agent asks: read back by the second
/// reader, in whole chunks, and smaller than its source when it repeats enough.
#[test]
fn sim_periodic_modules_read_back_through_the_second_reader() -> Journey {
    let mut periods: Vec<usize> = (1..=40).collect();
    for power in 5..=12_u32 {
        let edge = 1_usize.unbounded_shl(power);
        periods.extend([
            edge.saturating_sub(3),
            edge.saturating_sub(1),
            edge,
            edge.saturating_add(1),
            edge.saturating_add(3),
        ]);
    }
    periods.extend([3000, 3640, 3641, 4095, 4097]);
    for seed in SWEEP_SEEDS {
        let mut state = seeded_stream(seed);
        let mut sources: Vec<(usize, Vec<u8>)> = Vec::new();
        for &period in &periods {
            let block = next_bytes(&mut state, period);
            let short = period.saturating_mul(3).saturating_add(1);
            let long = 12_301_usize.max(period.saturating_mul(2).saturating_add(5));
            for length in [short, long] {
                let tiled: Vec<u8> = block.iter().copied().cycle().take(length).collect();
                sources.push((period, tiled));
            }
        }
        let first: Vec<Vec<u8>> = sources
            .iter()
            .map(|entry| vba::compress(&entry.1, &WIDE))
            .collect::<Result<_, _>>()?;
        for (index, entry) in sources.iter().enumerate().rev() {
            let (period, source) = (&entry.0, &entry.1);
            let coded = vba::compress(source, &WIDE)?;
            assert_eq!(
                first.get(index),
                Some(&coded),
                "seed {seed:#x} period {period}: compressing in another order must give the same bytes"
            );
            let seen = read_container(&coded)
                .map_err(|reason| format!("seed {seed:#x} period {period}: {reason}"))?;
            let last_raw = seen
                .shapes
                .last()
                .is_some_and(|shape| shape.header & 0x8000 == 0);
            let expected = spec_read_back(source, last_raw)
                .map_err(|reason| format!("seed {seed:#x} period {period}: {reason}"))?;
            assert_eq!(
                seen.source,
                expected,
                "seed {seed:#x} period {period} length {}: the second reader must read the source back",
                source.len()
            );
            assert_eq!(
                vba::decompress(&coded, &WIDE)?,
                expected,
                "seed {seed:#x} period {period}: the codec must read its own container"
            );
            if *period <= 2048 {
                let last = seen.shapes.len().saturating_sub(1);
                for (at, shape) in seen.shapes.iter().enumerate() {
                    assert!(
                        at == last || shape.decoded == CHUNK,
                        "seed {seed:#x} period {period}: chunk {at} of {} decodes to {}, and only the last may be short",
                        seen.shapes.len(),
                        shape.decoded
                    );
                    assert!(
                        shape.header & 0x8000 != 0 || shape.header == 0x3fff,
                        "seed {seed:#x} period {period}: a raw chunk's header is {:#06x}",
                        shape.header
                    );
                }
            }
            if *period <= 1024 && source.len() >= 8192 {
                assert!(
                    coded.len().saturating_mul(2) < source.len(),
                    "seed {seed:#x} period {period}: {} source bytes that repeat every {period} must code to under half, not {}",
                    source.len(),
                    coded.len()
                );
            }
        }
    }
    Ok(())
}

/// A module whose last lines are a base64 certificate or a hex blob: bytes with
/// no repeat at all. Every chunk but the last decodes to 4096 (MS-OVBA
/// §2.4.1.1.2), and a tail of 3,641 or more, which coding would grow past 4096
/// bytes, is a raw chunk padded with `0x00` (§2.4.1.3.10): the module comes
/// back followed by exactly that padding, and a shorter tail comes back whole.
#[test]
fn sim_a_module_ending_in_a_blob_keeps_every_chunk_but_the_last_full() -> Journey {
    let mut verdicts: Vec<String> = Vec::new();
    for seed in SWEEP_SEEDS.iter().take(2) {
        let mut state = seeded_stream(*seed);
        for variant in 0..3_usize {
            let head: Vec<u8> = match variant {
                0 => Vec::new(),
                1 => b"Sub Hello()\r\n    MsgBox \"Hi\"\r\nEnd Sub\r\n"
                    .iter()
                    .copied()
                    .cycle()
                    .take(CHUNK)
                    .collect(),
                _ => next_bytes(&mut state, CHUNK.saturating_mul(2)),
            };
            for tail in [3640_usize, 3641, 3700, 3999, 4095] {
                let mut source = head.clone();
                source.extend_from_slice(&unrepeating(&mut state, tail));
                let coded = vba::compress(&source, &WIDE)?;
                let seen = read_container(&coded)?;
                let last = seen.shapes.len().saturating_sub(1);
                for (at, shape) in seen.shapes.iter().enumerate() {
                    if at != last && shape.decoded != CHUNK {
                        verdicts.push(format!(
                            "seed {seed:#x} head {} tail {tail}: chunk {at} of {} decodes to {} bytes, not 4096",
                            head.len(),
                            seen.shapes.len(),
                            shape.decoded
                        ));
                    }
                }
                let padded = tail >= 3641;
                let mut expected = source.clone();
                if padded {
                    expected.resize(head.len().saturating_add(CHUNK), 0);
                }
                assert_eq!(
                    seen.shapes.last().map(|shape| shape.header == 0x3fff),
                    Some(padded),
                    "seed {seed:#x} head {} tail {tail}: only a tail coding would grow is stored raw",
                    head.len()
                );
                assert_eq!(
                    seen.source,
                    expected,
                    "seed {seed:#x} head {} tail {tail}: the module and only the 2.4.1.3.10 padding come back",
                    head.len()
                );
            }
        }
    }
    assert_eq!(
        verdicts,
        Vec::<String>::new(),
        "a reader that holds to the specification refuses a short chunk before the last"
    );
    Ok(())
}

/// A container cut inside a token of a later chunk is refused at a place in
/// that chunk, not at a number that counts the chunk's own bytes from one.
#[test]
fn sim_a_truncated_token_names_a_place_in_the_chunk_that_broke() -> Journey {
    let mut state = seeded_stream(0xBAD0_0F5E);
    for variant in 0..3_usize {
        for literals in 1..=5_u32 {
            let (head, _) = lead(variant, &mut state)?;
            let mut data = vec![1_u8.unbounded_shl(literals)];
            let count = usize::try_from(literals)?.saturating_add(1);
            data.extend_from_slice(&next_bytes(&mut state, count));
            let size = u16::try_from(data.len().saturating_sub(1))?;
            let mut broken = (0xb000_u16 | size).to_le_bytes().to_vec();
            broken.extend_from_slice(&data);
            let whole = container(&[&head, &broken]);
            let read = vba::decompress(&whole, &WIDE);
            let inside = head.len().saturating_add(2);
            assert!(
                matches!(
                    read,
                    Err(VbaError::Truncated { offset, .. })
                        if offset >= inside && offset <= whole.len()
                ),
                "after {} bytes of earlier chunks, {literals} literal(s) then a copy flag with \
                 one byte left must be a truncation at an offset inside the broken chunk \
                 ({inside}..={}): {}",
                head.len(),
                whole.len(),
                said(&read)
            );
        }
    }
    Ok(())
}
