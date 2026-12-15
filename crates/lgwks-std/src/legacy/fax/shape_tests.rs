//! Known-answer tests of the PackBits, LZW, palette, tile and planar shapes:
//! each builds a TIFF by hand or with the fixture encoders, decodes it, and
//! requires the pixels back exactly.

#[path = "../../../tests/support/tiff_shapes.rs"]
mod tiff_shapes;

use self::tiff_shapes::{
    Field, LONG, SHORT, base, chain, difference, looped, lzw, lzw_codes, pack_codes, packbits,
    page, planes, set, tiles,
};
use super::{PixelFormat, TiffError, TiffImage, decode_tiff, encode_tiff, t6};
use crate::legacy::limits::{LimitError, Limits};

/// The bounds the shape tests run under.
const BOUNDS: Limits = Limits::new(1_048_576, 1024, 8, 8, 4_194_304);

/// What every fallible test returns.
type UnitResult = Result<(), TiffError>;

/// PackBits, LZW and the two TIFF Compression values the tests name.
const PACKBITS: u32 = 32773;

/// LZW's Compression value.
const LZW: u32 = 5;

/// The one page of `bytes`, decoded under [`BOUNDS`].
fn decode_one(bytes: &[u8]) -> Result<TiffImage, TiffError> {
    match decode_tiff(bytes, &BOUNDS)?.into_iter().next() {
        Some(image) => Ok(image),
        None => Err(TiffError::BadHeader),
    }
}

/// A gray8 page `width` by `height` in `compression`, holding `strip`.
fn gray_page(width: u32, height: u32, compression: u32, strip: &[u8]) -> Vec<u8> {
    page(
        &base((width, height), (8, 1), 1, compression),
        &[strip.to_vec()],
        false,
    )
}

/// Bytes that repeat in strings, from a fixed linear congruence over
/// `symbols` values, so LZW fills and clears its table.
fn mixed_bytes(len: usize, symbols: u8) -> Vec<u8> {
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    (0..len)
        .map(|_| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let [.., top] = state.to_le_bytes();
            top.rem_euclid(symbols.max(1))
        })
        .collect()
}

/// The refusal's text, or empty when the decode succeeded.
fn refusal_naming(bytes: &[u8]) -> String {
    match decode_tiff(bytes, &BOUNDS) {
        Err(TiffError::Unsupported { what, .. }) => what,
        _ => String::new(),
    }
}

/// Each byte worked by hand (TIFF 6.0 Section 9): `fd 0a` is header -3, so
/// four copies of 10, and `03 01 02 03 04` is header 3, so four literals.
#[test]
fn a_packbits_strip_decodes_to_its_pixels() -> UnitResult {
    let stream = [0xfd, 0x0a, 0x03, 0x01, 0x02, 0x03, 0x04];
    let image = decode_one(&gray_page(4, 2, PACKBITS, &stream))?;
    assert_eq!(image.format(), PixelFormat::Gray8, "8-bit gray stays gray");
    assert_eq!(image.row_bytes(), 4, "one byte a pixel");
    assert_eq!(image.bitmap(), [10, 10, 10, 10, 1, 2, 3, 4]);
    Ok(())
}

#[test]
fn packbits_runs_literals_and_no_ops_decode() -> UnitResult {
    let mut pixels = vec![7_u8; 200];
    pixels.extend((0..=199_u8).map(|value| value.wrapping_mul(3)));
    let mut stream = vec![0x80];
    stream.extend(packbits(&pixels));
    let image = decode_one(&gray_page(20, 20, PACKBITS, &stream))?;
    assert_eq!(
        image.bitmap(),
        pixels.as_slice(),
        "runs past 128 and literals"
    );
    Ok(())
}

#[test]
fn a_packbits_run_past_the_strip_is_refused() {
    let refused = decode_one(&gray_page(3, 1, PACKBITS, &[0xfd, 0x0a]));
    assert_eq!(
        refused,
        Err(TiffError::CorruptStrip { page: 0, row: 0 }),
        "four copies do not fit a three-pixel row"
    );
}

