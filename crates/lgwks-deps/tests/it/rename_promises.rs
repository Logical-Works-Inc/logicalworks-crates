//! A crate rename (ADR 0052) held as the promises a user of the tree can observe,
//! not as the list of lines the rename pass touched.
//!
//! A mechanical pass that swaps one name for another is blind to three things the
//! name carries besides spelling: the bytes a store keeps and a digest is taken
//! over, the release history a record states, and the length of the word. These
//! tests read the tracked tree and drive the built `lgwks` binary:
//!
//! - what `lgwks new` pins is a release the workspace builds (a user's first
//!   `cargo build` of a scaffold resolves);
//! - no byte or digest tag a store keeps or a hash is domain-separated by spells
//!   the crate's current name, so the next rename cannot re-key a journal, and
//!   every tag a release wrote is still written byte for byte;
//! - no page outside the changelogs states a tag of the renamed crate that was
//!   never cut (the crate restarts at the manifest's version).

use std::error::Error;

use crate::retired_names::{HISTORY, root, tracked as tracked_paths};

/// A test's result type.
type TestResult = Result<(), Box<dyn Error>>;

/// The crate the rename produced.
const RUNTIME: &str = "lgwks_runtime";

/// The tags a release of the runtime wrote before the rename, as bytes in a store or a digest.
/// Each is read back by the crate's own code, so each must still be written verbatim.
const KEPT_TAGS: [&str; 27] = [
    "lgwks-bot-cas/1",
    "lgwks-bot/proposal/artifact",
    "lgwks-bot/proposal/plan",
    "lgwks-bot/repair-ticket/v1",
    "lgwks-bot start-gate barrier probe v1",
    "lgwks.bot.request-run.v1",
    "lgwks.bot.schema.v1.serve-body",
    "lgwks.bot.schema.v1.inspection",
    "lgwks.bot.action-id.v2",
    "lgwks.bot.action-digest.v2",
    "lgwks.bot.input-identity.v2",
    "lgwks.bot.input-stamp.v1",
    "lgwks.bot.schema.v1.bool",
    "lgwks.bot.schema.v1.string",
    "lgwks.bot.schema.v1.event-id",
    "lgwks.bot.serve.v1",
    "lgwks.bot/approval.v1",
    "lgwks.bot/app-approval:",
    "lgwks.bot.ask.v1",
    "lgwks.bot.definition.v1",
    "lgwks.bot.step-key-run.v1",
    "lgwks.bot.business-key.v1",
    "lgwks.bot.send-intent.v1",
    "lgwks.bot.schema.unversioned",
    "lgwks.bot.definition.host-default",
    "lgwks.bot.input.undeclared",
    "lgwks.bot.schema.v1.int-",
];

/// One tracked file: its path and its bytes read as text, lossily, so one stray
/// byte cannot hide a line from the scan.
struct Tracked {
    /// The path from the repository root, with `/` separators.
    path: String,
    /// The file's text.
    text: String,
}

/// Every tracked file under the root with its text.
fn tracked() -> Result<Vec<Tracked>, Box<dyn Error>> {
    let mut files = Vec::new();
    for path in tracked_paths()? {
        // A path git lists but the working tree lacks (a staged delete) holds nothing to scan.
        if let Ok(bytes) = std::fs::read(root().join(&path)) {
            files.push(Tracked {
                text: String::from_utf8_lossy(&bytes).into_owned(),
                path,
            });
        }
    }
    Ok(files)
}

/// Whether `path` keeps history.
fn is_history(path: &str) -> bool {
    HISTORY
        .iter()
        .any(|kept| path == *kept || path.starts_with(kept))
}

/// The three numbers of a plain `MAJOR.MINOR.PATCH`, or none.
fn triple(text: &str) -> Option<[u64; 3]> {
    let mut parts = text.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    parts.next().is_none().then_some([major, minor, patch])
}

