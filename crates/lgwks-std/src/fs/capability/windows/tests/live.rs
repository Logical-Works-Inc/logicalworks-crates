//! What only the live kernel answers.

use std::fs;
use std::io::Write as _;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::super::super::{Dir, OpenFlags};
use super::*;

/// Say one line on the error stream, for who reads the run.
fn note(text: &str) -> io::Result<()> {
    let mut errors = io::stderr().lock();
    writeln!(errors, "{text}")
}

/// Names equal but for case are one name to every call.
#[test]
fn a_name_is_found_whatever_its_case() -> Outcome {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    dir.create_new("README")?.write_all(b"old")?;
    dir.create_dir("Folder")?;
    let taken = Some(io::ErrorKind::AlreadyExists);
    assert_eq!(kind_of(dir.create_new("readme")), taken);
    assert_eq!(kind_of(dir.create_dir("FOLDER")), taken);
    assert_eq!(dir.kind("ReadMe")?, FileKind::File);
    drop(dir.open_subdir("fOLDER")?);
    dir.create_new("part")?.write_all(b"new")?;
    assert_eq!(kind_of(dir.publish_new("PART", "Readme")), taken);
    assert_eq!(fs::read(tmp.path().join("README"))?, b"old");
    dir.replace("PART", "readme")?;
    assert_eq!(fs::read(tmp.path().join("README"))?, b"new");
    dir.remove_file("rEADME")?;
    assert_eq!(dir.entry_names(ListLimits::default())?.names(), ["Folder"]);
    Ok(())
}

/// What Windows reads specially never reaches the file it would reach.
#[test]
fn a_name_windows_reads_specially_reaches_nothing() -> Outcome {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    dir.create_new("f")?.write_all(b"kept")?;
    for name in ["f.", "f ", "f::$DATA", "f:s", "NUL", r".\f", r"..\f", "f?"] {
        let refused = Some(io::ErrorKind::InvalidInput);
        let flags = OpenFlags::create_truncate();
        assert_eq!(kind_of(dir.open_entry(name, flags)), refused, "{name:?}");
        assert_eq!(kind_of(dir.remove_file(name)), refused, "{name:?}");
    }
    assert_eq!(fs::read(tmp.path().join("f"))?, b"kept");
    Ok(())
}

/// A name another handle does not share is refused, and nothing changes.
#[test]
fn an_unshared_file_is_neither_replaced_nor_removed() -> Outcome {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    dir.create_new("f")?.write_all(b"kept")?;
    dir.create_new("new")?.write_all(b"new")?;
    let held = File::options()
        .read(true)
        .share_mode(1)
        .open(tmp.path().join("f"))?;
    assert!(dir.replace("new", "f").is_err(), "over a held name");
    assert_eq!(code(dir.remove_file("f")), Some(32));
    drop(held);
    assert_eq!(fs::read(tmp.path().join("f"))?, b"kept");
    assert_eq!(fs::read(tmp.path().join("new"))?, b"new");
    Ok(())
}

/// The right on the directory is enough to replace a file that names only
/// others, as on Unix: here one that only the system may open.
#[test]
fn a_file_of_others_is_replaced_by_the_directorys_right() -> Outcome {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    dir.create_new("f")?.write_all(b"theirs")?;
    dir.create_new("new")?.write_all(b"new")?;
    let user = std::env::var("USERNAME")?;
    set_access(&tmp.path().join("f"), &["/remove", &user])?;
    let root = Open::of(&NATIVE, &dir.held);
    let look = open_one(&root, &Component::of("f")?, Ask::itself(0)).map(drop);
    note(&format!("a look at it: {look:?}"))?;
    assert_eq!(code(look), Some(5), "the look is denied");
    dir.replace("new", "f")?;
    assert_eq!(fs::read(tmp.path().join("f"))?, b"new");
    assert!(dir.kind("new").is_err(), "the old name is gone");
    Ok(())
}

/// Marks the directory `path` with a tag of no driver: `REPARSE_GUID_DATA_BUFFER`
/// with one byte of data. Bit 28 lets a directory with the tag have children;
/// bit 29, which would make it a link, is clear.
fn mark(path: &Path) -> io::Result<()> {
    let mut told = [0_u8; 25];
    told[..4].copy_from_slice(&0x1000_7A21_u32.to_le_bytes());
    told[4] = 1;
    told[8..24].fill(0x5A);
    set_point(path, &told)
}