#[test]
fn a_packbits_strip_that_ends_early_is_refused() {
    let refused = decode_one(&gray_page(4, 1, PACKBITS, &[0x03, 1, 2]));
    assert_eq!(
        refused,
        Err(TiffError::CorruptStrip { page: 0, row: 0 }),
        "a literal header past the strip's end"
    );
}

/// TIFF 6.0 Section 13's example: `7 7 7 8 8 7 7 6 6` codes as Clear 7 258 8
/// 8 258 6 6 End, nine bits each; packed MSB first those 81 bits are the
/// eleven bytes below.
const SPEC_STREAM: [u8; 11] = [
    0x80, 0x01, 0xe0, 0x40, 0x80, 0x44, 0x08, 0x0c, 0x06, 0x80, 0x80,
];

#[test]
fn an_lzw_strip_decodes_to_its_pixels() -> UnitResult {
    let image = decode_one(&gray_page(3, 3, LZW, &SPEC_STREAM))?;
    assert_eq!(image.bitmap(), [7, 7, 7, 8, 8, 7, 7, 6, 6]);
    Ok(())
}

#[test]
fn the_lzw_fixture_encoder_matches_the_worked_stream() {
    assert_eq!(
        lzw(&[7, 7, 7, 8, 8, 7, 7, 6, 6]),
        SPEC_STREAM,
        "the encoder the round trips lean on must agree with the hand work"
    );
}

#[test]
fn an_lzw_code_past_the_table_is_refused() {
    let refused = |codes: &[(u16, u8)]| decode_one(&gray_page(4, 1, LZW, &pack_codes(codes)));
    let corrupt = Err(TiffError::CorruptStrip { page: 0, row: 0 });
    assert_eq!(
        refused(&[(256, 9), (7, 9), (300, 9)]),
        corrupt,
        "300 is past a table that holds 258"
    );
    assert_eq!(
        refused(&[(256, 9), (7, 9), (259, 9)]),
        corrupt,
        "259 is past the one entry the encoder is making"
    );
    assert_eq!(
        refused(&[(256, 9), (258, 9)]),
        corrupt,
        "the first code after a clear is a literal"
    );
    assert_eq!(
        refused(&[(256, 9), (4095, 9)]),
        corrupt,
        "the largest 12-bit code"
    );
}

#[test]
fn an_lzw_string_past_the_strip_is_refused() {
    let data = vec![5_u8; 100];
    let refused = decode_one(&gray_page(10, 5, LZW, &lzw(&data)));
    assert_eq!(
        refused,
        Err(TiffError::CorruptStrip { page: 0, row: 0 }),
        "a run of 100 bytes cannot fill a 50-byte strip"
    );
}

#[test]
fn an_lzw_strip_that_ends_before_its_pixels_is_refused() {
    let data = mixed_bytes(64, 4);
    let mut stream = lzw(&data);
    stream.truncate(stream.len().saturating_sub(6));
    assert_eq!(
        decode_one(&gray_page(8, 8, LZW, &stream)),
        Err(TiffError::CorruptStrip { page: 0, row: 0 }),
        "the codes end before the page does"
    );
    let early = pack_codes(&[(256, 9), (7, 9), (257, 9)]);
    assert_eq!(
        decode_one(&gray_page(4, 1, LZW, &early)),
        Err(TiffError::CorruptStrip { page: 0, row: 0 }),
        "an end code before the pixels are all there"
    );
}

/// 40,000 pixels of two-bit symbols make several thousand table entries, so
/// codes pass 9, 10, 11 and 12 bits and the table clears; with no clear the
/// full table keeps decoding.
#[test]
fn lzw_crosses_every_code_width_and_a_table_clear() -> UnitResult {
    let data = mixed_bytes(40_000, 4);
    let cleared = decode_one(&gray_page(200, 200, LZW, &lzw(&data)))?;
    assert_eq!(cleared.bitmap(), data.as_slice(), "a cleared table");
    let full = pack_codes(&lzw_codes(&data, usize::MAX));
    let kept = decode_one(&gray_page(200, 200, LZW, &full))?;
    assert_eq!(kept.bitmap(), data.as_slice(), "a table that stays full");
    Ok(())
}

