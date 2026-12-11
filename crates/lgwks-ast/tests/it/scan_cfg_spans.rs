//! `scan::test_only_spans`: the estate's one answer to "which bytes and lines of
//! this file exist only in test builds" (#1100), read from the caller's own
//! checked parse.
//!
//! The verdicts are the Rust Reference's ("Conditional compilation"): an item is
//! test code under `#[test]`, or a `#[cfg(..)]` no build without `test`
//! satisfies, a trailing comma included (`cfg ( ConfigurationPredicate ,? )`).
//! An inner `#![cfg(test)]` gates the file at its top and its module inside one.

#![cfg(feature = "scan")]

use std::error::Error;
use std::ops::{Range, RangeInclusive};

use lgwks_ast::scan::test_only_spans;
use lgwks_ast::{Language, try_parse};

type TestResult = Result<(), Box<dyn Error>>;

/// One test-only item as bytes and lines.
type Span = (Range<usize>, RangeInclusive<usize>);

/// The (bytes, lines) of every test-only item of `source`.
fn spans(source: &str) -> Result<Vec<Span>, Box<dyn Error>> {
    let parsed = try_parse(source, Language::Rust)?;
    Ok(test_only_spans(&parsed)
        .iter()
        .map(|span| (span.bytes(), span.lines()))
        .collect())
}

/// The lines of every test-only item of `source`.
fn lines(source: &str) -> Result<Vec<RangeInclusive<usize>>, Box<dyn Error>> {
    Ok(spans(source)?.into_iter().map(|span| span.1).collect())
}

/// Whether a module under `attribute` is read as shipped.
fn ships(attribute: &str) -> Result<bool, Box<dyn Error>> {
    Ok(lines(&format!("{attribute}\nmod helpers {{}}\n"))?.is_empty())
}

/// The Reference allows one trailing comma after the predicate, so
/// `#[cfg(test,)]` is `#[cfg(test)]`. The owner once read it as shipped while the
/// layer scan's copy read it as test code.
#[test]
fn scan_cfg_spans_a_trailing_comma_cfg_is_test_only() -> TestResult {
    for attribute in [
        "#[cfg(test,)]",
        "#[cfg(all(test, unix),)]",
        "#[cfg( test , )]",
    ] {
        let source = format!("fn shipped() {{}}\n{attribute}\nmod tests {{\n    fn t() {{}}\n}}\n");
        assert_eq!(lines(&source)?, vec![2..=5], "{attribute}");
    }
    assert!(ships("#[cfg(test,,)]")?, "two commas are not a predicate");
    Ok(())
}

/// A span runs from the item's first attribute to its end, bytes and lines,
/// and the code beside it on a line stays outside it.
#[test]
fn scan_cfg_spans_cover_the_item_and_its_attributes_only() -> TestResult {
    let source = "use a::B; #[cfg(test)] mod t { fn x() {} } use c::D;\n";
    let found = spans(source)?;
    let start = source.find("#[cfg").ok_or("no attribute")?;
    let end = source.find("} use").ok_or("no close")?.saturating_add(1);
    assert_eq!(found, vec![(start..end, 1..=1)]);
    let run = "#[allow(dead_code)]\n#[cfg(test)]\n/// helper\nfn helper() {}\nfn shipped() {}\n";
    assert_eq!(
        lines(run)?,
        vec![1..=4],
        "the whole attribute run is the item's"
    );
    Ok(())
}

/// Every item kind, nested items, `#[test]` and the harness macros; a module that
/// compiles outside tests is read, and so is what it holds.
#[test]
fn scan_cfg_spans_name_test_items_of_every_kind_and_depth() -> TestResult {
    let source = "\
#[cfg(test)]
use crate::x::Y;
#[cfg(all(test, feature = \"s\"))]
impl Thing {}
mod shipped {
    #[test]
    fn check() {}
    fn real() {}
}
#[cfg(any(test, unix))]
mod either {
    #[cfg(test)]
    const C: u8 = 1;
}
#[cfg(not(test))]
fn shipped_too() {}
";
    assert_eq!(lines(source)?, vec![1..=2, 3..=4, 6..=7, 12..=13]);
    Ok(())
}

