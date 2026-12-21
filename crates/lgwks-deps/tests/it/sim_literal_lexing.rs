//! The one Rust lexer both repository gates read code through, driven by their commands (#1270).
//!
//! A seed writes a source file out of pieces whose nature it knows: code the gate must
//! see, and strings, raw strings, byte and C strings, characters and comments the gate must
//! read as nothing, however much they look like code. The oracle is the generator, which
//! knows what each piece is, so no case mirrors the lexer's own branches. Every fixture
//! must come out of a gate run byte for byte as it went in.

use crate::directory_fixture::Fixture;
use crate::sim::Rng;
use std::collections::BTreeSet;
use std::error::Error;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

/// The error type for fixture setup and command runs.
type TestResult = Result<(), Box<dyn Error>>;

/// A tree as a run left it: each path under the root, with its bytes when it is a file.
pub(crate) type Tree = Vec<(String, Option<Vec<u8>>)>;

/// The call the unwrap lane bans, spelled in two pieces so this file never holds it.
const BANNED_CALL: &str = concat!(".unw", "rap()");

/// Text the std-first audit must read as nothing wherever a literal or a comment spells it.
const AUDIT_BAIT: [&str; 5] = [
    "canary::bait();",
    "pub fn leak() {}",
    "use ghost_crate::Bait;",
    "mod canary {}",
    "\nuse ghost_crate::Bait;\ncanary::bait();\npub fn leak() {}\n",
];

/// Text the unwrap lane must read as nothing: gates that would exempt, and braces that would end one.
const GATE_BAIT: [&str; 5] = [
    "#[cfg(test)] mod tests {",
    "#![cfg(test)]",
    "} } }",
    "{ { {",
    "\n#[cfg(test)]\nmod tests {\n",
];

/// What may stand between two pieces of a line when nothing has to balance.
const FREE_SEPS: [&str; 10] = [" ", " ", "(", ", ", " = ", "[", "{ ", "!", "&", " | "];

/// What may stand between two pieces of a line when every bracket must stay balanced.
const BALANCED_SEPS: [&str; 6] = [" ", " ", ", ", " = ", "&", " | "];

/// Body parts of a cooked string: every escape is whole, so the body never ends inside one.
const ESCAPED: [&str; 14] = [
    "a",
    " ",
    "\\\"",
    "\\\\",
    "\\n",
    "'",
    "a//",
    "/*",
    "*/",
    "{",
    "}",
    "\\\n",
    "\u{e9}",
    "\u{1F600}",
];

/// Body parts of a raw string: a backslash is just a backslash, and a quote is a quote.
const RAW: [&str; 14] = [
    "a", " ", "\\", "\\\\", "'", "a//", "/*", "\n", "{", "}", "r", "br", "cr", "\u{e9}",
];

/// Parts of a block comment, which knows nothing of quotes, and whose nested openers pair off.
const COMMENTED: [&str; 11] = [
    "\"",
    "'",
    "a//",
    "/* nested */",
    "r#\"",
    "{",
    "}",
    "\n",
    "\u{e9}",
    "br\"",
    "c\\\"",
];

/// Parts of a line comment.
const NOTED: [&str; 7] = ["\"", "'", "r#\"", "/*", "\"unterminated", "don't", "\u{e9}"];

/// Every character literal worth the name, each of which hides a quote or a brace or neither.
const CHARS: [&str; 22] = [
    "'x'",
    "'\"'",
    "'\\''",
    "'\\\\'",
    "'\\n'",
    "'\\\"'",
    "'\\u{22}'",
    "'\u{e9}'",
    "'{'",
    "'}'",
    "'/'",
    "'*'",
    "'#'",
    "b'x'",
    "b'\"'",
    "b'\\''",
    "b'{'",
    "'\\x7f'",
    "'\\u{1F600}'",
    "'\u{1F600}'",
    "'\\\\\\''",
    "b'\\\\'",
];

/// Code no gate has anything to say about, which is full of lifetimes and words that end in a prefix.
const NOISE: [&str; 12] = [
    "let value = 1 + 2;",
    "fn f<'a, 'b>(left: &'a str, right: &'b str) -> &'a str { left }",
    "let name: &'static str = \"\";",
    "'outer: loop { break 'outer; }",
    "fn lt<'br, 'cr, 'r>(a: &'br u8, b: &'cr u8, c: &'r u8) {}",
    "let (b, c, r, br, cr) = (1, 2, 3, 4, 5);",
    "let r#type = r#br + r#cr;",
    "let pair = ('a', 'b');",
    "match code { 'a'..='z' => 1, _ => 2 }",
    "call::<'a>();",
    "#[derive(Debug)]",
    "let wide = '\u{e9}';",
];

