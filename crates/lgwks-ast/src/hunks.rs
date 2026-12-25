//! The lines a change adds, file by file: the one reader of `git diff
//! --unified=0` that the estate's change-scoped gates share.
//!
//! A gate that holds a change to a bar the older text does not meet yet judges
//! only the lines the change wrote. `check-docs --base` does it for prose and
//! `lgwks-ast scan --base` for the opt-in rules; both read the change here, so
//! the two cannot disagree about which lines it added.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::process::Command;

/// The inclusive 1-based line ranges each file of a unified diff adds, keyed by
/// the path after `+++ b/`, in hunk order.
///
/// A hunk that only deletes adds no range, and a deleted file (`+++
/// /dev/null`) adds no entry. A header it cannot read is skipped rather than
/// guessed at, so a malformed diff narrows what is judged and never widens it.
/// A file is named only above its first hunk, so an added line whose own text is
/// `++ b/x` names none.
fn added_lines(diff: &str) -> BTreeMap<String, Vec<(usize, usize)>> {
    let mut found: BTreeMap<String, Vec<(usize, usize)>> = BTreeMap::new();
    let mut current: Option<String> = None;
    let mut in_header = true;
    for line in diff.lines() {
        if line.starts_with("diff ") {
            in_header = true;
            current = None;
        } else if line.starts_with("@@ ") {
            in_header = false;
        }
        if in_header && let Some(path) = line.strip_prefix("+++ ") {
            current = unquoted(path).strip_prefix("b/").map(str::to_owned);
        } else if let (Some(hunk), Some(name)) = (line.strip_prefix("@@ "), current.as_ref())
            && let Some(range) = hunk_range(hunk)
        {
            found.entry(name.clone()).or_default().push(range);
        }
    }
    found
}

/// The path a `+++` line spells. Git ends one that holds a space with a tab, and
/// writes one that holds a quote, a backslash or a control character as a C
/// string, whose escapes may each be one byte of a longer character.
fn unquoted(path: &str) -> String {
    let path = path.strip_suffix('\t').unwrap_or(path);
    let quoted = path
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'));
    let Some(quoted) = quoted else {
        return path.to_owned();
    };
    let mut read = Vec::with_capacity(quoted.len());
    let mut rest = quoted.bytes();
    while let Some(byte) = rest.next() {
        if byte != b'\\' {
            read.push(byte);
            continue;
        }
        let Some(escape) = rest.next() else {
            break;
        };
        read.push(match escape {
            b'a' => 7,
            b'b' => 8,
            b't' => b'\t',
            b'n' => b'\n',
            b'v' => 11,
            b'f' => 12,
            b'r' => b'\r',
            b'0'..=b'7' => {
                let digits = rest.by_ref().take(2);
                digits.fold(escape.wrapping_sub(b'0'), |value, digit| {
                    value.wrapping_mul(8).wrapping_add(digit.wrapping_sub(b'0'))
                })
            }
            other => other,
        });
    }
    String::from_utf8_lossy(&read).into_owned()
}

/// The lines each file matching `pathspec` added since the revision `base`, in
/// the work tree at `root`, keyed by its path relative to `root`. A file git
/// does not track yet is added whole, as the range `(1, usize::MAX)`.
///
/// A tracked file that moved is paired with its old path (git's rename
/// detection, at its default 50% similarity), so only the lines the move
/// changed count as added. Moving a file is not writing it: without the pairing,
/// a `foo/mod.rs` renamed to `foo.rs` read as every line new, and a gate held
/// text nobody wrote in this change to a bar it was never written against.
/// Lines moved into another file are added lines of that file.
///
/// The names and the form of the diff are asked for, not left to the settings of
/// the repository, and every file is read as text, so none is left out.
///
/// # Examples
///
/// ```no_run
/// use std::path::Path;
///
/// let added = lgwks_ast::hunks::added_since(Path::new("."), "origin/main", "*.rs")?;
/// for (path, ranges) in &added {
///     println!("{path}: {ranges:?}");
/// }
/// # Ok::<(), std::io::Error>(())
/// ```
///
/// # Errors
///
/// The [`io::Error`] of a `git` that could not start, or one naming the git
/// command and what it printed when it exits unsuccessfully: an unknown `base`
/// or a `root` outside a repository.
pub fn added_since(
    root: &Path,
    base: &str,
    pathspec: &str,
) -> io::Result<BTreeMap<String, Vec<(usize, usize)>>> {
    let diff = git(
        root,
        &[
            "-c",
            "core.quotePath=false",
            "diff",
            "--unified=0",
            "--inter-hunk-context=0",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--text",
            "--no-textconv",
            "--no-color",
            "--no-ext-diff",
            "--find-renames",
            "--relative",
            base,
            "--",
            pathspec,
        ],
    )?;
    let mut found = added_lines(&diff);
    let untracked = git(
        root,
        &[
            "ls-files",
            "-z",
            "--others",
            "--exclude-standard",
            "--",
            pathspec,
        ],
    )?;
    for name in untracked.split_terminator('\0') {
        found.insert(name.to_owned(), vec![(1, usize::MAX)]);
    }
    Ok(found)
}

