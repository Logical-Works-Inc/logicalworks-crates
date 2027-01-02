//! The calls of a [`Dir`](super::super::Dir) on Windows, each on the real kernel
//! (ADR 0132). A name is read as one entry before any call.

#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::os::windows::fs::OpenOptionsExt as _;
use std::path::Path;

use super::super::list::Collector;
use super::super::wide::Component;
use super::super::{FileKind, ListLimits, Listing, OpenFlags, refused};
use super::names::{
    Facts, New, create_at, create_like_at, directory_at, entry_at, link_at, names_at, open_one,
    remove_at, replace_at, traced,
};
use super::words::{ADD_FILE, BACKUP_SEMANTICS, GENERIC_WRITE, NOT_A_DIRECTORY, READ_DIRECTORY};
use super::{Ask, NATIVE, Open, Owned, flush, target_at};

/// The handle a [`Dir`](super::super::Dir) holds; `std` closes it.
pub(in crate::fs::capability) type Held = File;

/// The directory at `path`, by the one path-based open there is.
pub(in crate::fs::capability) fn open(path: &Path) -> io::Result<Held> {
    let file = File::options()
        .access_mode(READ_DIRECTORY)
        .custom_flags(BACKUP_SEMANTICS)
        .open(path)?;
    if !traced(Facts::of(&Open::of(&NATIVE, &file)))?.directory {
        return refused(io::Error::from_raw_os_error(NOT_A_DIRECTORY));
    }
    Ok(file)
}

/// Another handle to the same directory, which no child process gets.
pub(in crate::fs::capability) fn duplicate(held: &Held) -> io::Result<Held> {
    held.try_clone()
}

/// The directory `name`, never through a link.
pub(in crate::fs::capability) fn open_subdir(held: &Held, name: &str) -> io::Result<Held> {
    let name = Component::of(name)?;
    directory_at(&Open::of(&NATIVE, held), &name, READ_DIRECTORY).map(Owned::into_file)
}

/// The regular file `name` under `flags`.
pub(in crate::fs::capability) fn open_entry(
    held: &Held,
    name: &str,
    flags: OpenFlags,
) -> io::Result<File> {
    let name = Component::of(name)?;
    flags.validate()?;
    let file = entry_at(&Open::of(&NATIVE, held), &name, flags)?.into_file();
    if flags.truncate {
        // Only now, when the handle is known to hold a regular file.
        file.set_len(0)?;
    }
    Ok(file)
}

/// What `name` denotes, itself.
pub(in crate::fs::capability) fn kind(held: &Held, name: &str) -> io::Result<FileKind> {
    let name = Component::of(name)?;
    let owned = open_one(&Open::of(&NATIVE, held), &name, Ask::itself(0))?;
    traced(Facts::of(&owned.open())).map(Facts::kind)
}

/// The target of the link `name`, as stored.
pub(in crate::fs::capability) fn read_link(held: &Held, name: &str) -> io::Result<OsString> {
    target_at(&Open::of(&NATIVE, held), &Component::of(name)?)
}

/// A new empty file `name`, its owner's alone.
pub(in crate::fs::capability) fn create_new(held: &Held, name: &str) -> io::Result<File> {
    let name = Component::of(name)?;
    create_at(
        &Open::of(&NATIVE, held),
        &name,
        GENERIC_WRITE,
        New::OwnersFile,
    )
    .map(Owned::into_file)
}

/// A new empty file `name`, with the access list its directory gives.
pub(in crate::fs::capability) fn create_new_inherited(held: &Held, name: &str) -> io::Result<File> {
    let name = Component::of(name)?;
    create_at(
        &Open::of(&NATIVE, held),
        &name,
        GENERIC_WRITE,
        New::InheritingFile,
    )
    .map(Owned::into_file)
}

/// A new directory `name`, its owner's alone.
pub(in crate::fs::capability) fn create_dir(held: &Held, name: &str) -> io::Result<()> {
    let name = Component::of(name)?;
    create_at(&Open::of(&NATIVE, held), &name, 0, New::OwnersDirectory).map(drop)
}

/// A new empty file `name`, with the access list of the open file `old`.
pub(in crate::fs::capability) fn create_new_like(
    held: &Held,
    name: &str,
    old: &File,
) -> io::Result<File> {
    let name = Component::of(name)?;
    let old = Open::of(&NATIVE, old);
    create_like_at(&Open::of(&NATIVE, held), &name, &old).map(Owned::into_file)
}

/// A new directory `name`, with the access list the held one gives.
pub(in crate::fs::capability) fn create_dir_inherited(held: &Held, name: &str) -> io::Result<()> {
    let name = Component::of(name)?;
    let held = Open::of(&NATIVE, held);
    create_at(&held, &name, 0, New::InheritingDirectory).map(drop)
}

/// Remove the empty directory `name`.
pub(in crate::fs::capability) fn remove_dir(held: &Held, name: &str) -> io::Result<()> {
    remove_at(&Open::of(&NATIVE, held), &Component::of(name)?, true)
}

/// Remove `name`, anything but a directory.
pub(in crate::fs::capability) fn remove_file(held: &Held, name: &str) -> io::Result<()> {
    remove_at(&Open::of(&NATIVE, held), &Component::of(name)?, false)
}

/// Rename `from` over `to`, both in the held directory.
pub(in crate::fs::capability) fn replace(held: &Held, from: &str, to: &str) -> io::Result<()> {
    let (from, to) = (Component::of(from)?, Component::of(to)?);
    replace_at(&Open::of(&NATIVE, held), &from, &to)
}

/// Link `part` as `name`, refused when `name` is set.
pub(in crate::fs::capability) fn link(held: &Held, part: &str, name: &str) -> io::Result<()> {
    let (part, name) = (Component::of(part)?, Component::of(name)?);
    link_at(&Open::of(&NATIVE, held), &part, &name)
}

/// What writes the held directory's names to the device: a handle of its own,
/// since a flush asks for the right to write and a [`Dir`](super::super::Dir) is held for
/// reading.
pub(in crate::fs::capability) struct Flusher<'held>(Owned<'held>);

impl<'held> TryFrom<&'held Held> for Flusher<'held> {
    type Error = io::Error;

    /// The held directory, opened anew for writing.
    fn try_from(held: &'held Held) -> io::Result<Self> {
        Self::of(&Open::of(&NATIVE, held))
    }
}

impl<'held> Flusher<'held> {
    /// `directory`, opened anew with the one right a flush needs.
    pub(super) fn of(directory: &Open<'held>) -> io::Result<Self> {
        directory_at(directory, &Component::itself(), ADD_FILE).map(Self)
    }

    /// Flush the directory.
    pub(in crate::fs::capability) fn flush(&self) -> io::Result<()> {
        flush(&self.0.open())
    }
}

/// The names of the held directory.
pub(in crate::fs::capability) fn list(held: &Held, limits: ListLimits) -> io::Result<Listing> {
    let mut collector = Collector::new(limits);
    names_at(&Open::of(&NATIVE, held), &mut collector)?;
    Ok(collector.finish())
}
