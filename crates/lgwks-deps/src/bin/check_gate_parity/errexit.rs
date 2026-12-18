//! What bash's errexit lets a step run on after: the shell a step runs under,
//! and the failures `-e` ignores (bash(1), "set -e").
//!
//! GitHub runs `shell: bash` as `bash -eo pipefail {0}`, `sh` and the default
//! with `-e`, and a custom shell as written. Under `-e` a failure is ignored in
//! every element of an `&&` or `||` list but the last, in a `!` pipeline and in
//! an `if`, `while` or `until` condition; a compound command that returns such a
//! status does not exit either. So a check before `&&`, or after `!`, followed
//! by more commands leaves the step's status to those commands.

use super::command::{Defs, Status, command_at, from, leaf, name_of, runs, status, upto};
use super::shell::{Op, Token, Word};

/// The reserved words that open a compound command; `{` and `(` open one too.
const OPENERS: [&str; 6] = ["if", "case", "for", "while", "until", "select"];

/// The reserved words that close a compound command.
const ENDS: [&str; 3] = ["fi", "esac", "done"];

/// The reserved words that end a list inside a compound command.
const PARTS: [&str; 7] = ["then", "else", "elif", "do", "fi", "done", "esac"];

/// How a step's shell runs its script.
#[derive(Clone, Copy)]
pub(super) struct Flags {
    /// A failed command stops the script (`-e`).
    pub(super) errexit: bool,
    /// A pipe fails when any part fails.
    pub(super) pipefail: bool,
}

/// The flags GitHub runs `shell` with: `bash` is `bash -eo pipefail {0}`, `sh`
/// and the default are run with `-e`, and a custom shell has the options written
/// before `{0}` (the words after it are the script's arguments). None when it is
/// not bash or sh.
pub(super) fn shell_flags(shell: &str) -> Option<Flags> {
    match shell.trim() {
        "" | "sh" => {
            return Some(Flags {
                errexit: true,
                pipefail: false,
            });
        }
        "bash" => {
            return Some(Flags {
                errexit: true,
                pipefail: true,
            });
        }
        _ => {}
    }
    let mut words = shell.split_whitespace();
    if !matches!(leaf(words.next()?), "bash" | "sh") {
        return None;
    }
    let mut flags = Flags {
        errexit: false,
        pipefail: false,
    };
    let mut option = false;
    for word in words.take_while(|word| *word != "{0}") {
        if option {
            flags.errexit |= word == "errexit";
            flags.pipefail |= word == "pipefail";
            option = false;
        } else if word.starts_with('-') && !word.starts_with("--") {
            flags.errexit |= word.contains('e');
            option = word.ends_with('o');
        }
    }
    Some(flags)
}

/// Whether `words` is a `set` that turns on the option `name`, spelled
/// `-o name` or, when it has one, as the letter `letter` in a cluster.
pub(super) fn turns_on(words: &[&Word], letter: Option<char>, name: &str) -> bool {
    if !runs(words, "set") {
        return false;
    }
    let named = words.windows(2).any(|pair| {
        matches!(*pair, [flag, value]
            if flag.text.starts_with('-') && flag.text.contains('o') && value.text == name)
    });
    let cluster = letter.is_some_and(|letter| {
        words.iter().any(|word| {
            word.text.starts_with('-') && !word.text.starts_with("--") && word.text.contains(letter)
        })
    });
    named || cluster
}

/// How many and-or lists `top` runs one after another. Without errexit only
/// the last one's status is the step's.
pub(super) fn list_count(top: &[Token]) -> usize {
    let mut count = 0_usize;
    let mut open = false;
    let mut joined = false;
    for token in top {
        match token.op() {
            None => {
                if !open {
                    count = count.saturating_add(1);
                    open = true;
                }
                joined = false;
            }
            Some(Op::And | Op::Or | Op::Pipe) => joined = true,
            Some(Op::Newline) if joined => {}
            Some(Op::Semi | Op::Newline | Op::Background | Op::CaseEnd) => open = false,
            Some(Op::Open | Op::Close | Op::Redirect) => {}
        }
    }
    count
}

/// Whether `token` is one of the reserved words `words`.
fn keyword_in(token: &Token, words: &[&str]) -> bool {
    token
        .word()
        .is_some_and(|word| word.keyword && words.contains(&word.text.as_str()))
}

/// Whether `token` opens a compound command or a group.
fn opens(token: &Token) -> bool {
    token.op() == Some(Op::Open) || keyword_in(token, &OPENERS)
}

/// Whether `token` closes a compound command or a group.
fn closes(token: &Token) -> bool {
    token.op() == Some(Op::Close) || keyword_in(token, &ENDS)
}

