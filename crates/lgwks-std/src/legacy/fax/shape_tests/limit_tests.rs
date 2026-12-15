//! Tests of what bounds a TIFF decode: the output ceiling is per page, an IFD
//! the chain names twice is refused, the bytes the strips name are capped by
//! the input ceiling, one page decodes without the rest, and only the layouts
//! the reader admits decode.

use super::tiff_shapes::{
    LONG, SHORT, aliased, base, chain, cycle, looped, lzw, pack_codes, packbits, page, set,
};
use super::{BOUNDS, LZW, PACKBITS, PixelFormat, TiffError, TiffImage, UnitResult, decode_tiff};
use crate::legacy::fax::{Compression, decode_tiff_page, encode_tiff, pages};
use crate::legacy::limits::{LimitError, Limits};

/// An IFD the chain names twice is read once: a self-pointing IFD is refused
/// when page 1 would be it again, and a cycle of two (A, B, A) when page 2
/// would be A. The page ceiling is never what ends the loop.
#[test]
fn an_ifd_chain_that_names_an_ifd_twice_is_refused() {
    let fields = base((4, 1), (8, 1), 1, 1);
    let unit = [vec![1, 2, 3, 4]];
    let looping = looped(page(&fields, &unit, false));
    assert_eq!(
        decode_tiff(&looping, &BOUNDS),
        Err(TiffError::IfdLoop { page: 1, offset: 8 }),
        "an IFD that names itself"
    );
    let pair = [(fields.as_slice(), unit.as_slice(), false); 2];
    assert_eq!(
        decode_tiff(&cycle(&pair, 0), &BOUNDS),
        Err(TiffError::IfdLoop { page: 2, offset: 8 }),
        "A, B, A"
    );
    assert_eq!(
        decode_tiff(&chain(&pair), &BOUNDS).map(|pages| pages.len()),
        Ok(2),
        "two IFDs that differ are two pages"
    );
}

/// A 16 by 16 page whose one tile is 16 by 2,048 holds 256 bytes and decodes
/// 32 KiB a pass. Looped, it is decoded once and refused at its second
/// visit, not again until the page ceiling.
#[test]
fn a_looped_tile_taller_than_its_page_is_decoded_once() {
    let mut fields = base((16, 16), (8, 1), 1, LZW);
    set(&mut fields, 322, LONG, vec![16]);
    set(&mut fields, 323, LONG, vec![2048]);
    let tile = lzw(&vec![0_u8; 16 * 2048]);
    let looping = looped(page(&fields, &[tile], true));
    assert_eq!(
        decode_tiff(&looping, &BOUNDS),
        Err(TiffError::IfdLoop { page: 1, offset: 8 }),
        "the second visit is refused before the tile is decoded again"
    );
}

/// Page one holds 4 bytes and page two 16, under an 18-byte ceiling: each
/// page fits it alone, and the ceiling is per page, so both decode though
/// their sum does not.
#[test]
fn pages_that_each_fit_the_ceiling_decode_though_their_sum_passes_it() {
    let first = base((4, 1), (8, 1), 1, 1);
    let mut second = base((4, 4), (8, 1), 1, 1);
    set(&mut second, 278, LONG, vec![1]);
    let strips = [vec![1, 2, 3, 4]];
    let rows: Vec<Vec<u8>> = (0..4_u8).map(|row| vec![row; 4]).collect();
    let file = chain(&[
        (first.as_slice(), strips.as_slice(), false),
        (second.as_slice(), rows.as_slice(), false),
    ]);
    let bounds = Limits::new(1_048_576, 1024, 8, 8, 18);
    let sizes = decode_tiff(&file, &bounds)
        .map(|pages| pages.iter().map(|image| image.bitmap().len()).collect());
    assert_eq!(sizes, Ok(vec![4_usize, 16]), "4 + 16 bytes under 18 each");
}

/// A 300-dpi letter page is 2,550 by 3,300 bilevel pixels, 1,052,700 bytes;
/// 32 of them are 33,686,400 bytes, past the 33,554,432-byte default output
/// ceiling that each page is far under.
#[test]
fn thirty_two_letter_pages_decode_though_their_sum_passes_the_output_ceiling() -> UnitResult {
    let limits = Limits::default();
    let blank = TiffImage::from_bitmap(2550, 3300, &vec![0_u8; 319 * 3300])?;
    let pages = vec![blank; 32];
    let file = encode_tiff(&pages, Compression::G4, &limits)?;
    assert_eq!(
        decode_tiff(&file, &limits)?,
        pages,
        "every page of a long fax decodes under the default ceilings"
    );
    Ok(())
}

