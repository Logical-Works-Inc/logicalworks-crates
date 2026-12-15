//! The rig's durable store directory: private and never reused (CWE-377).

use super::{LoadError, fresh_store, private_dir};

/// A name that already exists under the parent is refused, not reused, and the
/// directory the rig does create is readable by its owner alone.
#[test]
fn a_planted_store_name_is_refused_and_a_fresh_one_is_private() -> Result<(), LoadError> {
    let parent = fresh_store("test", "plant")?;
    let made = private_dir(&parent, "store");
    let planted = private_dir(&parent, "store");
    let refusal = match planted {
        Err(LoadError::Io(ref error)) => Some(error.kind()),
        _ => None,
    };
    #[cfg(unix)]
    let mode = made.as_ref().ok().and_then(|dir| {
        std::fs::metadata(dir)
            .ok()
            .map(|meta| std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o777)
    });
    std::fs::remove_dir_all(&parent).map_err(LoadError::Io)?;
    assert!(made.is_ok(), "the first create of a fresh name succeeds");
    assert_eq!(
        refusal,
        Some(std::io::ErrorKind::AlreadyExists),
        "the same name a second time is refused, never reused"
    );
    #[cfg(unix)]
    assert_eq!(
        mode,
        Some(0o700),
        "the store is readable by its owner alone"
    );
    Ok(())
}
