//! The fax codec: TIFF pages to PNM images, and bilevel pages from PBM.
//!
//! PBM `P4` packs rows exactly as a bilevel TIFF page does here, most
//! significant bit first, a set bit black, each row padded to a whole byte,
//! so a page crosses between the two formats without one bit moved. A
//! grayscale page leaves as `P5`, and an RGB or palette page as `P6`.

use lgwks_std::legacy::fax::{self, Compression, PixelFormat, TiffError, TiffImage};

use super::super::common::{self, Refusal};
use super::{Fact, Invocation, codec_refusal, human, unknown_action, write_file, wrote};

/// `fax info <in>`, `fax decode <in> <out.pbm>` and `fax encode <in.pbm> <out>`.
pub(super) fn fax(call: &Invocation<'_>) -> Result<Fact, Refusal> {
    call.allow(&["image", "compression"])?;
    let action = call.word(0, "an action: info, decode or encode")?;
    let input = call.read(call.word(1, "an input file")?)?;
    match action {
        "info" => {
            let mut lines = Vec::new();
            let mut facts = Vec::new();
            for (index, decoded) in fax::pages(&input, &call.limits).enumerate() {
                let page = decoded.map_err(|error: TiffError| codec_refusal(&error))?;
                let (width, height, row_bytes) = (page.width(), page.height(), page.row_bytes());
                if page.format() == PixelFormat::Bilevel {
                    let black: u32 = page.bitmap().iter().map(|byte| byte.count_ones()).sum();
                    lines.push(format!(
                        "image {index}: {width} x {height}, {row_bytes} bytes a row, {black} black"
                    ));
                    facts.push(lgwks_std::json::json!({
                        "width": width,
                        "height": height,
                        "row_bytes": row_bytes,
                        "black": black,
                    }));
                } else {
                    let format = format!("{:?}", page.format());
                    lines.push(format!(
                        "image {index}: {width} x {height}, {row_bytes} bytes a row, {format}"
                    ));
                    facts.push(lgwks_std::json::json!({
                        "width": width,
                        "height": height,
                        "row_bytes": row_bytes,
                        "format": format,
                    }));
                }
            }
            Ok(Fact {
                value: lgwks_std::json::json!({ "images": facts }),
                human: human(&lines),
            })
        }
        "decode" => {
            let output = call.word(2, "an output PBM file")?;
            let wanted = call.number("image", 0)?;
            let decoded = fax::decode_tiff_page(&input, &call.limits, wanted)
                .map_err(|error: TiffError| codec_refusal(&error))?;
            let Some(page) = decoded else {
                return common::refuse(Refusal::whole(format!(
                    "--image={wanted} is past the file's last image"
                )));
            };
            let pnm = to_pnm(&page, call.max_output)?;
            write_file(output, &pnm)?;
            Ok(wrote(output, pnm.len()))
        }
        "encode" => {
            let output = call.word(2, "an output TIFF file")?;
            let compression = match call.option("compression") {
                None | Some("g4") => Compression::G4,
                Some("g3") => Compression::G3,
                Some("raw") => Compression::Raw,
                Some(other) => {
                    return common::refuse(Refusal::whole(format!(
                        "--compression={other} is not one of g3, g4 or raw"
                    )));
                }
            };
            let page = from_pbm(&input)?;
            let tiff = fax::encode_tiff(&[page], compression, &call.limits)
                .map_err(|error: TiffError| codec_refusal(&error))?;
            write_file(output, &tiff)?;
            Ok(wrote(output, tiff.len()))
        }
        other => unknown_action(call, other, "info, decode or encode"),
    }
}

/// One page as a PNM: a `P4` PBM for a bilevel page, a `P5` PGM for a gray
/// one, else a `P6` PPM (a palette page with its colours looked up and cut
/// to 8 bits a channel). The header, then each row.
fn to_pnm(page: &TiffImage, max_output: usize) -> Result<Vec<u8>, Refusal> {
    let (magic, maxval) = match page.format() {
        PixelFormat::Bilevel => ("P4", ""),
        PixelFormat::Gray8 => ("P5", "255\n"),
        PixelFormat::Rgb8 | PixelFormat::Palette => ("P6", "255\n"),
        other => {
            return common::refuse(Refusal::whole(format!("a {other:?} page has no PNM form")));
        }
    };
    let mut pnm = format!("{magic}\n{} {}\n{maxval}", page.width(), page.height()).into_bytes();
    if page.format() == PixelFormat::Palette {
        let body = page.bitmap().len().saturating_mul(3);
        if body > max_output {
            return common::refuse(Refusal::bound(format!(
                "a palette page leaves as {body} PPM bytes, past the {max_output}-byte output ceiling; raise it with --max-output"
            )));
        }
        pnm.reserve(body);
    }
    for at in 0..page.height() {
        let Some(row) = page.row(at) else {
            continue;
        };
        if page.format() != PixelFormat::Palette {
            pnm.extend_from_slice(row);
            continue;
        }
        for &index in row {
            let Some(&[red, green, blue]) = page.palette().get(usize::from(index)) else {
                return common::refuse(Refusal::whole(format!(
                    "palette index {index} is past the file's colour map"
                )));
            };
            for channel in [red, green, blue] {
                let [high, _] = channel.to_be_bytes();
                pnm.push(high);
            }
        }
    }
    Ok(pnm)
}

/// The next PBM header token at or after `at`, past whitespace and `#`
/// comments: its bytes and the offset just past it.
fn token(bytes: &[u8], from: usize) -> Result<(&[u8], usize), Refusal> {
    let mut at = from;
    loop {
        match bytes.get(at).copied() {
            None => {
                return common::refuse(Refusal::whole(String::from(
                    "the PBM header ends before its magic, width and height",
                )));
            }
            Some(b'#') => {
                while let Some(byte) = bytes.get(at).copied() {
                    if byte == b'\n' {
                        break;
                    }
                    at = at.saturating_add(1);
                }
            }
            Some(byte) if byte.is_ascii_whitespace() => at = at.saturating_add(1),
            Some(_) => break,
        }
    }
    let start = at;
    while let Some(byte) = bytes.get(at).copied() {
        if byte.is_ascii_whitespace() {
            break;
        }
        at = at.saturating_add(1);
    }
    match bytes.get(start..at) {
        Some(word) => Ok((word, at)),
        None => common::refuse(Refusal::whole(String::from("the PBM header is cut short"))),
    }
}

/// The page a `P4` PBM holds: magic, width and height, one whitespace
/// byte, then the packed rows.
fn from_pbm(bytes: &[u8]) -> Result<TiffImage, Refusal> {
    let (magic, at) = token(bytes, 0)?;
    let (width, at) = token(bytes, at)?;
    let (height, at) = token(bytes, at)?;
    if magic != b"P4" {
        return common::refuse(Refusal::whole(String::from(
            "only binary PBM (P4) is read; save the bitmap as raw PBM",
        )));
    }
    let width = dimension(width, "width")?;
    let height = dimension(height, "height")?;
    let Some(rows) = bytes.get(at.saturating_add(1)..) else {
        return common::refuse(Refusal::whole(String::from(
            "the PBM ends at its header, with no rows",
        )));
    };
    TiffImage::from_bitmap(width, height, rows).map_err(|error: TiffError| codec_refusal(&error))
}

/// One PBM header number, refused when it is not a decimal `u32`.
fn dimension(spelled: &[u8], what: &str) -> Result<u32, Refusal> {
    let text = String::from_utf8_lossy(spelled);
    text.parse::<u32>()
        .map_err(|error| Refusal::whole(format!("the PBM {what} {text} is not a number: {error}")))
}
