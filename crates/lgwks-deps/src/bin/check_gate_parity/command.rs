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
pub(super) fn leaf(text: &str) -> &str {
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
    pieces(tokens)
        .into_iter()
        .map(|piece| piece.0)
        .filter(|words| !words.is_empty())
        .collect()
}

/// Each simple command the shell runs in a step body, its words joined and a
/// leading `if`, `then` or `!` dropped: under `!`, in a pipeline, in `$( )` or
/// backticks too. Rule 7, not parity, judges whether its failure fails the step.
pub(super) fn run_commands(run: &str) -> Vec<String> {
    let lexed = shell::lex(run);
    let opener = |word: &&&Word| word.keyword && shell::OPENERS.contains(&word.text.as_str());
    lexed
        .scripts
        .iter()
        .flat_map(|script| commands(script))
        .map(|words| {
            let texts: Vec<&str> = words
                .iter()
                .skip_while(opener)
                .map(|word| word.text.as_str())
                .collect();
            texts.join(" ")
        })
        .collect()
}

/// Every simple command of `tokens` in order, empty ones too, each with the
/// operator that ends it (none at the end of the text).
pub(super) fn pieces(tokens: &[Token]) -> Vec<(Vec<&Word>, Option<Op>)> {
    let mut found = Vec::new();
    let mut rest = tokens;
    while !rest.is_empty() {
        let (words, used) = simple(rest);
        found.push((words, rest.get(used).and_then(Token::op)));
        rest = from(rest, used.saturating_add(1));
    }
    found
}

/// The functions a script defines, each with its body's commands; a call
/// returns the status of the last.
pub(super) struct Defs<'tokens> {
    /// Each definition in order, `(name, commands)`; a later one replaces an earlier.
    bodies: Vec<(&'tokens str, Vec<Vec<&'tokens Word>>)>,
}

impl<'tokens> Defs<'tokens> {
    /// No functions: a fresh shell's.
    pub(super) const fn none() -> Self {
        Self { bodies: Vec::new() }
    }

    /// The functions `scripts` define, as `name () body` or `function name [()] body`.
    /// A body with no command is not one bash accepts, so it defines nothing.
    pub(super) fn of(scripts: &'tokens [Vec<Token>]) -> Self {
        let mut bodies = Vec::new();
        for tokens in scripts {
            for (index, token) in tokens.iter().enumerate() {
                if let Some((name, open)) = definition(tokens, index, token) {
                    let inside = commands(group(from(tokens, open)));
                    if !inside.is_empty() {
                        bodies.push((name, inside));
                    }
                }
            }
        }
        Self { bodies }
    }

    /// The commands of the body of the function named `name`, if one is defined.
    fn commands_of(&self, name: &str) -> Option<&[Vec<&'tokens Word>]> {
        self.bodies
            .iter()
            .rev()
            .find(|def| def.0 == name)
            .map(|def| def.1.as_slice())
    }

    /// The last command of the body of the function named `name`, if one is defined.
    fn body(&self, name: &str) -> Option<&[&'tokens Word]> {
        self.commands_of(name)?.last().map(Vec::as_slice)
    }

    /// Whether the function `name` can exit the shell with status 0 or return
    /// it, through its own `exit` or `return` or a function it calls. `seen`
    /// holds the functions already followed, each once, so a cycle ends.
    pub(super) fn may_exit<'name>(
        &'name self,
        name: &'name str,
        seen: &mut Vec<&'name str>,
    ) -> bool {
        let Some(body) = self.commands_of(name) else {
            return false;
        };
        if seen.contains(&name) {
            return false;
        }
        seen.push(name);
        body.iter()
            .enumerate()
            .any(|(index, words)| match name_of(words) {
                Some(("exit" | "return", operands)) => {
                    let carries = operands.first().is_none_or(|code| code.dynamic);
                    exit_status(operands.first().copied()) != Status::Fails
                        || (carries && index > 0)
                }
                Some((called, _)) => self.may_exit(called, seen),
                None => false,
            })
    }

    /// Each function the script defines, in order: its name and its body's commands.
    pub(super) fn bodies(&self) -> impl Iterator<Item = (&'tokens str, &[Vec<&'tokens Word>])> {
        self.bodies.iter().map(|def| (def.0, def.1.as_slice()))
    }

    /// Whether `words` calls a function this script defines.
    pub(super) fn defines(&self, words: &[&Word]) -> bool {
        name_of(words).is_some_and(|found| self.commands_of(found.0).is_some())
    }
}

/// The name a function definition starting at `token`, `tokens[index]`,
/// defines, and the index of its body's opening `{` or `(`.
fn definition<'tokens>(
    tokens: &'tokens [Token],
    index: usize,
    token: &'tokens Token,
) -> Option<(&'tokens str, usize)> {
    let (name, next) = definition_head(tokens, index, token)?;
    (tokens.get(next).and_then(Token::op) == Some(Op::Open)).then_some((name, next))
}

