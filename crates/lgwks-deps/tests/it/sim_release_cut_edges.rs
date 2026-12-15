//! The edges of the release cut: every bound, refusal and grammar the reader and
//! the writer hold, each driven on the branch that guards it.
//!
//! `sim_release_cut` holds the cut to a model on the committed tree. This file
//! holds what a hostile or fat-fingered caller can reach: a tree past its member
//! and lock bounds, a write whose later pair is bad, a command line that is
//! malformed, a label over `a . / \ : NUL` and a version over `0-9 . - + space v`.
//! Every drawn case is judged by a model written apart from the code it judges.

use std::error::Error;
use std::ffi::OsStr;
#[cfg(unix)]
use std::ffi::OsString;
use std::fs;
#[cfg(unix)]
use std::os::unix::ffi::OsStringExt as _;
use std::path::Path;
use std::process::{Command, Stdio};

use lgwks_deps::release_pins::{
    CutError, Kind, Site, cut, drift, files_under, members_of, read_tree, write_tree,
};

use super::sim_release_cut::{lay_down, on_disk, put, replays, run_binary};
use crate::lock_fixture::Scratch;
use crate::seed::{Rng, Trace};

/// A test's result type.
type TestResult = Result<(), Box<dyn Error>>;

/// A test that met a refusal it did not expect, as the error it fails with.
fn unexpected<T>(what: String) -> Result<T, Box<dyn Error>> {
    Err(what.into())
}

/// How many labels or versions each seed draws.
const DRAWS_PER_SEED: u32 = 8;

/// The sites a read names, and `members` member manifests and `locks` locks, all
/// empty, each in a directory of its own.
fn bounded_tree(root: &Path, members: usize, locks: usize) -> TestResult {
    fs::create_dir_all(root.join("crates"))?;
    for named in [
        "Cargo.toml",
        "README.md",
        "context7.json",
        "crates/lgwks-deps/src/bin/lgwks/new.rs",
    ] {
        put(root, named, "")?;
    }
    for index in 0..members {
        put(root, &format!("crates/m{index}/Cargo.toml"), "")?;
    }
    for index in 0..locks {
        put(root, &format!("locks/{index}/Cargo.lock"), "")?;
    }
    Ok(())
}

/// Reads a tree of `members` manifests and `locks` locks: its site count, or the
/// bound it passed.
fn read_bounded(members: usize, locks: usize) -> Result<Result<usize, CutError>, Box<dyn Error>> {
    let scratch = Scratch::new("release-cut-read-bounds")?;
    bounded_tree(scratch.path(), members, locks)?;
    Ok(read_tree(scratch.path()).map(|sites| sites.len()))
}

/// A tree of 64 manifests is read whole and a 65th is refused as `TooMany`.
#[test]
fn sim_release_cut_read_tree_refuses_the_sixty_fifth_manifest() -> TestResult {
    let whole = read_bounded(64, 0)?;
    assert!(matches!(whole, Ok(68)), "64 manifests: {whole:?}");
    let refused = read_bounded(65, 0)?;
    assert!(
        matches!(
            refused,
            Err(CutError::TooMany {
                what: "member manifests",
                limit: 64
            })
        ),
        "{refused:?}"
    );
    Ok(())
}

/// A tree of 256 locks is read whole and a 257th is refused as `TooMany`.
#[test]
fn sim_release_cut_read_tree_refuses_the_257th_lock() -> TestResult {
    let whole = read_bounded(0, 256)?;
    assert!(matches!(whole, Ok(260)), "256 locks: {whole:?}");
    let refused = read_bounded(0, 257)?;
    assert!(
        matches!(
            refused,
            Err(CutError::TooMany {
                what: "locks",
                limit: 256
            })
        ),
        "{refused:?}"
    );
    Ok(())
}

