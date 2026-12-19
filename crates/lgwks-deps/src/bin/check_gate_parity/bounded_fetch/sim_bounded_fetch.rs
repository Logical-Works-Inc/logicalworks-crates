//! Rule 12 against careless authors and patient attackers. A seeded sweep writes
//! the one bounded spelling every way its grammar allows, in every frame a step
//! puts it in, and the checker must pass each draw. Then it breaks each draw one
//! way at a time, and the checker must name the draw's line and no other. Fixed
//! cases hold the shapes past review rounds found: hidden names, swallowed
//! options, and quotes, comments and joins across lines.
//!
//! Source: run 45910843702, where one job's kache fetch hung 120 s on a 504 and
//! the run walled at 323 s with every test green. The draw is
//! `lgwks_std::seeded`, so a failing seed replays exactly.

use std::collections::BTreeSet;
use std::fmt;
use std::path::Path;

use lgwks_std::seeded::{DrawError, Seeded};

use super::{committed_problems, problems};
use crate::ParityError;

/// Seeds each sweep draws.
const SEEDS: u64 = 512;

/// Quoted values the grammar takes in every value place.
const VALUES: [&str; 7] = [
    "\"u\"",
    "'https://example.invalid/a.tar.gz'",
    "\"${GITHUB_API_URL}/repos/${GITHUB_REPOSITORY}/actions/runs/1?per_page=100\"",
    "\"Authorization: Bearer ${TOKEN}\"",
    "\"${lock#./}?ref=${BASE_SHA}\"",
    "\"$1\"",
    "'lgwks-gate (ci)'",
];

/// What a step puts before the command and after it on its line.
const FRAMES: [(&str, &str); 7] = [
    ("", ""),
    ("          ", ""),
    ("x=\"$(", " | tr -d ' ')\""),
    ("if true && ", "; then echo ok; fi"),
    ("newest() { ", " | jq -er .x; }"),
    ("a | ", " || exit 1"),
    ("(", ")"),
];

/// Values the grammar refuses, each for its own reason.
const BAD_VALUES: [&str; 15] = [
    "u",
    "\"\"",
    "\"a\\\"b\"",
    "\"a\\b\"",
    "'a\"b'",
    "\"it's\"",
    "\"x{a,b}\"",
    "\"x[1-9]\"",
    "\"x*\"",
    "\"$(x)\"",
    "\"x`y`\"",
    "\"-m0\"",
    "\"${x:--m0}\"",
    "\"a\nb\"",
    "\"u\"x",
];

/// Words outside the grammar, each a real curl option.
const STRANGERS: [&str; 10] = [
    "-m 0",
    "--max-time 0",
    "--connect-timeout 1",
    "-K \"x\"",
    "--config \"x\"",
    "--next",
    "-:",
    "-e",
    "--mail-rcpt-allowfails",
    "--retry 9",
];

/// Spellings of the name other than the bare lowercase word at a command start.
const NAMES: [&str; 8] = [
    "CURL", "Curl", "bin/curl", "\\curl", "c\"\"url", "cu\\rl", "./curl", "xcurl",
];

/// The ways `broken` breaks a draw.
const WAYS: usize = 13;

/// Why a sweep stopped before its verdict.
#[derive(Debug)]
enum Fault {
    /// A draw had no value to return.
    Draw(DrawError),
    /// A problem message held no line number where `problems` writes it.
    Unread(String),
}

impl From<DrawError> for Fault {
    fn from(cause: DrawError) -> Self {
        Self::Draw(cause)
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Draw(ref cause) => write!(out, "{cause}"),
            Self::Unread(ref problem) => write!(out, "no line number in {problem}"),
        }
    }
}

/// One entry of `from`.
fn pick<'table>(draw: &mut Seeded, from: &[&'table str]) -> Result<&'table str, DrawError> {
    from.get(draw.index(from.len())?)
        .copied()
        .ok_or(DrawError::EmptyRange)
}

/// A count in 1..=`most`.
fn count(draw: &mut Seeded, most: u64) -> Result<String, DrawError> {
    Ok(draw.below(most)?.saturating_add(1).to_string())
}

