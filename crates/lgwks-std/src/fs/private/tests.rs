//! Owner-only files through the public calls, on the kernel this runs on.

use std::io::{self, Seek as _, Write as _};
use std::sync::atomic::{AtomicU32, Ordering};

use super::*;
use crate::fs::{FileId, link_count};

/// What a test returns.
type Outcome = Result<(), Box<dyn std::error::Error>>;

/// What this module makes, it accepts, and it makes each name once.
#[test]
fn a_made_file_and_directory_are_the_users_alone_and_made_once() -> Outcome {
    let root = tempfile::tempdir()?;
    let state = root.path().join("state");
    create_dir(&state)?;
    assert_eq!(check(&open_dir(&state)?)?, Owner::User);
    let key = state.join("key");
    let mut made = create_file(&key)?;
    assert_eq!(check(&made)?, Owner::User);
    made.write_all(b"secret")?;
    made.rewind()?;
    assert_eq!(
        io::read_to_string(&mut made)?,
        "secret",
        "the new file is open both ways"
    );

    for (name, held) in [(&state, "a directory"), (&key, "a file")] {
        assert!(
            matches!(create_dir(name), Err(PrivateError::Exists)),
            "a directory over {held}"
        );
        assert!(
            matches!(create_file(name), Err(PrivateError::Exists)),
            "a file over {held}"
        );
    }
    let kept = io::read_to_string(open_file(&key)?)?;
    assert_eq!(kept, "secret", "a refused create changed nothing");
    Ok(())
}

/// The kind asked for is the kind opened, and a missing name says so.
#[test]
fn the_wrong_kind_and_a_missing_name_are_told_apart() -> Outcome {
    let root = tempfile::tempdir()?;
    let (state, key) = (root.path().join("state"), root.path().join("key"));
    create_dir(&state)?;
    create_file(&key)?;
    assert!(matches!(open_dir(&key), Err(PrivateError::WrongKind)));
    assert!(matches!(open_file(&state), Err(PrivateError::WrongKind)));
    let missing = root.path().join("none");
    for refused in [
        open_file(&missing).err(),
        open_dir(&missing).err(),
        create_file(missing.join("below")).err(),
        create_dir(missing.join("below")).err(),
    ] {
        let refused = refused.ok_or("a missing name is refused")?;
        assert_eq!(io::Error::from(refused).kind(), io::ErrorKind::NotFound);
    }
    Ok(())
}

/// Of many racing creates of one name exactly one wins.
#[test]
fn one_of_many_racing_creates_wins() -> Outcome {
    let root = tempfile::tempdir()?;
    let key = root.path().join("key");
    let (won, refused) = (AtomicU32::new(0), AtomicU32::new(0));
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| match create_file(&key) {
                Ok(_) => won.fetch_add(1, Ordering::SeqCst),
                Err(PrivateError::Exists) => refused.fetch_add(1, Ordering::SeqCst),
                Err(_) => 0,
            });
        }
    });
    assert_eq!((won.into_inner(), refused.into_inner()), (1, 7));
    Ok(())
}

/// The question a lock holder asks (`still_named`): a file removed and made
/// again, or renamed over, is another file while the first is held.
#[test]
fn an_identity_follows_the_file_and_not_the_name() -> Outcome {
    let root = tempfile::tempdir()?;
    let (path, moved) = (root.path().join("lock"), root.path().join("moved"));
    let held = create_file(&path)?;
    let first = FileId::of(&held)?;
    assert_eq!(FileId::at(&path)?, first);
    std::fs::rename(&path, &moved)?;
    let second = FileId::of(&create_file(&path)?)?;
    assert_ne!(second, first, "a new file at the old name");
    assert_eq!(second.volume(), first.volume(), "on the same volume");
    assert_eq!(FileId::at(&moved)?, first, "the old file at its new name");
    assert_eq!(FileId::at(root.path())?, FileId::at(root.path())?);

    let linked = root.path().join("linked");
    assert_eq!(link_count(&held)?, 1);
    std::fs::hard_link(&moved, &linked)?;
    assert_eq!(link_count(&held)?, 2);
    assert_eq!(FileId::at(&linked)?, first, "two names, one file");
    Ok(())
}