/// `members_of` takes 64 manifest sites and refuses the 65th as `TooMany`.
#[test]
fn sim_release_cut_members_of_refuses_the_sixty_fifth_manifest() -> TestResult {
    let manifests = |count: usize| -> Vec<Site> {
        (0..count)
            .map(|index| {
                let text = format!("[package]\nname = \"m{index}\"\nversion = \"1.0.0\"\n");
                Site::new(format!("crates/m{index}/Cargo.toml"), Kind::Manifest, text)
            })
            .collect()
    };
    assert_eq!(
        members_of(&manifests(64))?.len(),
        64,
        "64 manifests are read"
    );
    let refused = members_of(&manifests(65));
    assert!(
        matches!(
            refused,
            Err(CutError::TooMany {
                what: "member manifests",
                limit: 64
            })
        ),
        "{refused:?}"
    );
    Ok(())
}

/// `write_tree` refuses `after` as `Outside` and leaves the disk at `root` as it was.
fn refused_untouched(root: &Path, before: &[Site], after: &[Site], why: &str) -> TestResult {
    let held = on_disk(root)?;
    let refused = write_tree(root, before, after);
    assert!(
        matches!(refused, Err(CutError::Outside { .. })),
        "{why}: {refused:?}"
    );
    assert_eq!(on_disk(root)?, held, "{why}: nothing reached the disk");
    Ok(())
}

/// `sites` with the site at `at` moved to `label`.
fn relabeled(sites: &[Site], at: usize, label: &str) -> Vec<Site> {
    let moved = |(index, site): (usize, &Site)| {
        if index == at {
            Site::new(label, site.kind(), site.text())
        } else {
            site.clone()
        }
    };
    sites.iter().enumerate().map(moved).collect()
}

/// A mini tree on disk, read, and the same tree cut so that its first two sites
/// (the `lgwks_bot` and `lgwks_std` manifests) change.
fn mini_cut(root: &Path) -> Result<(Vec<Site>, Vec<Site>), Box<dyn Error>> {
    lay_down(root)?;
    let before = read_tree(root)?;
    let plan = [
        ("lgwks_bot".to_owned(), "13.1.0".to_owned()),
        ("lgwks_std".to_owned(), "8.1.0".to_owned()),
    ];
    let after = cut(&before, &plan)?;
    let changed = before.iter().zip(&after).take(2);
    assert!(
        changed.clone().all(|pair| pair.0.text() != pair.1.text()),
        "the first two sites are the manifests the plan moves"
    );
    Ok((before, after))
}

/// A tree one site short and a tree one site long are refused as `Outside` and
/// nothing is written.
#[test]
fn sim_release_cut_write_tree_refuses_trees_of_unequal_length() -> TestResult {
    let scratch = Scratch::new("release-cut-unequal")?;
    let root = scratch.path().join("repo");
    let (before, after) = mini_cut(&root)?;
    let kept = after.len().saturating_sub(1);
    let short: Vec<Site> = after.iter().take(kept).cloned().collect();
    refused_untouched(&root, &before, &short, "a shorter tree")?;
    let long: Vec<Site> = after.iter().chain(after.first()).cloned().collect();
    refused_untouched(&root, &before, &long, "a longer tree")
}

/// A label that differs at the first pair is refused as `Outside`; nothing is written.
#[test]
fn sim_release_cut_write_tree_refuses_a_label_moved_at_the_first_pair() -> TestResult {
    let scratch = Scratch::new("release-cut-label-first")?;
    let root = scratch.path().join("repo");
    let (before, after) = mini_cut(&root)?;
    let moved = relabeled(&after, 0, "crates/other/Cargo.toml");
    refused_untouched(&root, &before, &moved, "a label moved at 0")
}

