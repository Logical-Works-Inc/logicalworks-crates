//! One TIFF page: each strip or tile decodes into one buffer sized from the
//! tags and checked against the [`Limits`] before it is allocated, by its
//! codec (raw, G3, G4, PackBits or LZW), has the horizontal predictor
//! undone, and is copied into the page bitmap (TIFF 6.0 Sections 3, 14, 15).

use super::super::limits::Limits;
use super::lzw::Lzw;
use super::shape::{BLACK_IS_ZERO, Codec, Shape, Unit, WHITE_IS_ZERO, unsupported};
use super::{PixelFormat, Strip, TiffError, TiffImage, bitmap, packbits, t4, t6};

pub(super) use super::shape::PageTags;

/// Moves a strip decode's refusal, which counts rows from the unit's first,
/// onto the page's rows.
fn on_page_row(error: TiffError, origin: usize) -> TiffError {
    match error {
        TiffError::CorruptStrip { page, row } => TiffError::CorruptStrip {
            page,
            row: row.saturating_add(origin),
        },
        other @ TiffError::BadHeader
        | other @ TiffError::Truncated { .. }
        | other @ TiffError::BadTag { .. }
        | other @ TiffError::Unsupported { .. }
        | other @ TiffError::LengthMismatch { .. }
        | other @ TiffError::IfdLoop { .. }
        | other @ TiffError::Limit(_) => other,
    }
}

/// Undoes horizontal differencing (TIFF 6.0 Section 14): each byte after the
/// first pixel of a row adds the byte one pixel to its left, modulo 256.
fn undo_differencing(buffer: &mut [u8], row_bytes: usize, stride: usize) {
    for row in buffer.chunks_mut(row_bytes.max(1)) {
        for index in stride..row.len() {
            let left = row.get(index.saturating_sub(stride)).copied();
            if let (Some(left), Some(slot)) = (left, row.get_mut(index)) {
                *slot = slot.wrapping_add(left);
            }
        }
    }
}

/// Spreads `bits`-wide palette indices, most significant first, one to a
/// byte, `width` to a row.
fn unpack_indices(packed: &[u8], row_bytes: usize, width: usize, bits: u8, out: &mut Vec<u8>) {
    let per_byte = 8_u8.saturating_div(bits.max(1));
    let mask = 0xff_u8.wrapping_shr(u32::from(8_u8.saturating_sub(bits)));
    for line in packed.chunks(row_bytes.max(1)) {
        out.extend(
            line.iter()
                .flat_map(|&byte| {
                    (0..per_byte).map(move |slot| {
                        let used = slot.saturating_add(1).saturating_mul(bits);
                        byte.wrapping_shr(u32::from(8_u8.saturating_sub(used))) & mask
                    })
                })
                .take(width),
        );
    }
}

/// The reusable buffers and tables that decode one page's units.
struct Decoder<'page> {
    /// The page's shape.
    shape: &'page Shape,
    /// The ceilings.
    limits: &'page Limits,
    /// The row reference a CCITT strip decodes against.
    reference: t6::Reference,
    /// The LZW string table.
    lzw: Lzw,
    /// The decoded bytes of the unit at hand, as the file stores them.
    buffer: Vec<u8>,
    /// Those bytes with palette indices spread one to a byte.
    indices: Vec<u8>,
}

impl Decoder<'_> {
    /// Decodes `data`, the stored bytes of `unit`, into `self.buffer`.
    fn fill(&mut self, data: &[u8], unit: &Unit, two_d: bool) -> Result<(), TiffError> {
        let shape = self.shape;
        let row_bytes = shape.stored_row_bytes(unit.width);
        let expected = row_bytes.saturating_mul(unit.rows);
        self.limits
            .check_decompressed(shape.unit_bytes(unit.width, unit.rows))?;
        self.buffer.clear();
        let corrupt = TiffError::CorruptStrip {
            page: shape.page,
            row: unit.row,
        };
        match shape.codec {
            Codec::Raw => match data.get(..expected) {
                Some(window) => self.buffer.extend_from_slice(window),
                None => return crate::legacy::refuse(corrupt),
            },
            Codec::PackBits => {
                if packbits::decode(data, expected, &mut self.buffer).is_err() {
                    return crate::legacy::refuse(corrupt);
                }
            }
            Codec::Lzw => {
                if matches!(data.first_chunk::<2>(), Some(&[0, low]) if low & 1 == 1) {
                    return crate::legacy::refuse(unsupported(
                        shape.page,
                        "old-style LZW (least significant bit first, before TIFF 6.0)",
                    ));
                }
                if self.lzw.decode(data, expected, &mut self.buffer).is_err() {
                    return crate::legacy::refuse(corrupt);
                }
            }
            Codec::G3 | Codec::G4 => {
                self.buffer.resize(expected, 0);
                let mut strip = Strip::new(
                    &mut self.buffer,
                    (row_bytes, unit.width),
                    0..unit.rows,
                    shape.page,
                );
                let decoded = if shape.codec == Codec::G3 {
                    t4::decode_g3_strip(data, &mut strip, &mut self.reference, two_d, self.limits)
                } else {
                    t6::decode_g4_strip(data, &mut strip, &mut self.reference, self.limits)
                };
                decoded.map_err(|error| on_page_row(error, unit.row))?;
            }
        }
        if shape.differencing {
            undo_differencing(&mut self.buffer, row_bytes, shape.plane_samples());
        }
        Ok(())
    }

    /// Copies the decoded unit into the page bitmap, clipping a tile at the
    /// right and bottom edges. `None` when the unit's bytes do not cover it.
    fn place(&mut self, page_bitmap: &mut [u8], unit: &Unit) -> Option<()> {
        let shape = self.shape;
        let stored_row = shape.stored_row_bytes(unit.width);
        let (src, src_row) = if shape.spreads() {
            self.indices.clear();
            unpack_indices(
                &self.buffer,
                stored_row,
                unit.width,
                shape.bits,
                &mut self.indices,
            );
            (self.indices.as_slice(), unit.width)
        } else {
            (self.buffer.as_slice(), stored_row)
        };
        let rows = unit.rows.min(shape.height.saturating_sub(unit.row));
        let columns = unit.width.min(shape.width.saturating_sub(unit.x));
        let bilevel = shape.format == PixelFormat::Bilevel;
        let x_at = if bilevel {
            unit.x.saturating_div(8)
        } else {
            unit.x.saturating_mul(shape.samples)
        };
        let copy = if bilevel {
            src_row.min(shape.row_bytes.saturating_sub(x_at))
        } else {
            columns.saturating_mul(shape.plane_samples())
        };
        for (offset, line) in src.chunks(src_row.max(1)).take(rows).enumerate() {
            let base = unit
                .row
                .saturating_add(offset)
                .saturating_mul(shape.row_bytes)
                .saturating_add(x_at);
            if shape.planar {
                for (column, &value) in line.iter().take(columns).enumerate() {
                    let at = column
                        .saturating_mul(shape.samples)
                        .saturating_add(base)
                        .saturating_add(unit.plane);
                    *page_bitmap.get_mut(at)? = value;
                }
            } else {
                crate::legacy::put_at(page_bitmap, base, line.get(..copy)?)?;
            }
        }
        Some(())
    }
}

