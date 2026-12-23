//! The action pins of every workflow, held under the edits a dependency bot,
//! an agent or a tired human makes.
//!
//! Source: PR #1078 (dependabot's `actions-major` group) moved
//! `actions/checkout` to `v7.0.1` and `actions/upload-artifact` to `v7.0.2` in
//! the five workflow files that call them, and re-pinned `logical_ci.yml`'s
//! commit hashes from `# v4` to `# v7.0.1` and `# v7.0.2`. A version bump of
//! an action is a runner-contract change that no YAML syntax check sees.
//!
//! Promises, each a test:
//! 1. every file agrees on one exact release of each action, never below the
//!    release the bump landed, and a floating tag is a diff nobody reviews;
//! 2. a commit hash is the release its comment names, and a file pinned by
//!    hash stays pinned by hash.
//!
//! Each test proves its checker clean on the committed text, then breaks the
//! text in memory, one story at a time, and requires a refusal that names the
//! broken line. Whether a pinned tag still exists upstream is outside what a
//! hermetic test can know.

use std::collections::BTreeMap;

use crate::replay::{Failure, replay_sweep};
use crate::sim::{Rng, Trace};
use crate::workflow_text::{
    Call, Tree, Verdict, calls, committed, edited, ensure, first_word, or_empty, parse_call,
    row_at, site, step_of,
};

/// Commit hashes read from the actions' own repositories: (action, hash, tag).
/// Each was resolved to the tag's `commit` object.
const KNOWN: [(&str, &str, &str); 9] = [
    (
        "actions/checkout",
        "11d5960a326750d5838078e36cf38b85af677262",
        "v4.4.0",
    ),
    (
        "actions/checkout",
        "9c091bb21b7c1c1d1991bb908d89e4e9dddfe3e0",
        "v7.0.0",
    ),
    (
        "actions/checkout",
        "3d3c42e5aac5ba805825da76410c181273ba90b1",
        "v7.0.1",
    ),
    (
        "actions/upload-artifact",
        "ea165f8d65b6e75b540449e92b4886f43607fa02",
        "v4.6.2",
    ),
    (
        "actions/upload-artifact",
        "bbbca2ddaa5d8feaa63e36b76fdaad77386f024f",
        "v7.0.0",
    ),
    (
        "actions/upload-artifact",
        "043fb46d1a93c77aae656e7c1c64a875d1fc6a0a",
        "v7.0.1",
    ),
    (
        "actions/upload-artifact",
        "cf430e030ddbb5b0abf93d22962f4752f3646cd9",
        "v7.0.2",
    ),
    (
        "taiki-e/install-action",
        "1919c4a95903d2c33e4a221102edca87309fc14b",
        "v2.89.0",
    ),
    (
        "taiki-e/install-action",
        "682ce6c3c696a4cd5168a05f98e51aa02b877941",
        "v2.89.1",
    ),
];

/// A release as (major, minor, patch).
type Release = (u32, u32, u32);

/// The release PR #1078 landed for each action that must never fall behind it.
const FLOORS: [(&str, Release); 2] = [
    ("actions/checkout", (7, 0, 1)),
    ("actions/upload-artifact", (7, 0, 2)),
];

/// The five workflow files PR #1078 changed.
const CHANGED: [&str; 5] = [
    ".github/workflows/ci-image.yml",
    ".github/workflows/ci.yml",
    ".github/workflows/consumer-gate.yml",
    ".github/workflows/logical_ci.yml",
    ".github/workflows/pages.yml",
];

/// Workflows whose every external action is pinned by commit hash.
const HASH_ONLY: [&str; 1] = [".github/workflows/logical_ci.yml"];

/// What a hurried edit leaves where an exact release should be.
const FLOATING: [&str; 13] = [
    "v7",
    "v7.0",
    "v7.0.01",
    "v+7.0.1",
    "V7.0.1",
    "7.0.1",
    "v7.0.1-rc.1",
    "v7.0.1.0",
    "main",
    "latest",
    "v7.0.1\u{200b}",
    "",
    "v4",
];