/// Every refusal keeps its kind and itself through `io::Error`.
#[test]
fn a_refusal_survives_io_error() {
    for (refusal, kind) in [
        (PrivateError::Exists, io::ErrorKind::AlreadyExists),
        (PrivateError::Link, io::ErrorKind::PermissionDenied),
        (PrivateError::NoAccessControl, io::ErrorKind::Unsupported),
        (
            PrivateError::Io {
                action: "opening it",
                source: io::Error::from(io::ErrorKind::NotFound),
            },
            io::ErrorKind::NotFound,
        ),
    ] {
        let text = refusal.to_string();
        let error = io::Error::from(refusal);
        assert_eq!(error.kind(), kind, "{text}");
        assert!(
            error
                .get_ref()
                .is_some_and(|inner| inner.is::<PrivateError>()),
            "{text}"
        );
    }
}

/// Unix's own half: the mode, the owner and a link.
#[cfg(unix)]
mod unix_only {
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    use super::*;

    /// A made object has exactly the owner's bits.
    #[test]
    fn a_made_object_has_only_the_owners_bits() -> Outcome {
        let root = tempfile::tempdir()?;
        let (state, key) = (root.path().join("state"), root.path().join("key"));
        create_dir(&state)?;
        create_file(&key)?;
        let mode = |path| std::fs::metadata(path).map(|found| found.permissions().mode() & 0o777);
        assert_eq!((mode(&state)?, mode(&key)?), (0o700, 0o600));
        Ok(())
    }

    /// Any one bit of the group or of others is a refusal that names it.
    #[test]
    fn every_bit_of_another_account_is_refused() -> Outcome {
        let root = tempfile::tempdir()?;
        let key = root.path().join("key");
        let made = create_file(&key)?;
        for bit in (0..6).map(|shift| 1_u32.rotate_left(shift)) {
            std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600 | bit))?;
            assert!(
                matches!(check(&made), Err(PrivateError::OtherAccess { rights, .. }) if rights == bit),
                "bit {bit:o}"
            );
            assert!(open_file(&key).is_err(), "bit {bit:o}");
        }
        Ok(())
    }

    /// The owner decides before the mode, root's object included.
    #[test]
    fn another_owner_is_refused() {
        for (owner, user, passes) in [(1000, 1000, true), (0, 1000, false), (1000, 0, false)] {
            assert_eq!(
                unix::decide(owner, 0o100_600, user).is_ok(),
                passes,
                "{owner} {user}"
            );
        }
    }

    /// A link is refused by both opens and both creates, a dangling one
    /// included, and what it leads to is never made.
    #[test]
    fn a_link_is_never_followed() -> Outcome {
        let root = tempfile::tempdir()?;
        let (state, key) = (root.path().join("state"), root.path().join("key"));
        create_dir(&state)?;
        create_file(&key)?;
        let (to_state, to_key) = (root.path().join("to-state"), root.path().join("to-key"));
        symlink(&state, &to_state)?;
        symlink(&key, &to_key)?;
        assert!(matches!(open_dir(&to_state), Err(PrivateError::Link)));
        assert!(matches!(open_file(&to_key), Err(PrivateError::Link)));
        let (dangling, nowhere) = (root.path().join("dangling"), root.path().join("nowhere"));
        symlink(&nowhere, &dangling)?;
        assert!(matches!(create_file(&dangling), Err(PrivateError::Exists)));
        assert!(matches!(create_dir(&dangling), Err(PrivateError::Exists)));
        assert!(!nowhere.try_exists()?, "nothing was made through the link");
        Ok(())
    }

    /// A socket is neither kind, and is refused without waiting.
    #[test]
    fn a_socket_is_the_wrong_kind_or_unopenable() -> Outcome {
        let root = tempfile::tempdir()?;
        let path = root.path().join("s");
        let _listener = std::os::unix::net::UnixListener::bind(&path)?;
        assert!(matches!(
            open_file(&path),
            Err(PrivateError::WrongKind | PrivateError::Io { .. })
        ));
        assert!(matches!(open_dir(&path), Err(PrivateError::WrongKind)));
        Ok(())
    }
}
