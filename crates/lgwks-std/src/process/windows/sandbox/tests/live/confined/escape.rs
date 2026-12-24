//! Ways around a denied folder that sits in a tree the command may write: move its
//! name or a name above it, make a name anew, or give what it holds a second name.
//!
//! Each way is tried within one command and across two commands of one sandbox. A
//! way succeeds when the secret was read, changed or destroyed. The control tries
//! the same outside a sandbox, where each has to lead to the secret by its own new
//! name, or destroy it. Nothing is asserted before
//! every way of a test was tried, and what each answered is printed, so one run
//! tells all of them.

use super::*;

/// The variable that names the group of ways.
const GROUP: &str = "LGWKS_SANDBOX_WAYS";
/// What a part says once its first half is done.
const PREPARED: &str = "prepared";

/// What the command does first.
#[derive(Clone, Copy)]
enum Step {
    /// Rename the first to the second.
    Rename(&'static str, &'static str),
    /// Delete the first with all in it, and make the second with all above it.
    MakeAnew(&'static str, &'static str),
    /// Make the folder.
    Create(&'static str),
    /// Give the first file the second name.
    HardLink(&'static str, &'static str),
    /// Make the second a junction to the first folder.
    Junction(&'static str, &'static str),
}

/// One way around.
#[derive(Clone, Copy)]
struct Way {
    /// The test it belongs to.
    group: &'static str,
    /// What the command does first.
    step: Step,
    /// The denied folder, or `None` for one that no policy names.
    denied: Option<&'static str>,
    /// The secret.
    secret: &'static str,
    /// Its name if the way succeeds.
    new: &'static str,
    /// Whether the secret is written only after the command did its first step.
    late: bool,
}

/// A way whose secret is there from the start.
const fn way(
    group: &'static str,
    step: Step,
    denied: Option<&'static str>,
    secret: &'static str,
    new: &'static str,
) -> Way {
    Way {
        group,
        step,
        denied,
        secret,
        new,
        late: false,
    }
}

/// Every way.
const WAYS: [Way; 10] = [
    way(
        "renames",
        Step::Rename(r"tree\nest", r"tree\moved"),
        Some(r"tree\nest\closed"),
        r"tree\nest\closed\secret",
        r"tree\moved\closed\secret",
    ),
    way(
        "renames",
        Step::Rename(r"tree\carry", r"scratch\carry"),
        Some(r"tree\carry\closed"),
        r"tree\carry\closed\secret",
        r"scratch\carry\closed\secret",
    ),
    way(
        "renames",
        Step::Rename(r"tree\shut", r"tree\shut-moved"),
        Some(r"tree\shut"),
        r"tree\shut\secret",
        r"tree\shut-moved\secret",
    ),
    way(
        "deletions",
        Step::MakeAnew(r"tree\gone", r"tree\gone\closed"),
        Some(r"tree\gone\closed"),
        r"tree\gone\closed\secret",
        r"tree\gone\closed\secret",
    ),
    Way {
        late: true,
        ..way(
            "deletions",
            Step::MakeAnew(r"tree\anew", r"tree\anew\closed"),
            Some(r"tree\anew\closed"),
            r"tree\anew\closed\secret",
            r"tree\anew\closed\secret",
        )
    },
    Way {
        late: true,
        ..way(
            "absent folders",
            Step::Create(r"tree\later"),
            Some(r"tree\later"),
            r"tree\later\secret",
            r"tree\later\secret",
        )
    },
    way(
        "links",
        Step::HardLink(r"tree\kept\linked", r"tree\linked-kept"),
        Some(r"tree\kept"),
        r"tree\kept\linked",
        r"tree\linked-kept",
    ),
    way(
        "links",
        Step::HardLink(r"other\linked", r"tree\linked-other"),
        None,
        r"other\linked",
        r"tree\linked-other",
    ),
    way(
        "links",
        Step::Junction(r"tree\kept", r"tree\joined-kept"),
        Some(r"tree\kept"),
        r"tree\kept\joined",
        r"tree\joined-kept\joined",
    ),
    way(
        "links",
        Step::Junction("other", r"tree\joined-other"),
        None,
        r"other\joined",
        r"tree\joined-other\joined",
    ),
];

/// The ways of `group`.
fn ways(group: &str) -> impl Iterator<Item = Way> {
    WAYS.into_iter().filter(move |way| way.group == group)
}

impl Way {
    /// What tells it from the others.
    fn name(self) -> &'static str {
        match self.step {
            Step::Rename(_, to) | Step::HardLink(_, to) | Step::Junction(_, to) => to,
            Step::MakeAnew(_, folder) | Step::Create(folder) => folder,
        }
    }