/// Exact releases a half-finished bump may leave behind or race ahead to.
const RELEASES: [&str; 7] = [
    "v4.4.0", "v6.9.9", "v7.0.0", "v7.0.1", "v7.0.2", "v7.1.0", "v8.0.0",
];

/// Refs of `download-artifact` that cannot read what v4 and later upload.
const OLD_DOWNLOADS: [&str; 6] = ["v3", "v2", "main", "master", "", "v8\u{200b}"];

/// Refs a stale line is written with.
const STALE: [&str; 6] = ["v4", "v7", "main", "v7.0.0", "latest", "v3.1.0"];

/// A canonical decimal: digits only, no leading zero.
fn number(text: &str) -> Option<u32> {
    let canonical = !text.is_empty()
        && text.len() < 6
        && text.bytes().all(|byte| byte.is_ascii_digit())
        && (text.len() == 1 || !text.starts_with('0'));
    if !canonical {
        return None;
    }
    Some(text.bytes().fold(0_u32, |sum, byte| {
        sum.saturating_mul(10)
            .saturating_add(u32::from(byte.saturating_sub(b'0')))
    }))
}

/// `vX.Y.Z` and nothing else.
fn exact(tag: &str) -> Option<Release> {
    let mut parts = tag.strip_prefix('v')?.split('.');
    let release = (
        number(parts.next()?)?,
        number(parts.next()?)?,
        number(parts.next()?)?,
    );
    if parts.next().is_none() {
        Some(release)
    } else {
        None
    }
}

