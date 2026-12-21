//! The module paths and items the sources define, which the invariants lane
//! resolves every `enforced by:` reference against.
//!
//! Module nesting is derived from the crate layout, which is what Rust itself
//! does: `src/lib.rs` and `src/main.rs` are the crate root, `src/<name>.rs` is
//! the module `<name>` at the root, `src/<dir>/mod.rs` is the module `<dir>`, and
//! `src/<dir>/<name>.rs` is `<dir>::<name>`. The `src` directory is not itself a
//! module, so it is dropped, and the crate directory keeps its on-disk spelling
//! (`lgwks-std`) while a reference may write the Rust spelling (`lgwks_std::`);
//! the resolver compares the two through one normalisation.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use super::builtins::{relative, rust_files_under, tail};
use super::rust_code::{attributes, code_only, item_end};
use super::{GateError, read};

/// Module path -> the item names that module's own source defines.
pub(super) type Modules = BTreeMap<String, BTreeSet<String>>;

/// `line` without its `pub` or `pub(...)` visibility, when it has one.
fn without_visibility(line: &str) -> &str {
    let Some(after) = line.strip_prefix("pub") else {
        return line;
    };
    let after_scope = match after.strip_prefix('(') {
        Some(inside) => match inside.split_once(')') {
            Some((_, rest)) => rest,
            None => return line,
        },
        None => after,
    };
    let spaced = after_scope.trim_start();
    if spaced.len() == after_scope.len() {
        line
    } else {
        spaced
    }
}

/// The text after `keyword` and the whitespace that must follow it.
fn after_word<'line>(line: &'line str, keyword: &str) -> Option<&'line str> {
    let rest = line.strip_prefix(keyword)?;
    let spaced = rest.trim_start();
    if spaced.len() == rest.len() {
        None
    } else {
        Some(spaced)
    }
}

/// A lowercase identifier at the front of `text`, and what follows it.
fn identifier(text: &str) -> Option<(String, &str)> {
    let name: String = text
        .chars()
        .take_while(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || *ch == '_')
        .collect();
    if name.is_empty() {
        None
    } else {
        let rest = tail(text, name.len());
        Some((name, rest))
    }
}

/// A `mod name;` or `mod name {` declaration: the name, and whether it has a body.
fn module_declaration(line: &str) -> Option<(String, bool)> {
    let (name, rest) = identifier(after_word(without_visibility(line), "mod")?)?;
    let opener = rest.trim_start();
    if opener.starts_with('{') {
        Some((name, true))
    } else if opener.starts_with(';') {
        Some((name, false))
    } else {
        None
    }
}

/// The text after the optional `async`, `const` and `unsafe` qualifiers.
fn without_qualifiers(line: &str) -> &str {
    let mut rest = without_visibility(line);
    for qualifier in ["async", "const", "unsafe"] {
        if let Some(after) = after_word(rest, qualifier) {
            rest = after;
        }
    }
    rest
}

/// One line of code, read after the whole attributes before it.
struct CodeLine {
    /// The index of its first character.
    at: usize,
    /// The rest of the line, comments and literals blanked.
    text: String,
    /// The bodies of the attributes it carries, without white space.
    attributes: Vec<String>,
    /// Whether it, or an item it is written inside, never runs.
    disabled: bool,
}

/// Whether an attribute keeps its item from running as a test: `#[ignore]` skips
/// it, and `#[cfg(any())]` and `#[cfg(false)]` compile it out (#911 item 3).
fn disables_item(body: &str) -> bool {
    matches!(body, "ignore" | "cfg(any())" | "cfg(false)") || body.starts_with("ignore=")
}

/// A source as its code alone, and that code by line.
struct Code {
    /// The source with every comment and literal blanked.
    chars: Vec<char>,
    /// Its lines that hold more than attributes, in order.
    lines: Vec<CodeLine>,
}

