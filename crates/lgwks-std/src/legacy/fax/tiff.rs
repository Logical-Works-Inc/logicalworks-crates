//! TIFF container: headers, IFDs, strips and pages (TIFF 6.0 Part 1).
//!
//! Single- and multi-page images. [`decode_tiff`] reads every page's IFD once
//! (an IFD the chain names again is a loop and is refused),
//! reading only the tags a page needs and passing over the rest (resolution,
//! software, dates), and hands each page to `page` to decode its strips or
//! tiles. [`encode_tiff`] writes one bilevel WhiteIsZero strip per page, raw,
//! G3 or G4, with word-aligned, chained IFDs.

use std::collections::BTreeSet;

use super::super::limits::Limits;
use super::page::{PageTags, decode_page};
use super::shape::unsupported;
use super::{Compression, PixelFormat, TiffError, TiffImage, t4, t6};
use crate::legacy::{get_u16_be, get_u16_le, get_u32_be, get_u32_le, push_u16_le, push_u32_le};

/// TIFF little-endian magic `II`.
const TIFF_LE: u16 = 0x4949;

/// TIFF big-endian magic `MM`.
const TIFF_BE: u16 = 0x4d4d;

/// The TIFF version number every header carries (TIFF 6.0 §2).
const TIFF_VERSION: u16 = 42;

/// Bytes of one IFD entry (TIFF 6.0 §2).
const IFD_ENTRY_LEN: usize = 12;

/// The SHORT field type (TIFF 6.0 §2).
const TYPE_SHORT: u16 = 3;

/// The LONG field type (TIFF 6.0 §2).
const TYPE_LONG: u16 = 4;

/// The ImageWidth tag (TIFF 6.0 §2).
pub(super) const TAG_WIDTH: u16 = 256;

/// The ImageLength tag.
const TAG_HEIGHT: u16 = 257;

/// The BitsPerSample tag: one value, or one per sample, all alike.
const TAG_BPS: u16 = 258;

/// The Compression tag: 1 raw, 3 G3, 4 G4, 5 LZW, 32773 PackBits.
const TAG_COMPRESSION: u16 = 259;

/// The PhotometricInterpretation tag: 0 WhiteIsZero, 1 BlackIsZero, 2 RGB,
/// 3 palette.
const TAG_PHOTOMETRIC: u16 = 262;

/// The FillOrder tag: 1 most significant bit first, 2 least.
const TAG_FILL_ORDER: u16 = 266;

/// The StripOffsets tag.
const TAG_STRIP_OFFSETS: u16 = 273;

/// The SamplesPerPixel tag.
const TAG_SAMPLES: u16 = 277;

/// The RowsPerStrip tag.
const TAG_ROWS_PER_STRIP: u16 = 278;

/// The StripByteCounts tag.
pub(super) const TAG_STRIP_COUNTS: u16 = 279;

/// The PlanarConfiguration tag: 1 chunky, 2 one plane per sample.
pub(super) const TAG_PLANAR: u16 = 284;

/// The T4Options tag (TIFF 6.0 §11): bit 0 2D rows, bit 1 uncompressed
/// mode, bit 2 fill bits before EOLs.
const TAG_T4_OPTIONS: u16 = 292;

/// The T6Options tag (TIFF 6.0 §11): bit 1 uncompressed mode.
const TAG_T6_OPTIONS: u16 = 293;

/// The Predictor tag (TIFF 6.0 §14): 1 none, 2 horizontal differencing.
pub(super) const TAG_PREDICTOR: u16 = 317;

/// The ColorMap tag (TIFF 6.0 §5): `3 * 2^bits` SHORTs of a palette page.
pub(super) const TAG_COLOR_MAP: u16 = 320;

/// The TileWidth tag (TIFF 6.0 §15).
pub(super) const TAG_TILE_WIDTH: u16 = 322;

/// The TileLength tag.
const TAG_TILE_LENGTH: u16 = 323;

/// The TileOffsets tag.
pub(super) const TAG_TILE_OFFSETS: u16 = 324;

/// The TileByteCounts tag.
const TAG_TILE_COUNTS: u16 = 325;

/// The SampleFormat tag (TIFF 6.0 §19): 1 unsigned integer.
const TAG_SAMPLE_FORMAT: u16 = 339;