/// Real reaches of an undeclared crate the audit must name.
const CANARY: [&str; 3] = [
    "canary::go();",
    "let _ = canary::go();",
    "canary::go(); canary::go();",
];

/// The line comment openers.
const NOTES: [&str; 4] = ["// ", "/// ", "//! ", "//// "];

/// A seeded source file under construction, and the lines whose code a gate must see.
struct Source {
    /// Every draw.
    rng: Rng,
    /// The text so far.
    text: String,
    /// The lines that hold real code.
    seen: BTreeSet<usize>,
    /// What joins two pieces of a line.
    seps: &'static [&'static str],
    /// The text every hidden piece may carry.
    bait: &'static [&'static str],
    /// Whether a statement ends in CRLF.
    crlf: bool,
}

impl Source {
    /// An empty file for `seed`.
    fn new(seed: u64, seps: &'static [&'static str], bait: &'static [&'static str]) -> Self {
        let mut rng = Rng::new(seed);
        let crlf = rng.coin();
        Self {
            rng,
            text: String::new(),
            seen: BTreeSet::new(),
            seps,
            bait,
            crlf,
        }
    }

    /// A draw below `bound`.
    fn below(&mut self, bound: usize) -> Result<usize, Box<dyn Error>> {
        Ok(usize::try_from(self.rng.below(u32::try_from(bound)?))?)
    }

    /// An element of `table`.
    fn choose(&mut self, table: &[&'static str]) -> Result<&'static str, Box<dyn Error>> {
        Ok(self.rng.pick(table).copied().ok_or("a table is empty")?)
    }

    /// The 1-based line the next character lands on.
    fn line(&self) -> usize {
        self.text.matches('\n').count().saturating_add(1)
    }

    /// Up to `most` parts of `table`, joined.
    fn repeated(&mut self, table: &[&'static str], most: usize) -> Result<String, Box<dyn Error>> {
        let mut out = String::new();
        for _ in 0..self.below(most.saturating_add(1))? {
            out.push_str(self.choose(table)?);
        }
        Ok(out)
    }

    /// One bait text.
    fn bait(&mut self) -> Result<&'static str, Box<dyn Error>> {
        let table = self.bait;
        self.choose(table)
    }

    /// A cooked string, byte string or C string.
    fn cooked(&mut self) -> Result<String, Box<dyn Error>> {
        let prefix = self.choose(&["", "b", "c"])?;
        let front = self.repeated(&ESCAPED, 4)?;
        let bait = self.bait()?;
        let back = self.repeated(&ESCAPED, 2)?;
        Ok(format!("{prefix}\"{front} {bait} {back}\""))
    }

    /// A raw string, byte string or C string with up to three hashes, whose body may end in a backslash.
    fn raw(&mut self) -> Result<String, Box<dyn Error>> {
        let prefix = self.choose(&["", "b", "c"])?;
        let hashes = self.below(4)?;
        let fence = "#".repeat(hashes);
        let mut body = String::new();
        for _ in 0..self.below(5)? {
            if hashes > 0 && self.below(3)? == 0 {
                body.push('"');
                body.push_str(&"#".repeat(self.below(hashes)?));
            } else {
                body.push_str(self.choose(&RAW)?);
            }
        }
        body.push(' ');
        body.push_str(self.bait()?);
        body.push_str(self.choose(&RAW)?);
        Ok(format!("{prefix}r{fence}\"{body}\"{fence}"))
    }

    /// A block comment, whose quotes and openers are no business of anyone's.
    fn block(&mut self) -> Result<String, Box<dyn Error>> {
        let inside = self.repeated(&COMMENTED, 4)?;
        let bait = self.bait()?;
        Ok(format!("/* {inside} {bait} */"))
    }

    /// A line comment, which ends the statement it stands in.
    fn note(&mut self) -> Result<String, Box<dyn Error>> {
        let opener = self.choose(&NOTES)?;
        let inside = self.repeated(&NOTED, 3)?;
        let bait = self.bait()?.replace('\n', " ");
        Ok(format!("{opener}{inside} {bait}"))
    }

    /// One piece, hidden from every gate, that is not a line comment.
    fn hidden(&mut self) -> Result<String, Box<dyn Error>> {
        match self.below(4)? {
            0 => self.cooked(),
            1 => self.raw(),
            2 => Ok(self.choose(&CHARS)?.to_owned()),
            _ => self.block(),
        }
    }

    /// One statement of up to four pieces on its own line.
    ///
    /// `real` lets it hold code the audit must name: a reach of `canary`, or, at the
    /// head of the line, a `use` of `ghost_crate`.
    fn statement(&mut self, real: bool) -> Result<(), Box<dyn Error>> {
        let pieces = self.below(4)?.saturating_add(1);
        for index in 0..pieces {
            if index > 0 {
                let separator = self.choose(self.seps)?;
                self.text.push_str(separator);
            }
            let last = index.saturating_add(1) == pieces;
            let piece = match self.below(9)? {
                0 | 1 => self.cooked()?,
                2 => self.raw()?,
                3 => self.hidden()?,
                4 if real => {
                    self.seen.insert(self.line());
                    self.choose(&CANARY)?.to_owned()
                }
                5 if real && index == 0 => {
                    self.seen.insert(self.line());
                    "use ghost_crate::Thing;".to_owned()
                }
                6 if last => self.note()?,
                _ => self.choose(&NOISE)?.to_owned(),
            };
            self.text.push_str(&piece);
        }
        self.text.push_str(if self.crlf { "\r\n" } else { "\n" });
        Ok(())
    }

    /// Up to `most` statements.
    fn statements(&mut self, most: usize, real: bool) -> Result<(), Box<dyn Error>> {
        for _ in 0..self.below(most.saturating_add(1))? {
            self.statement(real)?;
        }
        Ok(())
    }
}

/// Every file of `root` and its bytes, directories included, in path order.
pub(crate) fn snapshot(root: &Path) -> Result<Tree, Box<dyn Error>> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(&directory)? {
            let path = entry?.path();
            let name = path.strip_prefix(root)?.display().to_string();
            let kind = fs::symlink_metadata(&path)?.file_type();
            if kind.is_symlink() {
                let target = format!("-> {}", fs::read_link(&path)?.display());
                found.push((name, Some(target.into_bytes())));
            } else if kind.is_dir() {
                found.push((name, None));
                pending.push(path);
            } else {
                found.push((name, Some(fs::read(&path)?)));
            }
        }
    }
    found.sort();
    Ok(found)
}

