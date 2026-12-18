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

/// Reads `[toolchain] release` and every `[[lane]]` of the lane table.
pub(super) fn read_manifest(source: &str) -> Manifest {
    let tables = read_tables(source);
    let toolchain = tables
        .iter()
        .find(|table| !table.array && table.path == "toolchain");
    Manifest {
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
}
