//! Reading the lane table the parity check holds the workflow to: its
//! `[toolchain]` and `[[lane]]` entries, through the one TOML reader the gate
//! binaries share.

#[path = "../shared/toml_subset.rs"]
mod toml_subset;

use toml_subset::{Table, list, raw, read_tables, text};

/// One `[[lane]]` entry of the lane table.
pub(super) struct Lane {
    /// The stable lane name.
    pub(super) id: String,
    /// The surfaces the lane belongs to: `local`, `ci`, or both.
    pub(super) surfaces: Vec<String>,
    /// The exact shell command, if the lane carries one.
    pub(super) command: Option<String>,
    /// The name of a check implemented inside the coordinator.
    pub(super) builtin: Option<String>,
    /// The workflow step that runs the lane.
    pub(super) ci_step: Option<String>,
    /// The workflow job that runs the lane as unnamed steps.
    pub(super) ci_job: Option<String>,
}

/// The lane table.
pub(super) struct Manifest {
    /// `[toolchain] release`, the stable toolchain release jobs pin, or empty
    /// when absent.
    pub(super) release: String,
    /// `[toolchain] release_jobs`: each `"<workflow> <job>"` that must pin `release`.
    pub(super) release_jobs: Vec<String>,
    /// Each way `[toolchain]` fails to name the release and its jobs: no list, an
    /// empty one, a second one, or an entry that is no `"<workflow> <job>"`. A table
    /// that names no job holds none to its pin, so this is refused, never read as none.
    pub(super) faults: Vec<String>,
    /// How many lanes gate a merge: every lane but one that says `required = false`.
    pub(super) required: usize,
    /// Every lane, in order.
    pub(super) lanes: Vec<Lane>,
}

/// The string under `key`, owned.
fn owned(table: &Table, key: &str) -> Option<String> {
    text(table, key).map(str::to_owned)
}

/// One `[[lane]]` table as the check reads it; `surfaces` is `local` when unset,
/// and either a spaced string or an array.
fn lane(table: &Table) -> Lane {
    let written: Vec<&str> = match (text(table, "surfaces"), list(table, "surfaces")) {
        (Some(spaced), _) => spaced.split_whitespace().collect(),
        (None, Some(items)) => items
            .iter()
            .flat_map(|item| item.split_whitespace())
            .collect(),
        (None, None) => vec!["local"],
    };
    Lane {
        id: match text(table, "id") {
            Some(id) => id.to_owned(),
            None => String::new(),
        },
        surfaces: written.into_iter().map(str::to_owned).collect(),
        command: owned(table, "command"),
        builtin: owned(table, "builtin"),
        ci_step: owned(table, "ci_step"),
        ci_job: owned(table, "ci_job"),
    }
}

/// Each way `toolchain`, the lane table's `[toolchain]`, fails to name the release
/// and the jobs that pin it, as [`Manifest::faults`] lists them.
fn toolchain_faults(toolchain: Option<&Table>) -> Vec<String> {
    let mut faults = Vec::new();
    let Some(table) = toolchain else {
        return vec!["scripts/gate-lanes.toml has no [toolchain] table".to_owned()];
    };
    if text(table, "release").is_none_or(str::is_empty) {
        faults.push("scripts/gate-lanes.toml [toolchain] names no `release`".to_owned());
    }
    let written = keyed(table, "release_jobs");
    let jobs = match (written, list(table, "release_jobs")) {
        (1, Some(jobs)) => jobs,
        _ => {
            faults.push(format!(
                "scripts/gate-lanes.toml [toolchain] must hold `release_jobs` once, as a list of \
                 \"<workflow> <job>\" strings; it holds {written} such keys, so no release job \
                 is held to its pin"
            ));
            return faults;
        }
    };
    if jobs.is_empty() {
        faults.push(
            "scripts/gate-lanes.toml [toolchain] release_jobs names no job, so no release job \
             is held to its pin"
                .to_owned(),
        );
    }
    for job in jobs
        .iter()
        .filter(|job| job.split_once(' ').is_none_or(|(_, name)| name.is_empty()))
    {
        faults.push(format!(
            "scripts/gate-lanes.toml [toolchain] release_jobs entry {job:?} is no \"<workflow> <job>\""
        ));
    }
    faults
}

/// How many times `table` writes `key`: a reader that takes the first of two
/// would let the second, unread, decide for rustup or the runner.
fn keyed(table: &Table, key: &str) -> usize {
    table
        .entries
        .iter()
        .filter(|entry| entry.key == key)
        .count()
}

/// Whether `date` is a real `YYYY-MM-DD` day of the Gregorian calendar.
fn calendar_day(date: &str) -> bool {
    let parts: Vec<&str> = date.split('-').collect();
    let &[year, month, day] = parts.as_slice() else {
        return false;
    };
    let digits = |part: &str, width: usize| {
        part.len() == width && part.bytes().all(|byte| byte.is_ascii_digit())
    };
    if !(digits(year, 4) && digits(month, 2) && digits(day, 2)) {
        return false;
    }
    let (Ok(year), Ok(month), Ok(day)) = (
        year.parse::<u32>(),
        month.parse::<u32>(),
        day.parse::<u32>(),
    ) else {
        return false;
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let last = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => 0,
    };
    (1..=last).contains(&day)
}