/// A label that differs at the second pair, after a changed first, is refused as
/// `Outside` before the first write: the changed first site never reaches the disk.
#[test]
fn sim_release_cut_write_tree_validates_every_pair_before_the_first_write() -> TestResult {
    let scratch = Scratch::new("release-cut-label-second")?;
    let root = scratch.path().join("repo");
    let (before, after) = mini_cut(&root)?;
    let moved = relabeled(&after, 1, "crates/other/Cargo.toml");
    refused_untouched(&root, &before, &moved, "a label moved at 1")
}

/// A label that leaves the root, after changed sites, is refused as `Outside`
/// before the first write; no file appears beside the root either.
#[test]
fn sim_release_cut_write_tree_refuses_a_hostile_label_after_a_changed_site() -> TestResult {
    let scratch = Scratch::new("release-cut-label-hostile")?;
    let root = scratch.path().join("repo");
    let (mut before, mut after) = mini_cut(&root)?;
    before.push(Site::new("../outside.txt", Kind::Readme, "old"));
    after.push(Site::new("../outside.txt", Kind::Readme, "new"));
    refused_untouched(&root, &before, &after, "a label out of the root")?;
    let beside = scratch.path().join("outside.txt");
    assert!(!beside.exists(), "{beside:?} was written");
    Ok(())
}

/// The binary refuses `arguments` with `code` and `message` on stderr, and the
/// tree at `root` is as it was.
fn refused_by_binary<S: AsRef<OsStr>>(
    root: &Path,
    arguments: &[S],
    code: i32,
    message: &str,
) -> TestResult {
    let held = on_disk(root)?;
    let run = run_binary(root, arguments)?;
    let stderr = String::from_utf8(run.stderr)?;
    assert_eq!(run.status.code(), Some(code), "{message}: {stderr}");
    assert!(stderr.contains(message), "{message}: {stderr}");
    assert_eq!(on_disk(root)?, held, "{message}: the tree moved");
    Ok(())
}

/// `count` pairs of a package `p<N>` and `1.0.0`, as arguments.
fn pairs(count: usize) -> Vec<String> {
    (0..count)
        .flat_map(|index| [format!("p{index}"), "1.0.0".to_owned()])
        .collect()
}

/// A mini tree on disk in a scratch directory of its own, and its root.
fn mini_root(tag: &str) -> Result<(Scratch, std::path::PathBuf), Box<dyn Error>> {
    let scratch = Scratch::new(tag)?;
    let root = scratch.path().join("repo");
    lay_down(&root)?;
    Ok((scratch, root))
}

/// A trailing `--root` exits 2 with its message; the tree stays as it was.
#[test]
fn sim_release_cut_binary_refuses_a_root_with_no_directory() -> TestResult {
    let (_scratch, root) = mini_root("release-cut-binary-root")?;
    let bare = ["lgwks_std", "8.1.0", "--root"];
    refused_by_binary(&root, &bare, 2, "--root has no directory after it")
}

/// 65 pairs exit 2 with their message; 64 pairs pass the parse and the tree
/// refuses them (exit 1). Neither moves the tree.
#[test]
fn sim_release_cut_binary_refuses_the_sixty_fifth_pair() -> TestResult {
    let (_scratch, root) = mini_root("release-cut-binary-pairs")?;
    refused_by_binary(&root, &pairs(65), 2, "more than 64 pairs given")?;
    refused_by_binary(&root, &pairs(64), 1, "p0 is not a member")
}

/// An argument that is not UTF-8 exits 2 with its message; the tree stays as it was.
#[cfg(unix)]
#[test]
fn sim_release_cut_binary_refuses_an_argument_that_is_not_utf8() -> TestResult {
    let (_scratch, root) = mini_root("release-cut-binary-utf8")?;
    let loose = OsString::from_vec(vec![0x38, 0xff, 0x2e]);
    let arguments = [OsString::from("lgwks_std"), loose];
    refused_by_binary(&root, &arguments, 2, "an argument is not UTF-8")
}

/// A stream whose reader is gone, so a write to it fails.
fn broken_pipe() -> Result<Stdio, Box<dyn Error>> {
    let (reader, writer) = std::io::pipe()?;
    drop(reader);
    Ok(Stdio::from(writer))
}