/// Turns the empty directory `path` itself into a junction to `target`:
/// `REPARSE_DATA_BUFFER` with a mount point's names, the second of them empty.
fn turn_into_junction(path: &Path, target: &Path) -> io::Result<()> {
    let text = format!(r"\??\{}", target.display());
    let names: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let short = |size: usize| u16::try_from(size).map_err(io::Error::other);
    let length = short(names.len())?;
    // Four lengths and offsets, the name, its zero, and the empty name's.
    let data = short(names.len().saturating_add(12))?;
    let mut told = JUNCTION.to_le_bytes().to_vec();
    for word in [data, 0, 0, length, length.saturating_add(2), 0] {
        told.extend(word.to_le_bytes());
    }
    told.extend(names);
    told.extend([0; 4]);
    set_point(path, &told)
}

/// The names in `path`, each with its bytes, or `None` for a directory.
fn contents(path: &Path) -> io::Result<BTreeMap<OsString, Option<Vec<u8>>>> {
    fs::read_dir(path)?
        .map(|entry| {
            let entry = entry?;
            let bytes = if entry.file_type()?.is_dir() {
                None
            } else {
                Some(fs::read(entry.path())?)
            };
            Ok((entry.file_name(), bytes))
        })
        .collect()
}

/// The held directory itself is turned into a junction to `outside`. Every
/// call refuses, and nothing in `outside` is reached or changed, a rename and
/// a link of a source opened before the turn and moved away included.
#[test]
fn a_held_directory_turned_into_a_junction_leads_nowhere() -> Outcome {
    let tmp = tempfile::tempdir()?;
    let (inner, outside) = (tmp.path().join("held"), tmp.path().join("outside"));
    fs::create_dir(&inner)?;
    fs::create_dir(&outside)?;
    fs::create_dir(outside.join("sub"))?;
    fs::write(outside.join("victim"), b"kept")?;
    let before = contents(&outside)?;

    let dir = Dir::open(&inner)?;
    dir.create_new("part")?.write_all(b"in")?;
    let root = Open::of(&NATIVE, &dir.held);
    let part = Component::of("part")?;
    let source = open_one(&root, &part, Ask::itself(DELETE | WRITE_ATTRIBUTES))?;
    fs::rename(inner.join("part"), tmp.path().join("moved"))?;
    turn_into_junction(&inner, &outside)?;
    assert_eq!(contents(&inner)?, before, "the path leads to `outside` now");

    let planted = Component::of("planted")?;
    let source_file = File::open(tmp.path().join("moved"))?;
    let follow = OpenFlags::read().with_symlinks(SymlinkPolicy::FollowFinal);
    let calls = [
        ("subdir", dir.open_subdir("sub").map(drop)),
        (
            "read",
            dir.open_entry("victim", OpenFlags::read()).map(drop),
        ),
        ("follow", dir.open_entry("victim", follow).map(drop)),
        (
            "truncate",
            dir.open_entry("victim", OpenFlags::create_truncate())
                .map(drop),
        ),
        ("kind", dir.kind("victim").map(drop)),
        ("read_link", dir.read_link("victim").map(drop)),
        ("create_new", dir.create_new("planted").map(drop)),
        (
            "create_new_inherited",
            dir.create_new_inherited("planted").map(drop),
        ),
        ("create_dir", dir.create_dir("planted")),
        ("create_dir_inherited", dir.create_dir_inherited("planted")),
        (
            "create_new_like",
            dir.create_new_like("planted", &source_file).map(drop),
        ),
        ("remove_file", dir.remove_file("victim")),
        ("remove_dir", dir.remove_dir("sub")),
        ("replace", dir.replace("victim", "planted")),
        ("publish_new", dir.publish_new("victim", "planted")),
        ("sync", dir.sync()),
        (
            "entry_names",
            dir.entry_names(ListLimits::default()).map(drop),
        ),
        ("link", link_as(&source.open(), &root, &planted)),
        ("rename", rename_over(&source.open(), &root, &planted)),
    ];
    for &(call, ref answered) in &calls {
        note(&format!("{call}: {answered:?}"))?;
    }
    assert_eq!(contents(&outside)?, before, "`outside` is untouched");
    for (call, answered) in calls {
        assert_eq!(code(answered), Some(267), "{call} refuses the held link");
    }
    // What stops a call that does not look first is Windows and the flag.
    let victim = Component::of("victim")?;
    let stopped = open_at(&root, &victim, Ask::itself(0)).map(drop);
    note(&format!("the kernel's own answer: {stopped:x?}"))?;
    let status = stopped.err().ok_or("the flag stops the open")?;
    assert_eq!(status_error(&NATIVE, status).raw_os_error(), Some(1921));
    assert_eq!(fs::read(tmp.path().join("moved"))?, b"in", "still there");
    Ok(())
}