#[test]
fn an_lzw_predictor_page_decodes_to_its_pixels() -> UnitResult {
    let gray = mixed_bytes(6 * 5, 200);
    let mut fields = base((6, 5), (8, 1), 1, LZW);
    set(&mut fields, 317, SHORT, vec![2]);
    let stored = lzw(&difference(&gray, 6, 1));
    let image = decode_one(&page(&fields, &[stored], false))?;
    assert_eq!(
        image.bitmap(),
        gray.as_slice(),
        "gray differenced by one byte"
    );
    let colour = mixed_bytes(5 * 2 * 3, 250);
    let mut fields = base((5, 2), (8, 3), 2, LZW);
    set(&mut fields, 317, SHORT, vec![2]);
    let stored = lzw(&difference(&colour, 15, 3));
    let image = decode_one(&page(&fields, &[stored], false))?;
    assert_eq!(image.format(), PixelFormat::Rgb8, "three 8-bit samples");
    assert_eq!(
        image.bitmap(),
        colour.as_slice(),
        "RGB differenced by a pixel"
    );
    Ok(())
}

#[test]
fn a_predictor_the_reader_cannot_undo_is_refused_by_name() {
    let mut fields = base((4, 1), (8, 1), 1, PACKBITS);
    set(&mut fields, 317, SHORT, vec![2]);
    let packed = page(&fields, &[packbits(&[1, 2, 3, 4])], false);
    assert!(
        refusal_naming(&packed).contains("predictor"),
        "horizontal differencing is LZW's alone"
    );
    let mut fields = base((4, 1), (8, 1), 1, LZW);
    set(&mut fields, 317, SHORT, vec![3]);
    let float = page(&fields, &[lzw(&[1, 2, 3, 4])], false);
    assert!(
        refusal_naming(&float).contains("floating point predictor"),
        "the floating point predictor is named"
    );
}

#[test]
fn a_four_bit_palette_page_decodes_its_indices_and_colours() -> UnitResult {
    let mut fields = base((5, 2), (4, 1), 3, 1);
    let step = 0x1111_u32;
    let mut map: Vec<u32> = (0..16_u32)
        .map(|index| index.saturating_mul(step))
        .collect();
    map.extend((0..16_u32).map(|index| 0xffff_u32.saturating_sub(index.saturating_mul(step))));
    map.extend((0..16_u32).map(|index| index.saturating_add(7)));
    set(&mut fields, 320, SHORT, map);
    // Row 0 is indices 0 1 2 3 15 as nibbles 01 23 f0; row 1 is 15 14 13 12
    // 0 as fe dc 00: three bytes a row, the last nibble of each padding.
    let raw = vec![0x01, 0x23, 0xf0, 0xfe, 0xdc, 0x00];
    let image = decode_one(&page(&fields, &[raw], false))?;
    assert_eq!(image.format(), PixelFormat::Palette, "photometric 3");
    assert_eq!(image.bitmap(), [0, 1, 2, 3, 15, 15, 14, 13, 12, 0]);
    assert_eq!(image.palette().len(), 16, "one colour per index");
    assert_eq!(image.palette().get(3), Some(&[0x3333, 0xcccc, 10]));
    Ok(())
}

