//! The shape a TIFF page's tags describe: its codec, pixel layout, strips or
//! tiles and planes (TIFF 6.0 Sections 3, 5, 6, 9, 13, 14 and 15).
//!
//! A page is a list of units, each a strip (full width, `RowsPerStrip` rows)
//! or a tile, in plane order when `PlanarConfiguration` is 2. [`Shape::new`]
//! checks every size against the [`Limits`] before a page byte is allocated,
//! and refuses a shape the reader does not decode by name, never decoding it
//! as something near it.

use super::super::limits::Limits;
use super::PixelFormat;
use super::TiffError;
use super::tiff::{
    TAG_COLOR_MAP, TAG_PLANAR, TAG_PREDICTOR, TAG_STRIP_COUNTS, TAG_TILE_OFFSETS, TAG_TILE_WIDTH,
    TAG_WIDTH,
};

/// Raw compression (TIFF Compression = 1).
const RAW: u32 = 1;

/// CCITT T.4 compression (TIFF Compression = 3).
const G3: u32 = 3;

/// CCITT T.6 compression (TIFF Compression = 4).
const G4: u32 = 4;

/// LZW compression (TIFF Compression = 5).
const LZW: u32 = 5;

/// PackBits compression (TIFF Compression = 32773).
const PACKBITS: u32 = 32773;

/// The uncompressed-mode bit both CCITT option tags share.
const UNCOMPRESSED_MODE: u32 = 2;

/// Photometric: WhiteIsZero.
pub(super) const WHITE_IS_ZERO: u32 = 0;

/// Photometric: BlackIsZero.
pub(super) const BLACK_IS_ZERO: u32 = 1;

/// Photometric: RGB.
const RGB: u32 = 2;

/// Photometric: palette colour.
const PALETTE: u32 = 3;

/// `Predictor`: horizontal differencing (TIFF 6.0 Section 14).
const PREDICTOR_DIFFERENCING: u32 = 2;

/// `Predictor`: floating point (Adobe Technical Note 3).
const PREDICTOR_FLOAT: u32 = 3;

/// Tile sides are multiples of this (TIFF 6.0 Section 15).
const TILE_MULTIPLE: usize = 16;

/// The tags of one IFD that a page reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PageTags {
    /// Image width in pixels.
    pub(super) width: u32,
    /// Image height in rows.
    pub(super) height: u32,
    /// Bits per sample, every sample alike.
    pub(super) bits: u32,
    /// Samples per pixel.
    pub(super) samples: u32,
    /// Sample format, every sample alike: 1 is unsigned integer.
    pub(super) sample_format: u32,
    /// Compression code.
    pub(super) compression: u32,
    /// Photometric interpretation.
    pub(super) photometric: u32,
    /// Fill order: 1 most significant bit first, 2 least.
    pub(super) fill_order: u32,
    /// Planar configuration: 1 chunky, 2 one plane per sample.
    pub(super) planar: u32,
    /// Predictor: 1 none, 2 horizontal differencing.
    pub(super) predictor: u32,
    /// Rows per strip.
    pub(super) rows_per_strip: u32,
    /// `T4Options` bits.
    pub(super) t4_options: u32,
    /// `T6Options` bits.
    pub(super) t6_options: u32,
    /// Strip byte offsets.
    pub(super) offsets: Vec<u32>,
    /// Strip byte counts.
    pub(super) counts: Vec<u32>,
    /// Tile width in pixels; zero when the page has no tiles.
    pub(super) tile_width: u32,
    /// Tile length in rows; zero when the page has no tiles.
    pub(super) tile_length: u32,
    /// Tile byte offsets.
    pub(super) tile_offsets: Vec<u32>,
    /// Tile byte counts.
    pub(super) tile_counts: Vec<u32>,
    /// The `ColorMap`: every red, then every green, then every blue.
    pub(super) color_map: Vec<u32>,
}

impl PageTags {
    /// The tags of a page that names none: TIFF 6.0's defaults.
    pub(super) const fn new() -> Self {
        Self {
            width: 0,
            height: 0,
            bits: 1,
            samples: 1,
            sample_format: 1,
            compression: RAW,
            photometric: WHITE_IS_ZERO,
            fill_order: 1,
            planar: 1,
            predictor: 1,
            rows_per_strip: u32::MAX,
            t4_options: 0,
            t6_options: 0,
            offsets: Vec::new(),
            counts: Vec::new(),
            tile_width: 0,
            tile_length: 0,
            tile_offsets: Vec::new(),
            tile_counts: Vec::new(),
            color_map: Vec::new(),
        }
    }
}

