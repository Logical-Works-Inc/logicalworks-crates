//! Whole-table reads over small synthetic Jet 4 images: tables the Jackcess
//! fixtures do not hold, and hostile layouts only a built image can show.

use super::catalog::{Entry, user_tables};
use super::header::Header;
use super::source::PageSource;
use super::testkit::{ColSpec, data_page, fixture, put_page, tdef_page};
use super::{
    AccessError, Budget, CellValue, Row, TableRows, VISITS_PER_PAGE, read_table, read_tables,
};
use crate::legacy::decimal::Decimal;
use crate::legacy::limits::Limits;

/// The bounds the tests run under.
const BOUNDS: Limits = Limits::new(8_388_608, 100_000, 4096, 8, 8_388_608);

/// What every test here returns.
type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What reading a table answers.
type Rows = Result<Vec<Row>, AccessError>;

/// A page of a synthetic image and where it goes.
type Placed = (usize, Vec<u8>);

/// The round and the refusal of the first read that was refused.
type Stopped = Option<(u32, AccessError)>;

/// The 16-page `adox_jet4.mdb` with `pages` laid over it at their numbers.
fn image_with(pages: &[Placed]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut image = fixture("adox_jet4.mdb")?;
    for &(number, ref page) in pages {
        image = put_page(&image, number, page)?;
    }
    Ok(image)
}

/// An inline usage map row that marks the one page `page`.
fn marks(page: u8) -> Vec<u8> {
    vec![0, page, 0, 0, 0, 1]
}

/// A column with no variable slot and no fixed offset.
fn column(name: &str, code: u8, number: u16) -> ColSpec<'_> {
    ColSpec {
        name,
        code,
        number,
        var_index: 0,
        fixed_offset: 0,
    }
}

