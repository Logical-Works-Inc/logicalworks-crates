//! Rows: the fixed area, the variable-length offsets, the Jet 3 jump table and
//! the null mask.
//!
//! Jet 4 row: `[num_cols u16][fixed][variable][eod u16][offsets reversed]
//! [var_len u16][null mask]`. Jet 3 row: `[num_cols u8][fixed][variable]
//! [eod u8][offsets reversed][jump table][var_len u8][null mask]`, where an
//! offset stores the low byte of its position and adds 256 for every jump
//! entry at or below its index, and a row of `n` bytes holds `(n - 1) / 256`
//! entries (Jackcess `TableImpl.readJumpTableVarColOffsets`, whose
//! `MAX_BYTE` is 256; mdbtools `mdb_crack_row3`). The null mask has
//! one bit per column number, low bit first, and a set bit means the value is
//! present. A table with no variable-length columns writes none of the
//! variable part: its row is the fixed area and the null mask (Jackcess
//! `createRow` guards the trailer with `_maxVarColumnCount > 0`).

use super::data::{is_table_data, rows_on_page};
use super::source::PageSource;
use super::tdef::TableDef;
use super::usage::owned_pages;
use super::{AccessError, Budget, DbVersion, mismatch};
use crate::legacy::get_u16_le;

/// The step of a Jet 3 offset: it keeps one byte and a jump entry adds 256.
const JUMP: usize = 256;

/// A row whose own tables contradict its length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Malformed;

impl std::fmt::Display for Malformed {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a row's tables run outside the row")
    }
}

impl std::error::Error for Malformed {}

/// Refuses a row whose tables run outside it, logging the refusal.
fn malformed<T>() -> Result<T, Malformed> {
    crate::legacy::refuse(Malformed)
}

/// A row cracked far enough to read any column from it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RowView<'row> {
    /// The row bytes.
    row: &'row [u8],
    /// Whether the row is a Jet 3 row.
    jet3: bool,
    /// Columns the row carries.
    cols: usize,
    /// Where the null mask starts.
    mask_at: usize,
    /// Variable-length columns the row carries.
    var_len: usize,
    /// Jump entries in use (Jet 3).
    jumps: usize,
    /// Where offset entry 0 sits.
    top: usize,
    /// The lowest byte of the offset table: variable data ends before it.
    limit: usize,
    /// Where the first fixed byte sits.
    fixed_start: usize,
}

impl<'row> RowView<'row> {
    /// Cracks one row of a table with `var_cols` variable-length columns,
    /// refusing tables that run outside it.
    pub(crate) fn new(row: &'row [u8], jet3: bool, var_cols: u16) -> Result<Self, Malformed> {
        let len = row.len();
        let (cols, fixed_start) = if jet3 {
            (row.first().copied().map(usize::from), 1)
        } else {
            (get_u16_le(row, 0).map(usize::from), 2)
        };
        let cols = cols.ok_or(Malformed)?;
        let mask_at = len.checked_sub(cols.div_ceil(8)).ok_or(Malformed)?;
        if var_cols == 0 {
            if mask_at < fixed_start {
                return malformed();
            }
            return Ok(Self {
                row,
                jet3,
                cols,
                mask_at,
                var_len: 0,
                jumps: 0,
                top: mask_at,
                limit: mask_at,
                fixed_start,
            });
        }
        if jet3 {
            let var_len_at = mask_at.checked_sub(1).ok_or(Malformed)?;
            let var_len = usize::from(*row.get(var_len_at).ok_or(Malformed)?);
            let planned = len.saturating_sub(1).div_euclid(JUMP);
            let top = var_len_at
                .checked_sub(planned)
                .and_then(|spot| spot.checked_sub(1))
                .ok_or(Malformed)?;
            let limit = top.checked_sub(var_len).ok_or(Malformed)?;
            let jumps = if limit.div_euclid(JUMP) < planned {
                planned.saturating_sub(1)
            } else {
                planned
            };
            if limit < fixed_start {
                return malformed();
            }
            Ok(Self {
                row,
                jet3,
                cols,
                mask_at,
                var_len,
                jumps,
                top,
                limit,
                fixed_start,
            })
        } else {
            let var_len = get_u16_le(row, mask_at.checked_sub(2).ok_or(Malformed)?)
                .map(usize::from)
                .ok_or(Malformed)?;
            let top = mask_at.checked_sub(4).ok_or(Malformed)?;
            let limit = top
                .checked_sub(var_len.saturating_mul(2))
                .ok_or(Malformed)?;
            if limit < fixed_start {
                return malformed();
            }
            Ok(Self {
                row,
                jet3,
                cols,
                mask_at,
                var_len,
                jumps: 0,
                top,
                limit,
                fixed_start,
            })
        }
    }