impl Code {
    /// Reads `source`. An attribute is read to its closing bracket, however many
    /// lines its text wraps over, so an item is never read apart from it.
    fn read(source: &str) -> Self {
        let chars: Vec<char> = code_only(source).chars().collect();
        let mut outer = attributes(&chars)
            .into_iter()
            .filter(|attribute| !attribute.inner)
            .peekable();
        let mut lines = Vec::new();
        let mut pending: Vec<String> = Vec::new();
        let mut disabled_to = 0_usize;
        let mut index = 0_usize;
        while let Some(ch) = chars.get(index) {
            if ch.is_whitespace() {
                index = index.saturating_add(1);
                continue;
            }
            while outer.next_if(|attribute| attribute.start < index).is_some() {}
            if let Some(attribute) = outer.next_if(|attribute| attribute.start == index) {
                pending.push(
                    attribute
                        .body
                        .chars()
                        .filter(|inside| !inside.is_whitespace())
                        .collect(),
                );
                index = attribute.end;
                continue;
            }
            let line: Vec<char> = chars
                .iter()
                .skip(index)
                .take_while(|inside| **inside != '\n')
                .copied()
                .collect();
            let at = index;
            index = index.saturating_add(line.len());
            if pending.iter().any(|body| disables_item(body)) {
                disabled_to = disabled_to.max(item_end(&chars, at));
            }
            lines.push(CodeLine {
                at,
                text: line.into_iter().collect(),
                attributes: std::mem::take(&mut pending),
                disabled: at < disabled_to,
            });
        }
        Self { chars, lines }
    }
}

/// A `fn name` item: the name.
fn function_item(line: &str) -> Option<String> {
    identifier(after_word(without_qualifiers(line), "fn")?).map(|found| found.0)
}

/// A `fn name` or `mod name` item: the name.
fn inline_item(line: &str) -> Option<String> {
    let rest = without_qualifiers(line);
    let after = after_word(rest, "fn").or_else(|| after_word(rest, "mod"))?;
    identifier(after).map(|found| found.0)
}

/// A bench function: `fn name(` at the start of a line.
fn bench_function(line: &str) -> Option<String> {
    let (name, rest) = identifier(after_word(line, "fn")?)?;
    if rest.trim_start().starts_with('(') {
        Some(name)
    } else {
        None
    }
}

/// The items each inline `mod name { … }` of `code` defines, by nesting path.
fn inline_module_items(code: &Code) -> BTreeMap<Vec<String>, BTreeSet<String>> {
    let mut found: BTreeMap<Vec<String>, BTreeSet<String>> = BTreeMap::new();
    let mut stack: Vec<(String, i64)> = Vec::new();
    let mut depth = 0_i64;
    let mut lines = code.lines.iter().peekable();
    for (index, ch) in code.chars.iter().enumerate() {
        if let Some(line) = lines.next_if(|line| line.at == index) {
            let opened = match module_declaration(&line.text) {
                Some((name, true)) => {
                    stack.push((name, depth));
                    true
                }
                Some((_, false)) | None => false,
            };
            if !stack.is_empty() {
                let path = stack.iter().map(|entry| entry.0.clone()).collect();
                let items = found.entry(path).or_default();
                if !opened
                    && !line.disabled
                    && let Some(name) = inline_item(&line.text)
                {
                    items.insert(name);
                }
            }
        }
        if *ch == '{' {
            depth = depth.saturating_add(1);
        } else if *ch == '}' {
            depth = depth.saturating_sub(1);
            while stack.last().is_some_and(|entry| entry.1 == depth) {
                stack.pop();
            }
        }
    }
    found
}

/// The module path a source file defines, from its place under `crates/`.
fn module_prefix(root: &Path, path: &Path) -> Vec<String> {
    let crates = root.join("crates");
    let inner = if let Ok(stripped) = path.strip_prefix(&crates) {
        stripped
    } else {
        path
    };
    let mut parts: Vec<String> = inner
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .filter(|part| part != "src")
        .collect();
    let Some(last) = parts.pop() else {
        return parts;
    };
    if last == "lib.rs" || last == "main.rs" || last == "mod.rs" {
        return parts;
    }
    match last.strip_suffix(".rs") {
        Some(stem) => parts.push(stem.to_owned()),
        None => parts.push(last),
    }
    parts
}

/// Every function written under `#[kani::proof]` in the workspace's crates:
/// the harnesses a Kani lane can verify, whatever other attributes they carry.
pub(super) fn kani_harnesses(root: &Path) -> Result<BTreeSet<String>, GateError> {
    let mut found = BTreeSet::new();
    for path in rust_files_under(&root.join("crates"), &["target"])? {
        for line in Code::read(&read(&path)?).lines {
            if line.attributes.iter().any(|body| body == "kani::proof")
                && let Some(name) = function_item(&line.text)
            {
                found.insert(name);
            }
        }
    }
    Ok(found)
}

