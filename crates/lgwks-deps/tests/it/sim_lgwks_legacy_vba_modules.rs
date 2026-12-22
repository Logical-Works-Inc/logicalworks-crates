//! `lgwks legacy vba` driven through the shipped binary with the modules a
//! Director or an agent actually has: an empty file, a megabyte of one byte, a
//! module that ends in a base64 certificate, a container cut in its second
//! chunk. What lands on disk, what is printed and what a refusal names must
//! hold with nothing else left in the directory.

use std::collections::HashSet;
use std::error::Error;
use std::path::Path;

use lgwks_std::json::Value;
use lgwks_std::seeded::Seeded;

use crate::lgwks_scratch::{Scratch, run_lgwks};
use crate::replay::refuse;
use crate::sim_lgwks_legacy::{bytes, draw, invoke, legacy};

/// What this test returns.
type TestResult = Result<(), Box<dyn Error>>;

/// One command line, the line it prints, and the bytes it must write when known.
type Run<'a> = (&'a [&'a str], &'a str, Option<&'a [u8]>);

/// The names in `dir`, sorted.
fn names(dir: &Path) -> Result<Vec<String>, Box<dyn Error>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        found.push(entry?.file_name().to_string_lossy().into_owned());
    }
    found.sort();
    Ok(found)
}

/// `length` seeded bytes in which no three in a row ever repeat.
fn unrepeating(rng: &mut Seeded, length: usize) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut seen: HashSet<[u8; 3]> = HashSet::new();
    let mut out: Vec<u8> = Vec::with_capacity(length);
    let mut before: Option<u8> = None;
    let mut last: Option<u8> = None;
    while out.len() < length {
        let byte = u8::try_from(draw(rng, 256)?)?;
        let fresh = match (before, last) {
            (Some(one), Some(two)) => seen.insert([one, two, byte]),
            _ => true,
        };
        if fresh {
            out.push(byte);
            before = last;
            last = Some(byte);
        }
    }
    Ok(out)
}

/// The kind and the message of the first refusal of a run that must exit 2.
fn refused_with(dir: &Path, args: &[&str]) -> Result<(String, String), Box<dyn Error>> {
    let (code, verdict, line) = invoke(dir, args)?;
    if code != Some(2) {
        return refuse(format!("lgwks {line} exited {code:?}, not 2: {verdict}"));
    }
    let first = verdict
        .get("refusals")
        .and_then(Value::as_array)
        .and_then(|refusals| refusals.first());
    let field = |name: &str| {
        first
            .and_then(|each| each.get(name))
            .and_then(Value::as_str)
    };
    match (field("kind"), field("message")) {
        (Some(kind), Some(message)) => Ok((String::from(kind), String::from(message))),
        _ => refuse(format!(
            "lgwks {line} refused with no kind or message: {verdict}"
        )),
    }
}

/// The number after `marker` in `message`.
fn number_after(message: &str, marker: &str) -> Result<usize, Box<dyn Error>> {
    let tail = message
        .split(marker)
        .nth(1)
        .ok_or_else(|| format!("no {marker:?} in {message:?}"))?;
    let digits: String = tail.chars().take_while(char::is_ascii_digit).collect();
    Ok(digits.parse()?)
}

