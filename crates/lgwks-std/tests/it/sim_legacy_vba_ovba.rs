//! MS-OVBA §2.4.1 held to the bytes the specification publishes, by a model
//! written from the specification and not from the codec (`vba_model`).
//!
//! The model encodes seeded token streams with the §2.4.1.3.19.3 packing, so
//! the decoder meets containers this crate never wrote, at every copy-token
//! width edge and at every chunk start. A second reading checks what the codec
//! writes. One seed draws every stream; a failure names its seed.

use lgwks_std::legacy::cfb::vba::{self, VbaError};
use lgwks_std::legacy::limits::{LimitError, Limits};

use crate::seeded_bytes::{below, next_byte, next_bytes};
use crate::seeded_sweep::{SWEEP_SEEDS, seeded_stream};
use crate::vba_model::{
    CHUNK, Op, build_chunk, class_of, container, head, prefix, reach, replay, said,
    spec_max_length, spec_walk,
};
use crate::vba_reader::spec_read_back;

/// The bounds every sweep here runs under.
const BOUNDS: Limits = Limits::new(1_048_576, 1024, 4096, 8, 4_194_304);

/// The sources named by a period short enough that every full chunk codes small.
const SMALL_PERIODS: [&str; 8] = [
    "period 1",
    "period 2",
    "period 3",
    "period 7",
    "period 16",
    "period 17",
    "period 255",
    "period 256",
];

/// What every journey here returns.
type Journey = Result<(), Box<dyn std::error::Error>>;

/// The positions where the copy-token width, or the room left in a chunk,
/// changes: each side of every power of two from 16 to 2048, and the end.
const EDGES: [usize; 38] = [
    1, 2, 3, 4, 15, 16, 17, 18, 31, 32, 33, 34, 63, 64, 65, 66, 127, 128, 129, 130, 255, 256, 257,
    258, 511, 512, 513, 514, 1023, 1024, 1025, 1026, 2047, 2048, 2049, 2050, 4090, 4093,
];

/// A macro whose copy lands on each width edge, at each chunk start, decodes
/// to the bytes the specification's token layout names.
#[test]
fn sim_copy_tokens_at_every_width_edge_decode_in_every_chunk() -> Journey {
    for seed in SWEEP_SEEDS {
        let mut state = seeded_stream(seed);
        for variant in 0..3_usize {
            for &position in &EDGES {
                for mode in 0..3_usize {
                    let (lead, mut expected) = prefix(variant, &mut state)?;
                    let room = CHUNK.saturating_sub(position);
                    let widest = spec_max_length(position).min(room);
                    let (offset, length) = match mode {
                        0 => (position, widest),
                        1 => (1, 3),
                        _ => (
                            1_usize.saturating_add(below(&mut state, position)),
                            3_usize.saturating_add(below(&mut state, widest.saturating_sub(2))),
                        ),
                    };
                    let mut ops = reach(&mut state, position);
                    ops.push(Op::Copy { offset, length });
                    let chunk = build_chunk(&ops)?;
                    replay(&mut expected, &ops);
                    let read = vba::decompress(&container(&[&lead, &chunk]), &BOUNDS);
                    assert_eq!(
                        read.as_ref().ok(),
                        Some(&expected),
                        "seed {seed:#x} prefix {variant} position {position} mode {mode} \
                         (copy {length} from {offset} back): {}",
                        said(&read)
                    );
                }
            }
        }
    }
    Ok(())
}

