//! `lgwks legacy fax` on the TIFF pages past bilevel, through the shipped
//! binary: gray, RGB and palette pages decode to the exact PNM bytes the
//! standard names (Netpbm `P5` and `P6`, one byte a sample, a palette index
//! read as the high byte of its 16-bit colour), `fax info` names each page's
//! layout, and a looping IFD chain over a tile taller than its page is
//! refused on the shared output ceiling. One seed draws every page.

use std::error::Error;
use std::path::Path;

use lgwks_std::json::Value;
use lgwks_std::legacy::fax::{self, Compression, TiffImage};
use lgwks_std::legacy::limits::Limits;
use lgwks_std::seeded::Seeded;

use crate::lgwks_scratch::Scratch;
use crate::replay::refuse;
use crate::sim_lgwks_legacy::{SEEDS, bytes, draw, invoke, legacy, refused};

/// What this test returns.
type TestResult = Result<(), Box<dyn Error>>;

/// One IFD entry: its tag, field type (3 SHORT, 4 LONG) and values.
type Entry = (u16, u16, Vec<u32>);

/// PackBits' Compression value.
const PACKBITS: u32 = 32773;

/// One drawn page and what the binary must say of it.
struct Case {
    /// The layout, for a failure message.
    name: &'static str,
    /// The TIFF bytes.
    file: Vec<u8>,
    /// The PNM `decode` must write.
    pnm: Vec<u8>,
    /// The layout `info` names.
    format: &'static str,
    /// Bytes of one decoded row, which `info` names.
    row_bytes: usize,
    /// Width and height in pixels.
    size: (u32, u32),
}

/// The bytes of `values` as `kind` writes them, little-endian.
fn encode(kind: u16, values: &[u32]) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut out = Vec::new();
    for &value in values {
        if kind == 3 {
            out.extend_from_slice(&u16::try_from(value)?.to_le_bytes());
        } else {
            out.extend_from_slice(&value.to_le_bytes());
        }
    }
    Ok(out)
}

/// The tags of a page `size` of `samples` samples of `bits` bits, in
/// `photometric` and `compression`, as one strip of every row.
fn pixel_entries(
    size: (u32, u32),
    (bits, samples): (u32, u32),
    photometric: u32,
    compression: u32,
) -> Vec<Entry> {
    vec![
        (256, 4, vec![size.0]),
        (257, 4, vec![size.1]),
        (258, 3, (0..samples).map(|_| bits).collect()),
        (259, 3, vec![compression]),
        (262, 3, vec![photometric]),
        (277, 3, vec![samples]),
        (278, 4, vec![size.1]),
    ]
}

/// A little-endian TIFF: the header, the one unit's bytes at byte 8, then
/// the IFD of `entries` and the unit's offset and count, then values that do
/// not fit four bytes. `tiled` names the unit a tile, and `looped` makes the
/// IFD's next-IFD word name the IFD itself.
fn tiff(
    entries: &[Entry],
    unit: &[u8],
    (tiled, looped): (bool, bool),
) -> Result<Vec<u8>, Box<dyn Error>> {
    let (offsets, counts) = if tiled { (324, 325) } else { (273, 279) };
    let mut all = entries.to_vec();
    all.push((offsets, 4, vec![8]));
    all.push((counts, 4, vec![u32::try_from(unit.len())?]));
    all.sort_by_key(|entry| entry.0);
    let ifd_at = 8_usize
        .saturating_add(unit.len())
        .saturating_add(unit.len().rem_euclid(2));
    let ifd_len = 2_usize
        .saturating_add(all.len().saturating_mul(12))
        .saturating_add(4);
    let mut out = vec![0x49, 0x49, 42, 0];
    out.extend_from_slice(&u32::try_from(ifd_at)?.to_le_bytes());
    out.extend_from_slice(unit);
    out.resize(ifd_at, 0);
    out.extend_from_slice(&u16::try_from(all.len())?.to_le_bytes());
    let mut blob: Vec<u8> = Vec::new();
    for &(tag, kind, ref values) in &all {
        let encoded = encode(kind, values)?;
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&kind.to_le_bytes());
        out.extend_from_slice(&u32::try_from(values.len())?.to_le_bytes());
        if encoded.len() <= 4 {
            out.extend_from_slice(&encoded);
            out.resize(
                out.len()
                    .saturating_add(4_usize.saturating_sub(encoded.len())),
                0,
            );
        } else {
            let at = ifd_at.saturating_add(ifd_len).saturating_add(blob.len());
            out.extend_from_slice(&u32::try_from(at)?.to_le_bytes());
            blob.extend_from_slice(&encoded);
        }
    }
    let next = if looped { ifd_at } else { 0 };
    out.extend_from_slice(&u32::try_from(next)?.to_le_bytes());
    out.extend_from_slice(&blob);
    Ok(out)
}

/// A PNM: the `magic`, the size, the maximum sample value, then `body`.
fn pnm(magic: &str, size: (u32, u32), body: &[u8]) -> Vec<u8> {
    let mut out = format!("{magic}\n{} {}\n255\n", size.0, size.1).into_bytes();
    out.extend_from_slice(body);
    out
}

