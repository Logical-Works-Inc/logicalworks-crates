//! Listing a held directory, bounded, on every system (#192, #913, #1171).

use std::io;

use super::{Dir, ListLimits, Listing, platform};

/// Charges each name to the limits before it is kept, and stops at the first
/// that would exceed one. Every system's reader feeds it, so the bound and the
/// rule for a name nothing here can open are one code path.
#[cfg(any(unix, windows))]
pub(super) struct Collector {
    /// The ceilings.
    limits: ListLimits,
    /// What has been kept so far.
    listing: Listing,
    /// Entries charged so far.
    entries: usize,
    /// Name bytes charged so far.
    name_bytes: usize,
}

#[cfg(any(unix, windows))]
impl Collector {
    /// An empty collection under `limits`.
    pub(super) fn new(limits: ListLimits) -> Self {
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

    /// Offer one entry by its name, or `None` for a name no call here takes;
    /// `false` means a ceiling was reached and the listing ends here. The
    /// readers keep `.` and `..` to themselves.
    pub(super) fn offer(&mut self, name: Option<&str>) -> bool {
        if self.entries >= self.limits.max_entries {
            self.listing.truncated = true;
            return false;
        }
        self.entries = self.entries.saturating_add(1);
        match name {
            Some(text) => {
                let charged = self.name_bytes.saturating_add(text.len());
                if charged > self.limits.max_name_bytes {
                    self.listing.truncated = true;
                    return false;
                }
                self.name_bytes = charged;
                self.listing.names.push(text.to_owned());
            }
            None => self.listing.unaddressable = self.listing.unaddressable.saturating_add(1),
        }
        true
    }

    /// The listing, names sorted.
    pub(super) fn finish(mut self) -> Listing {
        self.listing.names.sort_unstable();
        self.listing
    }
}

impl Dir {
    /// The names in this directory, bounded by `limits`.
    ///
    /// The listing reads a fresh open of this same directory through its handle,
    /// with a read position of its own, so it starts at the first entry whatever
    /// this handle created or read before, and listings at once through clones
    /// (which share a position) each see every name (#913 item 4). A concurrent
    /// rename cannot make the names belong to another directory than the one
    /// held. Linux reads with `getdents64`, macOS and the BSDs with `readdir(3)`
    /// (#1171), Windows with `GetFileInformationByHandleEx`. `.` and `..` are
    /// omitted, matching `std::fs::read_dir`. Each entry is charged to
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
        platform::list(&self.held, limits)
    }
}
