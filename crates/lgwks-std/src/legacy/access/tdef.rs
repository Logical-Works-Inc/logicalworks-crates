//! Table definition pages: the columns of a table, their types and the
//! pointer to the usage map of the pages the table owns.
//!
//! A definition is a chain of type-2 pages (`02 01`, link at offset 4). The
//! first page is kept whole and every later page contributes its bytes from
//! offset 8, so the offsets below index one joined buffer (Jackcess
//! `TableImpl`, mdbtools `HACKING`). After the fixed block come
//! `num_real_idx` index entries, then one header per column, then every
//! column name in order.

use super::source::PageSource;
use super::text;
use super::{AccessError, Budget, DbVersion, bad_page};
use crate::legacy::{get_u16_le, get_u32_le};

/// The page type byte of a table definition page.
const TDEF_PAGE: u8 = 0x02;

/// Jet allows 255 columns in a table.
const MAX_COLUMNS: usize = 255;

/// Where the fields of one engine's definition sit.
struct Layout {
    /// The variable-length column count, a `u16`.
    num_var_cols: usize,
    /// The column count, a `u16`.
    num_cols: usize,
    /// The count of physical indexes, a `u32`.
    num_real_idx: usize,
    /// The owned-pages pointer: a row byte and a three-byte page.
    used_pages: usize,
    /// The first byte after the fixed block.
    index_start: usize,
    /// Bytes of one physical index entry.
    idx_entry: usize,
    /// Bytes of one column header.
    col_header: usize,
    /// Where the column number sits in a header.
    number: usize,
    /// Where the variable-column index sits in a header.
    var_index: usize,
    /// Where the fixed-data offset sits in a header.
    fixed_offset: usize,
}

/// The Jet 3 definition layout.
const JET3: Layout = Layout {
    num_var_cols: 23,
    num_cols: 25,
    num_real_idx: 31,
    used_pages: 35,
    index_start: 43,
    idx_entry: 8,
    col_header: 18,
    number: 1,
    var_index: 3,
    fixed_offset: 14,
};

/// The Jet 4 and ACE definition layout.
const JET4: Layout = Layout {
    num_var_cols: 43,
    num_cols: 45,
    num_real_idx: 51,
    used_pages: 55,
    index_start: 63,
    idx_entry: 12,
    col_header: 25,
    number: 5,
    var_index: 7,
    fixed_offset: 21,
};

/// How a column's value is stored in a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Storage {
    /// No bytes: the value is the column's bit in the null mask.
    Bit,
    /// This many bytes at the column's offset in the fixed area.
    Fixed(usize),
    /// A slice of the variable area.
    Variable,
}

/// Every column type code Jet and ACE define.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ColumnKind {
    /// 0x01: yes/no.
    Bool,
    /// 0x02: unsigned byte.
    Byte,
    /// 0x03: signed 16-bit.
    Int16,
    /// 0x04: signed 32-bit.
    Long,
    /// 0x05: currency, a signed 64-bit count of ten-thousandths.
    Money,
    /// 0x06: IEEE single.
    Single,
    /// 0x07: IEEE double.
    Double,
    /// 0x08: a double of days since 1899-12-30.
    DateTime,
    /// 0x09: short binary.
    Binary,
    /// 0x0A: short text.
    Text,
    /// 0x0B: OLE object, a long value.
    Ole,
    /// 0x0C: memo, a long value.
    Memo,
    /// 0x0F: GUID.
    Guid,
    /// 0x10: fixed-point numeric.
    Numeric,
    /// 0x11: big binary (Jet 4).
    BigBinary,
    /// 0x12: complex column (ACE).
    Complex,
    /// 0x13: signed 64-bit (ACE).
    BigInt,
    /// 0x14: extended date and time (ACE).
    ExtDateTime,
}

impl ColumnKind {
    /// The kind a type code names, or `None` for a code Jet does not define.
    pub(crate) const fn from_code(code: u8) -> Option<Self> {
        match code {
            0x01 => Some(Self::Bool),
            0x02 => Some(Self::Byte),
            0x03 => Some(Self::Int16),
            0x04 => Some(Self::Long),
            0x05 => Some(Self::Money),
            0x06 => Some(Self::Single),
            0x07 => Some(Self::Double),
            0x08 => Some(Self::DateTime),
            0x09 => Some(Self::Binary),
            0x0A => Some(Self::Text),
            0x0B => Some(Self::Ole),
            0x0C => Some(Self::Memo),
            0x0F => Some(Self::Guid),
            0x10 => Some(Self::Numeric),
            0x11 => Some(Self::BigBinary),
            0x12 => Some(Self::Complex),
            0x13 => Some(Self::BigInt),
            0x14 => Some(Self::ExtDateTime),
            _ => None,
        }
    }