/// Maps every module path to the item names its own source defines.
///
/// An earlier version built one flat set of every `mod` and `fn` name and
/// resolved a qualified reference by its leaf, so a real function in the wrong
/// module certified as resolved. Keeping the module path is what makes a
/// misattributed enforcement claim falsifiable.
pub(super) fn collect_module_paths(root: &Path) -> Result<Modules, GateError> {
    let mut modules: Modules = BTreeMap::new();
    for path in rust_files_under(&root.join("crates"), &["target"])? {
        let prefix = module_prefix(root, &path);
        let code = Code::read(&read(&path)?);
        let module_path = prefix.join("::");
        let mut items = BTreeSet::new();
        let mut has_inline_tests = false;
        for line in &code.lines {
            if let Some((name, brace)) = module_declaration(&line.text) {
                has_inline_tests = has_inline_tests || (brace && name == "tests");
                items.insert(name);
            }
            if !line.disabled
                && let Some(name) = function_item(&line.text)
            {
                items.insert(name);
            }
        }
        modules
            .entry(module_path.clone())
            .or_default()
            .extend(items.iter().cloned());
        if has_inline_tests {
            let tests_path = if module_path.is_empty() {
                "tests".to_owned()
            } else {
                format!("{module_path}::tests")
            };
            modules.entry(tests_path).or_default().extend(items);
        }
        for (nested, inner) in inline_module_items(&code) {
            let mut full = prefix.clone();
            full.extend(nested);
            modules.entry(full.join("::")).or_default().extend(inner);
        }
    }
    // A bench rig's invariant names the runner function that enforces it, so the
    // bench's own definitions resolve too: unindexed, every such reference reads
    // as missing, and the only way to pass would be to stop checking the claim.
    for path in rust_files_under(&root.join("bench"), &["target", "runs"])? {
        let shown = relative(root, &path);
        let stem = if let Some(stripped) = shown.strip_suffix(".rs") {
            stripped
        } else {
            shown.as_str()
        };
        let items = modules.entry(stem.replace('/', "::")).or_default();
        let code = Code::read(&read(&path)?);
        items.extend(
            code.lines
                .iter()
                .filter_map(|line| bench_function(&line.text)),
        );
    }
    Ok(modules)
}

#[cfg(test)]
mod tests {
    use super::{
        Code, collect_module_paths, function_item, inline_module_items, module_declaration,
        module_prefix,
    };
    use crate::fixture::Fixture;
    use std::error::Error;
    use std::fs;
    use std::path::Path;

    /// The names `source`, as `crates/demo/src/lib.rs`, gives its module and
    /// its inline `mod tests` and `mod sims`.
    fn indexed(source: &str) -> Result<Vec<String>, Box<dyn Error>> {
        let fixture = Fixture::claim(&std::env::temp_dir(), "lgwks-modules-test")?;
        let lib = fixture.path().join("crates/demo/src");
        fs::create_dir_all(&lib)?;
        fs::write(lib.join("lib.rs"), source)?;
        let modules = collect_module_paths(fixture.path())?;
        Ok(["demo", "demo::tests", "demo::sims"]
            .iter()
            .filter_map(|path| modules.get(*path))
            .flatten()
            .cloned()
            .collect())
    }

