//! The invariant register's files, and the size law each one is held to.
//!
//! The register is the root `INVARIANTS.md` plus every file named `INVARIANTS.md`
//! within each crate. Each register keeps to 120 lines counted at 120 columns,
//! so a rule that grows past one line is charged for every line it fills.

use std::path::{Path, PathBuf};

use crate::builtins::crate_directories;
use crate::{GateError, fail};

/// The width a reader's terminal wraps a register line at.
const COLUMNS: usize = 120;

/// The `.md` size law: at most this many lines, each counted at [`COLUMNS`].
const MAX_LINES: usize = 120;

/// The deepest directory below a crate root that register discovery visits.
const MAX_DEPTH: usize = 16;

/// The register's files: the root `INVARIANTS.md`, then each crate's exact
/// `INVARIANTS.md` filenames, sorted by path.
pub(super) fn files(root: &Path) -> Result<Vec<PathBuf>, GateError> {
    let mut found = vec![root.join("INVARIANTS.md")];
    for directory in crate_directories(root) {
        let mut parts = Vec::new();
        collect_registers(&directory, 0, &mut parts)?;
        parts.sort();
        found.extend(parts);
    }
    Ok(found)
}

/// Appends bounded crate subtrees' registers, skipping the crate's own build
/// output (`target` at its root), dot directories and every symlink: a link
/// never followed cannot dangle, loop or reach another checkout's register.
fn collect_registers(
    directory: &Path,
    depth: usize,
    found: &mut Vec<PathBuf>,
) -> Result<(), GateError> {
    let reader = match std::fs::read_dir(directory) {
        Ok(reader) => reader,
        Err(cause) => {
            return fail(
                GateError::Io {
                    path: directory.to_path_buf(),
                    cause,
                },
                "collect_registers",
            );
        }
    };
    for entry in reader {
        let entry = match entry {
            Ok(entry) => entry,
            Err(cause) => {
                return fail(
                    GateError::Io {
                        path: directory.to_path_buf(),
                        cause,
                    },
                    "collect_registers",
                );
            }
        };
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if (depth == 0 && name == "target") || name.starts_with('.') {
            continue;
        }
        let kind = match entry.file_type() {
            Ok(kind) => kind,
            Err(cause) => {
                return fail(GateError::Io { path, cause }, "collect_registers");
            }
        };
        if kind.is_symlink() {
            continue;
        }
        if !kind.is_dir() && name == "INVARIANTS.md" {
            found.push(path);
        } else if kind.is_dir() && depth < MAX_DEPTH {
            collect_registers(&path, depth.saturating_add(1), found)?;
        }
    }
    Ok(())
}

/// The lines `text` fills at [`COLUMNS`] characters: an empty line is one, and a
/// line of `n` characters is `n / COLUMNS` rounded up.
///
/// A register once held 102 newlines and 76,842 characters, so a law that counted
/// newlines passed a file a reader saw as 688 lines (Director, 2026-11-13).
fn visual_lines(text: &str) -> usize {
    text.lines()
        .map(|line| line.chars().count().div_ceil(COLUMNS).max(1))
        .sum()
}

