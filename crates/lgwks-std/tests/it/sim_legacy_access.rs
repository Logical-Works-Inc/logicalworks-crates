//! Real Jet and ACE files through `AccessDb::open`, and hostile copies of them.
//!
//! The fixtures are Jackcess's own test databases (Apache-2.0; see the NOTICE
//! beside them), read at run time. Expected values come from Jackcess's tests
//! (`DatabaseTest`, `TestUtil.checkTestDBTable1RowABCDEFG`) or from the bytes.
//! One seed draws every cut and flip, a failure names its seed, and the same
//! seed must replay the same trace while distinct seeds diverge.

use std::error::Error;
use std::path::Path;

use crate::seeded_bytes;
use crate::seeded_sweep;

use lgwks_std::legacy::access::{AccessDb, AccessError, CellValue, DbVersion};
use lgwks_std::legacy::limits::Limits;
use lgwks_std::seeded::Seeded;

use seeded_bytes::{below, fold_bytes};
use seeded_sweep::seeded_stream;
use seeded_sweep::{
    SWEEP_SEEDS, assert_distinct_seeds_diverge, assert_same_seed_replays, assert_verdict_replays,
    fold_usize, initial_trace,
};

/// What every test here returns.
type TestResult = Result<(), Box<dyn Error>>;

/// The bounds every open here runs under.
const BOUNDS: Limits = Limits::new(8_388_608, 100_000, 4096, 8, 33_554_432);

/// Every fixture with its engine, page size and page count (file length over
/// page size).
const FIXTURES: [(&str, DbVersion, usize, usize); 7] = [
    ("delTestV1997.mdb", DbVersion::Jet3, 2048, 32),
    ("testV1997.mdb", DbVersion::Jet3, 2048, 58),
    ("test2V1997.mdb", DbVersion::Jet3, 2048, 67),
    ("adox_jet4.mdb", DbVersion::Jet4, 4096, 16),
    ("fixedNumericTestV2000.mdb", DbVersion::Jet4, 4096, 32),
    ("testUnicodeCompV2003.mdb", DbVersion::Jet4, 4096, 72),
    ("testPromotionV2007.accdb", DbVersion::Ace2007, 4096, 78),
];

/// The bytes of one fixture.
fn fixture(name: &str) -> Result<Vec<u8>, Box<dyn Error>> {
    Ok(std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("access")
            .join(name),
    )?)
}

/// One fixture opened under [`BOUNDS`].
fn open(name: &str) -> Result<AccessDb, Box<dyn Error>> {
    Ok(AccessDb::open(&fixture(name)?, &BOUNDS)?)
}

#[test]
fn a_real_jet_header_names_its_version_and_page_size() -> TestResult {
    for (name, version, page_size, pages) in FIXTURES {
        let db = open(name)?;
        assert_eq!(db.version(), version, "{name}: version");
        assert_eq!(db.page_size(), page_size, "{name}: page size");
        assert_eq!(db.page_count(), pages, "{name}: page count");
        assert_eq!(
            db.page_count().saturating_mul(db.page_size()),
            fixture(name)?.len(),
            "{name}: pages cover the file"
        );
        assert_eq!(db.code_page(), 1252, "{name}: code page");
    }
    Ok(())
}

#[test]
fn msysobjects_lists_the_tables_of_a_real_file() -> TestResult {
    let mut listed: Vec<(&str, Vec<String>)> = Vec::new();
    for (name, ..) in FIXTURES {
        listed.push((name, open(name)?.tables()));
    }
    let want = |names: &[&str]| {
        names
            .iter()
            .map(|name| String::from(*name))
            .collect::<Vec<_>>()
    };
    let expected: Vec<(&str, Vec<String>)> = vec![
        ("delTestV1997.mdb", want(&["Table"])),
        (
            "testV1997.mdb",
            want(&["Table1", "Table2", "Table3", "Table4"]),
        ),
        ("test2V1997.mdb", want(&["MSP_PROJECTS"])),
        ("adox_jet4.mdb", want(&[])),
        ("fixedNumericTestV2000.mdb", want(&["test"])),
        ("testUnicodeCompV2003.mdb", want(&["Table"])),
        ("testPromotionV2007.accdb", want(&["jobDB1"])),
    ];
    assert_eq!(listed, expected, "the user tables of every fixture");
    Ok(())
}

