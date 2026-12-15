//! The `toolchain-latest` lane (ADR 0125): every member declares a
//! `rust-version` at or above the release toolchain of the lane table, so a
//! pin cannot drift below the newest stable by hand again.

use super::builtins::{crate_directories, pass, refuse, relative};
use super::toml_subset::{Table, raw, read_tables, text};
use super::{Context, GateError, Verdict, read};

/// The lane table, relative to the repository root.
const LANE_TABLE: &str = "scripts/gate-lanes.toml";

/// The numeric parts of a version such as `1.100.1`, or `None` when a part is
/// not a number.
fn parts(version: &str) -> Option<Vec<u64>> {
    let mut found = Vec::new();
    for part in version.split('.') {
        match part.parse::<u64>() {
            Ok(number) => found.push(number),
            Err(error) => {
                lgwks_std::trace::debug!(%error, version, "a version part is not a number");
                return None;
            }
        }
    }
    Some(found)
}

/// Whether `declared` is below `release`, reading a missing part as zero.
fn is_below(declared: &[u64], release: &[u64]) -> bool {
    let width = declared.len().max(release.len());
    let pad = |list: &[u64]| {
        let mut padded = list.to_vec();
        padded.resize(width, 0);
        padded
    };
    pad(declared) < pad(release)
}

/// The first table at `path` of a parsed manifest.
fn table<'all>(tables: &'all [Table], path: &str) -> Option<&'all Table> {
    tables.iter().find(|found| found.path == path)
}

/// The `rust-version` a member declares, resolving `rust-version.workspace =
/// true` against the root's `[workspace.package]`.
fn declared(root_tables: &[Table], member: &str) -> Option<String> {
    let tables = read_tables(member);
    let package = table(&tables, "package")?;
    if let Some(version) = text(package, "rust-version") {
        return Some(version.to_owned());
    }
    let inherited = raw(package, "rust-version.workspace") == Some("true")
        || table(&tables, "package.rust-version").and_then(|found| raw(found, "workspace"))
            == Some("true");
    if !inherited {
        return None;
    }
    table(root_tables, "workspace.package")
        .and_then(|found| text(found, "rust-version"))
        .map(str::to_owned)
}

/// Every member whose `rust-version` is missing, unreadable or below
/// `release`, one line each.
fn stale(release: &str, root_manifest: &str, members: &[(&str, &str)]) -> Vec<String> {
    let Some(floor) = parts(release) else {
        return vec![format!(
            "{LANE_TABLE}: release toolchain {release:?} is not a version"
        )];
    };
    let root_tables = read_tables(root_manifest);
    let mut found = Vec::new();
    for &(path, manifest) in members {
        match declared(&root_tables, manifest) {
            None => found.push(format!("{path}: declares no rust-version; ADR 0125 requires {release}")),
            Some(version) => match parts(&version) {
                Some(numbers) if !is_below(&numbers, &floor) => {}
                Some(_) | None => found.push(format!(
                    "{path}: rust-version {version} is below the release toolchain {release} (ADR 0125)"
                )),
            },
        }
    }
    found
}

/// Runs the lane: reads the release toolchain and every member manifest under
/// `context.root`.
pub(super) fn toolchain_latest(context: &Context<'_>) -> Result<Verdict, GateError> {
    let lane_tables = read_tables(&read(&context.root.join(LANE_TABLE))?);
    let Some(release) = table(&lane_tables, "toolchain").and_then(|found| text(found, "release"))
    else {
        return Ok(refuse(format!("{LANE_TABLE} names no [toolchain] release")));
    };
    let root_manifest = read(&context.root.join("Cargo.toml"))?;
    let mut manifests = Vec::new();
    for directory in crate_directories(context.root) {
        let path = directory.join("Cargo.toml");
        if path.is_file() {
            manifests.push((relative(context.root, &path), read(&path)?));
        }
    }
    let members: Vec<(&str, &str)> = manifests
        .iter()
        .map(|entry| (entry.0.as_str(), entry.1.as_str()))
        .collect();
    let found = stale(release, &root_manifest, &members);
    if found.is_empty() {
        return Ok(pass(&format!(
            "{} members declare rust-version {release} or newer",
            members.len()
        )));
    }
    Ok(refuse(found.join("\n")))
}

#[cfg(test)]
mod tests {
    use super::stale;

    const ROOT: &str = "[workspace]\nmembers = [\"crates/a\"]\n\n[workspace.package]\nrust-version = \"1.100.1\"\n";

    /// ADR 0125 point 3: a member below the release toolchain refuses the lane,
    /// and the refusal names the member, its pin and the floor.
    #[test]
    fn a_member_below_the_release_toolchain_is_refused() {
        let member = "[package]\nname = \"a\"\nrust-version = \"1.98\"\n";
        let found = stale("1.100.1", ROOT, &[("crates/a/Cargo.toml", member)]);
        assert_eq!(found.len(), 1, "{found:?}");
        let line = found.first().map(String::as_str);
        assert!(
            line.is_some_and(|text| text.contains("crates/a/Cargo.toml")
                && text.contains("1.98")
                && text.contains("1.100.1")),
            "{found:?}"
        );
        let patch_below = "[package]\nname = \"a\"\nrust-version = \"1.100.0\"\n";
        assert_eq!(stale("1.100.1", ROOT, &[("m", patch_below)]).len(), 1);
    }

    /// ADR 0125 point 1: every member declares a version; none means refused.
    #[test]
    fn a_member_with_no_rust_version_is_refused() {
        let member = "[package]\nname = \"a\"\nversion = \"1.0.0\"\n";
        let found = stale("1.100.1", ROOT, &[("crates/a/Cargo.toml", member)]);
        assert!(
            found
                .first()
                .is_some_and(|line| line.contains("declares no rust-version")),
            "{found:?}"
        );
    }

    /// `rust-version.workspace = true` reads `[workspace.package]`, in both
    /// the dotted and the table spelling.
    #[test]
    fn a_workspace_inherited_rust_version_is_read_from_the_root() {
        let dotted = "[package]\nname = \"a\"\nrust-version.workspace = true\n";
        let tabled = "[package]\nname = \"b\"\n\n[package.rust-version]\nworkspace = true\n";
        assert!(stale("1.100.1", ROOT, &[("a", dotted), ("b", tabled)]).is_empty());
        let old_root = "[workspace.package]\nrust-version = \"1.99\"\n";
        assert_eq!(
            stale("1.100.1", old_root, &[("a", dotted), ("b", tabled)]).len(),
            2
        );
    }

    /// A pin at or above the floor passes, a shorter `1.101` included.
    #[test]
    fn members_at_the_release_toolchain_pass() {
        let equal = "[package]\nname = \"a\"\nrust-version = \"1.100.1\"\n";
        let newer = "[package]\nname = \"b\"\nrust-version = \"1.101\"\n";
        assert!(stale("1.100.1", ROOT, &[("a", equal), ("b", newer)]).is_empty());
        let garbage = "[package]\nname = \"c\"\nrust-version = \"one\"\n";
        assert_eq!(stale("1.100.1", ROOT, &[("c", garbage)]).len(), 1);
    }
}