/// Whether a fair coin lands heads.
fn heads(draw: &mut Seeded) -> Result<bool, DrawError> {
    Ok(draw.index(2)? == 0)
}

/// One draw of the bounded spelling, as the words after the name.
fn spelling(draw: &mut Seeded) -> Result<Vec<String>, DrawError> {
    let mut words: Vec<String> = ["-q", "--globoff", "--max-time"]
        .map(str::to_owned)
        .to_vec();
    words.push(count(draw, 300)?);
    words.extend(["--fail", "--silent", "--show-error"].map(str::to_owned));
    if heads(draw)? {
        words.push("--retry".to_owned());
        words.push(count(draw, 5)?);
        if heads(draw)? {
            words.push("--retry-all-errors".to_owned());
        }
        words.push("--retry-max-time".to_owned());
        words.push(count(draw, 300)?);
    }
    if heads(draw)? {
        words.push("--location".to_owned());
    }
    for _ in 0..draw.index(4)? {
        words.push("--header".to_owned());
        words.push(pick(draw, &VALUES)?.to_owned());
    }
    for option in ["--user-agent", "--output"] {
        if heads(draw)? {
            words.push(option.to_owned());
            words.push(pick(draw, &VALUES)?.to_owned());
        }
    }
    words.push("--".to_owned());
    words.push(pick(draw, &VALUES)?.to_owned());
    Ok(words)
}

/// The command line: `name`, then each of `words` after one or more blanks, in a
/// frame the seed picks.
fn line(draw: &mut Seeded, name: &str, words: &[String]) -> Result<String, DrawError> {
    let (before, after) = FRAMES
        .get(draw.index(FRAMES.len())?)
        .copied()
        .ok_or(DrawError::EmptyRange)?;
    let mut text = format!("{before}{name}");
    for word in words {
        text.push_str(pick(draw, &[" ", "\t", "  ", " \t "])?);
        text.push_str(word);
    }
    text.push_str(after);
    Ok(text)
}

/// The index of the word `want`.
fn position(words: &[String], want: &str) -> Option<usize> {
    words.iter().position(|word| word == want)
}

/// `words` with the word after `key` set to `to`.
fn set_after(words: &mut [String], key: &str, to: &str) {
    if let Some(slot) = position(words, key).and_then(|at| words.get_mut(at.saturating_add(1))) {
        *slot = to.to_owned();
    }
}

/// `words` with the `--max-time T` pair taken out, and the index it held.
fn take_time(words: &mut Vec<String>) -> Option<(usize, String)> {
    let at = position(words, "--max-time")?;
    let time = words.get(at.saturating_add(1))?.clone();
    words.drain(at..at.saturating_add(2));
    Some((at, time))
}

/// `words` broken in the way numbered `way`, which the grammar must refuse.
fn broken(draw: &mut Seeded, way: usize, words: &mut Vec<String>) -> Result<(), DrawError> {
    let last = words.len().saturating_sub(1);
    match way {
        0 => words.retain(|word| word != "-q"),
        1 => words.retain(|word| word != "--globoff"),
        2 => words.retain(|word| word != "--fail"),
        3 => {
            take_time(words);
        }
        4 => {
            let bad = pick(draw, &["0", "301", "020", "1.5", "-1", "1e2", "+5", "999"])?;
            set_after(words, "--max-time", bad);
        }
        5 => {
            if let Some((at, time)) = take_time(words) {
                let form = pick(draw, &["-m ", "--max-time=", "-m", "--max-time  -- "])?;
                words.insert(at, format!("{form}{time}"));
            }
        }
        6 => {
            let at = draw.index(words.len().saturating_add(1))?;
            words.insert(at, pick(draw, &STRANGERS)?.to_owned());
        }
        7 => words
            .push(pick(draw, &["\"v\"", "x", "--max-time 1", "# note", "-- \"u\""])?.to_owned()),
        8 => {
            if position(words, "--retry").is_some() {
                let bad = pick(draw, &["0", "6", "10"])?;
                set_after(words, "--retry", bad);
            } else {
                words.insert(7, "--retry 3".to_owned());
            }
        }
        9 => {
            if let Some(slot) = words.get_mut(last) {
                *slot = pick(draw, &BAD_VALUES)?.to_owned();
            }
        }
        10 => {
            let at = draw.index(last)?.saturating_add(1);
            words.insert(at, "\\\n    ".to_owned());
        }
        11 => {
            if let Some(slot) = words.get_mut(draw.index(last)?) {
                slot.push('\r');
            }
        }
        _ => words.swap(0, 1),
    }
    Ok(())
}