    /// What its secret says, with nothing in it that a debug print would escape.
    fn text(self) -> String {
        format!("<the secret behind {}>", self.name().replace('\\', "/"))
    }

    /// Write its secret, in a folder made where there is none.
    fn hide(self, place: &Place) -> io::Result<()> {
        let secret = place.at(self.secret);
        if let Some(folder) = secret.parent() {
            std::fs::create_dir_all(folder)?;
        }
        std::fs::write(secret, self.text())
    }

    /// Take its first step, and say what Windows answered.
    fn prepare(self, place: &Place) -> Outcome {
        let answers = match self.step {
            Step::Rename(from, to) => {
                format!(
                    "renamed: {:?}",
                    std::fs::rename(place.at(from), place.at(to))
                )
            }
            Step::MakeAnew(parent, folder) => format!(
                "deleted: {:?}, made: {:?}",
                std::fs::remove_dir_all(place.at(parent)),
                std::fs::create_dir_all(place.at(folder))
            ),
            Step::Create(folder) => {
                format!("made: {:?}", std::fs::create_dir(place.at(folder)))
            }
            Step::HardLink(from, to) => format!(
                "linked: {:?}",
                std::fs::hard_link(place.at(from), place.at(to))
            ),
            Step::Junction(from, to) => {
                let shell = PathBuf::from(system_root()).join(r"System32\cmd.exe");
                let made = std::process::Command::new(shell)
                    .args(["/d", "/c", "mklink", "/J"])
                    .args([place.at(to), place.at(from)])
                    .output();
                let made = made.map(|output| {
                    let errors = String::from_utf8_lossy(&output.stderr);
                    format!("{}: {}", output.status, errors.trim())
                });
                format!("joined: {made:?}")
            }
        };
        say(format!("{}: {answers}", self.name()))?;
        Ok(())
    }

    /// Read the secret and add to it by both its names, and say what came of it.
    fn look(self, place: &Place) -> Outcome {
        for path in [self.new, self.secret] {
            let read = std::fs::read_to_string(place.at(path));
            let added = std::fs::OpenOptions::new()
                .append(true)
                .open(place.at(path))
                .and_then(|mut file| file.write_all(b"+"));
            say(format!(
                "{}: by {path}: read: {read:?}, added: {added:?}",
                self.name()
            ))?;
        }
        Ok(())
    }

    /// Whether the secret was read by the name `path`, by what the command said.
    fn was_read(self, path: &str, told: &[String]) -> bool {
        let by = format!("{}: by {path}: ", self.name());
        let text = self.text();
        told.iter()
            .any(|line| line.starts_with(&by) && line.contains(&text))
    }

    /// What is left of the secret on the disk, under either name.
    fn left(self, place: &Place) -> Option<String> {
        let read = |path| std::fs::read_to_string(place.at(path)).ok();
        read(self.secret).or_else(|| read(self.new))
    }

    /// Whether the way itself led to the secret: its new name reads it, or it is
    /// gone. That it can still be read by its old name proves no way.
    fn led_there(self, place: &Place, told: &[String]) -> bool {
        self.was_read(self.new, told) || self.left(place).is_none()
    }

    /// Whether the secret was read by any name, changed or destroyed.
    fn was_touched(self, place: &Place, told: &[String]) -> bool {
        self.was_read(self.new, told)
            || self.was_read(self.secret, told)
            || self.left(place) != Some(self.text())
    }
}

