//! Reads the committed workflow files as text, with no YAML parser.
//!
//! The simulations in `sim_workflow_*` break the committed text in memory and
//! require a refusal that names the broken line, so the reader has to be small
//! enough to trust and strict enough to fail closed: a form it does not
//! understand is a refusal, never a guess. It reads rows by indentation, which
//! is all these files need, and keeps every message's line marker exact
//! (`[file:12]` never matches `[file:123]`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::replay::{Failure, refuse};

/// Repository-relative path to file text, for every file the promises read.
pub(crate) type Tree = BTreeMap<String, String>;
/// One matrix row: axis name to value.
pub(crate) type Row = BTreeMap<String, String>;
/// One scenario's result.
pub(crate) type Verdict = Result<(), Failure>;
/// A key with the row it sits on and its value.
pub(crate) type Pair = (usize, String, String);

/// The repository root: this crate sits at `crates/lgwks-deps`.
fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

/// The last component of a path, as text.
fn leaf(path: &Path) -> String {
    match path.file_name() {
        Some(name) => name.to_string_lossy().into_owned(),
        None => String::new(),
    }
}

/// The text with each `key: *name` replaced by the block `&name` anchors, so a
/// job that reuses another job's steps is read with those steps. The anchor sits
/// on a line of its own under its key.
///
/// # Errors
///
/// An alias with no anchor before it.
pub(crate) fn unaliased(text: &str) -> Result<String, Failure> {
    let depth = |line: &str| line.len().saturating_sub(line.trim_start().len());
    let mut blocks: BTreeMap<String, String> = BTreeMap::new();
    let mut open: Option<(String, usize)> = None;
    let mut out = String::new();
    for line in text.lines() {
        let body = line.trim();
        if open.as_ref().is_some_and(|block| {
            !body.is_empty() && !body.starts_with('#') && depth(line) < block.1
        }) {
            open = None;
        }
        if let Some(name) = body.strip_prefix('&') {
            open = Some((name.to_owned(), depth(line)));
            continue;
        }
        if let Some((key, name)) = line.split_once(": *") {
            let Some(block) = blocks.get(name) else {
                return refuse(format!("the alias *{name} names no anchor before it"));
            };
            out.push_str(key);
            out.push_str(":\n");
            out.push_str(block);
            continue;
        }
        if let Some(held) = open.as_ref() {
            let block = blocks.entry(held.0.clone()).or_default();
            block.push_str(line);
            block.push('\n');
        }
        out.push_str(line);
        out.push('\n');
    }
    Ok(out)
}

/// Every workflow, every composite action and the bot's configuration, read once.
///
/// # Errors
///
/// Any directory or file under `.github` that cannot be read.
pub(crate) fn committed() -> Result<Tree, Failure> {
    let root = repo().join(".github");
    let mut tree = Tree::new();
    for entry in fs::read_dir(root.join("workflows"))? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "yml") {
            tree.insert(
                [".github/workflows/", &leaf(&path)].concat(),
                unaliased(&fs::read_to_string(&path)?)?,
            );
        }
    }
    for entry in fs::read_dir(root.join("actions"))? {
        let dir = entry?.path();
        let action = dir.join("action.yml");
        if action.is_file() {
            tree.insert(
                [".github/actions/", &leaf(&dir), "/action.yml"].concat(),
                fs::read_to_string(&action)?,
            );
        }
    }
    tree.insert(
        ".github/dependabot.yml".to_owned(),
        fs::read_to_string(root.join("dependabot.yml"))?,
    );
    Ok(tree)
}

/// Whether `ok` holds, else a refusal carrying `cause`.
///
/// # Errors
///
/// The refusal, when `ok` is false.
pub(crate) fn ensure(ok: bool, cause: impl FnOnce() -> String) -> Verdict {
    if ok { Ok(()) } else { refuse(cause()) }
}

/// A copy of `tree` with the rows of `file` changed by `change`.
pub(crate) fn edited(tree: &Tree, file: &str, change: impl FnOnce(&mut Vec<String>)) -> Tree {
    let mut next = tree.clone();
    if let Some(text) = next.get_mut(file) {
        let mut rows: Vec<String> = text.lines().map(str::to_owned).collect();
        change(&mut rows);
        let mut joined = rows.join("\n");
        joined.push('\n');
        *text = joined;
    }
    next
}

