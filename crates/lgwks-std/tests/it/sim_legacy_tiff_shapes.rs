//! Seeded simulations of the TIFF shapes past bilevel G3/G4: PackBits, LZW
//! with and without the horizontal predictor, 8-bit gray and RGB, palettes,
//! tiles and planar layout (TIFF 6.0 Sections 5, 9, 13, 14 and 15).
//!
//! One seed draws every image, a failure names its seed, and the same seed
//! must produce the same trace hash. The oracle is the image the encoder was
//! given: a decode returns it exactly, or, for a truncated or corrupt file,
//! refuses it or returns a page of the size its own tags promise, never more
//! than the bound.

use crate::seeded_bytes::{below, fold_bytes, next_byte, pick};
use crate::seeded_sweep::{
    SWEEP_SEEDS, assert_distinct_seeds_diverge, assert_same_seed_replays, assert_verdict_replays,
    fold_usize, initial_trace, seeded_stream,
};
use crate::tiff_shapes::{
    Field, LONG, SHORT, base, chain, cycle, difference, lzw, lzw_codes, pack_codes, packbits, page,
    planes, set, tiles,
};

use lgwks_std::legacy::fax::{PixelFormat, TiffError, TiffImage, decode_tiff, pages};
use lgwks_std::legacy::limits::{LimitError, Limits};
use lgwks_std::seeded::Seeded;

/// The bounds the round trips run under.
const BOUNDS: Limits = Limits::new(8_388_608, 1024, 16, 8, 33_554_432);

/// The tight bounds the hostile sizes run under: 64 KiB in and out.
const SMALL: Limits = Limits::new(65_536, 64, 4, 4, 65_536);

/// PackBits' Compression value.
const PACKBITS: u32 = 32773;

/// LZW's Compression value.
const LZW: u32 = 5;

/// The shapes one seed draws from.
#[derive(Debug, Clone, Copy)]
enum Kind {
    /// 8-bit gray, PackBits strips.
    GrayPackBits,
    /// 8-bit gray, LZW strips.
    GrayLzw,
    /// 8-bit gray, LZW strips with the horizontal predictor.
    GrayLzwPredictor,
    /// 8-bit RGB, PackBits strips.
    RgbPackBits,
    /// 8-bit RGB, LZW strips with the horizontal predictor.
    RgbLzwPredictor,
    /// 8-bit RGB, one PackBits plane per sample.
    RgbPlanar,
    /// 4-bit palette, raw strips.
    PaletteRaw,
    /// 8-bit palette, LZW strips.
    PaletteLzw,
    /// 8-bit gray in 16 by 16 LZW tiles.
    GrayTiledLzw,
    /// Bilevel, PackBits strips.
    BilevelPackBits,
}

/// Every shape, in the order a seed walks them.
const KINDS: [Kind; 10] = [
    Kind::GrayPackBits,
    Kind::GrayLzw,
    Kind::GrayLzwPredictor,
    Kind::RgbPackBits,
    Kind::RgbLzwPredictor,
    Kind::RgbPlanar,
    Kind::PaletteRaw,
    Kind::PaletteLzw,
    Kind::GrayTiledLzw,
    Kind::BilevelPackBits,
];

/// One drawn file and what its decode must return.
struct Built {
    /// The TIFF bytes.
    file: Vec<u8>,
    /// Where the first strip or tile starts.
    units_at: usize,
    /// What the decode must return: layout, size, pixels.
    expect: (PixelFormat, u32, u32, Vec<u8>),
    /// Colours the palette must hold.
    colours: usize,
}

/// The image a kind draws: its size, strip height and pixels.
struct Drawn {
    /// Pixels across.
    width: usize,
    /// Rows down.
    height: usize,
    /// Rows to a strip.
    rows: usize,
    /// Samples to a pixel.
    samples: usize,
    /// The pixels, row after row.
    pixels: Vec<u8>,
}

impl Drawn {
    /// Bytes of one row of pixels.
    fn row_bytes(&self) -> usize {
        self.width.saturating_mul(self.samples)
    }

