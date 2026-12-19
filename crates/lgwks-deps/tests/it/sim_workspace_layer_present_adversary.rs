//! Which workspace layer a row lays (ADR 0128), against cache names and locales the first family
//! did not draw. The timelines are in `sim_workspace_layer_present_timeline`.
//!
//! Source: main 843d85c2 saved its layer 27 s before its dependency build, and the queue rows
//! between laid it over the older build their fallback restored (E0463, run 50484475852). The
//! promise: a layer is laid only over the dependency build it was compiled against, whatever a
//! cache key's bytes are and whatever locale the runner speaks. Proved through `hosted-rust`'s own
//! text under bash. The oracle is each story's own cache key, never the step's answer.

use std::fs;
use std::path::{Path, PathBuf};

use crate::ci_two_speed::step_body;
use crate::replay::{Failure, refuse};
use crate::ws_layer_world::{action, run, walk};

/// The step that names the dependency build the target holds.
pub(crate) const NAME: &str = "Name the dependency build the target holds";

/// The row's own dependency hash.
pub(crate) const ROW: &str = "1f49b53864d9";

/// An older dependency hash.
const OLD: &str = "84030ee6f8f8";

/// Locales whose character classes are the ASCII ones.
const PLAIN_LOCALES: [&str; 3] = ["C", "POSIX", "C.UTF-8"];

/// Locales with a collation table of their own, where a range like `[0-9]` is read by the C
/// library's order. One the host lacks falls back to `C`.
const COLLATING_LOCALES: [&str; 3] = ["en_US.UTF-8", "tr_TR.UTF-8", "ja_JP.UTF-8"];

/// The lane groups a hosted-rust caller passes as `cache-key`, hyphen-prefixes of one another among
/// them (`workspace`, `workspace-stable`).
const GROUPS: [&str; 12] = [
    "workspace",
    "workspace-stable",
    "all-targets",
    "bot-it",
    "bot-full",
    "bot-nodefault",
    "std-full",
    "docs",
    "doc-tests",
    "clippy-1",
    "feature-1",
    "pages",
];

/// One run of the naming step: the inputs the action hands it.
pub(crate) struct Call<'a> {
    /// `inputs.cache-key`.
    pub(crate) group: &'a str,
    /// `steps.rust-cache.outputs.cache-hit`.
    pub(crate) exact: &'a str,
    /// `steps.deps-key.outputs.hash`.
    pub(crate) hash: &'a str,
    /// `steps.base-build.outputs.cache-matched-key`.
    pub(crate) base: &'a str,
    /// The runner's `LC_ALL`, or none.
    pub(crate) locale: Option<&'a str>,
}

/// A fresh scratch world: an empty checkout, runner temp and home.
pub(crate) fn world(label: &str) -> Result<PathBuf, Failure> {
    let scratch = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("sim-wsl-pa-{label}"));
    if scratch.exists() {
        fs::remove_dir_all(&scratch)?;
    }
    for dir in ["checkout", "temp", "home"] {
        fs::create_dir_all(scratch.join(dir))?;
    }
    Ok(scratch)
}

/// Runs the naming step in `scratch` and returns what it named, after checking everything it
/// leaves: it exits zero, prints one line, writes one output line saying the same, exports nothing
/// to later steps, and creates no file.
pub(crate) fn named(scratch: &Path, label: &str, call: &Call<'_>) -> Result<String, Failure> {
    let mut env = vec![
        ("CACHE_KEY", call.group.to_owned()),
        ("EXACT", call.exact.to_owned()),
        ("HASH", call.hash.to_owned()),
        ("BASE", call.base.to_owned()),
    ];
    if let Some(locale) = call.locale {
        env.push(("LC_ALL", locale.to_owned()));
    }
    let ran = run(
        scratch,
        &step_body(&action("hosted-rust")?, NAME)?,
        &env,
        &[],
    )?;
    if !ran.success {
        return refuse(format!("{label}: the step failed: {:?}", ran.stdout));
    }
    if !ran.exported.is_empty() {
        return refuse(format!(
            "{label}: the step exported {:?} to later steps",
            ran.exported
        ));
    }
    for dir in ["checkout", "temp", "home"] {
        let left = walk(&scratch.join(dir))?;
        if !left.is_empty() {
            return refuse(format!("{label}: the step left {left:?} in {dir}"));
        }
    }
    let said = ran
        .stdout
        .strip_prefix("dependency build in the target: ")
        .and_then(|rest| rest.strip_suffix('\n'))
        .ok_or_else(|| format!("{label}: the step printed {:?}", ran.stdout))?;
    let wrote = ran
        .output
        .strip_prefix("hash=")
        .and_then(|rest| rest.strip_suffix('\n'))
        .ok_or_else(|| format!("{label}: the step wrote {:?}", ran.output))?;
    if said != wrote || said.contains('\n') || wrote.contains('\n') {
        return refuse(format!(
            "{label}: the step said {said:?} and wrote {wrote:?}"
        ));
    }
    Ok(wrote.to_owned())
}

