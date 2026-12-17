//! Simple commands of a lexed script, and the exit status each can have.
//!
//! Rule 7 asks whether a command can fail. The answer comes from what the
//! command runs, not how it is spelled: `nice -n 5 /bin/true`, `sh -c 'exit 256'`
//! and `eval :` all exit 0, and are read through their wrapper, shell or `eval`.

use super::shell::{self, Op, Token, Word};

/// The commands that print and exit 0, so a `|| echo failed` reports the
/// failure and then swallows it.
const PRINTS: [&str; 2] = ["echo", "printf"];

/// The builtins that exit 0 whatever their operands.
const SUCCEEDS: [&str; 14] = [
    "true", ":", "export", "readonly", "local", "declare", "typeset", "unset", "set", "shopt",
    "trap", "alias", "unalias", "umask",
];

/// The words that run the command after them, each with its options that take
/// an argument, so `|| nice -n 5 true` is `|| true`.
const WRAPPERS: [(&str, &[&str]); 10] = [
    ("nice", &["-n"]),
    ("time", &[]),
    ("nohup", &[]),
    ("stdbuf", &["-i", "-o", "-e"]),
    ("env", &["-u", "-C", "-S"]),
    ("command", &[]),
    ("builtin", &[]),
    ("exec", &["-a"]),
    ("timeout", &["-s", "-k", "--signal", "--kill-after"]),
    (
        "sudo",
        &["-u", "-g", "-h", "-p", "-C", "-D", "-r", "-t", "-U"],
    ),
];

/// The shells whose `-c` script is judged as the command it runs.
const SHELLS: [&str; 5] = ["sh", "bash", "dash", "zsh", "ksh"];

/// The reserved words that open a compound command. Its status is its own last
/// command's, which is not followed, so it reads as one that cannot fail.
const COMPOUNDS: [&str; 6] = ["if", "case", "for", "while", "until", "select"];

/// How deep `sh -c` and `eval` are followed; deeper reads as cannot fail.
const MAX_DEPTH: usize = 8;

/// What a command's exit status can be.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Status {
    /// It can exit non-zero.
    Fails,
    /// It exits 0 whatever happens.
    Succeeds,
    /// It prints and exits 0.
    Prints,
}

/// `items` from `start` on; empty past the end.
pub(super) fn from<T>(items: &[T], start: usize) -> &[T] {
    match items.get(start..) {
        Some(rest) => rest,
        None => &[],
    }
}

/// `items` before `end`; all of them when `end` is past the end.
pub(super) fn upto<T>(items: &[T], end: usize) -> &[T] {
    match items.get(..end) {
        Some(head) => head,
        None => items,
    }
}

/// The last `/`-separated part of `text`: `true` names one command in any directory.
fn leaf(text: &str) -> &str {
    match text.rsplit_once('/') {
        Some((_, last)) => last,
        None => text,
    }
}

/// The variable `word` assigns, if it is an assignment (`NAME=value`, `NAME+=value`).
pub(super) fn assigned(word: &Word) -> Option<&str> {
    let (head, _) = word.text.split_once('=')?;
    let name = match head.strip_suffix('+') {
        Some(name) => name,
        None => head,
    };
    let mut chars = name.chars();
    let first = chars.next()?;
    let valid = (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_');
    valid.then_some(name)
}

/// Whether `text` is a count or a duration (`9`, `1.5m`), the operand of `nice` or `timeout`.
fn is_duration(text: &str) -> bool {
    let number = text.trim_end_matches(['s', 'm', 'h', 'd']);
    !number.is_empty() && number.chars().all(|ch| ch.is_ascii_digit() || ch == '.')
}

/// The non-empty simple commands of `tokens` in order, each redirect and its
/// target set aside.
pub(super) fn commands(tokens: &[Token]) -> Vec<Vec<&Word>> {
    let mut found: Vec<Vec<&Word>> = Vec::new();
    let mut rest = tokens;
    while !rest.is_empty() {
        let (words, used) = simple(rest);
        if !words.is_empty() {
            found.push(words);
        }
        rest = from(rest, used.saturating_add(1));
    }
    found
}

/// The words of the simple command at the start of `tokens`.
pub(super) fn command_at(tokens: &[Token]) -> Vec<&Word> {
    simple(tokens).0
}

/// The words of the simple command at the start of `tokens`, a redirect and
/// its target set aside, and the index of the operator that ends it.
fn simple(tokens: &[Token]) -> (Vec<&Word>, usize) {
    let mut words = Vec::new();
    let mut target = false;
    for (index, token) in tokens.iter().enumerate() {
        match *token {
            Token::Op(Op::Redirect) => target = true,
            Token::Op(_) => return (words, index),
            Token::Word(_) if target => target = false,
            Token::Word(ref word) => words.push(word),
        }
    }
    (words, tokens.len())
}

/// The command name of `words` and its operands, once its assignments are set aside.
pub(super) fn name_of<'list, 'word>(
    words: &'list [&'word Word],
) -> Option<(&'word str, &'list [&'word Word])> {
    let start = words.iter().position(|word| assigned(word).is_none())?;
    let (first, rest) = from(words, start).split_first()?;
    Some((leaf(&first.text), rest))
}

/// Whether `words` runs `name`.
pub(super) fn runs(words: &[&Word], name: &str) -> bool {
    name_of(words).is_some_and(|found| found.0 == name)
}

/// The operands of a wrapper named `name` once its options and their arguments
/// are set aside: what is left is the command it runs.
fn unwrapped<'list, 'word>(
    name: &str,
    takes: &[&str],
    operands: &'list [&'word Word],
) -> &'list [&'word Word] {
    let mut rest = operands;
    while let Some((word, tail)) = rest.split_first() {
        let text = word.text.as_str();
        rest = if text == "--" {
            return tail;
        } else if text.len() > 1 && text.starts_with('-') {
            if takes.contains(&text) {
                from(tail, 1)
            } else {
                tail
            }
        } else if (name == "env" && assigned(word).is_some())
            || (matches!(name, "nice" | "timeout") && is_duration(text))
        {
            tail
        } else {
            return rest;
        };
    }
    rest
}