/// Decodes one page from its strips or tiles. The page's bitmap and each
/// unit are checked against the output ceiling alone, before they are
/// allocated or decoded. `read` is the stored bytes the file's units have
/// named so far: units may name the same bytes, so each unit's stored length
/// is added to it before the unit is decoded, and the sum is held to the
/// input ceiling, which a file that names each byte once never passes. `kept`
/// is the bytes of the pages the caller already holds: the page's bitmap on
/// top of them is held to the retained ceiling before it is allocated.
pub(super) fn decode_page(
    bytes: &[u8],
    tags: &PageTags,
    page: usize,
    limits: &Limits,
    kept: usize,
    read: &mut usize,
) -> Result<TiffImage, TiffError> {
    let shape = Shape::new(tags, page, limits)?;
    let page_bytes = shape.height.saturating_mul(shape.row_bytes);
    limits.check_retained(kept.saturating_add(page_bytes))?;
    let (offsets, counts) = if shape.tile.is_some() {
        (&tags.tile_offsets, &tags.tile_counts)
    } else {
        (&tags.offsets, &tags.counts)
    };
    let mut page_bitmap = vec![0_u8; page_bytes];
    let room = match (shape.codec, shape.tile) {
        (Codec::G3 | Codec::G4, tile) => {
            let unit_width = match tile {
                Some((tile_width, _)) => tile_width,
                None => shape.width,
            };
            unit_width
                .min(bytes.len().saturating_mul(8))
                .saturating_add(1)
        }
        (Codec::Raw | Codec::PackBits | Codec::Lzw, _) => 0,
    };
    let mut decoder = Decoder {
        shape: &shape,
        limits,
        reference: t6::Reference::new(room),
        lzw: Lzw::new(),
        buffer: Vec::new(),
        indices: Vec::new(),
    };
    let two_d = tags.t4_options & 1 != 0;
    for (index, (&offset, &count)) in offsets
        .iter()
        .zip(counts.iter())
        .take(shape.units())
        .enumerate()
    {
        let unit = shape.unit(index);
        let (Ok(start), Ok(len)) = (usize::try_from(offset), usize::try_from(count)) else {
            return crate::legacy::refuse(super::tiff::truncated(0, 1));
        };
        let Some(stored) = bytes.get(start..start.saturating_add(len)) else {
            return crate::legacy::refuse(super::tiff::truncated(start, len));
        };
        *read = read.saturating_add(len);
        limits.check_bytes(*read)?;
        let reversed: Vec<u8>;
        let data = if tags.fill_order == 2 {
            reversed = stored.iter().map(|byte| byte.reverse_bits()).collect();
            reversed.as_slice()
        } else {
            stored
        };
        decoder.fill(data, &unit, two_d)?;
        if decoder.place(&mut page_bitmap, &unit).is_none() {
            return crate::legacy::refuse(TiffError::CorruptStrip {
                page,
                row: unit.row,
            });
        }
    }
    let inverted = match shape.format {
        PixelFormat::Bilevel => tags.photometric == BLACK_IS_ZERO,
        PixelFormat::Gray8 => tags.photometric == WHITE_IS_ZERO,
        PixelFormat::Rgb8 | PixelFormat::Palette => false,
    };
    if inverted {
        for byte in page_bitmap.iter_mut() {
            *byte = !*byte;
        }
    }
    if shape.format == PixelFormat::Bilevel {
        bitmap::clear_padding(&mut page_bitmap, shape.row_bytes, shape.width);
    }
    Ok(TiffImage {
        width: tags.width,
        height: tags.height,
        row_bytes: shape.row_bytes,
        bitmap: page_bitmap,
        format: shape.format,
        palette: shape.palette,
    })
}
