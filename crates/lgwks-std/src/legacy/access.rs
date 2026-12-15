//! `access` reads Jet (`.mdb`) and ACE (`.accdb`) databases as Microsoft
//! lays them out.
//!
//! The reader follows the on-disk format as Jackcess and mdbtools document
//! it: the masked page-0 header (`header`), RC4 page decryption (`source`),
//! table definition pages (`tdef`), usage maps (`usage`), data pages and
//! their row-offset tables (`data`), row cracking with the Jet 3 jump table
//! (`row`), cell decoding (`cell`, `text`) and the `MSysObjects` catalogue
//! (`catalog`). Text, byte, integer, long, boolean, floating point, money,
//! date and inline memo columns decode; other column types, and memo values
//! kept on long-value pages, are typed errors naming the table and column.
//! An ACE file with a database key is refused as
//! [`AccessError::Encrypted`](crate::legacy::access::AccessError::Encrypted).

/// The `MSysObjects` catalogue: which tables a file holds.
mod catalog;
/// Cells: one column of one row, decoded.
mod cell;
/// Data pages: the row-offset table, deleted rows and overflow pointers.
mod data;
/// The page-0 header: magic, version, code page and key.
mod header;
/// RC4, the cipher behind the header mask and encrypted pages.
mod rc4;
/// Rows: fixed area, variable offsets, jump table and null mask.
mod row;
/// The page source: bounds-checked, decrypting page reads.
mod source;
/// Table definition pages: columns, types and the owned-pages pointer.
mod tdef;
/// Text: code page 1252, UCS-2 and Jet 4 Unicode compression.
mod text;
/// Usage maps: which pages a table owns.
mod usage;

#[cfg(test)]
mod testkit;

#[cfg(test)]
mod tests;

use std::fmt;

use super::decimal::Decimal;
use super::limits::{LimitError, Limits};
use header::Header;
use source::PageSource;

/// The database engine a file declares in its header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DbVersion {
    /// Jet 3 (Access 97): 2048-byte pages, `.mdb`.
    Jet3,
    /// Jet 4 (Access 2000 to 2003): 4096-byte pages, `.mdb`.
    Jet4,
    /// ACE 2007: 4096-byte pages, `.accdb`.
    Ace2007,
    /// ACE 2010: 4096-byte pages, `.accdb`.
    Ace2010,
    /// ACE 2016: 4096-byte pages, `.accdb`.
    Ace2016,
    /// ACE 2019: 4096-byte pages, `.accdb`.
    Ace2019,
}

impl DbVersion {
    /// Bytes of one page.
    pub(crate) const fn page_size(self) -> usize {
        match self {
            Self::Jet3 => 2048,
            Self::Jet4 | Self::Ace2007 | Self::Ace2010 | Self::Ace2016 | Self::Ace2019 => 4096,
        }
    }

    /// Whether the file is `.accdb`.
    pub(crate) const fn is_ace(self) -> bool {
        !matches!(self, Self::Jet3 | Self::Jet4)
    }
}

/// One decoded cell.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum CellValue {
    /// A yes/no column.
    Bool(bool),
    /// A byte, 16-bit or 32-bit integer column.
    Integer(i32),
    /// A single or double precision column.
    Float(f64),
    /// A currency column as an exact decimal of scale 4.
    Currency(Decimal),
    /// A date column: whole days since 1899-12-30 and the milliseconds into
    /// the day. A date before that epoch has a negative day count and counts
    /// its time forward from midnight.
    Date {
        /// Days since 1899-12-30.
        days: i32,
        /// Milliseconds into the day, below 86,400,000.
        millis: u32,
    },
    /// A text column.
    Text(String),
    /// A memo column whose text is stored in the row.
    Memo(String),
    /// A column with no value.
    Null,
}

/// One decoded row: one cell per column, in column order.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Row {
    /// The cells in column order.
    cells: Vec<CellValue>,
}

impl Row {
    /// The cells in column order.
    #[must_use]
    pub fn cells(&self) -> &[CellValue] {
        &self.cells
    }
}

