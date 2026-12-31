//! What only the Windows kernel can answer.

use std::process::{Command, Stdio};

use super::*;
use crate::fs::private::{create_dir, create_file, open_dir, open_file};

/// Run a system tool, its failure an error.
fn run(program: &str, arguments: &[&std::ffi::OsStr]) -> Outcome {
    let status = Command::new(program)
        .args(arguments)
        .stdout(Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{program}: {status}").into())
    }
}

/// A file made beside this module's own, with the parent's entries: the
/// group or the machine's users may open it, so it is refused.
#[test]
fn a_file_made_the_ordinary_way_is_refused_when_its_parent_is_open() -> Outcome {
    let root = tempfile::tempdir()?;
    run(
        "icacls",
        &[
            root.path().as_os_str(),
            "/grant".as_ref(),
            "*S-1-5-11:(OI)(CI)R".as_ref(),
        ],
    )?;
    let plain = root.path().join("plain");
    std::fs::write(&plain, b"")?;
    assert!(open_file(&plain).is_err(), "it took the parent's grant");
    assert!(open_dir(root.path()).is_err(), "and so did the parent");
    let key = root.path().join("key");
    assert_eq!(
        check(&create_file(&key)?)?,
        Owner::User,
        "a protected list takes nothing from the same parent"
    );
    Ok(())
}

/// A grant added later is found, by name.
#[test]
fn a_grant_added_later_is_refused_by_name() -> Outcome {
    let root = tempfile::tempdir()?;
    let key = root.path().join("key");
    let made = create_file(&key)?;
    run(
        "icacls",
        &[key.as_os_str(), "/grant".as_ref(), "*S-1-1-0:R".as_ref()],
    )?;
    let refused = check(&made).err();
    assert!(
        matches!(refused, Some(PrivateError::OtherAccess { ref who, .. }) if who == "S-1-1-0"),
        "{refused:?}"
    );
    Ok(())
}

/// What a library makes inside a private directory with no descriptor of
/// its own, as SQLite makes its log, is private too. An elevated process
/// reads it as the group's.
#[test]
fn a_file_made_the_ordinary_way_inside_a_private_directory_is_private() -> Outcome {
    let root = tempfile::tempdir()?;
    let state = root.path().join("state");
    create_dir(&state)?;
    let log = state.join("executor.db-wal");
    std::fs::write(&log, b"log")?;
    std::fs::create_dir(state.join("below"))?;
    let made_as = token_account(&NATIVE, TOKEN_OWNER)?;
    let expected = if made_as == Sid::administrators() {
        Owner::Administrators
    } else {
        Owner::User
    };
    assert_eq!(check(&open_file(&log)?)?, expected);
    assert_eq!(check(&open_dir(state.join("below"))?)?, expected);
    Ok(())
}

/// A junction to a private directory is a link, and is a taken name.
#[test]
fn a_junction_is_refused() -> Outcome {
    let root = tempfile::tempdir()?;
    let (state, junction) = (root.path().join("state"), root.path().join("junction"));
    create_dir(&state)?;
    run(
        "cmd",
        &[
            "/C".as_ref(),
            "mklink".as_ref(),
            "/J".as_ref(),
            junction.as_os_str(),
            state.as_os_str(),
        ],
    )?;
    assert!(matches!(open_dir(&junction), Err(PrivateError::Link)));
    assert!(matches!(create_dir(&junction), Err(PrivateError::Exists)));
    assert!(matches!(create_file(&junction), Err(PrivateError::Exists)));
    Ok(())
}

/// Names past `MAX_PATH` are made and checked.
#[test]
fn a_long_path_is_made() -> Outcome {
    let root = tempfile::tempdir()?;
    let mut path = root.path().to_path_buf();
    for _ in 0..4 {
        path.push("d".repeat(100));
        create_dir(&path)?;
    }
    path.push("key");
    assert_eq!(check(&create_file(&path)?)?, Owner::User);
    Ok(())
}

/// The names a path cannot hold are refused before anything is made.
#[test]
fn a_zero_in_a_path_is_refused() {
    for path in ["", "a\0b"] {
        assert!(
            matches!(create_file(Path::new(path)), Err(PrivateError::Io { .. })),
            "{path:?}"
        );
    }
}