/// The tags a page reads; every other tag is passed over.
const READ_TAGS: [u16; 20] = [
    TAG_WIDTH,
    TAG_HEIGHT,
    TAG_BPS,
    TAG_COMPRESSION,
    TAG_PHOTOMETRIC,
    TAG_FILL_ORDER,
    TAG_STRIP_OFFSETS,
    TAG_SAMPLES,
    TAG_ROWS_PER_STRIP,
    TAG_STRIP_COUNTS,
    TAG_PLANAR,
    TAG_T4_OPTIONS,
    TAG_T6_OPTIONS,
    TAG_PREDICTOR,
    TAG_COLOR_MAP,
    TAG_TILE_WIDTH,
    TAG_TILE_LENGTH,
    TAG_TILE_OFFSETS,
    TAG_TILE_COUNTS,
    TAG_SAMPLE_FORMAT,
];

/// Raw bit-packed compression (TIFF Compression = 1).
const RAW: u32 = 1;

/// CCITT T.4 G3 compression (TIFF Compression = 3).
const G3: u32 = 3;

/// CCITT T.6 G4 compression (TIFF Compression = 4).
const G4: u32 = 4;

/// Whether the image bytes read little-endian.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Order {
    /// Intel order.
    Little,
    /// Motorola order.
    Big,
}

/// Decodes every page of a TIFF image, holding all of them. The bytes the
/// pages keep are summed against the retained ceiling, and a page that would
/// cross it is refused before its bitmap is allocated.
///
/// # Errors
///
/// [`TiffError`] for a bad header, truncation, tag, shape or corrupt strip,
/// or [`TiffError::Limit`] past a ceiling.
pub(crate) fn decode_tiff(bytes: &[u8], limits: &Limits) -> Result<Vec<TiffImage>, TiffError> {
    PageReader::new(bytes, limits, true).collect()
}

/// Decodes the pages up to `index` and returns page `index` alone, or `None`
/// when the chain ends before it. Each earlier page is dropped as the next is
/// read, so one page is held at a time.
///
/// # Errors
///
/// [`TiffError`] as [`decode_tiff`], for the pages up to `index`.
pub(crate) fn decode_tiff_page(
    bytes: &[u8],
    limits: &Limits,
    index: usize,
) -> Result<Option<TiffImage>, TiffError> {
    for (at, item) in PageReader::new(bytes, limits, false).enumerate() {
        let image = item?;
        if at == index {
            return Ok(Some(image));
        }
    }
    Ok(None)
}

/// The IFD chain of one TIFF, walked a page at a time.
///
/// Memory is the page being decoded, plus with `retain` the pages already
/// answered: the sum of those is held to the retained ceiling before the next
/// bitmap is allocated. The chain's work is bounded: an IFD offset is read
/// once, so a loop is refused; the pages are capped; and the stored bytes the
/// units name are summed against the input ceiling, so units that alias one
/// range cannot be decoded more often than the file could hold them. The
/// input ceiling bounds those stored bytes and never a decoded page: the
/// output ceiling alone holds each decoded page and unit. A refusal ends the
/// walk.
#[derive(Debug)]
pub(super) struct PageReader<'a> {
    /// The file.
    bytes: &'a [u8],
    /// The ceilings.
    limits: Limits,
    /// The byte order of the header.
    order: Order,
    /// The offset of the next IFD, or 0 at the end of the chain or after a
    /// refusal.
    next: u32,
    /// The IFD offsets already read.
    visited: BTreeSet<u32>,
    /// The stored bytes the units read so far have named.
    read: usize,
    /// The pages answered so far.
    page: usize,
    /// The bytes of the pages the caller keeps.
    kept: usize,
    /// Whether the caller keeps the pages it is given.
    retain: bool,
    /// The refusal of the header, answered by the first call.
    pending: Option<TiffError>,
}

impl<'a> PageReader<'a> {
    /// A walk over `bytes`; a bad header is answered as the first item.
    pub(super) fn new(bytes: &'a [u8], limits: &Limits, retain: bool) -> Self {
        let (order, next, pending) = match read_header(bytes, limits) {
            Ok((order, next)) => (order, next, None),
            Err(error) => (Order::Little, 0, Some(error)),
        };
        Self {
            bytes,
            limits: *limits,
            order,
            next,
            visited: BTreeSet::new(),
            read: 0,
            page: 0,
            kept: 0,
            retain,
            pending,
        }
    }

    /// Reads the IFD at `next` and decodes its page.
    fn read_page(&mut self) -> Result<TiffImage, TiffError> {
        self.limits.check_pages(self.page.saturating_add(1))?;
        if !self.visited.insert(self.next) {
            return crate::legacy::refuse(TiffError::IfdLoop {
                page: self.page,
                offset: self.next,
            });
        }
        let (tags, following) =
            read_ifd(self.bytes, self.next, self.order, self.page, &self.limits)?;
        let image = decode_page(
            self.bytes,
            &tags,
            self.page,
            &self.limits,
            self.kept,
            &mut self.read,
        )?;
        if self.retain {
            self.kept = self.kept.saturating_add(image.bitmap().len());
        }
        self.next = following;
        self.page = self.page.saturating_add(1);
        Ok(image)
    }
}

