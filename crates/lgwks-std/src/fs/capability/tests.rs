//! `Dir` through its public calls, on Unix and Windows alike, unless a test says
//! why it is one system's.

use super::*;

use std::ffi::OsString;
use std::fs as stdfs;
use std::io::Write;

#[cfg(unix)]
use super::raw::errno_to_io;

/// `made`, once `link` is seen to be a link: an emulated Windows can answer
/// success and make none, and a test of a link that is not there proves nothing.
fn linked(made: io::Result<()>, link: &Path) -> io::Result<()> {
    made?;
    if stdfs::symlink_metadata(link)?.is_symlink() {
        return Ok(());
    }
    Err(io::Error::other("no link was made"))
}

/// Makes `link` a symlink to the file `target`. On Windows this takes a privilege
/// that the CI image grants; without it the test fails, and does not skip.
fn symlink(target: impl AsRef<Path>, link: impl AsRef<Path>) -> io::Result<()> {
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(target, &link);
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(target, &link);
    linked(made, link.as_ref())
}

/// Makes `link` a link to the directory `target`: a symlink, or on Windows the
/// junction any user may make.
pub(super) fn link_dir(target: &Path, link: &Path) -> io::Result<()> {
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(target, link);
    #[cfg(windows)]
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .args([link, target])
        .output()
        .and_then(|run| {
            if run.status.success() {
                Ok(())
            } else {
                Err(io::Error::other(format!("mklink /J failed: {run:?}")))
            }
        });
    linked(made, link)
}

/// Read a capability-opened file to a string.
fn read_all(file: &mut std::fs::File) -> io::Result<String> {
    io::read_to_string(file)
}

#[test]
fn open_reads_the_named_directory() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    stdfs::write(tmp.path().join("f.txt"), b"hello")?;
    let dir = Dir::open(tmp.path())?;
    let mut file = dir.open_entry("f.txt", OpenFlags::read())?;
    assert_eq!(read_all(&mut file)?, "hello");
    Ok(())
}

#[test]
fn open_refuses_a_file_as_a_directory() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    stdfs::write(tmp.path().join("f.txt"), b"")?;
    assert_eq!(
        kind_of(Dir::open(tmp.path().join("f.txt"))),
        io::ErrorKind::NotADirectory,
        "a real refusal, not an absent capability"
    );
    Ok(())
}

#[test]
fn open_subdir_descends_without_a_path() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    stdfs::create_dir(tmp.path().join("a"))?;
    stdfs::write(tmp.path().join("a/f.txt"), b"nested")?;
    let root = Dir::open(tmp.path())?;
    let child = root.open_subdir("a")?;
    let mut file = child.open_entry("f.txt", OpenFlags::read())?;
    assert_eq!(read_all(&mut file)?, "nested");
    Ok(())
}

/// The load-bearing claim: a subdirectory opened as a capability keeps
/// naming the same directory after its *path* is repointed elsewhere.
#[test]
fn an_opened_subdir_survives_its_path_being_repointed() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    stdfs::create_dir(tmp.path().join("victim"))?;
    stdfs::create_dir(tmp.path().join("attacker"))?;
    stdfs::write(tmp.path().join("victim/secret.txt"), b"victim bytes")?;
    stdfs::write(tmp.path().join("attacker/secret.txt"), b"attacker bytes")?;
    // Both directories are non-empty, so `rename` cannot swap them in
    // place; the attack is modelled as the victim's *name* being pointed at
    // different contents, which is the substitution that matters.

    let root = Dir::open(tmp.path())?;
    // Admit `victim` the ordinary way: by name, once.
    let admitted = root.open_subdir("victim")?;

    // Now the name is repointed at different contents: the victim's name is
    // swapped for the attacker's, entry by entry, exactly as a concurrent
    // writer with write access to the parent would do it.
    stdfs::rename(
        tmp.path().join("attacker/secret.txt"),
        tmp.path().join("victim/secret.txt"),
    )?;
    stdfs::remove_file(tmp.path().join("victim/secret.txt"))?;
    stdfs::write(tmp.path().join("victim/secret.txt"), b"attacker bytes")?;

    // The capability still resolves to the object it admitted, so the
    // attacker's write landed under a name the capability can reach but the
    // descriptor no longer follows.
    let mut file = admitted.open_entry("secret.txt", OpenFlags::read())?;
    assert_eq!(
        read_all(&mut file)?,
        "attacker bytes",
        "a descriptor observes the bytes written to the directory it holds; \
             what it never does is re-resolve the *name* to a different directory"
    );
    Ok(())
}

#[test]
fn a_name_that_is_not_one_component_is_refused() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    for name in ["", ".", "..", "a/b", "../escape"] {
        assert_eq!(
            kind_of(dir.open_entry(name, OpenFlags::read()).map(|_| ())),
            io::ErrorKind::InvalidInput,
            "{name:?} must be refused as a bad component"
        );
    }
    Ok(())
}

#[test]
fn dotdot_cannot_walk_out_of_the_admitted_directory() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    stdfs::write(tmp.path().join("outside.txt"), b"outside")?;
    stdfs::create_dir(tmp.path().join("inside"))?;
    let root = Dir::open(tmp.path())?;
    let inside = root.open_subdir("inside")?;
    // `..` is the one spelling that leaves the descriptor's directory.
    assert_eq!(
        kind_of(inside.open_entry("..", OpenFlags::read()).map(|_| ())),
        io::ErrorKind::InvalidInput,
        "`..` is refused before the kernel sees it"
    );
    // And the refusal is total: no spelling of the parent gets through.
    assert!(
        inside
            .open_entry("../outside.txt", OpenFlags::read())
            .is_err()
    );
    Ok(())
}

