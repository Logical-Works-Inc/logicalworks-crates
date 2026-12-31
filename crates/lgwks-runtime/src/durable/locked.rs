//! A file lock that ends when its holder drops it (#1467).
//!
//! The kernel ties the lock to the open file description, and a child another
//! thread forks holds a copy of that until it execs (flock(2), fork(2)). So a close
//! leaves the file locked for as long as the copy lives, and only an unlock ends it.

use std::fs::File;
use std::ops::{Deref, DerefMut};

/// An open file this process locked, unlocked by name when it drops.
#[derive(Debug)]
pub(crate) struct LockedFile(File);

impl LockedFile {
    /// `file` once `lock` has locked it.
    ///
    /// # Errors
    ///
    /// The refusal of `lock`, with `file` closed.
    pub(crate) fn by<E>(file: File, lock: impl FnOnce(&File) -> Result<(), E>) -> Result<Self, E> {
        lock(&file)?;
        Ok(Self(file))
    }
}

impl Deref for LockedFile {
    type Target = File;

    fn deref(&self) -> &File {
        &self.0
    }
}

impl DerefMut for LockedFile {
    fn deref_mut(&mut self) -> &mut File {
        &mut self.0
    }
}

impl Drop for LockedFile {
    fn drop(&mut self) {
        if let Err(error) = self.0.unlock() {
            lgwks_std::trace::warn!(%error, "a locked file did not unlock; its last close releases it");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs::{File, TryLockError};

    use super::LockedFile;
    use crate::sim_stream::TempDir;

    /// How a file is locked.
    type Lock = fn(&File) -> Result<(), TryLockError>;

    /// Each kind of lock ends with its holder while a copy of the descriptor is
    /// open, which is what a forked child holds, and is held until then.
    #[test]
    fn a_dropped_lock_ends_beside_a_copy_of_its_descriptor()
    -> Result<(), Box<dyn std::error::Error>> {
        let scratch = TempDir::new("locked-file")?;
        let path = scratch.path().join("held");
        let waits: Lock = |file| file.lock().map_err(TryLockError::Error);
        let kinds: [Lock; 3] = [File::try_lock, File::try_lock_shared, waits];
        for lock in kinds {
            let held = LockedFile::by(File::create(&path)?, lock)?;
            let copy = held.try_clone()?;
            let rival = File::create(&path)?;
            assert!(
                matches!(rival.try_lock(), Err(TryLockError::WouldBlock)),
                "the lock is held"
            );
            drop(held);
            rival.try_lock()?;
            drop((rival, copy));
        }
        Ok(())
    }
}
