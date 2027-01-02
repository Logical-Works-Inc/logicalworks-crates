//! What a held directory on Windows is asked for a name, and what the answer means
//! (INV-FS-DIR-1, INV-FS-DIR-2, ADR 0132).
//!
//! Each call goes through the seam in the parent module, which holds every
//! `unsafe`. The rules are on that module's page: a name is opened as itself, the
//! open handle is judged and never the name, and a held directory that has become a
//! link is refused.

#![forbid(unsafe_code)]

use std::io;

use super::super::list::Collector;
use super::super::wide::{self, Component};
use super::super::{Access, FileKind, OpenFlags, SymlinkPolicy, refused};
use super::words::{
    ACCESS_DENIED, ATTRIBUTE_DIRECTORY, ATTRIBUTE_REPARSE_POINT, CANNOT_ACCESS, CREATE, DELETE,
    DISPOSE, DISPOSE_EX, DISPOSE_NOW, DONT_REPARSE, GENERIC_READ, GENERIC_WRITE, IS_A_DIRECTORY,
    IS_A_LINK, LINK, MET_A_LINK, NO_MORE_FILES, NOT_A_DIRECTORY, NOT_FOUND, ONLY_DIRECTORY, OPEN,
    OPEN_OR_CREATE, OPEN_REPARSE_POINT, READ_DIRECTORY, RENAME, RENAME_EX, RENAME_OVER,
    STATUS_INVALID_PARAMETER, STATUS_REPARSE_POINT, STATUS_TAG_NOT_HANDLED, TAG_AF_UNIX,
    TAG_LX_BLK, TAG_LX_CHR, TAG_LX_FIFO, TYPE_DISK, WRITE_ATTRIBUTES,
};
use super::{
    Answer as _, Ask, BasicInformation, Change, ListingBuffer, NameInformation, Open, Owned,
    SecurityBuffer, TagInformation, answer, list_of, open_at, served_by, set, status_error,
};

/// [`open_at`], with the refusal as an error, and asked again without
/// `OBJ_DONT_REPARSE` by a Windows that does not know it. A held directory that
/// has become a link is refused as one.
pub(super) fn open_one<'api>(
    directory: &Open<'api>,
    name: &Component,
    ask: Ask<'_>,
) -> io::Result<Owned<'api>> {
    let status = match open_at(directory, name, ask) {
        Ok(owned) => return Ok(owned),
        Err(status) => status,
    };
    let error = status_error(directory.api, status);
    let unknown = status == STATUS_INVALID_PARAMETER && ask.object & DONT_REPARSE != 0;
    // The name itself is not gone through, so what stopped the open is the held
    // directory, if it is a link now. Any other cause keeps its own error.
    let stopped = matches!(error.raw_os_error(), Some(IS_A_LINK | MET_A_LINK));
    if unknown || stopped {
        no_link_held(directory)?;
    }
    if !unknown {
        return refused(error);
    }
    open_at(directory, name, Ask { object: 0, ..ask })
        .or_else(|status| refused(status_error(directory.api, status)))
}

/// Refuses a held directory that another program has turned into a link: the
/// check just before a call that cannot carry `OBJ_DONT_REPARSE`.
pub(super) fn no_link_held(directory: &Open<'_>) -> io::Result<()> {
    if traced(Facts::of(directory))?.is_link() {
        return refused(io::Error::from_raw_os_error(NOT_A_DIRECTORY));
    }
    Ok(())
}

/// What an open handle holds.
#[derive(Clone, Copy, Debug)]
pub(super) struct Facts {
    /// It is a directory; a link to one is, too.
    pub(super) directory: bool,
    /// Its reparse tag, when it is a reparse point.
    pub(super) tag: Option<u32>,
}

