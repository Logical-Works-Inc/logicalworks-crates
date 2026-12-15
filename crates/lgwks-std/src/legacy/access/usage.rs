//! Usage maps: the pages a table owns, as a bitmap kept in one row.
//!
//! The row's first byte is the map type (Jackcess `UsageMap`). Type 0 is
//! inline: a `u32` first page, then a bitmap with one bit per page, low bit
//! first. Type 1 is a reference: `u32` numbers of type-5 pages, each holding
//! a bitmap from offset 4 that covers the next `(page_size - 4) * 8` pages.
//! The page list is built in ascending order and holds only pages of the
//! file, so it is never longer than the file's page count.

use super::data::with_row;
use super::source::PageSource;
use super::tdef::RowRef;
use super::{AccessError, Budget, bad_page};
use crate::legacy::get_u32_le;

/// The page type byte of a usage-map page.
const MAP_PAGE: u8 = 0x05;

/// Bytes before the bitmap on a usage-map page.
const MAP_HEADER: usize = 4;

/// The bit of each position in a bitmap byte, low bit first.
const BITS: [u8; 8] = [1, 2, 4, 8, 16, 32, 64, 128];

/// Appends the pages `bitmap` marks, counting from page `base`.
fn push_pages(
    source: &PageSource<'_>,
    pages: &mut Vec<u32>,
    bitmap: &[u8],
    base: usize,
    on_page: u32,
) -> Result<(), AccessError> {
    for (byte_index, &byte) in bitmap.iter().enumerate() {
        if byte == 0 {
            continue;
        }
        for (bit_index, mask) in BITS.iter().enumerate() {
            if byte & mask == 0 {
                continue;
            }
            let page = byte_index
                .saturating_mul(8)
                .saturating_add(bit_index)
                .saturating_add(base);
            let number = u32::try_from(page)
                .ok()
                .filter(|&wanted| source.has(wanted));
            let Some(number) = number else {
                return bad_page(on_page, "a usage map names a page past the file");
            };
            pages.push(number);
        }
    }
    Ok(())
}

/// Every page the usage map in row `at` marks, in ascending order. The row's
/// page and each map page are charged to the budget.
pub(crate) fn owned_pages(
    source: &PageSource<'_>,
    at: RowRef,
    budget: &mut Budget<'_>,
) -> Result<Vec<u32>, AccessError> {
    budget.visit(source, at.page)?;
    with_row(source, at, None, |row| {
        let mut pages = Vec::new();
        match row.first().copied() {
            Some(0) => {
                let (Some(start), Some(bitmap)) = (get_u32_le(row, 1), row.get(5..)) else {
                    return bad_page(at.page, "an inline usage map is cut short");
                };
                let Ok(base) = usize::try_from(start) else {
                    return bad_page(at.page, "an inline usage map starts past the file");
                };
                push_pages(source, &mut pages, bitmap, base, at.page)?;
            }
            Some(1) => {
                let Some(list) = row.get(1..) else {
                    return bad_page(at.page, "a reference usage map is cut short");
                };
                let bits = source
                    .page_size()
                    .saturating_sub(MAP_HEADER)
                    .saturating_mul(8);
                for (index, entry) in list.as_chunks::<4>().0.iter().enumerate() {
                    let map = u32::from_le_bytes(*entry);
                    if map == 0 {
                        continue;
                    }
                    budget.visit(source, map)?;
                    let page = source.page(map)?;
                    let bitmap = page.get(MAP_HEADER..);
                    let (Some(MAP_PAGE), Some(bitmap)) = (page.first().copied(), bitmap) else {
                        return bad_page(map, "not a usage map page");
                    };
                    push_pages(source, &mut pages, bitmap, index.saturating_mul(bits), map)?;
                }
            }
            _ => return bad_page(at.page, "an unknown usage map type"),
        }
        Ok(pages)
    })
}

#[cfg(test)]
mod tests {
    use super::owned_pages;
    use crate::legacy::access::header::Header;
    use crate::legacy::access::source::PageSource;
    use crate::legacy::access::tdef::{self, RowRef};
    use crate::legacy::access::testkit::{data_page, fixture, put_page};
    use crate::legacy::access::{AccessError, Budget};
    use crate::legacy::limits::Limits;
    use crate::legacy::put_at;

    /// The bounds the tests run under.
    const BOUNDS: Limits = Limits::new(8_388_608, 100_000, 4096, 8, 8_388_608);

    /// What every test here returns.
    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What a usage map read answers.
    type Pages = Result<Vec<u32>, AccessError>;

