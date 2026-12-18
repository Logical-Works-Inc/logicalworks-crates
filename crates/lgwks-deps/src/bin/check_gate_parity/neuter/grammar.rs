//! The shell a gate step may use. An external program cannot change which
//! status reaches the step; only bash's own builtins, keywords and the
//! functions a step defines can, and those are a closed set. So the gate names
//! what it reads and refuses the rest: a builtin that runs a script it cannot
//! see, replaces the shell or hides a job; a command name filled in at run
//! time; a function that takes the name of a builtin or of a command the gate
//! gives a meaning; a function exported to a child shell. Two programs drop the
//! status of the command they run, `setsid` and `find -exec`, and are refused
//! by name: the one declared limit, since no gate reads every program.

use super::super::command::{Defs, commands, compound_bodied, heads, leaf, reads_through};
use super::super::errexit::shown;
use super::super::shell::{Token, Word};
use super::swallow::{DATA, trimmed};

/// Every bash 5 builtin. A function named like one changes what the gate reads.
const BUILTINS: [&str; 61] = [
    ".",
    ":",
    "[",
    "alias",
    "bg",
    "bind",
    "break",
    "builtin",
    "caller",
    "cd",
    "command",
    "compgen",
    "complete",
    "compopt",
    "continue",
    "declare",
    "dirs",
    "disown",
    "echo",
    "enable",
    "eval",
    "exec",
    "exit",
    "export",
    "false",
    "fc",
    "fg",
    "getopts",
    "hash",
    "help",
    "history",
    "jobs",
    "kill",
    "let",
    "local",
    "logout",
    "mapfile",
    "popd",
    "printf",
    "pushd",
    "pwd",
    "read",
    "readarray",
    "readonly",
    "return",
    "set",
    "shift",
    "shopt",
    "source",
    "suspend",
    "test",
    "times",
    "trap",
    "true",
    "type",
    "typeset",
    "ulimit",
    "umask",
    "unalias",
    "unset",
    "wait",
];

/// The builtins and keywords the gate does not read: each runs a script it
/// cannot see (`eval`, `source`, `.`), replaces the shell (`exec`), runs or
/// moves a job (`coproc`, `bg`, `fg`, `disown`), or rebinds a name (`alias`,
/// `enable`, `hash -p`). The rest have no place in a gate step.
const REFUSED: [&str; 27] = [
    ".", "alias", "bg", "bind", "caller", "compgen", "complete", "compopt", "coproc", "dirs",
    "disown", "enable", "eval", "exec", "fc", "fg", "hash", "help", "history", "jobs", "logout",
    "popd", "pushd", "select", "source", "suspend", "times",
];

/// Whether `word` hands a child shell code from its environment the gate does
/// not read: a `BASH_FUNC_` function, or the script `BASH_ENV` or `ENV` names.
/// Any word naming one, as `${BASH_ENV:=./e.sh}` does, counts.
fn env_code(word: &Word) -> bool {
    word.text
        .split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
        .any(|name| name.starts_with("BASH_FUNC_") || name == "BASH_ENV" || name == "ENV")
}

/// The builtins that export a name to child shells; with `-f`, a function.
const EXPORTS: [&str; 5] = ["export", "declare", "typeset", "readonly", "local"];

/// The builtins that assign a variable they take by name, beside `EXPORTS`.
const ASSIGNS: [&str; 7] = [
    "printf",
    "read",
    "mapfile",
    "readarray",
    "getopts",
    "let",
    "wait",
];