    /// The tags of the image: `bits` per sample, `photometric` and
    /// `compression`, strips of `rows` rows.
    fn fields(&self, bits: u32, photometric: u32, compression: u32) -> Vec<Field> {
        let mut fields = base(
            (narrow(self.width), narrow(self.height)),
            (bits, narrow(self.samples)),
            photometric,
            compression,
        );
        set(&mut fields, 278, LONG, vec![narrow(self.rows)]);
        fields
    }

    /// The strips of `pixels`, a strip's rows coded by `code`.
    fn strips(
        &self,
        pixels: &[u8],
        row_bytes: usize,
        code: impl Fn(&[u8]) -> Vec<u8>,
    ) -> Vec<Vec<u8>> {
        pixels
            .chunks(row_bytes.saturating_mul(self.rows).max(1))
            .map(code)
            .collect()
    }

    /// The file of `fields` and `units`, which must decode to this image in
    /// `format` with `colours` palette entries.
    fn finish(
        &self,
        (fields, units, tiled): (&[Field], &[Vec<u8>], bool),
        format: PixelFormat,
        colours: usize,
    ) -> Built {
        let file = page(fields, units, tiled);
        let unit_bytes: usize = units.iter().map(Vec::len).sum();
        Built {
            units_at: file.len().saturating_sub(unit_bytes),
            file,
            expect: (
                format,
                narrow(self.width),
                narrow(self.height),
                self.pixels.clone(),
            ),
            colours,
        }
    }
}

/// A `usize` as the `u32` a field holds; a drawn size is far below the cap.
fn narrow(value: usize) -> u32 {
    let [first, second, third, fourth, ..] = value.to_le_bytes();
    u32::from_le_bytes([first, second, third, fourth])
}

/// `len` bytes of runs of up to 20 equal values below `symbols`, so
/// PackBits finds repeats and LZW finds strings.
fn draw(state: &mut Seeded, len: usize, symbols: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        let run = below(state, 20).saturating_add(1);
        let [value, ..] = below(state, symbols).to_le_bytes();
        for _ in 0..run.min(len.saturating_sub(out.len())) {
            out.push(value);
        }
    }
    out
}

/// A colour map of `entries` colours: every red, every green, every blue.
fn colour_map(entries: usize) -> Vec<u32> {
    let mut map = Vec::new();
    for channel in 0..3_u32 {
        for index in 0..entries {
            map.push(narrow(index).saturating_mul(257).saturating_add(channel) & 0xffff);
        }
    }
    map
}

/// Packs 4-bit indices two to a byte, each row padded to a byte.
fn nibbles(pixels: &[u8], width: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for row in pixels.chunks(width.max(1)) {
        for pair in row.chunks(2) {
            out.push(match *pair {
                [high, low] => high.wrapping_shl(4) | low,
                [only] => only.wrapping_shl(4),
                _ => 0,
            });
        }
    }
    out
}

/// Draws one image of `kind` and its file.
fn build(state: &mut Seeded, kind: Kind) -> Result<Built, TiffError> {
    let width = below(state, 40).saturating_add(1);
    let height = below(state, 40).saturating_add(1);
    let rows = below(state, height).saturating_add(1);
    let colour = matches!(
        kind,
        Kind::RgbPackBits | Kind::RgbLzwPredictor | Kind::RgbPlanar
    );
    let samples = if colour { 3 } else { 1 };
    let symbols = if matches!(kind, Kind::PaletteRaw) {
        16
    } else {
        256
    };
    let long = if matches!(kind, Kind::BilevelPackBits) {
        width.div_ceil(8).saturating_mul(height)
    } else {
        width.saturating_mul(height).saturating_mul(samples)
    };
    let pixels = draw(state, long, symbols);
    assemble(
        kind,
        &Drawn {
            width,
            height,
            rows,
            samples,
            pixels,
        },
    )
}