/// The keys a pin file may set, each once, on one line.
const PIN_KEYS: [&str; 4] = ["channel", "components", "targets", "profile"];

/// A quoted TOML basic string with no escape or inner quote, as text.
fn plain_string(value: &str) -> Option<&str> {
    let inner = value.strip_prefix('"')?.strip_suffix('"')?;
    (!inner.contains(['"', '\\'])).then_some(inner)
}

/// Each line of `source` outside the one form every reader takes alike: blank
/// lines, `#` comments, the header `[toolchain]` once, then bare `key = value`
/// lines of [`PIN_KEYS`], each once, with plain strings. TOML lets the header,
/// keys and strings be spelled ways the gate's subset reader does not resolve as
/// rustup does (a quoted header, a second table, an escape, `path` beside
/// `channel`, a byte-order mark), so the gate refuses every other spelling
/// (#1388).
fn pin_shape_faults(source: &str) -> Vec<String> {
    let mut faults = Vec::new();
    let mut header = false;
    let mut seen: Vec<&str> = Vec::new();
    for (index, line) in source.split('\n').enumerate() {
        let number = index.saturating_add(1);
        let trimmed = line.trim_matches([' ', '\t', '\r']);
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let body = match trimmed.split_once(" #") {
            Some((body, _)) => body.trim_end_matches([' ', '\t']),
            None => trimmed,
        };
        if body == "[toolchain]" && !header && seen.is_empty() {
            header = true;
            continue;
        }
        let entry = body.split_once(" = ").filter(|&(key, value)| {
            header
                && PIN_KEYS.contains(&key)
                && !seen.contains(&key)
                && match key {
                    "components" | "targets" => value
                        .strip_prefix('[')
                        .and_then(|list| list.strip_suffix(']'))
                        .is_some_and(|list| {
                            list.split(',')
                                .map(str::trim)
                                .filter(|item| !item.is_empty())
                                .all(|item| plain_string(item).is_some())
                        }),
                    _ => plain_string(value).is_some(),
                }
        });
        match entry {
            Some((key, _)) => seen.push(key),
            None => faults.push(format!(
                "rust-toolchain.toml line {number} ({trimmed:?}) is outside the one form \
                 every reader takes alike: `[toolchain]` once, then `key = \"value\"` lines \
                 of channel, components, targets or profile, each once"
            )),
        }
    }
    faults
}

/// Each way `rust-toolchain.toml`, read as `source` (`None` when absent), fails to
/// name one dated nightly in its `[toolchain]` table: a bare channel such as
/// `nightly` or `stable` resolves to whatever it means on the day a job runs, so
/// no bump is reviewed and every cache key moves under the runs.
pub(super) fn channel_faults(source: Option<&str>) -> Vec<String> {
    let Some(source) = source else {
        return vec!["rust-toolchain.toml is missing, so no file names the nightly".to_owned()];
    };
    let shape = pin_shape_faults(source);
    if !shape.is_empty() {
        return shape;
    }
    let tables = match read_tables(source) {
        Ok(tables) => tables,
        Err(error) => return vec![format!("rust-toolchain.toml: {error}")],
    };
    let mut toolchains = tables
        .iter()
        .filter(|table| !table.array && table.path == "toolchain");
    let (Some(table), None) = (toolchains.next(), toolchains.next()) else {
        return vec!["rust-toolchain.toml must hold one [toolchain] table".to_owned()];
    };
    let written = keyed(table, "channel");
    let channel = match (written, text(table, "channel")) {
        (1, Some(channel)) => channel,
        _ => {
            return vec![format!(
                "rust-toolchain.toml [toolchain] must set `channel` once, as a string; it sets it \
                 {written} times"
            )];
        }
    };
    match channel.strip_prefix("nightly-") {
        Some(date) if calendar_day(date) => Vec::new(),
        _ => vec![format!(
            "rust-toolchain.toml names channel {channel:?}, which is no dated nightly \
             `nightly-YYYY-MM-DD` on a real day"
        )],
    }
}