/// How a unit's bytes are coded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Codec {
    /// Packed rows as stored.
    Raw,
    /// CCITT T.4 runs, 1D or 2D.
    G3,
    /// CCITT T.6 references.
    G4,
    /// PackBits byte runs.
    PackBits,
    /// TIFF LZW codes.
    Lzw,
}

/// The refusal for a shape this reader does not decode, naming it.
pub(super) fn unsupported(page: usize, what: impl Into<String>) -> TiffError {
    TiffError::Unsupported {
        page,
        what: what.into(),
    }
}

/// The codec a `Compression` value names; JPEG and every other value are
/// refused by name (#1280).
fn codec_of(compression: u32, page: usize) -> Result<Codec, TiffError> {
    match compression {
        RAW => Ok(Codec::Raw),
        G3 => Ok(Codec::G3),
        G4 => Ok(Codec::G4),
        LZW => Ok(Codec::Lzw),
        PACKBITS => Ok(Codec::PackBits),
        6 | 7 => crate::legacy::refuse(unsupported(
            page,
            format!("JPEG compression (value {compression}; refused by name, gap #1280)"),
        )),
        other => crate::legacy::refuse(unsupported(page, format!("compression value {other}"))),
    }
}

/// The pixel layout the photometric, samples per pixel and bit depth name,
/// with the stored bits per sample.
fn pixel_format(tags: &PageTags, page: usize) -> Result<(PixelFormat, u8), TiffError> {
    let format = match (tags.photometric, tags.samples, tags.bits) {
        (WHITE_IS_ZERO | BLACK_IS_ZERO, 1, 1) => PixelFormat::Bilevel,
        (WHITE_IS_ZERO | BLACK_IS_ZERO, 1, 8) => PixelFormat::Gray8,
        (RGB, 3, 8) => PixelFormat::Rgb8,
        (PALETTE, 1, 1 | 2 | 4 | 8) => PixelFormat::Palette,
        (photometric, samples, bits) => {
            let layout = match photometric {
                WHITE_IS_ZERO | BLACK_IS_ZERO => "grayscale",
                RGB => "RGB",
                PALETTE => "palette",
                4 => "transparency mask",
                5 => "CMYK",
                6 => "YCbCr",
                8 => "CIELab",
                _ => "photometric",
            };
            return crate::legacy::refuse(unsupported(
                page,
                format!(
                    "{layout} layout of {samples} samples per pixel at {bits} bits per sample \
                     (photometric {photometric})"
                ),
            ));
        }
    };
    match u8::try_from(tags.bits) {
        Ok(bits) => Ok((format, bits)),
        Err(_) => crate::legacy::refuse(unsupported(page, "bits per sample past 255")),
    }
}

/// The colour table of a palette page: red, green and blue of every index.
fn color_table(tags: &PageTags, bits: u8, page: usize) -> Result<Vec<[u16; 3]>, TiffError> {
    let entries = 1_usize.wrapping_shl(u32::from(bits));
    let narrowed: Result<Vec<u16>, _> = tags
        .color_map
        .iter()
        .map(|&value| u16::try_from(value))
        .collect();
    let values = match narrowed {
        Ok(values) if values.len() == entries.saturating_mul(3) => values,
        _ => {
            return crate::legacy::refuse(TiffError::BadTag {
                page,
                tag: TAG_COLOR_MAP,
            });
        }
    };
    let (reds, rest) = values.split_at(entries.min(values.len()));
    let (greens, blues) = rest.split_at(entries.min(rest.len()));
    Ok(reds
        .iter()
        .zip(greens)
        .zip(blues)
        .map(|((&red, &green), &blue)| [red, green, blue])
        .collect())
}

/// What the tags say about the predictor: whether horizontal differencing
/// must be undone. It applies to LZW at 8 bits per sample only.
fn differencing(tags: &PageTags, codec: Codec, bits: u8, page: usize) -> Result<bool, TiffError> {
    match tags.predictor {
        1 => Ok(false),
        PREDICTOR_DIFFERENCING if codec == Codec::Lzw && bits == 8 => Ok(true),
        PREDICTOR_DIFFERENCING => crate::legacy::refuse(unsupported(
            page,
            "horizontal predictor outside LZW at 8 bits per sample",
        )),
        PREDICTOR_FLOAT => crate::legacy::refuse(unsupported(page, "floating point predictor")),
        _ => crate::legacy::refuse(TiffError::BadTag {
            page,
            tag: TAG_PREDICTOR,
        }),
    }
}