/// The file of `kind` that holds `drawn`.
fn assemble(kind: Kind, drawn: &Drawn) -> Result<Built, TiffError> {
    let (width, height, samples) = (drawn.width, drawn.height, drawn.samples);
    let colour = samples == 3;
    let row_bytes = drawn.row_bytes();
    let pixels = drawn.pixels.as_slice();
    Ok(match kind {
        Kind::GrayPackBits | Kind::RgbPackBits => {
            let (photometric, format) = if colour {
                (2, PixelFormat::Rgb8)
            } else {
                (1, PixelFormat::Gray8)
            };
            let units = drawn.strips(pixels, row_bytes, packbits);
            drawn.finish(
                (&drawn.fields(8, photometric, PACKBITS), &units, false),
                format,
                0,
            )
        }
        Kind::GrayLzw => {
            let units = drawn.strips(pixels, row_bytes, lzw);
            drawn.finish(
                (&drawn.fields(8, 1, LZW), &units, false),
                PixelFormat::Gray8,
                0,
            )
        }
        Kind::GrayLzwPredictor | Kind::RgbLzwPredictor => {
            let (photometric, format) = if colour {
                (2, PixelFormat::Rgb8)
            } else {
                (1, PixelFormat::Gray8)
            };
            let mut fields = drawn.fields(8, photometric, LZW);
            set(&mut fields, 317, SHORT, vec![2]);
            let units = drawn.strips(pixels, row_bytes, |strip| {
                lzw(&difference(strip, row_bytes, samples))
            });
            drawn.finish((&fields, &units, false), format, 0)
        }
        Kind::RgbPlanar => {
            let mut fields = drawn.fields(8, 2, PACKBITS);
            set(&mut fields, 284, SHORT, vec![2]);
            let units: Vec<Vec<u8>> = planes(pixels, 3)
                .iter()
                .flat_map(|plane| drawn.strips(plane, width, packbits))
                .collect();
            drawn.finish((&fields, &units, false), PixelFormat::Rgb8, 0)
        }
        Kind::PaletteRaw => {
            let mut fields = drawn.fields(4, 3, 1);
            set(&mut fields, 320, SHORT, colour_map(16));
            let units = drawn.strips(&nibbles(pixels, width), width.div_ceil(2), <[u8]>::to_vec);
            drawn.finish((&fields, &units, false), PixelFormat::Palette, 16)
        }
        Kind::PaletteLzw => {
            let mut fields = drawn.fields(8, 3, LZW);
            set(&mut fields, 320, SHORT, colour_map(256));
            let units = drawn.strips(pixels, row_bytes, lzw);
            drawn.finish((&fields, &units, false), PixelFormat::Palette, 256)
        }
        Kind::GrayTiledLzw => {
            let mut fields = drawn.fields(8, 1, LZW);
            set(&mut fields, 322, LONG, vec![16]);
            set(&mut fields, 323, LONG, vec![16]);
            let units: Vec<Vec<u8>> = tiles(pixels, (width, height), 1, (16, 16))
                .iter()
                .map(|tile| lzw(tile))
                .collect();
            drawn.finish((&fields, &units, true), PixelFormat::Gray8, 0)
        }
        Kind::BilevelPackBits => {
            let canonical = TiffImage::from_bitmap(narrow(width), narrow(height), pixels)?;
            let units = drawn.strips(pixels, width.div_ceil(8), packbits);
            let mut built = drawn.finish(
                (&drawn.fields(1, 0, PACKBITS), &units, false),
                PixelFormat::Bilevel,
                0,
            );
            built.expect.3 = canonical.bitmap().to_vec();
            built
        }
    })
}

/// What decoded pages promise: layout, size and pixels of each.
fn summary(pages: &[TiffImage]) -> Vec<(PixelFormat, u32, u32, Vec<u8>)> {
    pages
        .iter()
        .map(|image| {
            (
                image.format(),
                image.width(),
                image.height(),
                image.bitmap().to_vec(),
            )
        })
        .collect()
}

/// Round-trips every shape for the seed and returns its trace.
fn shapes_trace(seed: u64) -> u64 {
    let mut state = seeded_stream(seed);
    let mut trace = initial_trace();
    for _ in 0..6 {
        for kind in KINDS {
            let built = build(&mut state, kind);
            assert!(
                built.is_ok(),
                "seed {seed}: {kind:?} must build: {:?}",
                built.as_ref().err()
            );
            let Ok(built) = built else { continue };
            let back = decode_tiff(&built.file, &BOUNDS);
            assert_eq!(
                back.as_ref().map(|pages| summary(pages)),
                Ok(vec![built.expect.clone()]),
                "seed {seed}: a {kind:?} page must return its pixels"
            );
            if let Ok(pages) = back.as_ref() {
                let held = pages.first().map(|image| image.palette().len());
                assert_eq!(
                    held,
                    Some(built.colours),
                    "seed {seed}: {kind:?} palette size"
                );
            }
            fold_bytes(&mut trace, &built.file);
            fold_bytes(&mut trace, &built.expect.3);
        }
    }
    trace
}

