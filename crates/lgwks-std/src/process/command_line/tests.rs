//! The command line and the environment block, each read back by a reader that
//! shares nothing with the writer.
//!
//! [`split`] is written from the rules on Microsoft's `CommandLineToArgvW`
//! page: `2n` backslashes and a quotation mark are `n` backslashes and a
//! toggle, `2n + 1` and a quotation mark are `n` backslashes and a literal one,
//! any other backslash is itself, and white space ends an argument outside
//! quotation marks. Where the page says nothing it answers `None`, so a line
//! that relies on one splitter's habit fails here.

use super::{TextRefusal, command_line, environment_block, folded};
use crate::seeded::{DrawError, Seeded};

/// What a test returns: any failure, named.
type Outcome = Result<(), Box<dyn std::error::Error>>;

/// Seeds per family.
const SEEDS: u64 = 4_096;

/// `text` as UTF-16 units.
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// `units` as text a failure can show.
fn shown(units: &[u16]) -> String {
    String::from_utf16_lossy(units)
}

/// The command line for `program` and `arguments`.
fn line_of(program: &str, arguments: &[Vec<u16>]) -> Result<Vec<u16>, TextRefusal> {
    command_line(&wide(program), arguments.iter().map(Vec::as_slice))
}

/// The arguments a program reads from `line`, its own name first.
fn split(line: &[u16]) -> Option<Vec<Vec<u16>>> {
    let text = line.strip_suffix(&[0])?;
    if text.contains(&0) {
        return None;
    }
    let mut units = text.iter().copied().peekable();
    // The program is a path: a path holds no quotation mark to escape.
    if units.next() != Some(0x22) {
        return None;
    }
    let mut program = Vec::new();
    loop {
        match units.next()? {
            0x22 => break,
            unit => program.push(unit),
        }
    }
    let mut arguments = vec![program];
    loop {
        let mut apart = false;
        while units
            .next_if(|&unit| unit == 0x20 || unit == 0x09)
            .is_some()
        {
            apart = true;
        }
        if units.peek().is_none() {
            return Some(arguments);
        }
        if !apart {
            return None;
        }
        let mut argument = Vec::new();
        let mut quoted = false;
        loop {
            let mut backslashes = 0_usize;
            while units.next_if(|&unit| unit == 0x5C).is_some() {
                backslashes = backslashes.saturating_add(1);
            }
            let next = units.peek().copied();
            if next == Some(0x22) {
                units.next();
                argument.extend(std::iter::repeat_n(0x5C, backslashes.checked_div(2)?));
                if !backslashes.is_multiple_of(2) {
                    argument.push(0x22);
                } else {
                    // The page gives two marks in a row no meaning, but for
                    // the pair that is an empty argument.
                    if quoted && units.peek() == Some(&0x22) {
                        return None;
                    }
                    quoted = !quoted;
                }
                continue;
            }
            argument.extend(std::iter::repeat_n(0x5C, backslashes));
            match next {
                None if quoted => return None,
                Some(0x20 | 0x09) if !quoted => break,
                None => break,
                Some(unit) => {
                    units.next();
                    argument.push(unit);
                }
            }
        }
        arguments.push(argument);
    }
}