/// The finding for the register file at `path` when `text` is past the law.
pub(super) fn past_the_law(path: &Path, text: &str) -> Option<String> {
    let height = visual_lines(text);
    (height > MAX_LINES).then(|| {
        format!(
            "{}: {height} lines at {COLUMNS} columns, past the {MAX_LINES}-line law",
            path.display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::super::tests::{lane, tree_of, write_fixture};
    use super::{GateError, collect_registers, files, visual_lines};
    use std::error::Error;

    type TestResult = Result<(), Box<dyn Error>>;

    /// A one-bullet register whose single line is exactly `width` characters.
    fn register_of_width(width: usize) -> String {
        let rule = "- **INV-DEMO-1** A rule. · enforced by: `real_case` ";
        let fill = width.saturating_sub(rule.chars().count());
        format!("{rule}{}\n", "x".repeat(fill))
    }

    #[test]
    fn visual_lines_charge_each_line_its_wrapped_height() {
        let wide = |count: usize, ch: char| ch.to_string().repeat(count);
        assert_eq!(visual_lines(""), 0, "no text fills no line");
        assert_eq!(visual_lines("\n"), 1, "an empty line is still a line");
        assert_eq!(visual_lines("a"), 1, "one character is one line");
        assert_eq!(visual_lines(&wide(120, 'a')), 1, "a full line is one line");
        assert_eq!(visual_lines(&wide(121, 'a')), 2, "one past the width wraps");
        assert_eq!(
            visual_lines(&wide(240, 'a')),
            2,
            "two full widths are two lines"
        );
        assert_eq!(
            visual_lines(&wide(120, 'é')),
            1,
            "characters, not bytes, are counted"
        );
        assert_eq!(
            visual_lines("a\n\nb"),
            3,
            "a blank line between two is counted"
        );
    }

    /// ADR 0040: register discovery follows exact filenames throughout each crate.
    #[test]
    fn crate_registers_are_discovered_by_their_exact_file_name() -> TestResult {
        let rule =
            |id: &str, test: &str| format!("- **INV-{id}** A rule. · enforced by: `{test}`\n");
        let ignored = rule("IGNORED-1", "no_such_case_anywhere");
        let beyond_depth = format!("crates/demo/src/{}INVARIANTS.md", "deep/".repeat(17));
        let fixture = tree_of(
            &rule("DEMO-1", "crate_case"),
            &[
                (
                    "crates/demo/src/lib.rs",
                    "fn crate_case() {}\nfn nested_case() {}\n",
                ),
                ("crates/demo/INVARIANTS.md", &rule("DEMO-2", "crate_case")),
                (
                    "crates/demo/src/a/INVARIANTS.md",
                    &rule("DEMO-3", "nested_case"),
                ),
                ("crates/demo/INVARIANTS-x.md", &ignored),
                ("crates/demo/src/INVARIANTS.txt", &ignored),
                ("crates/demo/.hidden/INVARIANTS.md", &ignored),
                ("crates/demo/target/INVARIANTS.md", &ignored),
                (beyond_depth.as_str(), &ignored),
            ],
        )?;
        assert_eq!(
            files(fixture.path())?,
            vec![
                fixture.path().join("INVARIANTS.md"),
                fixture.path().join("crates/demo/INVARIANTS.md"),
                fixture.path().join("crates/demo/src/a/INVARIANTS.md"),
            ],
            "the root register and only sorted, bounded crate INVARIANTS.md files are read"
        );
        let verdict = lane(fixture.path())?;
        assert_eq!(verdict.code, 0, "{}", verdict.detail);
        assert!(
            verdict
                .detail
                .starts_with("3 INVARIANTS.md enforcement references resolve to real tests;"),
            "the root, crate-root and nested registers all resolve: {}",
            verdict.detail
        );
        Ok(())
    }

    #[test]
    fn a_register_past_the_law_is_refused_by_its_wrapped_height() -> TestResult {
        let crate_source = ("crates/demo/src/lib.rs", "fn real_case() {}\n");
        let fixture = tree_of(&register_of_width(120 * 120), &[crate_source])?;
        let at_the_law = lane(fixture.path())?;
        assert_eq!(
            at_the_law.code, 0,
            "120 lines is the law: {}",
            at_the_law.detail
        );
        write_fixture(
            fixture.path(),
            "INVARIANTS.md",
            &register_of_width(120 * 120 + 1),
        )?;
        let past = lane(fixture.path())?;
        assert_eq!(past.code, 1, "{}", past.detail);
        assert!(
            past.detail
                .contains("INVARIANTS.md: 121 lines at 120 columns"),
            "{}",
            past.detail
        );
        Ok(())
    }

    #[test]
    fn a_second_crate_register_file_is_read() -> TestResult {
        let part = "crates/demo/src/a/INVARIANTS.md";
        let fixture = tree_of(
            "",
            &[
                ("crates/demo/src/lib.rs", "fn real_case() {}\n"),
                (
                    part,
                    "- **INV-DEMO-2** A rule. · enforced by: `no_such_case`\n",
                ),
            ],
        )?;
        let unresolved = lane(fixture.path())?;
        assert_eq!(unresolved.code, 1, "{}", unresolved.detail);
        assert!(
            unresolved.detail.contains("INV-DEMO-2: `no_such_case`"),
            "{}",
            unresolved.detail
        );
        write_fixture(fixture.path(), part, &register_of_width(121 * 120))?;
        let oversized = lane(fixture.path())?;
        assert_eq!(oversized.code, 1, "{}", oversized.detail);
        assert!(
            oversized.detail.contains("INVARIANTS.md: 121 lines"),
            "{}",
            oversized.detail
        );
        Ok(())
    }

    #[test]
    fn an_unreadable_register_directory_is_a_typed_refusal() -> TestResult {
        let fixture = tree_of("", &[("crates/demo/not-a-directory", "")])?;
        let directory = fixture.path().join("crates/demo/not-a-directory");
        let error = match collect_registers(&directory, 0, &mut Vec::new()) {
            Ok(()) => return Err("an unreadable directory is not an empty register".into()),
            Err(error) => error,
        };
        match error {
            GateError::Io {
                ref path,
                ref cause,
            } => {
                assert_eq!(path, &directory, "the refusal names the directory it read");
                assert_eq!(
                    cause.kind(),
                    std::io::ErrorKind::NotADirectory,
                    "an unreadable directory keeps the operating system's refusal"
                );
            }
            other @ (GateError::Manifest(_) | GateError::Usage(_)) => {
                return Err(format!("expected a directory read refusal, found {other:?}").into());
            }
        }
        Ok(())
    }
}