/// Runs `program` with `arguments` the way a Director's shell would, none of a hook's redirects set.
pub(crate) fn run(program: &str, arguments: &[&Path]) -> Result<Output, Box<dyn Error>> {
    let mut command = Command::new(program);
    command.args(arguments);
    for name in crate::redirecting_env::REDIRECTING_ENV {
        command.env_remove(name);
    }
    Ok(command.output()?)
}

/// What a finding names: the line of the generated file, when it names that file at all.
fn named_lines(stderr: &str) -> (BTreeSet<usize>, Vec<String>) {
    let mut lines = BTreeSet::new();
    let mut strays = Vec::new();
    for finding in stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        if finding.ends_with("finding(s):") {
            continue;
        }
        let number = finding
            .strip_prefix("crates/demo/src/lib.rs:")
            .map(|rest| {
                rest.chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
            })
            .and_then(|digits| digits.parse::<usize>().ok());
        match number {
            Some(line) => {
                lines.insert(line);
            }
            None => strays.push(finding.to_owned()),
        }
    }
    (lines, strays)
}

/// A workspace of one crate, `demo`, that approves `canary` and declares nothing.
fn audit_workspace(root: &Path, library: &str) -> std::io::Result<()> {
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/demo\"]\n",
    )?;
    fs::create_dir_all(root.join("crates/demo/src"))?;
    fs::write(
        root.join("crates/demo/Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
    )?;
    fs::create_dir(root.join("contract"))?;
    fs::write(
        root.join("contract/APPROVED.toml"),
        "[[approved]]\ncrate = \"canary\"\nallowed_consumers = \"demo\"\n",
    )?;
    fs::write(
        root.join("contract/PUBLIC_SURFACE.toml"),
        "[ceilings]\n\n[examples]\n",
    )?;
    fs::write(root.join("crates/demo/src/lib.rs"), library)
}