/// A table whose definition is page `base`, its usage map row page `base + 1`
/// and its one data page `base + 2`.
fn table_pages(
    base: u8,
    var_cols: u16,
    cols: &[ColSpec<'_>],
    rows: &[(u16, Vec<u8>)],
) -> Result<Vec<Placed>, Box<dyn std::error::Error>> {
    let (map, data) = (base.saturating_add(1), base.saturating_add(2));
    let owner = u32::from(base);
    Ok(vec![
        (
            usize::from(base),
            tdef_page(0, var_cols, (0, u32::from(map)), cols)?,
        ),
        (
            usize::from(map),
            data_page(4096, owner, false, &[(0, marks(data))])?,
        ),
        (usize::from(data), data_page(4096, owner, false, rows)?),
    ])
}

/// The table at definition page 8 of `image`, read under a fresh budget.
fn read_eight(image: &[u8]) -> Result<Rows, Box<dyn std::error::Error>> {
    let source = PageSource::new(image, &Header::parse(image)?, &BOUNDS)?;
    Ok(read_table(&source, "t", 8, &mut Budget::new(&BOUNDS)))
}

/// Reads the table at page 8 up to fifty times under one budget, as fifty
/// catalogue rows naming it would, and answers the first refusal.
fn until_refused(image: &[u8]) -> Result<Stopped, Box<dyn std::error::Error>> {
    let source = PageSource::new(image, &Header::parse(image)?, &BOUNDS)?;
    let mut budget = Budget::new(&BOUNDS);
    for round in 0..50_u32 {
        if let Err(refusal) = read_table(&source, "t", 8, &mut budget) {
            return Ok(Some((round, refusal)));
        }
    }
    Ok(None)
}

/// A fixed-only row: `[cols u16][id long][amount money][mask]`.
fn fixed_row(id: i32, amount: [u8; 8], mask: u8) -> Vec<u8> {
    let mut row = vec![3, 0];
    row.extend_from_slice(&id.to_le_bytes());
    row.extend_from_slice(&amount);
    row.push(mask);
    row
}

/// Columns `id` (long), `amount` (money) and `flag` (yes/no), all fixed.
fn fixed_columns() -> [ColSpec<'static>; 3] {
    [
        column("id", 4, 0),
        ColSpec {
            fixed_offset: 4,
            ..column("amount", 5, 1)
        },
        column("flag", 1, 2),
    ]
}

/// The fixed-only table's two rows.
fn fixed_rows() -> Vec<(u16, Vec<u8>)> {
    vec![
        (0, fixed_row(7, 12_345_i64.to_le_bytes(), 0b111)),
        (0, fixed_row(8, [0; 8], 0b001)),
    ]
}

/// A one-column memo table's row whose value sits on long-value pages.
fn long_memo_row() -> Vec<u8> {
    let mut row = vec![1, 0];
    row.extend_from_slice(&[5, 0, 0, 0x40, 0, 0, 0, 0, 0, 0, 0, 0]);
    row.extend_from_slice(&[14, 0, 2, 0, 1, 0, 1]);
    row
}

/// A catalogue entry.
fn entry(name: &str, page: u32) -> Entry {
    Entry {
        name: String::from(name),
        page,
    }
}

#[test]
fn a_table_with_no_variable_columns_has_no_variable_trailer_in_its_rows() -> TestResult {
    let image = image_with(&table_pages(8, 0, &fixed_columns(), &fixed_rows())?)?;
    let rows = read_eight(&image)??;
    let cells: Vec<&[CellValue]> = rows.iter().map(Row::cells).collect();
    assert_eq!(
        cells,
        vec![
            &[
                CellValue::Integer(7),
                CellValue::Currency(Decimal::new(12_345, 4)),
                CellValue::Bool(true)
            ][..],
            &[
                CellValue::Integer(8),
                CellValue::Null,
                CellValue::Bool(false)
            ][..],
        ],
        "both rows decode, the null money stays null"
    );
    Ok(())
}

/// The table at page 8 read once: its rows and the page visits it cost.
fn read_eight_counted(image: &[u8]) -> Result<(Rows, usize), Box<dyn std::error::Error>> {
    let source = PageSource::new(image, &Header::parse(image)?, &BOUNDS)?;
    let mut budget = Budget::new(&BOUNDS);
    let rows = read_table(&source, "t", 8, &mut budget);
    Ok((rows, budget.visits()))
}

/// Mdbtools `mdb_read_next_dpg` reads on past a mapped page that is not a
/// data page of the table, and Jackcess counts no rows on a page that is not
/// a data page. The map here marks the definition page, the data page, the
/// data page of table 99 and a page of zeros.
#[test]
fn a_usage_map_that_lists_the_definition_page_and_a_foreign_page_still_reads_every_row()
-> TestResult {
    let mut pages = table_pages(8, 0, &fixed_columns(), &fixed_rows())?;
    let plain = image_with(&pages)?;
    let (plain_rows, plain_visits) = read_eight_counted(&plain)?;
    let map = vec![0, 8, 0, 0, 0, 0b0001_1101];
    pages.push((9, data_page(4096, 8, false, &[(0, map)])?));
    let foreign = fixed_row(99, [0; 8], 0b111);
    pages.push((11, data_page(4096, 99, false, &[(0, foreign)])?));
    pages.push((12, vec![0; 4096]));
    let (rows, visits) = read_eight_counted(&image_with(&pages)?)?;
    assert_eq!(
        rows.as_ref().map(Vec::len),
        Ok(2),
        "both rows of the table read: {rows:?}"
    );
    assert_eq!(rows, plain_rows, "the same rows as the map of one page");
    assert_eq!(
        visits,
        plain_visits.saturating_add(3),
        "a skipped page is still a charged visit"
    );
    Ok(())
}

#[test]
fn a_memo_on_long_value_pages_makes_its_table_unreadable_not_the_file() -> TestResult {
    let memo = [column("note", 0x0C, 0)];
    let mut pages = table_pages(8, 1, &memo, &[(0, long_memo_row())])?;
    let alone = image_with(&pages)?;
    assert!(
        matches!(
            read_eight(&alone)?,
            Err(AccessError::UnsupportedType { tag: 0x0C, .. })
        ),
        "an unsupported type naming the memo column"
    );
    pages.extend(table_pages(11, 0, &fixed_columns(), &fixed_rows())?);
    let image = image_with(&pages)?;
    let source = PageSource::new(&image, &Header::parse(&image)?, &BOUNDS)?;
    let entries = vec![entry("memos", 8), entry("fixed", 11)];
    let tables = read_tables(&source, entries, &mut Budget::new(&BOUNDS))?;
    assert!(
        matches!(
            tables.first().map(|table| table.rows.clone()),
            Some(TableRows::Unreadable(AccessError::UnsupportedType {
                tag: 0x0C,
                ..
            }))
        ),
        "the memo table is unreadable"
    );
    assert!(
        matches!(
            tables.get(1).map(|table| table.rows.clone()),
            Some(TableRows::Read(ref rows)) if rows.len() == 2
        ),
        "its neighbour reads both rows"
    );
    Ok(())
}

#[test]
fn many_reads_of_one_long_definition_chain_are_refused_on_the_page_ceiling() -> TestResult {
    let mut pages = vec![(8, tdef_page(9, 0, (0, 14), &[column("id", 4, 0)])?)];
    for next in 9..13_u32 {
        pages.push((
            usize::try_from(next)?,
            tdef_page(next.saturating_add(1), 0, (0, 0), &[])?,
        ));
    }
    pages.push((13, tdef_page(0, 0, (0, 0), &[])?));
    pages.push((14, data_page(4096, 8, false, &[(0, marks(15))])?));
    pages.push((
        15,
        data_page(4096, 8, false, &[(0, vec![1, 0, 0, 0, 0, 0, 1])])?,
    ));
    let stopped = until_refused(&image_with(&pages)?)?;
    assert!(
        matches!(
            stopped,
            Some((1.., AccessError::BadPage { why, .. })) if why.contains("re-reads")
        ),
        "a six-page chain read fifty times: {stopped:?}"
    );
    Ok(())
}

#[test]
fn a_usage_map_of_many_empty_pages_read_again_and_again_is_refused_on_the_page_ceiling()
-> TestResult {
    let mut pages = vec![
        (8, tdef_page(0, 0, (0, 9), &[column("id", 4, 0)])?),
        (
            9,
            data_page(4096, 8, false, &[(0, vec![0, 10, 0, 0, 0, 0b0011_1111])])?,
        ),
    ];
    for empty in 10..16_usize {
        pages.push((empty, data_page(4096, 8, false, &[])?));
    }
    let stopped = until_refused(&image_with(&pages)?)?;
    assert!(
        matches!(
            stopped,
            Some((1.., AccessError::BadPage { why, .. })) if why.contains("re-reads")
        ),
        "six empty data pages walked fifty times: {stopped:?}"
    );
    Ok(())
}

/// Every Jackcess fixture the reader is tested on.
const FIXTURES: [&str; 7] = [
    "delTestV1997.mdb",
    "testV1997.mdb",
    "test2V1997.mdb",
    "adox_jet4.mdb",
    "fixedNumericTestV2000.mdb",
    "testUnicodeCompV2003.mdb",
    "testPromotionV2007.accdb",
];

#[test]
fn every_fixture_opens_inside_half_the_page_visit_ceiling() -> TestResult {
    let mut measured: Vec<(&str, usize, usize)> = Vec::new();
    for name in FIXTURES {
        let image = fixture(name)?;
        let source = PageSource::new(&image, &Header::parse(&image)?, &BOUNDS)?;
        let mut budget = Budget::new(&BOUNDS);
        let entries = user_tables(&source, &mut budget)?;
        read_tables(&source, entries, &mut budget)?;
        measured.push((name, budget.visits(), source.pages()));
    }
    assert_eq!(
        measured,
        vec![
            ("delTestV1997.mdb", 6, 32),
            ("testV1997.mdb", 12, 58),
            ("test2V1997.mdb", 5, 67),
            ("adox_jet4.mdb", 3, 16),
            ("fixedNumericTestV2000.mdb", 4, 32),
            ("testUnicodeCompV2003.mdb", 6, 72),
            ("testPromotionV2007.accdb", 5, 78),
        ],
        "visits and pages per fixture"
    );
    for (name, visits, pages) in measured {
        assert!(
            visits.saturating_mul(2) <= pages.saturating_mul(VISITS_PER_PAGE),
            "{name}: {visits} visits over {pages} pages is past half the ceiling"
        );
    }
    Ok(())
}
