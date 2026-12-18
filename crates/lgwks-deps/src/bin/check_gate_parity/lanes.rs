//! Reading the lane table the parity check holds the workflow to: its
//! `[toolchain]` and `[[lane]]` entries.
//!
//! It is not a general TOML parser. It reads exactly the constructs the file
//! uses, and the parity check's own mutation tests are what show a missed
//! construct: a reader that dropped a lane would fail them.

/// One `[[lane]]` entry of the lane table.
pub(super) struct Lane {
    /// The stable lane name.
    pub(super) id: String,
    /// The surfaces the lane belongs to: `local`, `ci`, or both.
    pub(super) surfaces: Vec<String>,
    /// The exact shell command, if the lane carries one.
    pub(super) command: Option<String>,
    /// The name of a check implemented inside the coordinator.
    pub(super) builtin: Option<String>,
    /// The workflow step that runs the lane.
    pub(super) ci_step: Option<String>,
    /// The workflow job that runs the lane as unnamed steps.
    pub(super) ci_job: Option<String>,
}

/// The lane table.
pub(super) struct Manifest {
    /// `[toolchain] rust`, or empty when absent.
    pub(super) rust: String,
    /// `[toolchain] release`, the stable toolchain release jobs pin, or empty
    /// when absent.
    pub(super) release: String,
    /// Every lane, in order.
    pub(super) lanes: Vec<Lane>,
}

/// Where the lane reader is.
enum Table {
    /// Before any table, or in one the check does not read.
    Other,
    /// Inside `[toolchain]`.
    Toolchain,
    /// Inside the latest `[[lane]]`.
    Lane,
}

/// A TOML basic string's text from `raw` (escapes undone), with line
/// continuations folded for the multi-line form.
fn unescape(raw: &str, multiline: bool) -> String {
    let mut out = String::new();
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some('\n') if multiline => {
                while chars.peek().is_some_and(|next| next.is_whitespace()) {
                    chars.next();
                }
            }
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// The text of a one-line basic string at the front of `rest` (after its opening
/// quote), and what follows it.
fn basic_string(rest: &str) -> Option<(String, &str)> {
    let mut escaped = false;
    for (index, ch) in rest.char_indices() {
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            let body = rest.get(..index)?;
            let after = rest.get(index.saturating_add(1)..)?;
            return Some((unescape(body, false), after));
        }
    }
    None
}

/// The byte index of an unescaped closing `"""` in `text`.
fn closing_triple(text: &str) -> Option<usize> {
    let mut escaped = false;
    for (index, ch) in text.char_indices() {
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' && text.get(index..)?.starts_with("\"\"\"") {
            return Some(index);
        }
    }
    None
}

/// The byte index of the closing `'''` of a literal string, which has no escapes.
fn closing_literal(text: &str) -> Option<usize> {
    text.find("'''")
}

/// The kind of multi-line string being read.
#[derive(Clone, Copy)]
enum Multiline {
    /// `"""`: escapes apply.
    Basic,
    /// `'''`: the text is taken as written.
    Literal,
}

/// The strings a multi-line string holds, starting after its opening quotes.
fn read_multiline(lines: &[&str], cursor: &mut usize, after: &str, kind: Multiline) -> Vec<String> {
    let close = match kind {
        Multiline::Basic => closing_triple,
        Multiline::Literal => closing_literal,
    };
    let mut body = String::new();
    let mut current = after;
    loop {
        if let Some(end) = close(current) {
            if let Some(piece) = current.get(..end) {
                body.push_str(piece);
            }
            break;
        }
        body.push_str(current);
        body.push('\n');
        *cursor = cursor.saturating_add(1);
        match lines.get(*cursor) {
            Some(next) => current = next,
            None => break,
        }
    }
    let trimmed = match body.strip_prefix('\n') {
        Some(rest) => rest,
        None => &body,
    };
    match kind {
        Multiline::Basic => vec![unescape(trimmed, true)],
        Multiline::Literal => vec![trimmed.to_owned()],
    }
}