/// The `version` a crate's manifest declares under `[package]`.
fn manifest_version(directory: &str) -> Result<String, Box<dyn Error>> {
    let path = root().join("crates").join(directory).join("Cargo.toml");
    let text = std::fs::read_to_string(&path)?;
    let mut in_package = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_package = line == "[package]";
        }
        if in_package
            && let Some(rest) = line.strip_prefix("version = \"")
            && let Some((version, _)) = rest.split_once('"')
        {
            return Ok(version.to_owned());
        }
    }
    Err(format!("{} declares no package version", path.display()).into())
}

/// The version digits that follow `at` in `text`, up to the first byte that is neither a digit nor a dot.
fn version_after(text: &str, at: usize) -> Option<&str> {
    let rest = text.get(at..)?;
    let end = match rest.find(|ch: char| !(ch.is_ascii_digit() || ch == '.')) {
        Some(end) => end,
        None => rest.len(),
    };
    rest.get(..end).map(|digits| digits.trim_end_matches('.'))
}

/// Each `<name>-v<version>` tag and `<name> v<version>` release `text` states, with its line.
fn release_claims(text: &str, name: &str) -> Vec<(usize, String, [u64; 3])> {
    let mut found = Vec::new();
    for (index, line) in text.lines().enumerate() {
        for lead in [format!("{name}-v"), format!("{name} v")] {
            for (at, _) in line.match_indices(lead.as_str()) {
                let Some(digits) = version_after(line, at.saturating_add(lead.len())) else {
                    continue;
                };
                if let Some(numbers) = triple(digits) {
                    found.push((index.saturating_add(1), format!("{lead}{digits}"), numbers));
                }
            }
        }
    }
    found
}

/// A literal of a source file and where it stands.
struct Literal {
    /// The 1-based line the literal opens on.
    line: usize,
    /// Whether it is a byte string, `b"..."`.
    bytes: bool,
    /// The text between the quotes.
    body: String,
    /// The up to forty characters before the opening quote, on its line.
    before: String,
}

/// The characters of `chars` before `start`, up to forty and back to the start of the line.
fn line_before(chars: &[char], start: usize) -> String {
    let from = start.saturating_sub(40);
    let Some(window) = chars.get(from..start) else {
        return String::new();
    };
    match window.rsplit(|ch| *ch == '\n').next() {
        Some(tail) => tail.iter().collect(),
        None => String::new(),
    }
}

/// The prefix of the string literal whose opening quote is at `quote`: whether
/// it is a byte string, and the `#` count of a raw string (`None` when escapes apply).
fn prefix(chars: &[char], quote: usize) -> (bool, Option<usize>) {
    let before = |at: usize| {
        at.checked_sub(1)
            .and_then(|prev| chars.get(prev).map(|ch| (prev, *ch)))
    };
    let mut start = quote;
    while let Some((prev, '#')) = before(start) {
        start = prev;
    }
    let hashes = quote.saturating_sub(start);
    let raw = matches!(before(start), Some((_, 'r')));
    if let (true, Some((prev, _))) = (raw, before(start)) {
        start = prev;
    }
    let bytes = matches!(before(start), Some((_, 'b')));
    (bytes, raw.then_some(hashes))
}