/// Pages 0 and 1 are good and page 2 holds an empty strip: page 1 is read
/// without touching page 2, page 2 and any page past it are refused, and a
/// page past the end of a good chain is `None`.
#[test]
fn decoding_one_page_stops_after_it() -> UnitResult {
    let fields = base((4, 1), (8, 1), 1, 1);
    let good = [vec![5, 6, 7, 8]];
    let empty = [Vec::new()];
    let file = chain(&[
        (fields.as_slice(), good.as_slice(), false),
        (fields.as_slice(), good.as_slice(), false),
        (fields.as_slice(), empty.as_slice(), false),
    ]);
    assert_eq!(
        decode_tiff(&file, &BOUNDS),
        Err(TiffError::CorruptStrip { page: 2, row: 0 }),
        "the whole file holds a bad page"
    );
    let second = decode_tiff_page(&file, &BOUNDS, 1)?;
    assert_eq!(
        second.as_ref().map(TiffImage::bitmap),
        Some([5, 6, 7, 8].as_slice()),
        "page 1 is returned alone"
    );
    assert_eq!(
        decode_tiff_page(&file, &BOUNDS, 2),
        Err(TiffError::CorruptStrip { page: 2, row: 0 })
    );
    assert_eq!(
        decode_tiff_page(&file, &BOUNDS, 3),
        Err(TiffError::CorruptStrip { page: 2, row: 0 }),
        "a later page is reached through the bad one"
    );
    let two = chain(&[
        (fields.as_slice(), good.as_slice(), false),
        (fields.as_slice(), good.as_slice(), false),
    ]);
    assert_eq!(decode_tiff_page(&two, &BOUNDS, 2), Ok(None));
    Ok(())
}

/// Ten distinct 64 by 64 bilevel pages of 512 bytes each, under a 2,000-byte
/// retained ceiling. Returned together they sum to 5,120: the fourth page
/// would make 2,048, so it is refused on that sum before its bitmap is
/// allocated, though its strip is empty and decoding it would answer a
/// corrupt strip. Streamed, each page is held alone, so all ten are read.
#[test]
fn a_run_of_pages_whose_retained_sum_passes_the_ceiling_is_refused_before_the_crossing_page() {
    let fields = base((64, 64), (1, 1), 0, PACKBITS);
    let blank = [[0x81_u8, 0].repeat(4)];
    let empty = [Vec::new()];
    let good = (fields.as_slice(), blank.as_slice(), false);
    let bad = (fields.as_slice(), empty.as_slice(), false);
    let bounds = Limits::new(1_048_576, 1024, 64, 8, 4_194_304).with_max_retained_bytes(2000);
    let refused = Err(TiffError::Limit(LimitError::TooMuchOutput {
        limit: 2000,
        seen: 2048,
    }));
    assert_eq!(
        decode_tiff(&chain(&[good, good, good, bad, good, good]), &bounds),
        refused,
        "the crossing page is refused on the retained sum, not on its strip"
    );
    let all = chain(&[good; 10]);
    assert_eq!(
        decode_tiff(&all, &bounds),
        refused,
        "ten good pages cross it too"
    );
    let streamed: Result<Vec<usize>, TiffError> = pages(&all, &bounds)
        .map(|page| page.map(|image| image.bitmap().len()))
        .collect();
    assert_eq!(streamed, Ok(vec![512; 10]), "streamed, no page is kept");
    let exact = bounds.with_max_retained_bytes(5120);
    assert_eq!(
        decode_tiff(&all, &exact).map(|kept| kept.len()),
        Ok(10),
        "a ceiling at the sum keeps every page"
    );
    assert_eq!(
        decode_tiff(&all, &exact.with_max_retained_bytes(5119)),
        Err(TiffError::Limit(LimitError::TooMuchOutput {
            limit: 5119,
            seen: 5120
        })),
        "one byte under the sum refuses the last page"
    );
}

/// Pages 0 and 1 are good and page 2 holds an empty strip: the iterator
/// yields the two good pages before it reaches the bad one, answers its
/// refusal, and ends. Bytes that are no TIFF answer one refusal and end.
#[test]
fn pages_are_decoded_one_at_a_time() {
    let fields = base((2, 1), (8, 1), 1, 1);
    let good = [vec![9, 10]];
    let empty = [Vec::new()];
    let file = chain(&[
        (fields.as_slice(), good.as_slice(), false),
        (fields.as_slice(), good.as_slice(), false),
        (fields.as_slice(), empty.as_slice(), false),
    ]);
    let mut walk = pages(&file, &BOUNDS);
    assert!(matches!(walk.next(), Some(Ok(_))), "page 0");
    assert!(matches!(walk.next(), Some(Ok(_))), "page 1");
    assert!(
        matches!(
            walk.next(),
            Some(Err(TiffError::CorruptStrip { page: 2, row: 0 }))
        ),
        "page 2 is refused when it is reached"
    );
    assert!(walk.next().is_none(), "the walk ends after a refusal");
    let mut garbage = pages(&[0_u8; 3], &BOUNDS);
    assert!(matches!(garbage.next(), Some(Err(_))), "no TIFF header");
    assert!(garbage.next().is_none());
}