/// The lines `problems` names in `text`, each read back from its message.
fn named(text: &str) -> Result<BTreeSet<usize>, Fault> {
    problems("f.yml", text)
        .iter()
        .map(|problem| {
            let (line, _) = problem
                .strip_prefix("f.yml:")
                .and_then(|rest| rest.split_once(' '))
                .ok_or_else(|| Fault::Unread(problem.clone()))?;
            line.parse::<usize>()
                .map_err(|cause| Fault::Unread(format!("{cause} in {problem}")))
        })
        .collect()
}

/// Every drawn bounded spelling passes, in every frame and blank a step uses.
#[test]
fn sim_bounded_fetch_passes_every_drawn_bounded_spelling() -> Result<(), Fault> {
    for seed in 0..SEEDS {
        let mut draw = Seeded::from_seed(seed);
        let words = spelling(&mut draw)?;
        let text = line(&mut draw, "curl", &words)?;
        let found = named(&format!("steps:\n{text}\nnext\n"))?;
        assert!(found.is_empty(), "seed {seed}: named {found:?} for\n{text}");
    }
    Ok(())
}

/// Every draw broken one way, under its own name or another, is named on its
/// line and no other; the sweep reaches every way.
#[test]
fn sim_bounded_fetch_names_every_drawn_break_on_its_line() -> Result<(), Fault> {
    let mut reached = BTreeSet::new();
    for seed in 0..SEEDS {
        let mut draw = Seeded::from_seed(seed);
        let mut words = spelling(&mut draw)?;
        let way = draw.index(WAYS)?;
        broken(&mut draw, way, &mut words)?;
        let name = if draw.index(4)? == 0 {
            pick(&mut draw, &NAMES)?
        } else {
            "curl"
        };
        let text = line(&mut draw, name, &words)?;
        let found = named(&format!("steps:\n{text}\nnext\n"))?;
        assert_eq!(
            found,
            BTreeSet::from([2]),
            "seed {seed}, way {way}:\n{text}"
        );
        reached.insert(way);
    }
    assert_eq!(reached.len(), WAYS, "the sweep reached only {reached:?}");
    Ok(())
}

/// Every refused value is named in each place the spelling takes a value.
#[test]
fn sim_bounded_fetch_names_each_refused_value_in_each_value_place() -> Result<(), Fault> {
    let head = "curl -q --globoff --max-time 20 --fail --silent --show-error";
    for value in BAD_VALUES {
        for place in ["--header", "--user-agent", "--output"] {
            let text = format!("{head} {place} {value} -- \"u\"");
            assert_eq!(named(&text)?, BTreeSet::from([1]), "{text}");
        }
        let text = format!("{head} -- {value}");
        assert_eq!(named(&text)?, BTreeSet::from([1]), "{text}");
    }
    Ok(())
}