/// What this Windows does when a rename meets a directory, without the look
/// `replace` takes first: shown for the record, since Microsoft documents it
/// for the older rename alone. What must hold is asserted: a directory with
/// something in it is never lost, and neither is what was to be renamed.
#[test]
fn a_rename_never_loses_what_a_directory_holds() -> Outcome {
    for (source, target) in [
        ("file", "empty"),
        ("file", "full"),
        ("folder", "file"),
        ("folder", "empty"),
        ("folder", "full"),
    ] {
        let tmp = tempfile::tempdir()?;
        let dir = Dir::open(tmp.path())?;
        dir.create_new("file")?.write_all(b"file")?;
        for (name, inside) in [("empty", None), ("full", Some("a")), ("folder", Some("b"))] {
            dir.create_dir(name)?;
            if let Some(inside) = inside {
                drop(dir.open_subdir(name)?.create_new(inside)?);
            }
        }
        let root = Open::of(&NATIVE, &dir.held);
        let opened = open_one(&root, &Component::of(source)?, Ask::itself(DELETE))?;
        let done = rename_over(&opened.open(), &root, &Component::of(target)?);
        drop(opened);
        note(&format!("{source} over {target}: {done:?}"))?;
        let full = contents(&tmp.path().join("full"))?;
        assert!(full.contains_key(&OsString::from("a")), "{source}: kept");
        let now = tmp.path().join(if done.is_ok() { target } else { source });
        if source == "file" {
            assert_eq!(fs::read(now)?, b"file", "over {target}");
        } else {
            let moved = contents(&now)?;
            assert!(moved.contains_key(&OsString::from("b")), "over {target}");
        }
    }
    Ok(())
}

