//! `lgwks legacy vba` driven through the shipped binary against the bytes
//! MS-OVBA §3.2 publishes.
//!
//! The Director at a shell compresses a module and hands the container to
//! Office, or decompresses one Office wrote: the bytes on disk must be the
//! published ones in both directions, and a container that is not one must be
//! refused by name, with exit 2, a stable kind and no file written.

use std::error::Error;
use std::path::Path;

use lgwks_std::json::Value;
use lgwks_std::seeded::Seeded;

use crate::lgwks_scratch::{Scratch, run_lgwks};
use crate::replay::refuse;
use crate::sim_lgwks_legacy::{bytes, draw, invoke, legacy};

/// What this test returns.
type TestResult = Result<(), Box<dyn Error>>;

/// MS-OVBA §3.2.1: a container of literals only, and its source.
const NO_COMPRESSION: [u8; 29] = [
    0x01, 0x19, 0xb0, 0x00, 0x61, 0x62, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x00, 0x69, 0x6a, 0x6b,
    0x6c, 0x6d, 0x6e, 0x6f, 0x70, 0x00, 0x71, 0x72, 0x73, 0x74, 0x75, 0x76, 0x2e,
];

/// MS-OVBA §3.2.2: a container with copy tokens at several widths.
const NORMAL: [u8; 51] = [
    0x01, 0x2f, 0xb0, 0x00, 0x23, 0x61, 0x61, 0x61, 0x62, 0x63, 0x64, 0x65, 0x82, 0x66, 0x00, 0x70,
    0x61, 0x67, 0x68, 0x69, 0x6a, 0x01, 0x38, 0x08, 0x61, 0x6b, 0x6c, 0x00, 0x20, 0x6d, 0x6e, 0x6f,
    0x70, 0x06, 0x71, 0x02, 0x70, 0x04, 0x00, 0x72, 0x73, 0x74, 0x75, 0x76, 0x10, 0x77, 0x78, 0x79,
    0x7a, 0x00, 0x2c,
];

/// MS-OVBA §3.2.3: seventy-three equal bytes in one long copy.
const MAXIMUM: [u8; 7] = [0x01, 0x03, 0xb0, 0x02, 0x61, 0x45, 0x00];

/// The message of the first refusal in `verdict`.
fn first_refusal<'value>(
    verdict: &'value Value,
    field: &str,
) -> Result<&'value str, Box<dyn Error>> {
    match verdict
        .get("refusals")
        .and_then(Value::as_array)
        .and_then(|refusals| refusals.first())
        .and_then(|first| first.get(field))
        .and_then(Value::as_str)
    {
        Some(text) => Ok(text),
        None => refuse(format!("the verdict names no refusal {field}: {verdict}")),
    }
}

/// A refused `lgwks legacy <args>`: exit 2, the kind and the message it named.
fn refusal(dir: &Path, args: &[&str]) -> Result<(String, String), Box<dyn Error>> {
    let (code, verdict, line) = invoke(dir, args)?;
    if code != Some(2) {
        return refuse(format!("lgwks {line} exited {code:?}, not 2: {verdict}"));
    }
    Ok((
        String::from(first_refusal(&verdict, "kind")?),
        String::from(first_refusal(&verdict, "message")?),
    ))
}

/// The three published containers decode to their published sources and the
/// sources code back to the published bytes, through two invocations each.
#[test]
fn sim_the_published_containers_cross_the_command_both_ways() -> TestResult {
    let scratch = Scratch::fresh("vba-published")?;
    let dir = scratch.dir();
    let pairs: [(&str, &[u8], Vec<u8>); 3] = [
        (
            "3.2.1",
            &NO_COMPRESSION,
            b"abcdefghijklmnopqrstuv.".to_vec(),
        ),
        (
            "3.2.2",
            &NORMAL,
            b"#aaabcdefaaaaghijaaaaaklaaamnopqaaaaaaaaaaaarstuvwxyzaaa".to_vec(),
        ),
        ("3.2.3", &MAXIMUM, vec![0x61; 73]),
    ];
    for pair in &pairs {
        let (name, container, source) = (pair.0, pair.1, &pair.2);
        std::fs::write(dir.join("in.bin"), container)?;
        let said = legacy(dir, &["vba", "decompress", "in.bin", "out.bas"])?;
        if said.get("bytes").and_then(Value::as_u64) != u64::try_from(source.len()).ok()
            || said.get("out").and_then(Value::as_str) != Some("out.bas")
            || std::fs::read(dir.join("out.bas"))? != source.as_slice()
        {
            return refuse(format!("MS-OVBA {name}: decompress said {said}"));
        }
        std::fs::write(dir.join("in.bas"), source)?;
        let said = legacy(dir, &["vba", "compress", "in.bas", "out.bin"])?;
        if said.get("bytes").and_then(Value::as_u64) != u64::try_from(container.len()).ok()
            || std::fs::read(dir.join("out.bin"))? != container
        {
            return refuse(format!("MS-OVBA {name}: compress said {said}"));
        }
    }
    let outcome = run_lgwks(dir, &["legacy", "vba", "decompress", "in.bin", "out.bas"])?;
    if outcome.code != Some(0)
        || String::from_utf8_lossy(&outcome.stdout) != "wrote 73 bytes to out.bas\n"
        || !outcome.stderr.is_empty()
    {
        return refuse(format!(
            "the human line must be one `wrote 73 bytes to out.bas`: {:?} {:?} {:?}",
            outcome.code,
            String::from_utf8_lossy(&outcome.stdout),
            outcome.stderr
        ));
    }
    Ok(())
}