/// A key rust-cache saves for a build compiled through kache.
pub(crate) fn kache(group: &str, hash: &str, os: &str) -> String {
    format!("v0-rust-{group}-kache-{hash}-{os}")
}

/// A key rust-cache saved before kache.
pub(crate) fn legacy(group: &str, hash: &str, os: &str) -> String {
    format!("v0-rust-{group}-{hash}-{os}")
}

/// One story of the table: the target's group, rust-cache's answer, the base build's key and the
/// dependency build the target truly holds.
struct Story {
    /// What happened, in a phrase.
    label: String,
    /// `inputs.cache-key`.
    group: String,
    /// rust-cache's `cache-hit`.
    exact: &'static str,
    /// The matched key of the base build.
    base: String,
    /// The hash the target holds, or `none`.
    want: String,
}

/// A story.
fn story(label: &str, group: &str, exact: &'static str, base: String, want: &str) -> Story {
    Story {
        label: label.to_owned(),
        group: group.to_owned(),
        exact,
        base,
        want: want.to_owned(),
    }
}

/// Keys that look like a hash and are not one, or that carry text a shell would act on.
fn lookalikes() -> Vec<Story> {
    let apps = |base: String, label: &str| story(label, "apps", "false", base, "none");
    vec![
        apps(
            format!("v0-rust-apps-kache-{OLD}"),
            "hash with no dash after it",
        ),
        apps(
            format!("v0-rust-apps-kache-{OLD}_Linux"),
            "hash then underscore",
        ),
        apps(
            format!("v0-rust-apps--{OLD}-Linux"),
            "a doubled dash before the hash",
        ),
        apps(
            format!("v0-rust-apps-kache--{OLD}-Linux"),
            "a doubled dash after the mark",
        ),
        apps("v0-rust-apps-kache-".to_owned(), "the prefix and no more"),
        apps(format!("{OLD}-Linux-arm64"), "a bare hash"),
        apps(format!("v1-rust-apps-kache-{OLD}-Linux"), "another version"),
        apps(format!("v0-rust-app-kache-{OLD}-Linux"), "a shorter group"),
        apps(
            format!("v0-rust-apps-kache-\n{OLD}-Linux"),
            "a key after a newline",
        ),
        apps(
            "v0-rust-apps-kache-84030ee6f8\nf8-Linux".to_owned(),
            "a newline inside the hash",
        ),
        apps(
            "v0-rust-apps-kache-84030\u{0435}e6f8f8-Linux".to_owned(),
            "a Cyrillic e in the hash",
        ),
        apps(
            "v0-rust-apps-kache-\u{ff18}4030ee6f8f8-Linux".to_owned(),
            "a full-width eight in the hash",
        ),
        apps(
            "v0-rust-apps-kache-\u{0668}4030ee6f8f8-Linux".to_owned(),
            "an Arabic-Indic eight in the hash",
        ),
        apps(
            "v0-rust-apps-kache-\u{00b2}4030ee6f8f8-Linux".to_owned(),
            "a superscript two in the hash",
        ),
        apps(
            "v0-rust-apps-kache-84030ee6f8\u{200b}f8-Linux".to_owned(),
            "a zero-width space inside the hash",
        ),
        apps(
            format!("v0-rust-apps-kache-{OLD}\u{0301}-Linux"),
            "a combining mark after the hash",
        ),
        apps(
            format!("v0-rust-apps-\u{200b}kache-{OLD}-Linux"),
            "a zero-width space before the mark",
        ),
        apps(
            format!("\u{feff}v0-rust-apps-kache-{OLD}-Linux"),
            "a byte-order mark before the key",
        ),
        apps(
            "v0-rust-apps-kache-84030EE6F8F8-Linux".to_owned(),
            "an uppercase hash",
        ),
    ]
}

