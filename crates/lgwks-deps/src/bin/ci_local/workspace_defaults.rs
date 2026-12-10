//! The `contract-drift` rule that keeps every member manifest readable by the
//! declared MSRV: cargo 1.98 refuses a member's `default-features = false` on
//! a `workspace = true` dependency whose `[workspace.dependencies]` entry
//! leaves default features on (#1249). Nightly cargo accepts it, so no build
//! sees it; this rule reads the manifests instead.

use super::builtins::{crate_directories, relative};
use super::toml_subset::{Value, read_tables};
use super::{Context, GateError, read};

/// Whether an inline TOML table `{ ... }` sets `key = expected` at top level.
fn inline_table_has(raw: &str, key: &str, expected: &str) -> bool {
    let trimmed = raw.trim();
    let Some(inner) = trimmed
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))
    else {
        return false;
    };
    let mut depth = 0_usize;
    let mut quote: Option<char> = None;
    let mut start = 0_usize;
    let mut parts = Vec::new();
    for (index, ch) in inner.char_indices() {
        match quote {
            Some(open) if ch == open => quote = None,
            Some(_) => {}
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch == '[' || ch == '{' => depth = depth.saturating_add(1),
            None if ch == ']' || ch == '}' => depth = depth.saturating_sub(1),
            None if ch == ',' && depth == 0 => {
                if let Some(part) = inner.get(start..index) {
                    parts.push(part);
                }
                start = index.saturating_add(1);
            }
            None => {}
        }
    }
    if let Some(last) = inner.get(start..) {
        parts.push(last);
    }
    parts.into_iter().any(|part| {
        part.split_once('=').is_some_and(|(lhs, rhs)| {
            lhs.trim().trim_matches(['"', '\'']) == key && rhs.trim() == expected
        })
    })
}

/// Whether an inline table turns default features off, in either spelling.
fn disables_defaults(raw: &str) -> bool {
    inline_table_has(raw, "default-features", "false")
        || inline_table_has(raw, "default_features", "false")
}

/// Whether a TOML table header names a Cargo dependency table.
fn is_dependency_table(path: &str) -> bool {
    matches!(
        path,
        "dependencies" | "dev-dependencies" | "build-dependencies"
    ) || (path.starts_with("target.")
        && (path.ends_with(".dependencies")
            || path.ends_with(".dev-dependencies")
            || path.ends_with(".build-dependencies")))
}

/// Every workspace-inherited dependency in `members` that sets
/// `default-features = false` while root `[workspace.dependencies]` leaves
/// default features on, one refusal line each.
fn overrides(root_manifest: &str, members: &[(&str, &str)]) -> Vec<String> {
    let mut defaults_on = std::collections::BTreeSet::new();
    for table in read_tables(root_manifest) {
        if table.path != "workspace.dependencies" {
            continue;
        }
        for entry in table.entries {
            let off = match entry.value {
                Value::Raw(ref raw) => disables_defaults(raw),
                Value::Text(_) | Value::List(_) => false,
            };
            if !off {
                defaults_on.insert(entry.key);
            }
        }
    }
    let mut violations = Vec::new();
    for &(manifest_path, manifest_text) in members {
        for table in read_tables(manifest_text) {
            if !is_dependency_table(&table.path) {
                continue;
            }
            for entry in table.entries {
                let Value::Raw(ref raw) = entry.value else {
                    continue;
                };
                if inline_table_has(raw, "workspace", "true")
                    && disables_defaults(raw)
                    && defaults_on.contains(&entry.key)
                {
                    violations.push(format!(
                        "{manifest_path} [{}] `{}`: `default-features = false` cannot override \
                         `[workspace.dependencies]` (MSRV 1.98, #1249); set `default-features = false` \
                         in the root Cargo.toml",
                        table.path, entry.key
                    ));
                }
            }
        }
    }
    violations
}