/// The string, byte-string and raw string literals of Rust `text`, skipping
/// comments and `'"'`.
fn literals(text: &str) -> Vec<Literal> {
    let chars: Vec<char> = text.chars().collect();
    let mut found = Vec::new();
    let mut at = 0_usize;
    let mut line = 1_usize;
    while let Some(&ch) = chars.get(at) {
        let next = chars.get(at.saturating_add(1)).copied();
        if ch == '\n' {
            line = line.saturating_add(1);
        } else if ch == '/' && next == Some('/') {
            while chars.get(at).is_some_and(|skipped| *skipped != '\n') {
                at = at.saturating_add(1);
            }
            continue;
        } else if ch == '/' && next == Some('*') {
            at = at.saturating_add(2);
            while let Some(&skipped) = chars.get(at) {
                if skipped == '*' && chars.get(at.saturating_add(1)) == Some(&'/') {
                    break;
                }
                if skipped == '\n' {
                    line = line.saturating_add(1);
                }
                at = at.saturating_add(1);
            }
            at = at.saturating_add(2);
            continue;
        } else if ch == '\'' && next == Some('"') && chars.get(at.saturating_add(2)) == Some(&'\'')
        {
            at = at.saturating_add(3);
            continue;
        } else if ch == '\''
            && next == Some('\\')
            && chars.get(at.saturating_add(2)) == Some(&'"')
            && chars.get(at.saturating_add(3)) == Some(&'\'')
        {
            at = at.saturating_add(4);
            continue;
        } else if ch == '"' {
            let opened = line;
            let start = at;
            let (bytes, raw) = prefix(&chars, at);
            let mut body = String::new();
            at = at.saturating_add(1);
            while let Some(&inner) = chars.get(at) {
                if raw.is_none() && inner == '\\' {
                    body.push(inner);
                    if let Some(&escaped) = chars.get(at.saturating_add(1)) {
                        body.push(escaped);
                    }
                    at = at.saturating_add(2);
                    continue;
                }
                let closes = inner == '"'
                    && raw.is_none_or(|hashes| {
                        (1..=hashes).all(|step| chars.get(at.saturating_add(step)) == Some(&'#'))
                    });
                if closes {
                    break;
                }
                if inner == '\n' {
                    line = line.saturating_add(1);
                }
                body.push(inner);
                at = at.saturating_add(1);
            }
            found.push(Literal {
                line: opened,
                bytes,
                body,
                before: line_before(&chars, start),
            });
        }
        at = at.saturating_add(1);
    }
    found
}

/// Whether `path` is crate source that ships: under `crates/<name>/src`, not a test file.
fn ships(path: &str) -> bool {
    let file = match path.rsplit_once('/') {
        Some((_, name)) => name,
        None => path,
    };
    path.starts_with("crates/")
        && path.contains("/src/")
        && path.ends_with(".rs")
        && !path.contains("/tests/")
        && file != "tests.rs"
        && !file.starts_with("sim_")
        && !file.ends_with("_tests.rs")
}

/// Whether a literal is a persisted tag: a byte string, a digest domain, a store's document tag
/// or a constant named as a domain or a tag.
fn persists(literal: &Literal) -> bool {
    let named_tag = literal
        .before
        .split_once("const ")
        .and_then(|(_, rest)| rest.split_once(':'))
        .is_some_and(|(name, _)| name.ends_with("DOMAIN") || name.ends_with("TAG"));
    named_tag
        || literal.bytes
        || literal.before.contains("framed_digest(")
        || literal.before.contains("cas:")
        || literal.before.contains("\"cas\"")
        || literal.body.contains("-cas/")
}

/// Whether a shipped literal opens like a tag under the crate's current name: the next rename
/// would rewrite it, whatever constant, static or call holds it, so no tag is born that way.
fn tag_shaped(body: &str) -> bool {
    [
        "lgwks.runtime",
        "lgwks/runtime",
        "lgwks-runtime/",
        "lgwks-runtime-",
        "lgwks_runtime/",
        "lgwks_runtime.",
        "lgwks_runtime-",
    ]
    .iter()
    .any(|shape| body.starts_with(shape))
}

/// Whether a literal spells the runtime crate's own name, in any separator.
fn spells_the_runtime(body: &str) -> bool {
    [
        "lgwks_runtime",
        "lgwks-runtime",
        "lgwks.runtime",
        "lgwks/runtime",
    ]
    .iter()
    .any(|name| body.contains(name))
}