/// A 300-dpi letter gray page (8,415,000 bytes), an A4 gray page at 300 dpi
/// and a 200-dpi letter RGB page (11,220,000 bytes) are each over the 8 MiB
/// input ceiling and under the 32 MiB output ceiling: the default limits
/// decode them, since a page's size is held to the output ceiling alone.
#[test]
fn default_limits_decode_letter_and_a4_scans_past_the_input_ceiling()
-> Result<(), Box<dyn std::error::Error>> {
    let bounds = Limits::default();
    for (width, height, samples, photometric) in [
        (2550_u32, 3300_u32, 1_u32, 1_u32),
        (2480, 3508, 1, 1),
        (1700, 2200, 3, 2),
    ] {
        let bytes = usize::try_from(width)?
            .saturating_mul(usize::try_from(height)?)
            .saturating_mul(usize::try_from(samples)?);
        let strip = packbits(&vec![0xff_u8; bytes]);
        let fields = base((width, height), (8, samples), photometric, PACKBITS);
        let file = page(&fields, &[strip], false);
        let decoded = decode_tiff(&file, &bounds)?;
        assert_eq!(
            decoded.first().map(|image| image.bitmap().len()),
            Some(bytes),
            "{width}x{height}x{samples} is {bytes} bytes and fits the output ceiling"
        );
    }
    Ok(())
}

/// 2,000 one-row strips that all name one run of stored bytes sum to far
/// more than the file holds, so the input ceiling on summed stored bytes
/// refuses them, though each strip alone decodes to one cheap row. The run
/// pads the row's codes with LZW clear codes, or PackBits no-ops, which cost
/// a step each and emit nothing. Ten aliases are within the ceiling.
#[test]
fn strips_that_alias_a_padded_run_are_refused_on_the_read_budget() {
    let clears = [(256_u16, 9_u8)].repeat(3000);
    let pixels = [(1_u16, 9_u8), (2, 9), (3, 9), (4, 9), (257, 9)];
    let lzw_run = pack_codes(&[clears.as_slice(), pixels.as_slice()].concat());
    let mut packbits_run = vec![0x80_u8; 3000];
    packbits_run.extend_from_slice(&[3, 1, 2, 3, 4]);
    let bounds = Limits::new(65_536, 4096, 4, 4, 4_194_304);
    for (name, compression, run) in [
        ("LZW clear codes", LZW, lzw_run),
        ("PackBits no-ops", PACKBITS, packbits_run),
    ] {
        let tall = |rows: u32| {
            let mut fields = base((4, rows), (8, 1), 1, compression);
            set(&mut fields, 278, LONG, vec![1]);
            fields
        };
        let ten = aliased(&tall(10), &run, 10);
        assert_eq!(
            decode_tiff(&ten, &bounds).map(|pages| pages.len()),
            Ok(1),
            "{name}: ten strips of {} bytes sum under the ceiling",
            run.len()
        );
        let many = aliased(&tall(2000), &run, 2000);
        let sum = 65_536_usize
            .div_euclid(run.len())
            .saturating_add(1)
            .saturating_mul(run.len());
        assert_eq!(
            decode_tiff(&many, &bounds),
            Err(TiffError::Limit(LimitError::TooManyBytes {
                limit: 65_536,
                seen: sum
            })),
            "{name}: 2,000 aliases are refused on the strip that passes 64 KiB"
        );
    }
}

/// Every (photometric, samples, bits) of 0 to 9, 1 to 5 and the depths 1, 2,
/// 4, 8, 16 and 32 is either one of these pixel layouts and decodes, or is
/// refused by name: bilevel and gray at 1 or 8 bits (photometric 0 or 1, one
/// sample), RGB at 8 bits (photometric 2, three samples), and a palette
/// (photometric 3, one sample) at 1, 2, 4 or 8 bits.
#[test]
fn only_the_layouts_the_reader_admits_decode() {
    let mut admitted = 0_u32;
    for photometric in 0..=9_u32 {
        for samples in 1..=5_u32 {
            for bits in [1_u32, 2, 4, 8, 16, 32] {
                let layout = match (photometric, samples, bits) {
                    (0 | 1, 1, 1) => Some(PixelFormat::Bilevel),
                    (0 | 1, 1, 8) => Some(PixelFormat::Gray8),
                    (2, 3, 8) => Some(PixelFormat::Rgb8),
                    (3, 1, 1 | 2 | 4 | 8) => Some(PixelFormat::Palette),
                    _ => None,
                };
                let mut fields = base((4, 1), (bits, samples), photometric, 1);
                if photometric == 3 && bits <= 8 {
                    set(&mut fields, 320, SHORT, vec![0; 3_usize.wrapping_shl(bits)]);
                }
                let file = page(&fields, &[vec![0; 64]], false);
                let verdict = decode_tiff(&file, &BOUNDS);
                let named = format!("photometric {photometric}, {samples} samples, {bits} bits");
                match layout {
                    Some(format) => {
                        admitted = admitted.saturating_add(1);
                        let formats: Result<Vec<PixelFormat>, TiffError> =
                            verdict.map(|pages| pages.iter().map(TiffImage::format).collect());
                        assert_eq!(formats, Ok(vec![format]), "{named} decodes as {format:?}");
                    }
                    None => assert!(
                        matches!(verdict, Err(TiffError::Unsupported { page: 0, .. })),
                        "{named} is refused as unsupported, got {verdict:?}"
                    ),
                }
            }
        }
    }
    assert_eq!(admitted, 2 + 2 + 1 + 4, "the layouts the sweep reaches");
}
