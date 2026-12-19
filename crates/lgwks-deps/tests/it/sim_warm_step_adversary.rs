//! The warm step over files and years the first families did not draw (#1365, #1371).
//!
//! Source: the risk review of #1371. Requirement proved: a warm of any real nightly
//! changes the date of a toolchain file of any bytes and no other byte, and a year no
//! nightly ever had is refused in words before it touches the file. The oracles are
//! built here from the parts of each file, never read back from the action.

use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim::Rng;
use crate::warm_world::{Scratch, days_in, name_set, real_date, warm_in};

/// Up to `most` bytes of 1 to 255 drawn, less the ones in `skip`.
fn bytes_upto(rng: &mut Rng, most: u32, skip: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let count = rng.between(0, most);
    for _ in 0..count {
        let Ok(byte) = u8::try_from(rng.between(1, 255)) else {
            continue;
        };
        if !skip.contains(&byte) {
            out.push(byte);
        }
    }
    out
}

/// A toolchain file of every byte but NUL and the file a warm of `value` must leave.
fn torture_file(rng: &mut Rng, value: &str) -> Result<(Vec<u8>, Vec<u8>), Failure> {
    let mut before = Vec::new();
    let mut after = Vec::new();
    let endings: [&[u8]; 2] = [b"\n", b"\r\n"];
    for _ in 0..rng.between(0, 4) {
        let mut text = b"#".to_vec();
        text.extend(bytes_upto(rng, 24, b"\n"));
        text.extend_from_slice(rng.pick_named("endings", &endings)?);
        before.extend_from_slice(&text);
        after.extend_from_slice(&text);
    }
    // rustup reads `channel` only inside `[toolchain]`, so the warm rewrites it there.
    let header = rng.pick_named("endings", &endings)?;
    for part in [&mut before, &mut after] {
        part.extend_from_slice(b"[toolchain]");
        part.extend_from_slice(header);
    }
    let blanks: [&[u8]; 4] = [b"", b" ", b"\t", b"\x0b\x0c"];
    let lead = *rng.pick_named("lead", &blanks)?;
    let gap_a = *rng.pick_named("gap", &blanks)?;
    let gap_b = *rng.pick_named("gap", &blanks)?;
    let quote = *rng.pick_named("quote", b"\"'")?;
    let old = bytes_upto(rng, 20, &[b'\n', quote]);
    let mut tail = Vec::new();
    if rng.coin() {
        tail.extend_from_slice(b" # ");
        tail.extend(bytes_upto(rng, 16, b"\n"));
    }
    tail.extend_from_slice(rng.pick_named("endings", &endings)?);
    let mut head = Vec::new();
    head.extend_from_slice(lead);
    head.extend_from_slice(b"channel");
    head.extend_from_slice(gap_a);
    head.push(b'=');
    head.extend_from_slice(gap_b);
    head.push(quote);
    before.extend_from_slice(&head);
    after.extend_from_slice(&head);
    before.extend_from_slice(&old);
    after.extend_from_slice(value.as_bytes());
    for part in [&mut before, &mut after] {
        part.push(quote);
        part.extend_from_slice(&tail);
    }
    for _ in 0..rng.between(0, 4) {
        let mut text = if rng.coin() {
            b"channel = \"left-alone\"".to_vec()
        } else {
            b"#".to_vec()
        };
        text.extend(bytes_upto(rng, 24, b"\n"));
        // The last line may have no end at all.
        let last = rng.chance(200);
        if !last {
            text.push(b'\n');
        }
        before.extend_from_slice(&text);
        after.extend_from_slice(&text);
        if last {
            break;
        }
    }
    Ok((before, after))
}

#[test]
fn sim_a_warm_keeps_every_byte_of_a_toolchain_file_but_the_date() -> Result<(), Failure> {
    // The story: a toolchain file a human saved in an editor with a legacy codepage in a
    // comment, tabs and form feeds before the key, a trailing comment, a second channel in
    // another table and no newline at the end; the warm rewrites one value and nothing
    // else, leaves no litter, and says the nightly in GITHUB_OUTPUT.
    replay_sweep("sim_a_warm_keeps_every_byte", 40, |rng, trace| {
        let value = format!("nightly-{}", real_date(rng));
        let (file, want) = torture_file(rng, &value)?;
        let scratch = Scratch::new("adv-bytes")?;
        let warmed = warm_in(&scratch, Some(&file), &value)?;
        trace.record(&value);
        let said = &warmed.said;
        if !warmed.ok {
            return refuse(format!("{value} refused on {file:?}: {said}"));
        }
        if warmed.file.as_deref() != Some(want.as_slice()) {
            return refuse(format!(
                "from {file:?} the warm left {:?}, wanted {want:?}",
                warmed.file
            ));
        }
        if warmed.out != format!("toolchain={value}\n") {
            return refuse(format!("the output is {:?}", warmed.out));
        }
        if warmed.names != name_set(&["out", "rust-toolchain.toml"]) {
            return refuse(format!("the checkout holds {:?}", warmed.names));
        }
        Ok(())
    })
}

