//! The name rules and the two parsers against models that share no code with
//! them: a table of names, answers laid out by hand, and seeded damage.
//!
//! Sources: "Naming Files, Paths, and Namespaces" for the names, the reference
//! pages of `FILE_FULL_DIR_INFO` and `REPARSE_DATA_BUFFER` for the layouts.

use super::*;
use crate::seeded::{SWEEP_SEEDS, Seeded};

/// What a test returns.
type Outcome = Result<(), Box<dyn std::error::Error>>;

/// Counted seeds a sweep runs after the named ones.
#[cfg(miri)]
const SEEDS: u64 = 16;
/// Counted seeds a sweep runs after the named ones.
#[cfg(not(miri))]
const SEEDS: u64 = 4096;

/// The kind `name` is refused with, or `None` when it is taken.
fn refusal(name: &str) -> Option<io::ErrorKind> {
    Component::of(name).err().map(|error| error.kind())
}

/// Catches a name that Windows reads as something other than one entry.
#[test]
fn sim_wide_names_windows_reads_specially_are_refused() {
    let refused = [
        "",
        ".",
        "..",
        "a/b",
        "/a",
        r"a\b",
        r"\\?\C:\a",
        r"..\a",
        "C:",
        "C:a",
        "file:stream",
        "file::$DATA",
        ":",
        "a<b",
        "a>b",
        "a\"b",
        "a|b",
        "a?b",
        "a*b",
        "*",
        "a\0b",
        "a\nb",
        "\u{1f}",
        "a.",
        "a ",
        "...",
        " ",
        "a. ",
        "con",
        "CON",
        "Prn.txt",
        "aux.tar.gz",
        "NUL",
        "nul .txt",
        "com1",
        "COM9.log",
        "lpt1",
        "Lpt9",
        "com\u{b9}",
        "LPT\u{b3}.x",
        "conin$",
        "CONOUT$",
    ];
    for name in refused {
        assert_eq!(
            refusal(name),
            Some(io::ErrorKind::InvalidInput),
            "{name:?} is refused"
        );
    }
    let taken = [
        "a",
        ".a",
        "..a",
        " a",
        "a b",
        "a.b.c",
        "console",
        "com",
        "com0",
        "com10",
        "comma",
        "lpt",
        "nul1",
        "aux-",
        "a.con",
        "\u{e9}t\u{e9}",
        "\u{1f600}",
        "~$a",
        "PROGRA~1",
        "a;b",
    ];
    for name in taken {
        assert_eq!(refusal(name), None, "{name:?} is taken");
    }
}

/// Catches a length counted in characters or UTF-8 bytes, not UTF-16 units, and
/// a byte count that is not twice the units.
#[test]
fn sim_wide_a_component_is_counted_in_utf16_units() -> Outcome {
    for (unit, most) in [("a", 255_usize), ("\u{e9}", 255), ("\u{1f600}", 127)] {
        let name = Component::of(&unit.repeat(most))?;
        assert_eq!(usize::from(name.bytes()), name.units().len() * 2);
        assert_eq!(
            refusal(&unit.repeat(most + 1)),
            Some(io::ErrorKind::InvalidFilename),
            "{unit:?}: one more is too long"
        );
    }
    let itself = Component::itself();
    assert_eq!((itself.units().len(), itself.bytes()), (0, 0));
    Ok(())
}

/// One `FILE_FULL_DIR_INFO` answer holding `names`, each entry on 8 bytes.
fn listing(names: &[Vec<u16>]) -> Result<Vec<u8>, std::num::TryFromIntError> {
    let mut bytes = Vec::new();
    for (index, name) in names.iter().enumerate() {
        let units: Vec<u8> = name.iter().flat_map(|unit| unit.to_le_bytes()).collect();
        let size = units.len().saturating_add(68).next_multiple_of(8);
        let next = if index.saturating_add(1) == names.len() {
            0
        } else {
            size
        };
        let mut entry = vec![0xee_u8; size];
        entry.splice(0..4, u32::try_from(next)?.to_le_bytes());
        entry.splice(60..64, u32::try_from(units.len())?.to_le_bytes());
        let end = units.len().saturating_add(68);
        entry.splice(68..end, units);
        bytes.extend(entry);
    }
    Ok(bytes)
}

/// What [`entries`] offered: each name, or `None` for one that nothing takes.
fn offered(answer: &[u8]) -> io::Result<Vec<Option<String>>> {
    let mut seen = Vec::new();
    let more = entries(answer, |name| {
        seen.push(name.map(str::to_owned));
        true
    })?;
    assert!(more, "nothing asked to stop");
    Ok(seen)
}

/// Catches a name lost, `.` reported, a lone surrogate or a name no call takes
/// returned, and a stop that is not obeyed.
#[test]
fn sim_wide_a_listing_reads_back_name_by_name() -> Outcome {
    let mut names: Vec<Vec<u16>> = [".", "..", "a", "\u{1f600}.txt", "nul", "trailing."]
        .iter()
        .map(|name| name.encode_utf16().collect())
        .collect();
    names.push(vec![0xd800]);
    let answer = listing(&names)?;
    let want = [Some("a"), Some("\u{1f600}.txt"), None, None, None];
    assert_eq!(offered(&answer)?, want.map(|name| name.map(str::to_owned)));
    let mut calls = 0_u32;
    let more = entries(&answer, |_name| {
        calls += 1;
        false
    })?;
    assert_eq!((more, calls), (false, 1), "the first refusal ends it");
    Ok(())
}