/// A copy that reaches one byte before its own chunk, with the bytes of an
/// earlier chunk right there to be read, is refused, naming the output offset
/// of the token and the distance asked.
#[test]
fn sim_a_copy_never_reaches_into_the_chunk_before() -> Journey {
    let positions = [
        1_usize, 2, 3, 5, 15, 17, 31, 33, 100, 1000, 2047, 2049, 3000, 4000,
    ];
    for seed in SWEEP_SEEDS {
        let mut state = seeded_stream(seed);
        for variant in 0..3_usize {
            for &position in &positions {
                let (lead, before) = prefix(variant, &mut state)?;
                let mut ops = reach(&mut state, position);
                let past = position.saturating_add(1);
                ops.push(Op::Copy {
                    offset: past,
                    length: 3,
                });
                let chunk = build_chunk(&ops)?;
                let read = vba::decompress(&container(&[&lead, &chunk]), &BOUNDS);
                assert_eq!(
                    read,
                    Err(VbaError::BadOffset {
                        at: before.len().saturating_add(position),
                        offset: past,
                    }),
                    "seed {seed:#x} prefix {variant} position {position}: {}",
                    said(&read)
                );
            }
        }
    }
    let first_token = build_chunk(&[Op::Copy {
        offset: 1,
        length: 3,
    }])?;
    for variant in 0..3_usize {
        let mut state = seeded_stream(0x0A11);
        let (lead, before) = prefix(variant, &mut state)?;
        let read = vba::decompress(&container(&[&lead, &first_token]), &BOUNDS);
        assert!(
            matches!(&read, Err(VbaError::BadOffset { at, .. }) if *at == before.len()),
            "prefix {variant}: a copy as the first unit of a chunk has nothing to copy: {}",
            said(&read)
        );
    }
    Ok(())
}

/// A chunk header whose signature bits are not `0b011` is refused as such at
/// the header's own place, whatever follows it and whichever flag it carries,
/// before anything it claims is read; a header with the signature and no
/// payload is a truncation instead.
#[test]
fn sim_a_bad_chunk_signature_is_refused_at_its_own_header() -> Journey {
    for seed in SWEEP_SEEDS {
        let mut state = seeded_stream(seed);
        let source = next_bytes(&mut state, 5000);
        let good = vba::compress(&source, &BOUNDS)?;
        let walk = spec_walk(&good).map_err(|class| format!("{class:?}"))?;
        for &(end, _) in &walk.ends {
            for signature in (0_u16..8).filter(|signature| *signature != 0b011) {
                for flag in [0_u16, 1] {
                    for payload in [0_usize, 3, 5000] {
                        let size = u16::try_from(below(&mut state, 4096))?;
                        let header = flag.unbounded_shl(15) | signature.unbounded_shl(12) | size;
                        let mut data = head(&good, end)?;
                        data.extend_from_slice(&header.to_le_bytes());
                        data.extend_from_slice(&next_bytes(&mut state, payload));
                        let read = vba::decompress(&data, &BOUNDS);
                        assert_eq!(
                            read,
                            Err(VbaError::BadChunkHeader {
                                offset: end.saturating_sub(1),
                                header,
                            }),
                            "seed {seed:#x} header {header:#06x} after {end} bytes, \
                             {payload} payload bytes: {}",
                            said(&read)
                        );
                    }
                }
            }
            let shown = VbaError::BadChunkHeader {
                offset: 7,
                header: 0x8003,
            };
            assert_eq!(
                shown.to_string(),
                "VBA chunk header 0x8003 at 7 lacks the 0b011 signature",
                "the refusal a person reads names the header, its place and the rule"
            );
            for header in [0xb004_u16, 0x3fff] {
                let mut data = head(&good, end)?;
                data.extend_from_slice(&header.to_le_bytes());
                let read = vba::decompress(&data, &BOUNDS);
                assert!(
                    matches!(read, Err(VbaError::Truncated { .. })),
                    "seed {seed:#x}: a signed header {header:#06x} with no payload is a truncation: {}",
                    said(&read)
                );
            }
        }
    }
    Ok(())
}

