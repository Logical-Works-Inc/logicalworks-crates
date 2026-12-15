//! TIFF fixtures for the shape tests of `lgwks_std::legacy::fax`: a builder
//! for one little-endian page, the PackBits and LZW encoders the reader has
//! none of, and the cutting of an image into tiles and planes.
//!
//! Written from TIFF 6.0 Sections 2 (IFD layout), 9 (PackBits), 13 (LZW, with
//! the early code-width change) and 15 (tiles). The unit tests and the
//! integration simulations load this one file, so both build their pages and
//! streams the same way.

use std::collections::BTreeMap;

/// The SHORT field type.
pub(crate) const SHORT: u16 = 3;

/// The LONG field type.
pub(crate) const LONG: u16 = 4;

/// One IFD entry to write: its tag, field type and values.
pub(crate) type Field = (u16, u16, Vec<u32>);

/// The ClearCode of TIFF LZW.
const CLEAR: u16 = 256;

/// The end code of TIFF LZW.
const END: u16 = 257;

/// Entries in a 12-bit table.
const TABLE: usize = 4096;

/// The entry count at which a normal encoder clears the table.
const CLEAR_AT: usize = 4094;

/// The byte that pads the edge tiles, so a reader that kept it would show.
pub(crate) const TILE_FILL: u8 = 0xee;

/// The tags of a page `width` by `height` of `samples` samples of `bits`
/// bits, in `photometric` and `compression`, as one strip of every row.
pub(crate) fn base(
    (width, height): (u32, u32),
    (bits, samples): (u32, u32),
    photometric: u32,
    compression: u32,
) -> Vec<Field> {
    vec![
        (256, LONG, vec![width]),
        (257, LONG, vec![height]),
        (258, SHORT, (0..samples).map(|_| bits).collect()),
        (259, SHORT, vec![compression]),
        (262, SHORT, vec![photometric]),
        (277, SHORT, vec![samples]),
        (278, LONG, vec![height]),
    ]
}

/// Sets `tag` in `fields`, replacing any value it held.
pub(crate) fn set(fields: &mut Vec<Field>, tag: u16, kind: u16, values: Vec<u32>) {
    fields.retain(|field| field.0 != tag);
    fields.push((tag, kind, values));
}

/// The bytes of `values` as `kind` writes them, little-endian.
fn encode_values(kind: u16, values: &[u32]) -> Vec<u8> {
    let mut out = Vec::new();
    for value in values {
        let [first, second, third, fourth] = value.to_le_bytes();
        out.extend_from_slice(&[first, second]);
        if kind != SHORT {
            out.extend_from_slice(&[third, fourth]);
        }
    }
    out
}

/// A `usize` as the four bytes an offset or count field holds.
fn word(value: usize) -> [u8; 4] {
    let [first, second, third, fourth, ..] = value.to_le_bytes();
    [first, second, third, fourth]
}

/// Bytes an entry's values take, by its field type.
const fn size_of(kind: u16, count: usize) -> usize {
    count.saturating_mul(if kind == SHORT { 2 } else { 4 })
}

/// One page to write: its fields, its units (strips, or tiles when the flag
/// is set).
pub(crate) type Page<'a> = (&'a [Field], &'a [Vec<u8>], bool);

/// A one-page little-endian TIFF: `fields` plus the offsets and byte counts
/// of `units` (strips, or tiles when `tiled`), the IFD at byte 8, values
/// that do not fit four bytes after it, then each unit's bytes.
pub(crate) fn page(fields: &[Field], units: &[Vec<u8>], tiled: bool) -> Vec<u8> {
    chain(&[(fields, units, tiled)])
}