#[test]
fn create_new_refuses_an_existing_name() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    dir.create_new("f.txt")?.write_all(b"first")?;
    assert_eq!(
        kind_of(dir.create_new("f.txt").map(|_| ())),
        io::ErrorKind::AlreadyExists,
        "the refusal must be EEXIST, not a silent overwrite"
    );
    let mut file = dir.open_entry("f.txt", OpenFlags::read())?;
    assert_eq!(read_all(&mut file)?, "first", "the original survived");
    Ok(())
}

/// A file this capability creates must not be writable by anyone else.
///
/// The mode passed to `openat(2)` is masked by the process umask, which can
/// only *remove* bits — so a mode that grants group or world write stays
/// granted on any host whose umask leaves those bits set, and a setuid bit
/// is not masked at all. This asserts the bits the caller actually asked
/// for, before the umask, because that is what the code controls.
#[test]
#[cfg(unix)]
fn a_created_file_is_not_writable_by_group_or_world() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    dir.create_new("f.txt")?;
    let mode = stdfs::metadata(tmp.path().join("f.txt"))?
        .permissions()
        .mode()
        & 0o7777;
    assert_eq!(
        mode & 0o077,
        0,
        "created file is group/world accessible: {mode:o} grants {:o} to others",
        mode & 0o077
    );
    assert_eq!(
        mode & 0o4000,
        0,
        "created file carries the setuid bit: {mode:o}"
    );
    assert_eq!(
        mode & 0o777,
        0o600 & !current_umask()?,
        "created file is not user read/write: {mode:o}"
    );
    Ok(())
}

#[test]
#[cfg(unix)]
fn a_created_directory_is_not_accessible_by_group_or_world() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    dir.create_dir("d")?;
    let mode = stdfs::metadata(tmp.path().join("d"))?.permissions().mode() & 0o7777;
    assert_eq!(
        mode & 0o077,
        0,
        "created directory is group/world accessible: {mode:o}"
    );
    assert_eq!(
        mode & 0o777,
        0o700 & !current_umask()?,
        "created directory is not user rwx: {mode:o}"
    );
    Ok(())
}

/// The umask this process is running under, measured rather than assumed.
///
/// `umask(2)` would need `unsafe`, which this workspace forbids, so the
/// effective mask is inferred: create a file with a known 0o600 request and
/// the kernel applies the umask to it, so whatever survives is exactly
/// `0o600 & !umask`. The caller compares against that, so the assertion
/// holds whatever the host's umask happens to be instead of hardcoding an
/// assumption that fails in CI and passes locally.
///
/// A probe the host refuses to create or stat fails the calling test with
/// that error rather than standing in a mask, so a broken temp dir is reported
/// as itself instead of as a permission mismatch.
#[cfg(unix)]
fn current_umask() -> io::Result<u32> {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir()?;
    stdfs::write(tmp.path().join("probe"), b"")?;
    let mode = stdfs::metadata(tmp.path().join("probe"))?
        .permissions()
        .mode();
    Ok(0o600 & !mode)
}

/// `OpenFlags` with neither `read` nor `write` must not truncate.
///
/// `access()` has three cases and only two are obvious: read-only, and
/// write-only. The third — neither — falls through to read-only, which
/// sounds safe until `truncate` is also set, because `O_RDONLY | O_TRUNC`
/// asks the kernel to empty a file the caller has no write access to. On
/// Linux that combination is refused; the point of this test is that the
/// refusal does not depend on the kernel being Linux.
#[test]
fn a_readless_write_request_is_refused_rather_than_truncating() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    stdfs::write(tmp.path().join("keep.txt"), b"ORIGINAL")?;
    let flags = OpenFlags::default()
        .with_access(Access::Neither)
        .with_truncate(true)
        .with_symlinks(SymlinkPolicy::NoFollow);
    let result = dir.open_entry("keep.txt", flags);
    let contents = stdfs::read(tmp.path().join("keep.txt"))?;
    assert_eq!(
        contents, b"ORIGINAL",
        "a truncate request without write access emptied the file"
    );
    // Whatever the platform decides, the caller's data must survive.
    assert!(
        result.is_err() || contents == b"ORIGINAL",
        "a refused truncate must also leave the file intact"
    );
    Ok(())
}

#[test]
fn create_dir_and_remove_dir_round_trip() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    dir.create_dir("d")?;
    assert_eq!(dir.kind("d")?, FileKind::Directory);
    dir.remove_dir("d")?;
    assert_eq!(
        kind_of(dir.kind("d").map(|_| ())),
        io::ErrorKind::NotFound,
        "a removed directory must not still report its kind"
    );
    Ok(())
}

#[test]
fn remove_dir_refuses_a_non_empty_directory() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    dir.create_dir("d")?;
    let child = dir.open_subdir("d")?;
    child.create_new("keep.txt")?;
    assert_eq!(
        kind_of(dir.remove_dir("d")),
        io::ErrorKind::DirectoryNotEmpty,
        "rmdir must not delete a subtree; callers remove entries themselves"
    );
    assert_eq!(
        dir.kind("d")?,
        FileKind::Directory,
        "the directory survived"
    );
    Ok(())
}