/// Reads the root and member manifests under `context.root` and returns every
/// MSRV-breaking `default-features = false` override.
pub(super) fn check(context: &Context<'_>) -> Result<Vec<String>, GateError> {
    let root_manifest = read(&context.root.join("Cargo.toml"))?;
    let mut member_manifests = Vec::new();
    for directory in crate_directories(context.root) {
        let manifest_path = directory.join("Cargo.toml");
        if manifest_path.is_file() {
            member_manifests.push((
                relative(context.root, &manifest_path),
                read(&manifest_path)?,
            ));
        }
    }
    let member_refs: Vec<(&str, &str)> = member_manifests
        .iter()
        .map(|entry| (entry.0.as_str(), entry.1.as_str()))
        .collect();
    Ok(overrides(&root_manifest, &member_refs))
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::overrides;

    /// Requirement (#1249): a member overriding `default-features = false` on a
    /// `workspace = true` dependency whose root entry leaves default features
    /// on is refused, and the repaired root passes. The committed tree passes
    /// `contract_drift` whole.
    #[test]
    fn workspace_default_features_override_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let drifted_root = "[workspace.dependencies]\n\
            lgwks_ast = { version = \"6.2.0\", path = \"crates/lgwks-ast\" }\n\
            lgwks_bot = { version = \"11.0.1\", path = \"crates/lgwks-bot\", default-features = false }\n";
        let member = "[dependencies]\n\
            lgwks_ast = { workspace = true, optional = true, default-features = false }\n\
            lgwks_bot = { workspace = true, default-features = false }\n";
        let drifted = overrides(drifted_root, &[("crates/lgwks-bot/Cargo.toml", member)]);
        assert_eq!(
            drifted.len(),
            1,
            "only the default-on workspace dep overridden with default-features = false is refused: {drifted:?}"
        );
        assert!(
            drifted
                .first()
                .is_some_and(|line| line.contains("lgwks_ast")
                    && line.contains("crates/lgwks-bot/Cargo.toml")),
            "the refusal names both the member manifest and the dependency: {drifted:?}"
        );

        let fixed_root = "[workspace.dependencies]\n\
            lgwks_ast = { version = \"6.2.0\", path = \"crates/lgwks-ast\", default-features = false }\n\
            lgwks_bot = { version = \"11.0.1\", path = \"crates/lgwks-bot\", default-features = false }\n";
        assert!(
            overrides(fixed_root, &[("crates/lgwks-bot/Cargo.toml", member)]).is_empty(),
            "once root declares default-features = false, members may inherit cleanly"
        );

        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let env = std::collections::BTreeMap::new();
        let children = super::super::children::Children::new(false);
        let context = super::Context {
            root: &root,
            env: &env,
            children: &children,
            out: None,
        };
        let verdict = super::super::builtins::contract_drift(&context)?;
        assert_eq!(
            verdict.code, 0,
            "the committed workspace passes contract_drift: {}",
            verdict.detail
        );
        Ok(())
    }

    /// Seeded simulation (#1249): across drawn workspace and member tables, the
    /// rule refuses every and only `(root default-on, member workspace = true
    /// + default-features = false)` pair, replaying identically per seed.
    #[test]
    fn sim_workspace_default_features_override_matches_the_model()
    -> Result<(), Box<dyn std::error::Error>> {
        let names = ["alpha", "beta", "gamma", "delta"];
        let tables = [
            "dependencies",
            "dev-dependencies",
            "target.'cfg(unix)'.dependencies",
        ];
        for seed in 0..256_u64 {
            let mut stream = lgwks_std::seeded::Seeded::from_seed(seed);
            for _ in 0..32 {
                let mut root_lines = String::from("[workspace.dependencies]\n");
                let mut root_defaults_on = [false; 4];
                for (index, name) in names.iter().enumerate() {
                    let defaults_off = stream.below(2)? == 0;
                    if let Some(slot) = root_defaults_on.get_mut(index) {
                        *slot = !defaults_off;
                    }
                    let line = if defaults_off {
                        "{ version = \"1.0\", default-features = false }"
                    } else {
                        "{ version = \"1.0\" }"
                    };
                    writeln!(root_lines, "{name} = {line}")?;
                }
                let mut member_lines = String::new();
                let mut expected_count = 0_usize;
                for table in tables {
                    writeln!(member_lines, "[{table}]")?;
                    for (index, name) in names.iter().enumerate() {
                        let (line, refused) = match stream.below(5)? {
                            0 => ("{ workspace = true, default-features = false }", true),
                            1 => ("{ workspace = true, default_features = false }", true),
                            2 => ("{ workspace = true, features = [\"a\"] }", false),
                            3 => ("{ version = \"1.0\", default-features = false }", false),
                            _ => continue,
                        };
                        writeln!(member_lines, "{name} = {line}")?;
                        if refused && root_defaults_on.get(index).is_some_and(|on| *on) {
                            expected_count = expected_count.saturating_add(1);
                        }
                    }
                }
                let found = overrides(&root_lines, &[("crates/sim/Cargo.toml", &member_lines)]);
                assert_eq!(
                    found.len(),
                    expected_count,
                    "seed {seed}: mismatch for root={root_lines:?} member={member_lines:?}: {found:?}"
                );
            }
        }
        Ok(())
    }
}