#[test]
fn a_one_bit_palette_page_drops_each_rows_padding() -> UnitResult {
    let mut fields = base((9, 2), (1, 1), 3, 1);
    set(
        &mut fields,
        320,
        SHORT,
        vec![0, 0xffff, 0, 0xffff, 0, 0xffff],
    );
    // Row 0 is 1 0 1 1 0 0 1 0 1 as b2 80; row 1 is nine zeros.
    let image = decode_one(&page(&fields, &[vec![0xb2, 0x80, 0, 0]], false))?;
    assert_eq!(
        image.bitmap(),
        [1, 0, 1, 1, 0, 0, 1, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    );
    Ok(())
}

#[test]
fn a_palette_page_without_its_color_map_is_refused() {
    let fields = base((4, 1), (8, 1), 3, 1);
    assert!(
        matches!(
            decode_tiff(&page(&fields, &[vec![0; 4]], false), &BOUNDS),
            Err(TiffError::BadTag { page: 0, tag: 320 })
        ),
        "a palette page names its ColorMap"
    );
}

#[test]
fn a_packbits_rgb_page_decodes_to_its_pixels() -> UnitResult {
    let pixels = mixed_bytes(7 * 3 * 3, 255);
    let fields = base((7, 3), (8, 3), 2, PACKBITS);
    let image = decode_one(&page(&fields, &[packbits(&pixels)], false))?;
    assert_eq!(image.bitmap(), pixels.as_slice());
    assert_eq!(image.row_bytes(), 21, "three bytes a pixel");
    Ok(())
}

#[test]
fn a_white_is_zero_gray_page_reads_black_at_zero() -> UnitResult {
    let fields = base((4, 1), (8, 1), 0, 1);
    let image = decode_one(&page(&fields, &[vec![0, 1, 254, 255]], false))?;
    assert_eq!(
        image.bitmap(),
        [255, 254, 1, 0],
        "WhiteIsZero stores white as 0"
    );
    Ok(())
}

/// A 20 by 18 gray page cut into 16 by 16 tiles: two across, two down, the
/// right and bottom tiles padded with a byte the pixels never hold.
#[test]
fn a_tiled_gray_page_clips_its_edge_tiles() -> UnitResult {
    let pixels = mixed_bytes(20 * 18, 200);
    let cut = tiles(&pixels, (20, 18), 1, (16, 16));
    assert_eq!(cut.len(), 4, "two tiles across, two down");
    let mut fields = base((20, 18), (8, 1), 1, 1);
    set(&mut fields, 322, LONG, vec![16]);
    set(&mut fields, 323, LONG, vec![16]);
    let image = decode_one(&page(&fields, &cut, true))?;
    assert_eq!(
        image.bitmap(),
        pixels.as_slice(),
        "the padding past the page is dropped"
    );
    Ok(())
}

#[test]
fn a_tiled_lzw_rgb_page_with_a_predictor_decodes_each_tile() -> UnitResult {
    let pixels = mixed_bytes(20 * 18 * 3, 255);
    let units: Vec<Vec<u8>> = tiles(&pixels, (20, 18), 3, (16, 16))
        .iter()
        .map(|tile| lzw(&difference(tile, 16 * 3, 3)))
        .collect();
    let mut fields = base((20, 18), (8, 3), 2, LZW);
    set(&mut fields, 317, SHORT, vec![2]);
    set(&mut fields, 322, LONG, vec![16]);
    set(&mut fields, 323, LONG, vec![16]);
    let image = decode_one(&page(&fields, &units, true))?;
    assert_eq!(image.bitmap(), pixels.as_slice());
    Ok(())
}

/// Bilevel tiles, each a G4 stream coded from a white row: the 20 by 18 page
/// is 3 bytes a row, its tiles 2 bytes by 16 rows.
#[test]
fn a_tiled_g4_page_decodes_each_tile_against_white() -> UnitResult {
    let mut rows: Vec<u8> = mixed_bytes(3 * 18, 2)
        .iter()
        .map(|bit| if *bit == 0 { 0x0f } else { 0xf3 })
        .collect();
    for row in rows.chunks_mut(3) {
        if let Some(last) = row.last_mut() {
            *last &= 0xf0;
        }
    }
    let mut units = Vec::new();
    for tile in tiles(&rows, (3, 18), 1, (2, 16)) {
        let lines: Vec<&[u8]> = tile.chunks(2).collect();
        units.push(t6::encode_g4(&lines, 16, 0)?);
    }
    let mut fields = base((20, 18), (1, 1), 0, 4);
    set(&mut fields, 322, LONG, vec![16]);
    set(&mut fields, 323, LONG, vec![16]);
    let image = decode_one(&page(&fields, &units, true))?;
    assert_eq!(image, TiffImage::from_bitmap(20, 18, &rows)?);
    Ok(())
}

#[test]
fn a_tile_array_short_of_the_page_is_refused() {
    let pixels = mixed_bytes(20 * 18, 200);
    let mut cut = tiles(&pixels, (20, 18), 1, (16, 16));
    cut.pop();
    let mut fields = base((20, 18), (8, 1), 1, 1);
    set(&mut fields, 322, LONG, vec![16]);
    set(&mut fields, 323, LONG, vec![16]);
    assert!(
        matches!(
            decode_tiff(&page(&fields, &cut, true), &BOUNDS),
            Err(TiffError::BadTag { page: 0, tag: 324 })
        ),
        "three tiles cannot cover a two by two grid"
    );
    set(&mut fields, 322, LONG, vec![20]);
    assert!(
        matches!(
            decode_tiff(&page(&fields, &cut, true), &BOUNDS),
            Err(TiffError::BadTag { page: 0, tag: 322 })
        ),
        "a tile side must be a multiple of 16"
    );
}

#[test]
fn a_planar_rgb_page_interleaves_its_planes() -> UnitResult {
    let pixels = mixed_bytes(4 * 2 * 3, 255);
    let mut units: Vec<Vec<u8>> = Vec::new();
    for plane in planes(&pixels, 3) {
        units.extend(plane.chunks(4).map(<[u8]>::to_vec));
    }
    let mut fields = base((4, 2), (8, 3), 2, 1);
    set(&mut fields, 284, SHORT, vec![2]);
    set(&mut fields, 278, LONG, vec![1]);
    let image = decode_one(&page(&fields, &units, false))?;
    assert_eq!(image.bitmap(), pixels.as_slice(), "six strips, two a plane");
    Ok(())
}

#[test]
fn a_planar_packbits_tiled_page_interleaves_its_planes() -> UnitResult {
    let pixels = mixed_bytes(18 * 17 * 3, 255);
    let mut units: Vec<Vec<u8>> = Vec::new();
    for plane in planes(&pixels, 3) {
        units.extend(
            tiles(&plane, (18, 17), 1, (16, 16))
                .iter()
                .map(|tile| packbits(tile)),
        );
    }
    let mut fields = base((18, 17), (8, 3), 2, PACKBITS);
    set(&mut fields, 284, SHORT, vec![2]);
    set(&mut fields, 322, LONG, vec![16]);
    set(&mut fields, 323, LONG, vec![16]);
    let image = decode_one(&page(&fields, &units, true))?;
    assert_eq!(image.bitmap(), pixels.as_slice());
    Ok(())
}

#[test]
fn a_strip_array_short_of_the_page_names_its_row() {
    let mut fields = base((4, 6), (8, 1), 1, 1);
    set(&mut fields, 278, LONG, vec![2]);
    let units = vec![vec![0_u8; 8]];
    assert_eq!(
        decode_tiff(&page(&fields, &units, false), &BOUNDS),
        Err(TiffError::CorruptStrip { page: 0, row: 2 }),
        "one strip of three leaves row 2 undecoded"
    );
}

#[test]
fn jpeg_compression_is_refused_by_name() {
    for value in [6, 7] {
        let fields = base((4, 1), (8, 3), 6, value);
        let bytes = page(&fields, &[vec![0; 4]], false);
        assert!(
            refusal_naming(&bytes).contains("JPEG"),
            "compression {value} must be refused as JPEG, not as a layout"
        );
    }
}

#[test]
fn old_style_lzw_is_refused_by_name() {
    let bytes = gray_page(4, 1, LZW, &[0x00, 0x01, 0x02, 0x03]);
    assert!(
        refusal_naming(&bytes).contains("old-style LZW"),
        "least-significant-first LZW is named"
    );
}

#[test]
fn layouts_past_the_reader_are_refused_by_name() {
    let cases = [
        (base((4, 1), (16, 1), 1, 1), "16 bits per sample"),
        (base((4, 1), (8, 4), 5, 1), "CMYK"),
        (base((4, 1), (8, 3), 6, 1), "YCbCr"),
        (base((4, 1), (4, 1), 1, 1), "4 bits per sample"),
        (base((4, 1), (8, 4), 2, 1), "4 samples per pixel"),
    ];
    for (fields, named) in cases {
        let bytes = page(&fields, &[vec![0; 64]], false);
        let what = refusal_naming(&bytes);
        assert!(what.contains(named), "{named} is named, got: {what}");
    }
    let mut fields = base((4, 1), (8, 1), 1, 1);
    set(&mut fields, 339, SHORT, vec![3]);
    assert!(
        refusal_naming(&page(&fields, &[vec![0; 4]], false)).contains("sample format"),
        "float samples are named"
    );
}

#[test]
fn a_repeated_tag_is_refused() {
    let mut fields: Vec<Field> = base((4, 1), (8, 1), 1, 1);
    fields.push((256, LONG, vec![4]));
    assert!(
        matches!(
            decode_tiff(&page(&fields, &[vec![0; 4]], false), &BOUNDS),
            Err(TiffError::BadTag { page: 0, tag: 256 })
        ),
        "a tag appears once"
    );
}

#[test]
fn an_oversize_page_or_tile_is_refused_before_it_is_allocated() {
    let wide = page(
        &base((4_000_000, 1000), (8, 1), 1, PACKBITS),
        &[vec![0; 2]],
        false,
    );
    assert!(
        matches!(
            decode_tiff(&wide, &BOUNDS),
            Err(TiffError::Limit(LimitError::TooManyBytes { .. }))
        ),
        "four gigabytes of gray are refused on the byte ceiling"
    );
    let mut fields = base((16, 16), (8, 1), 1, LZW);
    set(&mut fields, 322, LONG, vec![65_536]);
    set(&mut fields, 323, LONG, vec![65_536]);
    let tiled = page(&fields, &[vec![0x80, 0x01]], true);
    assert!(
        matches!(
            decode_tiff(&tiled, &BOUNDS),
            Err(TiffError::Limit(LimitError::TooMuchOutput { .. }))
        ),
        "one 65,536 square tile on a 16 pixel page is refused on the output ceiling"
    );
}

#[test]
fn an_ifd_chain_that_loops_stops_at_the_output_ceiling() {
    let fields = base((4, 1), (8, 1), 1, 1);
    let looping = looped(page(&fields, &[vec![1, 2, 3, 4]], false));
    assert!(
        matches!(
            decode_tiff(&looping, &BOUNDS),
            Err(TiffError::Limit(LimitError::TooManyPages { .. }))
        ),
        "an IFD that names itself ends at the page ceiling"
    );
    let tight = Limits::new(1_048_576, 1024, 4096, 8, 10);
    assert!(
        matches!(
            decode_tiff(&looping, &tight),
            Err(TiffError::Limit(LimitError::TooMuchOutput { .. }))
        ),
        "and at the shared output ceiling when pages are cheap"
    );
}

/// A 16 by 16 page whose one tile is 16 by 2,048: the page holds 256 bytes,
/// each pass over the tile decodes 32 KiB. Looped, the passes share the
/// 64 KiB ceiling: the third page is refused before it decodes, not the
/// ninth on the page ceiling after 256 KiB of work.
#[test]
fn a_looped_tile_taller_than_its_page_charges_each_pass() {
    let mut fields = base((16, 16), (8, 1), 1, LZW);
    set(&mut fields, 322, LONG, vec![16]);
    set(&mut fields, 323, LONG, vec![2048]);
    let tile = lzw(&vec![0_u8; 16 * 2048]);
    let looping = looped(page(&fields, &[tile], true));
    let bounds = Limits::new(1_048_576, 1024, 8, 8, 65_536);
    assert_eq!(
        decode_tiff(&looping, &bounds),
        Err(TiffError::Limit(LimitError::TooMuchOutput {
            limit: 65_536,
            seen: 65_792
        })),
        "two passes of 32 KiB fit; the third page's 256 bytes tip 64 KiB and it is refused"
    );
}

/// Page one holds 4 bytes; page two is 16 bytes of four strips that are all
/// empty, so decoding it would answer a corrupt strip. Under an 18-byte
/// ceiling the page is refused on its own size added to page one's, before
/// the page is allocated or any strip read.
#[test]
fn a_second_page_that_crosses_the_ceiling_is_refused_before_it_decodes() {
    let first = base((4, 1), (8, 1), 1, 1);
    let mut second = base((4, 4), (8, 1), 1, 1);
    set(&mut second, 278, LONG, vec![1]);
    let strips = [vec![1, 2, 3, 4]];
    let empty = vec![Vec::new(); 4];
    let file = chain(&[
        (first.as_slice(), strips.as_slice(), false),
        (second.as_slice(), empty.as_slice(), false),
    ]);
    let bounds = Limits::new(1_048_576, 1024, 8, 8, 18);
    assert_eq!(
        decode_tiff(&file, &bounds),
        Err(TiffError::Limit(LimitError::TooMuchOutput {
            limit: 18,
            seen: 20
        })),
        "4 + 16 bytes cross an 18-byte ceiling before page two decodes"
    );
    let roomy = Limits::new(1_048_576, 1024, 8, 8, 20);
    assert_eq!(
        decode_tiff(&file, &roomy),
        Err(TiffError::CorruptStrip { page: 1, row: 0 }),
        "at 20 bytes the page is admitted and its empty strip is what fails"
    );
}

/// A 512 by 512 tile at 1 or 2 bits holds 32 KiB or 64 KiB packed, under
/// the 64 KiB ceiling, but 256 KiB once each index takes a byte: the tile
/// is refused on what it holds at once, before it is read.
#[test]
fn a_tiled_palette_tile_is_charged_for_its_spread_indices() {
    for (bits, packed, held) in [(1_u32, 32_768_usize, 294_912_usize), (2, 65_536, 327_680)] {
        let mut fields = base((16, 16), (bits, 1), 3, 1);
        set(&mut fields, 320, SHORT, vec![0; 3_usize.wrapping_shl(bits)]);
        set(&mut fields, 322, LONG, vec![512]);
        set(&mut fields, 323, LONG, vec![512]);
        let file = page(&fields, &[vec![0; packed]], true);
        let bounds = Limits::new(1_048_576, 1024, 8, 8, 65_536);
        assert_eq!(
            decode_tiff(&file, &bounds),
            Err(TiffError::Limit(LimitError::TooMuchOutput {
                limit: 65_536,
                seen: held
            })),
            "{bits}-bit tile: {packed} bytes packed, {held} with its indices spread"
        );
    }
}

#[test]
fn ccitt_compression_on_a_page_that_is_not_bilevel_is_refused() {
    let cases = [
        (base((4, 1), (8, 1), 1, 3), "G3 on gray"),
        (base((4, 1), (8, 1), 3, 4), "G4 on a palette"),
        (base((4, 1), (8, 3), 2, 4), "G4 on RGB"),
    ];
    for (fields, named) in cases {
        let what = refusal_naming(&page(&fields, &[vec![0; 4]], false));
        assert!(
            what.contains("CCITT fax compression on a page that is not bilevel"),
            "{named} is refused by name, got: {what}"
        );
    }
}

#[test]
fn samples_that_differ_in_depth_or_format_are_refused() {
    let mut depths = base((4, 1), (8, 3), 2, 1);
    set(&mut depths, 258, SHORT, vec![8, 8, 16]);
    let mut leading = base((4, 1), (8, 3), 2, 1);
    set(&mut leading, 258, SHORT, vec![16, 8, 8]);
    let mut formats = base((4, 1), (8, 3), 2, 1);
    set(&mut formats, 339, SHORT, vec![1, 1, 3]);
    for (fields, named) in [
        (depths, "bits per sample 8, 8, 16"),
        (leading, "bits per sample 16, 8, 8"),
        (formats, "sample formats 1, 1, 3"),
    ] {
        let what = refusal_naming(&page(&fields, &[vec![0; 12]], false));
        assert!(
            what.contains("samples that differ in bit depth or format"),
            "{named} is refused by name, got: {what}"
        );
    }
}

#[test]
fn encoding_a_page_that_is_not_bilevel_is_refused() -> UnitResult {
    let image = decode_one(&gray_page(4, 1, PACKBITS, &[0xfd, 0x0a]))?;
    assert!(
        matches!(
            encode_tiff(&[image], super::Compression::G4, &BOUNDS),
            Err(TiffError::Unsupported { page: 0, .. })
        ),
        "a gray page has no G4 form"
    );
    Ok(())
}
