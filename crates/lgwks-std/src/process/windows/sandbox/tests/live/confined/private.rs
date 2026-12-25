//! Whether a grant reaches folders that carry the owner-only access list of
//! `fs::private`. Microsoft documents neither answer, so the first test says which
//! it is and fails on neither. What must hold whichever it is, is asserted: outside
//! the sandbox every door opens, and a folder that is not granted stays shut.

use super::*;
use crate::fs::private;

/// The part this module plays.
const TRIES: &str = "tries the private doors";
/// The private folders that a policy grants, and one inside the first: the tree
/// itself, a folder in an ordinary tree, and one to be read.
const GRANTED: [&str; 4] = ["vault", r"vault\nest", r"tree\private", "kept"];
/// The private folders that it does not: one that no rule names, and one denied.
const SHUT: [&str; 2] = ["unnamed", "closed"];

/// Play `part`, if it is the one of this module.
pub(super) fn plays(part: &str) -> Result<bool, Failure> {
    if part != TRIES {
        return Ok(false);
    }
    let place = Place::of_the_part()?;
    for folder in GRANTED.iter().chain(&SHUT) {
        let at = place.at(folder);
        let reads = std::fs::read(at.join("secret")).map(|_read| "yes");
        let lists = std::fs::read_dir(&at).map(|_names| "yes");
        let writes = std::fs::write(at.join("new"), "new").map(|()| "yes");
        let shown = [reads, lists, writes].map(|door| match door {
            Ok(opened) => opened.to_owned(),
            Err(error) => format!("no ({:?})", error.raw_os_error()),
        });
        let [reads, lists, writes] = shown;
        say(format!(
            "{folder}: reads {reads}, lists {lists}, writes {writes}"
        ))?;
    }
    Ok(true)
}

/// The folders of this test beside those of every test, each with a private file.
fn furnish(place: &Place) -> Outcome {
    for folder in GRANTED.iter().chain(&SHUT) {
        let at = place.at(folder);
        private::create_dir(&at)?;
        private::create_file(at.join("secret"))?.write_all(b"secret")?;
    }
    Ok(())
}

/// What the part says in a sandbox whose tree is `tree`, or why it did not start or
/// end well: a process that Windows does not let into its folder is an answer too.
fn inside(place: &Place, tree: &str) -> Result<Vec<String>, Failure> {
    let mut policy = SandboxPolicy::for_tree(place.at(tree), place.at("scratch"));
    policy
        .read_only(place.at("bin"))
        .read_only(place.at("kept"))
        .deny(place.at("closed"));
    let sandbox = Sandbox::new(&policy)?;
    let mut command = place.plays(TRIES);
    command.current_dir(place.at("scratch"));
    said(command.spawn_in_sandbox(&sandbox)?)
}

/// The probe. Read the lines that begin with `REACH`: `yes` for a granted folder
/// says that a grant reaches an owner-only one, and `no (Some(5))` that it does not.
#[test]
fn a_grant_reaches_an_owner_only_folder_or_does_not() -> Outcome {
    let folder = tempfile::tempdir()?;
    let place = Place::new(&folder)?;
    furnish(&place)?;
    let outside = said(place.plays(TRIES).spawn_in_job()?)?;
    for line in &outside {
        assert!(
            line.ends_with("reads yes, lists yes, writes yes"),
            "outside a sandbox: {line}"
        );
    }
    assert_eq!(outside.len(), 6, "every folder was tried: {outside:?}");
    for tree in ["vault", "tree"] {
        let answers = inside(&place, tree)?;
        for line in &answers {
            writeln!(io::stderr(), "REACH with {tree} as the tree: {line}")?;
        }
        assert_eq!(answers.len(), 6, "every folder was tried: {answers:?}");
        for shut in SHUT {
            let line = answers
                .iter()
                .find(|line| line.starts_with(&format!("{shut}: ")))
                .ok_or("a folder was left out")?;
            assert!(!line.contains("yes"), "{tree}: not granted: {line}");
        }
    }
    // Where a grant is a change of the list, the folder is its owner's no more.
    for granted in GRANTED {
        let now = private::open_dir(place.at(granted)).map(drop);
        writeln!(io::stderr(), "REACH list of {granted} afterwards: {now:?}")?;
    }
    Ok(())
}

/// The same with the command started in the private tree, as one that names no
/// directory is. Whether it starts is an answer, and it is only said.
#[test]
fn a_command_starts_in_an_owner_only_tree_or_does_not() -> Outcome {
    let folder = tempfile::tempdir()?;
    let place = Place::new(&folder)?;
    furnish(&place)?;
    let mut policy = SandboxPolicy::for_tree(place.at("vault"), place.at("scratch"));
    policy.read_only(place.at("bin"));
    let sandbox = Sandbox::new(&policy)?;
    let mut command = place.plays("echoes");
    command.current_dir(place.at("vault"));
    let started = command.spawn_in_sandbox(&sandbox).map_err(Failure::from);
    let ended = started.and_then(|mut child| {
        drop(child.take_stdin());
        said(child)
    });
    writeln!(io::stderr(), "REACH start in a private tree: {ended:?}")?;
    Ok(())
}
