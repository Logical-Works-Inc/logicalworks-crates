//! `lgwks_std::legacy::cfb::vba` at the byte where a chunk stops fitting its
//! size field, with modules planted so the exact coded size is known from the
//! format alone (one flag bit per unit, one byte per literal, two per copy),
//! never from what the codec wrote. One seed draws every stream.

use std::collections::HashSet;

use lgwks_std::legacy::cfb::vba::{self, VbaError};
use lgwks_std::legacy::limits::Limits;
use lgwks_std::seeded::Seeded;

use crate::seeded_bytes::{below, next_byte, next_bytes};
use crate::seeded_sweep::{SWEEP_SEEDS, seeded_stream};
use crate::vba_reader::{CHUNK, Op, WIDE, chunk_of, container, read_container, replay, said};

/// What every journey here returns.
type Journey = Result<(), Box<dyn std::error::Error>>;

/// The header of a raw chunk.
const RAW: u16 = 0x3fff;

/// The most coded bytes one chunk's size field can name.
const FIELD: usize = 4096;

/// Coded bytes of a chunk of `decoded` bytes that holds `echoes` three-byte
/// copies and nothing else a copy could take: one flag bit per unit, one data
/// byte per literal, two per copy.
fn planted_cost(decoded: usize, echoes: usize) -> usize {
    let units = decoded.saturating_sub(echoes.saturating_mul(2));
    decoded
        .saturating_sub(echoes)
        .saturating_add(units.div_ceil(8))
}

/// The fewest echoes that make a chunk of `decoded` bytes code to `cost` bytes.
fn echoes_for(decoded: usize, cost: usize) -> Option<usize> {
    (0..=decoded.div_euclid(4)).find(|&echoes| planted_cost(decoded, echoes) == cost)
}

/// Appends one literal that completes no three-byte run seen before.
fn push_fresh(state: &mut Seeded, out: &mut Vec<u8>, seen: &mut HashSet<[u8; 3]>) {
    loop {
        let byte = next_byte(state);
        let tail = out.len().checked_sub(2).and_then(|from| out.get(from..));
        let fresh = match tail {
            Some(&[one, two]) => seen.insert([one, two, byte]),
            _ => true,
        };
        if fresh {
            out.push(byte);
            return;
        }
    }
}

/// `decoded` bytes holding exactly `echoes` repeats of three bytes seen before,
/// each at its own place, and no other run of three bytes seen twice.
fn planted(state: &mut Seeded, decoded: usize, echoes: usize) -> Result<Vec<u8>, String> {
    let literals = decoded.saturating_sub(echoes.saturating_mul(3));
    let mut after: Vec<usize> = (0..echoes)
        .map(|_| below(state, literals.saturating_sub(8)).saturating_add(6))
        .collect();
    after.sort_unstable();
    let mut out: Vec<u8> = Vec::with_capacity(decoded);
    let mut seen: HashSet<[u8; 3]> = HashSet::new();
    let mut made = 0_usize;
    let mut next = 0_usize;
    while made < literals {
        push_fresh(state, &mut out, &mut seen);
        made = made.saturating_add(1);
        while after.get(next) == Some(&made) {
            next = next.saturating_add(1);
            echo(state, &mut out, &mut seen)?;
        }
    }
    if out.len() != decoded {
        lgwks_std::trace::debug!(
            len = out.len(),
            decoded,
            "vba boundaries: planted size is off"
        );
        return Err(format!("planted {} bytes, wanted {decoded}", out.len()));
    }
    let mut once: HashSet<[u8; 3]> = HashSet::new();
    let repeats = out
        .iter()
        .zip(out.iter().skip(1))
        .zip(out.iter().skip(2))
        .filter(|&((&one, &two), &three)| !once.insert([one, two, three]))
        .count();
    if repeats != echoes {
        lgwks_std::trace::debug!(repeats, echoes, "vba boundaries: stray repeated runs");
        return Err(format!("{repeats} repeated runs, planted {echoes}"));
    }
    Ok(out)
}