/// Reads `[toolchain] release` and every `[[lane]]` of the lane table. A table with a
/// line nobody can read holds no lane and one fault, which rule 1 refuses.
pub(super) fn read_manifest(source: &str) -> Manifest {
    let tables = match read_tables(source) {
        Ok(tables) => tables,
        Err(error) => {
            return Manifest {
                faults: vec![format!("scripts/gate-lanes.toml: {error}")],
                release: String::new(),
                release_jobs: Vec::new(),
                required: 0,
                lanes: Vec::new(),
            };
        }
    };
    let toolchain = tables
        .iter()
        .find(|table| !table.array && table.path == "toolchain");
    Manifest {
        faults: toolchain_faults(toolchain),
        release: match toolchain.and_then(|table| text(table, "release")) {
            Some(release) => release.to_owned(),
            None => String::new(),
        },
        release_jobs: match toolchain.and_then(|table| list(table, "release_jobs")) {
            Some(jobs) => jobs.to_vec(),
            None => Vec::new(),
        },
        required: tables
            .iter()
            .filter(|table| table.array && table.path == "lane")
            .filter(|table| raw(table, "required") != Some("false"))
            .count(),
        lanes: tables
            .iter()
            .filter(|table| table.array && table.path == "lane")
            .map(lane)
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    /// A lane gates a merge unless it says `required = false`, as `ci-local`
    /// reads it; a quoted "false" is not the boolean.
    #[test]
    fn a_lane_is_required_unless_it_says_false() {
        let manifest = super::read_manifest(
            "[[lane]]\nid = \"a\"\n[[lane]]\nid = \"b\"\nrequired = false\n\
             [[lane]]\nid = \"c\"\nrequired = true\n[[lane]]\nid = \"d\"\nrequired = \"false\"\n",
        );
        assert_eq!((manifest.lanes.len(), manifest.required), (4, 3));
    }

    /// A lane table with a line nobody can read is a fault that names the line.
    #[test]
    fn a_line_that_is_not_toml_is_a_fault() {
        let manifest = super::read_manifest("[[lane]]\nid = \"a\"\nrequired false\n");
        assert_eq!(manifest.faults.len(), 1, "{:?}", manifest.faults);
        assert!(
            manifest
                .faults
                .iter()
                .all(|fault| fault.starts_with("scripts/gate-lanes.toml: line 3: ")),
            "{:?}",
            manifest.faults
        );
    }

    /// Only a dated nightly on a real calendar day passes; 2028-02-29 is a leap day.
    #[test]
    fn only_a_dated_nightly_on_a_real_day_is_a_channel() {
        let file = |channel: &str| format!("[toolchain]\nchannel = \"{channel}\"\n");
        for good in [
            "nightly-2026-12-14",
            "nightly-2028-02-29",
            "nightly-2000-02-29",
        ] {
            assert!(
                super::channel_faults(Some(&file(good))).is_empty(),
                "{good}"
            );
        }
        for bad in [
            "nightly",
            "stable",
            "nightly-2026-02-29",
            "nightly-1900-02-29",
            "nightly-2026-13-01",
            "nightly-2026-12-00",
            "nightly-2026-1-01",
            "nightly-+026-12-14",
            "1.100.1",
        ] {
            assert!(!super::channel_faults(Some(&file(bad))).is_empty(), "{bad}");
        }
        assert!(!super::channel_faults(None).is_empty());
        let pin = "nightly-2026-12-14";
        for good in [
            format!("[toolchain]\nchannel = \"{pin}\"\ncomponents = [\"clippy\", \"rustfmt\"]\n"),
            format!(
                "# pin\n[toolchain] # note\r\nchannel = \"{pin}\" # note\r\nprofile = \"minimal\""
            ),
        ] {
            assert_eq!(
                super::channel_faults(Some(&good)),
                Vec::<String>::new(),
                "{good:?}"
            );
        }
        for bad in [
            format!("\u{feff}[toolchain]\nchannel = \"{pin}\"\n"),
            format!("[ toolchain ]\nchannel = \"{pin}\"\n"),
            format!("[\"toolchain\"]\nchannel = \"{pin}\"\n"),
            format!("[toolchain]\n\"channel\" = \"{pin}\"\n"),
            format!("[toolchain]\nchannel=\"{pin}\"\n"),
            format!("[toolchain]\nchannel = '{pin}'\n"),
            String::from("[toolchain]\nchannel = \"nightly-2026-12-1\\u0034\"\n"),
            format!("[toolchain]\nchannel = \"{pin}\"\npath = \"/tmp\"\n"),
            format!("[toolchain]\nchannel = \"{pin}\"\n[toolchain]\nchannel = \"{pin}\"\n"),
            format!("[metadata]\nname = \"x\"\n[toolchain]\nchannel = \"{pin}\"\n"),
            format!("toolchain.channel = \"{pin}\"\n"),
            format!("[toolchain]\nchannel = \"{pin}\"\n[profile.ci]\nchannel = \"{pin}\"\n"),
            format!("[toolchain]\nchannel = \"{pin}\"\ncomponents = [\n  \"clippy\",\n]\n"),
            format!("[toolchain]\nchannel = \"\"\"{pin}\"\"\"\n"),
        ] {
            assert!(!super::channel_faults(Some(&bad)).is_empty(), "{bad:?}");
        }
        assert!(
            !super::channel_faults(Some(
                "[toolchain]\nchannel = \"nightly-2026-12-14\"\nchannel = \"stable\"\n"
            ))
            .is_empty()
        );
    }
}