/// Whether `name` is a plain shell name, written out in full.
fn plain(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

/// Whether `text` is filled in at run time: an expansion or a substitution.
fn computed(text: &str) -> bool {
    text.contains('$') || text.contains('`')
}

/// The name an `EXPORTS` operand such as `x=1` or `x+=1` assigns.
fn operand_name(text: &str) -> &str {
    let name = match text.split_once('=') {
        Some((name, _)) => name,
        None => text,
    };
    match name.strip_suffix('+') {
        Some(stem) => stem,
        None => name,
    }
}

/// Whether the `printf` operand at `at` is `-v` naming a variable the gate
/// cannot read: `-vname` or `-v name` where the name is not plain, or a `-v`
/// with no name after it.
fn printf_unread(operands: &[&Word], at: usize) -> bool {
    let Some(rest) = operands
        .get(at)
        .and_then(|word| word.text.strip_prefix("-v"))
    else {
        return false;
    };
    if rest.is_empty() {
        !operands
            .get(at.saturating_add(1))
            .is_some_and(|next| plain(&next.text))
    } else {
        !plain(rest)
    }
}

/// Whether a builtin `name` called with `operands` assigns a variable whose
/// name the gate cannot read: a nameref (`-n`), or a name filled in at run
/// time, so `x=ENV; export "BASH_$x=./e.sh"` and `env "BASH_${x}V=./e.sh"`
/// cannot set `BASH_ENV` unseen. `env` is a program, not a builtin.
fn assigns_unread(name: &str, operands: &[&Word]) -> bool {
    let flag = |word: &&&Word| word.text.starts_with('-');
    if EXPORTS.contains(&name) {
        operands
            .iter()
            .filter(flag)
            .any(|word| word.text.contains('n'))
            || operands
                .iter()
                .filter(|word| !flag(word))
                .any(|word| !plain(operand_name(&word.text)))
    } else if name == "printf" {
        (0..operands.len()).any(|at| printf_unread(operands, at))
    } else if name == "let" || name == "env" {
        operands.iter().any(|word| {
            word.text
                .split_once('=')
                .is_some_and(|pair| computed(pair.0))
        })
    } else {
        ASSIGNS.contains(&name) && operands.iter().any(|word| computed(&word.text))
    }
}

/// Whether `text`, a command name filled in at run time, holds a `/` outside
/// any `${ }`, so it names a file and never a builtin or a function.
fn names_a_path(text: &str) -> bool {
    let mut depth = 0_usize;
    let mut prior = None;
    for ch in text.chars() {
        match ch {
            '{' if prior == Some('$') => depth = depth.saturating_add(1),
            '}' if depth > 0 => depth = depth.saturating_sub(1),
            '/' if depth == 0 => return true,
            _ => {}
        }
        prior = Some(ch);
    }
    false
}

/// Whether a program named `name` runs a command and exits 0 whatever it does.
fn drops_status(name: &str, operands: &[&Word]) -> bool {
    match name {
        "setsid" => true,
        "find" => operands
            .iter()
            .any(|word| matches!(word.text.as_str(), "-exec" | "-execdir" | "-ok" | "-okdir")),
        _ => false,
    }
}

/// Why the command `words` is one the gate does not read, if it is. A command
/// name in `dispatched` is a function's `"$@"` whose every call `refused` reads.
fn unread(words: &[&Word], dispatched: &[&Word]) -> Option<String> {
    heads(trimmed(words)).into_iter().find_map(|head| {
        let name = leaf(&head.0.text);
        let read = dispatched.iter().any(|word| std::ptr::eq(*word, head.0));
        if head.0.dynamic && !names_a_path(&head.0.text) && !read {
            Some(format!(
                "its command name in `{}` is filled in at run time, so the gate cannot read what runs",
                shown(words)
            ))
        } else if REFUSED.contains(&name) {
            Some(format!(
                "it runs `{name}` in `{}`, which the gate does not read",
                shown(words)
            ))
        } else if drops_status(name, head.1) {
            Some(format!(
                "`{}` exits 0 whatever the command it runs does",
                shown(words)
            ))
        } else if EXPORTS.contains(&name)
            && head
                .1
                .iter()
                .any(|word| word.text.starts_with('-') && word.text.contains('f'))
        {
            Some(format!(
                "`{}` exports a function to child shells the gate reads without it",
                shown(words)
            ))
        } else if assigns_unread(name, head.1) {
            Some(format!(
                "`{}` assigns a variable whose name is filled in at run time, which the gate does not read",
                shown(words)
            ))
        } else {
            None
        }
    })
}

/// Whether a function may be named `name`: a plain name that is no builtin,
/// no command the gate reads as data or reads through, and not `cargo`, the
/// command the lanes compare.
fn free_name(name: &str) -> bool {
    plain(name)
        && !BUILTINS.contains(&name)
        && !DATA.contains(&name)
        && !reads_through(name)
        && name != "cargo"
}

/// The `"$@"` command names in the body of a function that runs the words it
/// is called with, when the body leaves those words as they came (no `set`,
/// no `shift`), so each call names what runs. Only a quoted `"$@"` that opens
/// its command counts: an unquoted one is split on `IFS`, which a step can set.
fn dispatches<'tokens>(body: &[Vec<&'tokens Word>]) -> Vec<&'tokens Word> {
    let heads_of = || body.iter().flat_map(|words| heads(trimmed(words)));
    if heads_of().any(|head| matches!(leaf(&head.0.text), "set" | "shift")) {
        return Vec::new();
    }
    body.iter()
        .filter_map(|words| trimmed(words).first().copied())
        .filter(|word| word.text == "$@" && !word.keyword)
        .collect()
}