/// Whether the audit of a seeded file names exactly the lines whose code the file holds.
fn audit_of(seed: u64) -> TestResult {
    let mut source = Source::new(seed, &FREE_SEPS, &AUDIT_BAIT);
    let real = seed.checked_rem(4) != Some(0);
    source.statements(30, real)?;
    let fixture = Fixture::claim(&std::env::temp_dir(), "lgwks-lexing-audit")?;
    let root = fixture.path();
    audit_workspace(root, &source.text)?;
    let before = snapshot(root)?;
    let output = run(env!("CARGO_BIN_EXE_check-std-first"), &[root])?;
    let (stdout, stderr) = (
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
    );
    let (named, strays) = named_lines(&stderr);
    let story = format!("seed {seed}\n{stderr}\n--- the source ---\n{}", source.text);
    assert_eq!(named, source.seen, "the lines the audit named; {story}");
    assert!(
        strays.is_empty(),
        "findings about nothing the file holds: {strays:?}; {story}"
    );
    if source.seen.is_empty() {
        assert_eq!(
            output.status.code(),
            Some(0),
            "a file with no code to name passes; {story}"
        );
        assert!(
            stdout.starts_with("std-first holds: 1 source file(s) across 1 crate(s)"),
            "the verdict line: {stdout}; {story}"
        );
    } else {
        assert_eq!(
            output.status.code(),
            Some(1),
            "a reach the audit names is a refusal; {story}"
        );
        assert!(
            !stdout.contains("std-first holds"),
            "a refusal does not also certify: {stdout}"
        );
    }
    assert_eq!(
        snapshot(root)?,
        before,
        "the audit leaves the tree as it found it; {story}"
    );
    Ok(())
}

/// A workspace of one crate whose library is `library`, with one lane: the unwrap scan.
fn lane_workspace(root: &Path, library: &str) -> std::io::Result<()> {
    fs::create_dir(root.join("scripts"))?;
    fs::write(
        root.join("scripts/gate-lanes.toml"),
        "[[lane]]\nid = \"unwrap-scan\"\nsurfaces = \"local\"\nbuiltin = \"unwrap-scan\"\n",
    )?;
    fs::create_dir_all(root.join("crates/demo/src"))?;
    fs::write(root.join("crates/demo/src/lib.rs"), library)
}

/// The lines the unwrap lane named in `output`, whatever the lane printed around them.
fn unwrap_hits(output: &str) -> BTreeSet<usize> {
    let mut found = BTreeSet::new();
    for piece in output
        .split("unwrap outside tests: crates/demo/src/lib.rs:")
        .skip(1)
    {
        let digits: String = piece.chars().take_while(char::is_ascii_digit).collect();
        if let Ok(line) = digits.parse::<usize>() {
            found.insert(line);
        }
    }
    found
}

/// The file the seed writes, and the one line of it the unwrap lane must refuse, if any.
fn unwrap_library(seed: u64) -> Result<(String, Option<usize>), Box<dyn Error>> {
    let mut source = Source::new(seed, &BALANCED_SEPS, &GATE_BAIT);
    let variant = seed.checked_rem(3).ok_or("no variant")?;
    source.statements(6, false)?;
    let shipped = format!("fn shipped() {{ value{BANNED_CALL}; }}\n");
    if variant == 2 {
        source
            .text
            .push_str("const NOTE: &str = \"#[cfg(test)] mod tests {\";\n");
        source.text.push_str(
            "// #![cfg(test)]\nconst RAW: &str = r#\"\n#[cfg(test)]\nmod tests {\n\"#;\n",
        );
        source.statements(8, false)?;
        let line = source.line();
        source.text.push_str(&shipped);
        return Ok((source.text, Some(line)));
    }
    source.text.push_str("#[cfg(test)]\nmod tests {\n");
    source.statements(10, false)?;
    let inside = format!("fn inside() {{ value{BANNED_CALL}; }}\n");
    source.text.push_str(&inside);
    source.statements(10, false)?;
    source.text.push_str("}\n");
    source.statements(6, false)?;
    if variant == 0 {
        return Ok((source.text, None));
    }
    let line = source.line();
    source.text.push_str(&shipped);
    Ok((source.text, Some(line)))
}