#[test]
/// Every shape decodes to the image its encoder was given.
fn sim_every_shape_decodes_to_the_pixels_it_was_encoded_from() {
    for seed in SWEEP_SEEDS {
        assert_ne!(
            shapes_trace(seed),
            initial_trace(),
            "seed {seed}: the sweep must have folded its files"
        );
    }
}

#[test]
/// The replay oracle: one seed, one trace; and distinct seeds differ.
fn sim_the_same_seed_replays_to_the_same_shape_trace() {
    for seed in SWEEP_SEEDS {
        assert_same_seed_replays(shapes_trace, seed);
    }
    assert_distinct_seeds_diverge(shapes_trace, SWEEP_SEEDS[0], SWEEP_SEEDS[1]);
}

#[test]
/// A truncated file is refused when it loses its IFD or whole strips, and
/// otherwise returns the exact pixels: an LZW strip missing only its end
/// code still holds every pixel. A flipped byte answers the same verdict
/// twice and a page the size its tags say, under the bound.
fn sim_truncated_and_corrupt_tiffs_never_panic_and_stay_bounded() {
    for seed in SWEEP_SEEDS {
        let mut state = seeded_stream(seed);
        for kind in KINDS {
            let built = build(&mut state, kind);
            assert!(built.is_ok(), "seed {seed}: {kind:?} must build");
            let Ok(built) = built else { continue };
            for _ in 0..8 {
                let cut = below(&mut state, built.file.len());
                let (prefix, _) = built.file.split_at(cut.min(built.file.len()));
                let verdict = decode_tiff(prefix, &BOUNDS);
                if cut < built.units_at {
                    assert!(
                        verdict.is_err(),
                        "seed {seed}: {kind:?} cut to {cut} must be refused"
                    );
                } else if let Ok(pages) = verdict.as_ref() {
                    assert_eq!(
                        summary(pages),
                        vec![built.expect.clone()],
                        "seed {seed}: {kind:?} cut to {cut} may only return its own pixels"
                    );
                }
                let mut hostile = built.file.clone();
                let at = below(&mut state, hostile.len());
                if let Some(slot) = hostile.get_mut(at) {
                    *slot = slot.wrapping_add(next_byte(&mut state) | 1);
                }
                assert_verdict_replays(seed, "flipped TIFF", || decode_tiff(&hostile, &BOUNDS));
                if let Ok(pages) = decode_tiff(&hostile, &BOUNDS) {
                    for image in &pages {
                        let rows = image.bitmap().len().div_ceil(image.row_bytes().max(1));
                        assert!(
                            matches!(usize::try_from(image.height()), Ok(height) if height == rows),
                            "seed {seed}: a page holds the rows its tags say"
                        );
                        assert!(
                            image.bitmap().len() <= 33_554_432,
                            "seed {seed}: past the bound"
                        );
                    }
                }
            }
        }
    }
}

#[test]
/// Random bytes and random codes as an LZW strip answer a refusal or a page
/// of exactly the size asked for; the output never passes the strip.
fn sim_random_lzw_streams_never_pass_the_strip() {
    for seed in SWEEP_SEEDS {
        let mut state = seeded_stream(seed);
        for _ in 0..64 {
            let noise_len = below(&mut state, 200);
            let noise: Vec<u8> = (0..noise_len).map(|_| next_byte(&mut state)).collect();
            let code_len = below(&mut state, 120);
            let codes: Vec<(u16, u8)> = (0..code_len)
                .map(|index| {
                    let top = if index == 0 { 257 } else { 4095 };
                    let [low, high, ..] = below(&mut state, top).to_le_bytes();
                    (u16::from_le_bytes([low, high]), 12)
                })
                .collect();
            for strip in [
                noise,
                pack_codes(&codes),
                pack_codes(&lzw_codes(&[1, 2, 3], 0)),
            ] {
                let file = page(&base((16, 16), (8, 1), 1, LZW), &[strip], false);
                assert_verdict_replays(seed, "random LZW strip", || decode_tiff(&file, &BOUNDS));
                if let Ok(pages) = decode_tiff(&file, &BOUNDS) {
                    assert_eq!(pages.first().map(|image| image.bitmap().len()), Some(256));
                }
            }
        }
    }
}