/// Forty lowercase hexadecimal digits.
fn is_sha(text: &str) -> bool {
    text.len() == 40
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// `v1.2.3`, as written.
fn show(release: Release) -> String {
    format!("v{}.{}.{}", release.0, release.1, release.2)
}

/// The release a call stands for: its exact tag, or the release its comment
/// says its hash is.
fn release(call: &Call) -> Option<Release> {
    if is_sha(&call.git_ref) {
        exact(call.said())
    } else {
        exact(&call.git_ref)
    }
}

/// The major of a floating ref such as `v8` or `v8.1.0`.
fn major(git_ref: &str) -> Option<u32> {
    number(git_ref.strip_prefix('v')?.split('.').next()?)
}

/// The floor of an action, if it has one.
fn floor_of(action: &str) -> Option<Release> {
    FLOORS
        .iter()
        .find(|floor| floor.0 == action)
        .map(|floor| floor.1)
}

/// Whether the table knows this pairing of action and release.
fn is_known(action: &str, tag: &str) -> bool {
    KNOWN.iter().any(|row| row.0 == action && row.2 == tag)
}

/// Why one hash pin is wrong.
fn hash_problems(call: &Call) -> Vec<String> {
    let at = call.site();
    let mut out = Vec::new();
    if exact(call.said()).is_none() {
        out.push(format!(
            "{at} hash pin of {} has no `# vX.Y.Z` comment naming its release",
            call.action
        ));
    }
    for &(action, sha, tag) in &KNOWN {
        let says_hash = sha == call.git_ref;
        let says_tag = tag == call.said();
        if action == call.action && says_hash != says_tag {
            out.push(format!(
                "{at} {action}@{sha} is {tag}, and the line says {} / {}",
                call.git_ref, call.note
            ));
        }
    }
    out
}

/// Why one tag pin is wrong.
fn tag_problems(call: &Call) -> Vec<String> {
    let at = call.site();
    let mut out = Vec::new();
    let hex = call.git_ref.len() >= 7 && call.git_ref.bytes().all(|byte| byte.is_ascii_hexdigit());
    if hex {
        out.push(format!(
            "{at} {} is an abbreviated or non-lowercase hash, not a pin",
            call.git_ref
        ));
    } else if floor_of(&call.action).is_some() && exact(&call.git_ref).is_none() {
        out.push(format!(
            "{at} {}@{} floats: a retagged release changes the run with no diff",
            call.action, call.git_ref
        ));
    } else if call.action == "actions/download-artifact" {
        let modern = match major(&call.git_ref) {
            Some(have) => have >= 4,
            None => false,
        };
        if !modern {
            out.push(format!(
                "{at} {}@{} is not a v4 or later release of download-artifact",
                call.action, call.git_ref
            ));
        }
    }
    out
}

/// Why one call's pin is wrong, each reason led by its site.
fn call_problems(call: &Call) -> Vec<String> {
    let at = call.site();
    let hashed = is_sha(&call.git_ref);
    let mut out = if hashed {
        hash_problems(call)
    } else {
        tag_problems(call)
    };
    if let (Some(floor), Some(have)) = (floor_of(&call.action), release(call))
        && have < floor
    {
        out.push(format!(
            "{at} {} {} is below the {} the bump landed",
            call.action,
            show(have),
            show(floor)
        ));
    }
    if HASH_ONLY.contains(&call.file.as_str()) && !hashed {
        out.push(format!(
            "{at} {}@{} is a mutable ref in a file pinned by hash",
            call.action, call.git_ref
        ));
    }
    out
}

/// Every pin problem in the tree.
fn pin_problems(tree: &Tree) -> Vec<String> {
    let mut out = Vec::new();
    let mut by_action: BTreeMap<String, BTreeMap<Release, Vec<String>>> = BTreeMap::new();
    for call in &calls(tree) {
        out.extend(call_problems(call));
        if let Some(have) = release(call) {
            by_action
                .entry(call.action.clone())
                .or_default()
                .entry(have)
                .or_default()
                .push(call.site());
        }
    }
    for (action, releases) in &by_action {
        if releases.len() > 1 {
            let spread: Vec<String> = releases
                .iter()
                .map(|(have, sites)| format!("{} at {}", show(*have), sites.join(" ")))
                .collect();
            out.push(format!(
                "{action} resolves to {} releases: {}",
                releases.len(),
                spread.join("; ")
            ));
        }
    }
    out
}

/// A copy of the tree with `call`'s ref (and, when given, its comment) replaced.
fn recall(tree: &Tree, call: &Call, git_ref: &str, note: Option<&str>) -> Tree {
    edited(tree, &call.file, |rows| {
        if let Some(row) = rows.get_mut(call.number.saturating_sub(1)) {
            let from = [call.action.as_str(), "@", call.git_ref.as_str()].concat();
            let to = [call.action.as_str(), "@", git_ref].concat();
            let mut next = row.replacen(&from, &to, 1);
            if let Some(text) = note {
                let head = match next.split_once(" #") {
                    Some((before, _comment)) => before.trim_end().to_owned(),
                    None => next.clone(),
                };
                next = if text.is_empty() {
                    head
                } else {
                    [head.as_str(), " # ", text].concat()
                };
            }
            *row = next;
        }
    })
}

/// Whether some problem names `at`.
fn names(problems: &[String], at: &str) -> bool {
    problems.iter().any(|problem| problem.contains(at))
}

/// Refuse unless `broken` is flagged at `at`.
fn flagged_at(broken: &Tree, at: &str, story: &str) -> Verdict {
    let problems = pin_problems(broken);
    ensure(names(&problems, at), || {
        format!("{story}: nothing named {at}; the checker said {problems:?}")
    })
}

/// The calls of the tracked actions pinned by tag.
fn tag_calls(all: &[Call]) -> Vec<&Call> {
    all.iter()
        .filter(|call| floor_of(&call.action).is_some() && !is_sha(&call.git_ref))
        .collect()
}

/// The refs a tag-pinned call is broken to: each must be flagged at its line.
fn broken_refs(call: &Call) -> Vec<&'static str> {
    let mut refs: Vec<&'static str> = FLOATING.to_vec();
    refs.extend(RELEASES);
    refs.retain(|candidate| *candidate != call.git_ref);
    refs
}

// -- promise 1 ----------------------------------------------------------------