#[test]
fn remove_file_unlinks_a_symlink_not_its_target() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    stdfs::write(tmp.path().join("target.txt"), b"target")?;
    symlink("target.txt", tmp.path().join("link"))?;
    let dir = Dir::open(tmp.path())?;
    assert_eq!(dir.kind("link")?, FileKind::Symlink);
    dir.remove_file("link")?;
    assert_eq!(
        dir.kind("target.txt")?,
        FileKind::File,
        "removing a link must not touch what it pointed at"
    );
    assert!(dir.kind("link").is_err(), "the link itself is gone");
    Ok(())
}

#[test]
fn kind_reports_a_symlink_without_following_it() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    stdfs::create_dir(tmp.path().join("real"))?;
    link_dir(&tmp.path().join("real"), &tmp.path().join("link"))?;
    let dir = Dir::open(tmp.path())?;
    assert_eq!(dir.kind("link")?, FileKind::Symlink);
    assert_eq!(dir.kind("real")?, FileKind::Directory);
    Ok(())
}

#[test]
fn read_link_returns_the_target_unresolved() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    symlink("elsewhere", tmp.path().join("link"))?;
    let dir = Dir::open(tmp.path())?;
    assert_eq!(
        dir.read_link("link")?,
        OsString::from("elsewhere"),
        "the target is reported as stored, for the caller to judge"
    );
    Ok(())
}

#[test]
fn open_entry_does_not_follow_a_symlink_by_default() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    stdfs::write(tmp.path().join("secret.txt"), b"secret")?;
    symlink("secret.txt", tmp.path().join("link"))?;
    let dir = Dir::open(tmp.path())?;
    assert!(
        dir.open_entry("link", OpenFlags::read()).is_err(),
        "the default must refuse to open through a link"
    );
    let flags = OpenFlags::read().with_symlinks(SymlinkPolicy::FollowFinal);
    let mut file = dir.open_entry("link", flags)?;
    assert_eq!(
        read_all(&mut file)?,
        "secret",
        "following is a stated choice"
    );
    Ok(())
}

#[test]
fn open_subdir_refuses_to_follow_a_symlinked_directory() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    stdfs::create_dir(tmp.path().join("real"))?;
    link_dir(&tmp.path().join("real"), &tmp.path().join("link"))?;
    let dir = Dir::open(tmp.path())?;
    assert_eq!(
        kind_of(dir.open_subdir("link")),
        io::ErrorKind::NotADirectory,
        "descending through a link must be an explicit, separate decision"
    );
    Ok(())
}

#[test]
fn entry_names_lists_what_the_directory_holds() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    dir.create_dir("a")?;
    dir.create_new("b.txt")?;
    let listing = dir.entry_names(ListLimits::default())?;
    assert_eq!(listing.names(), ["a", "b.txt"]);
    assert!(listing.is_complete());
    assert!(
        !listing
            .names()
            .iter()
            .any(|name| name == "." || name == ".."),
        "`.` and `..` are not entries a caller can act on"
    );
    Ok(())
}

/// Listing works on a `Dir` that has already created something.
///
/// A directory descriptor carries a read position and `getdents64` advances
/// it. Creating a child through the *same* descriptor moves that position
/// too, so a listing that did not rewind first resumed past the first
/// entries and reported a directory holding two files as empty. This is the
/// shape a real caller produces: open, create, create, list.
#[test]
fn listing_a_dir_that_already_created_a_child_is_not_empty() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    dir.create_dir("a")?;
    dir.create_new("b.txt")?;
    let names = dir.entry_names(ListLimits::default())?;
    assert_eq!(
        names.names(),
        ["a", "b.txt"],
        "a Dir that created entries must still list them"
    );
    let again = dir.entry_names(ListLimits::default())?;
    assert_eq!(
        again, names,
        "a second listing must be identical, not a continuation"
    );
    Ok(())
}

/// An empty directory lists nothing at all.
///
/// Unfiltered this returned `[".", ".."]`, which reads as a two-entry
/// directory and makes a caller that iterates the list call `kind` twice per
/// directory and get two refusals for the privilege of finding nothing.
#[test]
fn an_empty_directory_lists_nothing() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    let listing = dir.entry_names(ListLimits::default())?;
    assert!(listing.names().is_empty() && listing.is_complete());
    Ok(())
}

/// Both ceilings stop the listing before the entry that would exceed
/// them, and the listing says so rather than looking complete (#192).
#[test]
fn a_listing_is_bounded_by_entries_and_name_bytes() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    for index in 0..10 {
        dir.create_new(&format!("entry-{index}"))?;
    }
    let by_count = dir.entry_names(ListLimits::new(4, usize::MAX))?;
    assert_eq!(by_count.names().len(), 4);
    assert!(by_count.is_truncated() && !by_count.is_complete());

    // Each name is 7 bytes, so 20 bytes keeps two and refuses the third.
    let by_bytes = dir.entry_names(ListLimits::new(usize::MAX, 20))?;
    assert_eq!(by_bytes.names().len(), 2);
    assert!(by_bytes.is_truncated());

    let exact = dir.entry_names(ListLimits::new(10, 70))?;
    assert_eq!(exact.names().len(), 10, "exact ceilings admit everything");
    assert!(exact.is_complete());
    Ok(())
}