impl Facts {
    /// Reads them. The tag is asked for only where there is one: FAT refuses
    /// the question.
    pub(super) fn of(open: &Open<'_>) -> io::Result<Self> {
        let mut basic = BasicInformation::EMPTY;
        answer(open, &mut basic)?;
        let tag = if basic.attributes & ATTRIBUTE_REPARSE_POINT == 0 {
            None
        } else {
            let mut found = TagInformation::EMPTY;
            answer(open, &mut found)?;
            Some(found.tag)
        };
        Ok(Self {
            directory: basic.attributes & ATTRIBUTE_DIRECTORY != 0,
            tag,
        })
    }

    /// Whether it is a directory and no link to one.
    pub(super) fn is_real_directory(self) -> bool {
        self.directory && !self.is_link()
    }

    /// Whether it stands for another name: a symlink, a junction, a mount point.
    pub(super) fn is_link(self) -> bool {
        self.tag.is_some_and(wide::is_link)
    }

    /// Its kind, in the terms both systems share.
    pub(super) fn kind(self) -> FileKind {
        match self.tag {
            Some(tag) if wide::is_link(tag) => FileKind::Symlink,
            Some(TAG_AF_UNIX) => FileKind::Socket,
            Some(TAG_LX_FIFO) => FileKind::Fifo,
            Some(TAG_LX_CHR) => FileKind::CharDevice,
            Some(TAG_LX_BLK) => FileKind::BlockDevice,
            _ if self.directory => FileKind::Directory,
            _ => FileKind::File,
        }
    }
}

/// Opens `name` without following it, and says what it is. What a driver serves
/// is opened through that driver; a link comes back as itself, for the caller to
/// refuse. `ask` opens the name itself.
pub(super) fn open_judged<'api>(
    directory: &Open<'api>,
    name: &Component,
    ask: Ask<'_>,
) -> io::Result<(Owned<'api>, Facts)> {
    let itself = open_one(directory, name, ask)?;
    let facts = traced(Facts::of(&itself.open()))?;
    if facts.tag.is_none() || facts.is_link() {
        return Ok((itself, facts));
    }
    let served = Ask {
        disposition: OPEN,
        options: ask.options & !OPEN_REPARSE_POINT,
        object: DONT_REPARSE,
        protection: None,
        ..ask
    };
    match open_at(directory, name, served) {
        Ok(served) => {
            // Asked anew: the name may denote another object by now.
            let facts = traced(Facts::of(&served.open()))?;
            Ok((served, facts))
        }
        // No driver took the tag, or this Windows has no `OBJ_DONT_REPARSE`. A
        // directory's names are its own all the same; a file's bytes are not.
        Err(STATUS_REPARSE_POINT | STATUS_TAG_NOT_HANDLED | STATUS_INVALID_PARAMETER) => {
            if facts.directory {
                Ok((itself, facts))
            } else {
                refused(io::Error::from_raw_os_error(CANNOT_ACCESS))
            }
        }
        Err(status) => refused(status_error(directory.api, status)),
    }
}

/// `result`, its error traced as a refusal.
pub(super) fn traced<T>(result: io::Result<T>) -> io::Result<T> {
    result.or_else(refused)
}

/// The directory `name` below `directory`, or `directory` itself anew when
/// `name` is [`Component::itself`]; never through a link.
pub(super) fn directory_at<'api>(
    directory: &Open<'api>,
    name: &Component,
    access: u32,
) -> io::Result<Owned<'api>> {
    let mut ask = Ask::itself(access);
    ask.options |= ONLY_DIRECTORY;
    let (owned, facts) = open_judged(directory, name, ask)?;
    if facts.is_link() || !facts.directory {
        return refused(io::Error::from_raw_os_error(NOT_A_DIRECTORY));
    }
    Ok(owned)
}

/// The access an entry is opened with. Attributes are always readable, since the
/// handle is asked what it holds.
pub(super) const fn entry_access(access: Access) -> u32 {
    match access {
        Access::ReadWrite => GENERIC_READ | GENERIC_WRITE,
        Access::Write => GENERIC_WRITE,
        // `Neither` is refused by `OpenFlags::validate`.
        Access::Read | Access::Neither => GENERIC_READ,
    }
}