/// Appends three bytes already in `out`, joined so that neither run across the
/// seam has been seen before.
fn echo(state: &mut Seeded, out: &mut Vec<u8>, seen: &mut HashSet<[u8; 3]>) -> Result<(), String> {
    for _ in 0..4096_usize {
        let from = below(state, out.len().saturating_sub(2));
        let (Some(&one), Some(&two), Some(&three)) = (
            out.get(from),
            out.get(from.saturating_add(1)),
            out.get(from.saturating_add(2)),
        ) else {
            continue;
        };
        let Some(seam) = out.len().checked_sub(2).and_then(|at| out.get(at..)) else {
            continue;
        };
        let &[before, last] = seam else {
            continue;
        };
        if seen.contains(&[before, last, one]) || seen.contains(&[last, one, two]) {
            continue;
        }
        seen.insert([before, last, one]);
        seen.insert([last, one, two]);
        out.extend_from_slice(&[one, two, three]);
        return Ok(());
    }
    Err(String::from("no echo with a fresh seam"))
}

/// A chunk whose coding is 4094 to 4099 bytes, last or not, in front of nothing
/// or a raw chunk: it is coded exactly when the coding fits the 4096 its size
/// field names, and then no byte of padding is added to the module.
#[test]
fn sim_vba_a_chunk_whose_coding_fits_its_size_field_is_never_stored_raw() -> Journey {
    let mut verdicts: Vec<String> = Vec::new();
    let mut coded_exactly_full = 0_usize;
    for seed in SWEEP_SEEDS.iter().take(2) {
        let mut state = seeded_stream(*seed);
        for head_raw in [false, true] {
            for decoded in [3641_usize, 3777, 3999, 4095, 4096] {
                for cost in 4094..=4099_usize {
                    let Some(echoes) = echoes_for(decoded, cost) else {
                        continue;
                    };
                    let story = format!(
                        "seed {seed:#x} head {head_raw} decoded {decoded} echoes {echoes} cost {cost}"
                    );
                    let mut source = if head_raw {
                        next_bytes(&mut state, CHUNK)
                    } else {
                        Vec::new()
                    };
                    let head = source.len();
                    source.extend_from_slice(&planted(&mut state, decoded, echoes)?);
                    let coded = vba::compress(&source, &WIDE)?;
                    let seen = read_container(&coded)?;
                    let last = seen.shapes.last().ok_or("a container with no chunk")?;
                    let fits = cost <= FIELD;
                    let (header, span) = if fits {
                        (
                            0xb000 | u16::try_from(cost.saturating_sub(1))?,
                            cost.saturating_add(2),
                        )
                    } else {
                        (RAW, CHUNK.saturating_add(2))
                    };
                    let width = last.end.saturating_sub(last.start);
                    if (last.header, width) != (header, span) {
                        verdicts.push(format!(
                            "{story}: last chunk is {:#06x} over {width} bytes, wanted {header:#06x} over {span}",
                            last.header
                        ));
                    }
                    coded_exactly_full =
                        coded_exactly_full.saturating_add(usize::from(cost == FIELD));
                    let mut expected = source.clone();
                    if !fits {
                        expected.resize(head.saturating_add(CHUNK), 0);
                    }
                    if seen.source != expected {
                        verdicts.push(format!(
                            "{story}: the second reader got {} bytes, wanted {}",
                            seen.source.len(),
                            expected.len()
                        ));
                    }
                    let read = vba::decompress(&coded, &WIDE);
                    if read.as_ref().ok() != Some(&expected) {
                        verdicts.push(format!("{story}: the codec read back {}", said(&read)));
                    }
                }
            }
        }
    }
    assert_eq!(
        verdicts,
        Vec::<String>::new(),
        "a module may be padded only when its last chunk cannot be coded within 4096 bytes"
    );
    assert!(
        coded_exactly_full > 0,
        "the sweep must reach a chunk of exactly 4096 coded bytes"
    );
    Ok(())
}