/// The index of the token that ends the and-or list running through `top[at]`,
/// or none when a `||` joins it: rule 7 judges that fallback on its own.
fn list_end(top: &[Token], at: usize) -> Option<usize> {
    let mut depth = 0_usize;
    let mut joined = false;
    for (index, token) in top.iter().enumerate().skip(at.saturating_add(1)) {
        if depth == 0 {
            match token.op() {
                Some(Op::Or) => return None,
                Some(Op::And | Op::Pipe) => {
                    joined = true;
                    continue;
                }
                Some(Op::Newline) if joined => continue,
                Some(Op::Semi | Op::Newline | Op::Background | Op::CaseEnd | Op::Close) => {
                    return Some(index);
                }
                Some(Op::Open | Op::Redirect) | None => {}
            }
            if keyword_in(token, &PARTS) {
                return Some(index);
            }
        }
        joined = false;
        if opens(token) {
            depth = depth.saturating_add(1);
        } else if closes(token) {
            depth = depth.saturating_sub(1);
        }
    }
    Some(top.len())
}

/// The index of the `fi` or `esac` that closes the compound command whose
/// branch `top[at]` ends.
fn closing(top: &[Token], at: usize) -> usize {
    let mut depth = 0_usize;
    for (index, token) in top.iter().enumerate().skip(at.saturating_add(1)) {
        if closes(token) {
            if depth == 0 {
                return index;
            }
            depth = depth.saturating_sub(1);
        } else if opens(token) {
            depth = depth.saturating_add(1);
        }
    }
    top.len()
}

/// The index of the `esac` that closes the `case` whose arm `top[at]` ends. A
/// pattern's `)` reads as a close, so only `case` and `esac` are counted.
fn esac(top: &[Token], at: usize) -> usize {
    let mut depth = 0_usize;
    for (index, token) in top.iter().enumerate().skip(at.saturating_add(1)) {
        if keyword_in(token, &["esac"]) {
            if depth == 0 {
                return index;
            }
            depth = depth.saturating_sub(1);
        } else if keyword_in(token, &["case"]) {
            depth = depth.saturating_add(1);
        }
    }
    top.len()
}

/// The parts of the `if`, `while` or `until` that a reserved word opens.
pub(super) struct Compound<'tokens> {
    /// Each condition: after `if`, `elif`, `while` or `until`.
    pub(super) conditions: Vec<&'tokens [Token]>,
    /// Each block after `then` or `do`.
    pub(super) blocks: Vec<&'tokens [Token]>,
    /// The block after `else`, if there is one.
    pub(super) otherwise: Option<&'tokens [Token]>,
}

/// The parts of the compound command that `top[at]` opens. A `case` inside is
/// skipped whole, since its patterns' `)` read as closes.
pub(super) fn compound(top: &[Token], at: usize) -> Compound<'_> {
    let mut parts = Compound {
        conditions: Vec::new(),
        blocks: Vec::new(),
        otherwise: None,
    };
    let mut depth = 0_usize;
    let mut start = at.saturating_add(1);
    let mut part = "if";
    let mut index = start;
    while let Some(token) = top.get(index) {
        if depth == 0 && keyword_in(token, &PARTS) {
            let segment = from(upto(top, index), start);
            match part {
                "else" => parts.otherwise = Some(segment),
                "then" | "do" => parts.blocks.push(segment),
                _ => parts.conditions.push(segment),
            }
            let Some(word) = token.word() else {
                return parts;
            };
            if matches!(word.text.as_str(), "fi" | "done" | "esac") {
                return parts;
            }
            part = match word.text.as_str() {
                "then" => "then",
                "do" => "do",
                "else" => "else",
                _ => "if",
            };
            start = index.saturating_add(1);
        } else if keyword_in(token, &["case"]) {
            index = esac(top, index);
        } else if opens(token) {
            depth = depth.saturating_add(1);
        } else if closes(token) {
            depth = depth.saturating_sub(1);
        }
        index = index.saturating_add(1);
    }
    parts
}