/// Each line is a `curl` a past round let through or nearly did.
const MUST_HIT: [&str; 110] = [
    "$'\\u0063'url x",
    "$'\\U00000063'url x",
    "printf '\\0143'url x",
    "c{{u,x}r,y}l x",
    "[ck][uk][rk][lk] x",
    "c[]t-v]rl x",
    "c{u,{x,y}}rl x",
    "c?(x)url x",
    "c+(x)rl x",
    "c{v..t}rl x",
    "c{t..v..9}rl x",
    "C?RL x",
    "c[!x]rl x",
    "c[t-v]rl x",
    "c[[:alpha:]]rl x",
    "/usr/bin/[c[:digit:]][u[:digit:]][r[:digit:]][l[:digit:]] -fsSL https://example.invalid/x",
    "/usr/bin/[c[:space:]]*[l[:punct:]] x",
    "[c[:nope:]][u[:nope:]]rl x",
    "c[]u]rl x",
    "c[u-]rl x",
    "@(c|x)@(u|x)rl x",
    "x{a,b}{a,b}{a,b}{a,b}{a,b}{a,b}{a,b}{a,b}{a,b}{a,b}{a,b}{a,b}{c,u}rl y",
    "c${x:-u}rl -fsS https://example.invalid/x",
    "c${x:-?}rl x",
    "c${x/#/u}rl x",
    "c${x:+u}rl x",
    "c${x:=u}rl x",
    "c${x:-${y:-u}}rl x",
    "x=$(${{ 'c' }}url -fsS https://example.invalid/x)",
    "echo ${{ curl }}",
    "c$1url x",
    "c$x\\url x",
    "xcurl -q --globoff --max-time 20 --fail --silent --show-error -- \"u\"",
    "'curl' -q --globoff --max-time 20 --fail --silent --show-error -- \"u\"",
    "bin/c${x}?rl x",
    "curl -fsSL https://example.invalid/x",
    "c?rl -q --globoff --max-time 20 --fail --silent --show-error -- \"u\"",
    "cu[r]l x",
    "@(curl) x",
    "{c,x}url x",
    "${{ 'c' }}url x",
    "$'\\x63'url x",
    "CURL x",
    "curl -q --globoff --max-time 0 --fail --silent --show-error -- \"u\"",
    "curl -q --globoff --max-time 301 --fail --silent --show-error -- \"u\"",
    "curl -q --globoff --max-time 020 --fail --silent --show-error -- \"u\"",
    "curl -q --globoff --max-time 20 --fail --silent --show-error --header \"a --max-time 0\" -- \"u\"",
    "curl -q --globoff --max-time 20 --fail --silent --show-error --header \"${x:--m0}\" -- \"u\"",
    "curl -q --globoff --max-time 20 --fail --silent --show-error --header \"$(x)\" -- \"u\"",
    "curl -q --globoff --max-time 20 --fail --silent --show-error -- \"u\" --max-time 0",
    "curl -q --globoff --max-time 20 --fail --silent --show-error --retry 3 -- \"u\"",
    "curl -q --globoff --max-time 20 --fail --silent --show-error -- \"u\"x",
    "x=1 bin/curl -q --globoff --max-time 20 --fail --silent --show-error -- \"u\"",
    "\\curl -q --globoff --max-time 20 --fail --silent --show-error -- \"u\"",
    "echo $'it\\'s #1'; curl -fsSL https://example.invalid/x",
    "cu''rl x",
    "c\\url x",
    "{c..d}url x",
    "bin/c*l x",
    "!(x)url x",
    "\\143url x",
    "curl x",
    "curl -q --globoff --max-time 20 --fail --silent --show-error --header \"a\" \"b\" -- \"u\"",
    "curl -fsSL --mail-rcpt-allowfails -e -m20 https://example.invalid/x",
    "curl -q --globoff --max-time 20 --fail --silent --show-error -- \"u{1,2}\"",
    "curl -q --globoff --max-time 20 --fail --silent --show-error -- \"u\" # note",
    "curl -q --globoff --max-time 20 --fail --silent --show-error -- 'u'\"v\"",
    "cUrL x",
    "curl -q --globoff --max-time 20 --fail --silent --show-error --retry 9 --retry-max-time 20 -- \"u\"",
    "curl -q --globoff --max-time 20 --fail --silent --show-error --output \"-\" -- \"u\"",
    "$(echo c)url x",
    "\"c\"'u'r\\l x",
    "c`true`url x",
    "c${IFS:0:0}url x",
    "curl -q --globoff --max-time 20 --fail --silent --show-error -- \"${{ secrets.X }}\"",
    "curl -q --globoff --max-time 20 --fail --silent --show-error -- \"u\" > \"$(x)\"",
    "curl -q --max-time 20 --fail --silent --show-error -- \"u\"",
    "curl --globoff -q --max-time 20 --fail --silent --show-error -- \"u\"",
    "curl -q --globoff --max-time 20 --fail --silent --show-error --header \"x\" --location -- \"u\"",
    "curl -q --globoff --max-time 20 --fail --silent --show-error -- \"a b\" \"c\"",
    "curl -q --globoff --max-time 20 --fail --silent --show-error -- \"*\"",
    "curl -q --globoff --max-time 20 --fail --silent --show-error -- \"x;$y\"z",
    "echo '`'; c`x`url x",
    "echo '`'; c${x:-u}rl `x`",
    "x=$(c${y}url x)",
    "x=$(c$(true)url x)",
    "x=$( (c${y:+z}url x) )",
    "x=`c\\`true\\`url x`",
    "x=`c\\$(true)url x`",
    "c`true`${x:-u}rl x",
    "c${!x:-u}rl x",
    "c${!}u${x:-r}l x",
    "c['$ux']rl x",
    "c${x:+y}[ux]rl x",
    "c${x/zz/u}rl x",
    "echo '`'; c`x`{u,v}rl x",
    "echo '`'; bin/c`x`?rl x",
    "`x`*rl x",
    "?url x",
    "/usr/bin/[czkwxygjmpZKQXJ][uzkwxygjmpZKQXJ][rzkwxygjmpZKQXJ][lzkwxygjmpZKQXJ] -fsSL https://example.invalid/x",
    "[czkwxygjmpZKQXJ]${x:-}[uzkwxygjmpZKQXJ][rzkwxygjmpZKQXJ][lzkwxygjmpZKQXJ] x",
    "/usr/bin/[![:nope:]][![:nope:]]rl -fsSL https://example.invalid/x",
    "[^[:nope:]]url x",
    "/usr/bin/c[[=u=]]rl -fsSL https://example.invalid/x",
    "/usr/bin/[[.c.]][[.u.]][[.r.]][[.l.]] -fsSL https://example.invalid/x",
    "c[[.a.]-[.z.]]rl x",
    "c[![.a.]-[.b.]]rl x",
    "c[A-z]rl x",
    "c[[=uu=]]rl x",
    "c[[:alpha]rl x",
];