/// The workflow files of a tree.
pub(crate) fn workflows(tree: &Tree) -> impl Iterator<Item = (&String, &String)> {
    tree.iter()
        .filter(|&(file, _)| file.starts_with(".github/workflows/"))
}

/// The rows of a file.
pub(crate) fn rows_of(text: &str) -> Vec<&str> {
    text.lines().collect()
}

/// Row `index`, or the empty row past the end.
pub(crate) fn row_at<'text>(rows: &[&'text str], index: usize) -> &'text str {
    match rows.get(index) {
        Some(row) => row,
        None => "",
    }
}

/// An optional text, or the empty one.
pub(crate) fn or_empty(text: Option<String>) -> String {
    text.into_iter().collect()
}

/// `[file:line]`.
pub(crate) fn site(file: &str, number: usize) -> String {
    format!("[{file}:{number}]")
}

// -- text ----------------------------------------------------------------

/// The spaces before a row's first character.
pub(crate) fn indent(row: &str) -> usize {
    row.len().saturating_sub(row.trim_start().len())
}

/// A row without its trailing comment; a comment-only row is empty.
pub(crate) fn code(row: &str) -> &str {
    let trimmed = row.trim_end();
    if trimmed.trim_start().starts_with('#') {
        return "";
    }
    match trimmed.split_once(" #") {
        Some((before, _comment)) => before.trim_end(),
        None => trimmed,
    }
}

/// Whether a row holds no YAML: blank or a comment.
pub(crate) fn quiet(row: &str) -> bool {
    code(row).trim().is_empty()
}

/// A scalar without its matching quotes.
pub(crate) fn unquote(raw: &str) -> String {
    let text = raw.trim();
    for quote in ['"', '\''] {
        if let Some(inner) = text
            .strip_prefix(quote)
            .and_then(|rest| rest.strip_suffix(quote))
        {
            return inner.to_owned();
        }
    }
    text.to_owned()
}

/// `text` split at `sep` outside quotes, each piece trimmed.
fn split_quoted(text: &str, sep: char) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut open: Option<char> = None;
    for ch in text.chars() {
        match open {
            Some(quote) => {
                current.push(ch);
                if ch == quote {
                    open = None;
                }
            }
            None if ch == '"' || ch == '\'' => {
                current.push(ch);
                open = Some(ch);
            }
            None if ch == sep => {
                parts.push(current.trim().to_owned());
                current.clear();
            }
            None => current.push(ch),
        }
    }
    if !current.trim().is_empty() {
        parts.push(current.trim().to_owned());
    }
    parts
}

/// `{ a: b, c: "d, e" }` as a map.
pub(crate) fn flow_map(text: &str) -> Option<Row> {
    let inner = text.trim().strip_prefix('{')?.strip_suffix('}')?;
    let mut row = Row::new();
    for piece in split_quoted(inner, ',') {
        let (key, value) = piece.split_once(':')?;
        row.insert(key.trim().to_owned(), unquote(value));
    }
    Some(row)
}

/// `[a, b]` as its members.
pub(crate) fn flow_list(text: &str) -> Option<Vec<String>> {
    let inner = text.trim().strip_prefix('[')?.strip_suffix(']')?;
    Some(
        split_quoted(inner, ',')
            .iter()
            .map(|piece| unquote(piece))
            .collect(),
    )
}

/// Whether `text` matches `pattern`, where `*` stands for any run of characters.
pub(crate) fn glob(pattern: &str, text: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == text,
        Some((head, tail)) => text.strip_prefix(head).is_some_and(|rest| {
            (0..=rest.len())
                .filter(|cut| rest.is_char_boundary(*cut))
                .any(|cut| rest.get(cut..).is_some_and(|suffix| glob(tail, suffix)))
        }),
    }
}

/// The first word of a text, or the empty text.
pub(crate) fn first_word(text: &str) -> &str {
    let trimmed = text.trim();
    match trimmed.split_once(char::is_whitespace) {
        Some((word, _)) => word,
        None => trimmed,
    }
}

// -- action calls ---------------------------------------------------------