/// Why a database image could not be opened or read.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AccessError {
    /// The file does not start `00 01 00 00` and `Standard Jet DB` or
    /// `Standard ACE DB`.
    BadMagic,
    /// A version byte outside 0, 1, 2, 3, 5 and 6.
    UnknownVersion {
        /// The observed version byte.
        version: u8,
    },
    /// The input ends before the structure does.
    Truncated {
        /// Bytes the input holds.
        offset: usize,
        /// Bytes the structure needed.
        need: usize,
    },
    /// A page or structure breaks the layout.
    BadPage {
        /// The page number the structure sits on.
        page: u32,
        /// What broke.
        why: &'static str,
    },
    /// No table carries the name.
    TableMissing {
        /// The requested table.
        table: String,
    },
    /// A column type this reader does not decode: an unknown code, or a
    /// known type a later release reads.
    UnsupportedType {
        /// The table holding the column.
        table: String,
        /// The column name.
        column: String,
        /// The type code the column declares.
        tag: u8,
    },
    /// A Jet 3 file whose text is stored in a code page other than 1252.
    UnsupportedCodePage {
        /// The code page the header names.
        code_page: u16,
    },
    /// An ACE file with a database key.
    Encrypted,
    /// A value outside what its column stores.
    ValueMismatch {
        /// The table holding the column.
        table: String,
        /// The column name.
        column: String,
        /// What did not hold.
        why: &'static str,
    },
    /// The input or output passed a [`Limits`] ceiling.
    Limit(LimitError),
}

impl fmt::Display for AccessError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::BadMagic => formatter.write_str("database magic mismatch"),
            Self::UnknownVersion { version } => {
                write!(
                    formatter,
                    "database version byte {version:#04x} is not Jet or ACE"
                )
            }
            Self::Truncated { offset, need } => {
                write!(formatter, "database ends at {offset} short of {need} bytes")
            }
            Self::BadPage { page, why } => {
                write!(formatter, "database page {page} is broken: {why}")
            }
            Self::TableMissing { ref table } => {
                write!(formatter, "database holds no table {table:?}")
            }
            Self::UnsupportedType {
                ref table,
                ref column,
                tag,
            } => write!(
                formatter,
                "table {table:?} column {column:?} has type {tag:#04x}, which this reader does not decode"
            ),
            Self::UnsupportedCodePage { code_page } => {
                write!(
                    formatter,
                    "database text is in code page {code_page}, not 1252"
                )
            }
            Self::Encrypted => formatter.write_str("database is encrypted"),
            Self::ValueMismatch {
                ref table,
                ref column,
                why,
            } => write!(
                formatter,
                "table {table:?} column {column:?} value refused: {why}"
            ),
            Self::Limit(ref cause) => {
                write!(formatter, "database limits refused the input: {cause}")
            }
        }
    }
}

crate::legacy::limits::limit_carrying_error!(AccessError);

/// Refuses with a truncation: the input held `offset` bytes and the
/// structure needed `need`.
pub(crate) fn truncated<T>(offset: usize, need: usize) -> Result<T, AccessError> {
    crate::legacy::refuse(AccessError::Truncated { offset, need })
}

/// Refuses with a broken structure on `page`.
pub(crate) fn bad_page<T>(page: u32, why: &'static str) -> Result<T, AccessError> {
    crate::legacy::refuse(AccessError::BadPage { page, why })
}

/// Refuses with a value its column cannot hold.
pub(crate) fn mismatch<T>(table: &str, column: &str, why: &'static str) -> Result<T, AccessError> {
    crate::legacy::refuse(AccessError::ValueMismatch {
        table: String::from(table),
        column: String::from(column),
        why,
    })
}

/// Page visits one open may make for each page the file holds. Every page
/// belongs to one structure and is walked once, but a table's usage-map row and
/// a definition chain are read per table, so the allowance is a multiple. A
/// catalogue whose rows alias one chain or one map runs out of it.
///
/// Measured on the seven Jackcess fixtures, an open makes 0.07 to 0.21 visits
/// per page (at most 12 visits over 58 pages, in `testV1997.mdb`). The
/// ceiling keeps at least twice that, with a floor of four.
const VISITS_PER_PAGE: usize = 4;