/// A module cut short anywhere is refused or, at a chunk boundary, is exactly
/// the chunks that came whole: never a half-decoded chunk, never a panic.
#[test]
fn sim_a_container_cut_anywhere_is_refused_or_whole_chunks() -> Journey {
    let published: [&[u8]; 3] = [
        &[
            0x01, 0x19, 0xb0, 0x00, 0x61, 0x62, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x00, 0x69,
            0x6a, 0x6b, 0x6c, 0x6d, 0x6e, 0x6f, 0x70, 0x00, 0x71, 0x72, 0x73, 0x74, 0x75, 0x76,
            0x2e,
        ],
        &[
            0x01, 0x2f, 0xb0, 0x00, 0x23, 0x61, 0x61, 0x61, 0x62, 0x63, 0x64, 0x65, 0x82, 0x66,
            0x00, 0x70, 0x61, 0x67, 0x68, 0x69, 0x6a, 0x01, 0x38, 0x08, 0x61, 0x6b, 0x6c, 0x00,
            0x20, 0x6d, 0x6e, 0x6f, 0x70, 0x06, 0x71, 0x02, 0x70, 0x04, 0x00, 0x72, 0x73, 0x74,
            0x75, 0x76, 0x10, 0x77, 0x78, 0x79, 0x7a, 0x00, 0x2c,
        ],
        &[0x01, 0x03, 0xb0, 0x02, 0x61, 0x45, 0x00],
    ];
    let mut containers: Vec<Vec<u8>> = published.iter().map(|each| each.to_vec()).collect();
    for seed in SWEEP_SEEDS {
        let mut state = seeded_stream(seed);
        for length in [4095_usize, 4096, 4097, 8200, 9000] {
            let mut source = next_bytes(&mut state, length);
            if let Some(tail) = source.get_mut(length.saturating_sub(2000)..) {
                for byte in tail {
                    *byte &= 0x03;
                }
            }
            containers.push(vba::compress(&source, &BOUNDS)?);
        }
    }
    assert_eq!(
        vba::decompress(&[], &BOUNDS),
        Err(VbaError::BadSignature { byte: None })
    );
    for data in &containers {
        let walk = spec_walk(data).map_err(|class| format!("{class:?}"))?;
        for cut in 1..data.len() {
            let Some(shorter) = data.get(..cut) else {
                continue;
            };
            let read = vba::decompress(shorter, &BOUNDS);
            let whole = if cut == 1 {
                Some(0)
            } else {
                walk.ends
                    .iter()
                    .find(|pair| pair.0 == cut)
                    .map(|pair| pair.1)
            };
            match whole {
                Some(out) => assert_eq!(
                    read.as_ref().ok().map(Vec::as_slice),
                    walk.out.get(..out),
                    "a cut at the chunk boundary {cut} of {} must read the whole chunks before it",
                    data.len()
                ),
                None => assert!(
                    matches!(read, Err(VbaError::Truncated { .. })),
                    "a cut at {cut} of {} bytes, inside a chunk, must be a truncation: {}",
                    data.len(),
                    said(&read)
                ),
            }
        }
    }
    Ok(())
}

/// Mutated containers, a bit flipped, a byte dropped, a header rewritten, are
/// read as the specification model reads them: the same bytes, or the same
/// kind of refusal.
#[test]
fn sim_mutated_containers_agree_with_the_specification_model() -> Journey {
    let mut compared = 0_usize;
    let mut accepted = 0_usize;
    for seed in SWEEP_SEEDS {
        let mut state = seeded_stream(seed);
        for round in 0..300_usize {
            let length = 1_usize.saturating_add(below(&mut state, 9000));
            let mut source = next_bytes(&mut state, length);
            for byte in &mut source {
                *byte &= 0x07;
            }
            let mut data = vba::compress(&source, &BOUNDS)?;
            for _ in 0..1_usize.saturating_add(below(&mut state, 3)) {
                let at = below(&mut state, data.len());
                match below(&mut state, 6) {
                    0 => {
                        if let Some(byte) = data.get_mut(at) {
                            *byte ^= 1_u8.unbounded_shl(u32::try_from(below(&mut state, 8))?);
                        }
                    }
                    1 => {
                        if let Some(byte) = data.get_mut(at) {
                            *byte = next_byte(&mut state);
                        }
                    }
                    2 => data.truncate(at),
                    3 => {
                        let end = at.saturating_add(1).min(data.len());
                        let dropped = data.drain(at.min(end)..end).count();
                        if dropped > 1 {
                            return Err("one byte drops at most one byte".into());
                        }
                    }
                    4 => data.insert(at, next_byte(&mut state)),
                    _ => {
                        if let Some(byte) = data.get_mut(at) {
                            *byte = byte.wrapping_add(1);
                        }
                    }
                }
            }
            let model = spec_walk(&data);
            let read = vba::decompress(&data, &BOUNDS);
            match (model, read.as_ref()) {
                (Ok(walk), Ok(bytes)) => {
                    assert_eq!(
                        &walk.out, bytes,
                        "seed {seed:#x} round {round}: both accept, and must agree on the bytes"
                    );
                    compared = compared.saturating_add(1);
                    accepted = accepted.saturating_add(1);
                }
                (Err(class), Err(error)) => {
                    assert_eq!(
                        Some(class),
                        class_of(error),
                        "seed {seed:#x} round {round}: the model refuses as {class:?}, the codec says {error}"
                    );
                    compared = compared.saturating_add(1);
                }
                (model, _) => {
                    return Err(format!(
                        "seed {seed:#x} round {round}: the model says {:?}, the codec {}",
                        model.map(|walk| walk.out.len()),
                        said(&read)
                    )
                    .into());
                }
            }
        }
    }
    assert!(
        compared > 600 && accepted > 20,
        "the mutations must reach both verdicts: {compared} compared, {accepted} accepted"
    );
    Ok(())
}

