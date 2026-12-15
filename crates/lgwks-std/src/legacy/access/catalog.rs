//! The `MSysObjects` catalogue: which tables a file holds.
//!
//! `MSysObjects` is the table whose definition is page 2. Its rows name every
//! object: `Type` 1 is a local table, `Flags` with 0x8000_0002 set is a
//! system object, and a table's definition page is its `Id` masked to 24 bits
//! (Jackcess `DefaultTableFinder`).

use super::source::PageSource;
use super::tdef::{self, Column};
use super::{AccessError, Budget, CellValue, bad_page, cell, row};

/// The page of the `MSysObjects` definition.
const CATALOGUE_PAGE: u32 = 2;

/// The `Type` of a local table.
const LOCAL_TABLE: i32 = 1;

/// The `Flags` bits of a system object.
const SYSTEM: u32 = 0x8000_0002;

/// The mask that turns an `Id` into its definition page.
const PAGE_MASK: u32 = 0x00FF_FFFF;

/// One user table: its name and the page its definition starts on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    /// The table name.
    pub(crate) name: String,
    /// The first definition page.
    pub(crate) page: u32,
}

/// Whether the name is Access's own: `MSys` and a table such as `MSysCompactError`
/// carry no system flag but belong to the engine.
fn is_system_name(name: &str) -> bool {
    name.get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("MSys"))
}

/// The catalogue column called `wanted`, case-insensitively.
fn column<'def>(columns: &'def [Column], wanted: &str) -> Result<&'def Column, AccessError> {
    match columns
        .iter()
        .find(|column| column.name.eq_ignore_ascii_case(wanted))
    {
        Some(found) => Ok(found),
        None => bad_page(CATALOGUE_PAGE, "the catalogue lacks a column it needs"),
    }
}

/// The user tables of the file, in catalogue order: local tables that are not
/// system objects.
pub(crate) fn user_tables(
    source: &PageSource<'_>,
    budget: &mut Budget<'_>,
) -> Result<Vec<Entry>, AccessError> {
    const NAME: &str = "MSysObjects";
    let def = tdef::read(source, CATALOGUE_PAGE, NAME, budget)?;
    let id = column(&def.columns, "Id")?;
    let name = column(&def.columns, "Name")?;
    let kind = column(&def.columns, "Type")?;
    let flags = column(&def.columns, "Flags")?;
    let jet3 = source.version() == super::DbVersion::Jet3;
    let mut entries = Vec::new();
    row::for_each(source, &def, NAME, budget, |view, budget| {
        let mut read = |wanted: &Column| cell::decode(NAME, wanted, view, jet3, budget);
        let (id, name, kind, flags) = (read(id)?, read(name)?, read(kind)?, read(flags)?);
        if let (
            CellValue::Integer(id),
            CellValue::Text(name),
            CellValue::Integer(kind),
            CellValue::Integer(flags),
        ) = (id, name, kind, flags)
            && kind == LOCAL_TABLE
            && flags.cast_unsigned() & SYSTEM == 0
            && !is_system_name(&name)
        {
            entries.push(Entry {
                name,
                page: id.cast_unsigned() & PAGE_MASK,
            });
        }
        Ok(())
    })?;
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::user_tables;
    use crate::legacy::access::Budget;
    use crate::legacy::access::header::Header;
    use crate::legacy::access::source::PageSource;
    use crate::legacy::access::testkit::fixture;
    use crate::legacy::limits::Limits;

    /// The bounds the tests run under.
    const BOUNDS: Limits = Limits::new(8_388_608, 100_000, 4096, 8, 8_388_608);

    /// What every test here returns.
    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The user table names of one fixture.
    fn names(file: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
        let image = fixture(file)?;
        let source = PageSource::new(&image, &Header::parse(&image)?, &BOUNDS)?;
        let mut budget = Budget::new(&BOUNDS);
        Ok(user_tables(&source, &mut budget)?
            .into_iter()
            .map(|entry| entry.name)
            .collect())
    }

    #[test]
    fn the_catalogue_of_a_real_file_lists_its_user_tables_and_no_system_ones() -> TestResult {
        let listed = names("testV1997.mdb")?;
        for wanted in ["Table1", "Table2", "Table3"] {
            assert!(
                listed.iter().any(|name| name == wanted),
                "{wanted} in {listed:?}"
            );
        }
        assert!(
            listed.iter().all(|name| !name.starts_with("MSys")),
            "no system table in {listed:?}"
        );
        assert_eq!(
            names("adox_jet4.mdb")?,
            Vec::<String>::new(),
            "no user tables"
        );
        Ok(())
    }
}
