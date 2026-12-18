//! `exit` with a code the shell fills in at run time. A step may end that way
//! only when the code is provably the failed status: `$?` right after a check,
//! a variable the body assigns only literal integers of which one is non-zero,
//! or the sum of variables that each capture one check's `$?` and cover every
//! check of the body. Anything else (`exit "${X:-0}"`, `exit $code`) can be 0.

use super::super::command::{Defs, Status, assigned, commands, from, resolved, status};
use super::super::errexit::{is_test, shown};
use super::super::shell::{OPENERS, Op, Token, Word};
use super::swallow::{COMPOUND, trimmed};

/// Whether `text` is a variable name.
fn is_name(text: &str) -> bool {
    let mut chars = text.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

/// The variable `text` names, written `$name` or `${name}`.
fn expansion(text: &str) -> Option<&str> {
    let rest = text.strip_prefix('$')?;
    let name = match rest.strip_prefix('{') {
        Some(braced) => braced.strip_suffix('}')?,
        None => rest,
    };
    is_name(name).then_some(name)
}

/// The variables an exit code reads when it is one variable or a sum of
/// variables and integers (`$((first + second))`); none for any other spelling.
fn names(code: &str) -> Option<Vec<&str>> {
    let Some(sum) = code
        .strip_prefix("$((")
        .and_then(|rest| rest.strip_suffix("))"))
    else {
        return expansion(code).map(|name| vec![name]);
    };
    let mut found = Vec::new();
    for part in sum.split(['+', ' ']).filter(|part| !part.is_empty()) {
        if part.chars().all(|ch| ch.is_ascii_digit()) {
            continue;
        }
        let name = match part.strip_prefix('$') {
            Some(_) => expansion(part)?,
            None => is_name(part).then_some(part)?,
        };
        found.push(name);
    }
    (!found.is_empty()).then_some(found)
}

/// Every word of `all` that assigns `name`.
fn assignments<'all>(all: &[Vec<&'all Word>], name: &str) -> Vec<&'all Word> {
    all.iter()
        .flatten()
        .copied()
        .filter(|word| assigned(word) == Some(name))
        .collect()
}

/// Whether each of `names` is assigned only integer literals, one non-zero,
/// and the body never turns errexit off, so a literal assigned on failure is
/// what the step exits with (a counter set to 1 where a check failed).
fn literal(names: &[&str], all: &[Vec<&Word>], errexit_off: bool) -> bool {
    !errexit_off
        && names.iter().all(|name| {
            let words = assignments(all, name);
            let values: Vec<&str> = words
                .iter()
                .filter_map(|word| word.text.split_once('=').map(|pair| pair.1))
                .collect();
            let appended = words.iter().any(|word| word.text.contains("+="));
            !appended
                && !words.is_empty()
                && words.iter().all(|word| !word.dynamic)
                && values
                    .iter()
                    .all(|value| !value.is_empty() && value.chars().all(|ch| ch.is_ascii_digit()))
                && values.iter().any(|value| value.chars().any(|ch| ch != '0'))
        })
}

/// Whether `words` is a command that runs (a check, if it can fail), not a
/// test, an `exit`, a compound command's keyword or an assignment.
fn is_check(words: &[&Word], defs: &Defs<'_>) -> bool {
    let words = trimmed(words);
    let keyword = words
        .first()
        .is_some_and(|word| word.keyword && COMPOUND.contains(&word.text.as_str()));
    let leaves = matches!(resolved(words), Some(("exit" | "return", _)));
    !words.is_empty()
        && !keyword
        && !leaves
        && !is_test(words)
        && status(words, 0, defs) == Status::Fails
}

/// Whether each of `names` is assigned once, from `$?`, and every check of
/// `all` is followed at once by the capture of one of them.
fn captured(names: &[&str], all: &[Vec<&Word>], defs: &Defs<'_>) -> bool {
    let once = names.iter().all(|name| {
        matches!(assignments(all, name).as_slice(), [word] if word.text == format!("{name}=$?"))
    });
    let covered = all.iter().enumerate().all(|(index, words)| {
        !is_check(words, defs)
            || index
                .checked_add(1)
                .and_then(|next| all.get(next))
                .is_some_and(|next| {
                    matches!(next.as_slice(), [word]
                        if assigned(word).is_some_and(|name| names.contains(&name))
                            && word.text.ends_with("=$?"))
                })
    });
    once && covered
}