    /// The type code of this kind.
    pub(crate) const fn code(self) -> u8 {
        match self {
            Self::Bool => 0x01,
            Self::Byte => 0x02,
            Self::Int16 => 0x03,
            Self::Long => 0x04,
            Self::Money => 0x05,
            Self::Single => 0x06,
            Self::Double => 0x07,
            Self::DateTime => 0x08,
            Self::Binary => 0x09,
            Self::Text => 0x0A,
            Self::Ole => 0x0B,
            Self::Memo => 0x0C,
            Self::Guid => 0x0F,
            Self::Numeric => 0x10,
            Self::BigBinary => 0x11,
            Self::Complex => 0x12,
            Self::BigInt => 0x13,
            Self::ExtDateTime => 0x14,
        }
    }

    /// Where a row keeps this kind.
    pub(crate) const fn storage(self) -> Storage {
        match self {
            Self::Bool => Storage::Bit,
            Self::Byte => Storage::Fixed(1),
            Self::Int16 => Storage::Fixed(2),
            Self::Long | Self::Single | Self::Complex => Storage::Fixed(4),
            Self::Money | Self::Double | Self::DateTime | Self::BigInt => Storage::Fixed(8),
            Self::Guid => Storage::Fixed(16),
            Self::Numeric => Storage::Fixed(17),
            Self::ExtDateTime => Storage::Fixed(42),
            Self::Binary | Self::Text | Self::Ole | Self::Memo | Self::BigBinary => {
                Storage::Variable
            }
        }
    }

    /// Whether `cell` decodes this kind.
    pub(crate) const fn readable(self) -> bool {
        matches!(
            self,
            Self::Bool
                | Self::Byte
                | Self::Int16
                | Self::Long
                | Self::Money
                | Self::Single
                | Self::Double
                | Self::DateTime
                | Self::Text
                | Self::Memo
        )
    }
}

/// One column of a table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Column {
    /// The column name.
    pub(crate) name: String,
    /// The column type.
    pub(crate) kind: ColumnKind,
    /// The column number: its bit in the null mask.
    pub(crate) number: u16,
    /// Which variable-length slot the column takes.
    pub(crate) var_index: u16,
    /// Where the column sits in the row's fixed area.
    pub(crate) fixed_offset: u16,
}

/// A row on a data page, named by its row byte and its three-byte page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RowRef {
    /// The row number on the page.
    pub(crate) row: u8,
    /// The page.
    pub(crate) page: u32,
}

impl RowRef {
    /// The row byte and little-endian three-byte page at `at`.
    pub(crate) fn at(bytes: &[u8], at: usize) -> Option<Self> {
        let &[row, low, middle, high] = bytes.get(at..)?.first_chunk::<4>()?;
        Some(Self {
            row,
            page: u32::from_le_bytes([low, middle, high, 0]),
        })
    }
}

/// What a definition page chain holds that a reader needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TableDef {
    /// The first definition page: the owner every data page names.
    pub(crate) page: u32,
    /// The columns in column-number order.
    pub(crate) columns: Vec<Column>,
    /// Variable-length columns, deleted ones too: a row carries its variable
    /// trailer only when this is above zero (Jackcess `createRow`).
    pub(crate) var_cols: u16,
    /// The row holding the table's owned-pages usage map.
    pub(crate) used_pages: RowRef,
}

/// A column header before its name is known.
struct RawColumn {
    /// The type code.
    code: u8,
    /// The column number.
    number: u16,
    /// The variable-column index.
    var_index: u16,
    /// The fixed-data offset.
    fixed_offset: u16,
}

/// The pages of one definition joined into one buffer, each page charged to
/// the budget: a chain read again and again runs out of it.
fn chain(
    source: &PageSource<'_>,
    first: u32,
    budget: &mut Budget<'_>,
) -> Result<Vec<u8>, AccessError> {
    let mut joined: Vec<u8> = Vec::new();
    let mut next = first;
    for hop in 0..=source.pages() {
        budget.visit(source, next)?;
        let page = source.page(next)?;
        if page.first() != Some(&TDEF_PAGE) || page.get(1) != Some(&0x01) {
            return bad_page(next, "not a table definition page");
        }
        let part = if hop == 0 {
            page.get(..)
        } else {
            page.get(8..)
        };
        let Some(part) = part else {
            return bad_page(next, "a definition page has no body");
        };
        joined.extend_from_slice(part);
        let Some(link) = get_u32_le(&page, 4) else {
            return bad_page(next, "a definition page has no link");
        };
        if link == 0 {
            return Ok(joined);
        }
        next = link;
    }
    bad_page(first, "the definition chain loops")
}