/// A raw chunk holds 4096 bytes and its size field says so (MS-OVBA §2.4.1.1.5),
/// so a header with any other size is refused at its own place: a reader that
/// believed the field would read different source from the same container.
#[test]
fn sim_a_raw_chunk_of_another_size_is_refused() -> Journey {
    for seed in SWEEP_SEEDS {
        let mut state = seeded_stream(seed);
        let source = next_bytes(&mut state, 4096);
        for size in [
            0_u16,
            1,
            2,
            2047,
            4094,
            u16::try_from(below(&mut state, 4095))?,
            4095,
        ] {
            let header = 0x3000 | size;
            let mut data = vec![0x01];
            data.extend_from_slice(&header.to_le_bytes());
            data.extend_from_slice(&source);
            let wanted = if size == 4095 {
                Ok(source.clone())
            } else {
                Err(VbaError::BadRawSize { offset: 0, header })
            };
            let read = vba::decompress(&data, &BOUNDS);
            assert_eq!(read, wanted, "seed {seed:#x} size {size}: {}", said(&read));
        }
    }
    let shown = VbaError::BadRawSize {
        offset: 7,
        header: 0x3000,
    };
    assert_eq!(
        shown.to_string(),
        "VBA raw chunk header 0x3000 at 7 is not 0x3fff"
    );
    Ok(())
}

/// A chunk that decodes past 4096 bytes is no chunk (MS-OVBA §2.4.1.1.2): one
/// literal and one long copy, a literal after a full chunk, a copy after a
/// full chunk. The same chunk cut at exactly 4096 bytes is read, so the
/// refusal is for the length and for nothing else.
#[test]
fn sim_a_chunk_that_outgrows_4096_bytes_is_refused() -> Journey {
    let full = [
        Op::Literal(b'a'),
        Op::Copy {
            offset: 1,
            length: 4095,
        },
    ];
    let mut expected = Vec::new();
    replay(&mut expected, &full);
    assert_eq!(expected.len(), CHUNK);
    assert_eq!(
        vba::decompress(&container(&[&build_chunk(&full)?]), &BOUNDS),
        Ok(expected),
        "a chunk of exactly 4096 bytes is the control: it must be read"
    );
    let grown: [(&str, usize, Vec<Op>); 4] = [
        (
            "one long copy past the end",
            1,
            vec![
                Op::Literal(b'a'),
                Op::Copy {
                    offset: 1,
                    length: 4098,
                },
            ],
        ),
        (
            "a literal after a full chunk",
            4096,
            vec![full[0], full[1], Op::Literal(b'b')],
        ),
        (
            "a copy after a full chunk",
            4096,
            vec![
                full[0],
                full[1],
                Op::Copy {
                    offset: 4096,
                    length: 3,
                },
            ],
        ),
        (
            "a copy that straddles the end",
            4095,
            vec![
                Op::Literal(b'a'),
                Op::Copy {
                    offset: 1,
                    length: 4094,
                },
                Op::Copy {
                    offset: 1,
                    length: 18,
                },
            ],
        ),
    ];
    for (story, at, ops) in grown {
        let read = vba::decompress(&container(&[&build_chunk(&ops)?]), &BOUNDS);
        assert_eq!(
            read,
            Err(VbaError::ChunkTooLong { at }),
            "{story}: a chunk past 4096 decoded bytes must be refused where it passes them, and it gave {}",
            said(&read)
        );
    }
    assert_eq!(
        VbaError::ChunkTooLong { at: 4096 }.to_string(),
        "VBA chunk decodes past 4096 bytes at output 4096"
    );
    Ok(())
}