/// `#![cfg(test)]` at the top gates every line; inside a module it gates that
/// module, attributes included, and nothing after it.
#[test]
fn scan_cfg_spans_read_an_inner_test_cfg_by_where_it_stands() -> TestResult {
    let whole = "#![cfg(test)]\nfn t() {}\n";
    assert_eq!(spans(whole)?, vec![(0..whole.len(), 1..=2)]);
    let nested =
        "#[allow(unused)]\nmod helpers {\n    #![cfg(test)]\n    fn t() {}\n}\nfn shipped() {}\n";
    assert_eq!(lines(nested)?, vec![1..=5]);
    assert!(lines("#![cfg(unix)]\nfn shipped() {}\n")?.is_empty());
    Ok(())
}

/// What is not a test cfg is shipped: `not(test)`, `any(test, ..)`, a
/// `cfg_attr`, a doc string that spells one, a feature named "test", a near
/// miss, and a predicate past the atom bound.
#[test]
fn scan_cfg_spans_leave_shipped_items_out() -> TestResult {
    let shipped = [
        "#[cfg(not(test))]",
        "#[cfg(any(test, unix))]",
        "#[cfg_attr(test, allow(dead_code))]",
        "#[doc = \"#[cfg(test)]\"]",
        "#[cfg(feature = \"test\")]",
        "#[cfg(tests)]",
    ];
    for attribute in shipped {
        assert!(ships(attribute)?, "{attribute} ships");
    }
    let wide: Vec<String> = (0..13).map(|at| format!("feature = \"f{at}\"")).collect();
    assert!(
        ships(&format!("#[cfg(all(test, any({})))]", wide.join(", ")))?,
        "past the atom bound"
    );
    Ok(())
}

/// Leading blank lines and spaces move no span: the root node starts after
/// them, and the offsets still index the whole source. A sim of the layer scan
/// (`sim_saboteur_timeouts_on_every_thread_leave_the_next_parse_clean`) found
/// this when a planted file opened with an empty line.
#[test]
fn scan_cfg_spans_after_leading_blank_lines_index_the_whole_source() -> TestResult {
    let source = "\n\n   \n#[cfg(test)]\nmod tests {\n    use crate::x::Y;\n}\nuse crate::z::W;\n";
    let start = source.find("#[cfg").ok_or("no attribute")?;
    let end = source.find("}\nuse").ok_or("no close")?.saturating_add(1);
    assert_eq!(spans(source)?, vec![(start..end, 4..=7)]);
    Ok(())
}

/// A tree that is not Rust has no Rust test items, and an empty file none.
#[test]
fn scan_cfg_spans_of_another_language_or_an_empty_file_are_empty() -> TestResult {
    let python = try_parse("def test():\n    pass\n", Language::Python)?;
    assert!(test_only_spans(&python).is_empty());
    assert!(lines("")?.is_empty());
    Ok(())
}

/// Every combinator form the solver reads, a malformed one included, keeps its
/// verdict: an unsatisfiable predicate is test code with or without `test`, a
/// `not` of other than one entry is unknown, and unknown never reads as test.
#[test]
fn scan_cfg_spans_read_every_combinator_form() -> TestResult {
    let attributes = [
        "#[cfg(all(test, not(unix, windows)))]",
        "#[cfg(any(test, not(unix, windows)))]",
        "#[cfg(not(any(unix, not(unix))))]",
        "#[cfg(all(unix, not(unix)))]",
        "#[cfg(all(test, feature = \"a\", not(feature = \"a\")))]",
        "#[cfg(not())]",
        "#[cfg(all(test, any()))]",
        "#[cfg(any(all(), test))]",
        "#[cfg(all(not(test), any(test, unix)))]",
        "#[cfg(all(any(unix, test), any(not(unix), test), not(test)))]",
        "#[cfg(all(test, any(unix(1), unix)))]",
        "#[cfg(any(not(unix), unix(1), all(unix, test)))]",
    ];
    let mut verdicts = Vec::new();
    for attribute in attributes {
        verdicts.push(ships(attribute)?);
    }
    assert_eq!(
        verdicts,
        [
            false, true, false, false, false, true, false, true, true, false, false, true
        ],
        "each form keeps its verdict"
    );
    Ok(())
}
