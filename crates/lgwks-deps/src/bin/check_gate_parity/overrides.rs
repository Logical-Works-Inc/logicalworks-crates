//! Rule 4, its second half: no workflow or composite action selects a
//! toolchain past rule 4's `toolchain:` pins.
//!
//! rustup obeys a `+<toolchain>` argument and the `RUSTUP_TOOLCHAIN` variable
//! before `rust-toolchain.toml`, and `rustup default`, `override` and `run` move
//! the toolchain later commands build on. Any of them in a release job builds
//! the release's proof on a toolchain the gate never read. hosted-rust is the
//! one owner of selection: it resolves the pin from its input or
//! `rust-toolchain.toml` alone (`sim_toolchain_worst_day_readers`). Every other
//! file is read whole, comments too, after its quotes and backslashes are
//! dropped, so `"+"nightly`, `RUSTUP_\TOOLCHAIN` and a key in any letter case
//! read as rustup reads them. A name built at run time (`RUS${x}TUP_TOOLCHAIN`)
//! is no text and stays outside this rule: #1377.

use crate::lanes::Manifest;

/// The `+<toolchain>` words a named job may pass besides `+<release>`, each as
/// (workflow, job, word). `miri_unsafe` runs Miri, which needs a dated nightly
/// of its own and builds no artifact; `image` proves the CI image carries the
/// channel it read from `rust-toolchain.toml`. An entry whose job
/// `release_jobs` names counts for nothing.
const EXCEPTIONS: &[(&str, &str, &str)] = &[
    ("ci.yml", "miri_unsafe", "+nightly-2026-10-01"),
    ("ci-image.yml", "image", "+${pinned}"),
];

/// The commands whose `+` flag is no toolchain: `chmod +x` and `set +e`.
const PLUS_FLAGS: &[&str] = &["chmod", "set"];

/// The rustup verbs that select the toolchain later commands build on.
const SELECTING: &[&str] = &["default", "override", "run"];

/// The job each line of `text` sits in: from a `  <job>:` key under the
/// top-level `jobs:` to the next such key or top-level key.
fn jobs_by_line(text: &str) -> Vec<Option<&str>> {
    let mut in_jobs = false;
    let mut job = None;
    let mut found = Vec::new();
    for line in text.lines() {
        let body = line.trim_start();
        let depth = line.len().saturating_sub(body.len());
        let structural = !body.is_empty() && !body.starts_with('#');
        if structural && depth == 0 {
            in_jobs = line.trim_end() == "jobs:";
            job = None;
        } else if in_jobs && structural && depth == 2 {
            job = body.trim_end().strip_suffix(':');
        }
        found.push(job);
    }
    found
}

/// The words of `line` as a shell reads them once quoting is gone: quotes and
/// backslashes join what they split, and a backtick or an operator ends a word.
fn words(line: &str) -> Vec<String> {
    let flat: String = line
        .chars()
        .filter(|&ch| !matches!(ch, '"' | '\'' | '\\'))
        .map(|ch| match ch {
            '`' | ';' | '&' | '|' | '(' | ')' | '<' | '>' => ' ',
            other => other,
        })
        .collect();
    flat.split_whitespace().map(str::to_owned).collect()
}

/// The command name of `word`: its text past the last `/`.
fn command(word: &str) -> &str {
    match word.rsplit_once('/') {
        Some((_, name)) => name,
        None => word,
    }
}

/// Whether `word` names a toolchain to rustup: a `+` and then a name or an
/// expansion. `+=`, `+%s` (date) and a lone `+` name none.
fn names_toolchain(word: &str) -> bool {
    word.strip_prefix('+')
        .and_then(|rest| rest.chars().next())
        .is_some_and(|first| first.is_ascii_alphanumeric() || matches!(first, '$' | '{' | '_'))
}