/// Whatever the codec writes, the model reads back as the source, chunk by
/// chunk within 4096 bytes, every raw chunk headed `0x3fff`, and the codec
/// itself gives the source back exactly, with no zero padding, at the sizes
/// where coding, raw storage and splitting trade places.
#[test]
fn sim_compress_writes_what_the_specification_reads() -> Journey {
    let mut sizes: Vec<usize> = vec![
        0, 1, 2, 3, 4, 5, 17, 255, 4095, 4096, 4097, 4098, 8192, 8193,
    ];
    sizes.extend(3636..=3650);
    sizes.extend(4088..=4100);
    for seed in SWEEP_SEEDS.iter().take(2) {
        let mut state = seeded_stream(*seed);
        let mut sources: Vec<(String, Vec<u8>)> = Vec::new();
        for &size in &sizes {
            sources.push((format!("random {size}"), next_bytes(&mut state, size)));
        }
        for &size in &[3_usize, 4097, 8193, 12_289] {
            sources.push((format!("zeros {size}"), vec![0; size]));
            let letters = next_bytes(&mut state, size)
                .into_iter()
                .map(|byte| byte & 0x03)
                .collect();
            sources.push((format!("four letters {size}"), letters));
        }
        for &period in &[1_usize, 2, 3, 7, 16, 17, 255, 256, 2049, 4095, 4096, 4097] {
            let cycle = next_bytes(&mut state, period);
            let tiled = cycle.iter().copied().cycle().take(12_301).collect();
            sources.push((format!("period {period}"), tiled));
        }
        let block = next_bytes(&mut state, 3000);
        let mut echoed = block.clone();
        echoed.extend_from_slice(&next_bytes(&mut state, 1000));
        echoed.extend_from_slice(&block);
        echoed.extend_from_slice(&block);
        sources.push((String::from("an echo 3000 and 4000 back"), echoed));
        for entry in &sources {
            let (story, source) = (&entry.0, &entry.1);
            let coded = vba::compress(source, &BOUNDS)?;
            assert_eq!(
                vba::compress(source, &BOUNDS)?,
                coded,
                "seed {seed:#x} {story}: compressing twice must give the same bytes"
            );
            let walk = spec_walk(&coded);
            let last_raw = walk
                .as_ref()
                .ok()
                .and_then(|each| each.headers.last())
                .is_some_and(|header| header & 0x8000 == 0);
            let expected = spec_read_back(source, last_raw)
                .map_err(|reason| format!("seed {seed:#x} {story}: {reason}"))?;
            assert_eq!(
                walk.as_ref().ok().map(|each| &each.out),
                Some(&expected),
                "seed {seed:#x} {story}: the specification model must read the source back: {:?}",
                walk.as_ref().err()
            );
            if let Ok(walk) = walk {
                let mut raw_chunks = 0_usize;
                for header in &walk.headers {
                    if header & 0x8000 == 0 {
                        raw_chunks = raw_chunks.saturating_add(1);
                        assert_eq!(
                            *header, 0x3fff,
                            "seed {seed:#x} {story}: a raw chunk's header"
                        );
                    }
                }
                if story == "random 4096" || story == "random 8192" {
                    assert!(
                        raw_chunks >= 1,
                        "seed {seed:#x} {story}: full incompressible chunks are stored raw"
                    );
                }
                if (story.starts_with("zeros") || SMALL_PERIODS.contains(&story.as_str()))
                    && source.len() >= CHUNK
                {
                    assert!(
                        raw_chunks == 0 && coded.len().saturating_mul(4) < source.len(),
                        "seed {seed:#x} {story}: a full chunk that codes small is coded, not stored raw: \
                         {} bytes from {}",
                        coded.len(),
                        source.len()
                    );
                }
            }
            assert_eq!(
                vba::decompress(&coded, &BOUNDS)?,
                expected,
                "seed {seed:#x} {story}: the codec gives the source back and only its 2.4.1.3.10 padding"
            );
        }
    }
    assert_eq!(vba::compress(&[], &BOUNDS)?, vec![0x01]);
    assert_eq!(vba::decompress(&[0x01], &BOUNDS)?, Vec::<u8>::new());
    Ok(())
}

