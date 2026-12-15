//! The page source: bounds-checked pages out of a borrowed image, decrypted
//! one page at a time.
//!
//! A Jet 3 or Jet 4 file with a database key stores every page but page 0
//! RC4-encrypted under the four little-endian bytes of `key XOR page number`
//! (mdbtools `file.c`, Jackcess `JetCryptCodecHandler`). The source never
//! copies the file: an unencrypted page is a borrowed window, an encrypted
//! page is one owned copy of at most one page, so memory is bounded by the
//! page size however many pages are read.

use std::borrow::Cow;

use super::header::Header;
use super::rc4::Rc4;
use super::{AccessError, DbVersion, bad_page, truncated};
use crate::legacy::limits::Limits;

/// Pages of one image, addressed by number.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PageSource<'img> {
    /// The whole file.
    image: &'img [u8],
    /// Bytes of one page.
    page_size: usize,
    /// Pages the image holds.
    pages: usize,
    /// The database key; `None` when pages are plain.
    key: Option<u32>,
    /// The engine the header declares.
    version: DbVersion,
}

impl<'img> PageSource<'img> {
    /// Splits `image` into pages: it must hold a whole number of them, and no
    /// more than the page ceiling.
    pub(crate) fn new(
        image: &'img [u8],
        header: &Header,
        limits: &Limits,
    ) -> Result<Self, AccessError> {
        let page_size = header.version.page_size();
        let pages = image.len().div_euclid(page_size);
        if pages == 0 || image.len().checked_rem(page_size) != Some(0) {
            return truncated(
                image.len(),
                pages.saturating_add(1).saturating_mul(page_size),
            );
        }
        limits.check_pages(pages)?;
        Ok(Self {
            image,
            page_size,
            pages,
            key: header.page_key,
            version: header.version,
        })
    }

    /// The engine the header declares.
    pub(crate) const fn version(&self) -> DbVersion {
        self.version
    }

    /// Bytes of one page.
    pub(crate) const fn page_size(&self) -> usize {
        self.page_size
    }

    /// Pages in the image.
    pub(crate) const fn pages(&self) -> usize {
        self.pages
    }

    /// Whether the file holds page `number`.
    pub(crate) fn has(&self, number: u32) -> bool {
        let Ok(index) = usize::try_from(number) else {
            return false;
        };
        index < self.pages
    }

    /// One page, decrypted when the file is.
    pub(crate) fn page(&self, number: u32) -> Result<Cow<'img, [u8]>, AccessError> {
        let Ok(index) = usize::try_from(number) else {
            return truncated(self.image.len(), usize::MAX);
        };
        if index >= self.pages {
            let need = index.saturating_add(1).saturating_mul(self.page_size);
            return truncated(self.image.len(), need);
        }
        let start = index.saturating_mul(self.page_size);
        let Some(plain) = self.image.get(start..start.saturating_add(self.page_size)) else {
            return truncated(self.image.len(), start.saturating_add(self.page_size));
        };
        let Some(key) = self.key.filter(|_| number != 0) else {
            return Ok(Cow::Borrowed(plain));
        };
        let mut owned = plain.to_vec();
        let ran =
            Rc4::new(&(key ^ number).to_le_bytes()).and_then(|mut stream| stream.apply(&mut owned));
        if ran.is_none() {
            return bad_page(number, "the page cipher could not run");
        }
        Ok(Cow::Owned(owned))
    }
}

#[cfg(test)]
mod tests {
    use super::PageSource;
    use crate::legacy::access::AccessError;
    use crate::legacy::access::header::Header;
    use crate::legacy::access::testkit::{encrypt_pages, fixture};
    use crate::legacy::limits::Limits;

    /// The bounds the tests run under.
    const BOUNDS: Limits = Limits::new(8_388_608, 100_000, 4096, 8, 8_388_608);

    /// What every test here returns.
    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_real_file_splits_into_whole_pages_and_refuses_the_page_past_its_end() -> TestResult {
        let image = fixture("testV1997.mdb")?;
        let source = PageSource::new(&image, &Header::parse(&image)?, &BOUNDS)?;
        assert_eq!(source.page_size(), 2048, "Jet 3 pages");
        assert_eq!(source.pages(), 58, "118784 bytes of 2048");
        let last = source.pages().saturating_sub(1);
        assert!(
            source.page(u32::try_from(last)?).is_ok(),
            "the last page reads"
        );
        assert!(
            matches!(source.page(58), Err(AccessError::Truncated { .. })),
            "page 58 is past the file"
        );
        assert!(
            matches!(source.page(u32::MAX), Err(AccessError::Truncated { .. })),
            "the largest page number is past the file"
        );
        Ok(())
    }

    #[test]
    fn a_file_that_is_not_whole_pages_is_truncated_and_the_page_ceiling_binds() -> TestResult {
        let image = fixture("adox_jet4.mdb")?;
        let header = Header::parse(&image)?;
        let cut = image.get(..image.len().saturating_sub(1)).ok_or("cut")?;
        assert!(
            matches!(
                PageSource::new(cut, &header, &BOUNDS),
                Err(AccessError::Truncated { .. })
            ),
            "a ragged tail"
        );
        let tight = Limits::new(8_388_608, 100_000, 15, 8, 8_388_608);
        assert!(
            matches!(
                PageSource::new(&image, &header, &tight),
                Err(AccessError::Limit(_))
            ),
            "16 pages past a 15-page ceiling"
        );
        Ok(())
    }

    #[test]
    fn an_encrypted_page_decrypts_to_the_plain_page_and_page_zero_stays_plain() -> TestResult {
        let plain = fixture("adox_jet4.mdb")?;
        let sealed = encrypt_pages(&plain, 0x00C0_FFEE)?;
        assert_ne!(
            plain.get(4096..8192),
            sealed.get(4096..8192),
            "page 1 is scrambled"
        );
        let header = Header::parse(&sealed)?;
        assert_eq!(header.page_key, Some(0x00C0_FFEE), "the key is read back");
        let source = PageSource::new(&sealed, &header, &BOUNDS)?;
        let clear = PageSource::new(&plain, &Header::parse(&plain)?, &BOUNDS)?;
        for number in 1..16_u32 {
            assert_eq!(source.page(number)?, clear.page(number)?, "page {number}");
        }
        Ok(())
    }
}