/// Refuses the tag values a page cannot be decoded under.
fn refuse_options(
    tags: &PageTags,
    codec: Codec,
    format: PixelFormat,
    page: usize,
) -> Result<(), TiffError> {
    if tags.fill_order != 1 && tags.fill_order != 2 {
        return crate::legacy::refuse(unsupported(page, "fill order past 1 and 2"));
    }
    if tags.sample_format != 1 {
        return crate::legacy::refuse(unsupported(page, "sample format past unsigned integer"));
    }
    if (tags.t4_options | tags.t6_options) & UNCOMPRESSED_MODE != 0 {
        return crate::legacy::refuse(unsupported(page, "CCITT uncompressed mode"));
    }
    if matches!(codec, Codec::G3 | Codec::G4) && format != PixelFormat::Bilevel {
        return crate::legacy::refuse(unsupported(
            page,
            "CCITT fax compression on a page that is not bilevel",
        ));
    }
    Ok(())
}

/// Where one strip or tile sits in the page, and what it holds.
pub(super) struct Unit {
    /// The plane it belongs to; zero for a chunky page.
    pub(super) plane: usize,
    /// The first pixel column it covers.
    pub(super) x: usize,
    /// The first page row it covers.
    pub(super) row: usize,
    /// Pixels in each stored row.
    pub(super) width: usize,
    /// Rows stored.
    pub(super) rows: usize,
}

/// The shape a page's tags describe, checked against the limits.
pub(super) struct Shape {
    /// Zero-based page index, for errors.
    pub(super) page: usize,
    /// How the pixels are laid out in the page bitmap.
    pub(super) format: PixelFormat,
    /// How each unit is coded.
    pub(super) codec: Codec,
    /// Stored bits per sample.
    pub(super) bits: u8,
    /// Samples per pixel.
    pub(super) samples: usize,
    /// Whether each sample has its own plane.
    pub(super) planar: bool,
    /// Whether each unit's rows are stored as differences.
    pub(super) differencing: bool,
    /// Image width in pixels.
    pub(super) width: usize,
    /// Image height in rows.
    pub(super) height: usize,
    /// Bytes of one page row.
    pub(super) row_bytes: usize,
    /// Tile width and length; `None` for strips.
    pub(super) tile: Option<(usize, usize)>,
    /// Rows in a strip, or in a tile.
    rows_per_strip: usize,
    /// Units across a row of the page.
    across: usize,
    /// Units down a plane.
    down: usize,
    /// The colour table of a palette page.
    pub(super) palette: Vec<[u16; 3]>,
}

impl Shape {
    /// Reads the tags into a shape, refusing what the reader does not decode
    /// and what the limits do not admit before any page byte is allocated.
    pub(super) fn new(tags: &PageTags, page: usize, limits: &Limits) -> Result<Self, TiffError> {
        let codec = codec_of(tags.compression, page)?;
        let (Ok(width), Ok(height), Ok(samples)) = (
            usize::try_from(tags.width),
            usize::try_from(tags.height),
            usize::try_from(tags.samples),
        ) else {
            return crate::legacy::refuse(TiffError::BadTag {
                page,
                tag: TAG_WIDTH,
            });
        };
        if width == 0 || height == 0 {
            return crate::legacy::refuse(TiffError::BadTag {
                page,
                tag: TAG_WIDTH,
            });
        }
        let (format, bits) = pixel_format(tags, page)?;
        refuse_options(tags, codec, format, page)?;
        let planar = match tags.planar {
            1 => false,
            2 => samples > 1,
            _ => {
                return crate::legacy::refuse(TiffError::BadTag {
                    page,
                    tag: TAG_PLANAR,
                });
            }
        };
        let row_bytes = match format {
            PixelFormat::Bilevel => width.div_ceil(8),
            PixelFormat::Gray8 | PixelFormat::Rgb8 | PixelFormat::Palette => {
                width.saturating_mul(samples)
            }
        };
        let page_bytes = height.saturating_mul(row_bytes);
        limits.check_records(height)?;
        limits.check_bytes(page_bytes)?;
        limits.check_decompressed(page_bytes)?;
        let palette = if format == PixelFormat::Palette {
            color_table(tags, bits, page)?
        } else {
            Vec::new()
        };
        let mut shape = Self {
            page,
            format,
            codec,
            bits,
            samples,
            planar,
            differencing: differencing(tags, codec, bits, page)?,
            width,
            height,
            row_bytes,
            tile: None,
            rows_per_strip: height,
            across: 1,
            down: 1,
            palette,
        };
        shape.lay_out(tags, limits)?;
        Ok(shape)
    }