    /// Whether column `number` holds a value: its null-mask bit is set.
    pub(crate) fn present(&self, number: u16) -> bool {
        let number = usize::from(number);
        if number >= self.cols {
            return false;
        }
        let at = self.mask_at.saturating_add(number.div_euclid(8));
        let bit = number
            .checked_rem(8)
            .and_then(|shift| u32::try_from(shift).ok());
        match (self.row.get(at), bit) {
            (Some(&byte), Some(shift)) => byte.checked_shr(shift).is_some_and(|rest| rest & 1 == 1),
            _ => false,
        }
    }

    /// `size` bytes of the fixed area at `offset`.
    pub(crate) fn fixed(&self, offset: u16, size: usize) -> Result<&'row [u8], Malformed> {
        let start = self.fixed_start.saturating_add(usize::from(offset));
        let end = start.saturating_add(size);
        if end > self.limit {
            return malformed();
        }
        self.row.get(start..end).ok_or(Malformed)
    }

    /// The jump entry `index`.
    fn jump(&self, index: usize) -> Option<usize> {
        let var_len_at = self.mask_at.checked_sub(1)?;
        let at = var_len_at.checked_sub(1)?.checked_sub(index)?;
        self.row.get(at).copied().map(usize::from)
    }

    /// Offset entry `index`, 0 to `var_len`, where `var_len` is the end of data.
    fn offset(&self, index: usize) -> Option<usize> {
        if !self.jet3 {
            let at = self.top.checked_sub(index.saturating_mul(2))?;
            return get_u16_le(self.row, at).map(usize::from);
        }
        let mut used = 0_usize;
        while used < self.jumps && self.jump(used)? <= index {
            used = used.saturating_add(1);
        }
        let byte = usize::from(*self.row.get(self.top.checked_sub(index)?)?);
        Some(byte.saturating_add(used.saturating_mul(JUMP)))
    }

    /// Variable slot `index`: `None` when the row has fewer slots.
    pub(crate) fn var(&self, index: u16) -> Result<Option<&'row [u8]>, Malformed> {
        let index = usize::from(index);
        if index >= self.var_len {
            return Ok(None);
        }
        let (Some(start), Some(end)) = (self.offset(index), self.offset(index.saturating_add(1)))
        else {
            return malformed();
        };
        if start < self.fixed_start || start > end || end > self.limit {
            return malformed();
        }
        self.row.get(start..end).map(Some).ok_or(Malformed)
    }
}