/// A half-bump: one action in one file moved to another release.
fn half_bump(tree: &Tree, all: &[Call], rng: &mut Rng, trace: &mut Trace) -> Verdict {
    let action = if rng.coin() {
        "actions/checkout"
    } else {
        "actions/upload-artifact"
    };
    let tracked = tag_calls(all);
    let mut files: Vec<&str> = tracked
        .iter()
        .filter(|call| call.action == action)
        .map(|call| call.file.as_str())
        .collect();
    files.dedup();
    let file = *rng.pick_named("files holding the action", &files)?;
    let here: Vec<&Call> = tracked
        .iter()
        .copied()
        .filter(|call| call.action == action && call.file == file)
        .collect();
    let current = here.first().map(|call| call.git_ref.clone());
    let targets: Vec<&str> = RELEASES
        .iter()
        .copied()
        .filter(|candidate| Some(*candidate) != current.as_deref())
        .collect();
    let target = *rng.pick_named("releases", &targets)?;
    let mut next = tree.clone();
    for call in &here {
        next = recall(&next, call, target, None);
    }
    let problems = pin_problems(&next);
    for call in &here {
        let at = call.site();
        ensure(names(&problems, &at), || {
            format!("half-bump of {action} in {file} to {target}: {at} unnamed in {problems:?}")
        })?;
    }
    trace.record_number("half-bump sites", here.len());
    trace.record(&[action, file, target].concat());
    Ok(())
}

/// A stale `uses:` line left beside a step.
fn stale_line(tree: &Tree, all: &[Call], rng: &mut Rng, trace: &mut Trace) -> Verdict {
    let tracked = tag_calls(all);
    let call = *rng.pick_named("tag calls", &tracked)?;
    let stale = *rng.pick_named("stale refs", &STALE)?;
    let mut inserted = 0_usize;
    let next = edited(tree, &call.file, |rows| {
        let (start, col) = {
            let view: Vec<&str> = rows.iter().map(String::as_str).collect();
            let step = step_of(&view, call.number.saturating_sub(1));
            (step.start, step.col)
        };
        let pad = " ".repeat(col.saturating_sub(2));
        rows.insert(
            start,
            [pad.as_str(), "- uses: ", call.action.as_str(), "@", stale].concat(),
        );
        inserted = start.saturating_add(1);
    });
    let story = format!(
        "a stale `{}@{stale}` line left in {}",
        call.action, call.file
    );
    flagged_at(&next, &site(&call.file, inserted), &story)?;
    trace.record_number("stale line", inserted);
    trace.record(stale);
    Ok(())
}

/// Break every tag pin in turn; return how many variants were killed.
fn sweep_tag_pins(tree: &Tree, all: &[Call]) -> Result<usize, Failure> {
    let mut rng = Rng::new(0x1078);
    let mut killed = 0_usize;
    let mut seen: Vec<(String, String)> = Vec::new();
    for call in tag_calls(all) {
        let key = (call.file.clone(), call.action.clone());
        let first = !seen.contains(&key);
        seen.push(key);
        let mut refs = broken_refs(call);
        if !first {
            let mut chosen = Vec::new();
            for _draw in 0..5 {
                chosen.push(*rng.pick_named("broken refs", &refs)?);
            }
            refs = chosen;
        }
        for broken in refs {
            let story = format!("{} moved to `{broken}`", call.action);
            flagged_at(&recall(tree, call, broken, None), &call.site(), &story)?;
            killed = killed.saturating_add(1);
        }
    }
    for call in all
        .iter()
        .filter(|call| call.action == "actions/download-artifact")
    {
        for broken in OLD_DOWNLOADS {
            let story = format!("download-artifact moved to `{broken}`");
            flagged_at(&recall(tree, call, broken, None), &call.site(), &story)?;
            killed = killed.saturating_add(1);
        }
    }
    Ok(killed)
}

#[test]
fn sim_one_exact_release_of_every_action_in_every_file() -> Verdict {
    // A bot bumps four of the five files, an agent resolves a conflict by hand and leaves a
    // `@v4` beside the new pins, a maintainer types `@v7` to "save a line": every one is a
    // run that changes with no diff to read.
    let tree = committed()?;
    let baseline = pin_problems(&tree);
    ensure(baseline.is_empty(), || {
        format!("the committed pins are already wrong: {baseline:#?}")
    })?;
    let all = calls(&tree);
    for file in CHANGED {
        let holds = all.iter().any(|call| {
            call.file == file
                && call.action == "actions/checkout"
                && release(call) >= Some((7, 0, 1))
        });
        ensure(holds, || {
            format!("{file} holds no checkout at v7.0.1 or later")
        })?;
    }
    let killed = sweep_tag_pins(&tree, &all)?;
    ensure(killed >= 200, || {
        format!("only {killed} broken pins were tried; the sweep lost its calls")
    })?;
    replay_sweep("pin families", 64, |rng, trace| {
        half_bump(&tree, &all, rng, trace)?;
        stale_line(&tree, &all, rng, trace)
    })
}