/// A full chunk in front of more module, whose coding is 4095 to 4098 bytes:
/// coded when it fits, raw when it does not, and in both cases the chunks after
/// it are untouched and no padding appears.
#[test]
fn sim_vba_a_full_chunk_at_the_size_field_edge_keeps_its_neighbours_whole() -> Journey {
    let mut verdicts: Vec<String> = Vec::new();
    let mut state = seeded_stream(0x4096_C0DE);
    for cost in 4095..=4098_usize {
        let echoes = echoes_for(CHUNK, cost).ok_or("a full chunk of that cost exists")?;
        for lead_raw in [false, true] {
            let story = format!("cost {cost} echoes {echoes} lead {lead_raw}");
            let mut source = if lead_raw {
                next_bytes(&mut state, CHUNK)
            } else {
                Vec::new()
            };
            let start = source.len();
            source.extend_from_slice(&planted(&mut state, CHUNK, echoes)?);
            let tail = next_bytes(&mut state, 57);
            source.extend_from_slice(&tail);
            let coded = vba::compress(&source, &WIDE)?;
            let seen = read_container(&coded)?;
            let chunk = seen
                .shapes
                .get(usize::from(lead_raw))
                .ok_or("the planted chunk is a chunk")?;
            let fits = cost <= FIELD;
            let header = if fits {
                0xb000 | u16::try_from(cost.saturating_sub(1))?
            } else {
                RAW
            };
            if chunk.header != header || chunk.decoded != CHUNK {
                verdicts.push(format!(
                    "{story}: the planted chunk is {:#06x} of {} bytes, wanted {header:#06x} of 4096",
                    chunk.header, chunk.decoded
                ));
            }
            if seen.source != source {
                verdicts.push(format!(
                    "{story}: the module did not come back as it went in"
                ));
            }
            if seen.source.get(start.saturating_add(CHUNK)..) != Some(tail.as_slice()) {
                verdicts.push(format!("{story}: the bytes after the chunk changed"));
            }
            if vba::decompress(&coded, &WIDE).ok().as_ref() != Some(&source) {
                verdicts.push(format!("{story}: the codec did not read its own container"));
            }
        }
    }
    assert_eq!(
        verdicts,
        Vec::<String>::new(),
        "a chunk codes whenever 4096 coded bytes hold it, and is raw only when they cannot"
    );
    Ok(())
}

/// A chunk another tool built at the edge the size field allows, 4096 coded
/// bytes of literals and copies: read to the bytes its units name, by the codec
/// and by the second reader.
#[test]
fn sim_vba_a_foreign_chunk_of_4096_coded_bytes_reads_whole() -> Journey {
    let mut state = seeded_stream(0xF0_4096);
    let mut shapes = 0_usize;
    for decoded in [3641_usize, 3800, 4095, 4096] {
        for cost in [4095_usize, 4096] {
            let Some(echoes) = echoes_for(decoded, cost) else {
                continue;
            };
            let mut ops: Vec<Op> = Vec::new();
            let mut at = 0_usize;
            let mut left = echoes;
            while at < decoded {
                let copies_room = decoded.saturating_sub(at).div_euclid(3);
                if at >= 3 && left > 0 && below(&mut state, copies_room.max(1)) < left {
                    ops.push(Op::Copy {
                        offset: below(&mut state, at).saturating_add(1),
                        length: 3,
                    });
                    at = at.saturating_add(3);
                    left = left.saturating_sub(1);
                } else {
                    ops.push(Op::Literal(next_byte(&mut state)));
                    at = at.saturating_add(1);
                }
            }
            if left != 0 {
                continue;
            }
            let chunk = chunk_of(&ops)?;
            let whole = container(&[&chunk]);
            let expected = {
                let mut out = Vec::new();
                out.extend_from_slice(&replay(&ops));
                out
            };
            let story = format!("decoded {decoded} cost {cost}");
            assert_eq!(
                chunk.len(),
                cost.saturating_add(2),
                "{story}: the hand-built chunk is its header and {cost} coded bytes"
            );
            let read = vba::decompress(&whole, &WIDE);
            assert_eq!(
                read.as_ref().ok(),
                Some(&expected),
                "{story}: the codec read {}",
                said(&read)
            );
            assert_eq!(
                read_container(&whole).map(|seen| seen.source).ok(),
                Some(expected),
                "{story}: the second reader must read the same bytes"
            );
            shapes = shapes.saturating_add(1);
        }
    }
    assert!(
        shapes >= 4,
        "the sweep built {shapes} chunks, wanted four or more"
    );
    Ok(())
}