/// Hands every live row of the table to `visit`, in page order.
///
/// Rows are counted against the record ceiling as they are met. Every page
/// the usage map marks is a charged visit, and one that is not a data page of
/// this table is passed by.
pub(crate) fn for_each(
    source: &PageSource<'_>,
    def: &TableDef,
    table: &str,
    budget: &mut Budget<'_>,
    mut visit: impl FnMut(&RowView<'_>, &mut Budget<'_>) -> Result<(), AccessError>,
) -> Result<(), AccessError> {
    let jet3 = source.version() == DbVersion::Jet3;
    for page in owned_pages(source, def.used_pages, budget)? {
        budget.visit(source, page)?;
        let image = source.page(page)?;
        if !is_table_data(&image, def.page) {
            continue;
        }
        rows_on_page(source, (page, &image), def.page, &mut |bytes| {
            budget.row()?;
            let Ok(view) = RowView::new(bytes, jet3, def.var_cols) else {
                return mismatch(table, "<row>", "a row's tables run outside the row");
            };
            visit(&view, budget)
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Malformed, RowView};
    use crate::seeded::Seeded;

    /// What every test here returns.
    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A Jet 4 row: one long, then the variable values "ab" and "cde".
    fn jet4_row(mask: u8) -> Vec<u8> {
        let mut row = vec![3, 0, 1, 0, 0, 0];
        row.extend_from_slice(b"abcde");
        row.extend_from_slice(&[11, 0, 8, 0, 6, 0, 2, 0, mask]);
        row
    }

    /// A Jet 3 row of 317 bytes as Jet writes it: variable values of 300 and
    /// 10 bytes, so the second offset (301) and the end offset (311) sit past
    /// byte 255. Each offset keeps its low byte (45 and 55) and the one jump
    /// entry, the index of the first offset it lifts, adds 256 to both.
    fn jet3_row() -> Vec<u8> {
        let mut row = vec![2];
        row.extend(std::iter::repeat_n(b'x', 300));
        row.extend(std::iter::repeat_n(b'y', 10));
        row.extend_from_slice(&[55, 45, 1, 1, 2, 0b11]);
        row
    }

    /// A Jet 3 row with one column per value (at most eight) and no fixed
    /// area, as Jet lays it out: every offset is the low byte of its position
    /// and a row holds one jump entry for each 256 bytes of its length. An
    /// entry names the first offset at or past its boundary, and a boundary
    /// only the trailer reaches gets the end index, a dummy the reader drops.
    fn jet3_row_of(values: &[Vec<u8>]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let mut end = 1_usize;
        let mut starts = vec![end];
        for value in values {
            end = end.saturating_add(value.len());
            starts.push(end);
        }
        let trailer = values.len().saturating_add(3);
        let mut jumps = 0_usize;
        for _ in 0..4 {
            let len = end.saturating_add(trailer).saturating_add(jumps);
            jumps = len.saturating_sub(1).div_euclid(256);
        }
        let mut row = vec![u8::try_from(values.len())?];
        for value in values {
            row.extend_from_slice(value);
        }
        for &start in starts.iter().rev() {
            row.push(u8::try_from(start.checked_rem(256).ok_or("rem")?)?);
        }
        for boundary in (1..=jumps).rev() {
            let wanted = boundary.saturating_mul(256);
            let at = match starts.iter().position(|&start| start >= wanted) {
                Some(index) => index,
                None => values.len(),
            };
            row.push(u8::try_from(at)?);
        }
        row.push(u8::try_from(values.len())?);
        let all = 1_u16
            .checked_shl(u32::try_from(values.len())?)
            .ok_or("shift")?;
        row.push(u8::try_from(all.saturating_sub(1))?);
        Ok(row)
    }

    /// Every variable value of `row` read back, one `Vec` per column.
    fn read_back(row: &[u8], columns: usize) -> Result<Vec<Vec<u8>>, Box<dyn std::error::Error>> {
        let view = RowView::new(row, true, u16::try_from(columns)?)?;
        let mut cells = Vec::new();
        for index in 0..columns {
            let cell = view.var(u16::try_from(index)?)?.ok_or("a missing slot")?;
            cells.push(cell.to_vec());
        }
        Ok(cells)
    }

    #[test]
    fn a_jet4_row_gives_its_fixed_variable_and_null_mask_cells() -> TestResult {
        let bytes = jet4_row(0b111);
        let view = RowView::new(&bytes, false, 2)?;
        assert_eq!(view.fixed(0, 4), Ok([1, 0, 0, 0].as_slice()), "the long");
        assert_eq!(view.var(0), Ok(Some(b"ab".as_slice())), "first variable");
        assert_eq!(view.var(1), Ok(Some(b"cde".as_slice())), "second variable");
        assert_eq!(view.var(2), Ok(None), "no third slot");
        assert!(view.present(0) && view.present(2), "mask bits set");
        assert!(!view.present(3), "a column past the row's count is null");
        let bytes = jet4_row(0b101);
        let view = RowView::new(&bytes, false, 2)?;
        assert!(!view.present(1), "a cleared bit is null");
        assert_eq!(
            view.fixed(40, 4),
            Err(Malformed),
            "a fixed value past the data"
        );
        Ok(())
    }

    #[test]
    fn a_jet3_row_past_255_bytes_applies_its_jump_table() -> TestResult {
        let bytes = jet3_row();
        assert_eq!(bytes.len(), 317, "the row is as long as planned");
        let view = RowView::new(&bytes, true, 2)?;
        assert_eq!(
            view.var(0).map(|cell| cell.map(<[u8]>::len)),
            Ok(Some(300)),
            "first"
        );
        assert_eq!(
            view.var(1),
            Ok(Some(vec![b'y'; 10].as_slice())),
            "second, past the jump"
        );
        let values = [vec![b'x'; 300], vec![b'y'; 10]];
        assert_eq!(
            jet3_row_of(&values)?,
            bytes,
            "the test encoder writes the hand-made row"
        );
        Ok(())
    }

    /// Mdbtools `mdb_crack_row3` and Jackcess `readJumpTableVarColOffsets`
    /// count `(row length - 1) / 256` jump entries; a divisor of 255 counts
    /// one too many at these lengths.
    #[test]
    fn jet3_rows_of_256_511_and_512_bytes_keep_their_values() -> TestResult {
        for (length, jumps) in [(256_usize, 0_usize), (511, 1), (512, 1)] {
            let fill = length.saturating_sub(6).saturating_sub(jumps);
            let first = fill.div_euclid(2);
            let values = [vec![b'a'; first], vec![b'b'; fill.saturating_sub(first)]];
            let row = jet3_row_of(&values)?;
            assert_eq!(row.len(), length, "the row is {length} bytes");
            assert_eq!(
                read_back(&row, 2)?,
                values.to_vec(),
                "both values of a {length}-byte row"
            );
        }
        Ok(())
    }

    /// Seeded Jet 3 rows of one to eight variable values of 0 to 700 bytes,
    /// so offsets land before, on and after byte 255, 256, 511 and 512, two
    /// boundaries fall inside one value, and a boundary only the trailer
    /// reaches leaves a dummy jump. Every value reads back whole.
    #[test]
    fn sim_jet3_rows_across_every_jump_boundary() -> TestResult {
        let mut longest = 0_usize;
        for seed in 0..2_000_u64 {
            let mut stream = Seeded::from_seed(seed);
            let columns = usize::try_from(stream.below(8)?.saturating_add(1))?;
            let mut values = Vec::new();
            for index in 0..columns {
                let size = usize::try_from(stream.below(701)?)?;
                values.push(vec![u8::try_from(index.saturating_add(1))?; size]);
            }
            let row = jet3_row_of(&values)?;
            longest = longest.max(row.len());
            assert!(
                read_back(&row, columns)? == values,
                "seed {seed}: {columns} values in {} bytes",
                row.len()
            );
        }
        assert!(longest > 1_024, "the sweep reached long rows: {longest}");
        Ok(())
    }

    #[test]
    fn a_row_of_a_table_without_variable_columns_is_its_fixed_area_and_mask() -> TestResult {
        let jet4 = [2, 0, 9, 0, 0, 0, 0b11];
        let view = RowView::new(&jet4, false, 0)?;
        assert_eq!(view.fixed(0, 4), Ok([9, 0, 0, 0].as_slice()), "Jet 4 long");
        assert_eq!(view.var(0), Ok(None), "no variable slot");
        assert!(view.present(1), "the mask is the last byte");
        let jet3 = [2, 9, 0, 0, 0, 0b11];
        let view = RowView::new(&jet3, true, 0)?;
        assert_eq!(view.fixed(0, 4), Ok([9, 0, 0, 0].as_slice()), "Jet 3 long");
        let trailer = RowView::new(&jet4, false, 1)?;
        assert_eq!(
            trailer.fixed(0, 4),
            Err(Malformed),
            "the same bytes read with a variable trailer run outside the row"
        );
        assert_eq!(
            RowView::new(&[5, 0], false, 0).err(),
            Some(Malformed),
            "a mask that starts inside the column count"
        );
        Ok(())
    }

    #[test]
    fn rows_whose_tables_run_outside_them_are_malformed() {
        assert_eq!(
            RowView::new(&[], true, 1).err(),
            Some(Malformed),
            "empty Jet 3"
        );
        assert_eq!(
            RowView::new(&[1], false, 1).err(),
            Some(Malformed),
            "short Jet 4"
        );
        let mut bytes = jet4_row(0b111);
        let slot = bytes.len().saturating_sub(3);
        if let Some(count) = bytes.get_mut(slot) {
            *count = 200;
        }
        assert_eq!(
            RowView::new(&bytes, false, 2).err(),
            Some(Malformed),
            "200 variable slots"
        );
        let mut bytes = jet4_row(0b111);
        if let Some(end) = bytes.get_mut(11) {
            *end = 90;
        }
        let view = RowView::new(&bytes, false, 2);
        assert_eq!(
            view.and_then(|crack| crack.var(1)),
            Err(Malformed),
            "a slot ending past the data"
        );
    }
}
