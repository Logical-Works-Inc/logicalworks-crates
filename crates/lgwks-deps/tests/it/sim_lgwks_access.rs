//! `lgwks legacy access` and the human output of every legacy printer, driven
//! through the shipped binary on a real Jackcess file and on files whose text
//! holds an escape byte: the listing and rows read as Jackcess's own tests
//! expect, and no printer or refusal passes a control character to a terminal.

use std::error::Error;
use std::path::Path;

use lgwks_std::json::Value;

use crate::lgwks_scratch::{Scratch, run_lgwks};
use crate::replay::refuse;
use crate::sim_lgwks_legacy::{legacy, text_at};

/// What this test returns.
type TestResult = Result<(), Box<dyn Error>>;

/// A real Jackcess Jet 3 file lists its engine, page facts and tables, and
/// `rows` reads the first table's cells exactly as Jackcess's own tests expect.
#[test]
fn sim_a_real_jet_file_lists_and_reads_through_the_binary() -> TestResult {
    let scratch = Scratch::fresh("legacy-access")?;
    let dir = scratch.dir();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("lgwks-std")
        .join("tests")
        .join("fixtures")
        .join("access")
        .join("testV1997.mdb");
    std::fs::copy(&fixture, dir.join("real.mdb"))?;
    let listed = legacy(dir, &["access", "list", "real.mdb"])?;
    if text_at(&listed, "engine")? != "Jet3" || listed.get("page_size") != Some(&Value::from(2048))
    {
        return refuse(format!("the header facts are wrong: {listed}"));
    }
    let tables = listed.get("tables").and_then(Value::as_array);
    if !tables
        .into_iter()
        .flatten()
        .filter_map(|table| table.get("name").and_then(Value::as_str))
        .any(|name| name == "Table1")
    {
        return refuse(format!("Table1 is not listed: {listed}"));
    }
    let read = legacy(dir, &["access", "rows", "real.mdb", "Table1"])?;
    let rows = read.get("rows").and_then(Value::as_array);
    let Some(row) = rows
        .into_iter()
        .flatten()
        .find(|row| row.get(0).and_then(Value::as_str) == Some("abcdefg"))
    else {
        return refuse(format!("no abcdefg row: {read}"));
    };
    let day = lgwks_std::json::json!({ "days": 27_293, "millis": 0 });
    if row.get(1).and_then(Value::as_str) != Some("hijklmnop")
        || row.get(4) != Some(&Value::from(333_333_333))
        || row.get(6) != Some(&day)
    {
        return refuse(format!("the row reads wrong: {row}"));
    }
    Ok(())
}

/// Writes `hostile.mdb` into `dir`: the Jet 3 fixture with an escape byte
/// as the first letter of its table `Table1`.
fn hostile_jet(dir: &Path) -> TestResult {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("lgwks-std")
        .join("tests")
        .join("fixtures")
        .join("access")
        .join("testV1997.mdb");
    let mut image = std::fs::read(&fixture)?;
    let name = b"Table1";
    let mut hits = 0_usize;
    for at in 0..image.len().saturating_sub(name.len()) {
        if image.get(at..at.saturating_add(name.len())) == Some(name.as_slice())
            && let Some(first) = image.get_mut(at)
        {
            *first = 0x1B;
            hits = hits.saturating_add(1);
        }
    }
    if hits == 0 {
        return refuse(String::from("the fixture no longer names Table1"));
    }
    std::fs::write(dir.join("hostile.mdb"), &image)?;
    Ok(())
}

/// Whether `bytes` hold a control character a terminal acts on: any but a
/// tab or a newline.
fn raw_control(bytes: &[u8]) -> bool {
    String::from_utf8_lossy(bytes)
        .chars()
        .any(|found| found.is_control() && found != '\n' && found != '\t')
}

