//! The pages of a TIFF image, one at a time.

use super::super::limits::Limits;
use super::tiff::PageReader;
use super::{TiffError, TiffImage};

/// The pages of a TIFF image, each decoded as it is asked for. It holds no
/// page it has given away, so a long fax costs the memory of one page.
///
/// # Examples
///
/// ```
/// use lgwks_std::legacy::fax::{Compression, TiffImage, TiffPages, encode_tiff, pages};
/// use lgwks_std::legacy::limits::Limits;
///
/// let page = TiffImage::from_bitmap(8, 1, &[0xf0])?;
/// let file = encode_tiff(&[page.clone(), page], Compression::G4, &Limits::default())?;
/// let walk: TiffPages<'_> = pages(&file, &Limits::default());
/// let widths = walk.map(|decoded| decoded.map(|image| image.width()));
/// assert_eq!(widths.collect::<Result<Vec<_>, _>>()?, vec![8, 8]);
/// # Ok::<(), lgwks_std::legacy::fax::TiffError>(())
/// ```
#[derive(Debug)]
pub struct TiffPages<'a> {
    /// The walk over the file's IFD chain.
    reader: PageReader<'a>,
}

impl Iterator for TiffPages<'_> {
    type Item = Result<TiffImage, TiffError>;

    fn next(&mut self) -> Option<Self::Item> {
        self.reader.next()
    }
}

/// Walks the pages of a TIFF image one at a time. Each item is one decoded
/// page, or the refusal that ends the walk: a bad header, a corrupt page, an
/// IFD the chain names twice, or a page past a ceiling in `limits`. The
/// output ceiling holds each page alone; the retained ceiling is not summed,
/// since the caller keeps what it chooses.
///
/// # Examples
///
/// ```
/// use lgwks_std::legacy::fax::{Compression, TiffImage, encode_tiff, pages};
/// use lgwks_std::legacy::limits::Limits;
///
/// let first = TiffImage::from_bitmap(8, 1, &[0xf0])?;
/// let second = TiffImage::from_bitmap(8, 1, &[0x0f])?;
/// let file = encode_tiff(&[first.clone(), second.clone()], Compression::G4, &Limits::default())?;
/// let mut walk = pages(&file, &Limits::default());
/// assert_eq!(walk.next().transpose()?, Some(first));
/// assert_eq!(walk.next().transpose()?, Some(second));
/// assert!(walk.next().is_none());
/// # Ok::<(), lgwks_std::legacy::fax::TiffError>(())
/// ```
#[must_use]
pub fn pages<'a>(bytes: &'a [u8], limits: &Limits) -> TiffPages<'a> {
    TiffPages {
        reader: PageReader::new(bytes, limits, false),
    }
}