impl Iterator for PageReader<'_> {
    type Item = Result<TiffImage, TiffError>;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(error) = self.pending.take() {
            return Some(Err(error));
        }
        if self.next == 0 {
            return None;
        }
        let item = self.read_page();
        if item.is_err() {
            self.next = 0;
        }
        Some(item)
    }
}

/// The byte order and first IFD offset of the header.
fn read_header(bytes: &[u8], limits: &Limits) -> Result<(Order, u32), TiffError> {
    limits.check_bytes(bytes.len())?;
    let order = decode_order(bytes)?;
    let Some(version) = read_u16(bytes, 2, order) else {
        return crate::legacy::refuse(TiffError::Truncated { offset: 2, need: 4 });
    };
    if version != TIFF_VERSION {
        return crate::legacy::refuse(TiffError::BadHeader);
    }
    let Some(first) = read_u32(bytes, 4, order) else {
        return crate::legacy::refuse(TiffError::Truncated { offset: 4, need: 8 });
    };
    Ok((order, first))
}

/// Reads the byte order from the header magic.
fn decode_order(bytes: &[u8]) -> Result<Order, TiffError> {
    let Some(magic) = get_u16_le(bytes, 0) else {
        return crate::legacy::refuse(TiffError::Truncated { offset: 0, need: 2 });
    };
    if magic == TIFF_LE {
        Ok(Order::Little)
    } else if magic == TIFF_BE {
        Ok(Order::Big)
    } else {
        Err(TiffError::BadHeader)
    }
}

/// Reads a `u16` in the file order.
fn read_u16(bytes: &[u8], at: usize, order: Order) -> Option<u16> {
    match order {
        Order::Little => get_u16_le(bytes, at),
        Order::Big => get_u16_be(bytes, at),
    }
}

/// Reads a `u32` in the file order.
fn read_u32(bytes: &[u8], at: usize, order: Order) -> Option<u32> {
    match order {
        Order::Little => get_u32_le(bytes, at),
        Order::Big => get_u32_be(bytes, at),
    }
}

/// The truncation refusal for `need` bytes at `offset`.
pub(super) const fn truncated(offset: usize, need: usize) -> TiffError {
    TiffError::Truncated {
        offset,
        need: offset.saturating_add(need),
    }
}

/// Reads one IFD: the page tags and the next IFD offset.
fn read_ifd(
    bytes: &[u8],
    at: u32,
    order: Order,
    page: usize,
    limits: &Limits,
) -> Result<(PageTags, u32), TiffError> {
    let Ok(offset) = usize::try_from(at) else {
        return crate::legacy::refuse(truncated(0, 2));
    };
    let Some(count) = read_u16(bytes, offset, order) else {
        return crate::legacy::refuse(truncated(offset, 2));
    };
    limits.check_records(usize::from(count))?;
    let mut tags = PageTags::new();
    let mut seen: Vec<u16> = Vec::with_capacity(READ_TAGS.len());
    for index in 0..count {
        let entry_at = offset
            .saturating_add(2)
            .saturating_add(usize::from(index).saturating_mul(IFD_ENTRY_LEN));
        let (Some(tag), Some(kind), Some(total)) = (
            read_u16(bytes, entry_at, order),
            read_u16(bytes, entry_at.saturating_add(2), order),
            read_u32(bytes, entry_at.saturating_add(4), order),
        ) else {
            return crate::legacy::refuse(truncated(entry_at, IFD_ENTRY_LEN));
        };
        if !READ_TAGS.contains(&tag) {
            continue;
        }
        // TIFF 6.0 Section 2: a tag appears once. A repeat would make each
        // read of a large array cost again, once per entry.
        if seen.contains(&tag) {
            return crate::legacy::refuse(TiffError::BadTag { page, tag });
        }
        seen.push(tag);
        let values = read_entry_values(
            bytes,
            entry_at.saturating_add(8),
            (tag, kind, total),
            order,
            page,
        )?;
        store_tag(&mut tags, tag, values, page)?;
    }
    let next_at = offset
        .saturating_add(2)
        .saturating_add(usize::from(count).saturating_mul(IFD_ENTRY_LEN));
    let Some(next) = read_u32(bytes, next_at, order) else {
        return crate::legacy::refuse(truncated(next_at, 4));
    };
    Ok((tags, next))
}