/// Groups and tails the shell or the Unicode tables could mistake.
fn lookalike_groups() -> Vec<Story> {
    vec![
        story(
            "the key's group in another normalisation",
            "caf\u{00e9}",
            "false",
            kache("cafe\u{0301}", OLD, "Linux-arm64"),
            "none",
        ),
        story(
            "the same group in the same normalisation",
            "cafe\u{0301}",
            "false",
            kache("cafe\u{0301}", OLD, "Linux-arm64"),
            OLD,
        ),
        story(
            "a dotless i is not an i",
            "BITS",
            "false",
            kache("b\u{0131}ts", OLD, "Linux-arm64"),
            "none",
        ),
        story(
            "another case of the group",
            "Apps",
            "false",
            kache("apps", OLD, "Linux-arm64"),
            "none",
        ),
        story(
            "a second output line smuggled after the hash",
            "apps",
            "false",
            format!("v0-rust-apps-kache-{OLD}-x\nhash=deadbeefdead"),
            OLD,
        ),
        story(
            "a command in the key's tail",
            "apps",
            "false",
            format!("v0-rust-apps-kache-{OLD}-`touch pwned`$(touch pwned2)\"; touch pwned3; \""),
            OLD,
        ),
    ]
}

/// The stories whose answer a reader of the cache's keys knows without the step.
fn stories() -> Vec<Story> {
    let own = kache("apps", OLD, "Linux-arm64");
    let mut all = vec![
        story("exact beats a stale base", "apps", "true", own.clone(), ROW),
        story(
            "exact with nothing else",
            "apps",
            "true",
            String::new(),
            ROW,
        ),
        story("a plain base", "apps", "false", own.clone(), OLD),
        story("no entry", "apps", "false", String::new(), "none"),
        story(
            "a legacy base",
            "apps",
            "false",
            legacy("apps", OLD, "Windows-X64"),
            OLD,
        ),
        story(
            "two hashes, the first is the build",
            "apps",
            "false",
            format!("v0-rust-apps-kache-{OLD}-{ROW}-Linux"),
            OLD,
        ),
        story(
            "the exact flag in capitals",
            "apps",
            "TRUE",
            own.clone(),
            OLD,
        ),
        story(
            "the exact flag with a space",
            "apps",
            "true ",
            own.clone(),
            OLD,
        ),
        story("the exact flag as one", "apps", "1", own.clone(), OLD),
        story(
            "the exact flag as yes",
            "apps",
            "yes",
            String::new(),
            "none",
        ),
        story(
            "the exact flag with a newline",
            "apps",
            "true\n",
            String::new(),
            "none",
        ),
        story("an empty exact flag", "apps", "", own, OLD),
    ];
    all.extend(lookalikes());
    all.extend(lookalike_groups());
    all.extend(odd_groups());
    all
}

/// A group name that is a pattern, a command or an option is a name and no more.
fn odd_groups() -> Vec<Story> {
    let mut all = Vec::new();
    for group in [
        "a*",
        "*",
        "[a-z]*",
        "a?c",
        "a b",
        "$(exit 7)",
        "`exit 7`",
        "a\"b",
        "a'b",
        "a}b",
        "a\nb",
        "a\\b",
        "-n",
        "--",
        "~",
        "$HOME",
        "${HASH}",
        "%s",
        "kache",
    ] {
        all.push(story(
            &format!("group {group:?} reads its own key"),
            group,
            "false",
            kache(group, OLD, "Linux-arm64"),
            OLD,
        ));
        all.push(story(
            &format!("group {group:?} reads its own legacy key"),
            group,
            "false",
            legacy(group, OLD, "Linux-arm64"),
            OLD,
        ));
    }
    for (group, other) in [
        ("*", "zzz"),
        ("a*", "abc"),
        ("a?c", "abc"),
        ("[a-z]*", "apps"),
        ("?", "a"),
        ("apps", "apps-x"),
        ("apps", "app"),
    ] {
        all.push(story(
            &format!("group {group:?} meets {other:?}'s key"),
            group,
            "false",
            kache(other, OLD, "Linux-arm64"),
            "none",
        ));
    }
    all
}

