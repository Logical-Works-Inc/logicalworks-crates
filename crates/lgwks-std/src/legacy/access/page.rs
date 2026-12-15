//! Database pages: windows, detection and header writes.
//!
//! [`page_window`] slices one page out of the image; [`detect_version`]
//! reads the engine from the magic; [`write_u16_at`] and
//! [`write_header_counts`] lay the header fields the writer needs.

use super::super::limits::Limits;
use super::{AccessError, DbVersion};

/// Slices one page out of the image, refusing jumps past the file.
pub(crate) fn page_window(bytes: &[u8], page: u32, page_size: usize) -> Result<&[u8], AccessError> {
    let Ok(index) = usize::try_from(page) else {
        let refusal = Err(AccessError::BadPage {
            page,
            why: String::from("page past the address width"),
        });
        #[cfg(feature = "trace")]
        crate::trace::debug!(page, "access: refusing a page past the address width");
        return refusal;
    };
    let at = index.saturating_mul(page_size);
    let Some(window) = bytes.get(at..at.saturating_add(page_size)) else {
        let refusal = Err(AccessError::Truncated {
            offset: at,
            need: at.saturating_add(page_size),
        });
        #[cfg(feature = "trace")]
        crate::trace::debug!(page, "access: refusing a page past the file");
        return refusal;
    };
    Ok(window)
}

/// Reads the engine from the magic, refusing anything else.
pub(crate) fn detect_version(bytes: &[u8]) -> Result<DbVersion, AccessError> {
    let Some(head) = bytes.get(..20) else {
        let refusal = Err(AccessError::Truncated {
            offset: 0,
            need: 20,
        });
        #[cfg(feature = "trace")]
        crate::trace::debug!("access: refusing a file with no magic window");
        return refusal;
    };
    if head == super::JET_MAGIC {
        let Some(version_byte) = bytes.get(21).copied() else {
            let refusal = Err(AccessError::Truncated {
                offset: 21,
                need: 22,
            });
            #[cfg(feature = "trace")]
            crate::trace::debug!("access: refusing a header with no version");
            return refusal;
        };
        return DbVersion::from_byte(version_byte).ok_or(AccessError::UnknownVersion {
            version: version_byte,
        });
    }
    if head == super::ACE_MAGIC {
        return Ok(DbVersion::Ace);
    }
    let refusal = Err(AccessError::BadMagic);
    #[cfg(feature = "trace")]
    crate::trace::debug!("access: refusing a magic mismatch");
    refusal
}

/// Writes a `u16` count into a page header at an absolute offset.
pub(crate) fn write_u16_at(page: &mut [u8], at: usize, value: usize) -> Result<(), AccessError> {
    let Ok(narrow) = u16::try_from(value) else {
        return crate::legacy::refuse(AccessError::BadPage {
            page: 0,
            why: String::from("count past 16 bits"),
        });
    };
    if crate::legacy::put_at(page, at, &narrow.to_le_bytes()).is_none() {
        return crate::legacy::refuse(AccessError::BadPage {
            page: 0,
            why: String::from("count past the page"),
        });
    }
    Ok(())
}

/// Writes the page size, version, page count and catalogue page into page 0.
///
/// Header integers are little-endian, matching what [`page_window`] readers
/// parse with the `get_u32_le` family.
pub(crate) fn write_header_counts(
    image: &mut [u8],
    version: DbVersion,
    page_total: usize,
    limits: &Limits,
) -> Result<(), AccessError> {
    // Page 0 holds every field below, through byte 31: a shorter image is refused before any write.
    if image.get(31).is_none() {
        return crate::legacy::refuse(AccessError::Truncated {
            offset: image.len(),
            need: 32,
        });
    }
    let Ok(page_size) = u16::try_from(version.page_size()) else {
        return crate::legacy::refuse(AccessError::BadPage {
            page: 0,
            why: String::from("page size past 16 bits"),
        });
    };
    let have = image.len();
    let short = || AccessError::Truncated {
        offset: have,
        need: 32,
    };
    crate::legacy::put_at(image, 20, &page_size.to_le_bytes()).ok_or_else(short)?;
    crate::legacy::put_at(image, 21, &[version.version_byte()]).ok_or_else(short)?;
    let page_count = match u32::try_from(page_total) {
        Ok(drawn) => drawn,
        Err(_) => {
            return crate::legacy::refuse(AccessError::BadPage {
                page: 0,
                why: String::from("page total past 32 bits"),
            });
        }
    };
    crate::legacy::put_at(image, 24, &page_count.to_le_bytes()).ok_or_else(short)?;
    crate::legacy::put_at(image, 28, &1_u32.to_le_bytes()).ok_or_else(short)?;
    limits.check_bytes(image.len())?;
    Ok(())
}