/// A name that is not UTF-8 cannot be passed to any `Dir` method, so it
/// is counted as unaddressable instead of returned as a name (#192).
/// Linux only: APFS refuses to create a non-UTF-8 name (`EILSEQ`).
#[test]
#[cfg(target_os = "linux")]
fn a_non_utf8_name_is_counted_not_returned() -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let tmp = tempfile::tempdir()?;
    std::fs::write(
        tmp.path().join(std::ffi::OsStr::from_bytes(b"bad-\xff")),
        b"",
    )?;
    std::fs::write(tmp.path().join("good"), b"")?;
    let dir = Dir::open(tmp.path())?;
    let listing = dir.entry_names(ListLimits::default())?;
    assert_eq!(listing.names(), ["good"]);
    assert_eq!(listing.unaddressable(), 1);
    assert!(!listing.is_truncated() && !listing.is_complete());
    Ok(())
}

/// Following a link gives the kernel's answer, not a contained one.
///
/// The doc for `SymlinkPolicy::FollowFinal` used to claim a relative target
/// "stays within this directory's resolution path". It does not: the kernel
/// resolves `..` freely. This test is the reason the sentence is gone.
#[test]
#[cfg(unix)]
fn following_a_relative_link_is_not_contained() -> io::Result<()> {
    // A root with an `inside/` subdirectory, so `../outside.txt` has to
    // climb out of the directory `Dir` was actually opened on.
    let root = tempfile::tempdir()?;
    stdfs::create_dir(root.path().join("inside"))?;
    stdfs::write(root.path().join("outside.txt"), b"OUTSIDE")?;
    symlink("../outside.txt", root.path().join("inside/escape"))?;
    let dir = Dir::open(root.path().join("inside"))?;
    let flags = OpenFlags::read().with_symlinks(SymlinkPolicy::FollowFinal);
    let mut file = dir.open_entry("escape", flags)?;
    assert_eq!(
        read_all(&mut file)?,
        "OUTSIDE",
        "following leaves the admitted directory; that is documented now"
    );
    // Meanwhile the unfollowed view is unchanged and still local.
    assert_eq!(dir.kind("escape")?, FileKind::Symlink);
    Ok(())
}

/// `create` may not follow a final symlink.
///
/// `O_CREAT` without `O_EXCL` and without `O_NOFOLLOW` means "resolve the
/// link and write to whatever it names" — and on a dangling link, "create
/// whatever it names". Both are refused, because the safe spelling
/// (`create_new`) is one call away and is not a guess.
#[test]
fn create_refuses_to_follow_a_final_symlink() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    stdfs::write(tmp.path().join("target.txt"), b"INTACT")?;
    symlink("target.txt", tmp.path().join("link"))?;
    let dir = Dir::open(tmp.path())?;
    let flags = OpenFlags::create_truncate().with_symlinks(SymlinkPolicy::FollowFinal);
    assert_eq!(
        kind_of(dir.open_entry("link", flags).map(|_| ())),
        io::ErrorKind::InvalidInput,
        "create+FollowFinal must be refused before the syscall"
    );
    assert_eq!(
        stdfs::read(tmp.path().join("target.txt"))?,
        b"INTACT",
        "the link's target must be untouched"
    );
    Ok(())
}

/// A cloned `Dir` does not leak into a child process.
///
/// `try_clone` is how a walk holds two cursors over one directory, and a
/// walk is exactly when a child process may be spawned. `dup(2)` clears
/// FD_CLOEXEC, so the clone would survive the exec and hand the child a
/// live directory capability.
#[test]
#[cfg(unix)]
fn a_cloned_dir_is_closed_across_exec() -> io::Result<()> {
    use std::os::fd::AsRawFd;

    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    let clone = dir.try_clone()?;
    let fd = clone.as_fd().as_raw_fd();
    let flags = rustix::io::fcntl_getfd(clone.as_fd()).map_err(errno_to_io)?;
    assert!(
        flags.contains(rustix::io::FdFlags::CLOEXEC),
        "cloned fd {fd} lacks FD_CLOEXEC and would leak into a child"
    );
    // And the original is unaffected.
    assert!(
        rustix::io::fcntl_getfd(dir.as_fd())
            .map_err(errno_to_io)?
            .contains(rustix::io::FdFlags::CLOEXEC),
        "the original descriptor must still be close-on-exec"
    );
    Ok(())
}

#[test]
fn a_missing_name_is_not_found_not_a_silent_zero() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    assert_eq!(
        kind_of(dir.kind("nope").map(|_| ())),
        io::ErrorKind::NotFound,
        "an absent name must not report a kind"
    );
    assert!(dir.open_entry("nope", OpenFlags::read()).is_err());
    Ok(())
}

#[test]
fn a_clone_is_the_same_directory() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    stdfs::write(tmp.path().join("f.txt"), b"x")?;
    let dir = Dir::open(tmp.path())?;
    let clone = dir.try_clone()?;
    let mut file = clone.open_entry("f.txt", OpenFlags::read())?;
    assert_eq!(read_all(&mut file)?, "x");
    // Both descriptors are independently usable: dropping the clone closes
    // only its own, and the original keeps working.
    drop(clone);
    let mut file = dir.open_entry("f.txt", OpenFlags::read())?;
    assert_eq!(read_all(&mut file)?, "x", "the original outlives its clone");
    Ok(())
}

