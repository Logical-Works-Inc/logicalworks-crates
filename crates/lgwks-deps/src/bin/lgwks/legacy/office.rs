//! The Office codecs: compound files, VBA modules and Jet/ACE databases.
//!
//! `access list` and `access rows` read a real Jet or ACE database: the engine,
//! its page facts and its tables, then one table's rows.

use lgwks_std::json::Value;
use lgwks_std::legacy::access::{AccessDb, AccessError, CellValue, DbVersion};
use lgwks_std::legacy::cfb::{self, CfbError, CfbFile, vba};

use super::super::common::{self, Refusal};
use super::{Fact, Invocation, codec_refusal, human, printable, unknown_action, write_file, wrote};

/// `cfb list <in>`, `cfb read <in> <stream> <out>` and `cfb pack <out> ...`.
pub(super) fn cfb(call: &Invocation<'_>) -> Result<Fact, Refusal> {
    call.allow(&[])?;
    match call.word(0, "an action: list, read or pack")? {
        "list" => {
            let file = open_cfb(call, call.word(1, "a compound file")?)?;
            let names = file.stream_names();
            let shown: Vec<String> = names.iter().map(|name| printable(name)).collect();
            Ok(Fact {
                value: lgwks_std::json::json!({ "streams": names }),
                human: human(&shown),
            })
        }
        "read" => {
            let file = open_cfb(call, call.word(1, "a compound file")?)?;
            let stream = call.word(2, "a stream name")?;
            let output = call.word(3, "an output file")?;
            let bytes = file
                .read_stream(stream, &call.limits)
                .map_err(|error: CfbError| codec_refusal(&error))?;
            write_file(output, &bytes)?;
            Ok(wrote(output, bytes.len()))
        }
        "pack" => pack_cfb(call),
        other => unknown_action(call, other, "list, read or pack"),
    }
}

/// Opens the compound file at `path` under the call's ceilings.
fn open_cfb(call: &Invocation<'_>, path: &str) -> Result<CfbFile, Refusal> {
    CfbFile::open(&call.read(path)?, &call.limits).map_err(|error: CfbError| codec_refusal(&error))
}

/// `cfb pack <out> <name=path>...`: one stream per pair, in the order given.
fn pack_cfb(call: &Invocation<'_>) -> Result<Fact, Refusal> {
    let output = call.word(1, "an output file")?;
    let mut streams: Vec<(&str, Vec<u8>)> = Vec::new();
    for pair in call.positional.iter().skip(2) {
        let Some((name, path)) = pair.split_once('=') else {
            return common::refuse(Refusal::whole(format!(
                "{pair} is not name=path: each stream is named, then its file"
            )));
        };
        streams.push((name, call.read(path)?));
    }
    if streams.is_empty() {
        return common::refuse(Refusal::whole(String::from(
            "lgwks legacy cfb pack needs at least one name=path stream",
        )));
    }
    let views: Vec<(&str, &[u8])> = streams
        .iter()
        .map(|&(name, ref bytes)| (name, bytes.as_slice()))
        .collect();
    let image =
        cfb::build_image(&views, &call.limits).map_err(|error: CfbError| codec_refusal(&error))?;
    write_file(output, &image)?;
    Ok(wrote(output, image.len()))
}

/// `vba decompress <in> <out>` and `vba compress <in> <out>` (MS-OVBA).
pub(super) fn vba(call: &Invocation<'_>) -> Result<Fact, Refusal> {
    call.allow(&[])?;
    let action = call.word(0, "an action: decompress or compress")?;
    let input = call.read(call.word(1, "an input file")?)?;
    let output = call.word(2, "an output file")?;
    let converted = match action {
        "decompress" => vba::decompress(&input, &call.limits),
        "compress" => vba::compress(&input, &call.limits),
        other => return unknown_action(call, other, "decompress or compress"),
    }
    .map_err(|error| codec_refusal(&error))?;
    write_file(output, &converted)?;
    Ok(wrote(output, converted.len()))
}

/// `access list <in>` and `access rows <in> <table>`.
pub(super) fn access(call: &Invocation<'_>) -> Result<Fact, Refusal> {
    call.allow(&[])?;
    match call.word(0, "an action: list or rows")? {
        "list" => {
            let db = open_access(call)?;
            let engine: DbVersion = db.version();
            let mut lines = vec![format!(
                "engine {engine:?}, {} pages of {} bytes, code page {}",
                db.page_count(),
                db.page_size(),
                db.code_page()
            )];
            let mut tables = Vec::new();
            for name in db.tables() {
                match db.rows(&name) {
                    Ok(rows) => {
                        lines.push(format!("{}: {} rows", printable(&name), rows.len()));
                        tables.push(lgwks_std::json::json!({ "name": name, "rows": rows.len() }));
                    }
                    Err(unread @ AccessError::UnsupportedType { .. }) => {
                        lines.push(printable(&format!("{name}: unread, {unread}")));
                        tables.push(
                            lgwks_std::json::json!({ "name": name, "unread": unread.to_string() }),
                        );
                    }
                    Err(other) => return Err(codec_refusal(&other)),
                }
            }
            Ok(Fact {
                value: lgwks_std::json::json!({
                    "engine": format!("{engine:?}"),
                    "page_size": db.page_size(),
                    "pages": db.page_count(),
                    "code_page": db.code_page(),
                    "tables": tables,
                }),
                human: human(&lines),
            })
        }
        "rows" => {
            let db = open_access(call)?;
            let table = call.word(2, "a table name")?;
            let rows = db
                .rows(table)
                .map_err(|error: AccessError| codec_refusal(&error))?;
            let mut lines = Vec::new();
            let mut values = Vec::new();
            for row in rows {
                let cells: Vec<Value> = row.cells().iter().map(cell_json).collect();
                let spelled: Vec<String> = cells
                    .iter()
                    .map(|cell| printable(&cell.to_string()))
                    .collect();
                lines.push(spelled.join("\t"));
                values.push(Value::Array(cells));
            }
            Ok(Fact {
                value: lgwks_std::json::json!({ "table": table, "rows": values }),
                human: human(&lines),
            })
        }
        other => unknown_action(call, other, "list or rows"),
    }
}

/// Opens the database the call's second word names.
fn open_access(call: &Invocation<'_>) -> Result<AccessDb, Refusal> {
    let path = call.word(1, "a database file")?;
    AccessDb::open(&call.read(path)?, &call.limits)
        .map_err(|error: AccessError| codec_refusal(&error))
}

/// One cell as JSON: currency in exact plain notation, a date as its days
/// and milliseconds, a float as its shortest decimal text.
fn cell_json(cell: &CellValue) -> Value {
    match *cell {
        CellValue::Text(ref text) | CellValue::Memo(ref text) => Value::from(text.as_str()),
        CellValue::Integer(number) => Value::from(number),
        CellValue::Bool(flag) => Value::from(flag),
        CellValue::Float(number) => Value::from(number.to_string()),
        CellValue::Currency(amount) => Value::from(amount.to_string()),
        CellValue::Date { days, millis } => {
            lgwks_std::json::json!({ "days": days, "millis": millis })
        }
        CellValue::Null => Value::Null,
        ref other => Value::from(format!("{other:?}")),
    }
}
