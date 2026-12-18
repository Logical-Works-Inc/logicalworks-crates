//! Where a failed check's status can be dropped on its way to the step's: a
//! `||` fallback that can exit 0, a check inside `$( )` or backticks whose
//! status the command discards, and a `trap` whose handler exits 0. What the
//! gate cannot prove otherwise it refuses.

use super::super::command::{
    Defs, Status, assigned, cannot_succeed, command_at, commands, from, group, name_of, pieces,
    resolved, status, upto,
};
use super::super::errexit::{compound, is_test, shown};
use super::super::shell::{self, OPENERS, Op, PROCESS, Token, Word};

/// The commands that only produce data. A `||` after one, a `$( )` made of
/// them and a loop that runs while `read` takes a line, is no swallow of a gate
/// check.
pub(super) const DATA: [&str; 13] = [
    "read",
    "date",
    "seq",
    "wc",
    "jq",
    "tr",
    "printf",
    "echo",
    "sha256sum",
    "uname",
    "basename",
    "dirname",
    "cat",
];

/// The reserved words that open, close or head a compound command: not a
/// command that runs anything.
pub(super) const COMPOUND: [&str; 9] = [
    "for", "while", "until", "case", "select", "in", "fi", "done", "esac",
];

/// `words` without the reserved words (`if`, `then`, `!`...) before its command.
pub(super) fn trimmed<'list, 'word>(words: &'list [&'word Word]) -> &'list [&'word Word] {
    let skip = words
        .iter()
        .take_while(|word| word.keyword && OPENERS.contains(&word.text.as_str()))
        .count();
    from(words, skip)
}

/// Whether `words` makes data or tests it, so its failure is no check's.
pub(super) fn is_data(words: &[&Word]) -> bool {
    is_test(words)
        || match name_of(words) {
            Some((name, _)) => DATA.contains(&name),
            None => words.iter().all(|word| word.subs.is_empty()),
        }
}

/// Whether `words` can end the shell or its function with status 0: an `exit`
/// or `return` that is not a failure, `eval`, `source`, `.` or `exec`, or a
/// call to a function of `defs` that can.
fn may_leave(words: &[&Word], defs: &Defs<'_>) -> bool {
    match name_of(trimmed(words)) {
        Some(("exit" | "return", _)) => !cannot_succeed(trimmed(words), defs, false),
        Some(("eval" | "source" | "." | "exec", _)) => true,
        Some((called, _)) => defs.may_exit(called, &mut Vec::new()),
        None => false,
    }
}

/// What the `||` fallback starting at `rest` runs if it can exit 0: a group's
/// commands count, so `{ exit 0; false; }` and `{ true; }` both do.
fn leaves_zero(rest: &[Token], defs: &Defs<'_>) -> Option<String> {
    let rest = match rest
        .iter()
        .position(|token| token.op() != Some(Op::Newline))
    {
        Some(start) => from(rest, start),
        None => rest,
    };
    if rest.first().and_then(Token::op) != Some(Op::Open) {
        let words = command_at(rest);
        return (!cannot_succeed(&words, defs, true)).then(|| shown(&words));
    }
    let mut inside = commands(group(rest));
    let Some(last) = inside.pop() else {
        return Some("an empty group".to_owned());
    };
    if let Some(early) = inside.iter().find(|words| may_leave(words, defs)) {
        return Some(shown(early));
    }
    (!cannot_succeed(trimmed(&last), defs, inside.is_empty())).then(|| shown(trimmed(&last)))
}

/// Whether the newline at `tokens[index]` continues a list an operator left open.
fn continues(tokens: &[Token], index: usize) -> bool {
    index
        .checked_sub(1)
        .and_then(|before| tokens.get(before))
        .and_then(Token::op)
        .is_some_and(|op| matches!(op, Op::And | Op::Or | Op::Pipe))
}

/// The first `||` in `tokens` after a gate check whose fallback can exit 0, a
/// function `defs` holds being judged by its body. A list of tests and data
/// commands has no check to swallow (`test -f a || test -f b`).
pub(super) fn fallbacks(tokens: &[Token], defs: &Defs<'_>) -> Option<String> {
    let mut start = 0_usize;
    for (index, token) in tokens.iter().enumerate() {
        match token.op() {
            Some(Op::Or) => {
                let list = commands(from(upto(tokens, index), start));
                let exempt = !list.is_empty() && list.iter().all(|words| is_data(trimmed(words)));
                if !exempt
                    && let Some(ran) = leaves_zero(from(tokens, index.saturating_add(1)), defs)
                {
                    return Some(format!("it ends in `|| {ran}`"));
                }
            }
            Some(Op::Semi | Op::Background | Op::CaseEnd | Op::Open | Op::Close) => {
                start = index.saturating_add(1);
            }
            Some(Op::Newline) if !continues(tokens, index) => start = index.saturating_add(1),
            Some(Op::Newline | Op::And | Op::Pipe | Op::Redirect) | None => {}
        }
    }
    None
}

