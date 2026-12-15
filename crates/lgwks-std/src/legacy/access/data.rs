//! Data pages: the row-offset table, deleted rows and overflow pointers.
//!
//! A data page is `01 01`, the free space (`u16` at 2), the owning table's
//! definition page (`u32` at 4), the row count (`u16` at 8 on Jet 3, at 12 on
//! Jet 4) and then one `u16` entry per row. An entry's low 13 bits are the
//! row's start; 0x8000 marks a deleted row and 0x4000 an overflow row whose
//! four bytes point at the real row. Row `n` ends where row `n - 1` starts,
//! and row 0 ends at the end of the page (Jackcess `TableImpl`).

use super::source::PageSource;
use super::tdef::RowRef;
use super::{AccessError, DbVersion, bad_page};
use crate::legacy::{get_u16_le, get_u32_le};

/// The page type bytes of a data page.
const DATA_PAGE: [u8; 2] = [0x01, 0x01];

/// An entry flag: the row is deleted.
const DELETED: u16 = 0x8000;

/// An entry flag: the row is a pointer to the real row.
const OVERFLOW: u16 = 0x4000;

/// The start offset inside an entry.
const OFFSET_MASK: u16 = 0x1FFF;

/// Where the row count and the offset table sit on an engine's data page.
struct Layout {
    /// The `u16` row count.
    count: usize,
    /// The first entry of the offset table.
    table: usize,
}

/// The Jet 3 data page layout.
const JET3: Layout = Layout {
    count: 8,
    table: 10,
};

/// The Jet 4 and ACE data page layout.
const JET4: Layout = Layout {
    count: 12,
    table: 14,
};

/// What one offset-table entry says about its row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    /// The row was deleted; its bytes are not a row.
    Deleted,
    /// A row at these byte offsets of the page.
    Row {
        /// First byte of the row.
        start: usize,
        /// One past the last byte of the row.
        end: usize,
    },
    /// Four bytes at these offsets point at the real row.
    Overflow {
        /// First byte of the pointer.
        start: usize,
        /// One past the last byte of the pointer.
        end: usize,
    },
}

/// A data page: its bytes and the shape of its offset table.
struct DataPage<'page> {
    /// The page number, for refusals.
    number: u32,
    /// The page bytes.
    bytes: &'page [u8],
    /// Rows the offset table lists.
    count: usize,
    /// First entry of the offset table.
    table: usize,
    /// One past the last entry of the offset table.
    table_end: usize,
}

impl<'page> DataPage<'page> {
    /// Checks the page header and the offset table against the page.
    fn open(
        number: u32,
        bytes: &'page [u8],
        version: DbVersion,
        owner: Option<u32>,
    ) -> Result<Self, AccessError> {
        let layout = if version == DbVersion::Jet3 {
            &JET3
        } else {
            &JET4
        };
        if bytes.get(..2) != Some(DATA_PAGE.as_slice()) {
            return bad_page(number, "not a data page");
        }
        if let Some(table) = owner
            && get_u32_le(bytes, 4) != Some(table)
        {
            return bad_page(number, "the page belongs to another table");
        }
        let Some(count) = get_u16_le(bytes, layout.count).map(usize::from) else {
            return bad_page(number, "the data page has no row count");
        };
        let table_end = layout.table.saturating_add(count.saturating_mul(2));
        if table_end > bytes.len() {
            return bad_page(number, "the row-offset table runs past the page");
        }
        Ok(Self {
            number,
            bytes,
            count,
            table: layout.table,
            table_end,
        })
    }

    /// The masked start of entry `row`.
    fn start_of(&self, row: usize) -> Option<usize> {
        let at = self.table.saturating_add(row.saturating_mul(2));
        get_u16_le(self.bytes, at).map(|entry| usize::from(entry & OFFSET_MASK))
    }

    /// What entry `row` says: deleted, a row or an overflow pointer.
    fn slot(&self, row: usize) -> Result<Slot, AccessError> {
        if row >= self.count {
            return bad_page(self.number, "a row number is past the page's row count");
        }
        let at = self.table.saturating_add(row.saturating_mul(2));
        let Some(entry) = get_u16_le(self.bytes, at) else {
            return bad_page(self.number, "a row number is past the offset table");
        };
        if entry & DELETED != 0 {
            return Ok(Slot::Deleted);
        }
        let start = usize::from(entry & OFFSET_MASK);
        let end = match row.checked_sub(1) {
            None => Some(self.bytes.len()),
            Some(before) => self.start_of(before),
        };
        let Some(end) = end else {
            return bad_page(self.number, "a row number is past the offset table");
        };
        if start < self.table_end || start > end || end > self.bytes.len() {
            return bad_page(self.number, "a row lies outside its page");
        }
        Ok(if entry & OVERFLOW != 0 {
            Slot::Overflow { start, end }
        } else {
            Slot::Row { start, end }
        })
    }

    /// The bytes between two offsets of the page.
    fn span(&self, start: usize, end: usize) -> Result<&'page [u8], AccessError> {
        match self.bytes.get(start..end) {
            Some(bytes) => Ok(bytes),
            None => bad_page(self.number, "a row lies outside its page"),
        }
    }
}