/// One column header from the joined buffer.
fn raw_column(buffer: &[u8], at: usize, layout: &Layout) -> Option<RawColumn> {
    let code = *buffer.get(at)?;
    let number = get_u16_le(buffer, at.saturating_add(layout.number))?;
    let var_index = get_u16_le(buffer, at.saturating_add(layout.var_index))?;
    let fixed_offset = get_u16_le(buffer, at.saturating_add(layout.fixed_offset))?;
    Some(RawColumn {
        code,
        number,
        var_index,
        fixed_offset,
    })
}

/// One column name at `at` and the offset just past it.
fn column_name(
    buffer: &[u8],
    at: usize,
    jet3: bool,
) -> Option<(Result<String, text::TextFault>, usize)> {
    let (len, body) = if jet3 {
        (usize::from(*buffer.get(at)?), at.saturating_add(1))
    } else {
        (usize::from(get_u16_le(buffer, at)?), at.saturating_add(2))
    };
    let end = body.saturating_add(len);
    let bytes = buffer.get(body..end)?;
    let name = if jet3 {
        Ok(text::cp1252(bytes))
    } else {
        text::ucs2(bytes)
    };
    Some((name, end))
}

/// Reads the definition that starts at page `first` of table `table`.
///
/// An unknown column type code is [`AccessError::UnsupportedType`] naming
/// the table and the column.
pub(crate) fn read(
    source: &PageSource<'_>,
    first: u32,
    table: &str,
    budget: &mut Budget<'_>,
) -> Result<TableDef, AccessError> {
    let buffer = chain(source, first, budget)?;
    let jet3 = source.version() == DbVersion::Jet3;
    let layout = if jet3 { &JET3 } else { &JET4 };
    let broken = |why: &'static str| bad_page(first, why);
    let (Some(var_cols), Some(count)) = (
        get_u16_le(&buffer, layout.num_var_cols),
        get_u16_le(&buffer, layout.num_cols).map(usize::from),
    ) else {
        return broken("the definition ends before its column count");
    };
    if count > MAX_COLUMNS {
        return broken("a table with more than 255 columns");
    }
    let indexes = get_u32_le(&buffer, layout.num_real_idx)
        .and_then(|total| usize::try_from(total).ok())
        .and_then(|total| total.checked_mul(layout.idx_entry));
    let Some(headers_at) = indexes.and_then(|bytes| bytes.checked_add(layout.index_start)) else {
        return broken("the index block is past the definition");
    };
    let Some(used_pages) = RowRef::at(&buffer, layout.used_pages) else {
        return broken("the definition ends before its usage map pointer");
    };
    let mut raws = Vec::with_capacity(count);
    for index in 0..count {
        let at = headers_at.saturating_add(index.saturating_mul(layout.col_header));
        let Some(raw) = raw_column(&buffer, at, layout) else {
            return broken("the definition ends inside the column headers");
        };
        raws.push(raw);
    }
    let mut cursor = headers_at.saturating_add(count.saturating_mul(layout.col_header));
    let mut columns = Vec::with_capacity(count);
    for raw in raws {
        let Some((name, after)) = column_name(&buffer, cursor, jet3) else {
            return broken("the definition ends inside the column names");
        };
        let Ok(name) = name else {
            return broken("a column name is not text");
        };
        cursor = after;
        let Some(kind) = ColumnKind::from_code(raw.code) else {
            return crate::legacy::refuse(AccessError::UnsupportedType {
                table: String::from(table),
                column: name,
                tag: raw.code,
            });
        };
        columns.push(Column {
            name,
            kind,
            number: raw.number,
            var_index: raw.var_index,
            fixed_offset: raw.fixed_offset,
        });
    }
    columns.sort_by_key(|column| column.number);
    Ok(TableDef {
        page: first,
        columns,
        var_cols,
        used_pages,
    })
}

#[cfg(test)]
mod tests {
    use super::{ColumnKind, JET4, MAX_COLUMNS, Storage, TableDef, read};
    use crate::legacy::access::header::Header;
    use crate::legacy::access::source::PageSource;
    use crate::legacy::access::testkit::fixture;
    use crate::legacy::access::{AccessError, Budget};
    use crate::legacy::get_u32_le;
    use crate::legacy::limits::Limits;

    /// The bounds the tests run under.
    const BOUNDS: Limits = Limits::new(8_388_608, 100_000, 4096, 8, 8_388_608);

    /// What every test here returns.
    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// `MSysObjects`, parsed from page 2 of a fixture.
    fn catalogue_table(name: &str) -> Result<TableDef, Box<dyn std::error::Error>> {
        let image = fixture(name)?;
        let source = PageSource::new(&image, &Header::parse(&image)?, &BOUNDS)?;
        Ok(read(&source, 2, "MSysObjects", &mut Budget::new(&BOUNDS))?)
    }

