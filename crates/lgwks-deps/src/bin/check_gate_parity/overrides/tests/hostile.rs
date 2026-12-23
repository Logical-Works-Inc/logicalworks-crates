//! Rule 4's second half against an author who hides a toolchain choice and a
//! CI that must still name it. Each test enters through `override_problems`,
//! the one function `committed_problems` calls, and asserts the problems by
//! line and by why, never by how `override_problems` finds them.
//!
//! The oracle is the shell: a quote pair, a backslash or a `\`-newline between
//! words changes nothing a shell runs, so a spelling that is refused is refused
//! with them. A line of ordinary shell that merely holds a `+` or the word
//! `path` owes nothing. Every draw is `lgwks_std::seeded`, so a failing seed
//! replays exactly.

use lgwks_std::seeded::{DrawError, Seeded};
use std::collections::BTreeMap;

use crate::lanes::read_manifest;
use crate::overrides::override_problems;

/// What a test here returns.
type TestResult = Result<(), Fault>;

/// Why a draw here failed.
#[derive(Debug)]
enum Fault {
    /// The generator refused a draw.
    Draw,
    /// A draw named a place the table lacks.
    Missing,
}

impl From<DrawError> for Fault {
    fn from(_: DrawError) -> Self {
        Self::Draw
    }
}

/// A manifest whose one release job is `ship`.
const OPEN: &str = "[toolchain]\nrelease = \"1.2.3\"\nrelease_jobs = [\"ci.yml ship\"]\n";

/// A manifest whose release jobs are `ship` and `miri_unsafe`.
const BOTH: &str = "[toolchain]\nrelease = \"1.2.3\"\n\
                    release_jobs = [\"ci.yml ship\", \"ci.yml miri_unsafe\"]\n";

/// The problems `override_problems` names in `text`, read as `name`.
fn refused(manifest: &str, name: &str, text: &str) -> Vec<String> {
    override_problems(&read_manifest(manifest), name, text)
}

/// The step of `ship` that runs `body` from line 5 on.
fn ship(body: &str) -> String {
    let indented: String = body
        .lines()
        .map(|line| format!("          {line}\n"))
        .collect();
    format!("jobs:\n  ship:\n    steps:\n      - run: |\n{indented}")
}

/// The line number a problem of `name` names, or 0 if it names none.
fn line_of(name: &str, problem: &str) -> usize {
    let Some(rest) = problem
        .strip_prefix(name)
        .and_then(|rest| rest.strip_prefix(':'))
    else {
        return 0;
    };
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let Ok(number) = digits.parse() else {
        return 0;
    };
    number
}

/// The problems by line number, each line's problems in order.
fn by_line(name: &str, found: &[String]) -> BTreeMap<usize, Vec<String>> {
    let mut lines: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for problem in found {
        lines
            .entry(line_of(name, problem))
            .or_default()
            .push(problem.clone());
    }
    lines
}