/// Whether nobody else holds `path`: it opens for one handle alone.
fn is_free(path: &Path) -> io::Result<bool> {
    let alone = File::options()
        .read(true)
        .share_mode(0)
        .custom_flags(BACKUP_SEMANTICS)
        .open(path);
    match alone {
        Ok(_alone) => Ok(true),
        Err(error) if error.raw_os_error() == Some(32) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Whether `path` is free before `limit` has passed. A scanner that holds a
/// new file for a moment is waited out; a child that got the handle holds it
/// for as long as it runs, so no wait makes that one free.
fn becomes_free(path: &Path, limit: Duration) -> io::Result<bool> {
    let start = Instant::now();
    loop {
        let free = is_free(path)?;
        if free || start.elapsed() >= limit {
            return Ok(free);
        }
        std::thread::yield_now();
    }
}

/// A child started while a `Dir` and its files are open gets none of them:
/// once they are closed here, each name is free while the child still runs.
/// The file the child is given on purpose is not, so the question works.
#[test]
fn no_child_process_gets_a_handle() -> Outcome {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("root");
    fs::create_dir(&path)?;
    let dir = Dir::open(&path)?;
    dir.create_dir("sub")?;
    let sub = dir.open_subdir("sub")?;
    let clone = sub.try_clone()?;
    let files = [
        dir.create_new("new")?,
        dir.create_new_inherited("inherited")?,
        dir.open_entry("opened", OpenFlags::create_truncate())?,
    ];
    let mut child = Command::new("cmd")
        .args(["/D", "/C", "set /p line="])
        .stdin(Stdio::piped())
        .stdout(dir.create_new("given")?)
        .stderr(Stdio::null())
        .spawn()?;
    drop((dir, sub, clone, files));
    let free = ["", "sub", "new", "inherited", "opened"]
        .map(|name| becomes_free(&path.join(name), Duration::from_secs(5)));
    let given = is_free(&path.join("given"));
    let running = child.try_wait()?.is_none();
    // Its end of the pipe closes, so it reads the end and leaves.
    let input = child.stdin.take();
    drop(input);
    child.wait()?;
    assert!(running, "the child ran all the while");
    let free = free.into_iter().collect::<io::Result<Vec<_>>>()?;
    assert_eq!(free, [true; 5], "the child holds none of them");
    assert!(!given?, "the child holds what it was given");
    Ok(())
}

/// What `icacls` says of `path`, without the path.
pub(super) fn icacls(path: &Path) -> Result<String, Box<dyn std::error::Error>> {
    let run = Command::new("icacls").arg(path).output()?;
    let said = String::from_utf8_lossy(&run.stdout).into_owned();
    let shown = path.display().to_string();
    Ok(said.replace(&shown, "").split_whitespace().collect())
}

/// Changes the access list of `path` by `icacls` with `told`.
pub(super) fn set_access(path: &Path, told: &[&str]) -> Outcome {
    let run = Command::new("icacls").arg(path).args(told).output()?;
    if run.status.success() {
        Ok(())
    } else {
        Err(format!("icacls {told:?} failed: {run:?}").into())
    }
}

/// The lists of a file made in `path` by `create_new_inherited`, by
/// `create_new` and by `std`.
fn lists_of_new_files(path: &Path) -> Result<[String; 3], Box<dyn std::error::Error>> {
    let dir = Dir::open(path)?;
    drop(dir.create_new_inherited("inherited")?);
    drop(dir.create_new("owners")?);
    fs::write(path.join("ordinary"), b"")?;
    let lists = [
        icacls(&path.join("inherited"))?,
        icacls(&path.join("owners"))?,
        icacls(&path.join("ordinary"))?,
    ];
    note(&format!("inherited, owners, ordinary: {lists:?}"))?;
    assert!(lists.iter().all(|list| list.contains(":(")), "{lists:?}");
    Ok(lists)
}

/// `create_new_inherited` gives the list any program's new file has there:
/// with the entry the directory hands down (`(I)`), for everyone (`S-1-1-0`)
/// to read; `create_new` takes none.
#[test]
fn an_inherited_file_has_its_directorys_access() -> Outcome {
    let tmp = tempfile::tempdir()?;
    set_access(tmp.path(), &["/grant", "*S-1-1-0:(OI)(CI)(R)"])?;
    let [inherited, owners, ordinary] = lists_of_new_files(tmp.path())?;
    assert!(ordinary.contains("(I)(R)"), "an ordinary file: {ordinary}");
    assert_eq!(inherited, ordinary);
    assert!(!owners.contains("(I)"), "the owner's file: {owners}");
    // A directory takes the entry with what it hands on in its turn.
    Dir::open(tmp.path())?.create_dir_inherited("made")?;
    fs::create_dir(tmp.path().join("std"))?;
    let [made, plain] = ["made", "std"].map(|name| icacls(&tmp.path().join(name)));
    let (made, plain) = (made?, plain?);
    assert!(plain.contains("(I)(OI)(CI)(R)"), "a directory: {plain}");
    assert_eq!(made, plain);
    Ok(())
}

/// Where the directory hands nothing down, `create_new_inherited` gives the
/// default list of the process, as any program's new file has it. The entry
/// for everyone is the directory's own: no `(OI)`, so no file takes it. The others
/// are removed by name too: a new directory may hold what it inherited without
/// the mark that `/inheritance:r` goes by.
#[test]
fn a_file_has_the_default_access_where_nothing_is_inherited() -> Outcome {
    let tmp = tempfile::tempdir()?;
    let bare = ["/inheritance:r", "/grant:r", "*S-1-1-0:(F)"];
    set_access(tmp.path(), &bare)?;
    let user = std::env::var("USERNAME")?;
    let others = ["/remove", "*S-1-5-18", "*S-1-5-32-544", "*S-1-3-0", &user];
    set_access(tmp.path(), &others)?;
    let [inherited, _owners, ordinary] = lists_of_new_files(tmp.path())?;
    assert!(!ordinary.contains("(I)"), "an ordinary file: {ordinary}");
    assert_eq!(inherited, ordinary);
    Ok(())
}

/// A directory with a reparse tag that is no link, and no driver, is an
/// ordinary folder: described, entered, listed, written in and synced.
#[test]
fn a_directory_with_a_drivers_tag_is_usable() -> Outcome {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    dir.create_dir("marked")?;
    mark(&tmp.path().join("marked"))?;
    assert_eq!(dir.kind("marked")?, FileKind::Directory);
    let marked = dir.open_subdir("marked")?;
    marked.create_new("f")?.write_all(b"in")?;
    marked.replace("f", "g")?;
    marked.sync()?;
    assert_eq!(marked.entry_names(ListLimits::default())?.names(), ["g"]);
    marked.remove_file("g")?;
    drop(marked);
    dir.remove_dir("marked")?;
    Ok(())
}

/// An empty root has no `.`; a directory below it lists nothing either way.
/// The root of the system volume lists, through the same calls.
#[test]
fn a_volume_root_is_opened_and_listed() -> Outcome {
    let root = format!(r"{}\", std::env::var("SystemDrive")?);
    let dir = Dir::open(root)?;
    assert!(!dir.entry_names(ListLimits::default())?.names().is_empty());
    Ok(())
}