    #[test]
    fn msysobjects_names_its_columns_and_types_in_every_fixture() -> TestResult {
        for name in [
            "delTestV1997.mdb",
            "testV1997.mdb",
            "test2V1997.mdb",
            "adox_jet4.mdb",
            "fixedNumericTestV2000.mdb",
            "testUnicodeCompV2003.mdb",
            "testPromotionV2007.accdb",
        ] {
            let def = catalogue_table(name)?;
            let kind_of = |wanted: &str| {
                def.columns
                    .iter()
                    .find(|column| column.name == wanted)
                    .map(|column| column.kind)
            };
            assert_eq!(kind_of("Id"), Some(ColumnKind::Long), "{name}: Id");
            assert_eq!(
                kind_of("ParentId"),
                Some(ColumnKind::Long),
                "{name}: ParentId"
            );
            assert_eq!(kind_of("Name"), Some(ColumnKind::Text), "{name}: Name");
            assert_eq!(kind_of("Type"), Some(ColumnKind::Int16), "{name}: Type");
            assert_eq!(kind_of("Flags"), Some(ColumnKind::Long), "{name}: Flags");
            assert!(
                def.columns.len() <= MAX_COLUMNS && def.columns.len() >= 8,
                "{name}: {} columns",
                def.columns.len()
            );
            assert_eq!(def.page, 2, "{name}: the first definition page");
        }
        Ok(())
    }

    #[test]
    fn every_defined_type_code_round_trips_and_an_undefined_one_is_none() {
        let mut defined = 0_u32;
        for code in 0..=u8::MAX {
            match ColumnKind::from_code(code) {
                Some(kind) => {
                    assert_eq!(kind.code(), code, "code {code:#04x}");
                    defined = defined.saturating_add(1);
                }
                None => assert!(
                    !(0x01..=0x0C).contains(&code) && !(0x0F..=0x14).contains(&code),
                    "code {code:#04x} is defined but unmapped"
                ),
            }
        }
        assert_eq!(defined, 18, "the eighteen type codes Jet and ACE define");
        assert_eq!(
            ColumnKind::Bool.storage(),
            Storage::Bit,
            "bool has no bytes"
        );
        assert_eq!(
            ColumnKind::ExtDateTime.storage(),
            Storage::Fixed(42),
            "extended date"
        );
        assert!(
            !ColumnKind::Guid.readable() && ColumnKind::Money.readable(),
            "readable set"
        );
    }

    #[test]
    fn an_unknown_type_code_is_refused_naming_the_table_and_the_column() -> TestResult {
        let mut image = fixture("adox_jet4.mdb")?;
        let source = PageSource::new(&image, &Header::parse(&image)?, &BOUNDS)?;
        let page = source.page(2)?;
        let indexes = usize::try_from(get_u32_le(&page, JET4.num_real_idx).ok_or("index count")?)?;
        let headers_at = JET4
            .index_start
            .saturating_add(indexes.saturating_mul(JET4.idx_entry));
        let slot = image
            .get_mut(8192_usize.saturating_add(headers_at))
            .ok_or("first column header")?;
        *slot = 0x7F;
        let source = PageSource::new(&image, &Header::parse(&image)?, &BOUNDS)?;
        let refusal = read(&source, 2, "MSysObjects", &mut Budget::new(&BOUNDS));
        assert!(
            matches!(
                refusal,
                Err(AccessError::UnsupportedType { ref table, ref column, tag: 0x7F })
                    if table == "MSysObjects" && !column.is_empty()
            ),
            "got {refusal:?}"
        );
        Ok(())
    }

    #[test]
    fn a_page_that_is_not_a_definition_and_a_loop_are_refused() -> TestResult {
        let image = fixture("adox_jet4.mdb")?;
        let source = PageSource::new(&image, &Header::parse(&image)?, &BOUNDS)?;
        assert!(
            matches!(
                read(&source, 0, "T", &mut Budget::new(&BOUNDS)),
                Err(AccessError::BadPage { page: 0, .. })
            ),
            "page 0 is the header"
        );
        assert!(
            matches!(
                read(&source, 400, "T", &mut Budget::new(&BOUNDS)),
                Err(AccessError::Truncated { .. })
            ),
            "a page past the file"
        );
        let mut looped = image.clone();
        let link = looped.get_mut(8196..8200).ok_or("link")?;
        for (slot, byte) in link.iter_mut().zip(2_u32.to_le_bytes()) {
            *slot = byte;
        }
        let source = PageSource::new(&looped, &Header::parse(&looped)?, &BOUNDS)?;
        assert!(
            matches!(
                read(&source, 2, "T", &mut Budget::new(&BOUNDS)),
                Err(AccessError::BadPage { .. })
            ),
            "page 2 linking to itself must not spin"
        );
        Ok(())
    }
}