/// Whether the unwrap lane exempts exactly the items that really are gated on `cfg(test)`.
fn lane_of(seed: u64) -> TestResult {
    let (library, expected) = unwrap_library(seed)?;
    let fixture = Fixture::claim(&std::env::temp_dir(), "lgwks-lexing-lane")?;
    let root = fixture.path();
    lane_workspace(root, &library)?;
    let before = snapshot(root)?;
    let output = run(
        env!("CARGO_BIN_EXE_ci-local"),
        &[
            Path::new("--root"),
            root,
            Path::new("--lane"),
            Path::new("unwrap-scan"),
        ],
    )?;
    let shown = format!(
        "{}{}",
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?
    );
    let story = format!("seed {seed}\n{shown}\n--- the source ---\n{library}");
    let named = unwrap_hits(&shown);
    match expected {
        None => {
            assert_eq!(
                output.status.code(),
                Some(0),
                "every call is inside a real test module; {story}"
            );
            assert!(
                shown.contains("unwrap-scan: pass"),
                "the lane says it passed; {story}"
            );
        }
        Some(line) => {
            assert_eq!(
                output.status.code(),
                Some(1),
                "a shipped call is a refusal; {story}"
            );
            assert_eq!(
                named,
                BTreeSet::from([line]),
                "the one shipped call, by its line; {story}"
            );
        }
    }
    assert_eq!(
        snapshot(root)?,
        before,
        "the lane leaves the tree as it found it; {story}"
    );
    Ok(())
}

/// A raw or C string whose body ends in a backslash, and the block comments and
/// characters a lexer that loses its place there would then swallow, hid the code
/// after them from the audit, or the closing brace of a test module from the unwrap lane.
#[test]
fn sim_a_literal_never_passes_for_code_nor_code_for_a_literal_in_the_std_first_audit() -> TestResult
{
    for seed in 0..48_u64 {
        audit_of(seed)?;
    }
    Ok(())
}

/// A string that spells `#[cfg(test)] mod tests {`, or a brace in a raw C string, exempts nothing;
/// a real test module exempts what it holds and not the shipped call after it.
#[test]
fn sim_only_a_real_test_item_exempts_a_call_from_the_unwrap_lane() -> TestResult {
    for seed in 0..36_u64 {
        lane_of(seed)?;
    }
    Ok(())
}

/// A person pastes a script into a raw string, a message into a string, an old block into a
/// comment, and the last line of it starts with two slashes and carries the closing quote: the
/// code after it is still code, and the audit names the reach that follows.
#[test]
fn sim_a_literal_closed_on_a_line_that_starts_with_slashes_does_not_blind_the_audit() -> TestResult
{
    for (opener, closer) in [
        ("let text = \"", "\";"),
        ("let text = r#\"", "\"#;"),
        ("let text = c\"", "\";"),
        ("let text = br##\"", "\"##;"),
        ("/*", "*/"),
    ] {
        let library = format!("{opener}\n// the end of it{closer}\ncanary::go();\n");
        let fixture = Fixture::claim(&std::env::temp_dir(), "lgwks-lexing-slashes")?;
        let root = fixture.path();
        audit_workspace(root, &library)?;
        let output = run(env!("CARGO_BIN_EXE_check-std-first"), &[root])?;
        let stderr = String::from_utf8(output.stderr)?;
        let (named, strays) = named_lines(&stderr);
        let story = format!("{opener:?} ... {closer:?}\n{stderr}\n--- the source ---\n{library}");
        assert_eq!(
            named,
            BTreeSet::from([3]),
            "the reach after the literal; {story}"
        );
        assert!(strays.is_empty(), "and nothing else: {strays:?}; {story}");
        assert_eq!(output.status.code(), Some(1), "is a refusal; {story}");
    }
    Ok(())
}

/// The lines the audit names in a one-file crate holding `library`, and the exit code.
fn audit_named(library: &str) -> Result<(BTreeSet<usize>, Option<i32>), Box<dyn Error>> {
    let fixture = Fixture::claim(&std::env::temp_dir(), "lgwks-lexing-words")?;
    let root = fixture.path();
    audit_workspace(root, library)?;
    let output = run(env!("CARGO_BIN_EXE_check-std-first"), &[root])?;
    let (named, _) = named_lines(&String::from_utf8(output.stderr)?);
    Ok((named, output.status.code()))
}