/// The status of the simple command `words`; `depth` bounds the `sh -c` and
/// `eval` scripts followed.
pub(super) fn status(words: &[&Word], depth: usize) -> Status {
    let substituted = words.iter().any(|word| word.text.contains("$()"));
    let Some(first) = words.iter().find(|word| assigned(word).is_none()) else {
        return if substituted {
            Status::Fails
        } else {
            Status::Succeeds
        };
    };
    if first.dynamic {
        return Status::Fails;
    }
    if first.keyword && (first.text == "!" || COMPOUNDS.contains(&first.text.as_str())) {
        return Status::Succeeds;
    }
    let Some((name, operands)) = name_of(words) else {
        return Status::Succeeds;
    };
    if let Some(&(_, takes)) = WRAPPERS.iter().find(|wrapper| wrapper.0 == name) {
        let looks_up = name == "command"
            && operands
                .first()
                .is_some_and(|word| matches!(word.text.as_str(), "-v" | "-V"));
        if looks_up {
            return Status::Fails;
        }
        return status(unwrapped(name, takes, operands), depth);
    }
    if SHELLS.contains(&name) {
        return shell_c(operands, depth);
    }
    match name {
        "eval" => {
            let text: Vec<&str> = operands.iter().map(|word| word.text.as_str()).collect();
            script_status(&text.join(" "), depth)
        }
        "exit" | "return" => exit_status(operands.first().copied()),
        "test" | "[" | "[[" => {
            if operands.iter().any(|word| word.dynamic) {
                Status::Fails
            } else {
                Status::Succeeds
            }
        }
        "wait" if operands.is_empty() => Status::Succeeds,
        _ if PRINTS.contains(&name) => Status::Prints,
        _ if SUCCEEDS.contains(&name) => Status::Succeeds,
        _ => Status::Fails,
    }
}

/// The status of `sh -c <script>`: the script's last command's, or one that
/// can fail when the shell runs a file or a script filled at run time.
fn shell_c(operands: &[&Word], depth: usize) -> Status {
    let mut rest = operands;
    let mut script_flag = false;
    while let Some((word, tail)) = rest.split_first() {
        let text = word.text.as_str();
        if text == "-o" || text == "+o" {
            rest = from(tail, 1);
        } else if text.len() > 1 && (text.starts_with('-') || text.starts_with('+')) {
            script_flag |= text.starts_with('-') && !text.starts_with("--") && text.contains('c');
            rest = tail;
        } else {
            break;
        }
    }
    match rest.first() {
        Some(script) if script_flag && !script.dynamic => script_status(&script.text, depth),
        Some(_) | None => Status::Fails,
    }
}

/// The status of a script given as text: its last command's.
fn script_status(text: &str, depth: usize) -> Status {
    if depth >= MAX_DEPTH {
        return Status::Succeeds;
    }
    let lexed = shell::lex(text);
    let Some(top) = lexed.scripts.first() else {
        return Status::Succeeds;
    };
    if lexed.too_deep {
        return Status::Succeeds;
    }
    match commands(top).last() {
        Some(last) => status(last, depth.saturating_add(1)),
        None => Status::Succeeds,
    }
}

/// The status of `exit` or `return` with `code`: none passes the failed status
/// on, and so does `$?`; a literal is its value mod 256; any other run-time
/// value cannot be read, so it counts as one that exits 0.
fn exit_status(code: Option<&Word>) -> Status {
    let Some(code) = code else {
        return Status::Fails;
    };
    if code.dynamic {
        return if code.text == "$?" {
            Status::Fails
        } else {
            Status::Succeeds
        };
    }
    match code.text.parse::<i64>() {
        Ok(value) if value.checked_rem_euclid(256) == Some(0) => Status::Succeeds,
        Ok(_) | Err(_) => Status::Fails,
    }
}

/// Whether `words` is `exit` or `return` with a literal non-zero code, or `false`.
pub(super) fn fails_loudly(words: &[&Word]) -> bool {
    match name_of(words) {
        Some(("exit" | "return", operands)) => operands
            .first()
            .is_some_and(|code| !code.dynamic && exit_status(Some(code)) == Status::Fails),
        Some(("false", _)) => true,
        Some(_) | None => false,
    }
}