/// Runs the binary at `root` with `arguments` and the given `stdout` and `stderr`.
fn run_with(
    root: &Path,
    arguments: &[&str],
    stdout: Stdio,
    stderr: Stdio,
) -> Result<std::process::Output, Box<dyn Error>> {
    Ok(Command::new(env!("CARGO_BIN_EXE_release-pins"))
        .current_dir(root)
        .arg("--root")
        .arg(root)
        .args(arguments)
        .stdout(stdout)
        .stderr(stderr)
        .output()?)
}

/// A cut whose stdout fails after the files are written exits 3, names the
/// failure on stderr, and the files stay written.
#[test]
fn sim_release_cut_binary_exits_3_when_stdout_fails_after_the_write() -> TestResult {
    let (_scratch, root) = mini_root("release-cut-stdout-gone")?;
    let held = on_disk(&root)?;
    let run = run_with(
        &root,
        &["lgwks_std", "8.1.0"],
        broken_pipe()?,
        Stdio::piped(),
    )?;
    let stderr = String::from_utf8(run.stderr)?;
    assert_eq!(run.status.code(), Some(3), "{stderr}");
    assert!(stderr.contains("cannot write to stdout"), "{stderr}");
    assert_ne!(
        on_disk(&root)?,
        held,
        "the files were written before stdout failed"
    );
    Ok(())
}

/// With stderr gone, a refused plan still exits 1 and bad arguments exit 2; the
/// status follows the failure, never whether the report could be written.
#[test]
fn sim_release_cut_binary_exit_status_does_not_depend_on_stderr() -> TestResult {
    let (_scratch, root) = mini_root("release-cut-stderr-gone")?;
    let held = on_disk(&root)?;
    let runs: [(&[&str], i32); 3] = [
        (&["lgwks_std", "7.9.9"], 1),
        (&["nope", "1.0.0"], 1),
        (&["lgwks_std"], 2),
    ];
    for (arguments, code) in runs {
        let run = run_with(&root, arguments, Stdio::piped(), broken_pipe()?)?;
        assert_eq!(
            run.status.code(),
            Some(code),
            "{arguments:?} with stderr gone"
        );
    }
    assert_eq!(on_disk(&root)?, held, "a refused run moves nothing");
    Ok(())
}

/// A dot-directory and a nested checkout (a `.git` file or a `.git` directory)
/// that hold a lock pinning a member are neither read nor rewritten; the real
/// locks still are.
#[test]
fn sim_release_cut_a_dot_directory_and_a_nested_checkout_are_not_walked() -> TestResult {
    let (_scratch, root) = mini_root("release-cut-nested")?;
    let lock = fs::read_to_string(root.join("Cargo.lock"))?;
    let strays = [
        ".claude/wt/Cargo.lock",
        "nested/Cargo.lock",
        "deep/nested/Cargo.lock",
    ];
    for stray in strays {
        put(&root, stray, &lock)?;
    }
    put(&root, "nested/.git", "gitdir: ../.git/worktrees/nested\n")?;
    put(&root, "deep/nested/.git/HEAD", "ref: refs/heads/main\n")?;
    let labels: Vec<String> = read_tree(&root)?
        .iter()
        .map(|site| site.label().to_owned())
        .collect();
    for stray in strays {
        assert!(
            !labels.iter().any(|label| label == stray),
            "{stray} was read"
        );
    }
    assert!(
        labels.iter().any(|label| label == "bench/Cargo.lock"),
        "{labels:?}"
    );
    let run = run_binary(&root, &["lgwks_std", "8.1.0", "lgwks_bot", "13.1.0"])?;
    assert!(run.status.success(), "{}", String::from_utf8(run.stderr)?);
    for stray in strays {
        assert_eq!(
            fs::read_to_string(root.join(stray))?,
            lock,
            "{stray} was rewritten"
        );
    }
    let real = fs::read_to_string(root.join("bench/Cargo.lock"))?;
    assert_ne!(real, lock, "the real nested lock is cut");
    Ok(())
}

