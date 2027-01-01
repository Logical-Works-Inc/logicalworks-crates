//! The `toolchain-latest` lane (ADR 0125): every member declares a
//! `rust-version` at or above the release toolchain of the lane table, so a
//! pin cannot drift below the newest stable by hand again.

use std::path::Path;

use super::builtins::{pass, refuse};
use super::toml_subset::{Table, list, raw, read_tables, text};
use super::{Context, GateError, Verdict, read, tables_of, understood};

/// The lane table, relative to the repository root.
const LANE_TABLE: &str = "scripts/gate-lanes.toml";

/// The numeric parts of a version such as `1.100.1`, or `None` when a part is
/// not a number.
pub(super) fn parts(version: &str) -> Option<Vec<u64>> {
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
pub(super) fn is_below(declared: &[u64], release: &[u64]) -> bool {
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
fn declared(root_tables: &[Table], tables: &[Table]) -> Option<String> {
    let package = table(tables, "package")?;
    if let Some(version) = text(package, "rust-version") {
        return Some(version.to_owned());
    }
    let inherited = raw(package, "rust-version.workspace") == Some("true")
        || table(tables, "package.rust-version").and_then(|found| raw(found, "workspace"))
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
fn stale(
    release: &str,
    root_tables: &[Table],
    members: &[(&str, &str)],
) -> Result<Vec<String>, GateError> {
    let Some(floor) = parts(release) else {
        return Ok(vec![format!(
            "{LANE_TABLE}: release toolchain {release:?} is not a version"
        )]);
    };
    let mut found = Vec::new();
    for &(path, manifest) in members {
        match declared(root_tables, &understood(path, read_tables(manifest))?) {
            None => found.push(format!("{path}: declares no rust-version; ADR 0125 requires {release}")),
            Some(version) => match parts(&version) {
                Some(numbers) if !is_below(&numbers, &floor) => {}
                Some(_) | None => found.push(format!(
                    "{path}: rust-version {version} is below the release toolchain {release} (ADR 0125)"
                )),
            },
        }
    }
    Ok(found)
}

/// The release toolchain the lane table at `root` names.
pub(super) fn release_of(root: &Path) -> Result<Option<String>, GateError> {
    let lane_tables = tables_of(&root.join(LANE_TABLE))?;
    Ok(table(&lane_tables, "toolchain")
        .and_then(|found| text(found, "release"))
        .map(str::to_owned))
}

/// Runs the lane: reads the release toolchain and the manifest of every entry
/// of the root's `[workspace] members`, wherever it lives.
pub(super) fn toolchain_latest(context: &Context<'_>) -> Result<Verdict, GateError> {
    let Some(release) = release_of(context.root)? else {
        return Ok(refuse(format!("{LANE_TABLE} names no [toolchain] release")));
    };
    let root_tables = tables_of(&context.root.join("Cargo.toml"))?;
    let Some(listed) = table(&root_tables, "workspace").and_then(|found| list(found, "members"))
    else {
        return Ok(refuse("Cargo.toml lists no [workspace] members".to_owned()));
    };
    let mut manifests = Vec::new();
    for member in listed {
        let path = context.root.join(member).join("Cargo.toml");
        manifests.push((format!("{member}/Cargo.toml"), read(&path)?));
    }
    let members: Vec<(&str, &str)> = manifests
        .iter()
        .map(|entry| (entry.0.as_str(), entry.1.as_str()))
        .collect();
    let found = stale(&release, &root_tables, &members)?;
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
    use super::GateError;
    use crate::fixture::Fixture;
    use crate::toml_subset::read_tables;

    const ROOT: &str = "[workspace]\nmembers = [\"crates/a\"]\n\n[workspace.package]\nrust-version = \"1.100.1\"\n";

    /// [`super::stale`] over a root manifest's text.
    fn stale(
        release: &str,
        root: &str,
        members: &[(&str, &str)],
    ) -> Result<Vec<String>, GateError> {
        super::stale(
            release,
            &crate::understood("root", read_tables(root))?,
            members,
        )
    }

    /// ADR 0125 point 3: a member below the release toolchain refuses the lane,
    /// and the refusal names the member, its pin and the floor.
    #[test]
    fn a_member_below_the_release_toolchain_is_refused() -> Result<(), GateError> {
        let member = "[package]\nname = \"a\"\nrust-version = \"1.98\"\n";
        let found = stale("1.100.1", ROOT, &[("crates/a/Cargo.toml", member)])?;
        assert_eq!(found.len(), 1, "{found:?}");
        let line = found.first().map(String::as_str);
        assert!(
            line.is_some_and(|text| text.contains("crates/a/Cargo.toml")
                && text.contains("1.98")
                && text.contains("1.100.1")),
            "{found:?}"
        );
        let patch_below = "[package]\nname = \"a\"\nrust-version = \"1.100.0\"\n";
        assert_eq!(stale("1.100.1", ROOT, &[("m", patch_below)])?.len(), 1);
        Ok(())
    }

    /// ADR 0125 point 1: every member declares a version; none means refused.
    #[test]
    fn a_member_with_no_rust_version_is_refused() -> Result<(), GateError> {
        let member = "[package]\nname = \"a\"\nversion = \"1.0.0\"\n";
        let found = stale("1.100.1", ROOT, &[("crates/a/Cargo.toml", member)])?;
        assert!(
            found
                .first()
                .is_some_and(|line| line.contains("declares no rust-version")),
            "{found:?}"
        );
        Ok(())
    }

    /// `rust-version.workspace = true` reads `[workspace.package]`, in both
    /// the dotted and the table spelling.
    #[test]
    fn a_workspace_inherited_rust_version_is_read_from_the_root() -> Result<(), GateError> {
        let dotted = "[package]\nname = \"a\"\nrust-version.workspace = true\n";
        let tabled = "[package]\nname = \"b\"\n\n[package.rust-version]\nworkspace = true\n";
        assert!(stale("1.100.1", ROOT, &[("a", dotted), ("b", tabled)])?.is_empty());
        let old_root = "[workspace.package]\nrust-version = \"1.99\"\n";
        assert_eq!(
            stale("1.100.1", old_root, &[("a", dotted), ("b", tabled)])?.len(),
            2
        );
        Ok(())
    }

    /// A pin at or above the floor passes, a shorter `1.101` included.
    #[test]
    fn members_at_the_release_toolchain_pass() -> Result<(), GateError> {
        let equal = "[package]\nname = \"a\"\nrust-version = \"1.100.1\"\n";
        let newer = "[package]\nname = \"b\"\nrust-version = \"1.101\"\n";
        assert!(stale("1.100.1", ROOT, &[("a", equal), ("b", newer)])?.is_empty());
        let garbage = "[package]\nname = \"c\"\nrust-version = \"one\"\n";
        assert_eq!(stale("1.100.1", ROOT, &[("c", garbage)])?.len(), 1);
        Ok(())
    }

    /// A release that is not a version refuses, rather than admitting every
    /// member against no floor.
    #[test]
    fn a_release_that_is_not_a_version_refuses_every_member() -> Result<(), GateError> {
        let member = "[package]\nname = \"a\"\nrust-version = \"1.100.1\"\n";
        let found = stale("one", ROOT, &[("crates/a/Cargo.toml", member)])?;
        assert!(
            found
                .first()
                .is_some_and(|line| line.contains("is not a version")),
            "{found:?}"
        );
        Ok(())
    }

    type Outcome = Result<(), Box<dyn std::error::Error>>;

    /// A claimed root holding `lanes` as the lane table, `root` as Cargo.toml
    /// and each `(member, manifest)` pair.
    fn workspace(lanes: &str, root: &str, members: &[(&str, &str)]) -> std::io::Result<Fixture> {
        let fixture = Fixture::claim(&std::env::temp_dir(), "toolchain-latest")?;
        std::fs::create_dir_all(fixture.path().join("scripts"))?;
        std::fs::write(fixture.path().join(super::LANE_TABLE), lanes)?;
        std::fs::write(fixture.path().join("Cargo.toml"), root)?;
        for &(member, manifest) in members {
            std::fs::create_dir_all(fixture.path().join(member))?;
            std::fs::write(fixture.path().join(member).join("Cargo.toml"), manifest)?;
        }
        Ok(fixture)
    }

    /// Runs the lane through the dispatch the gate uses, on `root`.
    fn run(root: &std::path::Path) -> Result<super::Verdict, super::GateError> {
        let env = std::collections::BTreeMap::new();
        let children = crate::children::Children::new(false);
        let context = super::Context {
            root,
            env: &env,
            children: &children,
            out: None,
        };
        crate::lanes::run_builtin("toolchain-latest", &context)
    }

    const LANES: &str = "[toolchain]\nrust = \"nightly-2026-11-12\"\nrelease = \"1.100.1\"\n";

    /// "Every member" means the `[workspace] members` list, so a member outside
    /// `crates/` is read and a stale pin there refuses the lane by its path.
    #[test]
    fn the_lane_reads_members_outside_crates_and_refuses_a_stale_one() -> Outcome {
        let root = "[workspace]\nmembers = [\n    \"crates/a\",\n    \"tools/b\",\n]\n";
        let fresh = "[package]\nname = \"a\"\nrust-version = \"1.100.1\"\n";
        let stale_pin = "[package]\nname = \"b\"\nrust-version = \"1.98\"\n";
        let fixture = workspace(LANES, root, &[("crates/a", fresh), ("tools/b", stale_pin)])?;
        let verdict = run(fixture.path())?;
        assert_ne!(verdict.code, 0, "{}", verdict.detail);
        assert!(
            verdict.detail.contains("tools/b/Cargo.toml"),
            "{}",
            verdict.detail
        );
        let fixed = workspace(LANES, root, &[("crates/a", fresh), ("tools/b", fresh)])?;
        let verdict = run(fixed.path())?;
        assert_eq!(verdict.code, 0, "{}", verdict.detail);
        assert!(verdict.detail.contains("2 members"), "{}", verdict.detail);
        Ok(())
    }

    /// A lane table with no `[toolchain] release` has no floor: refused.
    #[test]
    fn a_lane_table_with_no_release_is_refused() -> Outcome {
        let root = "[workspace]\nmembers = [\"crates/a\"]\n";
        let fresh = "[package]\nname = \"a\"\nrust-version = \"1.100.1\"\n";
        let lanes = "[toolchain]\nrust = \"nightly-2026-11-12\"\n";
        let fixture = workspace(lanes, root, &[("crates/a", fresh)])?;
        let verdict = run(fixture.path())?;
        assert_ne!(verdict.code, 0, "{}", verdict.detail);
        assert!(
            verdict.detail.contains("no [toolchain] release"),
            "{}",
            verdict.detail
        );
        Ok(())
    }

    /// A root whose `[workspace]` lists no members is refused, never passed as
    /// "0 members".
    #[test]
    fn a_root_with_no_members_list_is_refused() -> Outcome {
        let fixture = workspace(LANES, "[workspace]\nresolver = \"3\"\n", &[])?;
        let verdict = run(fixture.path())?;
        assert_ne!(verdict.code, 0, "{}", verdict.detail);
        assert!(
            verdict.detail.contains("lists no [workspace] members"),
            "{}",
            verdict.detail
        );
        Ok(())
    }

    /// The committed workspace holds the floor.
    #[test]
    fn the_committed_workspace_passes_the_lane() -> Outcome {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let verdict = run(&root)?;
        assert_eq!(verdict.code, 0, "{}", verdict.detail);
        Ok(())
    }
}