/// The name of a function `tokens` defines with a body that is no `{ }` or
/// `( )` group (`f() if ...; fi`), which [`Defs`] does not read.
pub(super) fn compound_bodied(tokens: &[Token]) -> Option<&str> {
    tokens.iter().enumerate().find_map(|(index, token)| {
        let (name, next) = definition_head(tokens, index, token)?;
        (tokens.get(next).and_then(Token::op) != Some(Op::Open)).then_some(name)
    })
}

/// The name a function definition starting at `token`, `tokens[index]`,
/// names, and the index of the first token of its body.
fn definition_head<'tokens>(
    tokens: &'tokens [Token],
    index: usize,
    token: &'tokens Token,
) -> Option<(&'tokens str, usize)> {
    let word = token.word().filter(|word| word.keyword && !word.dynamic)?;
    let after = index.saturating_add(1);
    let parens = |at: usize| {
        matches!(
            from(tokens, at),
            [Token::Op(Op::Open), Token::Op(Op::Close), ..]
        )
    };
    let (name, mut next) = if word.text == "function" {
        let name = tokens.get(after).and_then(Token::word)?;
        let body = after.saturating_add(1);
        let next = if parens(body) {
            body.saturating_add(2)
        } else {
            body
        };
        (name.text.as_str(), next)
    } else if parens(after) {
        (word.text.as_str(), after.saturating_add(2))
    } else {
        return None;
    };
    while tokens.get(next).and_then(Token::op) == Some(Op::Newline) {
        next = next.saturating_add(1);
    }
    Some((name, next))
}

/// The tokens inside the group whose `{` or `(` opens `tokens`, up to its matching close.
pub(super) fn group(tokens: &[Token]) -> &[Token] {
    let mut open = 0_usize;
    let close = tokens.iter().position(|token| {
        match token.op() {
            Some(Op::Open) => open = open.saturating_add(1),
            Some(Op::Close) => open = open.saturating_sub(1),
            Some(_) | None => {}
        }
        open == 0
    });
    match close {
        Some(close) => upto(from(tokens, 1), close.saturating_sub(1)),
        None => from(tokens, 1),
    }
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

/// The status of the simple command `words`, a call to a function in `defs`
/// being its body's last command's; `depth` bounds the functions, `sh -c` and
/// `eval` scripts followed.
pub(super) fn status(words: &[&Word], depth: usize, defs: &Defs<'_>) -> Status {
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
    if let Some(body) = defs.body(&first.text) {
        return function_status(body, depth, defs);
    }
    if let Some(&(_, takes)) = WRAPPERS.iter().find(|wrapper| wrapper.0 == name) {
        let looks_up = name == "command"
            && operands
                .first()
                .is_some_and(|word| matches!(word.text.as_str(), "-v" | "-V"));
        if looks_up {
            return Status::Fails;
        }
        return status(unwrapped(name, takes, operands), depth, defs);
    }
    if SHELLS.contains(&name) {
        return shell_c(operands, depth);
    }
    match name {
        "eval" => {
            let text: Vec<&str> = operands.iter().map(|word| word.text.as_str()).collect();
            script_status(&text.join(" "), depth, defs)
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
    match shell_script(operands) {
        Some((_, script)) if !script.dynamic => script_status(&script.text, depth, &Defs::none()),
        Some(_) | None => Status::Fails,
    }
}

/// The option words and the `-c` script of a shell run with `operands`; none
/// when it runs a file or reads its script from input.
fn shell_script<'word>(operands: &[&'word Word]) -> Option<(Vec<&'word str>, &'word Word)> {
    let mut rest = operands;
    let mut options = Vec::new();
    let mut script_flag = false;
    while let Some((&word, tail)) = rest.split_first() {
        let text = word.text.as_str();
        if text == "-o" || text == "+o" {
            options.push(text);
            if let Some(&value) = tail.first() {
                options.push(value.text.as_str());
            }
            rest = from(tail, 1);
        } else if text.len() > 1 && (text.starts_with('-') || text.starts_with('+')) {
            script_flag |= text.starts_with('-') && !text.starts_with("--") && text.contains('c');
            options.push(text);
            rest = tail;
        } else {
            break;
        }
    }
    let script = rest.first().copied()?;
    script_flag.then_some((options, script))
}

/// A script a command runs in a shell of its own or by `eval`.
pub(super) enum Nested<'word> {
    /// `sh -c script`: its option words and the script.
    Shell(Vec<&'word str>, &'word Word),
    /// `eval operands`: the operands, which bash joins with spaces.
    Eval(Vec<&'word Word>),
}

/// The script `words` runs through any wrappers (`nice sh -c ...`), if it is a
/// shell's `-c` or an `eval`.
pub(super) fn nested<'word>(words: &[&'word Word]) -> Option<Nested<'word>> {
    let (name, operands) = resolved(words)?;
    if SHELLS.contains(&name) {
        shell_script(operands).map(|(options, script)| Nested::Shell(options, script))
    } else {
        (name == "eval").then(|| Nested::Eval(operands.to_vec()))
    }
}