/// The strings of an array that starts at `first`, which may continue over lines.
fn read_array(lines: &[&str], cursor: &mut usize, first: &str) -> Vec<String> {
    let mut strings = Vec::new();
    let mut current = first;
    loop {
        let mut rest = current;
        while let Some(open) = rest.find('"') {
            let Some(tail) = rest.get(open.saturating_add(1)..) else {
                break;
            };
            match basic_string(tail) {
                Some((text, after)) => {
                    strings.push(text);
                    rest = after;
                }
                None => break,
            }
        }
        if current.contains(']') {
            break;
        }
        *cursor = cursor.saturating_add(1);
        match lines.get(*cursor) {
            Some(next) => current = next,
            None => break,
        }
    }
    strings
}

/// Reads the value after `=` on `lines[*cursor]`, advancing `cursor` past every
/// line a multi-line string or array consumes. Non-string values read as none.
fn read_value(lines: &[&str], cursor: &mut usize, first: &str) -> Vec<String> {
    let first = first.trim_start();
    if let Some(after) = first.strip_prefix("\"\"\"") {
        return read_multiline(lines, cursor, after, Multiline::Basic);
    }
    if let Some(after) = first.strip_prefix("'''") {
        return read_multiline(lines, cursor, after, Multiline::Literal);
    }
    if let Some(after) = first.strip_prefix('\'') {
        return match after.find('\'').and_then(|end| after.get(..end)) {
            Some(text) => vec![text.to_owned()],
            None => Vec::new(),
        };
    }
    if let Some(after) = first.strip_prefix('"') {
        return match basic_string(after) {
            Some((text, _)) => vec![text],
            None => Vec::new(),
        };
    }
    if first.starts_with('[') {
        return read_array(lines, cursor, first);
    }
    Vec::new()
}

/// Reads `[toolchain] rust` and `release`, and every `[[lane]]` of the lane table.
pub(super) fn read_manifest(text: &str) -> Manifest {
    let lines: Vec<&str> = text.lines().collect();
    let mut manifest = Manifest {
        rust: String::new(),
        release: String::new(),
        lanes: Vec::new(),
    };
    let mut table = Table::Other;
    let mut cursor = 0_usize;
    while let Some(line) = lines.get(cursor) {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            cursor = cursor.saturating_add(1);
            continue;
        }
        if trimmed == "[[lane]]" {
            manifest.lanes.push(Lane {
                id: String::new(),
                surfaces: vec!["local".to_owned()],
                command: None,
                builtin: None,
                ci_step: None,
                ci_job: None,
            });
            table = Table::Lane;
            cursor = cursor.saturating_add(1);
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            table = if trimmed == "[toolchain]" {
                Table::Toolchain
            } else {
                Table::Other
            };
            cursor = cursor.saturating_add(1);
            continue;
        }
        let Some((key, value_text)) = trimmed.split_once('=') else {
            cursor = cursor.saturating_add(1);
            continue;
        };
        let key = key.trim();
        let strings = read_value(&lines, &mut cursor, value_text);
        let first = strings.first().cloned();
        match table {
            Table::Toolchain if key == "rust" => {
                if let Some(rust) = first {
                    manifest.rust = rust;
                }
            }
            Table::Toolchain if key == "release" => {
                if let Some(release) = first {
                    manifest.release = release;
                }
            }
            Table::Lane => {
                if let Some(lane) = manifest.lanes.last_mut() {
                    match key {
                        "id" => {
                            if let Some(id) = first {
                                lane.id = id;
                            }
                        }
                        "surfaces" => {
                            lane.surfaces = strings
                                .iter()
                                .flat_map(|text| text.split_whitespace())
                                .map(str::to_owned)
                                .collect();
                        }
                        "command" => lane.command = first,
                        "builtin" => lane.builtin = first,
                        "ci_step" => lane.ci_step = first,
                        "ci_job" => lane.ci_job = first,
                        _ => {}
                    }
                }
            }
            Table::Toolchain | Table::Other => {}
        }
        cursor = cursor.saturating_add(1);
    }
    manifest
}