/// What a scaffold from `lgwks new` pins is a release this workspace builds, and what
/// it writes names only the new crate.
#[cfg(feature = "lgwks")]
#[test]
fn the_scaffold_pins_the_release_the_workspace_builds() -> TestResult {
    use crate::lgwks_scratch::{Scratch, run_lgwks};

    // A user runs `lgwks new` on a fresh machine and then `cargo build`: the pin must be a version of
    // `lgwks_runtime` that exists (the manifest's), not the number the crate had under its old name.
    let scratch = Scratch::fresh("rename-scaffold")?;
    let made = run_lgwks(scratch.dir(), &["new", "pinned-app"])?;
    assert_eq!(made.code, Some(0), "lgwks new refused: {}", made.stderr);
    let app_dir = scratch.dir().join("pinned-app");
    let manifest = std::fs::read_to_string(app_dir.join("Cargo.toml"))?;
    let app = std::fs::read_to_string(app_dir.join("app.rs"))?;
    let runtime = manifest_version("lgwks-runtime")?;
    let std_version = manifest_version("lgwks-std")?;
    assert!(
        manifest.contains(&format!("{RUNTIME} = {{ version = \"={runtime}\"")),
        "the scaffold does not pin {RUNTIME} ={runtime}:\n{manifest}"
    );
    assert!(
        manifest.contains(&format!("lgwks_std = {{ version = \"={std_version}\"")),
        "the scaffold does not pin lgwks_std ={std_version}:\n{manifest}"
    );
    let old = format!("{}{}", "lgwks_", "bot");
    assert!(
        !manifest.contains(&old) && !app.contains(&old),
        "the scaffold still spells the retired name"
    );
    assert!(
        app.contains(&format!("{RUNTIME}::script!")),
        "the scaffold's app does not call the runtime's macro:\n{app}"
    );
    assert!(made.stderr.is_empty(), "lgwks new warned: {}", made.stderr);
    // A second `new` over the same name is refused and touches nothing.
    let again = run_lgwks(scratch.dir(), &["new", "pinned-app"])?;
    assert_ne!(again.code, Some(0), "lgwks new clobbered an existing app");
    assert_eq!(
        std::fs::read_to_string(app_dir.join("Cargo.toml"))?,
        manifest,
        "a refused new rewrote the manifest"
    );
    assert_eq!(
        std::fs::read_to_string(app_dir.join("app.rs"))?,
        app,
        "a refused new rewrote the app"
    );
    Ok(())
}

/// A tag a store keeps or a digest is domain-separated by never spells the crate's current
/// name: the next rename must not be able to re-key a journal, a cas file or a ticket.
#[test]
fn no_persisted_tag_spells_the_crate_name() -> TestResult {
    // A pass that swaps the old crate name for the new one everywhere rewrote the cas document tag, the
    // artifact and plan digest domains, the repair-ticket identity and the start-gate probe: every
    // file and ticket written before it became foreign to the code that wrote them.
    let mut seen = 0_usize;
    let mut spelled = Vec::new();
    for file in tracked()?.iter().filter(|file| ships(&file.path)) {
        for literal in literals(&file.text).iter().filter(|lit| persists(lit)) {
            seen = seen.saturating_add(1);
            if spells_the_runtime(&literal.body) {
                spelled.push(format!("{}:{}: {}", file.path, literal.line, literal.body));
            }
        }
    }
    assert!(
        seen >= 40,
        "the scan found only {seen} persisted literals: it no longer reads the sources"
    );
    assert!(
        spelled.is_empty(),
        "{} persisted tags spell the crate name:\n{}",
        spelled.len(),
        spelled.join("\n")
    );
    Ok(())
}

/// Every tag a release wrote is still written byte for byte, and the dotted spelling was not
/// half-rewritten into a second family of tags.
#[test]
fn every_tag_a_release_wrote_is_still_written() -> TestResult {
    // A store keeps a tag, a digest is taken over it: a tag that changes by one byte makes every old
    // record unreadable and every old key unreachable, and nothing refuses at build time.
    let mut written: Vec<String> = Vec::new();
    let mut stray = Vec::new();
    for file in tracked()?.iter().filter(|file| ships(&file.path)) {
        for literal in literals(&file.text).iter() {
            written.push(literal.body.clone());
            if tag_shaped(&literal.body) {
                stray.push(format!("{}:{}: {}", file.path, literal.line, literal.body));
            }
        }
    }
    let missing: Vec<&str> = KEPT_TAGS
        .iter()
        .copied()
        .filter(|tag| !written.iter().any(|body| body.contains(tag)))
        .collect();
    assert!(
        missing.is_empty(),
        "tags a release wrote are no longer written: {missing:?}"
    );
    assert!(
        stray.is_empty(),
        "a second family of tags under the new name:\n{}",
        stray.join("\n")
    );
    Ok(())
}

