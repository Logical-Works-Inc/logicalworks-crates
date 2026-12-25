//! `Dir::create_new_like` through its public call: what both systems share, and
//! what a Unix file's access is. The access lists of Windows are read in
//! `windows::tests::like`.

use super::*;

/// The old file `old` with the bytes `old` in `dir`, open for reading only.
fn old(dir: &Dir) -> io::Result<stdfs::File> {
    dir.create_new("old")?.write_all(b"old")?;
    dir.open_entry("old", OpenFlags::read())
}

/// A name that is set, a directory's and a dangling link's too, or that is not one
/// plain name, is refused, and what is there stays. Nothing new appears.
#[test]
fn a_taken_or_special_name_is_refused() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    let old = old(&dir)?;
    dir.create_dir("d")?;
    symlink("absent", tmp.path().join("dangling"))?;
    for taken in ["old", "d", "dangling"] {
        assert_eq!(
            kind_of(dir.create_new_like(taken, &old)),
            io::ErrorKind::AlreadyExists,
            "{taken}"
        );
    }
    let mut special = vec!["", ".", "..", "a/b", "../a", "a\0b"];
    if cfg!(windows) {
        special.extend(["old:s", "new::$DATA", "NUL", "com1.txt", r"a\b", "a.", "a "]);
    }
    for name in special {
        assert_eq!(
            kind_of(dir.create_new_like(name, &old)),
            io::ErrorKind::InvalidInput,
            "{name:?}"
        );
    }
    assert_eq!(stdfs::read(tmp.path().join("old"))?, b"old");
    assert!(!tmp.path().join("absent").exists(), "no link is followed");
    let listing = dir.entry_names(ListLimits::default())?;
    let mut names = listing.names().to_vec();
    names.sort();
    assert_eq!(names, ["d", "dangling", "old"]);
    Ok(())
}

/// A directory has another kind of access list, and a pipe none: both are refused,
/// and no file is made.
#[test]
fn an_old_that_is_no_file_makes_nothing() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    #[cfg(unix)]
    let folder = stdfs::File::open(tmp.path())?;
    #[cfg(windows)]
    let folder = dir.held.try_clone()?;
    assert_eq!(
        kind_of(dir.create_new_like("new", &folder)),
        io::ErrorKind::IsADirectory
    );
    let (reader, _writer) = io::pipe()?;
    #[cfg(unix)]
    let pipe = stdfs::File::from(std::os::fd::OwnedFd::from(reader));
    #[cfg(windows)]
    let pipe = stdfs::File::from(std::os::windows::io::OwnedHandle::from(reader));
    assert_eq!(
        kind_of(dir.create_new_like("new", &pipe)),
        io::ErrorKind::Unsupported
    );
    assert_eq!(dir.entry_names(ListLimits::default())?.names(), [""; 0]);
    Ok(())
}

/// The whole of a rewrite: the new file is empty, takes the new bytes and the old
/// name.
#[test]
fn a_file_is_rewritten() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    let old = old(&dir)?;
    let mut new = dir.create_new_like("new", &old)?;
    assert_eq!(new.metadata()?.len(), 0, "no byte is copied");
    new.write_all(b"new")?;
    drop((old, new));
    dir.replace("new", "old")?;
    assert_eq!(stdfs::read(tmp.path().join("old"))?, b"new");
    Ok(())
}

/// The access of Unix files.
#[cfg(unix)]
mod unix {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

    use super::super::super::unix::{take_back, without_the_group};
    use super::*;

    /// The mode of `file`, its type left out.
    fn mode(file: &stdfs::File) -> io::Result<u32> {
        Ok(file.metadata()?.mode() & 0o7777)
    }

