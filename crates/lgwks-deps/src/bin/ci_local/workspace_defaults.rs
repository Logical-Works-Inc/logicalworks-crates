//! The `contract-drift` rule that keeps every member manifest readable by the
//! declared MSRV: cargo 1.98 refuses a member's `default-features = false` on
//! a `workspace = true` dependency whose `[workspace.dependencies]` entry
//! leaves default features on (#1249). Nightly cargo accepts it, so no build
//! sees it; this rule reads the manifests instead.

use super::builtins::{crate_directories, is_file, relative};
use super::toml_subset::{Value, read_tables};
use super::{Context, GateError, read, understood};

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

/// One dependency as a manifest declares it, in either spelling.
struct Dependency {
    /// The dependency table it sits in, `dependencies` or `target.<cfg>.dependencies`.
    table: String,
    /// The dependency's key.
    name: String,
    /// Whether it says `workspace = true`.
    inherits: bool,
    /// Whether it says `default-features = false`, in either key spelling.
    defaults_off: bool,
}

/// A TOML key without its quotes.
fn bare(key: &str) -> &str {
    key.trim().trim_matches(['"', '\''])
}

/// Records one field of `dependency`, `<field> = <value>`, as a dotted table
/// `[<table>.<name>]` or a dotted key `<name>.<field>` spells it.
fn apply_field(dependency: &mut Dependency, field: &str, value: &Value) {
    let Value::Raw(ref raw) = *value else {
        return;
    };
    match (bare(field), raw.trim()) {
        ("workspace", "true") => dependency.inherits = true,
        ("default-features" | "default_features", "false") => dependency.defaults_off = true,
        _ => {}
    }
}

/// A dependency of `table` named `name` with nothing said yet.
fn unset(table: &str, name: &str) -> Dependency {
    Dependency {
        table: table.to_owned(),
        name: bare(name).to_owned(),
        inherits: false,
        defaults_off: false,
    }
}

/// Every dependency under a table `is_table` accepts, in the three spellings
/// cargo reads alike: an inline `name = { ... }` entry, dotted
/// `name.<field> = ...` keys, and a dotted `[<table>.<name>]` table.
fn dependency_entries(
    path: &str,
    manifest: &str,
    is_table: fn(&str) -> bool,
) -> Result<Vec<Dependency>, GateError> {
    let mut found = Vec::new();
    for table in understood(path, read_tables(manifest))? {
        if is_table(&table.path) {
            let mut dotted = std::collections::BTreeMap::<String, Dependency>::new();
            for entry in table.entries {
                if let Some((name, field)) = entry.key.split_once('.') {
                    let dependency = dotted
                        .entry(bare(name).to_owned())
                        .or_insert_with(|| unset(&table.path, name));
                    apply_field(dependency, field, &entry.value);
                    continue;
                }
                let mut dependency = unset(&table.path, &entry.key);
                if let Value::Raw(ref raw) = entry.value {
                    dependency.inherits = inline_table_has(raw, "workspace", "true");
                    dependency.defaults_off = disables_defaults(raw);
                }
                found.push(dependency);
            }
            found.extend(dotted.into_values());
        } else if let Some((parent, name)) = table.path.rsplit_once('.')
            && is_table(parent)
        {
            let mut dependency = unset(parent, name);
            for entry in &table.entries {
                apply_field(&mut dependency, &entry.key, &entry.value);
            }
            found.push(dependency);
        }
    }
    Ok(found)
}

/// Every workspace-inherited dependency in `members` that sets
/// `default-features = false` while root `[workspace.dependencies]` leaves
/// default features on, one refusal line each.
fn overrides(root_manifest: &str, members: &[(&str, &str)]) -> Result<Vec<String>, GateError> {
    let defaults_on: std::collections::BTreeSet<String> =
        dependency_entries("Cargo.toml", root_manifest, |path| {
            path == "workspace.dependencies"
        })?
        .into_iter()
        .filter(|dependency| !dependency.defaults_off)
        .map(|dependency| dependency.name)
        .collect();
    let mut violations = Vec::new();
    for &(manifest_path, manifest_text) in members {
        for dependency in dependency_entries(manifest_path, manifest_text, is_dependency_table)? {
            if dependency.inherits
                && dependency.defaults_off
                && defaults_on.contains(&dependency.name)
            {
                violations.push(format!(
                    "{manifest_path} [{}] `{}`: `default-features = false` cannot override \
                     `[workspace.dependencies]` (MSRV 1.98, #1249); set `default-features = false` \
                     in the root Cargo.toml",
                    dependency.table, dependency.name
                ));
            }
        }
    }
    Ok(violations)
}