/// Runs `git` in `root` and returns what it printed, refusing a failed run.
fn git(root: &Path, arguments: &[&str]) -> io::Result<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(arguments)
        .output()?;
    if !output.status.success() {
        tracing::warn!(?arguments, status = %output.status, "git refused the change base");
        return Err(io::Error::other(format!(
            "git {} failed: {}",
            arguments.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The added range of one `@@ -a,b +c,d @@` hunk header, or `None` for a hunk
/// that only deletes.
fn hunk_range(hunk: &str) -> Option<(usize, usize)> {
    let added = hunk
        .split_whitespace()
        .find_map(|part| part.strip_prefix('+'))?;
    // `+c` alone is one line, as `git diff` writes a single-line hunk.
    let (start, count) = match added.split_once(',') {
        Some((start, count)) => (start, count),
        None => (added, "1"),
    };
    let (start, count) = match (start.parse::<usize>(), count.parse::<usize>()) {
        (Ok(start), Ok(count)) => (start, count),
        (start, count) => {
            // The contract above: a header it cannot read is skipped, so a
            // malformed diff narrows what is judged and never widens it.
            tracing::debug!(
                ?start,
                ?count,
                hunk,
                "hunk_range: skipping an unreadable header"
            );
            return None;
        }
    };
    if count == 0 {
        return None;
    }
    let last = start.checked_add(count)?.checked_sub(1)?;
    Some((start, last))
}

#[cfg(test)]
mod tests {
    use super::{added_lines, hunk_range, unquoted};

    #[test]
    fn a_path_reads_as_the_file_it_names() {
        assert_eq!(unquoted("b/a b.rs\t"), "b/a b.rs");
        assert_eq!(
            unquoted(r#""b/\"\\\t\303\251\001.rs""#),
            "b/\"\\\t\u{e9}\u{1}.rs"
        );
        assert_eq!(unquoted("b/a\"b\".rs"), "b/a\"b\".rs");
    }

    #[test]
    fn an_added_line_that_looks_like_a_header_names_no_file() {
        let diff = "diff --git a/a.rs b/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n+++ b/x.rs\n@@ -4 +4 @@\n+x\ndiff --git a/b.rs b/b.rs\n+++ b/b.rs\n@@ -2 +2 @@\n";
        let added = added_lines(diff);
        assert_eq!(added.get("a.rs"), Some(&vec![(1, 1), (4, 4)]));
        assert_eq!(added.get("b.rs"), Some(&vec![(2, 2)]));
        assert_eq!(added.len(), 2);
    }

    #[test]
    fn every_added_range_of_a_file_is_read_in_hunk_order() {
        let diff = "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -3,0 +4,2 @@ fn f() {}\n+/// Adds one.\n+pub fn bump(x: u8) -> u8 { x + 1 }\n@@ -9 +11 @@\n-old\n+new\n";
        assert_eq!(
            added_lines(diff).get("src/lib.rs"),
            Some(&vec![(4, 5), (11, 11)])
        );
    }

    #[test]
    fn a_header_reads_to_its_added_range() {
        assert_eq!(hunk_range("-4,2 +7,3 @@ heading"), Some((7, 9)));
        assert_eq!(hunk_range("-4 +7 @@"), Some((7, 7)));
        assert_eq!(hunk_range("-4,2 +6,0 @@"), None);
    }

    #[test]
    fn a_deleting_hunk_and_a_deleted_file_add_nothing() {
        let diff = "+++ b/a.rs\n@@ -4,2 +3,0 @@\n+++ /dev/null\n@@ -1,3 +0,0 @@\n";
        let added = added_lines(diff);
        assert!(added.is_empty(), "{added:?}");
    }

    #[test]
    fn a_malformed_header_is_skipped() {
        let diff = "+++ b/a.rs\n@@ -1 +x,2 @@\n@@ -1 +7,99999999999999999999 @@\n@@ -1 +2,3 @@\n";
        assert_eq!(added_lines(diff).get("a.rs"), Some(&vec![(2, 4)]));
    }

    #[test]
    fn a_hunk_before_any_file_is_ignored() {
        assert!(added_lines("@@ -1 +1 @@\n").is_empty());
    }
}