/// A container that is not one is refused as malformed, naming the header or
/// the cut, at exit 2, and writes nothing: a file already at the output path
/// keeps its bytes. A ceiling is its own kind, at its exact edge.
#[test]
fn sim_a_bad_container_is_refused_and_writes_nothing() -> TestResult {
    let scratch = Scratch::fresh("vba-refused")?;
    let dir = scratch.dir();
    std::fs::write(dir.join("keep.bas"), b"Sub Keep()\r\nEnd Sub\r\n")?;
    let keep = std::fs::read(dir.join("keep.bas"))?;
    let cut = NORMAL
        .get(..NORMAL.len().saturating_sub(1))
        .ok_or("no cut")?;
    let cases: [(&str, Vec<u8>, &str); 5] = [
        (
            "the unsigned header the old writer made",
            vec![0x01, 0x03, 0x80, 0x02, 0x61, 0x45, 0x00],
            "0x8003 at 0 lacks the 0b011 signature",
        ),
        (
            "a signature of 0b111",
            vec![0x01, 0x03, 0xf0, 0x02, 0x61, 0x45, 0x00],
            "0xf003 at 0 lacks the 0b011 signature",
        ),
        (
            "a good chunk then a bad header",
            [MAXIMUM.as_slice(), [0x00, 0x10].as_slice()].concat(),
            "0x1000 at 6 lacks the 0b011 signature",
        ),
        (
            "a cut inside the last chunk",
            cut.to_vec(),
            "container ends",
        ),
        (
            "no signature byte",
            vec![0x02, 0x03, 0xb0],
            "signature 0x02 is not 0x01",
        ),
    ];
    for case in &cases {
        let (story, container, words) = (case.0, &case.1, case.2);
        std::fs::write(dir.join("bad.bin"), container)?;
        let (kind, message) = refusal(dir, &["vba", "decompress", "bad.bin", "keep.bas"])?;
        if kind != "malformed" || !message.contains(words) {
            return refuse(format!("{story}: refused as {kind}: {message}"));
        }
        if std::fs::read(dir.join("keep.bas"))? != keep {
            return refuse(format!(
                "{story}: a refusal must leave the output file alone"
            ));
        }
        let (kind, _) = refusal(dir, &["vba", "decompress", "bad.bin", "never.bas"])?;
        if kind != "malformed" || dir.join("never.bas").exists() {
            return refuse(format!("{story}: a refusal must create no output file"));
        }
    }
    std::fs::write(dir.join("max.bin"), MAXIMUM)?;
    let (kind, message) = refusal(
        dir,
        &[
            "vba",
            "decompress",
            "max.bin",
            "never.bas",
            "--max-output=72",
        ],
    )?;
    if kind != "bound-exceeded" || !message.contains("exceeds the 72-byte ceiling") {
        return refuse(format!(
            "72 bytes under a 73-byte output: {kind}: {message}"
        ));
    }
    if dir.join("never.bas").exists() {
        return refuse("a ceiling refusal must create no output file");
    }
    legacy(
        dir,
        &[
            "vba",
            "decompress",
            "max.bin",
            "edge.bas",
            "--max-output=73",
        ],
    )?;
    if std::fs::read(dir.join("edge.bas"))? != vec![0x61; 73] {
        return refuse("73 bytes under a 73-byte ceiling must be admitted whole");
    }
    Ok(())
}

/// Seeded modules of mixed text and noise, across the 4096-byte chunk edges,
/// compress to a container that starts `0x01`, is the same on every run, and
/// decompresses to the module byte for byte, with no zero byte added.
#[test]
fn sim_modules_across_chunk_edges_round_trip_without_padding() -> TestResult {
    let scratch = Scratch::fresh("vba-edges")?;
    let dir = scratch.dir();
    for seed in [0x5EED_1270_u64, 0x5EED_1271] {
        let mut rng = Seeded::from_seed(seed);
        for length in [4095_usize, 4096, 4097, 8191, 8192, 8193] {
            let mut module = bytes(&mut rng, length)?;
            let half = length.saturating_div(2);
            for byte in module.iter_mut().skip(half) {
                *byte &= 0x07;
            }
            if draw(&mut rng, 2)? == 0 {
                module.truncate(length.saturating_sub(1));
            }
            std::fs::write(dir.join("m.bas"), &module)?;
            legacy(dir, &["vba", "compress", "m.bas", "m.bin"])?;
            let first = std::fs::read(dir.join("m.bin"))?;
            legacy(dir, &["vba", "compress", "m.bas", "again.bin"])?;
            legacy(dir, &["vba", "decompress", "m.bin", "back.bas"])?;
            if first.first() != Some(&0x01)
                || std::fs::read(dir.join("again.bin"))? != first
                || std::fs::read(dir.join("back.bas"))? != module
            {
                return refuse(format!(
                    "seed {seed:#x} length {length}: the module must round-trip, twice the same"
                ));
            }
        }
    }
    Ok(())
}