/// A little-endian TIFF of `pages`, each next-IFD word naming the next page,
/// so a file can hold pages of different shapes.
pub(crate) fn chain(pages: &[Page<'_>]) -> Vec<u8> {
    lay_out(pages).0
}

/// The file of [`chain`] and the byte each page's IFD starts at.
fn lay_out(pages: &[Page<'_>]) -> (Vec<u8>, Vec<usize>) {
    let mut out: Vec<u8> = vec![0x49, 0x49, 42, 0, 8, 0, 0, 0];
    let mut starts = Vec::new();
    for (index, &(fields, units, tiled)) in pages.iter().enumerate() {
        let more = index.saturating_add(1) < pages.len();
        starts.push(out.len());
        let section = write_page((fields, units, tiled), out.len(), more);
        out.extend_from_slice(&section);
    }
    (out, starts)
}

/// [`chain`] whose last page names the IFD of page `back` as its next: a
/// cycle of every page from `back` on.
pub(crate) fn cycle(pages: &[Page<'_>], back: usize) -> Vec<u8> {
    let (file, starts) = lay_out(pages);
    match (starts.last(), starts.get(back)) {
        (Some(&last), Some(&to)) => link(file, last, to),
        _ => file,
    }
}

/// One page's IFD, out-of-line values and units, laid out from byte `at`;
/// with `more` the next-IFD word names the byte after the page, which the
/// page is padded to even.
fn write_page((fields, units, tiled): Page<'_>, at: usize, more: bool) -> Vec<u8> {
    let (offsets_tag, counts_tag) = if tiled { (324, 325) } else { (273, 279) };
    // Fields that already name the offsets are written as given, so a
    // test can point many units at one range of bytes.
    let explicit = fields.iter().any(|field| field.0 == offsets_tag);
    let mut all: Vec<Field> = fields.to_vec();
    if !explicit {
        all.push((offsets_tag, LONG, vec![0; units.len()]));
        all.push((counts_tag, LONG, vec![0; units.len()]));
    }
    all.sort_by_key(|field| field.0);
    let ifd_len = 2_usize
        .saturating_add(all.len().saturating_mul(12))
        .saturating_add(4);
    let out_of_line: usize = all
        .iter()
        .map(|field| {
            let held = size_of(field.1, field.2.len());
            if held > 4 {
                held.saturating_add(held.rem_euclid(2))
            } else {
                0
            }
        })
        .sum();
    let mut unit_at = at.saturating_add(ifd_len).saturating_add(out_of_line);
    let mut offsets = Vec::new();
    let mut counts = Vec::new();
    for unit in units {
        offsets.push(u32::from_le_bytes(word(unit_at)));
        counts.push(u32::from_le_bytes(word(unit.len())));
        unit_at = unit_at.saturating_add(unit.len());
    }
    let next = if more {
        unit_at.saturating_add(unit_at.rem_euclid(2))
    } else {
        0
    };
    let blob_at = at.saturating_add(ifd_len);
    let mut ifd: Vec<u8> = Vec::new();
    let mut blob: Vec<u8> = Vec::new();
    let [count_low, count_high, ..] = all.len().to_le_bytes();
    ifd.extend_from_slice(&[count_low, count_high]);
    for entry in &all {
        let &(tag, kind, ref listed) = entry;
        let values = if tag == offsets_tag && !explicit {
            &offsets
        } else if tag == counts_tag && !explicit {
            &counts
        } else {
            listed
        };
        let encoded = encode_values(kind, values);
        ifd.extend_from_slice(&tag.to_le_bytes());
        ifd.extend_from_slice(&kind.to_le_bytes());
        ifd.extend_from_slice(&word(values.len()));
        if encoded.len() <= 4 {
            ifd.extend_from_slice(&encoded);
            ifd.resize(
                ifd.len()
                    .saturating_add(4_usize.saturating_sub(encoded.len())),
                0,
            );
        } else {
            ifd.extend_from_slice(&word(blob_at.saturating_add(blob.len())));
            blob.extend_from_slice(&encoded);
            if !blob.len().is_multiple_of(2) {
                blob.push(0);
            }
        }
    }
    ifd.extend_from_slice(&word(next));
    let mut out = ifd;
    out.extend_from_slice(&blob);
    for unit in units {
        out.extend_from_slice(unit);
    }
    if more && !out.len().is_multiple_of(2) {
        out.push(0);
    }
    out
}

/// A one-page TIFF of `fields` whose `copies` strips all name the one range
/// of bytes `unit`: the offset and byte-count arrays hold it `copies` times.
pub(crate) fn aliased(fields: &[Field], unit: &[u8], copies: usize) -> Vec<u8> {
    let build = |at: usize| {
        let mut all = fields.to_vec();
        all.push((273, LONG, vec![u32::from_le_bytes(word(at)); copies]));
        all.push((
            279,
            LONG,
            vec![u32::from_le_bytes(word(unit.len())); copies],
        ));
        page(&all, &[unit.to_vec()], false)
    };
    // The unit is the file's last bytes and the arrays do not change size
    // with their values, so one build finds where the unit sits.
    let at = build(0).len().saturating_sub(unit.len());
    build(at)
}

/// `file` with the next-IFD word of its first page naming the first page
/// again: a chain that loops. A file with no IFD at byte 8 is returned as it
/// came.
pub(crate) fn looped(file: Vec<u8>) -> Vec<u8> {
    link(file, 8, 8)
}

/// `file` with the next-IFD word of the IFD at `ifd_at` set to `to`. A file
/// with no IFD there is returned as it came.
fn link(mut file: Vec<u8>, ifd_at: usize, to: usize) -> Vec<u8> {
    let entries = match file.get(ifd_at..ifd_at.saturating_add(2)) {
        Some(&[low, high]) => usize::from(u16::from_le_bytes([low, high])),
        _ => return file,
    };
    let next_at = ifd_at
        .saturating_add(2)
        .saturating_add(entries.saturating_mul(12));
    if let Some(next) = file.get_mut(next_at..next_at.saturating_add(4)) {
        for (slot, byte) in next.iter_mut().zip(word(to)) {
            *slot = byte;
        }
    }
    file
}

/// How many bytes from `at` repeat `byte`, counting no more than `most`.
fn run_at(data: &[u8], at: usize, byte: u8, most: usize) -> usize {
    data.iter()
        .skip(at)
        .take(most)
        .take_while(|&&next| next == byte)
        .count()
}

/// PackBits: runs of three or more as a repeat, the rest as literals of up
/// to 128 bytes (TIFF 6.0 Section 9).
pub(crate) fn packbits(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut at = 0_usize;
    while let Some(&byte) = data.get(at) {
        let run = run_at(data, at, byte, 128);
        if run >= 3 {
            let [repeats, ..] = run.saturating_sub(1).to_le_bytes();
            out.push(0_u8.wrapping_sub(repeats));
            out.push(byte);
            at = at.saturating_add(run);
            continue;
        }
        let mut len = 0_usize;
        while len < 128 {
            let Some(&here) = data.get(at.saturating_add(len)) else {
                break;
            };
            if run_at(data, at.saturating_add(len), here, 3) >= 3 {
                break;
            }
            len = len.saturating_add(1);
        }
        let [header, ..] = len.saturating_sub(1).to_le_bytes();
        out.push(header);
        out.extend(data.iter().skip(at).take(len));
        at = at.saturating_add(len);
    }
    out
}

/// Packs `(code, width)` pairs into bytes, most significant bit first, the
/// last byte padded with zeros.
pub(crate) fn pack_codes(codes: &[(u16, u8)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut held: u32 = 0;
    let mut bits: u32 = 0;
    for &(code, width) in codes {
        held = held.wrapping_shl(u32::from(width)) | u32::from(code);
        bits = bits.saturating_add(u32::from(width));
        while bits >= 8 {
            bits = bits.saturating_sub(8);
            let [byte, ..] = held.wrapping_shr(bits).to_le_bytes();
            out.push(byte);
            held &= 1_u32.wrapping_shl(bits).saturating_sub(1);
        }
    }
    if bits > 0 {
        let [last, ..] = held.wrapping_shl(8_u32.saturating_sub(bits)).to_le_bytes();
        out.push(last);
    }
    out
}

/// The width of the code after the encoder's table holds `next` entries:
/// TIFF 6.0 switches to a wider code one entry before the code space ends.
const fn width_after(next: usize) -> u8 {
    if next >= 2048 {
        12
    } else if next >= 1024 {
        11
    } else if next >= 512 {
        10
    } else {
        9
    }
}

/// The codes of TIFF LZW for `data`: a ClearCode, the string codes, an end
/// code. The table is cleared when it holds `clear_at` entries; with
/// `usize::MAX` it fills and stays full.
pub(crate) fn lzw_codes(data: &[u8], clear_at: usize) -> Vec<(u16, u8)> {
    let mut codes: Vec<(u16, u8)> = vec![(CLEAR, 9)];
    let mut table: BTreeMap<(u16, u8), u16> = BTreeMap::new();
    let mut next: usize = 258;
    let mut width: u8 = 9;
    let mut held: Option<u16> = None;
    for &byte in data {
        let Some(prefix) = held else {
            held = Some(u16::from(byte));
            continue;
        };
        if let Some(&known) = table.get(&(prefix, byte)) {
            held = Some(known);
            continue;
        }
        codes.push((prefix, width));
        if next < TABLE {
            if let Ok(entry) = u16::try_from(next) {
                table.insert((prefix, byte), entry);
            }
            next = next.saturating_add(1);
        }
        if next >= clear_at {
            codes.push((CLEAR, width));
            table.clear();
            next = 258;
            width = 9;
        } else {
            width = width_after(next);
        }
        held = Some(u16::from(byte));
    }
    if let Some(prefix) = held {
        codes.push((prefix, width));
        next = next.saturating_add(1).min(TABLE);
        width = width_after(next);
    }
    codes.push((END, width));
    codes
}

/// TIFF LZW bytes for `data`, the table cleared at the usual 4,094 entries.
pub(crate) fn lzw(data: &[u8]) -> Vec<u8> {
    pack_codes(&lzw_codes(data, CLEAR_AT))
}

/// Horizontal differencing (TIFF 6.0 Section 14) of 8-bit rows: each byte
/// after the first pixel of a row becomes its difference from the pixel to
/// its left, `stride` bytes back.
pub(crate) fn difference(data: &[u8], row_bytes: usize, stride: usize) -> Vec<u8> {
    let mut out = data.to_vec();
    let width = row_bytes.max(1);
    for (row, source) in out.chunks_mut(width).zip(data.chunks(width)) {
        for index in stride..row.len() {
            let left = source.get(index.saturating_sub(stride)).copied();
            if let (Some(left), Some(slot)) = (left, row.get_mut(index)) {
                *slot = slot.wrapping_sub(left);
            }
        }
    }
    out
}

/// Cuts `data`, rows of `width` pixels of `pixel` bytes, into tiles of
/// `tile_width` by `tile_length`, left to right then top to bottom, the
/// edge tiles padded with [`TILE_FILL`].
pub(crate) fn tiles(
    data: &[u8],
    (width, height): (usize, usize),
    pixel: usize,
    (tile_width, tile_length): (usize, usize),
) -> Vec<Vec<u8>> {
    let row_bytes = width.saturating_mul(pixel);
    let mut out = Vec::new();
    for tile_row in 0..height.div_ceil(tile_length) {
        for tile_column in 0..width.div_ceil(tile_width) {
            let mut tile = Vec::new();
            for line in 0..tile_length {
                let row = tile_row.saturating_mul(tile_length).saturating_add(line);
                for column in 0..tile_width.saturating_mul(pixel) {
                    let x_byte = tile_column
                        .saturating_mul(tile_width)
                        .saturating_mul(pixel)
                        .saturating_add(column);
                    let at = row.saturating_mul(row_bytes).saturating_add(x_byte);
                    match data.get(at) {
                        Some(&held) if row < height && x_byte < row_bytes => tile.push(held),
                        _ => tile.push(TILE_FILL),
                    }
                }
            }
            out.push(tile);
        }
    }
    out
}

/// Splits chunky 8-bit pixels of `samples` samples into one plane of bytes
/// per sample.
pub(crate) fn planes(data: &[u8], samples: usize) -> Vec<Vec<u8>> {
    (0..samples)
        .map(|plane| {
            data.iter()
                .skip(plane)
                .step_by(samples.max(1))
                .copied()
                .collect()
        })
        .collect()
}

/// The fixture is read by two test binaries that each use a different part
/// of it, so it carries the tests that use every part.
#[cfg(test)]
mod tests {
    use super::{
        LONG, SHORT, TILE_FILL, aliased, base, chain, cycle, difference, looped, lzw, lzw_codes,
        pack_codes, packbits, page, planes, set, tiles,
    };

    /// A two-page cycle: the second page's next-IFD word names the first.
    #[test]
    fn cycle_names_an_earlier_ifd_from_the_last_page() {
        let fields = base((3, 1), (8, 1), 1, 1);
        let unit = [vec![1, 2, 3]];
        let pages = [
            (fields.as_slice(), unit.as_slice(), false),
            (fields.as_slice(), unit.as_slice(), false),
        ];
        let file = cycle(&pages, 0);
        // The second IFD starts at 126; its nine entries put its link at 236.
        assert_eq!(file.get(236..240), Some([8, 0, 0, 0].as_slice()));
        assert_eq!(
            file.get(118..122),
            Some([126, 0, 0, 0].as_slice()),
            "the first page still names the second"
        );
    }

    /// Three strips of a 2 by 3 page that all name the same two bytes: the
    /// arrays hold the one offset three times, and the file holds the bytes
    /// once, at its end.
    #[test]
    fn aliased_points_every_strip_at_one_range() {
        let mut fields = base((2, 3), (8, 1), 1, 1);
        set(&mut fields, 278, LONG, vec![1]);
        let file = aliased(&fields, &[7, 9], 3);
        let unit_at = file.len().saturating_sub(2);
        assert_eq!(file.get(unit_at..), Some([7, 9].as_slice()));
        let words = u32::try_from(unit_at).map(|at| [at.to_le_bytes(); 3].concat());
        assert!(
            matches!(words, Ok(ref bytes) if file.windows(12).any(|held| held == bytes.as_slice())),
            "the offset array holds the unit's offset three times"
        );
    }

    /// The second IFD sits after the first page's strip, word aligned, and
    /// the first page's next-IFD word names it; a looped file names byte 8.
    #[test]
    fn chain_links_each_page_to_the_next_and_looped_names_the_first() {
        let fields = base((3, 1), (8, 1), 1, 1);
        let first = vec![1, 2, 3];
        let second = vec![4, 5, 6];
        let file = chain(&[
            (fields.as_slice(), std::slice::from_ref(&first), false),
            (fields.as_slice(), std::slice::from_ref(&second), false),
        ]);
        let one = page(&fields, std::slice::from_ref(&first), false);
        // Nine entries from byte 10, 12 bytes each, then the next-IFD word.
        let next_at = 10 + 9 * 12;
        // The one-page file ends at the odd byte 125; the second IFD is at 126.
        assert_eq!(one.len(), 125, "header, nine entries, link, three pixels");
        assert_eq!(
            file.get(next_at..next_at + 4),
            Some([126, 0, 0, 0].as_slice()),
            "the first page's next-IFD word names the second IFD"
        );
        assert_eq!(file.get(126..128), Some([9, 0].as_slice()));
        assert_eq!(
            looped(one).get(next_at..next_at + 4),
            Some([8, 0, 0, 0].as_slice())
        );
    }

    /// TIFF 6.0 Section 9's PackBits example, byte for byte.
    #[test]
    fn packbits_matches_the_specs_worked_example() {
        let mut input = vec![0xaa_u8; 3];
        input.extend_from_slice(&[0x80, 0x00, 0x2a]);
        input.extend_from_slice(&[0xaa; 4]);
        input.extend_from_slice(&[0x80, 0x00, 0x2a, 0x22]);
        input.extend_from_slice(&[0xaa; 10]);
        assert_eq!(
            packbits(&input),
            [
                0xfe, 0xaa, 0x02, 0x80, 0x00, 0x2a, 0xfd, 0xaa, 0x03, 0x80, 0x00, 0x2a, 0x22, 0xf7,
                0xaa
            ]
        );
    }

    /// TIFF 6.0 Section 13's LZW example: `7 7 7 8 8 7 7 6 6`.
    #[test]
    fn lzw_codes_match_the_specs_worked_example() {
        let codes = lzw_codes(&[7, 7, 7, 8, 8, 7, 7, 6, 6], usize::MAX);
        let expected: Vec<(u16, u8)> = [256, 7, 258, 8, 8, 258, 6, 6, 257]
            .iter()
            .map(|&code| (code, 9))
            .collect();
        assert_eq!(codes, expected);
        assert_eq!(pack_codes(&codes), lzw(&[7, 7, 7, 8, 8, 7, 7, 6, 6]));
        assert_eq!(pack_codes(&[(0b101, 3), (0b1, 1)]), [0b1011_0000]);
    }

    #[test]
    fn page_writes_the_header_and_an_ifd_of_every_field() {
        let mut fields = base((2, 1), (8, 1), 1, 1);
        set(&mut fields, 278, LONG, vec![1]);
        set(&mut fields, 258, SHORT, vec![8]);
        let bytes = page(&fields, &[vec![1, 2]], false);
        assert_eq!(
            bytes.get(..8),
            Some([0x49, 0x49, 42, 0, 8, 0, 0, 0].as_slice())
        );
        assert_eq!(
            bytes.get(8..10),
            Some([9, 0].as_slice()),
            "7 tags and 2 arrays"
        );
        assert_eq!(bytes.last(), Some(&2));
    }

    #[test]
    fn differencing_tiles_and_planes_cut_what_they_are_given() {
        assert_eq!(
            difference(&[1, 3, 6, 10, 15, 21], 3, 1),
            [1, 2, 3, 10, 5, 6]
        );
        assert_eq!(difference(&[1, 1, 2, 2, 3, 3], 6, 2), [1, 1, 1, 1, 1, 1]);
        let cut = tiles(&[1, 2, 3, 4, 5, 6], (3, 2), 1, (2, 2));
        assert_eq!(cut.len(), 2, "two tiles across");
        assert_eq!(
            cut.first(),
            Some(&vec![1, 2, 4, 5]),
            "the left tile holds two columns of both rows"
        );
        assert_eq!(
            cut.get(1),
            Some(&vec![3, TILE_FILL, 6, TILE_FILL]),
            "the right tile is padded past the page"
        );
        assert_eq!(planes(&[1, 2, 3, 4, 5, 6], 3), [[1, 4], [2, 5], [3, 6]]);
    }
}