/// Each past escape is named on its own line, alone and among the others.
#[test]
fn sim_bounded_fetch_names_each_past_escape_alone_and_together() -> Result<(), Fault> {
    for case in MUST_HIT {
        assert_eq!(named(case)?, BTreeSet::from([1]), "{case}");
    }
    let want: BTreeSet<usize> = (1..=MUST_HIT.len()).collect();
    assert_eq!(named(&MUST_HIT.join("\n"))?, want, "the cases joined");
    Ok(())
}

/// How bash reads one letter of the name through a bracket form.
#[derive(Clone, Copy, Debug)]
enum Reading {
    /// The form holds the letter in both cases.
    Holds,
    /// The form holds the letter in lower case only, so its negation still admits
    /// the upper case, which a case-blind filesystem finds as the name.
    Lower,
    /// The form holds no letter of the name, in either case.
    Misses,
    /// bash reads the form more than one way, so it is named in either polarity.
    Either,
}

/// Each bracket form, as it reads `letter`: the classes, equivalence classes,
/// collating symbols and ranges bash parses, well formed and not.
fn bracket_forms(letter: char) -> [(String, Reading); 14] {
    let upper = letter.to_ascii_uppercase();
    [
        ("[:alpha:]".to_owned(), Reading::Holds),
        (format!("{letter}{upper}"), Reading::Holds),
        ("[:digit:]".to_owned(), Reading::Misses),
        ("[:nope:]".to_owned(), Reading::Either),
        (format!("[={letter}=]"), Reading::Lower),
        ("[=0=]".to_owned(), Reading::Misses),
        (format!("[.{letter}.]"), Reading::Lower),
        ("[.0.]".to_owned(), Reading::Misses),
        (format!("[.{letter}{letter}.]"), Reading::Either),
        (format!("[={letter}{letter}=]"), Reading::Either),
        ("[:alpha".to_owned(), Reading::Either),
        (format!("{letter}-{letter}"), Reading::Lower),
        ("0-1".to_owned(), Reading::Misses),
        (format!("[.{letter}.]-[.{letter}.]"), Reading::Either),
    ]
}

