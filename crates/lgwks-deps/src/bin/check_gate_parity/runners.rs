//! Rule 5: hosted runners only.
//!
//! The repository is public, so a self-hosted runner would execute a fork's
//! pull request on the machine that hosts it (province#9,
//! INV-CI-RUNNER-CLASS-1). The rule is an allowlist, because a list of bad
//! spellings never closes: a `runs-on:` passes only as plain labels, inline or
//! as a block or `labels:` list, one of them GitHub-hosted, or as one
//! `${{ matrix.K }}` whose literal matrix sets K to hosted labels only. Any row
//! naming `self-hosted`, any double-quoted escape and any quote left open
//! across rows is refused, since YAML decodes those before GitHub reads a label.

/// One row of a workflow, read once.
struct Row<'a> {
    /// Its line number, from 1.
    number: usize,
    /// Its count of leading spaces.
    indent: usize,
    /// Its text after the indent, without a comment or trailing space.
    code: &'a str,
    /// Whether it is the text of a `|` or `>` block scalar, such as a script.
    literal: bool,
    /// Whether it ends inside a quote.
    open: bool,
    /// Whether a double-quoted span in it holds a backslash escape.
    escape: bool,
}

/// The rule-5 violations of one workflow, by line number, one per row.
pub(super) fn self_hosted_problems(workflow: &str, text: &str) -> Vec<String> {
    let rows = rows(text);
    rows.iter()
        .enumerate()
        .filter_map(|(at, row)| {
            judge(&rows, at, row).map(|why| format!("{workflow}:{} {why}", row.number))
        })
        .collect()
}

/// Every row of `text`, each marked inside or outside a block scalar.
fn rows(text: &str) -> Vec<Row<'_>> {
    let mut rows = Vec::new();
    let mut block: Option<usize> = None;
    for (line, number) in text.lines().zip(1_usize..) {
        let rest = line.trim_start_matches(' ');
        let indent = line.len().saturating_sub(rest.len());
        if let Some(opener) = block
            && !rest.trim().is_empty()
            && indent <= opener
        {
            block = None;
        }
        let literal = block.is_some();
        let (code, open, escape) = scan(rest);
        if !literal
            && let Some((_, value)) = key_value(code)
            && is_block_scalar(value)
        {
            block = Some(indent);
        }
        rows.push(Row {
            number,
            indent,
            code,
            literal,
            open: open && !literal,
            escape: escape && !literal,
        });
    }
    rows
}

/// The code of `rest` before its comment, whether a quote stays open at its
/// end, and whether a double-quoted span holds a backslash. A `#` opens a
/// comment only outside quotes and at the row start or after a blank; a quote
/// opens only where a YAML scalar can start, so `don't` opens nothing.
fn scan(rest: &str) -> (&str, bool, bool) {
    let mut quote: Option<char> = None;
    let mut escape = false;
    let mut escaped = false;
    let mut prev = ' ';
    for (at, ch) in rest.char_indices() {
        match quote {
            Some('"') => {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escape = true;
                    escaped = true;
                } else if ch == '"' {
                    quote = None;
                }
            }
            Some(_) => {
                if ch == '\'' {
                    quote = None;
                }
            }
            None => {
                if ch == '#' && matches!(prev, ' ' | '\t') {
                    let code = match rest.get(..at) {
                        Some(code) => code,
                        None => rest,
                    };
                    return (code.trim_end(), false, escape);
                }
                if matches!(ch, '"' | '\'')
                    && matches!(prev, ' ' | '\t' | '[' | '{' | ',' | ':' | '\'')
                {
                    quote = Some(ch);
                }
            }
        }
        prev = ch;
    }
    (rest.trim_end(), quote.is_some(), escape)
}

/// Whether `value` opens a `|` or `>` block scalar.
fn is_block_scalar(value: &str) -> bool {
    let mut chars = value.chars();
    matches!(chars.next(), Some('|' | '>'))
        && chars.all(|ch| ch.is_ascii_digit() || matches!(ch, '+' | '-'))
}

/// The key of `code` and its inline value: an optional `- ` item mark, then a
/// plain or quoted key, a colon that ends the row or meets a blank, the rest.
fn key_value(code: &str) -> Option<(&str, &str)> {
    let body = match code.strip_prefix("- ") {
        Some(item) => item.trim_start(),
        None => code,
    };
    if let Some(quote) = body.chars().next().filter(|ch| matches!(ch, '"' | '\'')) {
        let (key, after) = body.get(1..)?.split_once(quote)?;
        return Some((key, after.trim_start().strip_prefix(':')?.trim()));
    }
    let mut chars = body.char_indices().peekable();
    while let Some((at, ch)) = chars.next() {
        let ends = chars
            .peek()
            .is_none_or(|&(_, next)| matches!(next, ' ' | '\t'));
        if ch == ':' && ends {
            let key = body.get(..at)?.trim_end();
            return Some((key, body.get(at..)?.strip_prefix(':')?.trim()));
        }
    }
    None
}

