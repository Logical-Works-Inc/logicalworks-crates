//! `exit` with a code the shell fills in at run time. A step may end that way
//! only when the code is provably the failed status: `$?` right after a check,
//! a variable the body assigns only literal integers of which one is non-zero,
//! or the sum of variables that each capture one check's `$?` and cover every
//! check of the body. Anything else (`exit "${X:-0}"`, `exit $code`) can be 0.

use super::super::command::{Defs, Status, assigned, resolved, status};
use super::super::errexit::{is_test, shown};
use super::super::shell::Word;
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
