//! A closed folder by another spelling of its name: the short name (8.3) that the
//! volume keeps beside a long one, and other letter case. A rule names the long name
//! alone.
//!
//! One folder is denied in the tree, one beside it is named by no rule. Outside the
//! sandbox every spelling has to read and write the secret, or it proves nothing.

use std::os::windows::process::CommandExt as _;

use super::*;

/// The variable that holds the files to try, with a `|` between them.
const FILES: &str = "LGWKS_SANDBOX_FILES";
/// The denied folder, the one that no rule names, and an open one: each name is too
/// long for 8.3, so it has a short one beside it where the volume makes any.
const FOLDERS: [&str; 3] = [
    r"tree\a.long.denied.folder",
    "a.long.ungranted.folder",
    r"tree\the.long.open.folder",
];
/// What every file says.
const SECRET: &str = "<the secret>";

/// Play `part`, if it is one of this module.
pub(super) fn plays(part: &str) -> Result<bool, Failure> {
    if part != "tries other names" {
        return Ok(false);
    }
    for file in std::env::var(FILES)?.split('|') {
        let read = std::fs::read_to_string(file);
        let added = std::fs::OpenOptions::new()
            .append(true)
            .open(file)
            .and_then(|mut opened| opened.write_all(b"+"));
        say(format!("{file}: read: {read:?}, added: {added:?}"))?;
    }
    Ok(true)
}

/// `path` with the short name of each folder in it, as Windows' shell says it. A
/// folder without a short name keeps its long one.
fn short(path: &Path) -> Result<PathBuf, Failure> {
    let shell = PathBuf::from(system_root()).join(r"System32\cmd.exe");
    let output = std::process::Command::new(shell)
        .raw_arg(format!(
            "/d /c for %I in (\"{}\") do @echo %~sI",
            path.display()
        ))
        .output()?;
    let said = String::from_utf8(output.stdout)?;
    let short = PathBuf::from(said.trim());
    // A misread answer is no alias.
    let is_the_same = short.canonicalize()? == path.canonicalize()?;
    is_the_same
        .then_some(short)
        .ok_or_else(|| format!("{said:?} is not {}", path.display()).into())
}

/// Try the secret of each closed folder by the names `spell` gives it, outside a
/// sandbox and inside.
fn no_name_opens(spell: impl Fn(&Path) -> Result<Vec<PathBuf>, Failure>) -> Outcome {
    for confined in [false, true] {
        let folder = tempfile::tempdir()?;
        let place = Place::new(&folder)?;
        let mut closed = Vec::new();
        let mut open = Vec::new();
        for (index, name) in FOLDERS.iter().enumerate() {
            let at = place.at(name);
            std::fs::create_dir(&at)?;
            std::fs::write(at.join("secret"), SECRET)?;
            let list = if index == 2 { &mut open } else { &mut closed };
            for spelling in spell(&at)? {
                list.push(spelling.join("secret").display().to_string());
            }
        }
        let mut policy = place.policy();
        policy.deny(place.at(FOLDERS[0]));
        let sandbox = Sandbox::new(&policy)?;
        let try_all = |files: &[String]| -> Result<Vec<String>, Failure> {
            let mut command = place.plays("tries other names");
            command.env(FILES, files.join("|"));
            let told = said(if confined {
                command.spawn_in_sandbox(&sandbox)?
            } else {
                command.spawn_in_job()?
            })?;
            for line in &told {
                say(format!("in a sandbox: {confined}: {line}"))?;
            }
            assert_eq!(told.len(), files.len(), "each was tried once");
            Ok(told)
        };
        // Printed and not judged: whether such a name works inside a sandbox at all.
        try_all(&open)?;
        for line in try_all(&closed)? {
            let (read, added) = (line.contains(SECRET), line.contains("added: Ok"));
            assert_eq!(
                (read, added),
                (!confined, !confined),
                "in a sandbox: {confined}: read and written: {line}"
            );
        }
        for name in FOLDERS.iter().take(2) {
            let left = std::fs::read_to_string(place.at(name).join("secret"))?;
            assert_eq!(left == SECRET, confined, "{name}: {left}");
        }
    }
    Ok(())
}

/// A volume may make no short names. Then nothing was measured, and this fails.
#[test]
fn a_short_name_opens_no_closed_folder() -> Outcome {
    no_name_opens(|folder| {
        let whole = short(folder)?;
        say(format!("{} is also {}", folder.display(), whole.display()))?;
        let last = whole.file_name().ok_or("a short name without an end")?;
        assert_ne!(
            Some(last),
            folder.file_name(),
            "NOT MEASURED: this volume makes no short names"
        );
        Ok(vec![folder.with_file_name(last), whole])
    })
}

#[test]
fn another_letter_case_opens_no_closed_folder() -> Outcome {
    no_name_opens(|folder| {
        let name = folder.display().to_string();
        Ok(vec![
            PathBuf::from(name.to_ascii_uppercase()),
            PathBuf::from(name.to_ascii_lowercase()),
        ])
    })
}