/// Stores one read tag's values into the page tags.
fn store_tag(
    tags: &mut PageTags,
    tag: u16,
    values: Vec<u32>,
    page: usize,
) -> Result<(), TiffError> {
    match tag {
        TAG_STRIP_OFFSETS => tags.offsets = values,
        TAG_STRIP_COUNTS => tags.counts = values,
        TAG_TILE_OFFSETS => tags.tile_offsets = values,
        TAG_TILE_COUNTS => tags.tile_counts = values,
        TAG_COLOR_MAP => tags.color_map = values,
        _ => {
            let Some(&first) = values.first() else {
                return crate::legacy::refuse(TiffError::BadTag { page, tag });
            };
            if matches!(tag, TAG_BPS | TAG_SAMPLE_FORMAT)
                && values.iter().any(|&each| each != first)
            {
                return crate::legacy::refuse(unsupported(
                    page,
                    "samples that differ in bit depth or format",
                ));
            }
            let slot = match tag {
                TAG_WIDTH => &mut tags.width,
                TAG_HEIGHT => &mut tags.height,
                TAG_BPS => &mut tags.bits,
                TAG_SAMPLES => &mut tags.samples,
                TAG_SAMPLE_FORMAT => &mut tags.sample_format,
                TAG_COMPRESSION => &mut tags.compression,
                TAG_PHOTOMETRIC => &mut tags.photometric,
                TAG_FILL_ORDER => &mut tags.fill_order,
                TAG_PLANAR => &mut tags.planar,
                TAG_PREDICTOR => &mut tags.predictor,
                TAG_ROWS_PER_STRIP => &mut tags.rows_per_strip,
                TAG_T4_OPTIONS => &mut tags.t4_options,
                TAG_T6_OPTIONS => &mut tags.t6_options,
                TAG_TILE_WIDTH => &mut tags.tile_width,
                TAG_TILE_LENGTH => &mut tags.tile_length,
                _ => return crate::legacy::refuse(TiffError::BadTag { page, tag }),
            };
            *slot = first;
        }
    }
    Ok(())
}

/// Reads the values of one IFD entry, given as `(tag, kind, count)`: inline
/// when they fit in four bytes, else at the offset the entry holds.
fn read_entry_values(
    bytes: &[u8],
    at: usize,
    entry: (u16, u16, u32),
    order: Order,
    page: usize,
) -> Result<Vec<u32>, TiffError> {
    let (tag, kind, total) = entry;
    let width = match kind {
        TYPE_SHORT => 2_usize,
        TYPE_LONG => 4_usize,
        _ => return crate::legacy::refuse(TiffError::BadTag { page, tag }),
    };
    let Ok(count) = usize::try_from(total) else {
        return crate::legacy::refuse(TiffError::BadTag { page, tag });
    };
    let span = count.saturating_mul(width);
    let start = if span <= 4 {
        at
    } else {
        let Some(offset) = read_u32(bytes, at, order) else {
            return crate::legacy::refuse(truncated(at, 4));
        };
        let Ok(start) = usize::try_from(offset) else {
            return crate::legacy::refuse(truncated(at, 4));
        };
        start
    };
    let Some(window) = bytes.get(start..start.saturating_add(span)) else {
        return crate::legacy::refuse(truncated(start, span));
    };
    let mut out = Vec::with_capacity(count);
    for index in 0..count {
        let value_at = index.saturating_mul(width);
        let value = if kind == TYPE_SHORT {
            read_u16(window, value_at, order).map(u32::from)
        } else {
            read_u32(window, value_at, order)
        };
        let Some(value) = value else {
            return crate::legacy::refuse(truncated(start.saturating_add(value_at), width));
        };
        out.push(value);
    }
    Ok(out)
}

