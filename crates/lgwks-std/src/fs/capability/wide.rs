//! What Windows takes and answers as UTF-16, judged in safe code: one component
//! of a name, the entries of a listing, and the target of a link (ADR 0132).
//!
//! Compiled for the tests of every system, so the rules are held to a model on
//! each host and not on Windows alone. The kernel's answers are read as bytes
//! at checked offsets: a length or an offset that leads outside its buffer is a
//! refusal, never a read.

use std::io;

use super::refused;

/// The longest component, in UTF-16 units: the limit of NTFS, `ReFS`, `exFAT` and
/// long names on FAT ("Naming Files, Paths, and Namespaces").
pub(super) const LONGEST: usize = 255;

/// The names of devices that Windows finds in every directory, with or without
/// an extension ("Naming Files, Paths, and Namespaces"), and the two of the
/// console. The numbered ones are read by [`is_device`].
const DEVICES: [&str; 6] = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];

/// `IO_REPARSE_TAG_MOUNT_POINT`: a junction or a mounted volume.
const TAG_MOUNT_POINT: u32 = 0xA000_0003;
/// `IO_REPARSE_TAG_SYMLINK`.
const TAG_SYMLINK: u32 = 0xA000_000C;
/// The name-surrogate bit of a reparse tag (`IsReparseTagNameSurrogate`).
const NAME_SURROGATE: u32 = 0x2000_0000;

/// Whether a reparse point with this tag stands for another name: a symlink, a
/// junction, a mount point. `std` calls the same tags links; every other tag
/// belongs to a driver that serves the file itself (cloud files, deduplication).
pub(super) fn is_link(tag: u32) -> bool {
    tag & NAME_SURROGATE != 0
}

/// Whether Windows reads the name `name` as a device: the part before the first
/// dot, less the spaces that end it, whatever its case. The digits after `COM`
/// and `LPT` include the three superscripts of Latin-1.
fn is_device(name: &str) -> bool {
    let stem = match name.split_once('.') {
        Some((stem, _)) => stem,
        None => name,
    }
    .trim_end_matches(' ');
    if DEVICES
        .iter()
        .any(|device| stem.eq_ignore_ascii_case(device))
    {
        return true;
    }
    let numbered = |port: &str| {
        let Some((front, rest)) = stem.split_at_checked(port.len()) else {
            return false;
        };
        let mut rest = rest.chars();
        front.eq_ignore_ascii_case(port)
            && matches!(
                rest.next(),
                Some('1'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}')
            )
            && rest.next().is_none()
    };
    numbered("COM") || numbered("LPT")
}

/// Why `name` is not one plain component on Windows, or `None` when it is.
///
/// Each rule is a way Windows reads a name as something other than one entry of
/// the directory it is asked in: a separator or `..` walks, a colon names a
/// stream of another file, a wildcard names many, a trailing dot or space names
/// the file without it, a device name names the device.
fn fault(name: &str) -> Option<&'static str> {
    if name.is_empty() || name == "." || name == ".." {
        return Some("is not a single path component");
    }
    if name.contains(['/', '\\']) {
        return Some("is not a single path component: it holds a separator");
    }
    if name.contains(|unit: char| {
        unit < ' ' || matches!(unit, ':' | '<' | '>' | '"' | '|' | '?' | '*')
    }) {
        return Some("holds a character Windows does not take in a name");
    }
    if name.ends_with(['.', ' ']) {
        return Some("ends in a dot or a space, which Windows drops");
    }
    is_device(name).then_some("is the name of a device on Windows")
}

/// One plain component of a name, in the units Windows takes.
#[derive(Debug)]
pub(super) struct Component {
    /// The units, without a closing zero.
    units: Vec<u16>,
    /// Their size in bytes.
    bytes: u16,
}

impl Component {
    /// `name`, once nothing in it means more than one entry.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] for a name Windows reads as something
    /// else, and [`io::ErrorKind::InvalidFilename`] for one that is too long, as
    /// Unix answers `ENAMETOOLONG`.
    pub(super) fn of(name: &str) -> io::Result<Self> {
        if let Some(fault) = fault(name) {
            // `{:?}` escapes a line break, so the name cannot forge a log line.
            return refused(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{name:?} {fault}"),
            ));
        }
        let units: Vec<u16> = name.encode_utf16().collect();
        let bytes = u16::try_from(units.len())
            .ok()
            .and_then(|units| units.checked_mul(2));
        match bytes {
            Some(bytes) if units.len() <= LONGEST => Ok(Self { units, bytes }),
            _ => refused(io::Error::new(
                io::ErrorKind::InvalidFilename,
                "the name is longer than 255 UTF-16 units",
            )),
        }
    }

    /// The empty name, which opens the directory it is asked in anew.
    pub(super) const fn itself() -> Self {
        Self {
            units: Vec::new(),
            bytes: 0,
        }
    }

    /// The units, without a closing zero.
    pub(super) fn units(&self) -> &[u16] {
        &self.units
    }

    /// Their size in bytes, as `UNICODE_STRING` counts.
    pub(super) const fn bytes(&self) -> u16 {
        self.bytes
    }
}