/// A file another writer changed after the tree was read is refused as `Changed`
/// and left as that writer left it; the file before it was written, and nothing
/// after it is.
#[test]
fn sim_release_cut_write_tree_refuses_a_file_changed_since_it_was_read() -> TestResult {
    let scratch = Scratch::new("release-cut-changed")?;
    let root = scratch.path().join("repo");
    let (before, after) = mini_cut(&root)?;
    let other = "[package]\nname = \"lgwks_std\"\nversion = \"8.0.1\"\n# another writer\n";
    fs::write(root.join("crates/lgwks-std/Cargo.toml"), other)?;
    let held = on_disk(&root)?;
    let refused = write_tree(&root, &before, &after);
    assert!(
        matches!(&refused, Err(CutError::Changed { label }) if label == "crates/lgwks-std/Cargo.toml"),
        "{refused:?}"
    );
    for (was, now) in held.iter().zip(on_disk(&root)?) {
        let written = was.0 == "crates/lgwks-bot/Cargo.toml";
        assert_eq!(was.1 != now.1, written, "{} after the refusal", was.0);
    }
    let kept = fs::read_to_string(root.join("crates/lgwks-std/Cargo.toml"))?;
    assert_eq!(kept, other, "the other writer's file is left as it was");
    Ok(())
}

/// A tree whose lock file another writer holds is refused as `Locked` and nothing
/// is written; once the lock is released the same write goes through.
#[test]
fn sim_release_cut_write_tree_refuses_while_another_writer_holds_the_lock() -> TestResult {
    let scratch = Scratch::new("release-cut-locked")?;
    let root = scratch.path().join("repo");
    let (before, after) = mini_cut(&root)?;
    let other = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join(".release-pins.lock"))?;
    other.try_lock()?;
    let held = on_disk(&root)?;
    let refused = write_tree(&root, &before, &after);
    assert!(
        matches!(&refused, Err(CutError::Locked { path }) if path.ends_with(".release-pins.lock")),
        "{refused:?}"
    );
    assert_eq!(on_disk(&root)?, held, "a locked tree is not written");
    drop(other);
    let written = write_tree(&root, &before, &after)?;
    assert!(!written.is_empty(), "the lock is released with its holder");
    Ok(())
}

/// The longest path the system takes, from `getconf`.
#[cfg(unix)]
fn path_max() -> Result<usize, Box<dyn Error>> {
    let run = Command::new("getconf").args(["PATH_MAX", "/"]).output()?;
    Ok(String::from_utf8(run.stdout)?.trim().parse()?)
}

/// A directory the walk can list but whose `.git` marker name is past the longest
/// path cannot be statted: the walk is refused as `Io` at that marker, not read
/// as "no checkout".
#[cfg(unix)]
#[test]
fn sim_release_cut_a_walk_refuses_a_directory_whose_marker_cannot_be_statted() -> TestResult {
    let goal = path_max()?.saturating_sub(3);
    let scratch = Scratch::new("release-cut-long-path")?;
    let mut deep = scratch.path().to_path_buf();
    loop {
        let room = goal.saturating_sub(deep.as_os_str().len().saturating_add(1));
        if room == 0 {
            break;
        }
        deep.push("d".repeat(room.min(200)));
    }
    fs::create_dir_all(&deep)?;
    let refused = files_under(scratch.path(), 200, |_| true, 10_000);
    assert!(
        matches!(&refused, Err(CutError::Io { path, .. }) if path.file_name() == Some(OsStr::new(".git"))),
        "{refused:?}"
    );
    Ok(())
}