/// Catches a step to the next entry that is followed to anything but an entry: every
/// step inside the answer, onto its end, past it, and the largest there are.
#[test]
fn sim_wide_a_listing_step_reaches_an_entry_or_is_refused() -> Outcome {
    let names = ["one", "two"].map(|name| name.encode_utf16().collect::<Vec<u16>>());
    let whole = listing(&names)?;
    assert_eq!(whole.len(), 160, "two entries of 80 bytes");
    let [one, two] = ["one", "two"].map(|name| Some(name.to_owned()));
    for step in (0..=240).chain([i32::MAX.unsigned_abs(), u32::MAX]) {
        let mut answer = whole.clone();
        answer.splice(0..4, step.to_le_bytes());
        let read = offered(&answer).map_err(|error| error.kind());
        let want = match step {
            0 => Ok(vec![one.clone()]),
            80 => Ok(vec![one.clone(), two.clone()]),
            _ => Err(io::ErrorKind::InvalidData),
        };
        assert_eq!(read, want, "a step of {step}");
    }
    Ok(())
}

/// The bytes of a reparse point: `tag`, then its body.
fn point(tag: u32, body: &[u8]) -> Result<Vec<u8>, std::num::TryFromIntError> {
    let mut bytes = tag.to_le_bytes().to_vec();
    bytes.extend(u16::try_from(body.len())?.to_le_bytes());
    bytes.extend([0, 0]);
    bytes.extend(body);
    Ok(bytes)
}

/// A symlink (`flags` set) or a junction to `target`, its printed name first, so
/// that a reader of the wrong pair answers "shown".
fn link(target: &str, flags: Option<u32>) -> Result<Vec<u8>, std::num::TryFromIntError> {
    let wide = |text: &str| -> Vec<u8> { text.encode_utf16().flat_map(u16::to_le_bytes).collect() };
    let (shown, stored) = (wide("shown"), wide(target));
    let mut body = Vec::new();
    for size in [shown.len(), stored.len(), 0, shown.len()] {
        body.extend(u16::try_from(size)?.to_le_bytes());
    }
    let tag = match flags {
        Some(flags) => {
            body.extend(flags.to_le_bytes());
            0xA000_000C
        }
        None => 0xA000_0003,
    };
    body.extend(shown);
    body.extend(stored);
    point(tag, &body)
}

/// Catches the printed name read for the stored one, the kernel's prefix left
/// on, and a relative target rewritten.
#[test]
fn sim_wide_a_link_target_is_the_name_the_kernel_follows() -> Outcome {
    let read = |bytes: &[u8]| target(bytes).map(|units| String::from_utf16_lossy(&units));
    assert_eq!(read(&link(r"\??\C:\there", None)?)?, r"\\?\C:\there");
    assert_eq!(read(&link(r"\??\C:\there", Some(0))?)?, r"\\?\C:\there");
    assert_eq!(read(&link(r"..\there", Some(1))?)?, r"..\there");
    assert_eq!(read(&link(r"\??\odd", Some(1))?)?, r"\??\odd");
    let kind = |bytes: &[u8]| target(bytes).err().map(|error| error.kind());
    let cases = [
        (point(0x9000_001A, &[0; 32])?, io::ErrorKind::InvalidInput),
        (point(0xA000_0010, &[0; 32])?, io::ErrorKind::Unsupported),
        (point(0xA000_000C, &[0xff; 32])?, io::ErrorKind::InvalidData),
        (vec![3, 0], io::ErrorKind::InvalidData),
    ];
    for (bytes, want) in cases {
        assert_eq!(kind(&bytes), Some(want), "{bytes:x?}");
    }
    Ok(())
}

/// Catches a damaged answer that panics, never ends, or yields a name that is
/// not one plain component: seeded bytes changed and tails cut.
#[test]
fn sim_wide_a_damaged_answer_is_refused_or_reads_inside_itself() -> Outcome {
    let names: Vec<Vec<u16>> = ["one", "two", "three.txt"]
        .iter()
        .map(|name| name.encode_utf16().collect())
        .collect();
    let whole = [
        listing(&names)?,
        link(r"\??\C:\there", None)?,
        link("there", Some(1))?,
    ];
    for seed in SWEEP_SEEDS.into_iter().chain(0..SEEDS) {
        let mut draw = Seeded::from_seed(seed);
        for bytes in &whole {
            let mut damaged = bytes.clone();
            for _ in 0..=draw.below(4)? {
                let at = draw.index(damaged.len())?;
                if let Some(byte) = damaged.get_mut(at) {
                    *byte = u8::try_from(draw.below(256)?)?;
                }
            }
            if draw.below(3)? == 0 {
                damaged.truncate(draw.index(damaged.len())?);
            }
            let mut steps = 0_usize;
            let read = entries(&damaged, |name| {
                steps += 1;
                assert!(
                    name.is_none_or(|name| refusal(name) != Some(io::ErrorKind::InvalidInput)),
                    "seed {seed:#x}: {name:?} was offered"
                );
                true
            });
            assert!(steps <= damaged.len(), "seed {seed:#x}: it moves forward");
            if let Err(error) = read {
                assert_eq!(error.kind(), io::ErrorKind::InvalidData, "seed {seed:#x}");
            }
            if let Ok(units) = target(&damaged) {
                let found = units.len() * 2;
                assert!(found <= damaged.len(), "seed {seed:#x}: inside the answer");
            }
        }
    }
    Ok(())
}