/// Packs 4-bit indices two to a byte, each row of `width` padded to a byte.
fn nibbles(indices: &[u8], width: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for row in indices.chunks(width.max(1)) {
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

/// The four pages one seed draws: BlackIsZero gray, WhiteIsZero gray (a
/// byte reads as its complement), RGB and a 4-bit palette.
fn cases(rng: &mut Seeded) -> Result<Vec<Case>, Box<dyn Error>> {
    let size = (
        u32::try_from(draw(rng, 9)?)?.saturating_add(1),
        u32::try_from(draw(rng, 9)?)?.saturating_add(1),
    );
    let width = usize::try_from(size.0)?;
    let pixels = width.saturating_mul(usize::try_from(size.1)?);
    let gray = bytes(rng, pixels)?;
    let inverted: Vec<u8> = gray.iter().map(|byte| !byte).collect();
    let colour = bytes(rng, pixels.saturating_mul(3))?;
    let indices: Vec<u8> = bytes(rng, pixels)?
        .iter()
        .map(|byte| byte.rem_euclid(16))
        .collect();
    let mut map = Vec::new();
    for _ in 0..48 {
        map.push(u32::try_from(draw(rng, 65_536)?)?);
    }
    let mut body = Vec::new();
    for &index in &indices {
        for plane in [0_usize, 16, 32] {
            let at = plane.saturating_add(usize::from(index));
            let channel = map.get(at).ok_or("a palette index past its colour map")?;
            body.push(u8::try_from(channel.wrapping_shr(8))?);
        }
    }
    let mut palette = pixel_entries(size, (4, 1), 3, 1);
    palette.push((320, 3, map));
    let split = (false, false);
    Ok(vec![
        Case {
            name: "BlackIsZero gray",
            file: tiff(&pixel_entries(size, (8, 1), 1, 1), &gray, split)?,
            pnm: pnm("P5", size, &gray),
            format: "Gray8",
            row_bytes: width,
            size,
        },
        Case {
            name: "WhiteIsZero gray",
            file: tiff(&pixel_entries(size, (8, 1), 0, 1), &gray, split)?,
            pnm: pnm("P5", size, &inverted),
            format: "Gray8",
            row_bytes: width,
            size,
        },
        Case {
            name: "RGB",
            file: tiff(&pixel_entries(size, (8, 3), 2, 1), &colour, split)?,
            pnm: pnm("P6", size, &colour),
            format: "Rgb8",
            row_bytes: width.saturating_mul(3),
            size,
        },
        Case {
            name: "4-bit palette",
            file: tiff(&palette, &nibbles(&indices, width), split)?,
            pnm: pnm("P6", size, &body),
            format: "Palette",
            row_bytes: width,
            size,
        },
    ])
}

/// Writes every page of every seed as `in.tif` in `dir`, one at a time, and
/// has `visit` check the binary's answer to it.
fn for_each_case(dir: &Path, mut visit: impl FnMut(u64, &Case) -> TestResult) -> TestResult {
    for seed in SEEDS {
        let mut rng = Seeded::from_seed(seed);
        for case in cases(&mut rng)? {
            std::fs::write(dir.join("in.tif"), &case.file)?;
            visit(seed, &case)?;
        }
    }
    Ok(())
}

/// Every layout `decode` writes as PNM leaves as the exact bytes: the header
/// the layout names, then the rows, a palette index as its colour's high
/// bytes, a WhiteIsZero byte complemented.
#[test]
fn sim_fax_gray_rgb_and_palette_pages_decode_to_exact_pnm_bytes() -> TestResult {
    let scratch = Scratch::fresh("legacy-fax-pnm")?;
    let dir = scratch.dir();
    for_each_case(dir, |seed, case| {
        legacy(dir, &["fax", "decode", "in.tif", "out.pnm"])?;
        if std::fs::read(dir.join("out.pnm"))? != case.pnm {
            return refuse(format!(
                "seed {seed:#x}: the {} page did not decode to its PNM",
                case.name
            ));
        }
        Ok(())
    })
}

/// `info` names a page that is not bilevel by its size, row bytes and layout,
/// and carries no black count.
#[test]
fn sim_fax_info_names_the_layout_of_a_page_that_is_not_bilevel() -> TestResult {
    let scratch = Scratch::fresh("legacy-fax-info")?;
    let dir = scratch.dir();
    for_each_case(dir, |seed, case| {
        let info = legacy(dir, &["fax", "info", "in.tif"])?;
        let facts = lgwks_std::json::json!([{
            "width": case.size.0,
            "height": case.size.1,
            "row_bytes": case.row_bytes,
            "format": case.format,
        }]);
        if info.get("images") != Some(&facts) {
            return refuse(format!(
                "seed {seed:#x}: info on the {} page said {info}",
                case.name
            ));
        }
        Ok(())
    })
}

/// The kind and message of the first refusal in `verdict`.
fn first_refusal(verdict: &Value) -> Option<(&str, &str)> {
    let first = verdict
        .get("refusals")
        .and_then(Value::as_array)
        .and_then(|refusals| refusals.first())?;
    Some((
        first.get("kind").and_then(Value::as_str)?,
        first.get("message").and_then(Value::as_str)?,
    ))
}

/// A 16 by 16 page whose one PackBits tile is 16 by 2,048 (32 KiB of zeros)
/// holds 256 bytes, but its IFD names itself: page 0 decodes, and any read
/// that goes on to page 1 (`info`, or `decode --image=1`) is refused as a
/// malformed file that names its IFD again, after one decode of the page,
/// not on the page ceiling after 4,096 passes of 32 KiB each.
#[test]
fn fax_a_looping_ifd_chain_is_refused_as_malformed() -> TestResult {
    let scratch = Scratch::fresh("legacy-fax-loop")?;
    let dir = scratch.dir();
    let mut entries = pixel_entries((16, 16), (8, 1), 1, PACKBITS);
    entries.push((322, 4, vec![16]));
    entries.push((323, 4, vec![2048]));
    let runs = [0x81_u8, 0].repeat(256);
    std::fs::write(dir.join("loop.tif"), tiff(&entries, &runs, (true, true))?)?;
    legacy(dir, &["fax", "decode", "loop.tif", "page0.pnm"])?;
    for args in [
        &["fax", "info", "loop.tif"][..],
        &["fax", "decode", "loop.tif", "page1.pnm", "--image=1"][..],
    ] {
        let (code, verdict, line) = invoke(dir, args)?;
        match first_refusal(&verdict) {
            Some(("malformed", message))
                if code == Some(2)
                    && message.contains("names the IFD at 520 that was already read") => {}
            _ => {
                return refuse(format!(
                    "lgwks {line} must refuse the loop as malformed, exit {code:?}: {verdict}"
                ));
            }
        }
    }
    Ok(())
}

/// A 16 by 16 4-bit palette page holds 256 index bytes but leaves as a `P6`
/// of 768: a ceiling between them admits the page and refuses its PNM as
/// `bound-exceeded` before the output is built, and the exact size writes it.
#[test]
fn fax_a_palette_page_is_refused_when_its_ppm_passes_the_output_ceiling() -> TestResult {
    let scratch = Scratch::fresh("legacy-fax-palette-out")?;
    let dir = scratch.dir();
    let mut entries = pixel_entries((16, 16), (4, 1), 3, 1);
    entries.push((320, 3, vec![0; 48]));
    let indices = vec![0_u8; 256];
    std::fs::write(
        dir.join("palette.tif"),
        tiff(&entries, &nibbles(&indices, 16), (false, false))?,
    )?;
    let kind = refused(
        dir,
        &[
            "fax",
            "decode",
            "palette.tif",
            "out.pnm",
            "--max-output=500",
        ],
    )?;
    if kind != "bound-exceeded" {
        return refuse(format!(
            "a 768-byte PPM past a 500-byte ceiling gave {kind}"
        ));
    }
    if dir.join("out.pnm").exists() {
        return refuse("a refused page must write nothing");
    }
    legacy(
        dir,
        &[
            "fax",
            "decode",
            "palette.tif",
            "out.pnm",
            "--max-output=768",
        ],
    )?;
    if std::fs::metadata(dir.join("out.pnm"))?.len() != 781 {
        return refuse("the exact ceiling must write the 13-byte header and 768 bytes");
    }
    Ok(())
}

/// 32 letter pages (2,550 by 3,300 bilevel, 1,052,700 bytes each) sum past
/// the 32 MiB output ceiling that each page is far under: `info` names all 32,
/// `decode --image=5` writes page 5's exact PBM, and a page past the end is
/// refused as malformed.
#[test]
fn fax_a_long_fax_whose_pages_sum_past_the_output_ceiling_reads_page_by_page() -> TestResult {
    let scratch = Scratch::fresh("legacy-fax-long")?;
    let dir = scratch.dir();
    let blank = TiffImage::from_bitmap(2550, 3300, &vec![0_u8; 319 * 3300])?;
    let file = fax::encode_tiff(&vec![blank; 32], Compression::G4, &Limits::default())?;
    std::fs::write(dir.join("long.tif"), &file)?;
    let info = legacy(dir, &["fax", "info", "long.tif"])?;
    let page = lgwks_std::json::json!({
        "width": 2550,
        "height": 3300,
        "row_bytes": 319,
        "black": 0,
    });
    if info.get("images") != Some(&Value::Array(vec![page; 32])) {
        return refuse(format!("info must name all 32 blank pages: {info}"));
    }
    legacy(
        dir,
        &["fax", "decode", "long.tif", "fifth.pbm", "--image=5"],
    )?;
    let mut expected = b"P4\n2550 3300\n".to_vec();
    expected.resize(expected.len().saturating_add(319 * 3300), 0);
    if std::fs::read(dir.join("fifth.pbm"))? != expected {
        return refuse("page 5 must decode to its exact blank PBM");
    }
    if refused(
        dir,
        &["fax", "decode", "long.tif", "none.pbm", "--image=32"],
    )? != "malformed"
    {
        return refuse("a page past the 32nd must be refused as malformed");
    }
    Ok(())
}