/// What one open may decode: rows are counted against the record ceiling,
/// every decoded cell and text byte against the output ceiling, and every
/// definition, usage-map and data page walked against [`VISITS_PER_PAGE`], so
/// a hostile file cannot grow the heap or the work past [`Limits`].
#[derive(Debug)]
pub(crate) struct Budget<'lim> {
    /// The ceilings.
    limits: &'lim Limits,
    /// Rows read so far.
    rows: usize,
    /// Output bytes decoded so far.
    output: usize,
    /// Definition, usage-map and data pages walked so far.
    visits: usize,
}

impl<'lim> Budget<'lim> {
    /// A fresh budget under `limits`.
    pub(crate) const fn new(limits: &'lim Limits) -> Self {
        Self {
            limits,
            rows: 0,
            output: 0,
            visits: 0,
        }
    }

    /// Counts one row against the record ceiling.
    pub(crate) fn row(&mut self) -> Result<(), AccessError> {
        self.rows = self.rows.saturating_add(1);
        Ok(self.limits.check_records(self.rows)?)
    }

    /// Counts page `page` walked against the allowance for `source`'s file.
    ///
    /// The allowance is no ceiling a flag raises, so past it the file is
    /// malformed, never a bound the caller could lift.
    pub(crate) fn visit(&mut self, source: &PageSource<'_>, page: u32) -> Result<(), AccessError> {
        self.visits = self.visits.saturating_add(1);
        if self.visits > source.pages().saturating_mul(VISITS_PER_PAGE) {
            return bad_page(
                page,
                "the file re-reads its structures past its page-visit allowance",
            );
        }
        Ok(())
    }

    /// Pages walked so far.
    #[cfg(test)]
    pub(crate) const fn visits(&self) -> usize {
        self.visits
    }

    /// Counts `bytes` of decoded output against the output ceiling.
    pub(crate) fn output(&mut self, bytes: usize) -> Result<(), AccessError> {
        self.output = self.output.saturating_add(bytes);
        Ok(self.limits.check_decompressed(self.output)?)
    }
}

/// How a table's rows came out.
#[derive(Debug, Clone, PartialEq)]
enum TableRows {
    /// Every row, decoded.
    Read(Vec<Row>),
    /// A column type or memo storage this reader does not decode.
    Unreadable(AccessError),
}

/// One table: its catalogue name and its rows.
#[derive(Debug, Clone, PartialEq)]
struct Table {
    /// The table name.
    name: String,
    /// The decoded rows, or why they were not decoded.
    rows: TableRows,
}

/// An opened database: its header facts, the user tables and their rows.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct AccessDb {
    /// What page 0 declares.
    header: Header,
    /// Pages the file holds.
    pages: usize,
    /// The user tables in catalogue order.
    tables: Vec<Table>,
}

/// Reads one table's rows: its definition, the pages it owns and every live
/// row on them.
fn read_table(
    source: &PageSource<'_>,
    name: &str,
    page: u32,
    budget: &mut Budget<'_>,
) -> Result<Vec<Row>, AccessError> {
    let def = tdef::read(source, page, name, budget)?;
    if let Some(column) = def.columns.iter().find(|column| !column.kind.readable()) {
        return crate::legacy::refuse(AccessError::UnsupportedType {
            table: String::from(name),
            column: column.name.clone(),
            tag: column.kind.code(),
        });
    }
    let jet3 = source.version() == DbVersion::Jet3;
    let mut rows = Vec::new();
    row::for_each(source, &def, name, budget, |view, budget| {
        let mut cells = Vec::with_capacity(def.columns.len());
        for column in &def.columns {
            cells.push(cell::decode(name, column, view, jet3, budget)?);
        }
        rows.push(Row { cells });
        Ok(())
    })?;
    Ok(rows)
}

