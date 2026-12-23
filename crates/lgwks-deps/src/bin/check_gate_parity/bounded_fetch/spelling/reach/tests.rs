use std::collections::BTreeSet;
use std::error::Error;

use lgwks_std::seeded::Seeded;

use super::{CLOSERS, Mark, Scan, acts, hits, stirs};

/// The lines the scan of `marks` names with every char read and none passed over.
fn every_char(marks: &[Mark]) -> BTreeSet<usize> {
    let mut found = BTreeSet::new();
    let mut scan = Scan::new(marks, &mut found);
    for (at, mark) in marks.iter().enumerate() {
        scan.step(at, *mark);
    }
    found
}

/// The marks of `text`, whose line breaks count lines from 1.
fn marked(text: &str) -> Vec<Mark> {
    let mut line = 1_usize;
    let mut marks = Vec::new();
    for ch in text.chars() {
        marks.push(Mark { ch, line });
        line = line.saturating_add(usize::from(ch == '\n'));
    }
    marks
}

/// The pieces a seeded text is built from: the letters of the name in each case,
/// every opener, closer and dropped char, expansions, slots and plain filler.
const PIECES: [&str; 40] = [
    "c", "u", "r", "l", "C", "U", "R", "L", "curl", "CuRl", "\"", "'", "$", "{", "}", "(", ")",
    "*", "?", "[", "]", "`", "|", ",", "/", "@", "!", "+", "\n", " ", "x", "-", "\\", "${x:-",
    "$x", "c?", "[c]", "{c,C}", "?(c)", "ab",
];

/// The chars the scan passes over with no state held are exactly those no step
/// of it acts on: the closers, and each char `acts` takes but `u`, `r` and `l`.
#[test]
fn stirs_is_what_the_scan_acts_on() {
    for code in 0..0x300_u32 {
        let Some(ch) = char::from_u32(code) else {
            continue;
        };
        let acted = (acts(ch) && !"uUrRlL".contains(ch)) || CLOSERS.contains(&ch);
        assert_eq!(stirs(ch), acted, "{ch:?}");
    }
}

/// The scan that passes over idle chars names the lines the scan of every char
/// names, over seeded texts of every opener, closer and name letter, and the
/// seeds do reach texts that name a line.
#[test]
fn sim_a_scan_that_skips_idle_chars_names_the_same_lines() -> Result<(), Box<dyn Error>> {
    let mut named = 0_u32;
    for seed in 0..4096_u64 {
        let mut stream = Seeded::from_seed(seed);
        let mut text = String::new();
        for _ in 0..stream.index(48)? {
            text.push_str(
                PIECES
                    .get(stream.index(PIECES.len())?)
                    .ok_or("a draw past the pieces")?,
            );
        }
        let marks = marked(&text);
        let mut skipping = BTreeSet::new();
        hits(&marks, &mut skipping);
        assert_eq!(skipping, every_char(&marks), "seed {seed}: {text:?}");
        named += u32::from(!skipping.is_empty());
    }
    assert!(named > 100, "{named} seeds name a line");
    Ok(())
}