#[test]
fn sim_a_typo_year_is_refused_as_no_dated_nightly() -> Result<(), Failure> {
    // The story: `nightly-0226-12-14` for `nightly-2026-12-14`, a thumb on the 0 key or a
    // paste from a diff. The calendar has that day; Rust never had that nightly. The warm
    // must refuse in words, change no file and write no output, not rewrite
    // rust-toolchain.toml to a toolchain every job then fails to install.
    let original = b"[toolchain]\nchannel = \"nightly-2026-11-12\"\n";
    let mut rng = Rng::new(7);
    let mut cases = vec![
        "nightly-0226-12-14".to_owned(),
        "nightly-0000-01-01".to_owned(),
        "nightly-0000-02-29".to_owned(),
        "nightly-0999-12-31".to_owned(),
    ];
    for _ in 0..8 {
        let year = rng.between(0, 2013);
        let month = rng.between(1, 12);
        let day = rng.between(1, days_in(year, month));
        cases.push(format!("nightly-{year:04}-{month:02}-{day:02}"));
    }
    for asked in cases {
        let scratch = Scratch::new("adv-year")?;
        let warmed = warm_in(&scratch, Some(original.as_slice()), &asked)?;
        let said = &warmed.said;
        assert!(!warmed.ok, "{asked} was taken: {said}");
        assert!(
            said.contains("::error::toolchain must be a dated nightly such as nightly-YYYY-MM-DD"),
            "{asked}: refused for the wrong reason: {said}"
        );
        assert_eq!(warmed.file.as_deref(), Some(original.as_slice()), "{asked}");
        assert_eq!(warmed.out, "", "{asked}");
        assert_eq!(
            warmed.names,
            name_set(&["out", "rust-toolchain.toml"]),
            "{asked}"
        );
    }
    Ok(())
}

#[test]
fn sim_the_century_rule_of_the_leap_day_is_kept_in_both_directions() -> Result<(), Failure> {
    // The story: a person warms nightly-2100-02-29 or nightly-1900-02-29 because every
    // fourth year has one; the calendar skips those centuries, while 2400 keeps it (2000
    // kept it too, but predates the first dated nightly of 2014).
    // Both directions are asserted on the day itself and the day after it.
    let original = b"[toolchain]\nchannel = \"nightly-2026-11-12\"\n";
    let cases = [
        ("nightly-2000-02-29", false),
        ("nightly-2400-02-29", true),
        ("nightly-2024-02-29", true),
        ("nightly-2028-02-29", true),
        ("nightly-1900-02-29", false),
        ("nightly-2100-02-29", false),
        ("nightly-2200-02-29", false),
        ("nightly-2025-02-29", false),
        ("nightly-2000-02-30", false),
        ("nightly-2024-04-31", false),
        ("nightly-2024-11-31", false),
        ("nightly-2024-12-31", true),
        ("nightly-2024-12-32", false),
        ("nightly-2024-00-10", false),
        ("nightly-2024-13-10", false),
        ("nightly-2024-05-00", false),
    ];
    for (asked, real) in cases {
        let scratch = Scratch::new("adv-leap")?;
        let warmed = warm_in(&scratch, Some(original.as_slice()), asked)?;
        let said = &warmed.said;
        if real {
            assert!(warmed.ok, "{asked} is a real day and was refused: {said}");
            assert_eq!(warmed.out, format!("toolchain={asked}\n"), "{asked}");
            let want = format!("[toolchain]\nchannel = \"{asked}\"\n");
            assert_eq!(warmed.file.as_deref(), Some(want.as_bytes()), "{asked}");
        } else {
            assert!(!warmed.ok, "{asked} is no day and was taken: {said}");
            assert!(
                said.contains(
                    "::error::toolchain must be a dated nightly such as nightly-YYYY-MM-DD"
                ),
                "{asked}: refused for the wrong reason: {said}"
            );
            assert_eq!(warmed.file.as_deref(), Some(original.as_slice()), "{asked}");
            assert_eq!(warmed.out, "", "{asked}");
        }
    }
    Ok(())
}

#[test]
fn sim_a_toolchain_file_that_is_a_directory_is_refused_as_no_file_to_warm() -> Result<(), Failure> {
    // The story: a checkout step left a directory where the file belongs, or a symlink
    // dangled. The warm names the one thing missing, in its own words, not a bare `cat`
    // error from the middle of the rewrite, and writes no output.
    let scratch = Scratch::new("adv-dir")?;
    std::fs::create_dir(scratch.root.join("rust-toolchain.toml"))?;
    let warmed = warm_in(&scratch, None, "nightly-2026-12-14")?;
    let said = &warmed.said;
    assert!(!warmed.ok, "{said}");
    assert!(
        said.contains("::error::there is no rust-toolchain.toml to warm"),
        "refused for the wrong reason: {said}"
    );
    assert_eq!(warmed.out, "", "{said}");
    assert_eq!(
        warmed.names,
        name_set(&["out", "rust-toolchain.toml"]),
        "{said}"
    );
    Ok(())
}