/// A scaffold site that lost a pin, whole or by a rename, is drift naming the
/// missing member, and a cut over it is refused with the same words.
#[test]
fn sim_release_cut_a_scaffold_that_lost_a_pin_is_drift_and_refuses_the_cut() -> TestResult {
    let manifest = |name: &str, version: &str| {
        let text = format!("[package]\nname = \"{name}\"\nversion = \"{version}\"\n");
        Site::new(format!("crates/{name}/Cargo.toml"), Kind::Manifest, text)
    };
    let label = "crates/lgwks-deps/src/bin/lgwks/new.rs";
    let cases = [
        ("const STD_VERSION: &str = \"8.0.1\";\n", "lgwks_bot"),
        (
            "const BOT_VERSION: &str = \"13.0.1\";\nconst STD_VERSIONS: &str = \"8.0.1\";\n",
            "lgwks_std",
        ),
    ];
    for (text, missing) in cases {
        let sites = [
            manifest("lgwks_bot", "13.0.1"),
            manifest("lgwks_std", "8.0.1"),
            Site::new(label, Kind::Scaffold, text),
        ];
        let want = [format!("{label}: no pin of {missing}")];
        let found: Vec<String> = drift(&sites, &members_of(&sites)?).into_iter().collect();
        assert_eq!(found, want, "the drift of {text:?}");
        let refused = cut(&sites, &[("lgwks_bot".to_owned(), "13.1.0".to_owned())]);
        assert!(
            matches!(&refused, Err(CutError::Drift { problems }) if *problems == want),
            "{text:?}: {refused:?}"
        );
    }
    Ok(())
}

/// Runs the binary at `root` under a file-size limit of `blocks` 512-byte
/// blocks. The limit binds every user, root too, and with SIGXFSZ ignored (the
/// ignore survives `exec`) a write past it fails with `EFBIG`.
#[cfg(unix)]
fn run_size_limited(
    root: &Path,
    blocks: u64,
    arguments: &[&str],
) -> Result<std::process::Output, Box<dyn Error>> {
    let script = format!("trap '' XFSZ; ulimit -f {blocks}; exec \"$0\" \"$@\"");
    Ok(Command::new("sh")
        .current_dir(root)
        .arg("-c")
        .arg(script)
        .arg(env!("CARGO_BIN_EXE_release-pins"))
        .arg("--root")
        .arg(root)
        .args(arguments)
        .output()?)
}

/// A cut torn by a write past the file-size limit exits 1 and names the
/// recovery on stderr (the built binary, as `cargo run --locked` refuses the
/// half-cut tree); the same plan run again finishes it to a tree with no drift.
/// The limit sits above every small file and below a padded `bench/Cargo.lock`,
/// so the manifests are written and that lock fails, whoever runs the test.
#[cfg(unix)]
#[test]
fn sim_release_cut_binary_names_the_recovery_of_a_torn_cut() -> TestResult {
    let (_scratch, root) = mini_root("release-cut-torn-binary")?;
    let padded = root.join("bench/Cargo.lock");
    let largest = on_disk(&root)?
        .iter()
        .map(|file| file.1.len())
        .max()
        .ok_or("the mini tree holds no file")?;
    let blocks = u64::try_from(largest.div_ceil(512))?.saturating_add(1);
    let mut lock = fs::read_to_string(&padded)?;
    while u64::try_from(lock.len())? <= blocks.saturating_mul(1024) {
        lock.push_str("# padding that carries no pin, so the cut writes a lock past the limit\n");
    }
    fs::write(&padded, lock)?;
    let held = on_disk(&root)?;
    let arguments = ["lgwks_std", "8.1.0", "lgwks_bot", "13.1.0"];
    let torn = run_size_limited(&root, blocks, &arguments)?;
    let stderr = String::from_utf8(torn.stderr)?;
    assert_eq!(torn.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("cannot access"), "{stderr}");
    assert!(stderr.contains("target/debug/release-pins"), "{stderr}");
    assert_ne!(
        on_disk(&root)?,
        held,
        "the files before the failure stay written"
    );
    let again = run_binary(&root, &arguments)?;
    assert!(
        again.status.success(),
        "{}",
        String::from_utf8(again.stderr)?
    );
    let sites = read_tree(&root)?;
    let left = drift(&sites, &members_of(&sites)?);
    assert!(left.is_empty(), "the finished cut leaves {left:?}");
    Ok(())
}