/// Whether `bytes` are a data page of the table whose definition page is
/// `owner`. A usage map may mark other pages, such as the definition page
/// itself, and a reader walking the map passes those by (mdbtools
/// `mdb_read_next_dpg`).
pub(crate) fn is_table_data(bytes: &[u8], owner: u32) -> bool {
    bytes.get(..2) == Some(DATA_PAGE.as_slice()) && get_u32_le(bytes, 4) == Some(owner)
}

/// Hands every live row of data page `number`, whose bytes are `bytes`, to
/// `visit`, in row order.
///
/// A deleted row is skipped. An overflow row is followed once, to a live
/// row on a page of the same table: a pointer to a deleted row or to another
/// pointer is refused. `owner` is the definition page the page must name.
pub(crate) fn rows_on_page(
    source: &PageSource<'_>,
    (number, bytes): (u32, &[u8]),
    owner: u32,
    visit: &mut impl FnMut(&[u8]) -> Result<(), AccessError>,
) -> Result<(), AccessError> {
    let page = DataPage::open(number, bytes, source.version(), Some(owner))?;
    for row in 0..page.count {
        match page.slot(row)? {
            Slot::Deleted => {}
            Slot::Row { start, end } => visit(page.span(start, end)?)?,
            Slot::Overflow { start, end } => {
                let pointer = page.span(start, end)?;
                let target = if pointer.len() == 4 {
                    RowRef::at(pointer, 0)
                } else {
                    None
                };
                let Some(target) = target else {
                    return bad_page(number, "an overflow row is not a four-byte pointer");
                };
                with_row(source, target, Some(owner), &mut *visit)?;
            }
        }
    }
    Ok(())
}