/// Each bracket form, in each polarity and in the place of each letter, is named
/// exactly when a reading bash gives it admits that letter in either case.
#[test]
fn sim_bounded_fetch_reads_each_bracket_form_in_each_polarity_and_place() -> Result<(), Fault> {
    for (place, letter) in "curl".chars().enumerate() {
        for (form, reading) in bracket_forms(letter) {
            for negation in ["", "!", "^"] {
                let word: String = "curl"
                    .chars()
                    .enumerate()
                    .map(|(at, ch)| {
                        if at == place {
                            format!("[{negation}{form}]")
                        } else {
                            ch.to_string()
                        }
                    })
                    .collect();
                let text = format!("/usr/bin/{word} x");
                let hit = match reading {
                    Reading::Holds => negation.is_empty(),
                    Reading::Misses => !negation.is_empty(),
                    Reading::Lower | Reading::Either => true,
                };
                let want = if hit {
                    BTreeSet::from([1])
                } else {
                    BTreeSet::new()
                };
                assert_eq!(named(&text)?, want, "{text}");
            }
        }
    }
    Ok(())
}

/// A word whose brace lists outgrow the read, or that is longer than the read
/// takes, is named with its own message, not as a `curl`; one that holds no
/// letter of the name and no glob is read without expanding. A long run of `*`
/// is read as one: alone it asks for files in general, before `url` it aims.
#[test]
fn sim_bounded_fetch_names_a_word_too_large_to_read_on_its_own() -> Result<(), Fault> {
    let bomb = format!("x={}url", "{a,b}".repeat(40));
    let json = format!(
        "v='[{}]'",
        "{\"url\":\"a\",\"n\":[1,2],\"m\":{\"k\":3}},".repeat(3000)
    );
    for text in [bomb, json] {
        let found = problems("f.yml", &format!("steps:\n{text}\nnext\n"));
        assert_eq!(found.len(), 1, "{found:?}");
        let only = found
            .first()
            .ok_or_else(|| Fault::Unread("no problem".into()))?;
        assert!(only.starts_with("f.yml:2 "), "{only}");
        assert!(only.contains("expand past what rule 12 reads"), "{only}");
        assert!(!only.contains("outside the one bounded spelling"), "{only}");
    }
    let digits = format!("x={}", "{0,1}".repeat(40));
    assert!(named(&digits)?.is_empty(), "{digits}");
    let stars = "*".repeat(4000);
    assert!(named(&format!("ls {stars}"))?.is_empty(), "stars alone");
    assert!(
        !named(&format!("/usr/bin/{stars}url x"))?.is_empty(),
        "stars before url"
    );
    Ok(())
}

/// Lines that are each the bounded spelling in a real frame, or hold no `curl`.
const PASS: [&str; 13] = [
    "curl -q --globoff --max-time 20 --fail --silent --show-error -- \"u\" && echo ok",
    "ls ** ?? *?* [!0-9a-f]* ./* c$[x]url",
    "sed -E 's/^[[:space:]]*\\[toolchain\\][[:space:]]*(#.*)?$/x/;s/[,c][u]?[r]*[l]/y/'",
    "echo [url x[rl",
    "echo {a,b,c,d,e,f}{a,b,c,d} [ab] ?x",
    "echo a\\\\\ncurl -q --globoff --max-time 20 --fail --silent --show-error -- \"u\"",
    "curl -q --globoff --max-time 20 --fail --silent --show-error -- \"u\"",
    "x=\"$(curl -q --globoff --max-time 20 --fail --silent --show-error --retry 3 --retry-max-time 90 --header \"Authorization: Bearer ${TOKEN}\" -- \"${A}/b?c=1\" | tr -d ' \\n')\"",
    "newest() { curl -q --globoff --max-time 20 --fail --silent --show-error --retry 3 --retry-max-time 90 --user-agent 'lgwks-gate (ci)' -- \"https://example.invalid/api/v1/crates/$1\" | jq -er .x; }",
    "case \"$x\" in ''|*[!0-9a-f]*) echo bad ;; esac",
    "ls * ; rm -f -- *.tmp",
    "curl -q --globoff --max-time 300 --fail --silent --show-error --retry 5 --retry-all-errors --retry-max-time 300 --location --header \"a\" --header \"b\" --user-agent \"c\" --output \"d\" -- \"u\"",
    "curl  -q\t--globoff --max-time 1 --fail --silent --show-error -- \"${lock#./}?ref=${BASE_SHA}\"; echo ok",
];

