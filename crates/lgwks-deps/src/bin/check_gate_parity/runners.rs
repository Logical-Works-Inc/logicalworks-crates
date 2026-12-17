//! Rule 5: hosted runners only.
//!
//! The repository is public, so a self-hosted runner would execute a fork's
//! pull request on the machine that hosts it (province#9,
//! INV-CI-RUNNER-CLASS-1). A runner is spelt as a scalar, a flow or block
//! list, a `labels:` key or a matrix row, and GitHub matches its labels
//! ignoring case, so the rule reads every line and not only `runs-on:`.

/// The rule-5 violations of one workflow, by line number: every line outside a
/// comment that names `self-hosted` in any case, and every `runs-on:` whose
/// expression reads more than a matrix value.
pub(super) fn self_hosted_problems(workflow: &str, text: &str) -> Vec<String> {
    let mut problems = Vec::new();
    for (line, number) in text.lines().zip(1_usize..) {
        let code = before(line, " #").trim_start();
        if code.starts_with('#') {
            continue;
        }
        if code.to_ascii_lowercase().contains("self-hosted") {
            problems.push(format!(
                "{workflow}:{number} routes a job to a self-hosted runner; every job is hosted"
            ));
        } else if code.starts_with("runs-on:") && reads_beyond_matrix(code) {
            problems.push(format!(
                "{workflow}:{number} picks its runner at run time; name a hosted label or a matrix value"
            ));
        }
    }
    problems
}

/// The text of `text` before the first `separator`.
fn before<'a>(text: &'a str, separator: &str) -> &'a str {
    match text.split_once(separator) {
        Some((head, _)) => head,
        None => text,
    }
}

/// Whether a `runs-on:` row holds an expression that reads anything but one
/// `matrix.` value, which the file itself shows: a `vars.` or `inputs.` value
/// can name a self-hosted runner this gate never sees.
fn reads_beyond_matrix(row: &str) -> bool {
    row.split("${{").skip(1).any(|expression| {
        let key = before(expression, "}}").trim().strip_prefix("matrix.");
        !key.is_some_and(|key| {
            !key.is_empty()
                && key
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::self_hosted_problems;

    /// Each spelling GitHub accepts for a self-hosted or run-time runner is
    /// refused by its line; a hosted label, a matrix value and a comment pass.
    #[test]
    fn every_runner_spelling_is_judged() {
        let refused = [
            "runs-on:\n  - linux\n  - Self-Hosted\n",
            "runs-on:\n  labels: [SELF-HOSTED]\n",
            "matrix:\n  os: [ubuntu-24.04, self-hosted]\n",
            "runs-on: ${{ vars.RUNNER }}\n",
            "runs-on: ${{ matrix.os || vars.RUNNER }}\n",
            "runs-on: ${{ fromJSON(inputs.runners) }}\n",
        ];
        for text in refused {
            assert_eq!(self_hosted_problems("w.yml", text).len(), 1, "{text:?}");
        }
        let hosted = [
            "runs-on: ubuntu-24.04-arm\n",
            "runs-on: ${{ matrix.os }}\n",
            "# no self-hosted runner here\nruns-on: macos-15 # never self-hosted\n",
        ];
        for text in hosted {
            assert!(self_hosted_problems("w.yml", text).is_empty(), "{text:?}");
        }
    }
}