    /// Every mode is taken whatever the umask, but for the set-id and sticky bits.
    /// The old file is renamed and another given its name, then deleted: the handle
    /// decides each time.
    #[test]
    fn a_mode_is_the_open_files() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = Dir::open(tmp.path())?;
        let old = old(&dir)?;
        for wanted in [
            0o600, 0o644, 0o666, 0o777, 0o400, 0o000, 0o604, 0o7755, 0o4711,
        ] {
            old.set_permissions(stdfs::Permissions::from_mode(wanted))?;
            let new = dir.create_new_like("new", &old)?;
            assert_eq!(mode(&new)?, wanted & 0o777, "{wanted:o}");
            dir.remove_file("new")?;
        }
        old.set_permissions(stdfs::Permissions::from_mode(0o640))?;
        dir.replace("old", "away")?;
        dir.create_new_inherited("old")?;
        assert_eq!(mode(&dir.create_new_like("renamed", &old)?)?, 0o640);
        dir.remove_file("away")?;
        assert_eq!(mode(&dir.create_new_like("deleted", &old)?)?, 0o640);
        Ok(())
    }

    /// The old file may be in another directory than the new one.
    #[test]
    fn an_old_file_from_elsewhere_will_do() -> io::Result<()> {
        let (here, there) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let old = old(&Dir::open(there.path())?)?;
        old.set_permissions(stdfs::Permissions::from_mode(0o644))?;
        let new = Dir::open(here.path())?.create_new_like("new", &old)?;
        assert_eq!(mode(&new)?, 0o644);
        Ok(())
    }

    /// One entry of a POSIX access list as the kernel stores it: the tag, the
    /// rights, and who, or everyone the tag means.
    #[cfg(target_os = "linux")]
    fn entry(tag: u16, rights: u16, who: u32) -> Vec<u8> {
        let mut made = tag.to_le_bytes().to_vec();
        made.extend(rights.to_le_bytes());
        made.extend(who.to_le_bytes());
        made
    }

    /// The access list of an old file is taken whole, and one that the new file got
    /// from its directory goes, so that no mode opens its entries.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_posix_list_is_the_old_files() -> io::Result<()> {
        use rustix::fs::{XattrFlags, fgetxattr, fsetxattr};

        let none = u32::MAX;
        // Version 2: the owner, user 4242, the group, the mask, everyone else.
        let list = |named: u16| {
            let mut made = 2_u32.to_le_bytes().to_vec();
            for one in [
                entry(1, 6, none),
                entry(2, named, 4242),
                entry(4, 0, none),
                entry(0x10, 6, none),
                entry(0x20, 0, none),
            ] {
                made.extend(one);
            }
            made
        };
        let tmp = tempfile::tempdir()?;
        let dir = Dir::open(tmp.path())?;
        let old = old(&dir)?;
        let access = c"system.posix_acl_access";
        let read = |file: &stdfs::File| {
            let mut found = vec![0_u8; 256];
            fgetxattr(file, access, found.as_mut_slice()).map(|size| {
                found.truncate(size);
                found
            })
        };
        // The new file would get this one from its directory.
        let default = c"system.posix_acl_default";
        let set = fsetxattr(&dir.held, default, &list(6), XattrFlags::empty());
        if set == Err(rustix::io::Errno::OPNOTSUPP) {
            writeln!(io::stderr(), "NOT RUN: no access lists on this file system")?;
            return Ok(());
        }
        set?;
        assert!(
            read(&dir.create_new_inherited("plain")?).is_ok(),
            "the control"
        );
        old.set_permissions(stdfs::Permissions::from_mode(0o660))?;
        let new = dir.create_new_like("new", &old)?;
        assert_eq!(read(&new), Err(rustix::io::Errno::NODATA), "it is gone");
        assert_eq!(mode(&new)?, 0o660);
        // Now the old file has a list, whose group has less than the mode shows.
        fsetxattr(&old, access, &list(4), XattrFlags::empty())?;
        assert_eq!(mode(&old)?, 0o660, "the mode shows the mask");
        let new = dir.create_new_like("listed", &old)?;
        assert_eq!(read(&new)?, list(4), "every entry");
        assert_eq!(mode(&new)?, 0o660);
        Ok(())
    }

    /// The old file's group is given where its mode tells it from everyone. Needs a
    /// second group that this process may give: one it is in, or any for root. A volume
    /// may ignore owners, and then says yes and changes nothing: there the group is as
    /// one that may not be given.
    #[test]
    fn a_group_is_taken_where_it_matters() -> io::Result<()> {
        let mut second = None;
        let mut ignoring = None;
        for tmp in [tempfile::tempdir()?, tempfile::tempdir_in("/tmp")?] {
            let dir = Dir::open(tmp.path())?;
            let old = old(&dir)?;
            let own = old.metadata()?.gid();
            let any = rustix::process::geteuid()
                .is_root()
                .then(|| own.saturating_add(1));
            let groups = rustix::process::getgroups()?;
            let mut others = groups.iter().map(|group| group.as_raw()).chain(any);
            let Some(other) = others.find(|&id| id != own) else {
                continue;
            };
            std::os::unix::fs::fchown(&old, None, Some(other))?;
            if old.metadata()?.gid() == own {
                ignoring = Some((tmp, dir, own));
                continue;
            }
            for (mode, group) in [(0o640, other), (0o604, other), (0o644, own), (0o600, own)] {
                old.set_permissions(stdfs::Permissions::from_mode(mode))?;
                let new = dir.create_new_like("new", &old)?;
                assert_eq!(new.metadata()?.gid(), group, "{mode:o}");
                assert_eq!(super::unix::mode(&new)?, mode);
                dir.remove_file("new")?;
            }
            old.set_permissions(stdfs::Permissions::from_mode(0o640))?;
            second = Some((tmp, old, other));
        }
        let Some((_there, old, other)) = second else {
            writeln!(
                io::stderr(),
                "NOT RUN: no second group that a file here takes"
            )?;
            return Ok(());
        };
        if let Some((_here, dir, own)) = ignoring.filter(|&(_, _, own)| own != other) {
            let new = dir.create_new_like("new", &old)?;
            assert_eq!(new.metadata()?.gid(), own, "the premise: it is ignored");
            assert_eq!(super::unix::mode(&new)?, 0o600, "its group gets nothing");
        }
        Ok(())
    }

    /// A refused group: its rights are cut to everyone's, which lets nobody new in.
    /// Every mode is tried. Where the group had a right less than everyone, where the
    /// file has a list, and where the reason is another one, the error stands.
    #[test]
    fn a_refused_group_lets_nobody_new_in() {
        use rustix::io::Errno;

        let left = |mode, has_list, errno: Errno| {
            without_the_group(mode, has_list, errno_to_io(errno))
                .map_err(|error| error.raw_os_error())
        };
        let refused = |errno: Errno| Err(Some(errno.raw_os_error()));
        for (mode, expected) in [
            (0o664, 0o644),
            (0o640, 0o600),
            (0o775, 0o755),
            (0o751, 0o711),
        ] {
            assert_eq!(left(mode, false, Errno::PERM), Ok(expected), "{mode:o}");
        }
        for mode in [0o604, 0o641, 0o626] {
            let refusal = left(mode, false, Errno::PERM);
            assert_eq!(refusal, refused(Errno::PERM), "{mode:o}");
        }
        for mode in 0..=0o777_u32 {
            let (group, everyone) = ((mode >> 3) & 7, mode & 7);
            match left(mode, false, Errno::PERM) {
                Ok(new) => {
                    assert_eq!(new & 0o707, mode & 0o707, "{mode:o}: the others stay");
                    assert_eq!((new >> 3) & 7, everyone, "{mode:o}: the new group");
                    assert_eq!(everyone & !group, 0, "{mode:o}: the old group");
                }
                Err(_) => assert_ne!(everyone & !group, 0, "{mode:o}: refused"),
            }
            assert_eq!(left(mode, true, Errno::PERM), refused(Errno::PERM));
            assert_eq!(left(mode, false, Errno::IO), refused(Errno::IO));
        }
    }

    /// The same, asked of the system by files of a group that this process is not in:
    /// the login records of Linux, and on a Mac a file made below `/tmp`, which takes
    /// the group of its directory.
    #[test]
    fn a_group_that_cannot_be_given_is_left_out() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = Dir::open(tmp.path())?;
        let own = dir.create_new("own")?.metadata()?.gid();
        let shared = tempfile::tempdir_in("/tmp")?;
        let made = stdfs::File::create(shared.path().join("made"))?;
        let mut theirs = Vec::new();
        for path in ["/var/log/wtmp", "/var/log/lastlog", "/run/utmp"] {
            if let Ok(file) = stdfs::File::open(path) {
                let mode = mode(&file)?;
                theirs.push((file, mode));
            }
        }
        for mode in [0o664, 0o640, 0o604] {
            theirs.push((made.try_clone()?, mode));
        }
        let mut tried = 0_usize;
        for (old, wanted) in theirs {
            let group = old.metadata()?.gid();
            let may_give = rustix::process::geteuid().is_root()
                || rustix::process::getgroups()?
                    .iter()
                    .any(|one| one.as_raw() == group);
            let (of_group, of_everyone) = ((wanted >> 3) & 7, wanted & 7);
            if may_give || group == own || of_group == of_everyone {
                continue;
            }
            if mode(&old)? != wanted {
                old.set_permissions(stdfs::Permissions::from_mode(wanted))?;
            }
            tried = tried.saturating_add(1);
            let new = dir.create_new_like("new", &old);
            if of_everyone & !of_group == 0 {
                let new = new?;
                let expected = (wanted & 0o707) | (of_everyone << 3);
                assert_eq!(mode(&new)?, expected, "{wanted:o}");
                assert_eq!(new.metadata()?.gid(), own, "{wanted:o}");
                dir.remove_file("new")?;
            } else {
                assert_eq!(kind_of(new), io::ErrorKind::PermissionDenied);
                assert!(dir.kind("new").is_err(), "{wanted:o}: nothing is left");
            }
        }
        if tried == 0 {
            writeln!(io::stderr(), "NOT RUN: no file of a group that is not ours")?;
        }
        Ok(())
    }

    /// After a failure the new file goes, and the first reason is the error. Where it
    /// cannot go, the error keeps its kind and says that a file is left; a file that
    /// has taken the name is never removed.
    #[test]
    fn a_file_that_stays_is_told_of() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = Dir::open(tmp.path())?;
        let reason = || io::Error::new(io::ErrorKind::PermissionDenied, "the first reason");
        let back = |made: &stdfs::File| {
            let error = take_back(&dir.held, "new", made, reason());
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
            let said = error.to_string();
            assert!(said.starts_with("the first reason"), "{said}");
            said.contains("still there")
        };
        let made = dir.create_new("new")?;
        assert!(!back(&made), "it is removed");
        assert!(dir.kind("new").is_err());
        assert!(!back(&made), "it was gone already");

        let made = dir.create_new("new")?;
        dir.replace("new", "moved")?;
        assert!(back(&made), "it has another name");
        dir.create_new("new")?.write_all(b"theirs")?;
        assert!(back(&made), "and its own is taken");
        assert_eq!(stdfs::read(tmp.path().join("new"))?, b"theirs");
        dir.remove_file("new")?;

        // A directory that lets nothing be removed; it stops everyone but root.
        let made = dir.create_new("new")?;
        let allow = |mode| stdfs::set_permissions(tmp.path(), stdfs::Permissions::from_mode(mode));
        allow(0o500)?;
        let left = back(&made);
        allow(0o700)?;
        assert_eq!(left, dir.kind("new").is_ok(), "what is said is so");
        assert_eq!(left, !rustix::process::geteuid().is_root());
        Ok(())
    }
}