/// Reads every catalogue entry's table. A table the reader cannot decode is
/// kept unreadable, so one such table never refuses the file; any other fault
/// does.
fn read_tables(
    source: &PageSource<'_>,
    entries: Vec<catalog::Entry>,
    budget: &mut Budget<'_>,
) -> Result<Vec<Table>, AccessError> {
    let mut tables = Vec::with_capacity(entries.len());
    for entry in entries {
        let rows = match read_table(source, &entry.name, entry.page, budget) {
            Ok(rows) => TableRows::Read(rows),
            Err(refusal @ AccessError::UnsupportedType { .. }) => TableRows::Unreadable(refusal),
            Err(other) => return crate::legacy::refuse(other),
        };
        tables.push(Table {
            name: entry.name,
            rows,
        });
    }
    Ok(tables)
}

impl AccessDb {
    /// Opens a database image and reads every user table.
    ///
    /// A table with a column type this reader does not decode, or a memo on
    /// long-value pages, opens, and answers [`AccessError::UnsupportedType`]
    /// from [`AccessDb::rows`]; every other fault refuses the whole file.
    ///
    /// # Errors
    ///
    /// [`AccessError`] for a bad magic, version, truncation, broken page, an
    /// ACE file with a key, or a Jet 3 code page other than 1252, and
    /// [`AccessError::Limit`] past a ceiling.
    pub fn open(bytes: &[u8], limits: &Limits) -> Result<Self, AccessError> {
        limits.check_bytes(bytes.len())?;
        let header = Header::parse(bytes)?;
        let source = PageSource::new(bytes, &header, limits)?;
        let mut budget = Budget::new(limits);
        let entries = catalog::user_tables(&source, &mut budget)?;
        let tables = read_tables(&source, entries, &mut budget)?;
        Ok(Self {
            header,
            pages: source.pages(),
            tables,
        })
    }

    /// The engine the header declares.
    #[must_use]
    pub const fn version(&self) -> DbVersion {
        self.header.version
    }

    /// Bytes of one page: 2048 on Jet 3, 4096 otherwise.
    ///
    /// # Examples
    ///
    /// ```
    /// # use lgwks_std::legacy::access::AccessDb;
    /// # use lgwks_std::legacy::limits::Limits;
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
    /// #     .join("tests/fixtures/access/testV1997.mdb");
    /// let db = AccessDb::open(&std::fs::read(path)?, &Limits::default())?;
    /// assert_eq!(db.page_size(), 2048);
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub const fn page_size(&self) -> usize {
        self.header.version.page_size()
    }

    /// The image's length over its page size: always a whole number of pages.
    ///
    /// # Examples
    ///
    /// ```
    /// # use lgwks_std::legacy::access::AccessDb;
    /// # use lgwks_std::legacy::limits::Limits;
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
    /// #     .join("tests/fixtures/access/testV1997.mdb");
    /// let db = AccessDb::open(&std::fs::read(path)?, &Limits::default())?;
    /// assert_eq!(db.page_count(), 58);
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub const fn page_count(&self) -> usize {
        self.pages
    }

    /// The Windows code page the header names: 1252 when it names none.
    ///
    /// # Examples
    ///
    /// ```
    /// # use lgwks_std::legacy::access::AccessDb;
    /// # use lgwks_std::legacy::limits::Limits;
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
    /// #     .join("tests/fixtures/access/testV1997.mdb");
    /// let db = AccessDb::open(&std::fs::read(path)?, &Limits::default())?;
    /// assert_eq!(db.code_page(), 1252);
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub const fn code_page(&self) -> u16 {
        self.header.code_page
    }

    /// The user table names in catalogue order: local tables that are not
    /// system objects.
    #[must_use]
    pub fn tables(&self) -> Vec<String> {
        self.tables.iter().map(|table| table.name.clone()).collect()
    }

    /// The rows of one table in file order.
    ///
    /// # Errors
    ///
    /// [`AccessError::TableMissing`] for an unknown table, and
    /// [`AccessError::UnsupportedType`] when the table has a column or a memo
    /// value this reader does not decode.
    pub fn rows(&self, table: &str) -> Result<&[Row], AccessError> {
        let Some(found) = self.tables.iter().find(|entry| entry.name == table) else {
            return crate::legacy::refuse(AccessError::TableMissing {
                table: String::from(table),
            });
        };
        match found.rows {
            TableRows::Read(ref rows) => Ok(rows),
            TableRows::Unreadable(ref refusal) => crate::legacy::refuse(refusal.clone()),
        }
    }
}