#[test]
/// A page or tile past the bound is refused on the tags, before its pixels
/// are allocated: each file here is a few dozen bytes.
fn sim_hostile_sizes_are_refused_before_allocation() {
    let sides = [
        1_u32,
        15,
        16,
        17,
        255,
        256,
        65_535,
        65_536,
        0x7fff_ffff,
        0xffff_ffff,
    ];
    let tile_sides = [16_u32, 32, 4096, 65_536, 0x8000_0000, 0xffff_fff0];
    for seed in SWEEP_SEEDS {
        let mut state = seeded_stream(seed);
        for _ in 0..64 {
            let width = pick(&sides, below(&mut state, sides.len()), 1);
            let height = pick(&sides, below(&mut state, sides.len()), 1);
            let samples = if below(&mut state, 2) == 0 { 1_u32 } else { 3 };
            let compression = pick(&[1, PACKBITS, LZW], below(&mut state, 3), 1);
            let photometric = if samples == 3 { 2 } else { 1 };
            let mut fields = base((width, height), (8, samples), photometric, compression);
            let tiled = below(&mut state, 2) == 0;
            let sample_count = u128::from(samples);
            let mut unit_bytes = u128::from(width)
                .saturating_mul(u128::from(height))
                .saturating_mul(sample_count);
            if tiled {
                let across = pick(&tile_sides, below(&mut state, tile_sides.len()), 16);
                let down = pick(&tile_sides, below(&mut state, tile_sides.len()), 16);
                set(&mut fields, 322, LONG, vec![across]);
                set(&mut fields, 323, LONG, vec![down]);
                let tile_bytes = u128::from(across)
                    .saturating_mul(u128::from(down))
                    .saturating_mul(sample_count);
                unit_bytes = unit_bytes.max(tile_bytes);
            }
            let file = page(&fields, &[vec![0x80, 0x00]], tiled);
            let verdict = decode_tiff(&file, &SMALL);
            if unit_bytes > 65_536 {
                assert!(
                    matches!(verdict, Err(TiffError::Limit(_))),
                    "seed {seed}: {width}x{height}x{samples} tiled={tiled} must refuse on a ceiling, got {verdict:?}"
                );
            } else if let Ok(pages) = verdict.as_ref() {
                assert!(pages.iter().all(|image| image.bitmap().len() <= 65_536));
            }
        }
    }
}

/// Chains of 2 to 7 identical 16 by 16 gray pages, each one tile of a drawn
/// 16 by 16..1024 rows in a drawn codec, under a 64 KiB per-page ceiling.
/// Chained, the pages sum past the ceiling (up to 7 x 16 KiB) and decode:
/// the ceiling is per page. Cycled back to the first IFD, the same chain is
/// refused where its first IFD would be read again, after the last page.
fn loop_trace(seed: u64) -> u64 {
    let mut state = seeded_stream(seed);
    let mut trace = initial_trace();
    let bounds = Limits::new(8_388_608, 1024, 1024, 4, 65_536);
    for _ in 0..8 {
        let count = below(&mut state, 6).saturating_add(2);
        let rows = below(&mut state, 64).saturating_add(1).saturating_mul(16);
        let tile_bytes = rows.saturating_mul(16);
        let compression = pick(&[1, PACKBITS, LZW], below(&mut state, 3), 1);
        let zeros = vec![0_u8; tile_bytes];
        let unit = match compression {
            PACKBITS => packbits(&zeros),
            LZW => lzw(&zeros),
            _ => zeros,
        };
        let mut fields = base((16, 16), (8, 1), 1, compression);
        set(&mut fields, 322, LONG, vec![16]);
        set(&mut fields, 323, LONG, vec![narrow(rows)]);
        let units = [unit];
        let pages = vec![(fields.as_slice(), units.as_slice(), true); count];
        let what =
            format!("seed {seed}: {count} pages of compression {compression}, tile 16x{rows}");
        assert_eq!(
            decode_tiff(&chain(&pages), &bounds).map(|decoded| decoded.len()),
            Ok(count),
            "{what}: each page fits the ceiling, so all decode"
        );
        assert_eq!(
            decode_tiff(&cycle(&pages, 0), &bounds),
            Err(TiffError::IfdLoop {
                page: count,
                offset: 8
            }),
            "{what}: the first IFD named again is refused"
        );
        fold_usize(&mut trace, count);
        fold_usize(&mut trace, tile_bytes);
    }
    trace
}

