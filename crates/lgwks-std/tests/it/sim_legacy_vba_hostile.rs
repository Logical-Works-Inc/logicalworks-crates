//! `lgwks_std::legacy::cfb::vba` against hostile containers and ceilings, held
//! to a second reader (`vba_reader`) written from MS-OVBA, not from the codec.
//! One seed draws every stream; a failure names its seed.

use lgwks_std::legacy::cfb::vba::{self, VbaError};
use lgwks_std::legacy::limits::{LimitError, Limits};

use crate::seeded_bytes::{below, next_byte, next_bytes};
use crate::seeded_sweep::{SWEEP_SEEDS, seeded_stream};
use crate::vba_reader::{
    WIDE, container, fill, lead, read_container, replay, said, unrepeating, word_at,
};

/// What every journey here returns.
type Journey = Result<(), Box<dyn std::error::Error>>;

/// The ceilings hold at the exact byte on both sides, for the container read
/// and the container written, whatever the module holds.
#[test]
fn sim_ceilings_hold_at_the_exact_edge_for_every_shape_of_module() -> Journey {
    // An agent retries with the ceiling one byte lower each time.
    let mut state = seeded_stream(0xCE11_1270);
    let mut shapes: Vec<Vec<u8>> = vec![
        Vec::new(),
        vec![0x41],
        vec![0; 5000],
        next_bytes(&mut state, 5000),
        unrepeating(&mut state, 4100),
    ];
    let ops = fill(&mut state, 3000);
    shapes.push(replay(&ops));
    for source in &shapes {
        let coded = vba::compress(source, &WIDE)?;
        let (module, size) = (source.len(), coded.len());
        let floor = module.max(size);
        for ceiling in [floor.saturating_sub(1), floor, floor.saturating_add(1)] {
            let limits = Limits::new(ceiling, 1024, 4096, 8, 64 << 20);
            let read = vba::compress(source, &limits);
            if ceiling >= floor {
                assert_eq!(
                    read.as_ref().ok(),
                    Some(&coded),
                    "module {module}, container {size}, ceiling {ceiling}: a ceiling at or past both is admitted: {}",
                    said(&read)
                );
            } else {
                assert!(
                    matches!(
                        read,
                        Err(VbaError::Limit(LimitError::TooManyBytes { limit, seen }))
                            if limit == ceiling && seen > ceiling
                    ),
                    "module {module}, container {size}, ceiling {ceiling}: one under the larger of the two is refused as bytes: {}",
                    said(&read)
                );
            }
        }
        for ceiling in [size.saturating_sub(1), size, size.saturating_add(1)] {
            let limits = Limits::new(ceiling, 1024, 4096, 8, 64 << 20);
            let read = vba::decompress(&coded, &limits);
            if ceiling >= size {
                assert_eq!(
                    read.as_ref().ok(),
                    Some(source),
                    "container {size}, byte ceiling {ceiling}: admitted whole"
                );
            } else {
                assert_eq!(
                    read,
                    Err(VbaError::Limit(LimitError::TooManyBytes {
                        limit: ceiling,
                        seen: size,
                    })),
                    "container {size}, byte ceiling {ceiling}: refused for its size before it is read"
                );
            }
        }
        for ceiling in [module.saturating_sub(1), module, module.saturating_add(1)] {
            let limits = Limits::new(64 << 20, 1024, 4096, 8, ceiling);
            let read = vba::decompress(&coded, &limits);
            if ceiling >= module {
                assert_eq!(
                    read.as_ref().ok(),
                    Some(source),
                    "module {module}, output ceiling {ceiling}: admitted whole"
                );
            } else {
                assert!(
                    matches!(
                        read,
                        Err(VbaError::Limit(LimitError::TooMuchOutput { limit, seen }))
                            if limit == ceiling && seen > ceiling
                                && seen <= ceiling.saturating_add(4098)
                    ),
                    "module {module}, output ceiling {ceiling}: refused within one copy of the ceiling: {}",
                    said(&read)
                );
            }
        }
    }
    Ok(())
}

/// A container is its chunks and nothing between them: any chunks of any
/// containers, in any order, repeated or dropped, read as each read alone.
#[test]
fn sim_chunks_are_independent_of_where_they_sit() -> Journey {
    for seed in SWEEP_SEEDS {
        let mut state = seeded_stream(seed);
        let mut pool: Vec<Vec<u8>> = Vec::new();
        for _ in 0..4 {
            let length = below(&mut state, 14_000).saturating_add(1);
            let mut source = next_bytes(&mut state, length);
            let mask = next_byte(&mut state) & 0x0f;
            for byte in source.iter_mut().skip(length.saturating_div(3)) {
                *byte &= mask;
            }
            let coded = vba::compress(&source, &WIDE)?;
            let seen = read_container(&coded)?;
            let rest = coded.get(1..).ok_or("no signature")?;
            for shape in &seen.shapes {
                pool.push(rest.get(shape.start..shape.end).ok_or("a chunk")?.to_vec());
            }
        }
        for round in 0..200_usize {
            let count = below(&mut state, 7).saturating_add(1);
            let mut expected: Vec<u8> = Vec::new();
            let mut whole = vec![0x01];
            for _ in 0..count {
                let chunk = pool.get(below(&mut state, pool.len())).ok_or("a pool")?;
                expected.extend_from_slice(&vba::decompress(&container(&[chunk]), &WIDE)?);
                whole.extend_from_slice(chunk);
            }
            let read = vba::decompress(&whole, &WIDE);
            assert_eq!(
                read.as_ref().ok(),
                Some(&expected),
                "seed {seed:#x} round {round}: {count} chunks in any order read as each does alone: {}",
                said(&read)
            );
            assert_eq!(
                read_container(&whole).map(|seen| seen.source).ok(),
                Some(expected),
                "seed {seed:#x} round {round}: the second reader must agree"
            );
        }
    }
    Ok(())
}