#[test]
fn a_real_row_decodes_its_text_long_and_date_cells() -> TestResult {
    let db = open("testV1997.mdb")?;
    let rows = db.rows("Table1")?;
    assert_eq!(rows.len(), 2, "Jackcess's Table1 holds two rows");
    let find = |first: &str| {
        rows.iter()
            .find(|row| row.cells().first() == Some(&CellValue::Text(String::from(first))))
    };
    let (Some(long), Some(short)) = (find("abcdefg"), find("a")) else {
        return Err("both Jackcess rows must read".into());
    };
    let text = |value: &str| CellValue::Text(String::from(value));
    assert_eq!(long.cells().get(1), Some(&text("hijklmnop")), "B");
    assert_eq!(long.cells().get(2), Some(&CellValue::Integer(2)), "C byte");
    assert_eq!(long.cells().get(3), Some(&CellValue::Integer(222)), "D int");
    assert_eq!(
        long.cells().get(4),
        Some(&CellValue::Integer(333_333_333)),
        "E long"
    );
    assert_eq!(
        long.cells().get(5),
        Some(&CellValue::Float(444.555)),
        "F double"
    );
    assert_eq!(
        long.cells().get(6),
        Some(&CellValue::Date {
            days: 27_293,
            millis: 0
        }),
        "G: 1974-09-21 is day 27293 since 1899-12-30"
    );
    assert_eq!(long.cells().get(8), Some(&CellValue::Bool(true)), "I");
    assert_eq!(short.cells().get(1), Some(&text("b")), "B");
    assert_eq!(short.cells().get(4), Some(&CellValue::Integer(0)), "E long");
    assert_eq!(
        short.cells().get(6),
        Some(&CellValue::Date {
            days: 29_932,
            millis: 0
        }),
        "G: 1981-12-12"
    );
    assert_eq!(short.cells().get(8), Some(&CellValue::Bool(false)), "I");
    assert!(
        matches!(
            long.cells().get(7),
            Some(&CellValue::Currency(_) | &CellValue::Null)
        ),
        "H is money: {:?}",
        long.cells().get(7)
    );
    Ok(())
}

#[test]
fn every_fixture_table_answers_rows_or_a_named_type_and_deleted_rows_are_left_out() -> TestResult {
    for (name, ..) in FIXTURES {
        let db = open(name)?;
        for table in db.tables() {
            match db.rows(&table) {
                Ok(_) => {}
                Err(AccessError::UnsupportedType {
                    table: named,
                    column,
                    ..
                }) => {
                    assert_eq!(named, table, "{name}: the refusal names its table");
                    assert!(!column.is_empty(), "{name}: and its column");
                }
                Err(other) => return Err(format!("{name}.{table}: {other}").into()),
            }
        }
    }
    let db = open("delTestV1997.mdb")?;
    let counts: Vec<usize> = db
        .tables()
        .iter()
        .filter_map(|table| db.rows(table).ok().map(<[_]>::len))
        .collect();
    assert_eq!(
        counts,
        vec![2],
        "Jackcess's testReadDeletedRows reads two live rows"
    );
    Ok(())
}

/// Opens `image` and walks every table; the verdict is how far it got.
fn verdict(image: &[u8], limits: &Limits) -> Result<usize, AccessError> {
    let db = AccessDb::open(image, limits)?;
    let mut rows = 0_usize;
    for table in db.tables() {
        match db.rows(&table) {
            Ok(read) => rows = rows.saturating_add(read.len()),
            Err(AccessError::UnsupportedType { .. }) => {}
            Err(other) => return Err(other),
        }
    }
    Ok(rows)
}