/// The regular file `name` under `flags`, not truncated yet.
pub(super) fn entry_at<'api>(
    directory: &Open<'api>,
    name: &Component,
    flags: OpenFlags,
) -> io::Result<Owned<'api>> {
    let list = if flags.create {
        Some((directory.api.protection)(false)?)
    } else {
        None
    };
    let mut ask = Ask::itself(entry_access(flags.access));
    if flags.create {
        ask.disposition = OPEN_OR_CREATE;
        ask.protection = list.as_ref();
    }
    let (owned, facts) = if flags.symlinks == SymlinkPolicy::FollowFinal {
        // Stated by the caller, for the name alone; never with `create`.
        ask.options = 0;
        ask.object = 0;
        no_link_held(directory)?;
        let owned = open_one(directory, name, ask)?;
        let facts = traced(Facts::of(&owned.open()))?;
        (owned, facts)
    } else {
        open_judged(directory, name, ask)?
    };
    if flags.symlinks == SymlinkPolicy::NoFollow && facts.is_link() {
        return refused(io::Error::from_raw_os_error(IS_A_LINK));
    }
    if facts.directory && (flags.access != Access::Read || flags.create) {
        return refused(io::Error::from_raw_os_error(IS_A_DIRECTORY));
    }
    let served_by = served_by(&owned.open());
    let kind = facts.kind();
    if kind != FileKind::File || served_by != TYPE_DISK {
        return refused(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("open_entry opens regular files only; this is a {kind:?} of type {served_by}"),
        ));
    }
    Ok(owned)
}

/// What a create makes.
#[derive(Clone, Copy)]
pub(super) enum New<'told> {
    /// A file, its owner's alone.
    OwnersFile,
    /// A file with the access list its directory gives: no descriptor is told.
    InheritingFile,
    /// A file told this access list.
    ToldFile(&'told SecurityBuffer),
    /// A directory, its owner's alone.
    OwnersDirectory,
    /// A directory with the access list its parent gives.
    InheritingDirectory,
}

/// A new object `name`, or a refusal when the name is set.
///
/// A file is not asked for as "no directory": the kernel would answer "access
/// denied" when the name is a directory's, not "exists".
pub(super) fn create_at<'api>(
    directory: &Open<'api>,
    name: &Component,
    access: u32,
    new: New<'_>,
) -> io::Result<Owned<'api>> {
    let owners;
    let list = match new {
        New::OwnersFile | New::OwnersDirectory => {
            owners = (directory.api.protection)(matches!(new, New::OwnersDirectory))?;
            Some(&owners)
        }
        New::ToldFile(told) => Some(told),
        New::InheritingFile | New::InheritingDirectory => None,
    };
    let mut ask = Ask::itself(access);
    ask.disposition = CREATE;
    ask.protection = list;
    if matches!(new, New::OwnersDirectory | New::InheritingDirectory) {
        ask.options |= ONLY_DIRECTORY;
    }
    open_one(directory, name, ask)
}

/// Refuses what is not a regular file of a disk. A pipe is asked for nothing but
/// its type, since the other question may wait for its peer.
pub(super) fn is_regular_file(open: &Open<'_>) -> io::Result<()> {
    if served_by(open) == TYPE_DISK {
        match traced(Facts::of(open))?.kind() {
            FileKind::File => return Ok(()),
            FileKind::Directory => {
                return refused(io::Error::from_raw_os_error(IS_A_DIRECTORY));
            }
            FileKind::Symlink => return refused(io::Error::from_raw_os_error(IS_A_LINK)),
            FileKind::Fifo
            | FileKind::CharDevice
            | FileKind::BlockDevice
            | FileKind::Socket
            | FileKind::Unknown => {}
        }
    }
    refused(io::Error::new(
        io::ErrorKind::Unsupported,
        "only a regular file has an access list to take",
    ))
}