/// The first command of `scripts` that takes a `$( )`, backtick, `<( )` or
/// `>( )` whose status it discards and that runs something other than data.
/// Only an assignment passes the last `$( )`'s status on; a test reads only
/// the output, so a check it runs there fails into an empty string.
pub(super) fn discarded(scripts: &[Vec<Token>], defs: &Defs<'_>) -> Option<String> {
    scripts.iter().find_map(|script| {
        commands(script).into_iter().find_map(|line| {
            let words = trimmed(&line);
            let assigns = words.iter().all(|word| assigned(word).is_some());
            let keeps = if assigns {
                words
                    .iter()
                    .rev()
                    .find(|word| !word.subs.is_empty())
                    .filter(|word| !word.text.contains(PROCESS))
                    .and_then(|word| word.subs.last())
                    .copied()
                    .filter(|sub| {
                        scripts
                            .get(*sub)
                            .is_some_and(|body| one_pipeline(body, defs))
                    })
            } else {
                None
            };
            words
                .iter()
                .flat_map(|word| word.subs.iter().copied())
                .filter(|sub| Some(*sub) != keeps)
                .find_map(|sub| {
                    let body = commands(scripts.get(sub)?);
                    let check = body.iter().map(|inner| trimmed(inner)).find(|inner| {
                        !is_data(inner)
                            && !inner.first().is_some_and(|word| {
                                word.keyword && COMPOUND.contains(&word.text.as_str())
                            })
                    })?;
                    Some(format!(
                        "it runs `{}` inside `$( )` in `{}`, which discards its status",
                        shown(check),
                        shown(words)
                    ))
                })
        })
    })
}

/// Whether `body` is one pipeline of simple commands, so its status is its
/// last command's (with pipefail, any command's). Bash runs `$( )` without
/// errexit, so a check before `;`, `&&` or a newline there is never read, and
/// a function of `defs` called there runs its whole body that way.
fn one_pipeline(body: &[Token], defs: &Defs<'_>) -> bool {
    let mut parts = pieces(body);
    parts.retain(|piece| !piece.0.is_empty());
    if parts.iter().any(|piece| defs.defines(trimmed(&piece.0))) {
        return false;
    }
    let compound = body.iter().filter_map(Token::word).any(|word| {
        word.keyword
            && (OPENERS.contains(&word.text.as_str()) || COMPOUND.contains(&word.text.as_str()))
    });
    let piped = parts
        .iter()
        .rev()
        .skip(1)
        .all(|piece| piece.1 == Some(Op::Pipe));
    !compound && piped
}

/// The first check in `condition` whose failure bash only reads as false.
fn check_in<'tokens>(condition: &'tokens [Token], defs: &Defs<'_>) -> Option<Vec<&'tokens Word>> {
    commands(condition).into_iter().find(|words| {
        let words = trimmed(words);
        !is_data(words) && status(words, 0, defs) == Status::Fails
    })
}

/// Why a check in an `if`, `while` or `until` condition can fail with the step
/// green, if one can. Bash reads a condition's status only to pick a branch or
/// end a loop, so a check there reaches the step only as the lone negated
/// command of an `if !`, whose block `reporting_if` holds to ending loudly. A
/// loop that retries a check until it passes ends green after it failed.
pub(super) fn conditioned(top: &[Token], defs: &Defs<'_>) -> Option<String> {
    top.iter().enumerate().find_map(|(index, token)| {
        let kind = token.word().filter(|word| word.keyword)?.text.as_str();
        if !matches!(kind, "if" | "while" | "until") {
            return None;
        }
        compound(top, index)
            .conditions
            .iter()
            .find_map(|condition| {
                let check = check_in(condition, defs)?;
                let negated = condition
                    .iter()
                    .find(|token| token.op() != Some(Op::Newline))
                    .and_then(Token::word)
                    .is_some_and(|word| word.keyword && word.text == "!")
                    && commands(condition).len() == 1;
                let reaches = kind == "if" && negated;
                (!reaches).then(|| {
                    format!(
                        "bash reads `{}` in an `{kind}` condition only to choose what runs next",
                        shown(trimmed(&check))
                    )
                })
            })
    })
}

/// Why `handler`, a trap's action, can end the shell with status 0, if it can.
fn handler_exits(handler: &Word, defs: &Defs<'_>) -> Option<&'static str> {
    if handler.dynamic {
        return Some("is filled in at run time");
    }
    let lexed = shell::lex(&handler.text);
    if lexed.too_deep || lexed.unreadable {
        return Some("the gate does not read whole");
    }
    let top = lexed.scripts.first()?;
    commands(top)
        .iter()
        .any(|words| may_leave(words, defs))
        .then_some("can exit 0")
}

/// The first `trap` in `all` whose handler can end the shell with status 0, so
/// a failed check ends green; one that only cleans up or reports leaves the
/// failed status alone.
pub(super) fn trapped(all: &[Vec<&Word>], defs: &Defs<'_>) -> Option<String> {
    all.iter().find_map(|words| {
        let (name, operands) = resolved(words)?;
        if name != "trap" {
            return None;
        }
        let action = operands
            .iter()
            .find(|word| !word.text.starts_with('-') || word.text == "-")?;
        if action.text.is_empty() || action.text == "-" {
            return None;
        }
        handler_exits(action, defs)
            .map(|why| format!("it sets `trap {}` whose handler {why}", action.text))
    })
}