/// One seeded hostile copy of a fixture: the label, the image and whether
/// the damage cannot leave a whole-page file.
fn hostile(state: &mut Seeded) -> Result<(String, Vec<u8>, bool), Box<dyn Error>> {
    let (name, _, page_size, _) = *FIXTURES
        .get(below(state, FIXTURES.len()))
        .ok_or("no fixture")?;
    let mut image = fixture(name)?;
    if below(state, 2) == 0 {
        let cut = below(state, image.len());
        image.truncate(cut);
        let ragged = cut.checked_rem(page_size) != Some(0);
        return Ok((format!("{name} cut to {cut}"), image, ragged));
    }
    let flips = below(state, 8).saturating_add(1);
    for _ in 0..flips {
        // Half the flips land in the first pages: header, catalogue, definitions.
        let reach = if below(state, 2) == 0 {
            page_size.saturating_mul(4).min(image.len())
        } else {
            image.len()
        };
        let at = below(state, reach);
        if let Some(byte) = image.get_mut(at) {
            *byte ^= u8::try_from(below(state, 255).saturating_add(1))?;
        }
    }
    Ok((format!("{name} with {flips} flips"), image, false))
}

/// The seeded hostile sweep and its trace.
fn hostile_trace(seed: u64) -> u64 {
    let mut state = seeded_stream(seed);
    let mut trace = initial_trace();
    let tight = Limits::new(8_388_608, 5_000, 4096, 8, 4_194_304);
    for _ in 0..24 {
        let Ok((label, image, must_refuse)) = hostile(&mut state) else {
            continue;
        };
        let got = verdict(&image, &tight);
        if must_refuse {
            assert!(
                got.is_err(),
                "seed {seed}: {label} must be refused, read {got:?}"
            );
        }
        assert_verdict_replays(seed, &label, || verdict(&image, &tight));
        fold_bytes(&mut trace, label.as_bytes());
        match got {
            Ok(rows) => {
                assert!(
                    rows <= 5_000,
                    "seed {seed}: {label} read {rows} rows past the record ceiling"
                );
                fold_usize(&mut trace, rows);
            }
            Err(refusal) => fold_bytes(&mut trace, refusal.to_string().as_bytes()),
        }
    }
    trace
}

#[test]
fn sim_seeded_cuts_and_flips_of_real_files_never_panic_and_stay_inside_the_limits() {
    for seed in SWEEP_SEEDS {
        assert_ne!(
            hostile_trace(seed),
            initial_trace(),
            "seed {seed}: the sweep folded nothing"
        );
    }
}

#[test]
fn sim_the_same_seed_replays_to_the_same_access_trace() {
    for seed in SWEEP_SEEDS {
        assert_same_seed_replays(hostile_trace, seed);
    }
}

#[test]
fn sim_distinct_access_seeds_diverge_in_their_trace() {
    assert_distinct_seeds_diverge(hostile_trace, SWEEP_SEEDS[0], SWEEP_SEEDS[1]);
}

#[test]
fn sim_every_ceiling_binds_on_a_real_file() -> TestResult {
    let image = fixture("testPromotionV2007.accdb")?;
    let len = image.len();
    let cases = [
        (
            "bytes",
            Limits::new(len.saturating_sub(1), 100_000, 4096, 8, 33_554_432),
        ),
        ("pages", Limits::new(len, 100_000, 77, 8, 33_554_432)),
        ("records", Limits::new(len, 1, 4096, 8, 33_554_432)),
        ("output", Limits::new(len, 100_000, 4096, 8, 16)),
    ];
    for (which, limits) in cases {
        assert!(
            matches!(AccessDb::open(&image, &limits), Err(AccessError::Limit(_))),
            "the {which} ceiling must refuse the open"
        );
    }
    Ok(())
}

#[test]
fn sim_a_header_alone_and_an_empty_file_are_refused() -> TestResult {
    let image = fixture("testV1997.mdb")?;
    let page_zero = image.get(..2048).ok_or("page zero")?;
    assert!(
        matches!(
            AccessDb::open(page_zero, &BOUNDS),
            Err(AccessError::Truncated { .. } | AccessError::BadPage { .. })
        ),
        "a header with no catalogue"
    );
    assert_eq!(
        AccessDb::open(&[], &BOUNDS).err(),
        Some(AccessError::Truncated {
            offset: 0,
            need: 0x98
        }),
        "an empty file"
    );
    Ok(())
}