/// Whether `all[index]`, an `exit` that passes `$?` on, follows a command
/// whose status is a check's: the command before it, not a branch's first.
fn after_check(all: &[Vec<&Word>], index: usize, defs: &Defs<'_>) -> bool {
    let first = all
        .get(index)
        .is_some_and(|words| trimmed(words).len() == words.len());
    let before = index.checked_sub(1).and_then(|before| all.get(before));
    first
        && before.is_some_and(|words| {
            let words = trimmed(words);
            let keyword = words
                .first()
                .is_some_and(|word| word.keyword && COMPOUND.contains(&word.text.as_str()));
            !words.is_empty()
                && !keyword
                && (is_test(words) || status(words, 0, defs) == Status::Fails)
        })
}

/// The first `exit` of `all` whose code is not provably the failed status.
/// `errexit_off` is whether the body turns errexit off.
pub(super) fn dynamic_exit(
    all: &[Vec<&Word>],
    defs: &Defs<'_>,
    errexit_off: bool,
) -> Option<String> {
    all.iter().enumerate().find_map(|(index, words)| {
        let Some(("exit", operands)) = resolved(words) else {
            return None;
        };
        let proven = match operands.first() {
            None => after_check(all, index, defs),
            Some(code) if !code.dynamic => return None,
            Some(code) if code.text == "$?" => after_check(all, index, defs),
            Some(code) => names(&code.text)
                .is_some_and(|read| literal(&read, all, errexit_off) || captured(&read, all, defs)),
        };
        (!proven).then(|| {
            format!(
                "it ends in `{}`, a code the gate cannot show is non-zero after a failed check",
                shown(words)
            )
        })
    })
}

/// Whether `value` is a decimal exit code from 1 to 255: `exit` keeps a code
/// modulo 256, so 256 and longer spellings are not proven to fail.
fn failing_code(value: &str) -> bool {
    (1..=3).contains(&value.len())
        && value.bytes().all(|byte| byte.is_ascii_digit())
        && value.bytes().any(|byte| byte != b'0')
        && (value.len() < 3 || value <= "255")
}

/// Whether `token` is the reserved word `text`.
fn keyword(token: &Token, text: &str) -> bool {
    token
        .word()
        .is_some_and(|word| word.keyword && word.text == text)
}

/// Whether `word` is a reserved word where bash reads one: `Word::keyword`
/// marks every word in command position, `echo` and `failed=1` too.
fn reserved(word: &Word) -> bool {
    let text = word.text.as_str();
    word.keyword
        && (OPENERS.contains(&text)
            || COMPOUND.contains(&text)
            || ["function", "[[", "coproc"].contains(&text))
}

/// Whether the `then` arm of `block`, an `if !` that opens at `top[start]`,
/// leaves `name` non-zero in the step's own shell, so a final `exit "$name"`
/// fails. The arm is plain commands joined by `;` or newlines (no group,
/// subshell, function or nested block) whose last assignment to `name` is a
/// literal 1..255 in a command of assignments alone. Nothing after the `if`
/// outside the arm assigns `name`, no loop runs it again, and no command takes
/// `name` as an operand (`local`, `unset`, `read`, a prefix assignment).
pub(super) fn records(top: &[Token], start: usize, block: &[Token], name: &str) -> bool {
    let arm: Vec<&Token> = block
        .iter()
        .skip_while(|token| !keyword(token, "then"))
        .skip(1)
        .take_while(|token| !keyword(token, "else") && !keyword(token, "elif"))
        .collect();
    let plain_arm = arm.iter().all(|token| match **token {
        Token::Word(ref word) => !reserved(word),
        Token::Op(Op::Semi | Op::Newline) => true,
        Token::Op(_) => false,
    });
    let names_it = |word: &&Word| assigned(word) == Some(name);
    let looped = top.iter().any(|token| {
        ["for", "while", "until", "select"]
            .iter()
            .any(|loop_word| keyword(token, loop_word))
    });
    let after = from(top, start)
        .iter()
        .filter_map(Token::word)
        .filter(names_it)
        .count();
    let inside = arm
        .iter()
        .filter_map(|token| token.word())
        .filter(names_it)
        .count();
    // A command's leading reserved words (`then`, `do`, `!`) are not operands:
    // `then failed=1` is one piece that assigns alone.
    let operand = commands(top).iter().any(|words| {
        let mut own = words.iter().skip_while(|word| reserved(word));
        !own.clone().all(|word| assigned(word).is_some())
            && own.any(|word| names_it(word) || word.text == name)
    });
    let last = arm
        .iter()
        .filter_map(|token| token.word())
        .rfind(names_it)
        .and_then(|word| word.text.split_once('='))
        .is_some_and(|(_, value)| failing_code(value));
    plain_arm && !looped && after == inside && !operand && last
}
