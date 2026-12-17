//! The allocation modes of `lgwks-bench-async`, read as a reader reads them: the
//! log line of `--alloc-report` and the JSON record of `--alloc-attribution`.
//!
//! The promises: the counts the report prints are whole and add up to its own
//! per-task line, the sides are never reported as having done different work, and
//! the attribution record is JSON whose rates and decomposition are the
//! differences and quotients of its own windows.

mod common;

use std::ffi::OsString;

use common::{Cwd, argv, run, slurp, text};

/// What a test fails with.
type TestResult = Result<(), String>;

/// The number after `"key":` in `row`, read up to the next comma or brace.
fn number_after(row: &str, key: &str) -> Result<f64, String> {
    let marker = format!("\"{key}\":");
    let (_, rest) = row
        .split_once(&marker)
        .ok_or_else(|| format!("no {key} in {row}"))?;
    let end = rest
        .find([',', '}'])
        .ok_or_else(|| format!("{key} is never closed in {row}"))?;
    rest.get(..end)
        .ok_or("a split off a character boundary")?
        .parse::<f64>()
        .map_err(|error| format!("{key} in {row}: {error}"))
}

/// Whether two numbers are the same to within a billionth of their size.
fn close(left: f64, right: f64) -> bool {
    (left - right).abs() <= 1e-9 * left.abs().max(right.abs()).max(1.0)
}

/// The allocation report: one window around each side's round, counts that are
/// whole numbers with at least one allocation per task, a per-task line that is
/// exactly each count over the 1,024 tasks to two places, and no claim that the
/// two sides did different work.
#[test]
fn sim_the_allocation_report_prints_counts_that_add_up_to_its_per_task_line() -> TestResult {
    let dir = Cwd::fresh("alloc-report")?;
    let outcome = run(&dir, &argv(&["--alloc-report", "--rounds=1"]))?;
    assert_eq!(outcome.code, Some(0), "{}", outcome.stderr);
    assert!(outcome.stdout.is_empty(), "the report wrote to stdout");
    assert_eq!(
        outcome.last_line(),
        "It is a reference line, never a multiplier on the ratio above.",
        "the run did not reach the end of the suite"
    );
    let messages = outcome.messages();
    let mut counts = Vec::new();
    for side in ["facade", "baseline"] {
        let line = messages
            .iter()
            .find(|message| message.starts_with(side) && message.contains("allocations,"))
            .ok_or_else(|| format!("no {side} count line in {messages:?}"))?;
        let words: Vec<&str> = line.split_whitespace().collect();
        let &[_, allocs, "allocations,", bytes, "bytes"] = words.as_slice() else {
            return Err(format!(
                "the {side} line is not `N allocations, M bytes`: {line:?}"
            ));
        };
        let allocs: u64 = allocs.parse().map_err(text)?;
        let bytes: u64 = bytes.parse().map_err(text)?;
        assert!(
            allocs >= 1_024,
            "{side}: a task cannot be spawned with no allocation: {allocs}"
        );
        assert!(
            bytes >= allocs,
            "{side}: {allocs} allocations in {bytes} bytes"
        );
        counts.push(allocs);
    }
    let per_task = |count: u64| -> Result<String, String> {
        let exact = f64::from(u32::try_from(count).map_err(text)?) / 1_024.0;
        Ok(format!("{exact:.2}"))
    };
    let &[facade, baseline] = counts.as_slice() else {
        return Err(format!("two counts expected, read {counts:?}"));
    };
    let wanted = format!(
        "per task: facade {}, baseline {} (a ratio, and an absolute; both are reported)",
        per_task(facade)?,
        per_task(baseline)?
    );
    assert!(
        messages.contains(&wanted),
        "no per-task line {wanted:?} in {messages:?}"
    );
    assert!(
        !messages.iter().any(|message| message.contains("void:")),
        "the two sides were reported as doing different work"
    );
    assert_eq!(
        dir.names()?,
        Vec::<String>::new(),
        "the report wrote a record nobody asked for"
    );
    Ok(())
}

/// Where the allocations go: the record is whole JSON, every window's rates are its
/// counts over its iterations and units, and each figure of the decomposition is the
/// difference of the windows it names. The run measures 1,024-task waves and takes
/// about half a minute on an unoptimised build.
#[test]
fn sim_the_allocation_attribution_record_decomposes_into_its_own_windows() -> TestResult {
    let dir = Cwd::fresh("attribution")?;
    let record = dir.file("record.json");
    let outcome = run(
        &dir,
        &[
            OsString::from("--alloc-attribution"),
            OsString::from(format!("--json={}", record.display())),
        ],
    )?;
    assert_eq!(outcome.code, Some(0), "{}", outcome.stderr);
    assert!(outcome.stdout.is_empty(), "the run wrote to stdout");
    assert_eq!(dir.names()?, vec!["record.json".to_owned()]);
    let written = slurp(&record)?;
    assert!(
        written.starts_with("{\"tool\":\"lgwks-bench-async-alloc-attribution\""),
        "{written}"
    );
    assert!(
        !written.contains("NaN") && !written.contains("inf"),
        "the record carries a number JSON cannot hold:\n{written}"
    );
    let rows: Vec<&str> = written
        .lines()
        .filter(|line| line.starts_with("{\"operation\""))
        .collect();
    assert_eq!(rows.len(), 9, "windows in the record: {written}");
    for row in &rows {
        let iterations = number_after(row, "iterations")?;
        let units = number_after(row, "units_per_iteration")?;
        let allocations = number_after(row, "allocations")?;
        let bytes = number_after(row, "bytes")?;
        let per_iteration = number_after(row, "allocations_per_iteration")?;
        let per_unit = number_after(row, "allocations_per_unit")?;
        assert!(allocations > 0.0 && bytes >= allocations, "{row}");
        assert!(
            close(per_iteration, allocations / iterations),
            "per iteration: {row}"
        );
        assert!(close(per_unit, per_iteration / units), "per unit: {row}");
    }
    let by = |prefix: &str| -> Result<f64, String> {
        let row = rows
            .iter()
            .find(|row| row.starts_with(&format!("{{\"operation\":\"{prefix}")))
            .ok_or_else(|| format!("no window named {prefix:?}"))?;
        number_after(row, "allocations_per_unit")
    };
    let facade = by("facade spawn wave, contended")?;
    let raw = by("raw tokio wave, contended")?;
    let spawn = by("one raw tokio spawn")?;
    let root = by("one CancellationToken::new")?;
    let both = by("a root token plus one child")?;
    let sum = |key: &str| number_after(&written, key);
    assert!(close(sum("facade_wave")?, facade), "facade_wave");
    assert!(close(sum("raw_wave")?, raw), "raw_wave");
    assert!(
        close(sum("facade_excess_over_raw")?, facade - raw),
        "facade_excess_over_raw"
    );
    assert!(close(sum("raw_spawn_alone")?, spawn), "raw_spawn_alone");
    assert!(
        close(sum("root_plus_child_token")?, both),
        "root_plus_child_token"
    );
    assert!(close(sum("root_token_alone")?, root), "root_token_alone");
    assert!(
        close(sum("child_token_alone")?, both - root),
        "child_token_alone"
    );
    assert!(
        close(sum("facade_residual_over_a_raw_spawn")?, facade - spawn),
        "facade_residual_over_a_raw_spawn"
    );
    assert!(
        facade - raw >= 0.0,
        "the facade allocated less per task than the raw spawn it wraps"
    );
    Ok(())
}