/// `len` symbols of `alphabet`, drawn from `rng`.
fn drawn(alphabet: &[char], len: u32, rng: &mut Rng) -> Result<String, Box<dyn Error>> {
    let mut text = String::new();
    for _ in 0..len {
        let at = usize::try_from(rng.below(u32::try_from(alphabet.len())?))?;
        text.push(*alphabet.get(at).ok_or("a draw past the alphabet")?);
    }
    Ok(text)
}

/// The symbols of a hostile label: a name, a dot, both separators, a drive colon
/// and a NUL.
const LABEL_SYMBOLS: [char; 6] = ['a', '.', '/', '\\', ':', '\0'];

/// The model: a label names a file under a root when every `/` part is a name,
/// never empty, `.` or `..`, and holds no `\` or `:`.
fn names_a_file(label: &str) -> bool {
    label
        .split('/')
        .all(|part| !matches!(part, "" | "." | "..") && !part.contains(['\\', ':']))
}

/// One seed of drawn labels, each written under a root of its own: `Outside` for
/// a label the model refuses, and for any other either the file under the root
/// (`Ok`) or an `Io` the operating system raised; nothing lands outside the roots.
fn one_drawn_label(seed: u64) -> Result<u64, Box<dyn Error>> {
    let scratch = Scratch::new("release-cut-drawn-label")?;
    let boxed = scratch.path().join("box");
    let mut rng = Rng::new(seed);
    let mut trace = Trace::new();
    trace.record_number("seed", seed);
    for index in 0..DRAWS_PER_SEED {
        let root = boxed.join(format!("r{index}"));
        fs::create_dir_all(&root)?;
        let width = rng.between(0, 6);
        let label = drawn(&LABEL_SYMBOLS, width, &mut rng)?;
        let before = [Site::new(label.clone(), Kind::Readme, "old")];
        let after = [Site::new(label.clone(), Kind::Readme, "new")];
        let verdict = match write_tree(&root, &before, &after) {
            Err(CutError::Outside { .. }) => {
                assert!(!names_a_file(&label), "seed {seed}: {label:?} is refused");
                "outside"
            }
            Err(CutError::Io { .. }) => {
                assert!(names_a_file(&label), "seed {seed}: {label:?} raised Io");
                "io"
            }
            Ok(written) => {
                assert!(names_a_file(&label), "seed {seed}: {label:?} was written");
                assert_eq!(written, [label.as_str()], "seed {seed}: {label:?}");
                let held = fs::read_to_string(root.join(&label))?;
                assert_eq!(held, "new", "seed {seed}: {label:?} holds its text");
                "written"
            }
            Err(other) => return unexpected(format!("seed {seed}: {label:?}: {other:?}")),
        };
        trace.record(&format!("{label:?} {verdict}"));
    }
    for path in files_under(scratch.path(), 8, |_| true, 10_000)? {
        assert!(path.starts_with(&boxed), "seed {seed}: {path:?} is outside");
    }
    Ok(trace.hash())
}

/// Labels drawn over `a . / \ : NUL` are refused or written exactly as the model
/// says, and nothing appears outside the root each is written under.
#[test]
fn sim_release_cut_write_tree_label_safety_over_a_drawn_alphabet() -> TestResult {
    replays(one_drawn_label)
}

/// The symbols of a fat-fingered version.
const VERSION_SYMBOLS: [char; 15] = [
    '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', '.', '-', '+', ' ', 'v',
];