/// The `u32` at `at` of `bytes`.
fn long(bytes: &[u8], at: usize) -> Option<u32> {
    bytes
        .get(at..)?
        .first_chunk()
        .copied()
        .map(u32::from_le_bytes)
}

/// The `u16` at `at` of `bytes`, as a size.
fn short(bytes: &[u8], at: usize) -> Option<usize> {
    let read = bytes.get(at..)?.first_chunk().copied();
    read.map(u16::from_le_bytes).map(usize::from)
}

/// The `length` bytes at `at` of `bytes`, as UTF-16 units; a length that is odd
/// or leads outside is `None`.
fn text(bytes: &[u8], at: usize, length: usize) -> Option<Vec<u16>> {
    let (units, rest) = bytes.get(at..at.checked_add(length)?)?.as_chunks();
    rest.is_empty()
        .then(|| units.iter().copied().map(u16::from_le_bytes).collect())
}

/// An answer of the kernel that does not read as what was asked for.
fn unreadable(what: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

/// `FILE_FULL_DIR_INFO.FileNameLength`.
const ENTRY_NAME_LENGTH: usize = 60;
/// `FILE_FULL_DIR_INFO.FileName`, which ends the entry.
pub(super) const ENTRY_NAME: usize = 68;

/// Reads the entries of one answer to `FileFullDirectoryInfo`, handing each name
/// but `.` and `..` to `offer`: `None` for a name no call here takes. `false`
/// when `offer` asked for no more.
///
/// # Errors
///
/// [`io::ErrorKind::InvalidData`] when an entry leads outside `answer`.
pub(super) fn entries(
    answer: &[u8],
    mut offer: impl FnMut(Option<&str>) -> bool,
) -> io::Result<bool> {
    let outside = || refused(unreadable("a directory entry leads outside its buffer"));
    let mut at = 0_usize;
    loop {
        let Some(entry) = answer.get(at..) else {
            return outside();
        };
        let name = long(entry, ENTRY_NAME_LENGTH)
            .and_then(|length| usize::try_from(length).ok())
            .and_then(|length| text(entry, ENTRY_NAME, length));
        let (Some(name), Some(next)) = (name, long(entry, 0)) else {
            return outside();
        };
        let name = String::from_utf16(&name);
        let taken = name.as_deref().ok().filter(|name| fault(name).is_none());
        if !matches!(name.as_deref(), Ok("." | "..")) && !offer(taken) {
            return Ok(false);
        }
        if next == 0 {
            return Ok(true);
        }
        // Every step goes forward, so an answer is read in one pass at most.
        let Ok(step) = usize::try_from(next) else {
            return outside();
        };
        let Some(further) = at.checked_add(step) else {
            return outside();
        };
        at = further;
    }
}

/// The target held by the reparse point `answer` (`REPARSE_DATA_BUFFER`), in
/// UTF-16 units: the substitute name, which is the one the kernel follows. The
/// kernel's prefix `\??\` becomes `\\?\`, the form the Win32 calls take.
///
/// # Errors
///
/// [`io::ErrorKind::InvalidInput`] for a reparse point that is no link,
/// [`io::ErrorKind::Unsupported`] for a link of a kind Windows does not
/// document, and [`io::ErrorKind::InvalidData`] when the answer does not read.
pub(super) fn target(answer: &[u8]) -> io::Result<Vec<u16>> {
    let Some(tag) = long(answer, 0) else {
        return refused(unreadable("the link is shorter than its header"));
    };
    // `PathBuffer` follows the four sizes, and in a symlink the flags too.
    let path = match tag {
        TAG_SYMLINK => 20_usize,
        TAG_MOUNT_POINT => 16,
        _ if is_link(tag) => {
            return refused(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("a link with the reparse tag {tag:#x} has no documented target"),
            ));
        }
        _ => return refused(no_link()),
    };
    let found = short(answer, 8)
        .and_then(|offset| offset.checked_add(path))
        .zip(short(answer, 10))
        .and_then(|(at, length)| text(answer, at, length));
    let Some(mut found) = found else {
        return refused(unreadable("the link's target leads outside its buffer"));
    };
    // `SYMLINK_FLAG_RELATIVE`: the text is the path itself.
    let relative = tag == TAG_SYMLINK && long(answer, 16).is_some_and(|flags| flags & 1 != 0);
    let kernel: Vec<u16> = r"\??\".encode_utf16().collect();
    if !relative
        && found.starts_with(&kernel)
        && let Some(second) = found.get_mut(1)
    {
        *second = u16::from(b'\\');
    }
    Ok(found)
}

/// The refusal of a name that is asked for its target and is no link: the
/// `EINVAL` of `readlink(2)`.
pub(super) fn no_link() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "the name is not a link")
}

/// The rules against a model, on every host.
#[cfg(test)]
mod sim_wide;