    /// #911 item 3: the lane indexed any `fn` name, so ignoring the enforcing
    /// test or compiling it out kept an invariant green. Neither is indexed now,
    /// so a reference to it is refused as unresolved.
    #[test]
    fn an_ignored_or_compiled_out_test_is_not_indexed() -> Result<(), Box<dyn Error>> {
        let disabled = [
            "#[test]\n#[ignore = \"slow\"]\nfn guarded_case() {}\n",
            "#[ignore]\n#[test]\nfn guarded_case() {}\n",
            "#[cfg(any())]\n#[test]\nfn guarded_case() {}\n",
            "#[cfg(test)]\nmod tests {\n    #[test]\n    #[ignore]\n    fn guarded_case() {}\n}\n",
            "#[cfg(test)]\nmod tests {\n    #[cfg( any() )]\n    // compiled out\n    #[test]\n    fn guarded_case() {}\n}\n",
            "mod sims {\n    #[test]\n    #[ignore = \"slow: \\\n        needs a box\"]\n    fn guarded_case() {}\n}\n",
            "mod sims {\n    #[cfg(\n        any()\n    )]\n    #[test]\n    fn guarded_case() {}\n}\n",
            "mod sims {\n    # [ignore] #[test] fn guarded_case() {}\n}\n",
            "#[cfg(false)]\n#[test]\nfn guarded_case() {}\n",
            "#[cfg(any())]\nmod sims {\n    fn other_case() {}\n    #[test]\n    fn guarded_case() {}\n}\n",
            "const TEXT: &str = \"\nfn guarded_case() {}\n\";\n",
            "/*\nfn guarded_case() {}\n*/\n",
        ];
        for source in disabled {
            let names = indexed(source)?;
            assert!(
                !names.contains(&"guarded_case".to_owned()),
                "{source}: {names:?}"
            );
        }
        let enabled = [
            "#[test]\nfn guarded_case() {}\n",
            "#[cfg(test)]\nmod tests {\n    #[test]\n    fn guarded_case() {}\n}\n",
            "#[ignore]\nfn other_case() {}\n\n#[test]\nfn guarded_case() {}\n",
            "#[cfg(any())]\nmod tests {\n    fn other_case() {}\n}\nmod sims {\n    fn guarded_case() {}\n}\n",
            "\u{feff}fn guarded_case() {}\n",
            "mod sims {\n    #[doc = \"a \\\n        note\"]\n    #[test] fn guarded_case() {}\n}\n",
        ];
        for source in enabled {
            let names = indexed(source)?;
            assert!(
                names.contains(&"guarded_case".to_owned()),
                "{source}: {names:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn items_are_found_with_their_visibility_and_qualifiers() {
        assert_eq!(
            function_item("pub(crate) async fn load_it(x: u8)"),
            Some("load_it".to_owned()),
            "scoped and async"
        );
        assert_eq!(
            function_item("const unsafe fn zero()"),
            Some("zero".to_owned()),
            "const unsafe"
        );
        assert_eq!(
            function_item("fn Upper()"),
            None,
            "uppercase names are not collected"
        );
        assert_eq!(
            module_declaration("pub mod wire;"),
            Some(("wire".to_owned(), false)),
            "a file module"
        );
        assert_eq!(
            module_declaration("mod tests {"),
            Some(("tests".to_owned(), true)),
            "an inline module"
        );
        assert_eq!(module_declaration("modest;"), None, "a longer word");
    }

    #[test]
    fn a_nested_inline_module_holds_exactly_the_items_written_inside_its_braces() {
        let found = inline_module_items(&Code::read(
            "mod outer {\n    const BRACE: &str = \"}\";\n    // a stray } in a comment\n    fn helper() -> char { '}' }\n    #[cfg(test)]\n    mod tests {\n        fn inner_case<'a>(text: &'a str) -> &'a str { text }\n    }\n}\nfn outside() {}\n",
        ));
        let outer = found.get(&vec!["outer".to_owned()]);
        let inner = found.get(&vec!["outer".to_owned(), "tests".to_owned()]);
        assert_eq!(
            outer.map(|items| items.iter().cloned().collect::<Vec<_>>()),
            Some(vec!["helper".to_owned()]),
            "outer"
        );
        assert_eq!(
            inner.map(|items| items.iter().cloned().collect::<Vec<_>>()),
            Some(vec!["inner_case".to_owned()]),
            "inner"
        );
    }

    #[test]
    fn a_brace_in_a_literal_or_a_comment_does_not_close_its_module() {
        for hidden in [
            "r#\"\"}\"#",
            "br#\"\"}\"#",
            "cr#\"\"}\"#",
            "c\"\\\"}\"",
            "/* /* } */ } */ 1",
        ] {
            let source =
                format!("mod holder {{\n    const TEXT: X = {hidden};\n    fn after() {{}}\n}}\n");
            assert_eq!(
                inline_module_items(&Code::read(&source))
                    .get(&vec!["holder".to_owned()])
                    .map(|items| items.contains("after")),
                Some(true),
                "the module is still open after {hidden}"
            );
        }
    }

    #[test]
    fn a_source_path_becomes_its_module_path() {
        let root = Path::new("/repo");
        assert_eq!(
            module_prefix(root, Path::new("/repo/crates/lgwks-std/src/hex.rs")),
            vec!["lgwks-std", "hex"],
            "a module file"
        );
        assert_eq!(
            module_prefix(root, Path::new("/repo/crates/lgwks-std/src/lib.rs")),
            vec!["lgwks-std"],
            "the crate root"
        );
        assert_eq!(
            module_prefix(root, Path::new("/repo/crates/lgwks-std/src/fs/mod.rs")),
            vec!["lgwks-std", "fs"],
            "a directory module"
        );
    }
}