/// No page outside the changelogs states a tag of the renamed crate above the version it
/// restarted at: such a tag was never cut.
#[test]
fn no_page_names_a_release_tag_the_renamed_crate_never_cut() -> TestResult {
    // A reader follows `lgwks_runtime-v0.5.0` from a guide to `git checkout` and finds no such tag:
    // the pass rewrote the name inside the tag, and the tag still carries the old one.
    let restart = triple(&manifest_version("lgwks-runtime")?)
        .ok_or("the runtime's manifest version is not MAJOR.MINOR.PATCH")?;
    let mut never = Vec::new();
    for file in tracked()?.iter() {
        if is_history(&file.path) || file.path.contains("/tests/") {
            continue;
        }
        for (line, claim, version) in release_claims(&file.text, RUNTIME) {
            if version > restart {
                never.push(format!("{}:{line}: {claim}", file.path));
            }
        }
    }
    assert!(
        never.is_empty(),
        "{} places name a {RUNTIME} release above {restart:?}, which was never cut:\n{}",
        never.len(),
        never.join("\n")
    );
    Ok(())
}

/// The literal scan reads a raw byte string, a raw string holding quotes and a tag held in a
/// named constant, each as the persisted tag it is, and a plain string as no tag: a rename pass
/// that rewrote any of them would otherwise pass the persisted-tag check unseen.
#[test]
fn the_literal_scan_reads_raw_byte_and_constant_tags() {
    let text = concat!(
        "let a = br\"lgwks-runtime/x\";\n",
        "const PLAN_DOMAIN: &str = r#\"lgwks.runtime \"q\" v1\"#;\n",
        "/* a \" in a comment */ let q = '\\\"';\n",
        "let c = \"plain\";\n",
    );
    let read: Vec<(String, bool, bool)> = literals(text)
        .iter()
        .map(|literal| (literal.body.clone(), literal.bytes, persists(literal)))
        .collect();
    assert_eq!(
        read,
        [
            ("lgwks-runtime/x".to_owned(), true, true),
            ("lgwks.runtime \"q\" v1".to_owned(), false, true),
            ("plain".to_owned(), false, false),
        ],
        "the scan misread a literal"
    );
}

/// A tag under the new name is caught however it is held: a constant with any name, a static,
/// a call's argument; a crate or module path, a test-file name and a plain word are no tag.
#[test]
fn a_tag_under_the_new_name_is_caught_wherever_it_is_held() {
    let text = concat!(
        "const T: &str = \"lgwks.runtime.ask.v2\";\n",
        "static PREFIX: &[u8] = b\"lgwks-runtime/cache\";\n",
        "digest(\"lgwks_runtime-key/v1\", bytes);\n",
        "let crate_name = \"lgwks_runtime\";\n",
        "let path = \"lgwks_runtime::it\";\n",
        "let other = \"lgwks.bot.ask.v1\";\n",
    );
    let caught: Vec<String> = literals(text)
        .into_iter()
        .filter(|literal| tag_shaped(&literal.body))
        .map(|literal| literal.body)
        .collect();
    assert_eq!(
        caught,
        [
            "lgwks.runtime.ask.v2",
            "lgwks-runtime/cache",
            "lgwks_runtime-key/v1"
        ],
        "a tag under the new name slipped past, or a name was taken for a tag"
    );
}

/// The release scan reads a tag in each spelling and ignores a name that only starts alike.
#[test]
fn the_release_scan_reads_each_form_of_a_claim() {
    let text = "the `lgwks_runtime-v0.5.0` tag; Compiling lgwks_runtime v0.8.0 (x)\nlgwks_runtime-v1.2 and lgwks_runtimes-v9.9.9 and lgwks_runtime-v7.7.7.";
    let found: Vec<String> = release_claims(text, RUNTIME)
        .into_iter()
        .map(|claim| claim.1)
        .collect();
    assert_eq!(
        found,
        [
            "lgwks_runtime-v0.5.0",
            "lgwks_runtime v0.8.0",
            "lgwks_runtime-v7.7.7"
        ],
        "the scan misread a claim"
    );
}