/// Headers rewritten, chunks dropped, doubled and swapped, a cut, a padding of
/// zeros: the codec and the second reader give the same verdict and the same
/// bytes, and both verdicts happen.
#[test]
fn sim_rewritten_chunk_headers_agree_with_the_second_reader() -> Journey {
    let mut accepted = 0_usize;
    let mut refused = 0_usize;
    for seed in SWEEP_SEEDS {
        let mut state = seeded_stream(seed);
        for round in 0..250_usize {
            let length = below(&mut state, 13_000).saturating_add(1);
            let mut source = next_bytes(&mut state, length);
            let mask = next_byte(&mut state) & 0x07;
            for byte in source.iter_mut().skip(length.saturating_div(4)) {
                *byte &= mask;
            }
            let good = vba::compress(&source, &WIDE)?;
            let seen = read_container(&good)?;
            let rest = good.get(1..).ok_or("no signature")?;
            let mut chunks: Vec<Vec<u8>> = Vec::new();
            for shape in &seen.shapes {
                chunks.push(rest.get(shape.start..shape.end).ok_or("a chunk")?.to_vec());
            }
            let kind = below(&mut state, 10);
            let victim = below(&mut state, chunks.len());
            let mut tail: Vec<u8> = Vec::new();
            match kind {
                0..=3 => {
                    if let Some(chunk) = chunks.get_mut(victim) {
                        let header = word_at(chunk, 0)?;
                        let changed = match kind {
                            0 => {
                                (header & 0x8fff)
                                    | u16::try_from(below(&mut state, 8))?.unbounded_shl(12)
                            }
                            1 => header ^ 0x8000,
                            2 => {
                                let wiggle = u16::try_from(below(&mut state, 3).saturating_add(1))?;
                                (header & 0xf000) | (header.wrapping_add(wiggle) & 0x0fff)
                            }
                            _ => u16::try_from(below(&mut state, 65_536))?,
                        };
                        chunk.splice(0..2, changed.to_le_bytes());
                    }
                }
                4 => {
                    let _gone = chunks.swap_remove(victim);
                }
                5 => {
                    let copy = chunks.get(victim).ok_or("a chunk")?.clone();
                    chunks.insert(victim, copy);
                }
                6 => {
                    let other = below(&mut state, chunks.len());
                    chunks.swap(victim, other);
                }
                7 => {
                    let count = below(&mut state, 4).saturating_add(1);
                    tail = next_bytes(&mut state, count);
                }
                8 => tail = vec![0; below(&mut state, 5).saturating_add(1)],
                _ => {}
            }
            let mut data = vec![0x01];
            for chunk in &chunks {
                data.extend_from_slice(chunk);
            }
            data.extend_from_slice(&tail);
            if kind == 9 {
                data.truncate(below(&mut state, data.len()).saturating_add(1));
            }
            let read = vba::decompress(&data, &WIDE);
            match (read_container(&data), read.as_ref()) {
                (Ok(model), Ok(bytes)) => {
                    assert_eq!(
                        &model.source, bytes,
                        "seed {seed:#x} round {round} kind {kind}: both accept, so both must give the same bytes"
                    );
                    accepted = accepted.saturating_add(1);
                }
                (Err(_), Err(_)) => refused = refused.saturating_add(1),
                (model, _) => {
                    return Err(format!(
                        "seed {seed:#x} round {round} kind {kind}: the second reader says {:?}, the codec {}",
                        model.map(|seen| seen.source.len()),
                        said(&read)
                    )
                    .into());
                }
            }
        }
    }
    assert!(
        accepted > 100 && refused > 100,
        "the rewrites must reach both verdicts: {accepted} accepted, {refused} refused"
    );
    Ok(())
}