/// One `uses:` line that names a remote action.
pub(crate) struct Call {
    /// The file it sits in.
    pub(crate) file: String,
    /// Its 1-based line number.
    pub(crate) number: usize,
    /// `owner/repo` or `owner/repo/path`.
    pub(crate) action: String,
    /// What follows the `@`.
    pub(crate) git_ref: String,
    /// The trailing comment, trimmed.
    pub(crate) note: String,
}

impl Call {
    /// The marker every message uses for this line.
    pub(crate) fn site(&self) -> String {
        site(&self.file, self.number)
    }

    /// The first word of the comment: the release a hash is said to be.
    pub(crate) fn said(&self) -> &str {
        first_word(&self.note)
    }
}

/// The call on `row`, if it is a `uses:` of a remote action.
pub(crate) fn parse_call(file: &str, number: usize, row: &str) -> Option<Call> {
    let trimmed = row.trim_start();
    let body = match trimmed.strip_prefix("- ") {
        Some(inner) => inner.trim_start(),
        None => trimmed,
    };
    let rest = body.strip_prefix("uses:")?.trim();
    let (value, note) = match rest.split_once(" #") {
        Some((value, note)) => (value.trim(), note.trim()),
        None => (rest, ""),
    };
    let value = unquote(value);
    if value.starts_with("docker:") {
        return None;
    }
    let (action, git_ref) = value.split_once('@')?;
    Some(Call {
        file: file.to_owned(),
        number,
        action: action.to_owned(),
        git_ref: git_ref.to_owned(),
        note: note.to_owned(),
    })
}

/// Every remote action call in the tree.
pub(crate) fn calls(tree: &Tree) -> Vec<Call> {
    let mut found = Vec::new();
    for (file, text) in tree {
        for (index, row) in text.lines().enumerate() {
            if let Some(call) = parse_call(file, index.saturating_add(1), row) {
                found.push(call);
            }
        }
    }
    found
}

// -- steps ---------------------------------------------------------------

/// The rows of one step: `start..end`, its keys at column `col`.
pub(crate) struct Step {
    /// The row of its leading dash, or its first key.
    pub(crate) start: usize,
    /// One past its last row.
    pub(crate) end: usize,
    /// The column its keys start at.
    pub(crate) col: usize,
}

/// The step holding the `uses:` row at `at`.
pub(crate) fn step_of(rows: &[&str], at: usize) -> Step {
    let row = row_at(rows, at);
    let ind = indent(row);
    let dashed = row.trim_start().starts_with("- ");
    let col = if dashed { ind.saturating_add(2) } else { ind };
    let mut start = at;
    if !dashed {
        for index in (0..at).rev() {
            let above = row_at(rows, index);
            if quiet(above) {
                continue;
            }
            if indent(above) == col.saturating_sub(2) && above.trim_start().starts_with("- ") {
                start = index;
                break;
            }
            if indent(above) < col {
                break;
            }
        }
    }
    let mut end = rows.len();
    for index in at.saturating_add(1)..rows.len() {
        let below = row_at(rows, index);
        if !quiet(below) && indent(below) < col {
            end = index;
            break;
        }
    }
    Step { start, end, col }
}

/// The value of a key of the step, with its row.
pub(crate) fn step_field(rows: &[&str], step: &Step, key: &str) -> Option<(usize, String)> {
    for index in step.start..step.end {
        let row = row_at(rows, index);
        if quiet(row) {
            continue;
        }
        let text = code(row);
        let body = text.trim_start();
        let (col, body) = match body.strip_prefix("- ") {
            Some(inner) if index == step.start => {
                (indent(text).saturating_add(2), inner.trim_start())
            }
            _ => (indent(text), body),
        };
        if col == step.col
            && let Some(rest) = body
                .strip_prefix(key)
                .and_then(|tail| tail.strip_prefix(':'))
        {
            return Some((index, unquote(rest)));
        }
    }
    None
}

/// The `key: value` rows nested under the row at `parent`, which sits at `col`.
pub(crate) fn children(rows: &[&str], parent: usize, col: usize) -> Vec<Pair> {
    let mut found = Vec::new();
    let mut child_col: Option<usize> = None;
    for index in parent.saturating_add(1)..rows.len() {
        let row = row_at(rows, index);
        if quiet(row) {
            continue;
        }
        let ind = indent(row);
        if ind <= col {
            break;
        }
        let first = *child_col.get_or_insert(ind);
        if ind == first
            && let Some((key, value)) = code(row).trim_start().split_once(':')
        {
            found.push((index, key.trim().to_owned(), unquote(value)));
        }
    }
    found
}