/// An empty module and a megabyte of one byte, each way, in human mode: the
/// words printed, the exit code, the exact bytes on disk, and nothing else in
/// the directory.
#[test]
fn sim_the_command_codes_empty_and_flat_modules_to_their_floor() -> TestResult {
    // The Director compresses an empty file and a megabyte of zeros.
    let scratch = Scratch::fresh("vba-flat")?;
    let dir = scratch.dir();
    std::fs::write(dir.join("empty.bas"), b"")?;
    std::fs::write(dir.join("zeros.bas"), vec![0_u8; 1 << 20])?;
    let mut flat = vec![0x01_u8];
    for _ in 0..256_usize {
        flat.extend_from_slice(&[0x03, 0xb0, 0x02, 0x00, 0xfc, 0x0f]);
    }
    let runs: [Run<'_>; 4] = [
        (
            &["vba", "compress", "empty.bas", "empty.bin"],
            "wrote 1 bytes to empty.bin\n",
            Some(&[0x01]),
        ),
        (
            &["vba", "decompress", "empty.bin", "back.bas"],
            "wrote 0 bytes to back.bas\n",
            Some(&[]),
        ),
        (
            &["vba", "compress", "zeros.bas", "zeros.bin"],
            "wrote 1537 bytes to zeros.bin\n",
            Some(&flat),
        ),
        (
            &["vba", "decompress", "zeros.bin", "zeros.back"],
            "wrote 1048576 bytes to zeros.back\n",
            None,
        ),
    ];
    for (args, said, written) in runs {
        let mut argv = vec!["legacy"];
        argv.extend_from_slice(args);
        let outcome = run_lgwks(dir, &argv)?;
        if outcome.code != Some(0)
            || String::from_utf8_lossy(&outcome.stdout) != said
            || !outcome.stderr.is_empty()
        {
            return refuse(format!(
                "lgwks {argv:?}: wanted exit 0 and {said:?}, got {:?} {:?} {:?}",
                outcome.code,
                String::from_utf8_lossy(&outcome.stdout),
                outcome.stderr
            ));
        }
        let target = args.get(3).ok_or("an output name")?;
        if let Some(wanted) = written
            && std::fs::read(dir.join(target))? != wanted
        {
            return refuse(format!("lgwks {argv:?}: {target} holds other bytes"));
        }
    }
    if std::fs::read(dir.join("zeros.back"))? != vec![0_u8; 1 << 20] {
        return refuse("a megabyte of zeros must come back as a megabyte of zeros");
    }
    let wanted = [
        "back.bas",
        "empty.bas",
        "empty.bin",
        "zeros.back",
        "zeros.bas",
        "zeros.bin",
    ];
    if names(dir)? != wanted {
        return refuse(format!(
            "the directory must hold only {wanted:?}: {:?}",
            names(dir)?
        ));
    }
    Ok(())
}

/// A module that ends in a base64 certificate, compressed by the command and
/// cut into its chunks: each chunk but the last must decode to 4096 bytes when
/// the command reads it alone (MS-OVBA 2.4.1.1.2), and the whole comes back
/// followed by only the `0x00` padding of its raw last chunk (2.4.1.3.10).
#[test]
fn sim_the_command_hands_office_whole_chunks_for_a_module_ending_in_a_blob() -> TestResult {
    // An agent compresses a macro that ends in a pasted certificate.
    let scratch = Scratch::fresh("vba-blob")?;
    let dir = scratch.dir();
    let mut rng = Seeded::from_seed(0x5EED_1270_0B10);
    let mut module: Vec<u8> = b"Sub Hello()\r\n    MsgBox \"Hi\"\r\nEnd Sub\r\n"
        .iter()
        .copied()
        .cycle()
        .take(4096)
        .collect();
    module.extend_from_slice(&unrepeating(&mut rng, 3700)?);
    std::fs::write(dir.join("m.bas"), &module)?;
    legacy(dir, &["vba", "compress", "m.bas", "m.bin"])?;
    let container = std::fs::read(dir.join("m.bin"))?;
    let rest = container.get(1..).ok_or("no signature")?;
    let mut at = 0_usize;
    let mut sizes: Vec<(usize, usize)> = Vec::new();
    let mut index = 0_usize;
    while at < rest.len() {
        let low = u16::from(*rest.get(at).ok_or("a header")?);
        let high = u16::from(*rest.get(at.saturating_add(1)).ok_or("a header")?);
        let header = low | high.unbounded_shl(8);
        let end = if header & 0x8000 == 0 {
            at.saturating_add(4098)
        } else {
            at.saturating_add(usize::from(header & 0x0fff))
                .saturating_add(3)
        };
        let piece = rest.get(at..end).ok_or("a chunk")?;
        let mut alone = vec![0x01_u8];
        alone.extend_from_slice(piece);
        let name = format!("chunk{index}.bin");
        std::fs::write(dir.join(&name), alone)?;
        let said = legacy(
            dir,
            &["vba", "decompress", &name, &format!("chunk{index}.out")],
        )?;
        let decoded = said
            .get("bytes")
            .and_then(Value::as_u64)
            .and_then(|count| usize::try_from(count).ok())
            .ok_or("a byte count")?;
        sizes.push((index, decoded));
        index = index.saturating_add(1);
        at = end;
    }
    legacy(dir, &["vba", "decompress", "m.bin", "m.back"])?;
    let mut padded = module.clone();
    padded.resize(8192, 0);
    if std::fs::read(dir.join("m.back"))? != padded {
        return refuse("the module must come back followed by only its 2.4.1.3.10 padding");
    }
    if sizes.last() != Some(&(1, 4096)) {
        return refuse(format!(
            "the certificate tail must be one raw chunk of 4096 bytes: {sizes:?}"
        ));
    }
    let last = sizes.len().saturating_sub(1);
    let short: Vec<&(usize, usize)> = sizes
        .iter()
        .filter(|entry| entry.0 != last && entry.1 != 4096)
        .collect();
    if !short.is_empty() {
        return refuse(format!(
            "every chunk but the last must decode to 4096 bytes (MS-OVBA 2.4.1.1.2), \
             and these did not, as (chunk, bytes): {short:?} of {sizes:?}"
        ));
    }
    Ok(())
}