/// The ceilings hold at their exact edge, on every path that grows the output
/// (literal, copy, raw chunk), and a container that would swell past one is
/// refused within one token of the ceiling, not decoded whole.
#[test]
fn sim_ceilings_refuse_at_the_edge_and_before_the_bomb_goes_off() -> Journey {
    let literal = build_chunk(&(0..100_u8).map(Op::Literal).collect::<Vec<_>>())?;
    let copy = build_chunk(&[
        Op::Literal(b'a'),
        Op::Copy {
            offset: 1,
            length: 4095,
        },
    ])?;
    let mut raw = vec![0xff, 0x3f];
    raw.extend_from_slice(&[0x55; CHUNK]);
    for (story, data, size) in [
        ("literals", container(&[&literal]), 100_usize),
        ("one copy", container(&[&copy]), CHUNK),
        ("a raw chunk", container(&[&raw]), CHUNK),
    ] {
        let exact = Limits::new(1_048_576, 1024, 4096, 8, size);
        assert_eq!(
            vba::decompress(&data, &exact).map(|out| out.len()),
            Ok(size),
            "{story}: output exactly at the ceiling is admitted"
        );
        let tight = Limits::new(1_048_576, 1024, 4096, 8, size.saturating_sub(1));
        let read = vba::decompress(&data, &tight);
        assert!(
            matches!(
                read,
                Err(VbaError::Limit(LimitError::TooMuchOutput { limit, seen }))
                    if limit == size.saturating_sub(1) && seen >= size
            ),
            "{story}: one byte past the ceiling is refused as output: {}",
            said(&read)
        );
    }
    let mut bomb = vec![0x01];
    for _ in 0..400 {
        bomb.extend_from_slice(&copy);
    }
    let ceiling = 100_000_usize;
    let read = vba::decompress(&bomb, &Limits::new(1_048_576, 1024, 4096, 8, ceiling));
    assert!(
        matches!(
            read,
            Err(VbaError::Limit(LimitError::TooMuchOutput { limit, seen }))
                if limit == ceiling && seen > ceiling && seen <= ceiling.saturating_add(CHUNK)
        ),
        "a {}-byte container that swells to {} bytes must be refused within one chunk of the ceiling: {}",
        bomb.len(),
        400 * CHUNK,
        said(&read)
    );
    let small = Limits::new(10, 1024, 4096, 8, 1_048_576);
    let garbage = vec![0xff_u8; 11];
    let over = Err(VbaError::Limit(LimitError::TooManyBytes {
        limit: 10,
        seen: 11,
    }));
    assert_eq!(
        vba::decompress(&garbage, &small),
        over,
        "an input past the byte ceiling is refused for its size before it is read for its content"
    );
    assert_eq!(vba::compress(&garbage, &small), over);
    let mut state = seeded_stream(0xBA5E);
    let noise = next_bytes(&mut state, 2000);
    let read = vba::compress(&noise, &Limits::new(2000, 1024, 4096, 8, 1_048_576));
    assert!(
        matches!(
            read,
            Err(VbaError::Limit(LimitError::TooManyBytes { limit: 2000, seen })) if seen > 2000
        ),
        "a container that would outgrow the byte ceiling is refused, not truncated: {}",
        said(&read)
    );
    let flat = vba::compress(&[b'a'; 2000], &Limits::new(2000, 1024, 4096, 8, 1_048_576));
    assert!(
        flat.is_ok(),
        "a source that codes smaller than the ceiling is admitted at the ceiling: {flat:?}"
    );
    Ok(())
}

/// Forty agents compress and decompress the same module at once: every one
/// gets the same bytes, and none sees another's.
#[test]
fn sim_forty_parallel_runs_agree() -> Journey {
    let mut state = seeded_stream(0xF047);
    let mut source = next_bytes(&mut state, 6000);
    for byte in &mut source {
        *byte &= 0x0f;
    }
    let reference = vba::compress(&source, &BOUNDS)?;
    let verdicts: Vec<bool> = std::thread::scope(|scope| {
        let mut workers = Vec::new();
        for _ in 0..40_usize {
            workers.push(scope.spawn(|| {
                let coded = vba::compress(&source, &BOUNDS)?;
                let back = vba::decompress(&coded, &BOUNDS)?;
                Ok::<bool, VbaError>(coded == reference && back == source)
            }));
        }
        let mut verdicts = Vec::new();
        for worker in workers {
            verdicts.push(matches!(worker.join(), Ok(Ok(true))));
        }
        verdicts
    });
    assert!(
        verdicts.iter().all(|agreed| *agreed),
        "forty parallel runs must agree: {verdicts:?}"
    );
    Ok(())
}