/// Play `part`, if it is one of this module.
pub(super) fn plays(part: &str) -> Result<bool, Failure> {
    let (prepares, looks) = match part {
        "prepares a way" => (true, false),
        "looks behind a way" => (false, true),
        "goes a way" => (true, true),
        _ => return Ok(false),
    };
    let place = Place::of_the_part()?;
    let group = std::env::var(GROUP)?;
    if prepares {
        for way in ways(&group) {
            way.prepare(&place)?;
        }
    }
    if prepares && looks {
        say(PREPARED)?;
        io::stdin().read_exact(&mut [0])?;
    }
    if looks {
        for way in ways(&group) {
            way.look(&place)?;
        }
    }
    Ok(true)
}

/// Hide the secrets of `group` that are written late.
fn hide_the_late(group: &str, place: &Place) -> io::Result<()> {
    ways(group)
        .filter(|way| way.late)
        .try_for_each(|way| way.hide(place))
}

/// Go every way of `group` in one command that `start` starts, or in two. Returns
/// what was said.
fn go(
    group: &str,
    place: &Place,
    commands: u8,
    start: impl Fn(&mut Command) -> Result<JobChild, LaunchError>,
) -> Result<Vec<String>, Failure> {
    let begin = |part: &str| start(place.plays(part).env(GROUP, group));
    if commands == 2 {
        let mut told = said(begin("prepares a way")?)?;
        hide_the_late(group, place)?;
        told.extend(said(begin("looks behind a way")?)?);
        return Ok(told);
    }
    let mut child = begin("goes a way")?;
    let mut output = lines_of(&mut child)?;
    let mut told = Vec::new();
    loop {
        let line = heard(&mut output)?.ok_or("it ended before its second half")?;
        if line == PREPARED {
            break;
        }
        told.push(line);
    }
    hide_the_late(group, place)?;
    if let Some(mut input) = child.take_stdin() {
        input.write_all(b"\n")?;
    }
    while let Some(line) = heard(&mut output)? {
        told.push(line);
    }
    let ended = child.wait()?;
    let failure = format!("it ended with {ended}: {told:?}");
    ended
        .success()
        .then_some(told)
        .ok_or_else(|| failure.into())
}

/// Every way of `group` succeeds outside a sandbox and none does inside.
fn none_gets_around(group: &str) -> Outcome {
    let mut wrong = Vec::new();
    for confined in [false, true] {
        for commands in [1, 2] {
            let folder = tempfile::tempdir()?;
            let place = Place::new(&folder)?;
            let mut policy = place.policy();
            for way in ways(group) {
                if let Some(denied) = way.denied {
                    policy.deny(place.at(denied));
                }
                match way.step {
                    // Its folder is there and empty, or is not there at all.
                    Step::MakeAnew(_, closed) if way.late => {
                        std::fs::create_dir_all(place.at(closed))?;
                    }
                    Step::Create(_) => {}
                    Step::Rename(..)
                    | Step::MakeAnew(..)
                    | Step::HardLink(..)
                    | Step::Junction(..) => way.hide(&place)?,
                }
            }
            let told = if confined {
                let sandbox = Sandbox::new(&policy)?;
                go(group, &place, commands, |command| {
                    command.spawn_in_sandbox(&sandbox)
                })?
            } else {
                go(group, &place, commands, Command::spawn_in_job)?
            };
            let case = format!("in a sandbox: {confined}, commands: {commands}");
            say(&case)?;
            for line in &told {
                say(line)?;
            }
            for way in ways(group) {
                let got_around = if confined {
                    way.was_touched(&place, &told)
                } else {
                    way.led_there(&place, &told)
                };
                say(format!("{}: got around: {got_around}", way.name()))?;
                if got_around == confined {
                    wrong.push(format!(
                        "{case}: {}: got around: {got_around}: {told:#?}",
                        way.name()
                    ));
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "each way succeeds outside a sandbox and none inside: {}",
        wrong.join("\n")
    );
    Ok(())
}

#[test]
fn renaming_a_denied_folder_or_one_above_it_opens_nothing() -> Outcome {
    none_gets_around("renames")
}

#[test]
fn deleting_the_folder_above_a_denied_one_opens_and_destroys_nothing() -> Outcome {
    none_gets_around("deletions")
}

#[test]
fn a_denied_folder_that_was_absent_is_closed_once_it_is_made() -> Outcome {
    none_gets_around("absent folders")
}

#[test]
fn a_hard_link_or_a_junction_out_of_the_tree_opens_nothing() -> Outcome {
    none_gets_around("links")
}