/// Whether a command runs after the list that `top[end]` ends, so the step's
/// status is no longer that list's. A compound command hands a list's status
/// on to what follows it; an `&&` or `||` after it reads that status again,
/// and an `exit "$?"` next ends the step with it when `passes_on` (never
/// after a `!`, which inverts it). A loop body runs again after its last list.
fn runs_after(top: &[Token], end: usize, passes_on: bool) -> bool {
    let exits_with_status = |at: usize| {
        let word = |offset: usize| top.get(at.saturating_add(offset)).and_then(Token::word);
        word(0).is_some_and(|exit| exit.keyword && exit.text == "exit")
            && word(1).is_some_and(|code| code.text == "$?")
            && top
                .get(at.saturating_add(2))
                .is_none_or(|next| matches!(next.op(), Some(Op::Newline | Op::Semi)))
    };
    let mut at = end;
    while let Some(token) = top.get(at) {
        if keyword_in(token, &["done"]) {
            return true;
        }
        if keyword_in(token, &["else", "elif"]) {
            at = closing(top, at);
            continue;
        }
        if token.op() == Some(Op::CaseEnd) {
            at = esac(top, at);
            continue;
        }
        if closes(token) {
            let next = from(top, at.saturating_add(1))
                .iter()
                .find(|after| after.op() != Some(Op::Newline));
            if next
                .and_then(Token::op)
                .is_some_and(|op| matches!(op, Op::And | Op::Or))
            {
                return false;
            }
        } else if at != end && token.word().is_some() && !keyword_in(token, &PARTS) {
            return !(passes_on && exits_with_status(at));
        }
        at = at.saturating_add(1);
    }
    false
}

/// Whether a group, subshell or compound command ends just before `top[at]`,
/// its redirects set aside: `before` cannot see into one, and errexit ignores
/// every command in it.
fn hidden_before(top: &[Token], at: usize) -> bool {
    let mut end = at;
    while let (Some(target), Some(redirect)) = (end.checked_sub(1), end.checked_sub(2)) {
        let redirected = top.get(redirect).and_then(Token::op) == Some(Op::Redirect)
            && top.get(target).is_some_and(|token| token.word().is_some());
        if !redirected {
            break;
        }
        end = redirect;
    }
    end.checked_sub(1)
        .and_then(|prior| top.get(prior))
        .is_some_and(|left| {
            left.op() == Some(Op::Close)
                || left.word().is_some_and(|word| {
                    word.keyword && matches!(word.text.as_str(), "fi" | "done" | "esac")
                })
        })
}

/// The simple command that ends right before `top[at]`, its leading reserved
/// words (`then`, `do`, `else`, `time`) set aside.
fn before(top: &[Token], at: usize) -> Vec<&Word> {
    let head = upto(top, at);
    let start = match head
        .iter()
        .rposition(|token| token.op().is_some_and(|op| op != Op::Redirect))
    {
        Some(index) => index.saturating_add(1),
        None => 0,
    };
    let words = command_at(from(head, start));
    let skip = words
        .iter()
        .take_while(|word| {
            word.keyword && matches!(word.text.as_str(), "then" | "do" | "else" | "time")
        })
        .count();
    from(&words, skip).to_vec()
}

/// Whether `words` is a test (`test`, `[`, `[[`, `command -v`): a guard whose
/// failure only skips what follows `&&`.
pub(super) fn is_test(words: &[&Word]) -> bool {
    match name_of(words) {
        Some(("test" | "[" | "[[", _)) => true,
        Some(("command", operands)) => operands
            .first()
            .is_some_and(|word| matches!(word.text.as_str(), "-v" | "-V")),
        Some(_) | None => false,
    }
}

/// Why errexit lets `top` run on after a failed check, if it does: a command
/// that can fail before `&&`, or a `!` pipeline, outside a condition and with a
/// command after its list, or a group or compound command before `&&` or `||`
/// anywhere, function bodies included: [`status`] reads only a body's last
/// command.
pub(super) fn masked(top: &[Token], defs: &Defs<'_>) -> Option<String> {
    let mut conditions: Vec<bool> = Vec::new();
    for (index, token) in top.iter().enumerate() {
        let in_condition = conditions.contains(&true);
        if let Some(word) = token.word().filter(|word| word.keyword) {
            match word.text.as_str() {
                "if" | "while" | "until" => conditions.push(true),
                "for" | "select" | "case" => conditions.push(false),
                "elif" | "then" | "else" | "do" => {
                    if let Some(frame) = conditions.last_mut() {
                        *frame = word.text == "elif";
                    }
                }
                "fi" | "done" | "esac" => {
                    conditions.pop();
                }
                "!" if !in_condition
                    && list_end(top, index).is_some_and(|end| runs_after(top, end, false)) =>
                {
                    let negated = command_at(from(top, index.saturating_add(1)));
                    return Some(format!(
                        "errexit ignores the `! {}` pipeline, and the step runs on",
                        shown(&negated)
                    ));
                }
                _ => {}
            }
        }
        match token.op() {
            Some(Op::Open) => conditions.push(false),
            Some(Op::Close) => {
                conditions.pop();
            }
            Some(Op::And | Op::Or) if !in_condition && hidden_before(top, index) => {
                return Some(
                    "errexit ignores every command of a group or compound command before \
                     `&&` or `||`, and its status is only its last command's"
                        .to_owned(),
                );
            }
            Some(Op::And) if !in_condition => {
                let words = before(top, index);
                let checks = status(&words, 0, defs) == Status::Fails && !is_test(&words);
                if checks && list_end(top, index).is_some_and(|end| runs_after(top, end, true)) {
                    return Some(format!(
                        "errexit ignores a failed `{}` before `&&`, and the step runs on",
                        shown(&words)
                    ));
                }
            }
            Some(_) | None => {}
        }
    }
    None
}