/// Hands the one live row `at` names to `visit`.
///
/// `owner`, when given, is the definition page the row's page must name.
pub(crate) fn with_row<T>(
    source: &PageSource<'_>,
    at: RowRef,
    owner: Option<u32>,
    visit: impl FnOnce(&[u8]) -> Result<T, AccessError>,
) -> Result<T, AccessError> {
    let bytes = source.page(at.page)?;
    let page = DataPage::open(at.page, &bytes, source.version(), owner)?;
    match page.slot(usize::from(at.row))? {
        Slot::Row { start, end } => visit(page.span(start, end)?),
        Slot::Deleted | Slot::Overflow { .. } => {
            bad_page(at.page, "a row reference names a deleted or overflow row")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DELETED, OVERFLOW, is_table_data, rows_on_page, with_row};
    use crate::legacy::access::AccessError;
    use crate::legacy::access::header::Header;
    use crate::legacy::access::source::PageSource;
    use crate::legacy::access::tdef::RowRef;
    use crate::legacy::access::testkit::{data_page, fixture, put_page};
    use crate::legacy::limits::Limits;

    /// The bounds the tests run under.
    const BOUNDS: Limits = Limits::new(8_388_608, 100_000, 4096, 8, 8_388_608);

    /// What every test here returns.
    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The rows `rows_on_page` hands over, copied out.
    fn seen(source: &PageSource<'_>, page: u32, owner: u32) -> Result<Vec<Vec<u8>>, AccessError> {
        let mut rows = Vec::new();
        let bytes = source.page(page)?;
        rows_on_page(source, (page, &bytes), owner, &mut |row| {
            rows.push(row.to_vec());
            Ok(())
        })?;
        Ok(rows)
    }

    #[test]
    fn only_a_data_page_that_names_the_table_is_the_tables_data() -> TestResult {
        let own = data_page(4096, 2, false, &[(0, b"row".to_vec())])?;
        let other = data_page(4096, 3, false, &[(0, b"row".to_vec())])?;
        let mut definition = vec![2, 1];
        definition.extend_from_slice(own.get(2..).ok_or("the page body")?);
        let zeros = vec![0_u8; 4096];
        assert!(is_table_data(&own, 2), "a data page of table 2");
        assert!(!is_table_data(&other, 2), "a data page of table 3");
        assert!(!is_table_data(&definition, 2), "a definition page");
        assert!(!is_table_data(&zeros, 0), "a page of zeros is no data page");
        assert!(!is_table_data(&[1, 1, 0], 2), "a page cut before its owner");
        Ok(())
    }

    /// A Jet 4 image whose pages 5 and 6 are the given data pages.
    fn image_with(first: &[u8], second: &[u8]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let image = fixture("adox_jet4.mdb")?;
        put_page(&put_page(&image, 5, first)?, 6, second)
    }

    #[test]
    fn deleted_rows_are_skipped_and_overflow_rows_are_followed_once() -> TestResult {
        let target = RowRef { row: 1, page: 6 };
        let pointer = [target.row, 6, 0, 0];
        let first = data_page(
            4096,
            2,
            false,
            &[
                (0, b"live-one".to_vec()),
                (DELETED, b"dead".to_vec()),
                (OVERFLOW, pointer.to_vec()),
                (0, b"live-two".to_vec()),
            ],
        )?;
        let second = data_page(
            4096,
            2,
            false,
            &[(0, b"skipped".to_vec()), (0, b"the-real-row".to_vec())],
        )?;
        let image = image_with(&first, &second)?;
        let source = PageSource::new(&image, &Header::parse(&image)?, &BOUNDS)?;
        assert_eq!(
            seen(&source, 5, 2)?,
            vec![
                b"live-one".to_vec(),
                b"the-real-row".to_vec(),
                b"live-two".to_vec()
            ],
            "live, followed overflow, live; the deleted row is gone"
        );
        let direct = with_row(&source, RowRef { row: 0, page: 5 }, Some(2), |row| {
            Ok(row.to_vec())
        })?;
        assert_eq!(direct, b"live-one", "one row by reference");
        assert!(
            matches!(
                with_row(&source, RowRef { row: 1, page: 5 }, Some(2), |_| Ok(())),
                Err(AccessError::BadPage { page: 5, .. })
            ),
            "a reference to a deleted row"
        );
        Ok(())
    }

    #[test]
    fn a_pointer_to_a_pointer_a_wrong_owner_and_a_row_past_the_page_are_refused() -> TestResult {
        let chained = data_page(4096, 2, false, &[(OVERFLOW, vec![0, 6, 0, 0])])?;
        let again = data_page(4096, 2, false, &[(OVERFLOW, vec![0, 5, 0, 0])])?;
        let image = image_with(&chained, &again)?;
        let source = PageSource::new(&image, &Header::parse(&image)?, &BOUNDS)?;
        assert!(
            matches!(
                seen(&source, 5, 2),
                Err(AccessError::BadPage { page: 6, .. })
            ),
            "overflow is followed once, never twice"
        );
        assert!(
            matches!(
                seen(&source, 5, 9),
                Err(AccessError::BadPage { page: 5, .. })
            ),
            "a page owned by another table"
        );
        let mut broken = chained;
        let entry = broken.get_mut(14..16).ok_or("entry")?;
        for (slot, byte) in entry.iter_mut().zip(0x1FFF_u16.to_le_bytes()) {
            *slot = byte;
        }
        let image = image_with(&broken, &again)?;
        let source = PageSource::new(&image, &Header::parse(&image)?, &BOUNDS)?;
        assert!(
            matches!(
                seen(&source, 5, 2),
                Err(AccessError::BadPage { page: 5, .. })
            ),
            "a row that starts past its end"
        );
        Ok(())
    }

    /// A data page of two rows whose row count is cut to one: entry 1 still
    /// holds a valid-looking offset, as payload bytes can.
    fn page_with_a_stale_entry() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let mut page = data_page(
            4096,
            2,
            false,
            &[(0, b"counted".to_vec()), (0, b"beyond".to_vec())],
        )?;
        let count = page.get_mut(12..14).ok_or("count")?;
        for (slot, byte) in count.iter_mut().zip(1_u16.to_le_bytes()) {
            *slot = byte;
        }
        Ok(page)
    }

    #[test]
    fn a_row_number_at_or_past_the_page_count_is_refused() -> TestResult {
        let image = image_with(&page_with_a_stale_entry()?, &page_with_a_stale_entry()?)?;
        let source = PageSource::new(&image, &Header::parse(&image)?, &BOUNDS)?;
        assert!(
            matches!(
                with_row(&source, RowRef { row: 1, page: 5 }, Some(2), |_| Ok(())),
                Err(AccessError::BadPage { page: 5, .. })
            ),
            "a reference to row 1 of a one-row page"
        );
        let pointer = data_page(4096, 2, false, &[(OVERFLOW, vec![1, 6, 0, 0])])?;
        let image = image_with(&pointer, &page_with_a_stale_entry()?)?;
        let source = PageSource::new(&image, &Header::parse(&image)?, &BOUNDS)?;
        assert!(
            matches!(
                seen(&source, 5, 2),
                Err(AccessError::BadPage { page: 6, .. })
            ),
            "an overflow pointer to row == count"
        );
        Ok(())
    }

    #[test]
    fn a_real_page_zero_is_not_a_data_page_and_a_huge_row_count_is_refused() -> TestResult {
        let image = fixture("adox_jet4.mdb")?;
        let source = PageSource::new(&image, &Header::parse(&image)?, &BOUNDS)?;
        assert!(
            matches!(
                seen(&source, 0, 2),
                Err(AccessError::BadPage { page: 0, .. })
            ),
            "the header page"
        );
        let mut page = data_page(4096, 2, false, &[(0, b"x".to_vec())])?;
        let count = page.get_mut(12..14).ok_or("count")?;
        for (slot, byte) in count.iter_mut().zip(u16::MAX.to_le_bytes()) {
            *slot = byte;
        }
        let image = image_with(&page, &page)?;
        let source = PageSource::new(&image, &Header::parse(&image)?, &BOUNDS)?;
        assert!(
            matches!(
                seen(&source, 5, 2),
                Err(AccessError::BadPage { page: 5, .. })
            ),
            "65535 rows cannot fit one page"
        );
        Ok(())
    }
}