    /// Sets the strips or tiles the tags describe, requiring their offset and
    /// count arrays to cover the page and one unit's buffer to fit the
    /// output ceiling.
    fn lay_out(&mut self, tags: &PageTags, limits: &Limits) -> Result<(), TiffError> {
        let page = self.page;
        let tiled = tags.tile_width != 0 || tags.tile_length != 0;
        let (offsets, counts) = if tiled {
            (&tags.tile_offsets, &tags.tile_counts)
        } else {
            (&tags.offsets, &tags.counts)
        };
        if offsets.is_empty() || offsets.len() != counts.len() {
            return crate::legacy::refuse(TiffError::BadTag {
                page,
                tag: if tiled {
                    TAG_TILE_OFFSETS
                } else {
                    TAG_STRIP_COUNTS
                },
            });
        }
        if tiled {
            self.lay_out_tiles(tags)?;
        } else {
            self.rows_per_strip = match usize::try_from(tags.rows_per_strip) {
                Ok(drawn) => drawn.clamp(1, self.height),
                Err(_) => self.height,
            };
            self.down = self.height.div_ceil(self.rows_per_strip);
        }
        let unit_width = match self.tile {
            Some((tile_width, _)) => tile_width,
            None => self.width,
        };
        limits.check_decompressed(self.unit_bytes(unit_width, self.rows_per_strip))?;
        let needed = self.units();
        if tiled && offsets.len() != needed {
            return crate::legacy::refuse(TiffError::BadTag {
                page,
                tag: TAG_TILE_OFFSETS,
            });
        }
        if offsets.len() < needed {
            return crate::legacy::refuse(TiffError::CorruptStrip {
                page,
                row: self.unit(offsets.len()).row,
            });
        }
        Ok(())
    }

    /// Sets the tile grid: tile sides must be multiples of 16 and the page
    /// must not also carry strips (TIFF 6.0 Section 15).
    fn lay_out_tiles(&mut self, tags: &PageTags) -> Result<(), TiffError> {
        let refused = TiffError::BadTag {
            page: self.page,
            tag: TAG_TILE_WIDTH,
        };
        let (Ok(tile_width), Ok(tile_length)) = (
            usize::try_from(tags.tile_width),
            usize::try_from(tags.tile_length),
        ) else {
            return crate::legacy::refuse(refused);
        };
        if !tags.offsets.is_empty()
            || tile_width == 0
            || tile_length == 0
            || tile_width.rem_euclid(TILE_MULTIPLE) != 0
            || tile_length.rem_euclid(TILE_MULTIPLE) != 0
        {
            return crate::legacy::refuse(refused);
        }
        self.tile = Some((tile_width, tile_length));
        self.across = self.width.div_ceil(tile_width);
        self.down = self.height.div_ceil(tile_length);
        self.rows_per_strip = tile_length;
        Ok(())
    }

    /// Samples in each plane's pixel.
    pub(super) const fn plane_samples(&self) -> usize {
        if self.planar { 1 } else { self.samples }
    }

    /// How many units the page holds: its planes of strips or tiles.
    pub(super) fn units(&self) -> usize {
        let planes = if self.planar { self.samples } else { 1 };
        planes.saturating_mul(self.across).saturating_mul(self.down)
    }

    /// Bytes of a stored row `width` pixels wide, as the file packs it.
    pub(super) fn stored_row_bytes(&self, width: usize) -> usize {
        width
            .saturating_mul(usize::from(self.bits))
            .saturating_mul(self.plane_samples())
            .div_ceil(8)
    }

    /// Bytes decoding a unit of `rows` rows `width` pixels wide holds at
    /// once: its stored rows, and for a palette page under 8 bits also its
    /// indices spread one to a byte.
    pub(super) fn unit_bytes(&self, width: usize, rows: usize) -> usize {
        let stored = self.stored_row_bytes(width).saturating_mul(rows);
        if self.spreads() {
            stored.saturating_add(width.saturating_mul(rows))
        } else {
            stored
        }
    }

    /// Whether the palette indices are packed under 8 bits, so each unit's
    /// are spread one to a byte.
    pub(super) fn spreads(&self) -> bool {
        self.format == PixelFormat::Palette && self.bits < 8
    }

    /// The unit at `index`: planes in order, each plane's units left to
    /// right, top to bottom. A tile is whole; a strip's last may be short.
    pub(super) fn unit(&self, index: usize) -> Unit {
        let per_plane = self.across.saturating_mul(self.down).max(1);
        let across_count = self.across.max(1);
        let plane = index.div_euclid(per_plane);
        let within = index.rem_euclid(per_plane);
        let down = within.div_euclid(across_count);
        let across = within.rem_euclid(across_count);
        let row = down.saturating_mul(self.rows_per_strip);
        match self.tile {
            Some((tile_width, tile_length)) => Unit {
                plane,
                x: across.saturating_mul(tile_width),
                row,
                width: tile_width,
                rows: tile_length,
            },
            None => Unit {
                plane,
                x: 0,
                row,
                width: self.width,
                rows: self.rows_per_strip.min(self.height.saturating_sub(row)),
            },
        }
    }
}