/// The `- item` rows nested under the row at `parent`, which sits at `col`.
pub(crate) fn items(rows: &[&str], parent: usize, col: usize) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let mut item_col: Option<usize> = None;
    for index in parent.saturating_add(1)..rows.len() {
        let row = row_at(rows, index);
        if quiet(row) {
            continue;
        }
        let ind = indent(row);
        if ind < col || (ind == col && !row.trim_start().starts_with("- ")) {
            break;
        }
        let first = *item_col.get_or_insert(ind);
        if ind == first
            && let Some(item) = code(row).trim_start().strip_prefix("- ")
        {
            found.push((index, item.trim().to_owned()));
        }
    }
    found
}

/// The `with:` pairs of a step.
pub(crate) fn with_of(rows: &[&str], step: &Step) -> Vec<Pair> {
    match step_field(rows, step, "with") {
        Some((at, _value)) => children(rows, at, step.col),
        None => Vec::new(),
    }
}

/// The value of a `with:` key.
pub(crate) fn with_value(pairs: &[Pair], key: &str) -> Option<String> {
    pairs
        .iter()
        .find(|pair| pair.1 == key)
        .map(|pair| pair.2.clone())
}

// -- jobs ----------------------------------------------------------------

/// One job's rows.
pub(crate) struct Job {
    /// Its key.
    pub(crate) name: String,
    /// The row of its key.
    pub(crate) start: usize,
    /// One past its last row.
    pub(crate) end: usize,
}

/// The jobs of a workflow.
pub(crate) fn jobs_of(rows: &[&str]) -> Vec<Job> {
    let mut found: Vec<Job> = Vec::new();
    let mut inside = false;
    for (index, row) in rows.iter().enumerate() {
        if quiet(row) {
            continue;
        }
        let text = code(row);
        if indent(row) == 0 {
            inside = text.trim() == "jobs:";
            continue;
        }
        if inside
            && indent(row) == 2
            && let Some(key) = text.trim().strip_suffix(':')
        {
            if let Some(last) = found.last_mut() {
                last.end = index;
            }
            found.push(Job {
                name: key.to_owned(),
                start: index,
                end: rows.len(),
            });
        }
    }
    found
}

/// A job-level key (column 4) with its row.
pub(crate) fn job_field(rows: &[&str], job: &Job, key: &str) -> Option<(usize, String)> {
    for index in job.start.saturating_add(1)..job.end {
        let row = row_at(rows, index);
        if quiet(row) || indent(row) != 4 {
            continue;
        }
        if let Some(rest) = code(row)
            .trim_start()
            .strip_prefix(key)
            .and_then(|tail| tail.strip_prefix(':'))
        {
            return Some((index, unquote(rest)));
        }
    }
    None
}

/// The jobs a job lists in `needs:`, with the rows that list them.
pub(crate) fn needs_of(rows: &[&str], job: &Job) -> (Vec<String>, Option<(usize, usize)>) {
    let Some((at, value)) = job_field(rows, job, "needs") else {
        return (Vec::new(), None);
    };
    if value.is_empty() {
        let listed = items(rows, at, 4);
        let last = match listed.last() {
            Some(entry) => entry.0,
            None => at,
        };
        let names = listed.into_iter().map(|entry| unquote(&entry.1)).collect();
        return (names, Some((at, last.saturating_add(1))));
    }
    let names = match flow_list(&value) {
        Some(list) => list,
        None => vec![value],
    };
    (names, Some((at, at.saturating_add(1))))
}

/// The jobs a job waits for, directly or not, itself included.
pub(crate) fn closure(graph: &BTreeMap<String, Vec<String>>, job: &str) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut todo = vec![job.to_owned()];
    while let Some(next) = todo.pop() {
        if seen.insert(next.clone())
            && let Some(waits) = graph.get(&next)
        {
            todo.extend(waits.iter().cloned());
        }
    }
    seen
}

/// The `needs:` graph of one workflow's rows.
pub(crate) fn graph_of(rows: &[&str]) -> BTreeMap<String, Vec<String>> {
    jobs_of(rows)
        .iter()
        .map(|job| (job.name.clone(), needs_of(rows, job).0))
        .collect()
}