#[test]
/// A tile far taller than its page decodes whole each pass, so a cycle of
/// IFDs over it would multiply work: the cycle is refused at its revisit
/// after one decode of each page, while the same pages unlooped decode under
/// a per-page ceiling their sum passes; each seed replays to one trace.
fn sim_looping_tiles_larger_than_their_page_are_refused_at_the_revisit() {
    for seed in SWEEP_SEEDS {
        assert_same_seed_replays(loop_trace, seed);
    }
    assert_distinct_seeds_diverge(loop_trace, SWEEP_SEEDS[0], SWEEP_SEEDS[1]);
}

/// 1, 2 and 4 bit palette pages in drawn 16..1024 pixel tiles under a
/// 64 KiB ceiling: the tile holds its packed rows and one index byte a
/// pixel at once, and is refused exactly when their sum passes the ceiling.
fn spread_trace(seed: u64) -> u64 {
    let mut state = seeded_stream(seed);
    let mut trace = initial_trace();
    let bounds = Limits::new(8_388_608, 1024, 4, 4, 65_536);
    for _ in 0..24 {
        let bits = pick(&[1_usize, 2, 4], below(&mut state, 3), 1);
        let across = below(&mut state, 64).saturating_add(1).saturating_mul(16);
        let down = below(&mut state, 64).saturating_add(1).saturating_mul(16);
        let pixels = across.saturating_mul(down);
        let packed = pixels.saturating_mul(bits).div_ceil(8);
        let held = packed.saturating_add(pixels);
        let entries = 1_usize.wrapping_shl(narrow(bits));
        let mut fields = base((16, 16), (narrow(bits), 1), 3, 1);
        set(&mut fields, 320, SHORT, vec![0; entries.saturating_mul(3)]);
        set(&mut fields, 322, LONG, vec![narrow(across)]);
        set(&mut fields, 323, LONG, vec![narrow(down)]);
        let file = page(&fields, &[vec![0; packed]], true);
        let verdict = decode_tiff(&file, &bounds);
        if held > 65_536 {
            assert_eq!(
                verdict,
                Err(TiffError::Limit(LimitError::TooMuchOutput {
                    limit: 65_536,
                    seen: held
                })),
                "seed {seed}: {bits}-bit tile {across}x{down} holds {held} bytes at once"
            );
        } else {
            assert_eq!(
                verdict.as_ref().map(|pages| pages
                    .first()
                    .map(|image| (image.format(), image.bitmap().len()))),
                Ok(Some((PixelFormat::Palette, 256))),
                "seed {seed}: {bits}-bit tile {across}x{down} holds {held} bytes and fits"
            );
        }
        fold_usize(&mut trace, held);
    }
    trace
}

#[test]
/// A sub-byte palette tile is refused on its packed rows plus its spread
/// indices, at the exact boundary, and replays to one trace per seed.
fn sim_a_sub_byte_palette_tile_is_charged_for_its_spread_indices() {
    for seed in SWEEP_SEEDS {
        assert_same_seed_replays(spread_trace, seed);
    }
    assert_distinct_seeds_diverge(spread_trace, SWEEP_SEEDS[0], SWEEP_SEEDS[1]);
}