/// Whether `word`, a `+` word of `job` in the workflow `name`, selects only the
/// release or a named exception outside every release job.
fn allowed(manifest: &Manifest, name: &str, job: Option<&str>, word: &str) -> bool {
    if word.strip_prefix('+') == Some(manifest.release.as_str()) {
        return true;
    }
    let Some(job) = job else {
        return false;
    };
    let release_job = manifest.release_jobs.iter().any(|entry| {
        entry
            .strip_prefix(name)
            .and_then(|rest| rest.strip_prefix(' '))
            == Some(job)
    });
    !release_job
        && EXCEPTIONS
            .iter()
            .any(|&(file, named, spelled)| file == name && named == job && spelled == word)
}

/// Each line of the workflow or action `name` that selects a toolchain outside
/// hosted-rust: a `RUSTUP_` variable, a `+<toolchain>` word other than the
/// release or a named exception, or a selecting rustup verb.
pub(crate) fn override_problems(manifest: &Manifest, name: &str, text: &str) -> Vec<String> {
    if name == crate::wrapper::ACTION_REL {
        return Vec::new();
    }
    let jobs = jobs_by_line(text);
    let mut found = Vec::new();
    for (at, line) in text.lines().enumerate() {
        let number = at.saturating_add(1);
        let job = jobs.get(at).copied().flatten();
        let said = words(line);
        if said
            .iter()
            .any(|word| word.to_ascii_lowercase().contains("rustup_"))
        {
            found.push(format!(
                "{name}:{number} names a RUSTUP_ variable, which selects a toolchain \
                 past rust-toolchain.toml; only hosted-rust selects one"
            ));
        }
        let mut previous: Option<&str> = None;
        for word in &said {
            let flag = previous.is_some_and(|cmd| PLUS_FLAGS.contains(&cmd));
            if names_toolchain(word) && !flag && !allowed(manifest, name, job, word) {
                found.push(format!(
                    "{name}:{number} passes {word:?}, which selects a toolchain past \
                     rust-toolchain.toml; only +{} or a named exception may",
                    manifest.release
                ));
            }
            if previous == Some("rustup") && SELECTING.contains(&word.as_str()) {
                found.push(format!(
                    "{name}:{number} runs `rustup {word}`, which moves the toolchain \
                     later steps build on; only hosted-rust selects one"
                ));
            }
            previous = Some(command(word));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::override_problems;
    use crate::lanes::read_manifest;

    /// A manifest whose release jobs are `ship` and `miri_unsafe`.
    const MANIFEST: &str = "[toolchain]\nrelease = \"1.2.3\"\n\
                            release_jobs = [\"ci.yml ship\", \"ci.yml miri_unsafe\"]\n";

    /// A manifest whose one release job is `ship`.
    const OPEN: &str = "[toolchain]\nrelease = \"1.2.3\"\nrelease_jobs = [\"ci.yml ship\"]\n";

    /// A release job that builds with no override, the release by `+`, and the
    /// words whose `+` names no toolchain.
    const CLEAN: &str = "jobs:\n  ship:\n    steps:\n      - run: |\n          set +e\n\
                         \x20         chmod +x bin/tool\n          cargo +1.2.3 build\n\
                         \x20         rustup toolchain install nightly-2026-10-01\n\
                         \x20         t=$(date +%s); sum += 1; echo a + b\n";

    /// The problems rule 4's second half names in `text`, read as `name`.
    fn refused(manifest: &str, name: &str, text: &str) -> Vec<String> {
        override_problems(&read_manifest(manifest), name, text)
    }

    /// No override passes, and hosted-rust, the one owner of selection, is never read.
    #[test]
    fn a_build_with_no_override_passes() {
        assert_eq!(refused(MANIFEST, "ci.yml", CLEAN), Vec::<String>::new());
        let owner = "run: |\n  echo RUSTUP_TOOLCHAIN=x\n  rustup default x\n";
        assert!(refused(MANIFEST, crate::wrapper::ACTION_REL, owner).is_empty());
    }

    /// Each spelling of each override, in a release job's script, an env map at
    /// any level, a composite action and a comment, is refused by its line.
    #[test]
    fn every_spelling_of_an_override_is_refused() {
        let shells = [
            "cargo +nightly-2026-01-01 build",
            "cargo \"+nightly\" build",
            "cargo +\"nightly\" build",
            "cargo '+'nightly build",
            "bin/cargo +stable test",
            "x=$(rustc +beta --version)",
            "a && cargo +${{ inputs.toolchain }} build",
            "`rustc +${NIGHTLY}`",
            "rustup +nightly component add miri",
            "export RUSTUP_TOOLCHAIN=nightly",
            "echo \"RUSTUP_TOOLCHAIN=nightly\" >> \"$GITHUB_ENV\"",
            "echo RUSTUP_\\TOOLCHAIN=nightly >> $GITHUB_ENV",
            "echo \"RUSTUP_\"\"TOOLCHAIN=nightly\" >> $GITHUB_ENV",
            "v=TOOLCHAIN; echo RUSTUP_$v=nightly >> $GITHUB_ENV",
            "rustup default nightly",
            "./bin/rustup override set nightly",
            "rustup run nightly cargo build",
            "# cargo +nightly build",
        ];
        for shell in shells {
            let text = format!("jobs:\n  ship:\n    steps:\n      - run: |\n          {shell}\n");
            let found = refused(MANIFEST, "ci.yml", &text);
            assert_eq!(found.len(), 1, "{shell}: {found:?}");
            assert!(
                found.iter().all(|problem| problem.starts_with("ci.yml:5 ")),
                "{found:?}"
            );
        }
        for key in [
            "RUSTUP_TOOLCHAIN",
            "rustup_toolchain",
            "\"RUSTUP_TOOLCHAIN\"",
            "'Rustup_Toolchain'",
        ] {
            for text in [
                format!("env:\n  {key}: nightly\njobs:\n  ship: {{}}\n"),
                format!("jobs:\n  ship:\n    env:\n      {key}: nightly\n"),
                format!("jobs:\n  ship:\n    steps:\n      - env: {{ {key}: nightly }}\n"),
            ] {
                assert_eq!(refused(MANIFEST, "ci.yml", &text).len(), 1, "{text}");
            }
        }
        let action = "runs:\n  steps:\n    - run: cargo +nightly t\n";
        assert_eq!(
            refused(MANIFEST, ".github/actions/other/action.yml", action),
            [
                ".github/actions/other/action.yml:3 passes \"+nightly\", which selects a toolchain \
              past rust-toolchain.toml; only +1.2.3 or a named exception may"
            ]
        );
    }

    /// A named exception counts only in its own workflow and job, and never in a
    /// job `release_jobs` names; the release's `+` counts anywhere.
    #[test]
    fn an_exception_counts_only_in_its_job_outside_every_release_job() {
        let miri = |manifest: &str, job: &str, file: &str| {
            let text = format!(
                "jobs:\n  {job}:\n    steps:\n      - run: cargo +nightly-2026-10-01 miri test\n"
            );
            refused(manifest, file, &text).len()
        };
        assert_eq!(miri(OPEN, "miri_unsafe", "ci.yml"), 0);
        assert_eq!(miri(MANIFEST, "miri_unsafe", "ci.yml"), 1, "a release job");
        assert_eq!(miri(OPEN, "other", "ci.yml"), 1);
        assert_eq!(miri(OPEN, "miri_unsafe", "pages.yml"), 1);
        let image = "jobs:\n  image:\n    steps:\n      - run: rustc +${pinned} --version\n";
        assert!(refused(OPEN, "ci-image.yml", image).is_empty());
        let other = image.replace("${pinned}", "${other}");
        assert_eq!(refused(OPEN, "ci-image.yml", &other).len(), 1);
        let moved = "jobs:\n  image:\n    steps: []\n  late:\n    steps:\n      - run: rustc +${pinned} x\n";
        assert_eq!(refused(OPEN, "ci-image.yml", moved).len(), 1, "a later job");
        assert!(refused(OPEN, "ci.yml", "env:\n  A: cargo +1.2.3 b\n").is_empty());
    }
}