/// Encodes images into one TIFF: headers, IFDs, strips and data.
///
/// # Errors
///
/// [`TiffError`] for an oversize shape, or [`TiffError::Limit`] past a ceiling.
pub(crate) fn encode_tiff(
    images: &[TiffImage],
    compression: Compression,
    limits: &Limits,
) -> Result<Vec<u8>, TiffError> {
    limits.check_pages(images.len())?;
    let mut out: Vec<u8> = Vec::new();
    push_u16_le(&mut out, TIFF_LE);
    push_u16_le(&mut out, TIFF_VERSION);
    let mut link_slot = out.len();
    push_u32_le(&mut out, 0);
    for (page, image) in images.iter().enumerate() {
        if image.format() != PixelFormat::Bilevel {
            return crate::legacy::refuse(unsupported(
                page,
                "encoding of a page that is not bilevel",
            ));
        }
        if !out.len().is_multiple_of(2) {
            out.push(0);
        }
        let ifd_at = narrow_offset(out.len(), page)?;
        write_back_u32(&mut out, link_slot, ifd_at)?;
        let (offset_slot, count_slot, next_slot) = write_ifd_shell(&mut out, image, compression);
        let data = encode_strip(image, compression, page, limits)?;
        let offset = narrow_offset(out.len(), page)?;
        let count = narrow_offset(data.len(), page)?;
        out.extend_from_slice(&data);
        write_back_u32(&mut out, offset_slot, offset)?;
        write_back_u32(&mut out, count_slot, count)?;
        link_slot = next_slot;
    }
    Ok(out)
}

/// Narrows a file offset or length into the `u32` an IFD entry holds.
fn narrow_offset(offset: usize, page: usize) -> Result<u32, TiffError> {
    match u32::try_from(offset) {
        Ok(drawn) => Ok(drawn),
        Err(_) => Err(TiffError::LengthMismatch {
            page,
            need: offset,
            have: usize::MAX,
        }),
    }
}

/// Writes one IFD shell, its entries in ascending tag order, returning the
/// strip offset, byte-count and next-IFD slots for the writer to fill in.
fn write_ifd_shell(
    out: &mut Vec<u8>,
    image: &TiffImage,
    compression: Compression,
) -> (usize, usize, usize) {
    push_u16_le(out, 8);
    let compression_value = match compression {
        Compression::Raw => RAW,
        Compression::G3 => G3,
        Compression::G4 => G4,
    };
    write_entry(out, (TAG_WIDTH, TYPE_LONG), image.width());
    write_entry(out, (TAG_HEIGHT, TYPE_LONG), image.height());
    write_entry(out, (TAG_BPS, TYPE_SHORT), 1);
    write_entry(out, (TAG_COMPRESSION, TYPE_SHORT), compression_value);
    write_entry(out, (TAG_PHOTOMETRIC, TYPE_SHORT), 0);
    let offset_slot = write_entry(out, (TAG_STRIP_OFFSETS, TYPE_LONG), 0);
    write_entry(out, (TAG_ROWS_PER_STRIP, TYPE_LONG), image.height());
    let count_slot = write_entry(out, (TAG_STRIP_COUNTS, TYPE_LONG), 0);
    let next_slot = out.len();
    push_u32_le(out, 0);
    (offset_slot, count_slot, next_slot)
}

/// Writes one single-value IFD entry, returning the offset of its value so
/// a placeholder can be filled in later. A SHORT sits in the low half of
/// the little-endian value field.
fn write_entry(out: &mut Vec<u8>, field: (u16, u16), value: u32) -> usize {
    let (tag, kind) = field;
    push_u16_le(out, tag);
    push_u16_le(out, kind);
    push_u32_le(out, 1);
    let slot = out.len();
    push_u32_le(out, value);
    slot
}

/// Writes one page's strip with the page compression: every row, as one
/// continuous coded stream for G3 and G4.
fn encode_strip(
    image: &TiffImage,
    compression: Compression,
    page: usize,
    limits: &Limits,
) -> Result<Vec<u8>, TiffError> {
    let (Ok(width), Ok(height)) = (
        usize::try_from(image.width()),
        usize::try_from(image.height()),
    ) else {
        return crate::legacy::refuse(TiffError::LengthMismatch {
            page,
            need: 1,
            have: 0,
        });
    };
    limits.check_bytes(image.bitmap().len())?;
    let mut rows: Vec<&[u8]> = Vec::with_capacity(height);
    for y in 0..image.height() {
        let Some(row) = image.row(y) else {
            return crate::legacy::refuse(TiffError::CorruptStrip {
                page,
                row: rows.len(),
            });
        };
        rows.push(row);
    }
    match compression {
        Compression::Raw => Ok(image.bitmap().to_vec()),
        Compression::G3 => t4::encode_g3(&rows, width, page),
        Compression::G4 => t6::encode_g4(&rows, width, page),
    }
}

/// Writes a final `u32` back into a placeholder slot.
fn write_back_u32(out: &mut [u8], at: usize, value: u32) -> Result<(), TiffError> {
    match crate::legacy::put_at(out, at, &value.to_le_bytes()) {
        Some(()) => Ok(()),
        None => crate::legacy::refuse(truncated(at, 4)),
    }
}