/// A new file `name` with the access list of the file `old` holds, told in the
/// creating call and read back from the new handle.
///
/// Windows kept every list it was told, an unprotected one in a folder that hands
/// down an entry included (measured, builds 26100.34034 and 26200.10251). Microsoft
/// documents a merge with the parent's entries there ("DACL for a New Object"), so
/// the list is still read back. A file with another one is removed, still empty,
/// and this is an error.
pub(super) fn create_like_at<'api>(
    directory: &Open<'api>,
    name: &Component,
    old: &Open<'_>,
) -> io::Result<Owned<'api>> {
    is_regular_file(old)?;
    let wanted = list_of(old)?;
    let Some(told) = wanted.descriptor() else {
        return refused(io::Error::new(
            io::ErrorKind::InvalidData,
            "the access list of the old file does not fit a list",
        ));
    };
    let told = SecurityBuffer::of(&told);
    let made = create_at(directory, name, GENERIC_WRITE, New::ToldFile(&told))?;
    let error = match list_of(&made.open()) {
        Ok(got) => match wanted.lost_in(&got) {
            None => return Ok(made),
            Some(lost) => io::Error::new(
                io::ErrorKind::Unsupported,
                format!("Windows gave the new file another access list than the old one's: {lost}"),
            ),
        },
        Err(error) => error,
    };
    // The file itself is opened anew, so no other that has taken its name goes.
    let removed = open_at(&made.open(), &Component::itself(), Ask::itself(DELETE))
        .map_err(|status| status_error(directory.api, status))
        .and_then(|file| dispose(&file.open()));
    refused(match removed {
        Ok(()) => error,
        Err(left) => io::Error::new(
            error.kind(),
            format!("{error}; and the new file, which is empty, is still there: {left}"),
        ),
    })
}