/// The reader against the page's three rules, so it can judge the writer.
#[test]
fn the_reference_splitter_follows_the_documented_rules() {
    for (line, expected) in [
        ("\"p\"", Some(vec!["p"])),
        ("\"p\" a  b\t c ", Some(vec!["p", "a", "b", "c"])),
        ("\"p\" \"a b\" c", Some(vec!["p", "a b", "c"])),
        (r#""p" "a\\" b"#, Some(vec!["p", r"a\", "b"])),
        (r#""p" "a\\\"b""#, Some(vec!["p", r#"a\"b"#])),
        (r#""p" a\\b \c"#, Some(vec!["p", r"a\\b", r"\c"])),
        (r#""p" "" x"#, Some(vec!["p", "", "x"])),
        (r#""p" "a\" b"#, None),
        (r#""p" "a""b""#, None),
        (r#""p"a"#, None),
    ] {
        let mut text = wide(line);
        text.push(0);
        let expected = expected.map(|list| list.into_iter().map(wide).collect::<Vec<_>>());
        assert_eq!(split(&text), expected, "{line}");
    }
}

/// The exact text for the shapes that go wrong most often.
#[test]
fn an_argument_is_quoted_only_where_the_splitter_needs_it() -> Outcome {
    for (argument, expected) in [
        ("plain", "plain"),
        (r"C:\dir\", r"C:\dir\"),
        ("", r#""""#),
        ("two words", r#""two words""#),
        ("a\tb", "\"a\tb\""),
        (r"C:\my dir\", r#""C:\my dir\\""#),
        (r#"say "hi""#, r#""say \"hi\"""#),
        (r#"\""#, r#""\\\"""#),
        ("%PATH%&^|", "%PATH%&^|"),
    ] {
        let line = line_of(r"C:\a b\p.exe", &[wide(argument)])?;
        let expected = format!("\"C:\\a b\\p.exe\" {expected}\0");
        assert_eq!(shown(&line), expected, "{argument}");
    }
    Ok(())
}

/// Every argument of up to six units over the four that interact comes back
/// whole, between two neighbours it could swallow.
#[test]
fn every_short_argument_comes_back_whole() -> Outcome {
    let mut layer: Vec<Vec<u16>> = vec![Vec::new()];
    let mut judged = 0_usize;
    for _ in 0..=6 {
        let mut longer = Vec::new();
        for argument in layer {
            let arguments = [wide("x"), argument, wide("y z")];
            let line = line_of("p", &arguments)?;
            let mut expected = vec![wide("p")];
            expected.extend(arguments.iter().cloned());
            assert_eq!(split(&line), Some(expected), "{}", shown(&line));
            judged = judged.saturating_add(1);
            let [_, argument, _] = arguments;
            for unit in wide("a\\\" ") {
                let mut next = argument.clone();
                next.push(unit);
                longer.push(next);
            }
        }
        layer = longer;
    }
    assert_eq!(judged, 5_461, "4^0 + 4^1 + .. + 4^6 arguments were judged");
    Ok(())
}

/// Units an argument draws from: the four that interact, twice as likely, then
/// others a splitter could mistake, a letter outside ASCII and half a pair.
const UNITS: [u16; 14] = [
    0x5C, 0x22, 0x20, 0x09, 0x5C, 0x22, 0x20, 0x61, 0x3D, 0x0A, 0x0B, 0x27, 0xE9, 0xD800,
];

/// A seeded text over [`UNITS`], shorter than `bound`.
fn text(rng: &mut Seeded, bound: u64) -> Result<Vec<u16>, DrawError> {
    let mut units = Vec::new();
    for _ in 0..rng.below(bound)? {
        let at = rng.index(UNITS.len())?;
        units.extend(UNITS.get(at));
    }
    Ok(units)
}

/// Any argument list comes back whole.
#[test]
fn sim_command_line_reads_back_as_its_arguments() -> Outcome {
    for seed in 0..SEEDS {
        let mut rng = Seeded::from_seed(seed);
        let mut arguments = Vec::new();
        for _ in 0..rng.below(8)? {
            arguments.push(text(&mut rng, 16)?);
        }
        let line = line_of(r"C:\Program Files\p.exe", &arguments)?;
        let mut expected = vec![wide(r"C:\Program Files\p.exe")];
        expected.append(&mut arguments);
        assert_eq!(split(&line), Some(expected), "seed {seed}");
    }
    Ok(())
}

/// What cannot arrive whole is refused by name, and the length bound counts
/// the closing NUL.
#[test]
fn a_command_line_that_cannot_arrive_whole_is_refused() {
    for (program, argument, expected) in [
        ("p\"q", "a", TextRefusal::QuoteInProgram),
        ("p\0q", "a", TextRefusal::NulInArgument),
        ("p", "a\0b", TextRefusal::NulInArgument),
    ] {
        assert_eq!(
            line_of(program, &[wide(argument)]),
            Err(expected),
            "{program:?} {argument:?}"
        );
    }
    // `"p" ` and the NUL are five units.
    let longest = vec![0x61; 32_762];
    assert_eq!(
        line_of("p", std::slice::from_ref(&longest)).map(|line| line.len()),
        Ok(32_767),
        "the longest line is taken"
    );
    assert_eq!(
        line_of("p", &[longest, Vec::new()]),
        Err(TextRefusal::CommandLineTooLong),
        "one more argument is not"
    );
    assert_eq!(
        line_of("p", &[vec![0x61; 32_763]]),
        Err(TextRefusal::CommandLineTooLong),
        "nor is one more unit"
    );
}

/// A variable as text: its name and its value.
type Variable<'text> = (&'text str, &'text str);

/// A change as text: a name and its new value, or `None` to remove it.
type Change<'text> = (&'text str, Option<&'text str>);

/// The block for `inherited` and `changes`.
fn block_of(inherited: &[Variable<'_>], changes: &[Change<'_>]) -> Result<Vec<u16>, TextRefusal> {
    let inherited: Vec<_> = inherited
        .iter()
        .map(|&(name, value)| (wide(name), wide(value)))
        .collect();
    let changes: Vec<_> = changes
        .iter()
        .map(|&(name, value)| (wide(name), value.map(wide)))
        .collect();
    environment_block(
        inherited
            .iter()
            .map(|pair| (pair.0.as_slice(), pair.1.as_slice())),
        changes
            .iter()
            .map(|pair| (pair.0.as_slice(), pair.1.as_deref())),
    )
}

/// The variables a process reads from `block`: each up to its NUL, its name up
/// to the first `=` past the first unit. `None` for a block that is not closed
/// or holds anything past its end.
fn variables(block: &[u16]) -> Option<Vec<(String, String)>> {
    if *block == [0, 0] {
        return Some(Vec::new());
    }
    let body = block.strip_suffix(&[0, 0])?;
    body.split(|&unit| unit == 0)
        .map(|variable| {
            let at = variable.iter().skip(1).position(|&unit| unit == 0x3D)?;
            let (name, value) = variable.split_at_checked(at.checked_add(1)?)?;
            Some((shown(name), shown(value.strip_prefix(&[0x3D])?)))
        })
        .collect()
}

/// `list` as owned pairs.
fn owned(list: &[Variable<'_>]) -> Vec<(String, String)> {
    list.iter()
        .map(|&(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

/// A shell's environment with a caller's changes: `cmd.exe`'s drive variables
/// stay in front, the caller's `PATH` replaces the inherited `Path`.
#[test]
fn a_change_replaces_the_inherited_variable_whatever_its_case() -> Outcome {
    let block = block_of(
        &[
            ("windir", r"C:\Windows"),
            ("Path", "old"),
            ("=C:", r"C:\work"),
            ("TEMP", "t"),
            ("Été", "1"),
        ],
        &[
            ("PATH", Some("new=1")),
            ("temp", None),
            ("ABSENT", None),
            ("éTÉ", Some("2")),
            ("Alpha", Some("")),
        ],
    )?;
    let expected = owned(&[
        ("=C:", r"C:\work"),
        ("Alpha", ""),
        ("Path", "new=1"),
        ("windir", r"C:\Windows"),
        ("Été", "2"),
    ]);
    assert_eq!(variables(&block), Some(expected), "{}", shown(&block));
    assert_eq!(
        block_of(&[("A", "1"), ("a", "2")], &[])?,
        wide("A=1\0\0"),
        "the parent's first spelling stays"
    );
    assert_eq!(block_of(&[("A", "1")], &[("a", None)])?, [0, 0], "empty");
    Ok(())
}

/// Each variable that would read back as another is refused by name.
#[test]
fn a_variable_that_reads_back_as_another_is_refused() {
    let refusals: [(&[Change<'_>], TextRefusal); 8] = [
        (&[("", Some("v"))], TextRefusal::EmptyName),
        (&[("", None)], TextRefusal::EmptyName),
        (&[("A=B", Some("v"))], TextRefusal::EqualsInName),
        (&[("=C:=", Some("v"))], TextRefusal::EqualsInName),
        (&[("A\0B", Some("v"))], TextRefusal::NulInVariable),
        (&[("A", Some("v\0w"))], TextRefusal::NulInVariable),
        (
            &[("Path", Some("1")), ("PATH", Some("2"))],
            TextRefusal::ChangedTwice,
        ),
        (
            &[("Path", Some("1")), ("PATH", None)],
            TextRefusal::ChangedTwice,
        ),
    ];
    for (changes, expected) in refusals {
        assert_eq!(block_of(&[], changes), Err(expected), "{changes:?}");
    }
    assert_eq!(
        block_of(&[("A=B", "v")], &[]),
        Err(TextRefusal::EqualsInName),
        "an inherited variable is held to the same rules"
    );
}

/// Folding is per unit: a letter with no single upper case, one that would
/// become ASCII, and half a surrogate pair each stay.
#[test]
fn folding_maps_single_units_and_never_into_ascii() {
    for (from, to) in [
        ("aZ=9", "AZ=9"),
        ("éÿж", "ÉŸЖ"),
        ("ßıſ", "ßıſ"),
        ("\u{10428}", "\u{10428}"),
    ] {
        assert_eq!(folded(&wide(from)), wide(to), "{from}");
    }
    assert_eq!(folded(&[0xD800, 0x61]), [0xD800, 0x41], "half a pair stays");
}

/// Names a seeded environment draws from, several equal but for case.
const NAMES: [&str; 12] = [
    "=C:", "=c:", "PATH", "Path", "path", "a", "A", "a_b", "AB", "Z", "z1", "[",
];

/// Any environment and changes read back as a model with no map and no fold
/// table: a list searched with ASCII case ignored.
#[test]
fn sim_environment_block_reads_back_sorted_and_merged() -> Outcome {
    let values = ["", "1", "x=y", " spaced ", "=", "é"];
    let mut twice = 0_u64;
    for seed in 0..SEEDS {
        let mut rng = Seeded::from_seed(seed);
        let mut draw = |list: &[&'static str]| -> Result<&'static str, Box<dyn std::error::Error>> {
            let at = rng.index(list.len())?;
            Ok(list.get(at).copied().ok_or("a draw past its list")?)
        };
        let mut inherited = Vec::new();
        let mut changes: Vec<Change<'_>> = Vec::new();
        while draw(&["more", "more", "more", "more", "stop"])? == "more" {
            inherited.push((draw(&NAMES)?, draw(&values)?));
        }
        while draw(&["more", "more", "stop"])? == "more" {
            let removes = draw(&["set", "set", "remove"])? == "remove";
            let value = draw(&values)?;
            changes.push((draw(&NAMES)?, (!removes).then_some(value)));
        }

        let mut model: Vec<Variable<'_>> = Vec::new();
        for &(name, value) in &inherited {
            if !model.iter().any(|held| held.0.eq_ignore_ascii_case(name)) {
                model.push((name, value));
            }
        }
        let mut repeated = false;
        for (index, &(name, change)) in changes.iter().enumerate() {
            let earlier = changes.iter().take(index);
            repeated |= earlier
                .into_iter()
                .any(|held| held.0.eq_ignore_ascii_case(name));
            let spelling = model
                .iter()
                .find(|held| held.0.eq_ignore_ascii_case(name))
                .map_or(name, |held| held.0);
            model.retain(|held| !held.0.eq_ignore_ascii_case(name));
            model.extend(change.map(|value| (spelling, value)));
        }
        model.sort_by_key(|held| held.0.to_ascii_uppercase());

        let block = block_of(&inherited, &changes);
        if repeated {
            assert_eq!(block, Err(TextRefusal::ChangedTwice), "seed {seed}");
            twice = twice.saturating_add(1);
            continue;
        }
        assert_eq!(variables(&block?), Some(owned(&model)), "seed {seed}");
    }
    assert!(
        twice > 100 && twice < SEEDS.saturating_sub(100),
        "both answers were drawn: {twice} of {SEEDS} changed a name twice"
    );
    Ok(())
}