/// Runs every story under each of `locales` (none is the runner's own) and returns the stories
/// answered wrongly, each with its locale; a refusal of the step's own conduct is an error.
fn misnamed(
    label: &str,
    locales: impl IntoIterator<Item = Option<&'static str>>,
) -> Result<Vec<String>, Failure> {
    let scratch = world(label)?;
    let mut wrong = Vec::new();
    for locale in locales {
        for told in &stories() {
            let call = Call {
                group: &told.group,
                exact: told.exact,
                hash: ROW,
                base: &told.base,
                locale,
            };
            let got = named(&scratch, &told.label, &call)?;
            if got != told.want {
                wrong.push(format!(
                    "{} (locale {locale:?}): named {got:?}, the target holds {:?}",
                    told.label, told.want
                ));
            }
        }
    }
    fs::remove_dir_all(&scratch)?;
    Ok(wrong)
}

#[test]
fn sim_present_names_what_the_cache_restored_whatever_the_bytes() -> Result<(), Failure> {
    // A fool feeds the naming step keys no cache would hand it; each is named from the entry's
    // bytes and from nothing else. Every story is also a promise about what the step leaves: one
    // line printed, one line written, nothing exported, no file made (`pwned` is a command in a
    // key).
    let wrong = misnamed(
        "table",
        std::iter::once(None).chain(PLAIN_LOCALES.iter().copied().map(Some)),
    )?;
    if !wrong.is_empty() {
        return refuse(format!(
            "{} stories answered wrongly: {wrong:#?}",
            wrong.len()
        ));
    }
    Ok(())
}

#[test]
fn sim_present_names_the_same_build_in_every_locale_a_runner_may_speak() -> Result<(), Failure> {
    // A runner image sets `LANG` to a locale with a collation table, and bash reads `[0-9a-f]` by
    // it: a full-width eight sorts between zero and nine in glibc's en_US, so a key with one in
    // its hash names a build no hex digit spells. The answer must not move with the locale.
    let wrong = misnamed("locales", COLLATING_LOCALES.iter().copied().map(Some))?;
    if !wrong.is_empty() {
        return refuse(format!(
            "{} stories answered differently from the table: {wrong:#?}",
            wrong.len()
        ));
    }
    Ok(())
}

#[test]
fn sim_present_a_key_outside_the_rows_family_names_nothing_even_when_it_starts_with_the_mark()
-> Result<(), Failure> {
    // The cache hands back only keys under `v0-rust-<group>-`, but a reader of the name that
    // strips the family and then the kache mark takes a key that is neither: a bare
    // `kache-<hash>-...` has no family to strip, and its mark is stripped all the same.
    let scratch = world("bare-mark")?;
    for (label, base) in [
        ("a bare kache key", format!("kache-{OLD}-Linux-arm64")),
        ("two marks, no family", format!("kache-kache-{OLD}-Linux")),
        (
            "another family's own mark",
            format!("v1-rust-apps-kache-{OLD}-Linux-arm64"),
        ),
        (
            "a bare mark and hash, then another mark",
            format!("kache-{OLD}-Linux-arm64-kache-"),
        ),
    ] {
        let call = Call {
            group: "apps",
            exact: "false",
            hash: ROW,
            base: &base,
            locale: None,
        };
        let got = named(&scratch, label, &call)?;
        if got != "none" {
            return refuse(format!(
                "{label}: {base:?} is not under the row's family, yet the target is said to hold {got:?}"
            ));
        }
    }
    fs::remove_dir_all(&scratch)?;
    Ok(())
}

#[test]
fn sim_present_a_group_never_names_the_build_of_another_group() -> Result<(), Failure> {
    // Twelve real lane groups, `workspace` a hyphen-prefix of `workspace-stable`: the fallback
    // `v0-rust-workspace-` restores the other group's newest build, and that build is not the one
    // the workspace layer was compiled against. Every pair, in both key formats and on two
    // runners: a row names its own group's build and no other.
    let scratch = world("groups")?;
    for group in GROUPS {
        for other in GROUPS {
            for (format, base) in [
                ("kache linux", kache(other, OLD, "Linux-arm64")),
                ("legacy mac", legacy(other, OLD, "macOS-ARM64")),
            ] {
                let label = format!("row {group} met {other}'s {format} build");
                let call = Call {
                    group,
                    exact: "false",
                    hash: ROW,
                    base: &base,
                    locale: None,
                };
                let got = named(&scratch, &label, &call)?;
                let want = if group == other { OLD } else { "none" };
                if got != want {
                    return refuse(format!("{label}: named {got:?}, not {want:?}"));
                }
            }
        }
    }
    fs::remove_dir_all(&scratch)?;
    Ok(())
}