    /// The pages the row `row` marks in a Jet 4 image of 16 pages whose page
    /// 5 holds `row` as its only row and whose page 7 is `map`.
    fn pages_of(row: &[u8], map: &[u8]) -> Result<Pages, Box<dyn std::error::Error>> {
        let image = fixture("adox_jet4.mdb")?;
        let page = data_page(4096, 2, false, &[(0, row.to_vec())])?;
        let image = put_page(&put_page(&image, 5, &page)?, 7, map)?;
        let source = PageSource::new(&image, &Header::parse(&image)?, &BOUNDS)?;
        Ok(owned_pages(
            &source,
            RowRef { row: 0, page: 5 },
            &mut Budget::new(&BOUNDS),
        ))
    }

    /// A usage-map page with `bitmap` bytes from offset 4.
    fn map_page(bitmap: &[(usize, u8)]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let mut map = vec![0_u8; 4096];
        put_at(&mut map, 0, &[5, 1]).ok_or("type")?;
        for &(at, byte) in bitmap {
            put_at(&mut map, at.saturating_add(4), &[byte]).ok_or("bitmap")?;
        }
        Ok(map)
    }

    #[test]
    fn an_inline_map_lists_its_set_bits_in_order_from_its_start_page() -> TestResult {
        let row = [0_u8, 1, 0, 0, 0, 0b0000_0101, 0b0010_0000];
        assert_eq!(
            pages_of(&row, &[])??,
            vec![1, 3, 14],
            "start 1, bits 0 and 2, then bit 5 of the next byte"
        );
        Ok(())
    }

    #[test]
    fn a_reference_map_reads_each_map_page_and_a_bit_past_the_file_is_refused() -> TestResult {
        let row = [1_u8, 7, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(
            pages_of(&row, &map_page(&[(0, 0b0000_1010)])?)??,
            vec![1, 3],
            "map page 7, bits 1 and 3"
        );
        assert!(
            matches!(
                pages_of(&row, &map_page(&[(0, 0b0000_1010), (3, 1)])?)?,
                Err(AccessError::BadPage { page: 7, .. })
            ),
            "bit 24 of a 16-page file"
        );
        Ok(())
    }

    /// A reference map row of `entries` copies of map page 7.
    fn aliased_row(entries: usize) -> Vec<u8> {
        let mut row = vec![1_u8];
        for _ in 0..entries {
            row.extend_from_slice(&7_u32.to_le_bytes());
        }
        row
    }

    #[test]
    fn a_reference_map_that_lists_one_empty_map_page_again_and_again_is_refused() -> TestResult {
        assert!(
            matches!(
                pages_of(&aliased_row(1_000), &map_page(&[])?)?,
                Err(AccessError::BadPage { why, .. }) if why.contains("re-reads")
            ),
            "1,000 reads of one map page in a 16-page file"
        );
        Ok(())
    }

    #[test]
    fn a_map_of_an_unknown_type_a_cut_one_and_a_foreign_page_are_refused() -> TestResult {
        assert!(
            matches!(
                pages_of(&[9, 0, 0, 0, 0], &[])?,
                Err(AccessError::BadPage { page: 5, .. })
            ),
            "type 9"
        );
        assert!(
            matches!(
                pages_of(&[0, 1, 2], &[])?,
                Err(AccessError::BadPage { page: 5, .. })
            ),
            "an inline map without its start page"
        );
        assert!(
            matches!(
                pages_of(&[1, 6, 0, 0, 0], &[])?,
                Err(AccessError::BadPage { page: 6, .. })
            ),
            "page 6 is not a usage map page"
        );
        Ok(())
    }

    #[test]
    fn every_fixture_catalogue_owns_ascending_pages_inside_the_file() -> TestResult {
        for name in [
            "delTestV1997.mdb",
            "testV1997.mdb",
            "test2V1997.mdb",
            "adox_jet4.mdb",
            "fixedNumericTestV2000.mdb",
            "testUnicodeCompV2003.mdb",
            "testPromotionV2007.accdb",
        ] {
            let image = fixture(name)?;
            let source = PageSource::new(&image, &Header::parse(&image)?, &BOUNDS)?;
            let def = tdef::read(&source, 2, "MSysObjects", &mut Budget::new(&BOUNDS))?;
            let pages = owned_pages(&source, def.used_pages, &mut Budget::new(&BOUNDS))?;
            assert!(!pages.is_empty(), "{name}: MSysObjects owns a page");
            assert!(
                pages.windows(2).all(|pair| pair.first() < pair.get(1)),
                "{name}: ascending {pages:?}"
            );
            assert!(
                pages.iter().all(|&page| source.has(page)),
                "{name}: inside the file"
            );
        }
        Ok(())
    }
}
