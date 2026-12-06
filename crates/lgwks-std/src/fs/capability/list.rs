//! Listing a held directory, bounded, on every Unix (#192, #913, #1171).

use std::io;
use std::os::fd::AsFd as _;

use super::raw::errno_to_io;
use super::{Dir, ListLimits, Listing};

/// Charges each name to the limits before it is kept, and stops at the first
/// that would exceed one. Both platform readers feed it, so the bound, the
/// `.`/`..` filter and the UTF-8 rule are one code path.
struct Collector {
    /// The ceilings.
    limits: ListLimits,
    /// What has been kept so far.
    listing: Listing,
    /// Entries charged so far.
    entries: usize,
    /// Name bytes charged so far.
    name_bytes: usize,
}

impl Collector {
    /// An empty collection under `limits`.
    fn new(limits: ListLimits) -> Self {
        let listing = Listing {
            names: Vec::new(),
            unaddressable: 0,
            truncated: false,
        };
        Self {
            limits,
            listing,
            entries: 0,
            name_bytes: 0,
        }
    }

    /// Offer one raw name; `false` means a ceiling was reached and the
    /// listing ends here.
    fn offer(&mut self, name: &[u8]) -> bool {
        // The readers report `.` and `..`; `std::fs::read_dir` does not, and no
        // caller can act on either: passing one back to `kind` or `open_subdir`
        // is refused as a non-component.
        if name == b"." || name == b".." {
            return true;
        }
        if self.entries >= self.limits.max_entries {
            self.listing.truncated = true;
            return false;
        }
        self.entries = self.entries.saturating_add(1);
        match std::str::from_utf8(name) {
            Ok(text) => {
                let charged = self.name_bytes.saturating_add(text.len());
                if charged > self.limits.max_name_bytes {
                    self.listing.truncated = true;
                    return false;
                }
                self.name_bytes = charged;
                self.listing.names.push(text.to_owned());
            }
            Err(_) => self.listing.unaddressable = self.listing.unaddressable.saturating_add(1),
        }
        true
    }

    /// The listing, names sorted.
    fn finish(mut self) -> Listing {
        self.listing.names.sort_unstable();
        self.listing
    }
}

impl Dir {
    /// The names in this directory, bounded by `limits`.
    ///
    /// The listing reads a fresh open of `.` through this descriptor: a new open
    /// file description with its own read position, so it starts at the first
    /// entry whatever this descriptor created or read before, and listings at
    /// once through clones (which share a position) each see every name (#913
    /// item 4). A concurrent rename cannot make the names belong to another
    /// directory than the one held. Linux reads with `getdents64`; macOS and the
    /// BSDs with `readdir(3)` on that fresh descriptor (#1171). `.` and `..`
    /// are omitted, matching `std::fs::read_dir`. Each entry is charged to
    /// `limits` before it is kept; the first that would exceed a ceiling ends
    /// the listing, which [`Listing::is_truncated`] then reports.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn main() -> std::io::Result<()> {
    /// use lgwks_std::fs::capability::{Dir, ListLimits};
    ///
    /// let tmp = tempfile::tempdir()?;
    /// let dir = Dir::open(tmp.path())?;
    /// dir.create_dir("a")?;
    /// dir.create_new("b.txt")?;
    /// let listing = dir.entry_names(ListLimits::default())?;
    /// assert_eq!(listing.names(), ["a", "b.txt"]);
    /// assert!(listing.is_complete());
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// `std::fs::read_dir` is not a workaround: it takes a path, which a
    /// rename can repoint between the open and the read.
    ///
    /// # Errors
    ///
    /// The OS error when the directory cannot be read. An error part-way
    /// through is returned and the names already collected are discarded: a
    /// truncated list that looks complete is worse than an error.
    pub fn entry_names(&self, limits: ListLimits) -> io::Result<Listing> {
        let fresh = rustix::fs::openat(
            self.fd.as_fd(),
            c".",
            rustix::fs::OFlags::RDONLY
                | rustix::fs::OFlags::DIRECTORY
                | rustix::fs::OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        )
        .map_err(errno_to_io)?;
        let mut collector = Collector::new(limits);
        read_names(fresh, &mut collector)?;
        Ok(collector.finish())
    }
}

/// Feed every name of the directory `fresh` holds to `collector`, by
/// `getdents64` into one stack page.
#[cfg(target_os = "linux")]
fn read_names(fresh: std::os::fd::OwnedFd, collector: &mut Collector) -> io::Result<()> {
    use std::mem::MaybeUninit;

    /// One page is the kernel's own `getdents64` granularity: a wide directory
    /// costs this much stack, not one `PathBuf` per sibling.
    const DIRENT_BUFFER_BYTES: usize = 4_096;

    let mut buffer = [MaybeUninit::<u8>::uninit(); DIRENT_BUFFER_BYTES];
    // The reader owns the fresh descriptor and closes it when the listing ends.
    let mut directory = rustix::fs::RawDir::new(fresh, &mut buffer);
    while let Some(entry) = directory.next() {
        if !collector.offer(entry.map_err(errno_to_io)?.file_name().to_bytes()) {
            break;
        }
    }
    Ok(())
}

/// Feed every name of the directory `fresh` holds to `collector`, by
/// `readdir(3)` on a `DIR` that owns `fresh` (macOS and the BSDs have no
/// `getdents64`; rustix wraps the libc stream safely).
#[cfg(not(target_os = "linux"))]
fn read_names(fresh: std::os::fd::OwnedFd, collector: &mut Collector) -> io::Result<()> {
    let directory = rustix::fs::Dir::new(fresh).map_err(errno_to_io)?;
    for entry in directory {
        if !collector.offer(entry.map_err(errno_to_io)?.file_name().to_bytes()) {
            break;
        }
    }
    Ok(())
}