/// Why a call of a function that runs its words, `operands`, names what runs
/// in a way the gate cannot read, if it does: a word filled in at run time,
/// one bash may split or glob, a defined function, or a command `unread`
/// refuses. A function run in the `if` it dispatches from loses `set -e`.
fn unreadable_call(operands: &[&Word], defs: &Defs<'_>) -> Option<String> {
    let loose = |word: &&Word| {
        word.dynamic
            || word
                .text
                .chars()
                .any(|ch| ch.is_whitespace() || matches!(ch, '*' | '?' | '['))
    };
    let shown_call = || {
        operands
            .iter()
            .map(|word| word.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    };
    if operands.iter().any(loose) {
        Some(format!(
            "it runs `{}` through `\"$@\"`, and the gate cannot read those words as one command",
            shown_call()
        ))
    } else if defs.defines(operands) {
        Some(format!(
            "it runs the function in `{}` through `\"$@\"`, where `set -e` does not reach it",
            shown_call()
        ))
    } else {
        unread(operands, &[])
    }
}

/// Why `scripts` uses a part of bash the gate does not read, if it does.
pub(super) fn refused(scripts: &[Vec<Token>], defs: &Defs<'_>) -> Option<String> {
    if let Some(name) = scripts.iter().find_map(|tokens| compound_bodied(tokens)) {
        return Some(format!(
            "it defines a function `{name}` whose body is no `{{ }}` or `( )` group, which the gate does not read"
        ));
    }
    if let Some(word) = scripts
        .iter()
        .flatten()
        .filter_map(Token::word)
        .find(|word| env_code(word))
    {
        return Some(format!(
            "`{}` hands a child shell code from its environment, which the gate does not read",
            word.text
        ));
    }
    if let Some(word) = scripts
        .iter()
        .flatten()
        .filter_map(Token::word)
        .find(|word| word.text.contains("${!"))
    {
        return Some(format!(
            "`{}` reads or assigns a variable whose name is filled in at run time, which the gate does not read",
            word.text
        ));
    }
    let mut dispatched = Vec::new();
    let mut dispatchers = Vec::new();
    for (name, body) in defs.bodies() {
        if !free_name(name) {
            return Some(format!(
                "it defines a function `{name}`, a name the gate reads as a command"
            ));
        }
        let found = dispatches(body);
        if !found.is_empty() {
            dispatchers.push(name);
            dispatched.extend(found);
        }
    }
    scripts.iter().find_map(|script| {
        commands(script).iter().find_map(|words| {
            heads(trimmed(words))
                .into_iter()
                .filter(|head| dispatchers.contains(&leaf(&head.0.text)))
                .find_map(|head| unreadable_call(head.1, defs))
                .or_else(|| unread(words, &dispatched))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::super::neutered;

    /// Each spelling runs a check bash can let a step survive, through a part
    /// of bash the gate does not read.
    #[test]
    fn a_part_of_bash_the_gate_does_not_read_is_refused() {
        for run in [
            "x=$(eval 'cargo fmt --check; echo')\ncargo test",
            "g() { cargo fmt --check; true; }\nx=$(eval g)\ncargo test",
            "g() { cargo fmt --check; true; }\ncmd=g\nx=$($cmd)\ncargo test",
            "\"$CHECK\" fmt --check\ncargo test",
            "command $cmd fmt --check\ncargo test",
            "echo() { exit 0; }\nif ! cargo fmt --check; then echo bad; exit 1; fi\ncargo test",
            "function printf { exit 0; }\ncargo fmt --check || { printf x; exit 1; }",
            "jq() { exit 0; }\ncargo fmt --check\ncargo test",
            "cargo() { :; }\ncargo fmt --check",
            "sh() { exit 0; }\ncargo fmt --check",
            "find . -maxdepth 0 -exec cargo fmt --check \\;\ncargo test",
            "setsid -f cargo fmt --check\ncargo test",
            "f() { cargo fmt --check; }\nexport -f f\nbash -c f",
            "declare -fx f\ncargo fmt --check",
            "source ./checks.sh\ncargo fmt --check",
            ". ./checks.sh\ncargo fmt --check",
            "exec cargo fmt --check",
            "nice eval 'cargo fmt --check; true'\ncargo test",
            "alias cargo=true\ncargo fmt --check",
            "cargo fmt --check & disown\ncargo test",
            "select x in a; do cargo fmt --check; done\ncargo test",
            "g() if true; then cargo fmt --check; true; fi\nx=$(g)\ncargo test",
            "g() for item in 1; do cargo fmt --check; true; done\ng\ncargo test",
            "g() case x in x) cargo fmt --check; true;; esac\ng\ncargo test",
            "function g if true; then cargo fmt --check; true; fi\ng\ncargo test",
            "echo() if true; then exit 0; fi\nif ! cargo fmt --check; then echo bad; exit 1; fi",
            "hash -p /bin/true cargo\ncargo fmt --check",
            "env 'BASH_FUNC_cargo%%=() { :; }' bash -c 'cargo fmt --check'",
            "BASH_ENV=./e.sh bash -c 'cargo fmt --check'",
            "export BASH_ENV=./e.sh\nbash -c 'cargo fmt --check'",
            "export ENV=./e.sh\nsh -c 'cargo fmt --check'",
            "export BASH_ENV\nbash -c 'cargo fmt --check'",
            "x=ENV\nexport \"BASH_$x=./e.sh\"\nbash -c 'cargo fmt --check'",
            "declare -n r=BASH_ENV\nr=./e.sh\nexport r\nbash -c 'cargo fmt --check'",
            "x=ENV\nprintf -v \"BASH_$x\" ./e.sh\nexport -p\nbash -c 'cargo fmt --check'",
            "x=ENV\nread -r \"BASH_$x\" <<< ./e.sh\nbash -c 'cargo fmt --check'",
            "set -a\n: \"${BASH_ENV:=./e.sh}\"\nbash -c 'cargo fmt --check'",
            "local -n r=x\ncargo fmt --check",
            "x=EN\ny=BASH_${x}V\nset -a\n: \"${!y:=./e.sh}\"\nbash -c 'cargo fmt --check'",
            "x=EN\nenv \"BASH_${x}V=./e.sh\" bash -c 'cargo fmt --check'",
            "x=EN\nenv -u HOME \"BASH_${x}V=./e.sh\" bash -c 'cargo fmt --check'",
        ] {
            assert!(neutered(run, "").is_some(), "{run:?}");
        }
    }

    /// A function that runs the words it is called with is read only when
    /// each call names, in plain words, a command the gate reads.
    #[test]
    fn a_dispatch_through_dollar_at_is_read_only_through_plain_calls() {
        let execute = "execute() { if ! \"$@\"; then exit 1; fi; }\n";
        for call in [
            "execute eval 'cargo fmt --check; true'",
            "execute builtin eval 'cargo fmt --check; true'",
            "execute $cmd fmt --check",
            "execute \"nice eval\" 'cargo fmt --check; true'",
            "execute 'c*' fmt --check",
            "g() { cargo fmt --check; true; }\nexecute g",
            "x=$(execute eval 'cargo fmt --check; true')",
        ] {
            let run = format!("{execute}{call}\ncargo test");
            assert!(neutered(&run, "").is_some(), "{run:?}");
        }
        for run in [
            "execute() { if ! $@; then exit 1; fi; }\nexecute cargo fmt --check",
            "execute() { set -- true; if ! \"$@\"; then exit 1; fi; }\nexecute cargo fmt --check",
            "execute() { shift; if ! \"$@\"; then exit 1; fi; }\nexecute x cargo fmt --check",
            "execute() { builtin set -- true; \"$@\" || exit 1; }\nexecute cargo fmt --check",
            "execute() { x=1 \"$@\" || exit 1; }\nexecute cargo fmt --check",
            "\"$@\" || exit 1\ncargo fmt --check",
        ] {
            assert!(neutered(run, "").is_some(), "{run:?}");
        }
    }

    /// A group or compound command bash runs inside an `&&` list ignores its
    /// failed checks, whatever redirect or fallback sits around it.
    #[test]
    fn a_group_or_compound_before_and_and_or_or_is_refused() {
        for run in [
            "{ cargo fmt --check; } >/dev/null && x=1\ncargo test",
            "{ cargo fmt --check; } 2>&1 >/dev/null && x=1\ncargo test",
            "[ -n \"\" ] || { cargo fmt --check; } && x=1\ncargo test",
            "cargo metadata >/dev/null ||\n{ echo stale >&2; exit 1; } &&\ncargo fmt --check",
            "if true; then cargo fmt --check; fi >/dev/null && x=1\ncargo test",
            "for item in 1 2; do cargo fmt --check; done && cargo test",
            "for item in 1 2; do cargo fmt --check; done || exit 1",
            "{ cargo fmt --check; true; } && cargo test",
            "{ cargo fmt --check; true; } <<< x && x=1\ncargo test",
            "{ cargo fmt --check; true; } <<EOF && x=1\nhi\nEOF\ncargo test",
        ] {
            assert!(neutered(run, "").is_some(), "{run:?}");
        }
    }

    /// What the committed workflows write stays readable.
    #[test]
    fn the_parts_of_bash_a_gate_step_uses_pass() {
        for run in [
            "\"$RUNNER_TEMP/lci/run-${PLATFORM}\" ci --json > out.json",
            "kind_of() { case \"$1\" in a) kind=x ;; *) kind=y ;; esac; }\nkind_of a\ncargo fmt --check",
            "execute() { cargo \"$@\"; }\nexecute fmt --check",
            "set -u\nfailed=0\nexecute() {\n  echo \"::group::$*\"\n  if ! \"$@\"; then\n    echo \"::error::failed: $*\"\n    failed=1\n  fi\n  echo \"::endgroup::\"\n}\nexecute cargo test --locked -p lgwks_ast --lib\nexecute cargo test --locked -p lgwks_ast --lib --all-features\nexit \"$failed\"",
            "find . -name '*.rs' > files.txt\ncargo fmt --check",
            "export PATH=\"$HOME/bin:$PATH\"\ncargo fmt --check",
            "echo \"ENVIRONMENT=ci\" >> \"$GITHUB_ENV\"\ncargo fmt --check",
        ] {
            assert_eq!(neutered(run, ""), None, "{run:?}");
        }
    }
}