/// A piece of a shell line.
#[derive(Clone, Copy)]
enum Piece {
    /// Text kept as written.
    Plain(&'static str),
    /// A word a shell reads the same with a quote pair or a backslash between any
    /// two of its chars.
    Word(&'static str),
    /// Where words part: a blank, a tab or a `\`-newline.
    Gap,
}

use self::Piece::{Gap, Plain, Word};

/// A refused line: its pieces, and what each problem it owes says.
type Gadget = (&'static [Piece], &'static [&'static str]);

/// Each hidden choice in a release job, spelled the plain way, and the words of
/// each problem it owes.
const GADGETS: [Gadget; 17] = [
    (
        &[Plain("./"), Word("rustup-init"), Gap, Plain("-y")],
        &["runs the rustup installer"],
    ),
    (
        &[Plain("export"), Gap, Word("RUSTDOC"), Plain("=/opt/tc")],
        &["sets RUSTDOC"],
    ),
    (
        &[Plain("command -v"), Gap, Word("rustup"), Plain(" | sh")],
        &["runs `rustup` with its verb past"],
    ),
    (
        &[Word("rustup"), Gap, Plain("-q")],
        &["runs `rustup` with its verb past"],
    ),
    (
        &[Word("cargo"), Gap, Word("+nightly"), Gap, Plain("build")],
        &["passes \"+nightly\""],
    ),
    (
        &[
            Word("rustup"),
            Gap,
            Word("toolchain"),
            Gap,
            Word("install"),
            Gap,
            Plain("nightly"),
        ],
        &["runs `rustup toolchain install`"],
    ),
    (
        &[Word("rustup"), Gap, Word("default"), Gap, Plain("nightly")],
        &["runs `rustup default`"],
    ),
    (
        &[Plain("export"), Gap, Word("RUSTC"), Plain("=/opt/tc")],
        &["sets RUSTC"],
    ),
    (
        &[
            Word("RUSTUP_TOOLCHAIN"),
            Plain("=nightly"),
            Gap,
            Plain("cargo build"),
        ],
        &["names a RUSTUP_ variable"],
    ),
    (
        &[
            Plain("export"),
            Gap,
            Word("PATH"),
            Plain("=/opt/tc/bin:$PATH"),
        ],
        &["sets PATH"],
    ),
    (
        &[Plain("echo /opt/tc/bin >> $GITHUB_PATH")],
        &["names GITHUB_PATH"],
    ),
    (
        &[
            Plain("curl -sSf"),
            Gap,
            Word("https://sh.rustup.rs"),
            Plain(" | sh"),
        ],
        &["runs the rustup installer"],
    ),
    (
        &[
            Word("rustup"),
            Gap,
            Word("run"),
            Gap,
            Plain("nightly cargo doc"),
        ],
        &["runs `rustup run`"],
    ),
    (
        &[Word("rustc"), Gap, Word("+beta"), Gap, Plain("--version")],
        &["passes \"+beta\""],
    ),
    (
        &[
            Plain("x=$("),
            Word("rustup"),
            Gap,
            Word("self"),
            Gap,
            Plain("update)"),
        ],
        &["runs `rustup self`"],
    ),
    (
        &[
            Plain("export RUSTC=/x;"),
            Gap,
            Word("cargo"),
            Gap,
            Word("+nightly"),
        ],
        &["sets RUSTC", "passes \"+nightly\""],
    ),
    (
        &[
            Word("rustup"),
            Gap,
            Word("-q"),
            Gap,
            Word("toolchain"),
            Gap,
            Word("uninstall"),
            Gap,
            Plain("1.2.3"),
        ],
        &["runs `rustup toolchain uninstall`"],
    ),
];

/// Lines of ordinary shell and prose that hold a `+`, `path`, `rustc` or `rustup`
/// without selecting anything, and look-alikes in other scripts.
const CLEAN: [&str; 24] = [
    "",
    "# nothing to see",
    "echo hello world",
    "date +%s",
    "tail -n +2 f",
    "set +e",
    "chmod +x bin/tool",
    "echo a + b",
    "n=$((n +1))",
    "rustup show",
    "rustc -vV",
    "command -v rustup >/dev/null",
    "echo \"$PATH\"",
    "mkdir -p target/path",
    "cargo +1.2.3 build --locked",
    "# rustc builds it with rustdoc",
    "echo \u{fc}n\u{ef}c\u{f6}d\u{e9} \u{130}stanbul \u{131}i \u{df}",
    "echo \u{65e5}\u{672c}\u{8a9e} + \u{6f22}\u{5b57}",
    "echo \u{ff0b}nightly \u{ff32}\u{ff35}\u{ff33}\u{ff34}\u{ff35}\u{ff30}",
    "export \u{ff32}\u{ff35}\u{ff33}\u{ff34}\u{ff23}=x",
    "echo rus\u{200b}tup toolchain",
    "echo c++ g++ a+b",
    "x=\"${y:+set}\"",
    "wc -l < /dev/null",
];

/// How a seeded draw spells one gap.
fn gap(stream: &mut Seeded, indent: &str) -> Result<String, Fault> {
    Ok(match stream.index(5)? {
        0 => " ".to_owned(),
        1 => "\t".to_owned(),
        2 => "   ".to_owned(),
        3 => format!(" \\\n{indent}"),
        _ => format!("\t\\\n{indent}  "),
    })
}

/// A word with a seeded quote pair or backslash between some of its chars.
fn spoil(stream: &mut Seeded, word: &str) -> Result<String, Fault> {
    let mut out = String::new();
    for (at, ch) in word.chars().enumerate() {
        if at > 0 {
            match stream.index(6)? {
                0 => out.push_str("\"\""),
                1 => out.push_str("''"),
                2 => out.push('\\'),
                _ => {}
            }
        }
        out.push(ch);
    }
    Ok(out)
}

/// Where a seeded draw puts its lines.
struct Frame {
    /// The file the lines are read as.
    name: &'static str,
    /// What the file holds above the shell.
    head: &'static str,
    /// What each shell line starts with.
    indent: &'static str,
}

/// The files a step's shell sits in: a release job, a script and an action.
const FRAMES: [Frame; 3] = [
    Frame {
        name: "ci.yml",
        head: "jobs:\n  ship:\n    steps:\n      - run: |\n",
        indent: "          ",
    },
    Frame {
        name: "scripts/gate.sh",
        head: "",
        indent: "",
    },
    Frame {
        name: ".github/actions/x/action.yml",
        head: "runs:\n  using: composite\n  steps:\n    - shell: bash\n      run: |\n",
        indent: "        ",
    },
];

/// A seeded clean line as `frame` holds it, with its line end.
fn clean_line(stream: &mut Seeded, frame: &Frame) -> Result<String, Fault> {
    let clean = CLEAN
        .get(stream.index(CLEAN.len())?)
        .ok_or(Fault::Missing)?;
    Ok(format!("{}{clean}\n", frame.indent))
}

/// Hidden choices, quote-split, gap-split and strewn among clean lines in a
/// release job, a script and an action, are each refused on the line that starts
/// them for the reason they owe, and the clean lines are never named.
#[test]
fn sim_a_spoiled_spelling_is_refused_on_its_own_line_for_its_own_reason() -> TestResult {
    let manifest = read_manifest(OPEN);
    let mut named = 0_u32;
    for seed in 0..768_u64 {
        let mut stream = Seeded::from_seed(seed);
        let frame = FRAMES
            .get(stream.index(FRAMES.len())?)
            .ok_or(Fault::Missing)?;
        let mut text = frame.head.to_owned();
        let mut line = frame.head.matches('\n').count().saturating_add(1);
        let mut expected: BTreeMap<usize, &[&str]> = BTreeMap::new();
        for _ in 0..=stream.index(8)? {
            for _ in 0..stream.index(3)? {
                text.push_str(&clean_line(&mut stream, frame)?);
                line = line.saturating_add(1);
            }
            let &(pieces, says) = GADGETS
                .get(stream.index(GADGETS.len())?)
                .ok_or(Fault::Missing)?;
            expected.insert(line, says);
            let mut spelled = String::from(frame.indent);
            for &piece in pieces {
                match piece {
                    Plain(plain) => spelled.push_str(plain),
                    Word(word) => spelled.push_str(&spoil(&mut stream, word)?),
                    Gap => spelled.push_str(&gap(&mut stream, frame.indent)?),
                }
            }
            spelled.push('\n');
            line = line.saturating_add(spelled.matches('\n').count());
            text.push_str(&spelled);
        }
        let found = override_problems(&manifest, frame.name, &text);
        let again = override_problems(&manifest, frame.name, &text);
        assert_eq!(found, again, "seed {seed}: a retry must read the same");
        let lines = by_line(frame.name, &found);
        let named_lines: Vec<usize> = lines.keys().copied().collect();
        let wanted: Vec<usize> = expected.keys().copied().collect();
        assert_eq!(named_lines, wanted, "seed {seed}: {text:?}\n{found:#?}");
        for (at, says) in &expected {
            let here = lines.get(at).ok_or(Fault::Missing)?;
            assert_eq!(here.len(), says.len(), "seed {seed} line {at}: {here:?}");
            for fragment in *says {
                assert!(
                    here.iter().any(|problem| problem.contains(fragment)),
                    "seed {seed} line {at} lacks {fragment:?}: {here:?}"
                );
            }
            named += 1;
        }
    }
    assert!(named > 1000, "{named} gadgets named");
    Ok(())
}

/// Ordinary shell that holds a `+`, `path`, `rustc` or `rustup` and selects
/// nothing is never named, in a release job, a script or an action, one line or
/// many, with CRLF or LF line ends.
#[test]
fn sim_ordinary_shell_with_plus_and_path_owes_nothing() -> TestResult {
    for seed in 0..512_u64 {
        let mut stream = Seeded::from_seed(seed);
        let frame = FRAMES
            .get(stream.index(FRAMES.len())?)
            .ok_or(Fault::Missing)?;
        let mut text = frame.head.to_owned();
        for _ in 0..=stream.index(12)? {
            text.push_str(&clean_line(&mut stream, frame)?);
        }
        if stream.index(2)? == 1 {
            text = text.replace('\n', "\r\n");
        }
        let found = refused(OPEN, frame.name, &text);
        assert!(found.is_empty(), "seed {seed}: {text:?}\n{found:#?}");
    }
    Ok(())
}

/// A lookup that ends at an operator looks nothing up for what follows: a bare
/// `which` or `type` before `;`, `&&` or `||` is no probe of the next `rustup`.
#[test]
fn a_probe_with_no_operand_does_not_excuse_the_next_command() {
    for shell in [
        "which; rustup toolchain install nightly-2026-11-12",
        "type && rustup default nightly",
        "hash || rustup run nightly cargo doc",
        "whence; rustup self update",
        "command -v; rustup toolchain install nightly-2026-11-12",
        "command -v && rustup toolchain install x",
    ] {
        let found = refused(OPEN, "ci.yml", &ship(shell));
        assert_eq!(found.len(), 1, "{shell}: {found:?}");
        assert!(
            found
                .iter()
                .all(|problem| problem.starts_with("ci.yml:5 runs `rustup")),
            "{shell}: {found:?}"
        );
    }
    for shell in [
        "which rustup && rustup show",
        "command -v rustup; rustup target add wasm32-wasip1",
        "type rustup || exit 1",
    ] {
        assert_eq!(
            refused(OPEN, "ci.yml", &ship(shell)),
            Vec::<String>::new(),
            "{shell}"
        );
    }
}

/// A named exception widens only its own job and verb: the `miri_unsafe` job may
/// install a toolchain and run `+nightly-2026-10-01`, never `rustup default`, a
/// later job, an unreadable job header, a four-space job or another file, and
/// never once the job is a release job.
#[test]
fn an_exception_is_borrowed_by_no_other_job_verb_or_file() {
    let miri = "cargo +nightly-2026-10-01 miri test";
    let job = |header: &str, body: &str| {
        format!("jobs:\n{header}\n    steps:\n      - run: |\n          {body}\n")
    };
    assert_eq!(
        refused(OPEN, "ci.yml", &job("  miri_unsafe:", miri)),
        Vec::<String>::new(),
        "the job the exception names"
    );
    let installs = "rustup toolchain install nightly-2026-10-01 && cargo +nightly-2026-10-01 miri";
    assert_eq!(
        refused(OPEN, "ci.yml", &job("  miri_unsafe:", installs)),
        Vec::<String>::new()
    );
    let default = refused(
        OPEN,
        "ci.yml",
        &job("  miri_unsafe:", "rustup default nightly-2026-10-01"),
    );
    assert_eq!(default.len(), 1, "{default:?}");
    assert!(
        default
            .iter()
            .all(|problem| problem.starts_with("ci.yml:5 runs `rustup default`")),
        "{default:?}"
    );
    let selfs = refused(
        OPEN,
        "ci.yml",
        &job(
            "  miri_unsafe:",
            "rustup toolchain install x; rustup self update",
        ),
    );
    assert_eq!(selfs.len(), 1, "{selfs:?}");
    assert!(
        selfs.iter().all(|problem| problem.contains("rustup self")),
        "{selfs:?}"
    );
    for header in ["  miri_unsafe: # keep", "    miri_unsafe:", "  other:"] {
        let found = refused(OPEN, "ci.yml", &job(header, miri));
        assert_eq!(found.len(), 1, "{header:?}: {found:?}");
        assert!(
            found
                .iter()
                .all(|problem| problem.starts_with("ci.yml:5 passes \"+nightly-2026-10-01\"")),
            "{header:?}: {found:?}"
        );
    }
    let later = format!(
        "{}  late:\n    steps:\n      - run: |\n          {miri}\n",
        job("  miri_unsafe:", miri)
    );
    let found = refused(OPEN, "ci.yml", &later);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found
            .iter()
            .all(|problem| problem.starts_with("ci.yml:9 passes")),
        "{found:?}"
    );
    for name in [
        "./ci.yml",
        "CI.yml",
        "ci.yml.bak",
        "pages.yml",
        "scripts/ci.yml",
    ] {
        let found = refused(OPEN, name, &job("  miri_unsafe:", miri));
        assert_eq!(found.len(), 1, "{name}: {found:?}");
    }
    let released = refused(BOTH, "ci.yml", &job("  miri_unsafe:", miri));
    assert_eq!(released.len(), 1, "{released:?}");
}