/// Chains of 2 to 8 raw 8-wide bilevel pages of drawn heights (8..64 rows,
/// one byte a row) under a retained ceiling drawn from the tallest page up
/// to the sum. A reference model walks the heights: the first page whose
/// height would take the kept bytes past the ceiling is refused with that
/// sum, and a ceiling at or past the sum refuses nothing. The same file
/// streamed page by page holds one page at a time, so every page decodes.
fn retained_trace(seed: u64) -> u64 {
    let mut state = seeded_stream(seed);
    let mut trace = initial_trace();
    for _ in 0..16 {
        let count = below(&mut state, 7).saturating_add(2);
        let heights: Vec<usize> = (0..count)
            .map(|_| below(&mut state, 8).saturating_add(1).saturating_mul(8))
            .collect();
        let tallest = heights
            .iter()
            .fold(0_usize, |most, &height| most.max(height));
        let sum = heights
            .iter()
            .fold(0_usize, |sum, &height| sum.saturating_add(height));
        let ceiling = tallest.saturating_add(below(&mut state, sum));
        let bounds = Limits::new(8_388_608, 1024, 16, 4, 65_536).with_max_retained_bytes(ceiling);
        let fields: Vec<Vec<Field>> = heights
            .iter()
            .map(|&height| base((8, narrow(height)), (1, 1), 0, 1))
            .collect();
        let strips: Vec<[Vec<u8>; 1]> = heights.iter().map(|&height| [vec![0; height]]).collect();
        let layout: Vec<_> = fields
            .iter()
            .zip(&strips)
            .map(|(field, strip)| (field.as_slice(), strip.as_slice(), false))
            .collect();
        let file = chain(&layout);
        let mut kept = 0_usize;
        let mut expected = Ok(count);
        for &height in &heights {
            let seen = kept.saturating_add(height);
            if seen > ceiling {
                expected = Err(TiffError::Limit(LimitError::TooMuchOutput {
                    limit: ceiling,
                    seen,
                }));
                break;
            }
            kept = seen;
        }
        assert_eq!(
            decode_tiff(&file, &bounds).map(|decoded| decoded.len()),
            expected,
            "seed {seed}: heights {heights:?} under a retained ceiling of {ceiling}"
        );
        let streamed = pages(&file, &bounds).filter(Result::is_ok).count();
        assert_eq!(
            streamed, count,
            "seed {seed}: streamed pages are held alone"
        );
        fold_usize(&mut trace, ceiling);
        fold_usize(&mut trace, kept);
    }
    trace
}

#[test]
/// A ceiling on the bytes `decode_tiff` returns refuses the first page that
/// takes the kept sum past it, at the exact reference sum, while `pages`
/// reads every page of the same file; each seed replays to one trace.
fn sim_retained_pages_are_refused_at_the_first_crossing_and_streaming_holds_one() {
    for seed in SWEEP_SEEDS {
        assert_same_seed_replays(retained_trace, seed);
    }
    assert_distinct_seeds_diverge(retained_trace, SWEEP_SEEDS[0], SWEEP_SEEDS[1]);
}

#[test]
/// A 1 MiB gray LZW strip decodes to its pixels, and the same strip under a
/// 1 MiB - 1 output ceiling is refused on the ceiling, not decoded.
fn sim_a_megabyte_lzw_strip_decodes_exactly_and_respects_its_ceiling() {
    let mut state = seeded_stream(SWEEP_SEEDS[0]);
    let pixels = draw(&mut state, 1 << 20, 6);
    let file = page(&base((1024, 1024), (8, 1), 1, LZW), &[lzw(&pixels)], false);
    let wide = Limits::new(8_388_608, 4096, 4, 4, 8_388_608);
    let decoded = decode_tiff(&file, &wide);
    assert_eq!(
        decoded.as_ref().map(|pages| pages
            .first()
            .map(|image| image.bitmap() == pixels.as_slice())),
        Ok(Some(true)),
        "the megabyte that went in comes back"
    );
    let tight = Limits::new(8_388_608, 4096, 4, 4, (1 << 20) - 1);
    assert!(
        matches!(
            decode_tiff(&file, &tight),
            Err(TiffError::Limit(LimitError::TooMuchOutput { .. }))
        ),
        "one byte under the page is past the output ceiling"
    );
}