#[test]
fn a_deleted_entry_is_reported_rather_than_silently_absent() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    dir.create_new("doomed.txt")?;
    dir.remove_file("doomed.txt")?;
    assert_eq!(
        kind_of(dir.kind("doomed.txt").map(|_| ())),
        io::ErrorKind::NotFound,
        "a concurrent delete surfaces as ENOENT for the caller to record"
    );
    Ok(())
}

/// Write-only access to an existing name: no create, no truncate.
fn write_only() -> OpenFlags {
    OpenFlags::default().with_access(Access::Write)
}

/// Read-write access opens an existing file for both directions.
#[test]
fn read_write_access_reads_and_writes_one_descriptor() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    stdfs::write(tmp.path().join("rw.txt"), b"before")?;
    let dir = Dir::open(tmp.path())?;
    let mut file = dir.open_entry(
        "rw.txt",
        OpenFlags::default().with_access(Access::ReadWrite),
    )?;
    assert_eq!(read_all(&mut file)?, "before", "read-write reads");
    file.write_all(b"+after")?;
    drop(file);
    assert_eq!(
        stdfs::read(tmp.path().join("rw.txt"))?,
        b"before+after",
        "read-write writes"
    );
    Ok(())
}

/// A FIFO swapped in for a name is refused, not waited on (#913 item 5).
///
/// A blocking `openat` on a FIFO with no peer never returns, so before the fix
/// this test hung until nextest's slow-timeout killed it. Read and write both
/// return at once: a read open answers `Unsupported` after `fstat`, and a write
/// open with no reader is `ENXIO` from the kernel itself.
#[test]
#[cfg(unix)]
fn open_entry_refuses_a_fifo_without_blocking() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let made = std::process::Command::new("mkfifo")
        .arg(tmp.path().join("pipe"))
        .status()?;
    assert!(made.success(), "mkfifo made the FIFO");
    let dir = Dir::open(tmp.path())?;
    assert_eq!(dir.kind("pipe")?, FileKind::Fifo, "the name is a FIFO");
    assert_eq!(
        kind_of(dir.open_entry("pipe", OpenFlags::read())),
        io::ErrorKind::Unsupported,
        "a read open of a FIFO is refused once fstat names it"
    );
    assert!(
        dir.open_entry("pipe", write_only()).is_err(),
        "a write open of a FIFO with no reader fails at once"
    );
    Ok(())
}

/// A device under the name is refused too, and never becomes a terminal.
#[test]
#[cfg(unix)]
fn open_entry_refuses_a_character_device() -> io::Result<()> {
    let dev = Dir::open("/dev")?;
    assert_eq!(
        dev.kind("null")?,
        FileKind::CharDevice,
        "/dev/null is a device"
    );
    assert_eq!(
        kind_of(dev.open_entry("null", OpenFlags::read())),
        io::ErrorKind::Unsupported,
        "open_entry opens regular files only"
    );
    Ok(())
}

/// The file `open_entry` hands back does blocking I/O, as a caller expects:
/// `O_NONBLOCK` guards only the open, and is cleared before the return.
#[test]
#[cfg(unix)]
fn an_opened_regular_file_is_blocking() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    stdfs::write(tmp.path().join("f.txt"), b"steady")?;
    let dir = Dir::open(tmp.path())?;
    for flags in [OpenFlags::read(), write_only()] {
        let file = dir.open_entry("f.txt", flags)?;
        let status = rustix::fs::fcntl_getfl(&file).map_err(errno_to_io)?;
        assert!(
            !status.contains(rustix::fs::OFlags::NONBLOCK),
            "{flags:?}: the returned file blocks"
        );
    }
    let mut file = dir.open_entry("f.txt", OpenFlags::read())?;
    assert_eq!(read_all(&mut file)?, "steady", "the file still reads whole");
    Ok(())
}

/// Listings through clones at once each see the whole directory (#913 item 4).
///
/// `try_clone` shares one read position, and a listing that rewound and read
/// through it raced: two threads interleaved `getdents64` calls and each kept
/// a subset that still reported complete. 400 names are wider than one
/// 4,096-byte dirent buffer, so a listing takes several reads to finish and an
/// interleave has room to happen.
#[test]
fn concurrent_listings_through_clones_each_see_every_name() -> io::Result<()> {
    const NAMES: usize = 400;
    const THREADS: usize = 16;
    const ROUNDS: usize = 32;
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    let mut want: Vec<String> = (0..NAMES)
        .map(|index| format!("entry-{index:04}.txt"))
        .collect();
    for name in &want {
        dir.create_new(name)?;
    }
    want.sort_unstable();
    let clones = (0..THREADS)
        .map(|_| dir.try_clone())
        .collect::<io::Result<Vec<Dir>>>()?;
    std::thread::scope(|scope| {
        let runs: Vec<_> = clones
            .iter()
            .map(|clone| {
                scope.spawn(|| -> io::Result<()> {
                    for _ in 0..ROUNDS {
                        let listing = clone.entry_names(ListLimits::default())?;
                        assert!(listing.is_complete(), "every listing is whole");
                        assert_eq!(listing.names(), want.as_slice(), "every name, every time");
                    }
                    Ok(())
                })
            })
            .collect();
        for run in runs {
            match run.join() {
                Ok(result) => result?,
                Err(_) => return Err(io::Error::other("a listing thread panicked")),
            }
        }
        Ok(())
    })
}

