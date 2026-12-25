//! [`super::Dir`] on a target with no handle-relative calls: every one refuses.
//!
//! A shim built on paths would bring back the name-reuse race this module
//! exists to remove while saying that it did not.

use std::convert::Infallible;
use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::marker::PhantomData;
use std::path::Path;

use super::{FileKind, ListLimits, Listing, OpenFlags, refused};

/// What a `Dir` holds here: nothing can make one.
#[derive(Debug)]
pub(super) struct Held(Infallible);

/// What would flush a directory: nothing can make one.
pub(super) struct Flusher<'held>(Infallible, PhantomData<&'held Held>);

impl Flusher<'_> {
    /// Unreachable: there is no value to call it on.
    pub(super) fn flush(&self) -> io::Result<()> {
        match self.0 {}
    }
}

/// Always [`io::ErrorKind::Unsupported`].
pub(super) fn open(_path: &Path) -> io::Result<Held> {
    refused(io::Error::new(
        io::ErrorKind::Unsupported,
        "fs::capability::Dir needs Unix or Windows",
    ))
}

/// Unreachable: no directory is held.
pub(super) fn duplicate(held: &Held) -> io::Result<Held> {
    match held.0 {}
}

/// Unreachable: no directory is held.
pub(super) fn open_subdir(held: &Held, _name: &str) -> io::Result<Held> {
    match held.0 {}
}

/// Unreachable: no directory is held.
pub(super) fn open_entry(held: &Held, _name: &str, _flags: OpenFlags) -> io::Result<File> {
    match held.0 {}
}

/// Unreachable: no directory is held.
pub(super) fn kind(held: &Held, _name: &str) -> io::Result<FileKind> {
    match held.0 {}
}

/// Unreachable: no directory is held.
pub(super) fn read_link(held: &Held, _name: &str) -> io::Result<OsString> {
    match held.0 {}
}

/// Unreachable: no directory is held.
pub(super) fn create_new(held: &Held, _name: &str) -> io::Result<File> {
    match held.0 {}
}

/// Unreachable: no directory is held.
pub(super) fn create_new_inherited(held: &Held, _name: &str) -> io::Result<File> {
    match held.0 {}
}

/// Unreachable: no directory is held.
pub(super) fn create_dir(held: &Held, _name: &str) -> io::Result<()> {
    match held.0 {}
}

/// Unreachable: no directory is held.
pub(super) fn create_new_like(held: &Held, _name: &str, _old: &File) -> io::Result<File> {
    match held.0 {}
}

/// Unreachable: no directory is held.
pub(super) fn create_dir_inherited(held: &Held, _name: &str) -> io::Result<()> {
    match held.0 {}
}

/// Unreachable: no directory is held.
pub(super) fn remove_dir(held: &Held, _name: &str) -> io::Result<()> {
    match held.0 {}
}

/// Unreachable: no directory is held.
pub(super) fn remove_file(held: &Held, _name: &str) -> io::Result<()> {
    match held.0 {}
}

/// Unreachable: no directory is held.
pub(super) fn replace(held: &Held, _from: &str, _to: &str) -> io::Result<()> {
    match held.0 {}
}

/// Unreachable: no directory is held.
pub(super) fn link(held: &Held, _part: &str, _name: &str) -> io::Result<()> {
    match held.0 {}
}

impl<'held> TryFrom<&'held Held> for Flusher<'held> {
    type Error = io::Error;

    /// Unreachable: no directory is held.
    fn try_from(held: &'held Held) -> io::Result<Self> {
        match held.0 {}
    }
}

/// Unreachable: no directory is held.
pub(super) fn list(held: &Held, _limits: ListLimits) -> io::Result<Listing> {
    match held.0 {}
}