/// Makes `change` in the first of `forms` that the file system has, or answers
/// `false` where it has neither.
pub(super) fn newest(
    forms: [u32; 2],
    mut change: impl FnMut(u32) -> io::Result<Change>,
) -> io::Result<bool> {
    for flags in forms {
        if matches!(change(flags)?, Change::Made) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Removes the name `open` was opened by. Where the file system has no POSIX
/// delete (FAT), the older one: a name that is held elsewhere then goes when the
/// last handle does.
pub(super) fn dispose(open: &Open<'_>) -> io::Result<()> {
    if newest(DISPOSE_NOW, |flags| set(open, DISPOSE_EX, &flags))? {
        return Ok(());
    }
    set(open, DISPOSE, &1_u8)?.made()
}

/// Removes `name` itself, a directory or, when `is_directory` is false, anything
/// else. A link is no directory, whatever it leads to.
pub(super) fn remove_at(
    directory: &Open<'_>,
    name: &Component,
    is_directory: bool,
) -> io::Result<()> {
    let owned = open_one(directory, name, Ask::itself(DELETE))?;
    let facts = traced(Facts::of(&owned.open()))?;
    let found = facts.is_real_directory();
    if found != is_directory {
        return refused(io::Error::from_raw_os_error(if found {
            IS_A_DIRECTORY
        } else {
            NOT_A_DIRECTORY
        }));
    }
    dispose(&owned.open())
}

/// What a rename or a link is told: `flags`, and `name` in `directory`. The
/// directory is always named, so an object that has been moved away meanwhile
/// still gets its new name here.
pub(super) fn named(directory: &Open<'_>, name: &Component, flags: u32) -> Box<NameInformation> {
    let mut told = Box::new(NameInformation {
        flags,
        root: directory.handle,
        length: u32::from(name.bytes()),
        name: [0; wide::LONGEST],
    });
    for (slot, unit) in told.name.iter_mut().zip(name.units()) {
        *slot = *unit;
    }
    told
}

/// Gives what `source` holds the name `name` in `directory`, by the class
/// `class`, told `flags`; the directory is asked first whether it is a link. A
/// failure of that question is an error, never a missing operation.
pub(super) fn set_name(
    source: &Open<'_>,
    directory: &Open<'_>,
    name: &Component,
    (class, flags): (i32, u32),
) -> io::Result<Change> {
    let told = named(directory, name, flags);
    no_link_held(directory)?;
    set(source, class, &*told)
}

/// Renames `from` over `to`, both in `directory`. A directory takes the name of a
/// directory alone, and anything else never does, as `rename(2)` has it.
///
/// NTFS keeps to that by itself (measured, CI run 51652095739); for the errors of
/// Unix, and for other volumes, the target is looked at first. Another program can
/// put a directory there between the look and the rename, and a target that this
/// process may not look at can still be its to replace, by its right to delete what
/// the directory holds: in both the file system answers.
pub(super) fn replace_at(directory: &Open<'_>, from: &Component, to: &Component) -> io::Result<()> {
    let owned = open_one(directory, from, Ask::itself(DELETE))?;
    let moved = traced(Facts::of(&owned.open()))?.is_real_directory();
    match open_one(directory, to, Ask::itself(0)) {
        Ok(target) => {
            let found = traced(Facts::of(&target.open()))?.is_real_directory();
            if found != moved {
                return refused(io::Error::from_raw_os_error(if found {
                    IS_A_DIRECTORY
                } else {
                    NOT_A_DIRECTORY
                }));
            }
        }
        Err(error) if matches!(error.raw_os_error(), Some(NOT_FOUND | ACCESS_DENIED)) => {}
        Err(error) => return refused(error),
    }
    rename_over(&owned.open(), directory, to)
}

/// Renames what `source` holds over `to` in `directory`. Where the file system
/// has no POSIX rename (FAT), the older one, which refuses a target that is
/// read-only or held open and leaves it whole.
pub(super) fn rename_over(
    source: &Open<'_>,
    directory: &Open<'_>,
    to: &Component,
) -> io::Result<()> {
    let made = newest(RENAME_OVER, |flags| {
        set_name(source, directory, to, (RENAME_EX, flags))
    })?;
    if made {
        return Ok(());
    }
    // One: `ReplaceIfExists`, the first byte.
    set_name(source, directory, to, (RENAME, 1))?.made()
}

/// Links `part` as `name` too, both in `directory`; a name that is set refuses.
pub(super) fn link_at(directory: &Open<'_>, part: &Component, name: &Component) -> io::Result<()> {
    let owned = open_one(directory, part, Ask::itself(WRITE_ATTRIBUTES))?;
    link_as(&owned.open(), directory, name)
}

/// Links what `source` holds as `name` in `directory`.
pub(super) fn link_as(source: &Open<'_>, directory: &Open<'_>, name: &Component) -> io::Result<()> {
    // Zero: not `ReplaceIfExists`.
    match set_name(source, directory, name, (LINK, 0))? {
        Change::Made => Ok(()),
        Change::Missing(error) => refused(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("this file system has no hard links: {error}"),
        )),
    }
}

/// Feeds every name of `directory` to `collector`, through a fresh handle to the
/// same directory with a read position of its own.
pub(super) fn names_at(directory: &Open<'_>, collector: &mut Collector) -> io::Result<()> {
    let fresh = directory_at(directory, &Component::itself(), READ_DIRECTORY)?;
    let mut buffer = Box::new(ListingBuffer::EMPTY);
    let mut first = true;
    loop {
        match answer(&fresh.open(), &mut *buffer) {
            Ok(()) => {}
            Err(error) => {
                return match error.raw_os_error() {
                    Some(NO_MORE_FILES) => Ok(()),
                    // The root of a volume has no `.`, so an empty one matches
                    // nothing (MS-FSA 2.1.5.6.3).
                    Some(NOT_FOUND) if first => Ok(()),
                    _ => refused(error),
                };
            }
        }
        first = false;
        if !wide::entries(&buffer.bytes, |name| collector.offer(name))? {
            return Ok(());
        }
    }
}