/// A word that ends in `r`, `br` or `cr` is a word, and what follows it is read for what it is;
/// the same letters alone, after a bracket, a comma, a space or an equals sign, open a raw
/// string that hides everything up to its closing quote and hashes.
#[test]
fn sim_a_word_that_ends_in_a_raw_prefix_is_a_word_to_the_audit() -> TestResult {
    for word in [
        "mycr",
        "mybr",
        "myr",
        "abr",
        "acr",
        "xbr",
        "\u{3b1}cr",
        "\u{3b1}br",
        "_cr",
        "_br",
        "x1cr",
        "r2r",
    ] {
        let library = format!("{word}#\"x\" canary::go(); \"#;\n");
        let (named, code) = audit_named(&library)?;
        assert_eq!(
            named,
            BTreeSet::from([1]),
            "{word} is a word, so the reach after it is code; {library}"
        );
        assert_eq!(code, Some(1), "{word}: a reach is a refusal");
    }
    for prefix in ["r", "br", "cr"] {
        let library = format!("{prefix}#\"x\" canary::go(); \"#;\n");
        let (named, code) = audit_named(&library)?;
        assert_eq!(
            named,
            BTreeSet::new(),
            "{prefix} at the first byte of a file opens a raw string; {library}"
        );
        assert_eq!(code, Some(0), "{prefix} at the first byte: nothing to name");
        for before in ["", " ", "(", "=", ",", "[", "!", "&", "\n"] {
            let library = format!("let text ={before}{prefix}#\"x\" canary::go(); \"#;\n");
            let (named, code) = audit_named(&library)?;
            assert_eq!(
                named,
                BTreeSet::new(),
                "{prefix} after {before:?} opens a raw string; {library}"
            );
            assert_eq!(code, Some(0), "{prefix} after {before:?}: nothing to name");
        }
    }
    Ok(())
}

/// Every white space of the Rust Reference (Pattern_White_Space), and every lifetime that ends in
/// a raw prefix, directly before a literal: the reach after the literal is code the audit names.
#[test]
fn sim_white_space_or_a_lifetime_before_a_literal_hides_no_code() -> TestResult {
    for space in [
        "\t", "\n", "\u{b}", "\u{c}", "\r", " ", "\u{85}", "\u{200e}", "\u{200f}", "\u{2028}",
        "\u{2029}",
    ] {
        for prefix in ["r", "br", "cr"] {
            let library = format!("let text ={space}{prefix}#\" \" \"#; canary::go(); // \"\n");
            let line = 1_usize.saturating_add(library.matches('\n').count().saturating_sub(1));
            let (named, _) = audit_named(&library)?;
            assert_eq!(
                named,
                BTreeSet::from([line]),
                "{prefix} after {space:?}: {library}"
            );
        }
    }
    for lifetime in ["'r", "'br", "'cr", "'acr", "'_r"] {
        let library = format!("m!({lifetime}\"\\\" \"); canary::go(); // \"\n");
        let (named, _) = audit_named(&library)?;
        assert_eq!(
            named,
            BTreeSet::from([1]),
            "{lifetime} is a lifetime, then a plain string: {library}"
        );
    }
    Ok(())
}

/// A decomposed accent is part of a word in Rust, so a raw prefix after one is still a word.
#[test]
fn sim_a_word_with_a_combining_mark_before_a_raw_prefix_is_still_a_word() -> TestResult {
    for word in ["e\u{301}cr", "e\u{301}br", "e\u{301}r", "a\u{20d1}cr"] {
        let library = format!("{word}#\"x\" canary::go(); \"#;\n");
        let (named, _) = audit_named(&library)?;
        assert_eq!(
            named,
            BTreeSet::from([1]),
            "{word:?} is a word, so the reach after it is code; {library}"
        );
    }
    Ok(())
}

/// A seed names one file, so one seed names one verdict: replaying it names the same lines.
#[test]
fn sim_a_seed_replays_the_same_file_and_so_the_same_verdict() -> TestResult {
    for seed in [3_u64, 14, 15, 92] {
        let mut first = Source::new(seed, &FREE_SEPS, &AUDIT_BAIT);
        let mut second = Source::new(seed, &FREE_SEPS, &AUDIT_BAIT);
        first.statements(30, true)?;
        second.statements(30, true)?;
        assert_eq!(first.text, second.text, "seed {seed} writes one file");
        assert_eq!(
            first.seen, second.seen,
            "seed {seed} expects one set of lines"
        );
    }
    Ok(())
}