// -- promise 2 ----------------------------------------------------------------

/// Hash pins of any action.
fn hash_calls(all: &[Call]) -> Vec<&Call> {
    all.iter().filter(|call| is_sha(&call.git_ref)).collect()
}

/// `hash` with its last digit changed.
fn flipped(hash: &str) -> String {
    let last = if hash.ends_with('0') { "1" } else { "0" };
    let head = or_empty(hash.get(..hash.len().saturating_sub(1)).map(str::to_owned));
    [head.as_str(), last].concat()
}

/// A pin broken: its ref, its comment, and whether the checker must flag it.
struct Break {
    /// The ref to write.
    git_ref: String,
    /// The comment to write, if it changes.
    note: Option<String>,
    /// Whether the promise is broken by this.
    wrong: bool,
    /// What happened, for the refusal.
    story: String,
}

/// A break of one pin, as a value.
fn broken(git_ref: &str, note: Option<&str>, wrong: bool, story: &str) -> Break {
    Break {
        git_ref: git_ref.to_owned(),
        note: note.map(str::to_owned),
        wrong,
        story: story.to_owned(),
    }
}

/// The ways a hash is mistyped or its comment is lost.
fn typed_wrong(call: &Call) -> Vec<Break> {
    let said = call.said();
    let known = is_known(&call.action, said);
    let hashed_file = HASH_ONLY.contains(&call.file.as_str());
    let short = or_empty(call.git_ref.get(..39).map(str::to_owned));
    let longer = [call.git_ref.as_str(), "0"].concat();
    let mut out = vec![
        broken(&short, None, true, "a hash with a digit dropped"),
        broken(&longer, None, true, "a hash with a digit added"),
        broken(
            &call.git_ref.to_uppercase(),
            None,
            true,
            "a hash typed in capitals",
        ),
        broken(
            &flipped(&call.git_ref),
            None,
            known,
            "a hash with its last digit flipped",
        ),
        broken(
            &call.git_ref,
            Some(""),
            true,
            "a hash whose comment was deleted",
        ),
        broken(
            said,
            Some(""),
            hashed_file,
            "a hash replaced by the tag it was",
        ),
    ];
    for note in [
        "v7", "v4", "latest", "V7.0.1", "7.0.1", "v7.0.1x", "v7.0.1.0",
    ] {
        let story = format!("a hash whose comment now says `{note}`");
        out.push(broken(&call.git_ref, Some(note), note != said, &story));
    }
    out
}

/// The ways a hash is swapped for another release's.
fn swapped_for(call: &Call) -> Vec<Break> {
    let said = call.said();
    let mut out = Vec::new();
    for &(action, sha, tag) in &KNOWN {
        if sha == call.git_ref {
            continue;
        }
        let story = format!("{action}'s {tag} hash under the comment `{said}`");
        out.push(broken(sha, None, is_known(&call.action, said), &story));
        if action == call.action && floor_of(action).is_some() {
            out.push(broken(
                sha,
                Some(tag),
                true,
                &format!("a consistent re-pin to {tag}"),
            ));
        }
    }
    out
}

/// Two hash pins of different actions swap what they point at.
fn swapped_pins(tree: &Tree, all: &[Call], rng: &mut Rng, trace: &mut Trace) -> Verdict {
    let hashed = hash_calls(all);
    let one = *rng.pick_named("hash pins", &hashed)?;
    let others: Vec<&Call> = hashed
        .iter()
        .copied()
        .filter(|call| call.action != one.action)
        .collect();
    let two = *rng.pick_named("hash pins of another action", &others)?;
    let next = recall(
        &recall(tree, one, &two.git_ref, None),
        two,
        &one.git_ref,
        None,
    );
    for call in [one, two] {
        let story = format!("{} and {} swapped their hashes", one.site(), two.site());
        flagged_at(&next, &call.site(), &story)?;
    }
    trace.record(&[one.action.as_str(), two.action.as_str()].concat());
    Ok(())
}