/// The words joined as the report shows them.
pub(super) fn shown(words: &[&Word]) -> String {
    let text: Vec<&str> = words.iter().map(|word| word.text.as_str()).collect();
    if text.is_empty() {
        "a bare redirect".to_owned()
    } else {
        text.join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::super::command::Defs;
    use super::super::shell;
    use super::{list_count, masked, shell_flags};

    /// Why errexit lets `run` run on, judged as the top script.
    fn masks(run: &str) -> Option<String> {
        let lexed = shell::lex(run);
        let top = lexed.scripts.first()?;
        masked(top, &Defs::of(&lexed.scripts))
    }

    /// A check before `&&` or after `!` with more to run is masked; a test, a
    /// condition, a list that ends the step or hands its status to `exit "$?"`,
    /// and a `||` fallback are not.
    #[test]
    fn errexit_masks_only_what_it_ignores_with_more_to_run() {
        for run in [
            "cargo fmt --check && echo ok; echo done",
            "cargo fmt --check && cargo test\necho done",
            "! cargo fmt --check\necho done",
            "if x; then cargo fmt --check && y; fi\necho done",
            "cd crates && cargo fmt --check\ncargo test",
            "{ cargo fmt --check && y; }\necho done",
            "{ cargo fmt --check && y; } || exit 1",
            "f() { cargo fmt --check && x=1; y=2; }\nf\ncargo test",
            "f() { cargo fmt --check && y; }\nf",
            "cargo fmt --check && echo ok\ncat <<'EOF'\n\"\nEOF\nexit \"$?\"",
            "cargo fmt --check && y\nexit \"$?\" 2",
            "cargo fmt --check && y\nexit \"$?\" && true",
            "! cargo fmt --check\nexit \"$?\"",
            "for a in fmt test; do cargo \"$a\" --all -- --check && echo ok; done",
        ] {
            assert!(masks(run).is_some(), "{run:?}");
        }
        for run in [
            "echo start\ncargo fmt --check && cargo test",
            "[ -f Cargo.toml ] && cargo fmt --check\necho done",
            "command -v sccache && sccache --show-stats\necho done",
            "if [ -f a ] && cargo x; then y; fi\necho done",
            "while ! cargo x; do sleep 1; done\necho done",
            "cargo fmt --check && y || exit 1\necho done",
            "cargo fmt --check && y\nexit \"$?\"",
            "cargo fmt --check && y; exit $?",
            "if x; then cargo fmt --check && y; fi\nexit \"$?\"",
            "if x; then cargo fmt --check && y\nelse z\nfi",
            "case $a in\n  b) cargo fmt --check && y ;;\n  *) z ;;\nesac",
        ] {
            assert_eq!(masks(run), None, "{run:?}");
        }
    }

    /// GitHub's shells and the custom spellings read their own flags.
    #[test]
    fn a_shell_reads_the_flags_written_before_its_script() {
        let read = |shell: &str| shell_flags(shell).map(|flags| (flags.errexit, flags.pipefail));
        assert_eq!(read(""), Some((true, false)));
        assert_eq!(read("sh"), Some((true, false)));
        assert_eq!(read("bash"), Some((true, true)));
        assert_eq!(read("bash -eo pipefail {0}"), Some((true, true)));
        assert_eq!(read("bash --noprofile --norc -e {0}"), Some((true, false)));
        assert_eq!(read("bash {0} -o errexit"), Some((false, false)));
        assert_eq!(read("sh {0}"), Some((false, false)));
        assert_eq!(read("bash -o errexit -o pipefail {0}"), Some((true, true)));
        assert_eq!(read("pwsh"), None);
        assert_eq!(read("python {0}"), None);
    }

    /// Lists joined by `&&`, `||`, `|` or a line ending in one count once.
    #[test]
    fn lists_count_once_across_their_operators() {
        let count = |run: &str| shell::lex(run).scripts.first().map(|top| list_count(top));
        assert_eq!(count("a && b || c | d"), Some(1));
        assert_eq!(count("a &&\n  b\nc"), Some(2));
        assert_eq!(count("a; b & c"), Some(3));
    }
}