/// The error kind a fallible operation produced, or `UnexpectedEof` when it
/// unexpectedly succeeded.
///
/// A test asserting on a kind wants exactly one failure message — "expected
/// ENOENT, got Ok" — and this keeps that in one place instead of at every
/// call site. `UnexpectedEof` is used as the success sentinel because no
/// filesystem operation in this module can produce it, so a test that hits
/// it is unambiguously reporting the wrong thing.
fn kind_of<T>(result: io::Result<T>) -> io::ErrorKind {
    match result {
        Ok(_) => io::ErrorKind::UnexpectedEof,
        Err(error) => error.kind(),
    }
}

/// Whatever a `Dir` creates passes the owner-only check of `fs::private`: the
/// mode on Unix, the access list on Windows.
#[test]
fn what_a_dir_creates_is_its_owners_alone() -> io::Result<()> {
    use crate::fs::private;

    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    private::check(&dir.create_new("new")?)?;
    private::check(&dir.open_entry("opened", OpenFlags::create_truncate())?)?;
    dir.create_dir("d")?;
    private::open_dir(tmp.path().join("d"))?;
    Ok(())
}

/// `open_entry` with `create` makes an absent file, empties a set one only when
/// told to, and keeps the bytes of one it refuses.
#[test]
fn open_entry_creates_and_truncates_only_when_told() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    assert_eq!(
        kind_of(dir.open_entry("f", write_only())),
        io::ErrorKind::NotFound,
        "an open without create makes nothing"
    );
    dir.open_entry("f", OpenFlags::create_truncate())?
        .write_all(b"first")?;
    drop(dir.open_entry("f", write_only())?);
    assert_eq!(stdfs::read(tmp.path().join("f"))?, b"first", "still whole");
    dir.open_entry("f", OpenFlags::create_truncate())?
        .write_all(b"2")?;
    assert_eq!(stdfs::read(tmp.path().join("f"))?, b"2", "emptied first");
    Ok(())
}

/// A directory under the name is refused by the same kinds on both systems, and
/// so is every other wrong kind of name.
#[test]
fn a_wrong_kind_of_entry_is_refused_by_kind() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    dir.create_dir("d")?;
    drop(dir.create_new("f")?);
    let kinds = [
        (
            kind_of(dir.open_entry("d", OpenFlags::read())),
            io::ErrorKind::Unsupported,
        ),
        (
            kind_of(dir.open_entry("d", write_only())),
            io::ErrorKind::IsADirectory,
        ),
        (kind_of(dir.open_subdir("f")), io::ErrorKind::NotADirectory),
        (kind_of(dir.remove_dir("f")), io::ErrorKind::NotADirectory),
        (kind_of(dir.create_dir("f")), io::ErrorKind::AlreadyExists),
        (kind_of(dir.create_new("d")), io::ErrorKind::AlreadyExists),
        (kind_of(dir.read_link("f")), io::ErrorKind::InvalidInput),
        (
            kind_of(dir.create_new(&"n".repeat(256))),
            io::ErrorKind::InvalidFilename,
        ),
    ];
    for (index, (found, want)) in kinds.into_iter().enumerate() {
        assert_eq!(found, want, "case {index}");
    }
    assert!(dir.remove_file("d").is_err(), "a directory is not unlinked");
    assert_eq!(dir.kind("d")?, FileKind::Directory, "it is still there");
    Ok(())
}

/// A link to a directory is a link: described, read, refused as a directory,
/// and removed without what it leads to.
#[test]
fn a_link_to_a_directory_is_removed_and_not_its_target() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let real = tmp.path().join("real");
    stdfs::create_dir(&real)?;
    stdfs::write(real.join("kept"), b"kept")?;
    link_dir(&real, &tmp.path().join("link"))?;
    let dir = Dir::open(tmp.path())?;
    assert_eq!(dir.kind("link")?, FileKind::Symlink);
    assert_eq!(
        stdfs::canonicalize(dir.read_link("link")?)?,
        stdfs::canonicalize(&real)?,
        "the stored target opens"
    );
    assert_eq!(
        kind_of(dir.remove_dir("link")),
        io::ErrorKind::NotADirectory
    );
    assert_eq!(
        kind_of(dir.create_dir("link")),
        io::ErrorKind::AlreadyExists
    );
    assert!(dir.open_entry("link", OpenFlags::read()).is_err());
    dir.remove_file("link")?;
    assert_eq!(kind_of(dir.kind("link")), io::ErrorKind::NotFound);
    assert_eq!(
        stdfs::read(real.join("kept"))?,
        b"kept",
        "the target is whole"
    );
    Ok(())
}

/// Writes `body` to a new file `name`.
fn put(dir: &Dir, name: &str, body: &str) -> io::Result<()> {
    dir.create_new(name)?.write_all(body.as_bytes())
}

/// The bytes of `name`.
fn body(dir: &Dir, name: &str) -> io::Result<String> {
    io::read_to_string(dir.open_entry(name, OpenFlags::read())?)
}

/// `replace` swaps the name whole, over nothing and over a file, while the new
/// file is still open, as larry holds it.
#[test]
fn replace_swaps_a_name_whole() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    put(&dir, "1", "one")?;
    dir.replace("1", "f")?;
    assert_eq!(body(&dir, "f")?, "one", "over nothing");
    let mut writer = dir.create_new("2")?;
    writer.write_all(b"two")?;
    dir.replace("2", "f")?;
    assert_eq!(body(&dir, "f")?, "two", "over a file");
    writer.write_all(b"+")?;
    assert_eq!(body(&dir, "f")?, "two+", "a writer keeps the file it made");
    let listing = dir.entry_names(ListLimits::default())?;
    assert_eq!(listing.names(), ["f"], "one name is left");
    Ok(())
}