/// The spellings CI writes pass, alone and together.
#[test]
fn sim_bounded_fetch_passes_the_spellings_ci_writes() -> Result<(), Fault> {
    for case in PASS {
        assert!(named(case)?.is_empty(), "{case}");
    }
    let joined = named(&PASS.join("\n"))?;
    assert!(joined.is_empty(), "the cases joined name lines {joined:?}");
    Ok(())
}

/// Texts over more than one line, and the lines each must be named on.
const ACROSS: [(&str, &[usize]); 11] = [
    ("# see $(\nc${x}url x\n", &[2]),
    ("echo (\nx\n)url; c(\n)url x\n", &[3]),
    ("cu\\\r\nrl x\r\n", &[1]),
    (
        "curl -q --globoff --max-time 20 --fail --silent --show-error -- \"u\"\r\n",
        &[],
    ),
    (
        "curl -q --globoff --max-time 20 --fail --silent --show-error -- \"u\"\r x\n",
        &[1],
    ),
    (
        "curl -q --globoff --max-time 20 --fail --silent --show-error \\\\\n-- \"u\"\n",
        &[1],
    ),
    (
        "curl -q --globoff --max-time 2\\\n0 --fail --silent --show-error -- \"u\"\n",
        &[1],
    ),
    ("cu\\\nrl x\n", &[1]),
    (
        "echo \"line one\n# not a comment\"; curl -fsSL https://example.invalid/x\n",
        &[2],
    ),
    (
        "if [ -n \"$B\" ] && curl -q --globoff --max-time 10 --fail --silent --show-error \\\n    --header \"A: b\" -- \"u\"; then\n  echo ok\nfi\n",
        &[1],
    ),
    (
        "run: >\n  curl -q --globoff --max-time 9 --fail --silent --show-error -- \"u\"\n  # curl x\n",
        &[3],
    ),
];

/// No quote, comment or line join carries the reading from one line to the next.
#[test]
fn sim_bounded_fetch_reads_no_quote_comment_or_join_across_lines() -> Result<(), Fault> {
    for (text, lines) in ACROSS {
        let want: BTreeSet<usize> = lines.iter().copied().collect();
        assert_eq!(named(text)?, want, "{text:?}");
    }
    Ok(())
}

/// Every file of the read set in this repo holds the rule, the hosted kache
/// fetch that walled run 45910843702 among them.
#[test]
fn sim_bounded_fetch_holds_for_every_committed_workflow_action_and_script()
-> Result<(), ParityError> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let found = committed_problems(&root)?;
    assert!(found.is_empty(), "{found:#?}");
    Ok(())
}

/// The walk reads each regular file under `TREES` and refuses a special file by
/// name: a socket is neither read as a file nor skipped.
#[cfg(unix)]
#[test]
fn sim_bounded_fetch_refuses_a_special_file_and_reads_each_regular_one()
-> Result<(), Box<dyn std::error::Error>> {
    let nonce = u64::from_le_bytes(lgwks_std::random::bytes::<8>()?);
    let root = std::env::temp_dir().join(format!("lgwks-r12-{nonce:016x}"));
    std::fs::create_dir_all(root.join(".github/workflows"))?;
    std::fs::create_dir_all(root.join(".github/actions"))?;
    std::fs::create_dir_all(root.join("scripts"))?;
    std::fs::write(
        root.join("scripts/fetch.sh"),
        "curl https://example.invalid/x\n",
    )?;
    let socket = std::os::unix::net::UnixListener::bind(root.join("scripts/a.sock"))?;
    let found = committed_problems(&root);
    drop(socket);
    std::fs::remove_dir_all(&root)?;
    let found = found?;
    assert_eq!(found.len(), 2, "{found:#?}");
    assert!(
        found
            .iter()
            .any(|line| line.contains("scripts/a.sock is a link or a special file")),
        "{found:#?}"
    );
    assert!(
        found.iter().any(|line| line.contains("scripts/fetch.sh")
            && line.contains("outside the one bounded spelling")),
        "{found:#?}"
    );
    Ok(())
}