#[test]
fn sim_a_hash_pin_names_the_release_it_is() -> Verdict {
    // The bot rewrote the hash and left the comment, or a human pasted the comment from the
    // last bump: `# v7.0.1` over the hash of v4.4.0 reads as reviewed and runs unreviewed code.
    let tree = committed()?;
    let all = calls(&tree);
    let hashed = hash_calls(&all);
    let actions: Vec<&str> = hashed.iter().map(|call| call.action.as_str()).collect();
    for needed in [
        "actions/checkout",
        "actions/upload-artifact",
        "taiki-e/install-action",
    ] {
        ensure(actions.contains(&needed), || {
            format!("no hash pin of {needed} is left in the tree")
        })?;
    }
    for call in &hashed {
        let truthful = KNOWN
            .iter()
            .any(|row| row.0 == call.action && row.1 == call.git_ref && row.2 == call.said());
        ensure(truthful, || {
            format!(
                "{} pins {} to {} under the comment `{}`",
                call.site(),
                call.action,
                call.git_ref,
                call.note
            )
        })?;
    }
    let mut tried = 0_usize;
    for call in &hashed {
        for story in typed_wrong(call).into_iter().chain(swapped_for(call)) {
            let next = recall(&tree, call, &story.git_ref, story.note.as_deref());
            let problems = pin_problems(&next);
            let flagged = names(&problems, &call.site());
            ensure(flagged == story.wrong, || {
                format!(
                    "{}: {} (must flag: {}) -> {problems:?}",
                    call.site(),
                    story.story,
                    story.wrong
                )
            })?;
            tried = tried.saturating_add(1);
        }
    }
    ensure(tried >= 40, || {
        format!("only {tried} broken hash pins were tried")
    })?;
    replay_sweep("hash swaps", 32, |rng, trace| {
        swapped_pins(&tree, &all, rng, trace)
    })
}

/// The action, ref and comment a `uses:` row parses to.
type Parsed<'text> = (&'text str, &'text str, &'text str);

/// A reader that quietly skips a form the files use passes every story above.
#[test]
fn sim_the_pin_reader_reads_the_forms_the_files_use() -> Verdict {
    // A reader that quietly skips a form the files use would pass every story above: pin
    // the forms it must read (dash and no dash, quoted, commented, local, docker, a comment).
    let sha = "3d3c42e5aac5ba805825da76410c181273ba90b1";
    let hashed = format!("        uses: x/y@{sha} # v7.0.1");
    let rows: [(&str, Option<Parsed<'_>>); 8] = [
        (
            "      - uses: actions/checkout@v7.0.1",
            Some(("actions/checkout", "v7.0.1", "")),
        ),
        (
            "        uses: actions/upload-artifact@v7.0.2",
            Some(("actions/upload-artifact", "v7.0.2", "")),
        ),
        (
            "      - uses: \"actions/checkout@v7.0.1\"  # keep",
            Some(("actions/checkout", "v7.0.1", "keep")),
        ),
        (&hashed, Some(("x/y", sha, "v7.0.1"))),
        ("        uses: ./.github/actions/hosted-rust", None),
        ("        uses: docker://alpine@sha256:abc", None),
        ("      # uses: actions/checkout@v4", None),
        ("        run: echo uses: actions/checkout@v4", None),
    ];
    for (row, expected) in rows {
        let found = parse_call("f.yml", 1, row);
        let seen = found.as_ref().map(|call| {
            (
                call.action.as_str(),
                call.git_ref.as_str(),
                call.note.as_str(),
            )
        });
        ensure(seen == expected, || {
            format!("`{row}` read as {seen:?}, expected {expected:?}")
        })?;
    }
    ensure(first_word("v7.0.1 # extra") == "v7.0.1", || {
        "the first word of a comment".to_owned()
    })?;
    ensure(row_at(&["a"], 9).is_empty(), || {
        "a row past the end is empty".to_owned()
    })
}