/// Reads the root and member manifests under `context.root` and returns every
/// MSRV-breaking `default-features = false` override.
pub(super) fn check(context: &Context<'_>) -> Result<Vec<String>, GateError> {
    let root_manifest = read(&context.root.join("Cargo.toml"))?;
    let mut member_manifests = Vec::new();
    for directory in crate_directories(context.root)? {
        let manifest_path = directory.join("Cargo.toml");
        if is_file(&manifest_path)? {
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
    overrides(&root_manifest, &member_refs)
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::{GateError, dependency_entries, is_dependency_table, overrides};

    /// Requirement (#1249, second risk review of #1255): dotted keys inside a
    /// dependency table, `name.workspace = true`, are one dependency's fields,
    /// on both sides; only `workspace` and `default-features` mark it.
    #[test]
    fn a_dotted_key_is_one_field_of_its_dependency() -> Result<(), GateError> {
        let member = "[dependencies]\nalpha.workspace = true\nalpha.default-features = false\n\
            \"beta\".workspace = true\nbeta.optional = true\ngamma.optional = true\n\
            gamma.default_features = false\n";
        let found = dependency_entries("member", member, is_dependency_table)?;
        let read: Vec<(&str, bool, bool)> = found
            .iter()
            .map(|dependency| {
                (
                    dependency.name.as_str(),
                    dependency.inherits,
                    dependency.defaults_off,
                )
            })
            .collect();
        assert_eq!(
            read,
            [
                ("alpha", true, true),
                ("beta", true, false),
                ("gamma", false, true)
            ],
            "each name's dotted keys are one dependency"
        );
        let root = "[workspace.dependencies]\nalpha.version = \"1.0\"\ngamma.version = \"1.0\"\n";
        let refused = overrides(root, &[("crates/m/Cargo.toml", member)])?;
        assert_eq!(
            refused.len(),
            1,
            "only alpha inherits and turns defaults off: {refused:?}"
        );
        let fixed =
            "[workspace.dependencies]\nalpha.version = \"1.0\"\nalpha.default-features = false\n";
        assert!(
            overrides(fixed, &[("crates/m/Cargo.toml", member)])?.is_empty(),
            "a dotted root key with defaults off admits the member"
        );
        Ok(())
    }

    /// Requirement (#1249, risk review of #1255): cargo reads a dotted
    /// `[dependencies.<name>]` table as the same dependency as an inline
    /// entry, so the rule reads it as one entry too, on both sides: a dotted
    /// member override of a dotted default-on root entry is refused.
    #[test]
    fn a_dotted_dependency_table_is_read_as_one_entry() -> Result<(), GateError> {
        let member = "[dependencies.alpha]\nworkspace = true\ndefault-features = false\n\
            [target.'cfg(unix)'.dev-dependencies.\"beta\"]\nworkspace = true\n";
        let found = dependency_entries("member", member, is_dependency_table)?;
        assert_eq!(found.len(), 2, "each dotted table is one dependency");
        assert!(
            found.first().is_some_and(|alpha| alpha.name == "alpha"
                && alpha.table == "dependencies"
                && alpha.inherits
                && alpha.defaults_off),
            "the dotted keys are read as the entry's own"
        );
        assert!(
            found.get(1).is_some_and(|beta| beta.name == "beta"
                && beta.table == "target.'cfg(unix)'.dev-dependencies"
                && beta.inherits
                && !beta.defaults_off),
            "a quoted dotted name is the bare name"
        );
        let root = "[workspace.dependencies.alpha]\nversion = \"1.0\"\n";
        let refused = overrides(root, &[("crates/m/Cargo.toml", member)])?;
        assert_eq!(
            refused.len(),
            1,
            "the dotted override is refused: {refused:?}"
        );
        // A root entry spelled as a bare version string leaves defaults on, and
        // only the `workspace` key itself marks inheritance: `optional = true`
        // beside `default-features = false` is a member's own dependency.
        let wide_root = "[workspace.dependencies]\ngamma = \"1.0\"\ndelta = \"1.0\"\n\
            [workspace.dependencies.alpha]\nversion = \"1.0\"\n";
        let wide_member = format!(
            "[dev-dependencies]\ngamma = {{ workspace = true, default-features = false }}\n\
             {member}[dependencies.delta]\noptional = true\ndefault-features = false\n"
        );
        let wide = overrides(wide_root, &[("crates/m/Cargo.toml", &wide_member)])?;
        assert_eq!(
            wide.len(),
            2,
            "alpha and gamma are refused, delta is not inherited: {wide:?}"
        );
        let fixed = "[workspace.dependencies.alpha]\nversion = \"1.0\"\ndefault-features = false\n";
        assert!(
            overrides(fixed, &[("crates/m/Cargo.toml", member)])?.is_empty(),
            "a dotted root entry with defaults off admits the member"
        );
        Ok(())
    }

    /// Requirement (#1249): a member overriding `default-features = false` on a
    /// `workspace = true` dependency whose root entry leaves default features
    /// on is refused, and the repaired root passes. The committed tree passes
    /// `contract_drift` whole.
    #[test]
    fn workspace_default_features_override_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let drifted_root = "[workspace.dependencies]\n\
            lgwks_ast = { version = \"6.2.0\", path = \"crates/lgwks-ast\" }\n\
            lgwks_runtime = { version = \"11.0.1\", path = \"crates/lgwks-runtime\", default-features = false }\n";
        let member = "[dependencies]\n\
            lgwks_ast = { workspace = true, optional = true, default-features = false }\n\
            lgwks_runtime = { workspace = true, default-features = false }\n";
        let drifted = overrides(drifted_root, &[("crates/lgwks-runtime/Cargo.toml", member)])?;
        assert_eq!(
            drifted.len(),
            1,
            "only the default-on workspace dep overridden with default-features = false is refused: {drifted:?}"
        );
        assert!(
            drifted
                .first()
                .is_some_and(|line| line.contains("lgwks_ast")
                    && line.contains("crates/lgwks-runtime/Cargo.toml")),
            "the refusal names both the member manifest and the dependency: {drifted:?}"
        );

        let fixed_root = "[workspace.dependencies]\n\
            lgwks_ast = { version = \"6.2.0\", path = \"crates/lgwks-ast\", default-features = false }\n\
            lgwks_runtime = { version = \"11.0.1\", path = \"crates/lgwks-runtime\", default-features = false }\n";
        assert!(
            overrides(fixed_root, &[("crates/lgwks-runtime/Cargo.toml", member)])?.is_empty(),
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

    /// An inline `name = { ... }` entry.
    const INLINE: u8 = 0;
    /// A dotted `[<table>.<name>]` table.
    const TABLE: u8 = 1;
    /// Dotted `name.<field> = ...` keys inside the table.
    const KEYS: u8 = 2;

    /// The member spellings the sim draws: how the entry is spelled, its body,
    /// and whether the rule refuses it over a default-on root entry.
    const MEMBER_SPELLINGS: [(u8, &str, bool); 8] = [
        (
            INLINE,
            "{ workspace = true, default-features = false }",
            true,
        ),
        (
            INLINE,
            "{ workspace = true, default_features = false }",
            true,
        ),
        (INLINE, "{ workspace = true, features = [\"a\"] }", false),
        (
            INLINE,
            "{ version = \"1.0\", default-features = false }",
            false,
        ),
        (TABLE, "workspace = true\ndefault-features = false", true),
        (TABLE, "workspace = true\nfeatures = [\"a\"]", false),
        (KEYS, "workspace = true\ndefault_features = false", true),
        (KEYS, "optional = true\ndefault-features = false", false),
    ];

    /// Writes `body` under `name` in the drawn spelling: inline or dotted keys
    /// into `lines`, a dotted table into `dotted`.
    fn spell(
        kind: u8,
        (table, name, body): (&str, &str, &str),
        lines: &mut String,
        dotted: &mut String,
    ) -> std::fmt::Result {
        match kind {
            INLINE => writeln!(lines, "{name} = {body}"),
            TABLE => writeln!(dotted, "[{table}.{name}]\n{body}"),
            _ => body
                .lines()
                .try_for_each(|line| writeln!(lines, "{name}.{line}")),
        }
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
                // Each entry is drawn inline, as a dotted table or as dotted
                // keys, on both sides: cargo reads the three alike, so must the rule.
                let mut root_lines = String::from("[workspace.dependencies]\n");
                let mut root_dotted = String::new();
                let mut root_defaults_on = [false; 4];
                for (index, name) in names.iter().enumerate() {
                    let defaults_off = stream.below(2)? == 0;
                    if let Some(slot) = root_defaults_on.get_mut(index) {
                        *slot = !defaults_off;
                    }
                    let kind = u8::try_from(stream.below(3)?)?;
                    let body = match (kind, defaults_off) {
                        (INLINE, true) => "{ version = \"1.0\", default-features = false }",
                        (INLINE, false) => "{ version = \"1.0\" }",
                        (_, true) => "version = \"1.0\"\ndefault-features = false",
                        (_, false) => "version = \"1.0\"",
                    };
                    let place = ("workspace.dependencies", *name, body);
                    spell(kind, place, &mut root_lines, &mut root_dotted)?;
                }
                root_lines.push_str(&root_dotted);
                let mut member_lines = String::new();
                let mut member_dotted = String::new();
                let mut expected_count = 0_usize;
                for table in tables {
                    writeln!(member_lines, "[{table}]")?;
                    for (index, name) in names.iter().enumerate() {
                        let Some(&(kind, body, refused)) =
                            MEMBER_SPELLINGS.get(usize::try_from(stream.below(9)?)?)
                        else {
                            continue;
                        };
                        let place = (table, *name, body);
                        spell(kind, place, &mut member_lines, &mut member_dotted)?;
                        if refused && root_defaults_on.get(index).is_some_and(|on| *on) {
                            expected_count = expected_count.saturating_add(1);
                        }
                    }
                }
                member_lines.push_str(&member_dotted);
                let found = overrides(&root_lines, &[("crates/sim/Cargo.toml", &member_lines)])?;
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