/// Why row `at` breaks rule 5, if it does.
fn judge(rows: &[Row<'_>], at: usize, row: &Row<'_>) -> Option<String> {
    if row.code.to_ascii_lowercase().contains("self-hosted") {
        return Some("routes a job to a self-hosted runner; every job is hosted".to_owned());
    }
    if row.literal {
        return None;
    }
    if row.escape {
        return Some(
            "writes a YAML escape inside double quotes; spell the text plainly".to_owned(),
        );
    }
    if row.open {
        return Some("leaves a quote open past the row end; close it on the row".to_owned());
    }
    match key_value(row.code) {
        Some(("runs-on", value)) => runs_on(rows, at, value),
        _ if row.code.contains("runs-on") => Some(
            "names runs-on outside a plain `runs-on:` key; write the key on its own row".to_owned(),
        ),
        _ => None,
    }
}

/// Why the `runs-on:` row `at` with inline `value` is not a hosted runner.
fn runs_on(rows: &[Row<'_>], at: usize, value: &str) -> Option<String> {
    let deeper = children(rows, at);
    if value.is_empty() {
        return block_labels(rows, &deeper);
    }
    if !deeper.is_empty() {
        return Some("continues its runner on the next row; keep it on one row".to_owned());
    }
    match matrix_key(value) {
        Some(key) => matrix_problem(rows, at, key),
        None => hosted_problem(labels(value).as_deref()),
    }
}

/// Why the rows `deeper` under an empty `runs-on:` are not hosted labels: each
/// must be a `- label` item or a `labels:` key, never a `group:` or an expression.
fn block_labels(rows: &[Row<'_>], deeper: &[usize]) -> Option<String> {
    let mut found = Vec::new();
    for row in deeper.iter().filter_map(|&at| rows.get(at)) {
        let more = match row.code.strip_prefix("- ") {
            Some(item) => label(item.trim()).map(|one| vec![one]),
            None => match key_value(row.code) {
                Some(("labels", "")) => Some(Vec::new()),
                Some(("labels", value)) => labels(value),
                _ => None,
            },
        };
        match more {
            Some(more) => found.extend(more),
            None => return hosted_problem(None),
        }
    }
    hosted_problem(Some(&found))
}

/// Why `found` is not a runner GitHub hosts: an unreadable form, or no hosted label.
fn hosted_problem(found: Option<&[&str]>) -> Option<String> {
    match found {
        None => Some(
            "picks its runner in a form this gate cannot read; name hosted labels or a literal \
             matrix value"
                .to_owned(),
        ),
        Some(found) => found.iter().find(|one| !hosted(one)).map(|one| {
            format!(
                "names {one:?}, which is not a GitHub-hosted label; a job runs only where every \
                 label matches, so each must be one GitHub hosts"
            )
        }),
    }
}

/// The labels of a scalar or of a flow list closed on the row, or `None`.
fn labels(value: &str) -> Option<Vec<&str>> {
    match value.strip_prefix('[') {
        Some(list) => {
            let inner = list.strip_suffix(']')?;
            let found = inner
                .split(',')
                .map(|one| label(one.trim()))
                .collect::<Option<Vec<_>>>()?;
            if found.is_empty() { None } else { Some(found) }
        }
        None => label(value).map(|one| vec![one]),
    }
}

/// `token` as a plain label, without one pair of outer quotes: letters,
/// digits, `.`, `_` and `-` only, so no expression, alias or tag passes.
fn label(token: &str) -> Option<&str> {
    let inner = unquote(token);
    let plain = !inner.is_empty()
        && inner
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'));
    plain.then_some(inner)
}

/// `token` without one matching pair of outer quotes.
fn unquote(token: &str) -> &str {
    for quote in ['"', '\''] {
        if let Some(inner) = token
            .strip_prefix(quote)
            .and_then(|rest| rest.strip_suffix(quote))
        {
            return inner;
        }
    }
    token
}

/// Whether `label` is one GitHub hosts, matched ignoring case as GitHub does:
/// `ubuntu-(latest|slim|NN.NN)[-arm]`, `macos-(latest|NN)[-intel|-large|-xlarge]` or
/// `windows-(latest|YYYY|11-arm)`. A larger runner's custom name is refused, since a
/// self-hosted one can take the same name.
fn hosted(label: &str) -> bool {
    let lower = label.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("ubuntu-") {
        let base = match rest.strip_suffix("-arm") {
            Some(base) => base,
            None => rest,
        };
        let release = base
            .split_once('.')
            .is_some_and(|(year, month)| digits(year, 2) && digits(month, 2));
        return matches!(base, "latest" | "slim") || release;
    }
    if let Some(rest) = lower.strip_prefix("macos-") {
        let base = ["-intel", "-large", "-xlarge"]
            .iter()
            .find_map(|size| rest.strip_suffix(size));
        let base = match base {
            Some(base) => base,
            None => rest,
        };
        return base == "latest" || digits(base, 2);
    }
    if let Some(rest) = lower.strip_prefix("windows-") {
        return matches!(rest, "latest" | "11-arm") || digits(rest, 4);
    }
    false
}

/// Whether `part` is exactly `len` ASCII digits.
fn digits(part: &str, len: usize) -> bool {
    part.len() == len && part.bytes().all(|byte| byte.is_ascii_digit())
}

/// The key K of a value that is exactly `${{ matrix.K }}`.
fn matrix_key(value: &str) -> Option<&str> {
    let inner = value.strip_prefix("${{")?.strip_suffix("}}")?.trim();
    let key = inner.strip_prefix("matrix.")?;
    let plain = !key.is_empty()
        && key
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'));
    plain.then_some(key)
}

/// The rows below row `at` and deeper than it, skipping blank and comment rows.
fn children(rows: &[Row<'_>], at: usize) -> Vec<usize> {
    let Some(head) = rows.get(at) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for (index, row) in rows.iter().enumerate().skip(at.saturating_add(1)) {
        if row.code.is_empty() {
            continue;
        }
        if row.indent <= head.indent {
            break;
        }
        found.push(index);
    }
    found
}

/// The nearest row above `at` that is less indented: its parent key.
fn parent(rows: &[Row<'_>], at: usize) -> Option<usize> {
    let indent = rows.get(at)?.indent;
    (0..at).rev().find(|&index| {
        rows.get(index)
            .is_some_and(|row| !row.code.is_empty() && !row.literal && row.indent < indent)
    })
}

/// Why `runs-on: ${{ matrix.KEY }}` at row `at` may reach a runner the file does
/// not show: the job's `strategy:` and `matrix:` must be literal, hold no
/// expression, escape or alias, and set KEY at least once, to hosted labels only.
fn matrix_problem(rows: &[Row<'_>], at: usize, key: &str) -> Option<String> {
    let job = match parent(rows, at) {
        Some(job) => children(rows, job),
        None => Vec::new(),
    };
    let mut matrices = 0_usize;
    let mut set = 0_usize;
    for strategy in job
        .iter()
        .copied()
        .filter(|&index| keyed(rows, index, "strategy"))
    {
        if !inline(rows, strategy).is_empty() {
            return Some("takes its strategy from an expression; write the matrix out".to_owned());
        }
        for matrix in children(rows, strategy)
            .into_iter()
            .filter(|&index| keyed(rows, index, "matrix"))
        {
            if !inline(rows, matrix).is_empty() {
                return Some("takes its matrix from an expression; write every value".to_owned());
            }
            matrices = matrices.saturating_add(1);
            for cell in children(rows, matrix) {
                match matrix_cell(rows, cell, key) {
                    Cell::Sets(count) => set = set.saturating_add(count),
                    Cell::Breaks(why) => return Some(why),
                }
            }
        }
    }
    if matrices == 0 || set == 0 {
        return Some(format!(
            "reads matrix.{key}, which no literal matrix of its job sets; write the values out"
        ));
    }
    None
}

/// Whether row `at` holds the key `name`.
fn keyed(rows: &[Row<'_>], at: usize, name: &str) -> bool {
    rows.get(at)
        .and_then(|row| key_value(row.code))
        .is_some_and(|(key, _)| key == name)
}

/// The inline value of row `at`, empty when it has none.
fn inline<'a>(rows: &[Row<'a>], at: usize) -> &'a str {
    match rows.get(at).and_then(|row| key_value(row.code)) {
        Some((_, value)) => value,
        None => "",
    }
}

/// What one matrix row does to the key a runner reads.
enum Cell {
    /// It sets the key this many times, each to hosted labels.
    Sets(usize),
    /// It hides or breaks the key, for this reason.
    Breaks(String),
}

/// What matrix row `at` does to `key`.
fn matrix_cell(rows: &[Row<'_>], at: usize, key: &str) -> Cell {
    let Some(row) = rows.get(at) else {
        return Cell::Sets(0);
    };
    let code = row.code;
    if code.contains("${{") || ["*", "&", "<<", "!"].iter().any(|mark| code.contains(mark)) {
        return Cell::Breaks(
            "fills its matrix from an expression, alias or tag; write every value".to_owned(),
        );
    }
    if code.matches(['[', '{']).count() != code.matches([']', '}']).count() {
        return Cell::Breaks("spreads a matrix list over rows; close it on the row".to_owned());
    }
    let body = match code.strip_prefix("- ") {
        Some(item) => item.trim_start(),
        None => code,
    };
    let values: Vec<&str> = match body.strip_prefix('{').and_then(|map| map.strip_suffix('}')) {
        Some(map) => map
            .split(',')
            .filter_map(|pair| pair.split_once(':'))
            .filter(|&(name, _)| unquote(name.trim()) == key)
            .map(|(_, value)| value.trim())
            .collect(),
        None => match key_value(code) {
            Some((name, value)) if name == key => vec![value],
            _ => Vec::new(),
        },
    };
    for value in &values {
        let found = if value.is_empty() {
            children(rows, at)
                .iter()
                .map(|&index| {
                    match rows
                        .get(index)
                        .and_then(|item| item.code.strip_prefix("- "))
                    {
                        Some(item) => label(item.trim()),
                        None => None,
                    }
                })
                .collect::<Option<Vec<_>>>()
        } else {
            labels(value)
        };
        match found {
            Some(found) if !found.is_empty() && found.iter().all(|one| hosted(one)) => {}
            _ => {
                return Cell::Breaks(format!(
                    "sets matrix.{key} to a value that is not a GitHub-hosted label"
                ));
            }
        }
    }
    Cell::Sets(values.len())
}

#[cfg(test)]
mod tests {
    use super::self_hosted_problems;

    /// Each spelling GitHub accepts for a self-hosted or run-time runner is
    /// refused; a hosted label, a literal matrix value and a comment pass.
    #[test]
    fn every_runner_spelling_is_judged() {
        let refused = [
            "runs-on:\n  - linux\n  - Self-Hosted\n",
            "runs-on:\n  labels: [SELF-HOSTED]\n",
            "matrix:\n  os: [ubuntu-24.04, self-hosted]\n",
            "runs-on: ${{ vars.RUNNER }}\n",
            "runs-on: ${{ matrix.os || vars.RUNNER }}\n",
            "runs-on: ${{ fromJSON(inputs.runners) }}\n",
            "runs-on: ${{ matrix.os }}\n",
            "runs-on:\n  group: big\n  labels: ubuntu-24.04\n",
            "runs-on: ubuntu-24.04\n  ${{ vars.MORE }}\n",
            "runs-on: \"self\\x2dhosted\"\n",
            "runs-on: [ubuntu-24.04, \"x\n  #\", y]\n",
            "jobs: { a: { runs-on: x } }\n",
            "a:\n  strategy:\n    matrix:\n      os: [macos-15, \"lab\\u002d1\"]\n  runs-on: ${{ matrix.os }}\n",
            "a:\n  strategy:\n    matrix:\n      os: [macos-15, lab]\n  runs-on: ${{ matrix.os }}\n",
            "a:\n  strategy:\n    matrix: ${{ fromJSON(vars.M) }}\n  runs-on: ${{ matrix.os }}\n",
            "a:\n  strategy:\n    matrix:\n      include:\n        - { os: *mine }\n  runs-on: ${{ matrix.os }}\n",
            "runs-on:\n  - ubuntu-24.04\n  - linux\n",
            "runs-on: ubuntu-24.04-gpu\n",
            "runs-on: [windows-latest, big]\n",
        ];
        for text in refused {
            assert!(!self_hosted_problems("w.yml", text).is_empty(), "{text:?}");
        }
        let hosted = [
            "runs-on: ubuntu-24.04-arm\n",
            "# no self-hosted runner here\nruns-on: macos-15 # never self-hosted\n",
            "runs-on:\n  labels:\n    - windows-latest\n",
            "a:\n  runs-on: ${{ matrix.os }}\n  strategy:\n    matrix:\n      os: [macos-15, windows-latest]\n",
            "a:\n  runs-on: ${{ matrix.os }}\n  strategy:\n    matrix:\n      include:\n        - { part: x, os: ubuntu-24.04-arm, n: \"slice:1/6\" }\n        # a note\n        - part: y\n          os: macos-15\n",
            "a:\n  steps:\n    - run: |\n        echo \"runs-on: ${{ vars.X }}\" \\\n          don't\n  runs-on: ubuntu-latest\n",
            "env:\n  CARGO_HOME: D:\\cargo-home\nname: it's 'fine'\n",
        ];
        for text in hosted {
            assert_eq!(
                self_hosted_problems("w.yml", text),
                Vec::<String>::new(),
                "{text:?}"
            );
        }
    }
}