/// A module that is itself a container, four layers deep, comes back layer by
/// layer: its bytes look like headers and flags and are only bytes.
#[test]
fn sim_a_container_stored_in_a_container_comes_back_layer_by_layer() -> Journey {
    let mut state = seeded_stream(0x1A7E_5000);
    let mut layers: Vec<Vec<u8>> = vec![
        b"Attribute VB_Name = \"Module1\"\r\nSub Run()\r\n    Shell \"calc\"\r\nEnd Sub\r\n"
            .iter()
            .copied()
            .cycle()
            .take(9000)
            .collect(),
    ];
    for _ in 0..4 {
        let inner = layers.last().ok_or("a layer")?;
        layers.push(vba::compress(inner, &WIDE)?);
    }
    let mut lookalike = vec![0x01, 0x03, 0xb0, 0x02, 0x61, 0x45, 0x00];
    lookalike.extend_from_slice(&next_bytes(&mut state, 64));
    layers.push(lookalike);
    for (depth, layer) in layers.iter().enumerate() {
        let coded = vba::compress(layer, &WIDE)?;
        assert_eq!(
            vba::decompress(&coded, &WIDE)?,
            *layer,
            "layer {depth}: bytes that read as a container must still round-trip as bytes"
        );
        assert_eq!(
            read_container(&coded)?.source,
            *layer,
            "layer {depth}: the second reader must agree"
        );
    }
    Ok(())
}

/// A container cut inside a chunk header, a raw chunk, a compressed payload or
/// a copy token names the byte count needed by that structure, never an
/// absolute container offset.
#[test]
fn sim_truncation_names_the_byte_count_needed_not_an_absolute_offset() -> Journey {
    let mut state = seeded_stream(0x7A11_C0DE);
    for variant in 0..3_usize {
        let (head, _) = lead(variant, &mut state)?;

        let cut_header = container(&[&head, &[0xb0]]);
        let header_at = head.len();
        let read = vba::decompress(&cut_header, &WIDE);
        assert_eq!(
            read,
            Err(VbaError::Truncated {
                offset: header_at,
                need: 2,
            }),
            "variant {variant}: cut chunk header: {}",
            said(&read)
        );
        if let Err(ref error) = read {
            assert_eq!(
                error.to_string(),
                format!("VBA container ends at {header_at} short of 2 bytes"),
                "variant {variant}: cut header message"
            );
        }

        let cut_raw = container(&[&head, &[0xff, 0x3f], &[0x55; 10]]);
        let raw_at = head.len().saturating_add(2);
        let read = vba::decompress(&cut_raw, &WIDE);
        assert_eq!(
            read,
            Err(VbaError::Truncated {
                offset: raw_at,
                need: 4096,
            }),
            "variant {variant}: cut raw chunk: {}",
            said(&read)
        );

        let cut_payload = container(&[&head, &0xb00a_u16.to_le_bytes(), &[0x00, b'a', b'b', b'c']]);
        let payload_at = head.len().saturating_add(2);
        let read = vba::decompress(&cut_payload, &WIDE);
        assert_eq!(
            read,
            Err(VbaError::Truncated {
                offset: payload_at,
                need: 11,
            }),
            "variant {variant}: cut compressed chunk payload: {}",
            said(&read)
        );

        for literals in 1..=4_u32 {
            let mut data = vec![1_u8.unbounded_shl(literals)];
            let count = usize::try_from(literals)?;
            data.extend_from_slice(&next_bytes(&mut state, count));
            data.push(0x10);
            let size = u16::try_from(data.len().saturating_sub(1))?;
            let cut_token = container(&[&head, &(0xb000_u16 | size).to_le_bytes(), &data]);
            let token_at = head
                .len()
                .saturating_add(2)
                .saturating_add(1)
                .saturating_add(count);
            let read = vba::decompress(&cut_token, &WIDE);
            assert_eq!(
                read,
                Err(VbaError::Truncated {
                    offset: token_at,
                    need: 2,
                }),
                "variant {variant}, {literals} literals: cut copy token: {}",
                said(&read)
            );
        }
    }
    Ok(())
}

/// A copy token at the very start of a chunk has no history in the chunk, so
/// its `BadOffset` refusal reports the token's decoded distance back across the
/// 4-bit floor (1..=16, MS-OVBA §2.4.1.3.19.1), never the constant 1.
#[test]
fn sim_a_copy_at_chunk_start_names_the_tokens_distance() -> Journey {
    let mut state = seeded_stream(0x5704_0FF5);
    for variant in 0..3_usize {
        let (head, before) = lead(variant, &mut state)?;
        for distance in 1..=16_usize {
            let stored = u16::try_from(distance.saturating_sub(1))?;
            let token = stored.unbounded_shl(12).to_le_bytes();
            let chunk = [0x02, 0xb0, 0x01, token[0], token[1]];
            let whole = container(&[&head, &chunk]);
            let read = vba::decompress(&whole, &WIDE);
            assert_eq!(
                read,
                Err(VbaError::BadOffset {
                    at: before.len(),
                    offset: distance,
                }),
                "variant {variant}, distance {distance}: {}",
                said(&read)
            );
            if let Err(ref error) = read {
                assert_eq!(
                    error.to_string(),
                    format!(
                        "VBA copy at output {} reaches {distance} back past the window",
                        before.len()
                    ),
                    "variant {variant}, distance {distance}: refusal text"
                );
            }
        }
    }
    Ok(())
}