/// The command name of `words` and its operands once the wrappers before it
/// (`nice`, `env`, `sudo`...) and their options are set aside.
pub(super) fn resolved<'list, 'word>(
    words: &'list [&'word Word],
) -> Option<(&'word str, &'list [&'word Word])> {
    heads(words).last().map(|head| (leaf(&head.0.text), head.1))
}

/// Whether the gate reads a command named `name` through to what it runs: a
/// wrapper or a shell.
pub(super) fn reads_through(name: &str) -> bool {
    SHELLS.contains(&name) || WRAPPERS.iter().any(|wrapper| wrapper.0 == name)
}

/// The command word of `words` and of each command a wrapper before it runs,
/// outermost first, each with its operands.
pub(super) fn heads<'list, 'word>(
    words: &'list [&'word Word],
) -> Vec<(&'word Word, &'list [&'word Word])> {
    let mut found = Vec::new();
    let mut rest = words;
    while let Some(start) = rest.iter().position(|word| assigned(word).is_none()) {
        let Some((first, operands)) = from(rest, start).split_first() else {
            break;
        };
        found.push((*first, operands));
        let name = leaf(&first.text);
        match WRAPPERS.iter().find(|wrapper| wrapper.0 == name) {
            Some(&(_, takes)) => rest = unwrapped(name, takes, operands),
            None => break,
        }
    }
    found
}

/// Whether `words` cannot exit 0 when it runs as the fallback of a failed
/// check: `false`, or `exit` or `return` with a literal non-zero code or a
/// status passed on (none, or `$?`), and not shadowed by a function of `defs`.
pub(super) fn cannot_succeed(words: &[&Word], defs: &Defs<'_>, first: bool) -> bool {
    ends_failing(words, defs, first, 0)
}

/// `cannot_succeed`, following a call of a function `defs` define: its last
/// command must end failing and nothing in its body may exit or return 0.
/// `first` says `words` runs right after the failed check, so a bare `exit` or
/// `$?` still carries the check's status; after any other command it is 0.
fn ends_failing(words: &[&Word], defs: &Defs<'_>, first: bool, depth: usize) -> bool {
    if depth >= MAX_DEPTH {
        return false;
    }
    match name_of(words) {
        Some((called, _)) if defs.defines(words) => {
            let alone = defs.commands_of(called).is_some_and(|body| body.len() == 1);
            !defs.may_exit(called, &mut Vec::new())
                && defs.body(called).is_some_and(|last| {
                    ends_failing(last, defs, first && alone, depth.saturating_add(1))
                })
        }
        Some(("false", _)) => true,
        Some(("exit" | "return", operands)) => match operands.first().copied() {
            Some(code) if !code.dynamic => exit_status(Some(code)) == Status::Fails,
            Some(_) | None => first && exit_status(operands.first().copied()) == Status::Fails,
        },
        Some(_) | None => false,
    }
}

/// The status of a script given as text: its last command's, a function it or
/// `defs` define being followed. One the gate cannot read whole reads as one
/// that cannot fail.
fn script_status(text: &str, depth: usize, defs: &Defs<'_>) -> Status {
    if depth >= MAX_DEPTH {
        return Status::Succeeds;
    }
    let lexed = shell::lex(text);
    let Some(top) = lexed.scripts.first() else {
        return Status::Succeeds;
    };
    if lexed.too_deep || lexed.unreadable {
        return Status::Succeeds;
    }
    let mut own = Defs::of(&lexed.scripts);
    let mut inherited = defs.bodies.clone();
    inherited.append(&mut own.bodies);
    let all = Defs { bodies: inherited };
    match commands(top).last() {
        Some(last) => status(last, depth.saturating_add(1), &all),
        None => Status::Succeeds,
    }
}

/// The status a call to a function returns: its body's last command's. A
/// compound command there (`fi`, `done`, `esac`) is not followed, so it reads
/// as one that cannot fail, as [`COMPOUNDS`] do.
fn function_status(body: &[&Word], depth: usize, defs: &Defs<'_>) -> Status {
    let compound = body
        .first()
        .is_some_and(|word| word.keyword && matches!(word.text.as_str(), "fi" | "done" | "esac"));
    if depth >= MAX_DEPTH || compound {
        return Status::Succeeds;
    }
    status(body, depth.saturating_add(1), defs)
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
