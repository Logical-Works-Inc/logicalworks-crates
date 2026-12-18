//! The lexer against the bash it reads: words, operators, substitutions and the
//! quotes that nest inside a parameter expansion.

use super::{Op, Token, lex};

/// The words of `text`'s top-level script, operators as their names.
fn shape(text: &str) -> Vec<String> {
    let lexed = lex(text);
    let Some(top) = lexed.scripts.first() else {
        return Vec::new();
    };
    top.iter()
        .map(|token| match *token {
            Token::Word(ref word) => word.text.clone(),
            Token::Op(op) => format!("<{op:?}>"),
        })
        .collect()
}

/// Quotes, escapes, comments, redirects and the operators read as the shell reads them.
#[test]
fn the_shell_reads_words_and_operators_as_bash_does() {
    assert_eq!(
        shape("a 'b c' \"d|e\" f\\ g # h || i"),
        ["a", "b c", "d|e", "f g"]
    );
    assert_eq!(
        shape("x 2>/dev/null || y>&2 && z &"),
        [
            "x",
            "<Redirect>",
            "/dev/null",
            "<Or>",
            "y",
            "<Redirect>",
            "2",
            "<And>",
            "z",
            "<Background>"
        ]
    );
    assert_eq!(
        shape("{ a; } | b\n( c ) ;; d"),
        [
            "<Open>",
            "a",
            "<Semi>",
            "<Close>",
            "<Pipe>",
            "b",
            "<Newline>",
            "<Open>",
            "c",
            "<Close>",
            "<CaseEnd>",
            "d"
        ]
    );
    assert_eq!(shape("echo {a} x}"), ["echo", "{a}", "x}"]);
}

/// A `$( )` body is a script of its own, so its pipes and `||` are read;
/// `${ }` and `$(( ))` are text; nesting past the bound is reported.
#[test]
fn a_command_substitution_is_read_as_its_own_script() {
    let lexed = lex("x=\"$(a | b ${c:-)} $((1+(2))))\" y");
    assert_eq!(lexed.scripts.len(), 2);
    let inner = lexed
        .scripts
        .get(1)
        .map(|script| script.contains(&Token::Op(Op::Pipe)));
    assert_eq!(inner, Some(true));
    let deep = format!("{}x{}", "$(".repeat(40), ")".repeat(40));
    assert!(lex(&deep).too_deep);
}

/// A quote inside `${ }` hides a `}`, a `'` inside a double-quoted one does not,
/// and a `$( )` in an arithmetic expansion is a script that runs.
#[test]
fn quotes_nest_inside_a_parameter_expansion() {
    for text in [
        "x=${y:-\"}\"} z",
        "x=${y:-'}'} z",
        "x=${y#\"}\"} z",
        "x=${y//\"}\"/z} z",
        "x=\"${y:-\"}\"}\" z",
        "x=${y:-$(echo })} z",
    ] {
        assert!(!lex(text).unreadable, "{text}");
        assert_eq!(shape(text).len(), 2, "{text}: {:?}", shape(text));
    }
    assert!(!lex("x=\"${y:-'}\" z").unreadable);
    assert!(lex("x=${y:-\"}\" z").unreadable);
    assert_eq!(lex("echo $(( $(a | b) + 1 ))").scripts.len(), 2);
    assert_eq!(shape("echo \"$'a'\""), ["echo", "$'a'"]);
}

/// The `)` of a `case` pattern ends the pattern: a command starts after it, and
/// it closes no `$( )` around the `case`.
#[test]
fn a_command_after_a_case_pattern_is_read_as_a_command_start() {
    let text = "case x in x) { a; } ;; y) if b; then c; fi ;; esac";
    let lexed = lex(text);
    let Some(top) = lexed.scripts.first() else {
        return;
    };
    assert!(top.contains(&Token::Op(Op::Open)));
    let keywords: Vec<&str> = top
        .iter()
        .filter_map(Token::word)
        .filter(|word| {
            word.keyword && matches!(word.text.as_str(), "case" | "if" | "then" | "fi" | "esac")
        })
        .map(|word| word.text.as_str())
        .collect();
    assert_eq!(keywords, ["case", "if", "then", "fi", "esac"]);
    let inside = "x=$(case y in y) echo a ;; esac) z";
    assert!(!lex(inside).unreadable);
    assert_eq!(shape(inside).len(), 2);
}