/// The edge of a `u64` and two numbers past it, a digit run each.
const EDGE_NUMBERS: [&str; 3] = [
    "18446744073709551615",
    "18446744073709551616",
    "99999999999999999999",
];

/// A version text: half the draws are three digit runs (some at the edge of a
/// `u64`) joined by dots, the rest start empty; symbols are then dropped in anywhere.
fn drawn_version(rng: &mut Rng) -> Result<String, Box<dyn Error>> {
    let (digits, _) = VERSION_SYMBOLS.split_at(10);
    let structured = rng.below(2) == 0;
    let mut text = String::new();
    if structured {
        for part in 0..3 {
            if part > 0 {
                text.push('.');
            }
            if rng.below(8) == 0 {
                let at = usize::try_from(rng.below(3))?;
                text.push_str(EDGE_NUMBERS.get(at).ok_or("a draw past the edges")?);
            } else {
                let width = rng.between(0, 3);
                text.push_str(&drawn(digits, width, rng)?);
            }
        }
    }
    let noise = if structured {
        rng.between(0, 2)
    } else {
        rng.between(1, 8)
    };
    for _ in 0..noise {
        let at = usize::try_from(rng.below(u32::try_from(text.len())?.saturating_add(1)))?;
        text.insert_str(at, &drawn(&VERSION_SYMBOLS, 1, rng)?);
    }
    Ok(text)
}

/// The model: three `.`-joined runs of ASCII digits, each with no leading zero
/// but `0` itself, and none above `u64::MAX`, compared as digit strings.
fn is_plain_triple(text: &str) -> bool {
    let fits = |part: &str| part.len() < 20 || (part.len() == 20 && part <= "18446744073709551615");
    let parts: Vec<&str> = text.split('.').collect();
    parts.len() == 3
        && parts.iter().all(|part| {
            !part.is_empty()
                && part.chars().all(|digit| digit.is_ascii_digit())
                && (*part == "0" || !part.starts_with('0'))
                && fits(part)
        })
}

/// One seed of drawn versions, each cut onto a member at `0.0.0`: taken exactly
/// when the model says so, and refused as `BadVersion` with the text as given.
fn one_drawn_version(seed: u64) -> Result<u64, Box<dyn Error>> {
    let manifest = "[package]\nname = \"a\"\nversion = \"0.0.0\"\n";
    let sites = [
        Site::new("crates/a/Cargo.toml", Kind::Manifest, manifest),
        Site::new("README.md", Kind::Readme, "| `a` | 0.0.0 |\n"),
    ];
    let mut rng = Rng::new(seed);
    let mut trace = Trace::new();
    trace.record_number("seed", seed);
    for _ in 0..DRAWS_PER_SEED.saturating_mul(2) {
        let text = drawn_version(&mut rng)?;
        let plain = is_plain_triple(&text);
        match cut(&sites, &[("a".to_owned(), text.clone())]) {
            Ok(after) => {
                assert!(plain, "seed {seed}: {text:?} was taken");
                let row = after.last().map(|site| site.text().to_owned());
                let want = Some(format!("| `a` | {text} |\n"));
                assert_eq!(row, want, "seed {seed}: {text:?} reaches the README row");
            }
            Err(CutError::BadVersion { text: ref held }) => {
                assert!(!plain && *held == text, "seed {seed}: {text:?} was refused");
            }
            Err(other) => return unexpected(format!("seed {seed}: {text:?}: {other:?}")),
        }
        trace.record(&format!("{text:?} {plain}"));
    }
    Ok(trace.hash())
}

/// Versions drawn over `0-9 . - + space v` are taken exactly when they are plain
/// `MAJOR.MINOR.PATCH` with no leading zero and each part in a `u64`.
#[test]
fn sim_release_cut_version_grammar_over_a_drawn_alphabet() -> TestResult {
    replays(one_drawn_version)
}