/// A ceiling that is exactly the container a module codes to, at the size
/// field's edge: that container is written, and a ceiling one byte under it is
/// the ceiling's own refusal, never a wrong container.
#[test]
fn sim_vba_the_ceiling_meets_the_container_at_the_size_field_edge() -> Journey {
    let mut state = seeded_stream(0xCE11_1270);
    for cost in [4096_usize, 4097] {
        let (decoded, echoes) = (3900_usize..CHUNK)
            .find_map(|decoded| echoes_for(decoded, cost).map(|echoes| (decoded, echoes)))
            .ok_or("a chunk of that cost exists")?;
        let source = planted(&mut state, decoded, echoes)?;
        let whole = vba::compress(&source, &WIDE)?;
        let wanted = whole.len();
        let edge = Limits::new(wanted, 1024, 4096, 8, 1 << 20);
        assert_eq!(
            vba::compress(&source, &edge).ok().as_ref(),
            Some(&whole),
            "cost {cost}: a ceiling of exactly {wanted} bytes admits the container"
        );
        let under = Limits::new(wanted.saturating_sub(1), 1024, 4096, 8, 1 << 20);
        let refused = vba::compress(&source, &under);
        assert!(
            matches!(refused, Err(VbaError::Limit(_))),
            "cost {cost}: one byte under the container is a ceiling refusal, got {}",
            said(&refused)
        );
        let read_edge = Limits::new(wanted, 1024, 4096, 8, decoded.max(CHUNK));
        let expected = {
            let mut padded = source;
            if cost > FIELD {
                padded.resize(CHUNK, 0);
            }
            padded
        };
        assert_eq!(
            vba::decompress(&whole, &read_edge).ok(),
            Some(expected.clone()),
            "cost {cost}: the container reads under a ceiling of exactly its bytes and output"
        );
        let short = Limits::new(wanted, 1024, 4096, 8, expected.len().saturating_sub(1));
        assert!(
            matches!(vba::decompress(&whole, &short), Err(VbaError::Limit(_))),
            "cost {cost}: one output byte under the module is a ceiling refusal"
        );
    }
    Ok(())
}

/// Chunks a hex editor builds that carry no unit at all, one after another:
/// each reads to nothing, none lends the next its window, and a copy opening
/// the chunk after them is refused where the output stands, not where the
/// container stands.
#[test]
fn sim_vba_chunks_without_units_read_to_nothing_and_lend_no_window() -> Journey {
    let mut state = seeded_stream(0xE_0000_1270);
    let ops = [
        Op::Literal(b'S'),
        Op::Literal(b'u'),
        Op::Literal(b'b'),
        Op::Literal(b' '),
        Op::Copy {
            offset: 4,
            length: 3,
        },
    ];
    let real = chunk_of(&ops)?;
    let module = replay(&ops);
    let opening_copy = [0x02, 0xb0, 0x01, 0x00, 0x00];
    for flags in [0x00_u8, 0x01, 0x55, 0xff] {
        let hollow = [0x00, 0xb0, flags];
        for count in 1..=3_usize {
            let hollows: Vec<&[u8]> = (0..count).map(|_| hollow.as_slice()).collect();
            let story = format!("flags {flags:#04x} chunks {count}");
            let mut parts = hollows.clone();
            let read = vba::decompress(&container(&parts), &WIDE);
            assert_eq!(
                read.as_ref().ok(),
                Some(&Vec::<u8>::new()),
                "{story}: chunks with no unit are an empty module: {}",
                said(&read)
            );
            parts.push(&real);
            let read = vba::decompress(&container(&parts), &WIDE);
            assert_eq!(
                read.as_ref().ok(),
                Some(&module),
                "{story}: the real chunk after them reads as it reads alone: {}",
                said(&read)
            );
            assert_eq!(
                read_container(&container(&parts))
                    .map(|seen| seen.source)
                    .ok(),
                Some(module.clone()),
                "{story}: the second reader agrees"
            );
            parts.push(&opening_copy);
            let read = vba::decompress(&container(&parts), &WIDE);
            assert_eq!(
                read,
                Err(VbaError::BadOffset {
                    at: module.len(),
                    offset: 1,
                }),
                "{story}: a copy opening a chunk has no window of its own: {}",
                said(&read)
            );
        }
    }
    let cut = vba::decompress(&container(&[&[0x00, 0xb0]]), &WIDE);
    assert_eq!(
        cut,
        Err(VbaError::Truncated { offset: 2, need: 1 }),
        "a header that promises one byte and has none is a truncation: {}",
        said(&cut)
    );
    let noise = next_bytes(&mut state, 3);
    let one = noise.get(..1).ok_or("three drawn bytes")?;
    let cut = vba::decompress(&container(&[&[0x02, 0xb0], one]), &WIDE);
    assert_eq!(
        cut,
        Err(VbaError::Truncated { offset: 2, need: 3 }),
        "a header that promises three bytes and has one is a truncation: {}",
        said(&cut)
    );
    Ok(())
}