/// A container whose second chunk is cut inside a token is refused as
/// malformed at a place inside that chunk, and the output file keeps its bytes.
#[test]
fn sim_the_command_names_where_the_second_chunk_broke() -> TestResult {
    // An agent feeds the command half of a module it was meant to read whole.
    let scratch = Scratch::fresh("vba-second")?;
    let dir = scratch.dir();
    let mut rng = Seeded::from_seed(0x5EED_1270_0CC1);
    let mut broken = vec![0x01, 0xff, 0x3f];
    broken.extend_from_slice(&bytes(&mut rng, 4096)?);
    broken.extend_from_slice(&[0x02, 0xb0, 0x02, 0x61, 0x05]);
    std::fs::write(dir.join("broken.bin"), &broken)?;
    std::fs::write(dir.join("keep.bas"), b"Sub Keep()\r\nEnd Sub\r\n")?;
    let (kind, message) = refused_with(dir, &["vba", "decompress", "broken.bin", "keep.bas"])?;
    if std::fs::read(dir.join("keep.bas"))? != b"Sub Keep()\r\nEnd Sub\r\n" {
        return refuse("a refusal must leave the output file alone");
    }
    if kind != "malformed" || !message.contains("container ends at") {
        return refuse(format!(
            "a cut token is malformed and says where: {kind}: {message}"
        ));
    }
    let offset = number_after(&message, "container ends at ")?;
    if offset < 4100 || offset > broken.len() {
        return refuse(format!(
            "the cut is in the second chunk, at 4100 to {} after the signature, not at {offset}: {message}",
            broken.len()
        ));
    }
    Ok(())
}

/// A ceiling one byte under the larger side of a compression is its own kind
/// and writes nothing, while the ceiling itself admits the same container.
#[test]
fn sim_the_command_compresses_at_the_exact_ceiling_and_not_one_under() -> TestResult {
    // An agent retries a compression with the ceiling one byte lower each time.
    let scratch = Scratch::fresh("vba-ceiling")?;
    let dir = scratch.dir();
    let mut rng = Seeded::from_seed(0x5EED_1270_0CC2);
    let noise = bytes(&mut rng, 5000)?;
    std::fs::write(dir.join("noise.bas"), &noise)?;
    legacy(dir, &["vba", "compress", "noise.bas", "noise.bin"])?;
    let size = std::fs::read(dir.join("noise.bin"))?.len();
    let floor = noise.len().max(size);
    let under = format!("--max-bytes={}", floor.saturating_sub(1));
    let (kind, message) =
        refused_with(dir, &["vba", "compress", "noise.bas", "never.bin", &under])?;
    if kind != "bound-exceeded" || !message.contains("ceiling") || dir.join("never.bin").exists() {
        return refuse(format!(
            "one under the ceiling is bound-exceeded and writes nothing: {kind}: {message}"
        ));
    }
    let exact = format!("--max-bytes={floor}");
    legacy(dir, &["vba", "compress", "noise.bas", "edge.bin", &exact])?;
    if std::fs::read(dir.join("edge.bin"))? != std::fs::read(dir.join("noise.bin"))? {
        return refuse("the ceiling itself must admit the same container");
    }
    let wanted = ["edge.bin", "noise.bas", "noise.bin"];
    if names(dir)? != wanted {
        return refuse(format!(
            "the directory must hold only {wanted:?}: {:?}",
            names(dir)?
        ));
    }
    Ok(())
}