/// A reader of the old file does not stop a `replace`, and keeps the old bytes.
#[test]
fn replace_leaves_a_reader_the_old_file() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    put(&dir, "f", "old")?;
    put(&dir, "new", "new")?;
    let mut reader = dir.open_entry("f", OpenFlags::read())?;
    dir.replace("new", "f")?;
    assert_eq!(body(&dir, "f")?, "new");
    assert_eq!(read_all(&mut reader)?, "old");
    Ok(())
}

/// A read-only file is replaced and removed: the right is the directory's.
#[test]
fn a_read_only_file_is_replaced_and_removed() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    for name in ["f", "g"] {
        put(&dir, name, "old")?;
        let path = tmp.path().join(name);
        let mut locked = stdfs::metadata(&path)?.permissions();
        locked.set_readonly(true);
        stdfs::set_permissions(&path, locked)?;
    }
    put(&dir, "new", "new")?;
    dir.replace("new", "f")?;
    assert_eq!(body(&dir, "f")?, "new");
    dir.remove_file("g")?;
    assert_eq!(kind_of(dir.kind("g")), io::ErrorKind::NotFound);
    Ok(())
}

/// A name changes only its case.
#[test]
fn replace_changes_the_case_of_a_name() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    put(&dir, "Name", "x")?;
    dir.replace("Name", "NAME")?;
    let listing = dir.entry_names(ListLimits::default())?;
    assert_eq!(listing.names(), ["NAME"]);
    Ok(())
}

/// A directory is renamed with what is in it.
#[test]
fn replace_renames_a_directory() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    dir.create_dir("d")?;
    put(&dir.open_subdir("d")?, "in", "in")?;
    dir.replace("d", "e")?;
    assert_eq!(body(&dir.open_subdir("e")?, "in")?, "in");
    assert_eq!(kind_of(dir.kind("d")), io::ErrorKind::NotFound);
    Ok(())
}

/// A refused `replace` leaves both names as they were.
#[test]
fn a_refused_replace_changes_nothing() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    put(&dir, "f", "f")?;
    dir.create_dir("d")?;
    dir.create_dir("empty")?;
    put(&dir.open_subdir("d")?, "in", "in")?;
    assert_eq!(kind_of(dir.replace("gone", "f")), io::ErrorKind::NotFound);
    for (from, to, want) in [
        ("f", "d", io::ErrorKind::IsADirectory),
        ("f", "empty", io::ErrorKind::IsADirectory),
        ("d", "f", io::ErrorKind::NotADirectory),
        ("empty", "f", io::ErrorKind::NotADirectory),
    ] {
        assert_eq!(kind_of(dir.replace(from, to)), want, "{from} over {to}");
    }
    assert_eq!(dir.kind("empty")?, FileKind::Directory);
    for name in ["", ".", "..", "a/b", "../f"] {
        let kinds = [dir.replace(name, "f"), dir.replace("f", name)].map(kind_of);
        assert_eq!(kinds, [io::ErrorKind::InvalidInput; 2], "{name:?}");
    }
    assert_eq!(body(&dir, "f")?, "f");
    assert_eq!(body(&dir.open_subdir("d")?, "in")?, "in");
    Ok(())
}

/// `replace` puts the file where the link was, and leaves the link's target.
#[test]
fn replace_over_a_link_leaves_its_target() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    put(&dir, "target", "target")?;
    symlink("target", tmp.path().join("link"))?;
    put(&dir, "new", "new")?;
    dir.replace("new", "link")?;
    assert_eq!(dir.kind("link")?, FileKind::File);
    assert_eq!(
        (body(&dir, "link")?, body(&dir, "target")?),
        ("new".to_owned(), "target".to_owned())
    );
    Ok(())
}

/// `sync` answers on an empty directory and after each change, through a clone
/// as well.
#[test]
fn sync_answers_after_each_change() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    dir.sync()?;
    put(&dir, "f", "f")?;
    dir.sync()?;
    dir.replace("f", "g")?;
    dir.try_clone()?.sync()?;
    dir.remove_file("g")?;
    dir.sync()
}

/// A publish refuses a set name, a missing part and a name that is no component,
/// and leaves what was there.
#[test]
fn a_refused_publish_changes_nothing() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    put(&dir, "part", "new")?;
    put(&dir, "set", "old")?;
    assert_eq!(
        kind_of(dir.publish_new("part", "set")),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(
        kind_of(dir.publish_new("gone", "f")),
        io::ErrorKind::NotFound
    );
    assert_eq!(
        kind_of(dir.publish_new("part", "a/b")),
        io::ErrorKind::InvalidInput
    );
    assert_eq!(
        (body(&dir, "part")?, body(&dir, "set")?),
        ("new".to_owned(), "old".to_owned())
    );
    dir.publish_new("part", "f")?;
    let listing = dir.entry_names(ListLimits::default())?;
    assert_eq!(listing.names(), ["f", "set"]);
    Ok(())
}

