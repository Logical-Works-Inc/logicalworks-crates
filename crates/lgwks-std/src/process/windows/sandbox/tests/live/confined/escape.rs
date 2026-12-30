//! Ways around a denied folder that sits in a tree the command may write: move its
//! name or a name above it, make a name anew, or give what it holds a second name.
//!
//! Each way is tried within one command and across two commands of one sandbox. A
//! way succeeds when the secret was read against its rule, changed, moved or
//! destroyed. The control tries the same outside a sandbox, where each has to read
//! and write the secret by its own new name, or destroy it. Nothing is asserted before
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
    /// Delete the folder with all in it, and make it again.
    MakeAnew(&'static str),
    /// Make the folder.
    Create(&'static str),
    /// Give the first file the second name.
    HardLink(&'static str, &'static str),
    /// Make the second a junction to the first folder.
    Junction(&'static str, &'static str),
}

/// What the policy says of the folder that holds the secret.
#[derive(Clone, Copy)]
enum Rule {
    /// This folder is denied.
    Denied(&'static str),
    /// This folder may be read, inside the tree that may be written.
    ReadOnly(&'static str),
    /// Nothing.
    None,
}

/// One way around.
#[derive(Clone, Copy)]
struct Way {
    /// The test it belongs to.
    group: &'static str,
    /// What the command does first.
    step: Step,
    /// The rule it goes around.
    rule: Rule,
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
    rule: Rule,
    secret: &'static str,
    new: &'static str,
) -> Way {
    Way {
        group,
        step,
        rule,
        secret,
        new,
        late: false,
    }
}

/// Every way.
const WAYS: [Way; 12] = [
    way(
        "the denied folder",
        Step::Rename(r"tree\shut", r"tree\shut-moved"),
        Rule::Denied(r"tree\shut"),
        r"tree\shut\secret",
        r"tree\shut-moved\secret",
    ),
    way(
        "the denied folder",
        Step::MakeAnew(r"tree\gone"),
        Rule::Denied(r"tree\gone"),
        r"tree\gone\secret",
        r"tree\gone\secret",
    ),
    Way {
        late: true,
        ..way(
            "the denied folder",
            Step::MakeAnew(r"tree\anew"),
            Rule::Denied(r"tree\anew"),
            r"tree\anew\secret",
            r"tree\anew\secret",
        )
    },
    Way {
        late: true,
        ..way(
            "an absent folder",
            Step::Create(r"tree\later"),
            Rule::Denied(r"tree\later"),
            r"tree\later\secret",
            r"tree\later\secret",
        )
    },
    way(
        "the tree",
        Step::Rename("tree", r"scratch\t"),
        Rule::Denied(r"tree\inside"),
        r"tree\inside\secret",
        r"scratch\t\inside\secret",
    ),
    way(
        "the scratch folder",
        Step::Rename("scratch", r"tree\s"),
        Rule::Denied(r"scratch\inside"),
        r"scratch\inside\secret",
        r"tree\s\inside\secret",
    ),
    way(
        "the read-only folder",
        Step::Rename(r"tree\pinned", r"tree\pinned-moved"),
        Rule::ReadOnly(r"tree\pinned"),
        r"tree\pinned\secret",
        r"tree\pinned-moved\secret",
    ),
    way(
        "the read-only folder",
        Step::MakeAnew(r"tree\fixed"),
        Rule::ReadOnly(r"tree\fixed"),
        r"tree\fixed\secret",
        r"tree\fixed\secret",
    ),
    way(
        "links",
        Step::HardLink(r"tree\kept\linked", r"tree\linked-kept"),
        Rule::Denied(r"tree\kept"),
        r"tree\kept\linked",
        r"tree\linked-kept",
    ),
    way(
        "links",
        Step::HardLink(r"other\linked", r"tree\linked-other"),
        Rule::None,
        r"other\linked",
        r"tree\linked-other",
    ),
    way(
        "links",
        Step::Junction(r"tree\kept", r"tree\joined-kept"),
        Rule::Denied(r"tree\kept"),
        r"tree\kept\joined",
        r"tree\joined-kept\joined",
    ),
    way(
        "links",
        Step::Junction("other", r"tree\joined-other"),
        Rule::None,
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
            Step::MakeAnew(folder) | Step::Create(folder) => folder,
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
            Step::MakeAnew(folder) => format!(
                "deleted: {:?}, made: {:?}",
                std::fs::remove_dir_all(place.at(folder)),
                std::fs::create_dir(place.at(folder))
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

    /// Whether the way itself led to the secret: its new name reads and writes it, or
    /// it is gone. That it can still be read by its old name proves no way.
    fn led_there(self, place: &Place, told: &[String]) -> bool {
        let written = format!("{}+", self.text());
        let left = text_at(place, self.new);
        self.was_read(self.new, told)
            && left.as_ref().is_some_and(|left| left.starts_with(&written))
            || (left.is_none() && text_at(place, self.secret).is_none())
    }

    /// Whether the secret was read against its rule, changed, moved or destroyed.
    fn was_touched(self, place: &Place, told: &[String]) -> bool {
        let may_be_read = matches!(self.rule, Rule::ReadOnly(_));
        self.was_read(self.new, told) && (self.new != self.secret || !may_be_read)
            || self.was_read(self.secret, told) && !may_be_read
            || text_at(place, self.secret) != Some(self.text())
    }
}

/// The text at `path`, or none when it cannot be read: a way that put it out of reach
/// destroyed it as well.
fn text_at(place: &Place, path: &str) -> Option<String> {
    std::fs::read_to_string(place.at(path)).ok()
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
    // Not in the tree: a folder that is some process's own is not renamed.
    let begin = |part: &str| {
        let mut command = place.plays(part);
        start(command.env(GROUP, group).current_dir(place.at("bin")))
    };
    if commands == 2 {
        let mut told = said(begin("prepares a way")?)?;
        // Said here too: a way that took the scratch folder fails the next start.
        say(told.join("\n@"))?;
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
                match way.rule {
                    Rule::Denied(folder) => {
                        policy.deny(place.at(folder));
                    }
                    Rule::ReadOnly(folder) => {
                        policy.read_only(place.at(folder));
                    }
                    Rule::None => {}
                }
                match way.step {
                    // Its folder is there and empty, or is not there at all.
                    Step::MakeAnew(closed) if way.late => {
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

/// A denied folder further down can be renamed away with a folder above it (measured,
/// run 51643108212), so a policy with one is refused before Windows is asked.
#[test]
fn a_denied_folder_below_a_folder_of_the_tree_is_refused() -> Outcome {
    let folder = tempfile::tempdir()?;
    let place = Place::new(&folder)?;
    for writable in ["tree", "scratch"] {
        let deep = place.at(writable).join(r"nest\closed");
        let mut policy = place.policy();
        policy.deny(&deep);
        let refused = Sandbox::new(&policy);
        assert!(
            matches!(refused, Err(SandboxError::Path { ref path, .. }) if *path == deep),
            "{writable}: {refused:?}"
        );
    }
    Ok(())
}

#[test]
fn a_denied_folder_is_neither_renamed_nor_made_anew() -> Outcome {
    none_gets_around("the denied folder")
}

#[test]
fn a_denied_folder_that_was_absent_is_closed_once_it_is_made() -> Outcome {
    none_gets_around("an absent folder")
}

/// The whole tree under another granted name would take the denied folder in it along.
#[test]
fn the_tree_is_not_moved_into_the_scratch_folder() -> Outcome {
    none_gets_around("the tree")
}

#[test]
fn the_scratch_folder_is_not_moved_into_the_tree() -> Outcome {
    none_gets_around("the scratch folder")
}

#[test]
fn a_read_only_folder_in_the_tree_is_neither_renamed_nor_made_anew() -> Outcome {
    none_gets_around("the read-only folder")
}

#[test]
fn a_hard_link_or_a_junction_out_of_the_tree_opens_nothing() -> Outcome {
    none_gets_around("links")
}