/// A table named with an escape byte must not reach a terminal as one: the
/// human listing prints it as `\u{1b}`, and the JSON keeps the real name.
#[test]
fn sim_a_hostile_table_name_is_escaped_in_the_human_listing() -> TestResult {
    let scratch = Scratch::fresh("legacy-access-escape")?;
    let dir = scratch.dir();
    hostile_jet(dir)?;
    let outcome = run_lgwks(dir, &["legacy", "access", "list", "hostile.mdb"])?;
    if outcome.code != Some(0) {
        return refuse(format!(
            "list exited {:?}: {}",
            outcome.code, outcome.stderr
        ));
    }
    if outcome.stdout.contains(&0x1B) {
        return refuse(String::from("the listing carries a raw escape byte"));
    }
    let shown = String::from_utf8(outcome.stdout)?;
    if !shown.contains("\\u{1b}able1: ") {
        return refuse(format!("the escaped name is not listed: {shown}"));
    }
    let listed = legacy(dir, &["access", "list", "hostile.mdb"])?;
    let kept = listed
        .get("tables")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|table| table.get("name").and_then(Value::as_str))
        .any(|found| found == "\u{1b}able1");
    if !kept {
        return refuse(format!("the JSON lost the real name: {listed}"));
    }
    Ok(())
}

/// Every printer that shows text taken from a file, fed a file whose text
/// holds an escape byte: no printer, and no refusal, passes a control
/// character to the terminal, and the JSON keeps the exact text.
#[test]
fn sim_no_legacy_printer_sends_a_raw_control_character_to_a_terminal() -> TestResult {
    let scratch = Scratch::fresh("legacy-printers")?;
    let dir = scratch.dir();
    hostile_jet(dir)?;
    std::fs::write(dir.join("esc.ebc"), [0xC1, 0x27, 0xC2])?;
    std::fs::write(
        dir.join("rec.cpy"),
        "       01 REC.\n          05 NAME PIC X(3).\n",
    )?;
    std::fs::write(
        dir.join("job.jcl"),
        "//ESC\u{1b}J JOB (ACCT),'X'\n//STEP1 EXEC PGM=IEFBR14\n",
    )?;
    std::fs::write(
        dir.join("prog.cbl"),
        "       IDENTIFICATION DIVISION.\n       PROGRAM-ID. PAY\u{1b}.\n       PROCEDURE DIVISION.\n           STOP RUN.\n",
    )?;
    std::fs::write(dir.join("bad.pbm"), b"P4\n\x1b3 4\n")?;
    std::fs::write(dir.join("stream.bin"), b"x")?;
    let packed = run_lgwks(
        dir,
        &["legacy", "cfb", "pack", "esc.cfb", "A\u{1b}B=stream.bin"],
    )?;
    let mut cases: Vec<&[&str]> = vec![
        &["ebcdic", "decode", "esc.ebc"],
        &["copybook", "rec.cpy", "esc.ebc"],
        &["explain", "job.jcl"],
        &["explain", "prog.cbl"],
        &["fax", "encode", "bad.pbm", "out.tif"],
        &["access", "list", "hostile.mdb"],
    ];
    if packed.code == Some(0) {
        cases.push(&["cfb", "list", "esc.cfb"]);
    }
    let mut answered = 0_usize;
    for case in cases {
        let mut argv = vec!["legacy"];
        argv.extend_from_slice(case);
        let outcome = run_lgwks(dir, &argv)?;
        if outcome.code != Some(0) && outcome.code != Some(2) {
            return refuse(format!(
                "{argv:?} exited {:?}: {}",
                outcome.code, outcome.stderr
            ));
        }
        if raw_control(&outcome.stdout) || raw_control(outcome.stderr.as_bytes()) {
            return refuse(format!(
                "{argv:?} printed a raw control character: {:?} {:?}",
                String::from_utf8_lossy(&outcome.stdout),
                outcome.stderr
            ));
        }
        if outcome.code == Some(0) {
            answered = answered.saturating_add(1);
        }
    }
    if answered < 3 {
        return refuse(format!(
            "only {answered} printers answered, so the rest went unproved"
        ));
    }
    let shown = run_lgwks(dir, &["legacy", "ebcdic", "decode", "esc.ebc"])?;
    if !String::from_utf8(shown.stdout)?.contains("A\\u{1b}B") {
        return refuse(String::from("the decoded text is not shown escaped"));
    }
    let exact = legacy(dir, &["ebcdic", "decode", "esc.ebc"])?;
    if text_at(&exact, "text")? != "A\u{1b}B" {
        return refuse(format!("the JSON text is not exact: {exact}"));
    }
    Ok(())
}