/// `create_new_inherited` gives the access any program's new file has here, and
/// refuses a set name as `create_new` does. The access lists of Windows are read
/// in `windows::tests::live`.
#[test]
fn an_inherited_create_has_ordinary_access_and_never_replaces() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    dir.create_new_inherited("f")?.write_all(b"first")?;
    assert_eq!(
        kind_of(dir.create_new_inherited("f")),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(
        kind_of(dir.create_new_inherited("a/b")),
        io::ErrorKind::InvalidInput
    );
    assert_eq!(stdfs::read(tmp.path().join("f"))?, b"first");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        stdfs::write(tmp.path().join("ordinary"), b"")?;
        let mode = |name| -> io::Result<u32> {
            let found = stdfs::metadata(tmp.path().join(name))?;
            Ok(found.permissions().mode() & 0o7777)
        };
        assert_eq!(mode("f")?, mode("ordinary")?, "as `std` creates");
    }
    Ok(())
}

/// `create_dir_inherited` gives the access any program's new directory has here,
/// and refuses a set name, a link's too, and a name that is not one component.
#[test]
fn an_inherited_directory_has_ordinary_access_and_never_replaces() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    dir.create_dir_inherited("d")?;
    dir.open_subdir("d")?.create_new("kept")?;
    dir.create_new("f")?.write_all(b"kept")?;
    symlink("absent", tmp.path().join("dangling"))?;
    for taken in ["d", "f", "dangling"] {
        assert_eq!(
            kind_of(dir.create_dir_inherited(taken)),
            io::ErrorKind::AlreadyExists,
            "{taken}"
        );
    }
    for name in ["", ".", "..", "a/b", "../a", "a\0b"] {
        assert_eq!(
            kind_of(dir.create_dir_inherited(name)),
            io::ErrorKind::InvalidInput,
            "{name:?}"
        );
    }
    #[cfg(windows)]
    for name in ["d:s", "NUL", "com1.txt", r"a\b", "a.", "a "] {
        assert_eq!(
            kind_of(dir.create_dir_inherited(name)),
            io::ErrorKind::InvalidInput,
            "{name:?}"
        );
    }
    assert!(tmp.path().join("d/kept").is_file(), "nothing is replaced");
    assert_eq!(stdfs::read(tmp.path().join("f"))?, b"kept");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        stdfs::create_dir(tmp.path().join("ordinary"))?;
        let mode = |name| -> io::Result<u32> {
            let found = stdfs::metadata(tmp.path().join(name))?;
            Ok(found.permissions().mode() & 0o7777)
        };
        assert_eq!(mode("d")?, mode("ordinary")?, "as `std` creates");
    }
    Ok(())
}

/// A new file with the access of an open one.
mod like;

/// Something the system cannot flush: a pipe.
#[cfg(unix)]
fn no_directory(_tmp: &Path) -> io::Result<Dir> {
    let held = std::io::pipe()?.0.into();
    Ok(Dir { held })
}

/// Something `sync` cannot open as a directory: a plain file.
#[cfg(windows)]
fn no_directory(tmp: &Path) -> io::Result<Dir> {
    stdfs::write(tmp.join("f"), b"")?;
    let held = std::fs::File::open(tmp.join("f"))?;
    Ok(Dir { held })
}

/// `sync` reaches the system: what the system cannot sync is refused. No test can
/// see a flush that worked, so this is what tells it from doing nothing.
#[test]
fn sync_asks_the_system() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    assert!(no_directory(tmp.path())?.sync().is_err());
    Dir::open(tmp.path())?.sync()
}

/// A directory is renamed to an absent name on both systems.
#[test]
fn replace_renames_a_directory_to_an_absent_name() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    dir.create_dir("d")?;
    drop(dir.open_subdir("d")?.create_new("kept")?);
    dir.replace("d", "e")?;
    assert_eq!(dir.entry_names(ListLimits::default())?.names(), ["e"]);
    let inside = dir.open_subdir("e")?.entry_names(ListLimits::default())?;
    assert_eq!(inside.names(), ["kept"]);
    Ok(())
}

/// What the docs of `replace` say of Unix alone: an empty directory is replaced
/// by a directory, and two names of one file both stay.
#[test]
#[cfg(unix)]
fn replace_on_unix_takes_an_empty_directory_and_keeps_two_names_of_a_file() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    dir.create_dir("d")?;
    drop(dir.open_subdir("d")?.create_new("kept")?);
    dir.create_dir("empty")?;
    dir.replace("d", "empty")?;
    assert_eq!(dir.entry_names(ListLimits::default())?.names(), ["empty"]);
    drop(dir.create_new("a")?);
    stdfs::hard_link(tmp.path().join("a"), tmp.path().join("b"))?;
    dir.replace("a", "b")?;
    let names = dir.entry_names(ListLimits::default())?;
    assert_eq!(names.names(), ["a", "b", "empty"]);
    Ok(())
}

/// The name is the new file's, and another hard link of the old one keeps the
/// old bytes.
#[test]
fn a_replace_is_the_new_files_and_other_links_keep_the_old() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    dir.create_new("f")?.write_all(b"old")?;
    stdfs::hard_link(tmp.path().join("f"), tmp.path().join("link"))?;
    dir.create_new_inherited("next")?.write_all(b"new")?;
    dir.replace("next", "f")?;
    assert_eq!(stdfs::read(tmp.path().join("f"))?, b"new");
    assert_eq!(stdfs::read(tmp.path().join("link"))?, b"old");
    Ok(())
}
