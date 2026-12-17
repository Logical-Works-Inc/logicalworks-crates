//! The bash a workflow `run:` body holds, read into words and operators, so
//! rule 7 judges what the shell runs and not how a line is spelled.
//!
//! Not a full parser: it reads quotes, escapes, comments, `$( )`, `${ }`,
//! redirects and the control operators. Here-documents are not read; their body
//! would read as commands, which can only add refusals.

use std::iter::Peekable;
use std::str::Chars;

/// The deepest `$( )` nesting read. A deeper body is reported, never skipped,
/// so nesting cannot hide a command from the rule.
const MAX_DEPTH: usize = 32;

/// The reserved words after which the shell expects a command.
const OPENERS: [&str; 9] = [
    "if", "then", "else", "elif", "do", "while", "until", "!", "time",
];

/// A control operator, or the start of a redirection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Op {
    /// `||`.
    Or,
    /// `&&`.
    And,
    /// `|` or `|&`.
    Pipe,
    /// A lone `&`: the command before it runs in the background.
    Background,
    /// `;`.
    Semi,
    /// `;;`, `;&` or `;;&`, ending a `case` arm.
    CaseEnd,
    /// `(`, or a `{` where a command starts.
    Open,
    /// `)`, or a `}` where a command starts.
    Close,
    /// The end of a line.
    Newline,
    /// `>`, `>>`, `<`, `<<<`, `>&`, `&>` and the like; the next word is its target.
    Redirect,
}

/// One word of a script.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Word {
    /// The word with its quotes and escapes taken off; a `$( )` reads as `$()`.
    pub(super) text: String,
    /// Whether the shell fills part of it at run time: a `$` expansion or a backtick.
    pub(super) dynamic: bool,
    /// Whether it stands unquoted where a command starts, so a reserved word there is one.
    pub(super) keyword: bool,
}

/// One token of a script.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Token {
    /// A word.
    Word(Word),
    /// An operator.
    Op(Op),
}

impl Token {
    /// The word, if this is one.
    pub(super) const fn word(&self) -> Option<&Word> {
        match *self {
            Self::Word(ref word) => Some(word),
            Self::Op(_) => None,
        }
    }

    /// The operator, if this is one.
    pub(super) const fn op(&self) -> Option<Op> {
        match *self {
            Self::Op(op) => Some(op),
            Self::Word(_) => None,
        }
    }
}

/// A lexed body: the script itself first, then the body of each `$( )` in it.
pub(super) struct Lexed {
    /// The top-level script, then every command substitution's script.
    pub(super) scripts: Vec<Vec<Token>>,
    /// Whether a `$( )` nested past [`MAX_DEPTH`].
    pub(super) too_deep: bool,
}

/// A word being read.
#[derive(Default)]
struct Partial {
    /// The text so far.
    text: String,
    /// Whether any part of it is filled at run time.
    dynamic: bool,
    /// Whether any part of it was quoted.
    quoted: bool,
    /// Whether the word has begun: `''` is an empty word, not none.
    started: bool,
}

impl Partial {
    /// Adds one character.
    fn push(&mut self, ch: char) {
        self.text.push(ch);
        self.started = true;
    }

    /// Whether the word is a file descriptor number glued to a redirect (`2>`).
    fn is_fd(&self) -> bool {
        self.started
            && !self.quoted
            && !self.text.is_empty()
            && self.text.chars().all(|ch| ch.is_ascii_digit())
    }
}

/// The reader over one body.
struct Lexer<'text> {
    /// The characters not yet read.
    chars: Peekable<Chars<'text>>,
    /// The scripts of the `$( )` bodies read so far.
    inner: Vec<Vec<Token>>,
    /// Whether a `$( )` nested past [`MAX_DEPTH`].
    too_deep: bool,
}

/// Lexes `text`, a whole `run:` body.
pub(super) fn lex(text: &str) -> Lexed {
    let mut lexer = Lexer {
        chars: text.chars().peekable(),
        inner: Vec::new(),
        too_deep: false,
    };
    let top = lexer.script(0);
    let mut scripts = vec![top];
    scripts.append(&mut lexer.inner);
    Lexed {
        scripts,
        too_deep: lexer.too_deep,
    }
}

impl Lexer<'_> {
    /// Reads tokens to the end of the text or, inside a `$( )` (`depth` above 0),
    /// to the `)` that closes it.
    fn script(&mut self, depth: usize) -> Vec<Token> {
        let mut tokens = Vec::new();
        let mut word = Partial::default();
        let mut at_start = true;
        let mut parens = 0_usize;
        while let Some(ch) = self.chars.next() {
            match ch {
                ' ' | '\t' | '\r' => end_word(&mut tokens, &mut word, &mut at_start),
                '\n' => {
                    end_word(&mut tokens, &mut word, &mut at_start);
                    tokens.push(Token::Op(Op::Newline));
                    at_start = true;
                }
                '#' if !word.started => while self.chars.next_if(|next| *next != '\n').is_some() {},
                '\\' => match self.chars.next() {
                    Some('\n') => {}
                    Some(next) => word.push(next),
                    None => word.push('\\'),
                },
                '\'' => {
                    word.quoted = true;
                    word.started = true;
                    while let Some(quoted) = self.chars.next_if(|peek| *peek != '\'') {
                        word.text.push(quoted);
                    }
                    self.chars.next();
                }
                '"' => self.double(&mut word, depth),
                '$' => self.dollar(&mut word, depth),
                '`' => self.backtick(&mut word),
                '|' | '&' | ';' | '(' | ')' | '<' | '>' => {
                    if matches!(ch, '<' | '>') && word.is_fd() {
                        word = Partial::default();
                    } else {
                        end_word(&mut tokens, &mut word, &mut at_start);
                    }
                    if ch == ')' {
                        if parens == 0 && depth > 0 {
                            return tokens;
                        }
                        parens = parens.saturating_sub(1);
                    }
                    if ch == '(' {
                        parens = parens.saturating_add(1);
                    }
                    let op = self.operator(ch);
                    tokens.push(Token::Op(op));
                    if op != Op::Redirect {
                        at_start = op != Op::Close;
                    }
                }
                other => word.push(other),
            }
        }
        end_word(&mut tokens, &mut word, &mut at_start);
        tokens
    }

    /// The operator that starts with `ch`, reading the rest of it.
    fn operator(&mut self, ch: char) -> Op {
        match ch {
            '|' if self.chars.next_if_eq(&'|').is_some() => Op::Or,
            '|' => {
                self.chars.next_if_eq(&'&');
                Op::Pipe
            }
            '&' if self.chars.next_if_eq(&'&').is_some() => Op::And,
            '&' if self.chars.next_if_eq(&'>').is_some() => {
                self.chars.next_if_eq(&'>');
                Op::Redirect
            }
            '&' => Op::Background,
            ';' if self
                .chars
                .next_if(|next| matches!(next, ';' | '&'))
                .is_some() =>
            {
                self.chars.next_if_eq(&'&');
                Op::CaseEnd
            }
            ';' => Op::Semi,
            '(' => Op::Open,
            ')' => Op::Close,
            _ => {
                while self
                    .chars
                    .next_if(|next| matches!(next, '<' | '>' | '&' | '|'))
                    .is_some()
                {}
                Op::Redirect
            }
        }
    }

    /// Reads a double-quoted part, after its opening `"`.
    fn double(&mut self, word: &mut Partial, depth: usize) {
        word.quoted = true;
        word.started = true;
        while let Some(ch) = self.chars.next() {
            match ch {
                '"' => return,
                '\\' => match self.chars.next() {
                    Some('\n') => {}
                    Some(next @ ('"' | '\\' | '$' | '`')) => word.text.push(next),
                    Some(next) => {
                        word.text.push('\\');
                        word.text.push(next);
                    }
                    None => word.text.push('\\'),
                },
                '$' => self.dollar(word, depth),
                '`' => self.backtick(word),
                other => word.text.push(other),
            }
        }
    }

    /// Reads what follows a `$`: a command substitution is lexed as a script of
    /// its own, an arithmetic or parameter expansion is kept as text.
    fn dollar(&mut self, word: &mut Partial, depth: usize) {
        word.started = true;
        if self.chars.next_if_eq(&'(').is_some() {
            word.dynamic = true;
            if self.chars.next_if_eq(&'(').is_some() {
                self.skip_balanced('(', ')', 2);
                word.text.push_str("$(())");
            } else if depth >= MAX_DEPTH {
                self.too_deep = true;
                self.skip_balanced('(', ')', 1);
                word.text.push_str("$()");
            } else {
                let body = self.script(depth.saturating_add(1));
                self.inner.push(body);
                word.text.push_str("$()");
            }
        } else if self.chars.next_if_eq(&'{').is_some() {
            word.dynamic = true;
            word.text.push_str("${");
            let mut open = 1_usize;
            for ch in self.chars.by_ref() {
                open = match ch {
                    '{' => open.saturating_add(1),
                    '}' => open.saturating_sub(1),
                    _ => open,
                };
                word.text.push(ch);
                if open == 0 {
                    break;
                }
            }
        } else if let Some(first) = self
            .chars
            .next_if(|next| next.is_ascii_alphanumeric() || "_?@*#!$-".contains(*next))
        {
            word.dynamic = true;
            word.text.push('$');
            word.text.push(first);
            if first.is_ascii_alphabetic() || first == '_' {
                while let Some(name) = self
                    .chars
                    .next_if(|peek| peek.is_ascii_alphanumeric() || *peek == '_')
                {
                    word.text.push(name);
                }
            }
        } else {
            word.text.push('$');
        }
    }

    /// Reads a backtick substitution, after its opening backtick, as run-time text.
    fn backtick(&mut self, word: &mut Partial) {
        word.dynamic = true;
        word.started = true;
        while self.chars.next_if(|next| *next != '`').is_some() {}
        self.chars.next();
        word.text.push_str("$()");
    }

    /// Skips to the close that balances `open` openings already read.
    fn skip_balanced(&mut self, opener: char, closer: char, open: usize) {
        let mut open = open;
        while open > 0
            && let Some(ch) = self.chars.next()
        {
            if ch == opener {
                open = open.saturating_add(1);
            } else if ch == closer {
                open = open.saturating_sub(1);
            }
        }
    }
}

/// Ends the word being read, if one began: a `{` or `}` where a command starts
/// is a group's brace, anything else a word.
fn end_word(tokens: &mut Vec<Token>, word: &mut Partial, at_start: &mut bool) {
    if !word.started {
        return;
    }
    let done = std::mem::take(word);
    let keyword = *at_start && !done.quoted;
    let token = match done.text.as_str() {
        "{" if keyword => Token::Op(Op::Open),
        "}" if keyword => Token::Op(Op::Close),
        _ => Token::Word(Word {
            text: done.text,
            dynamic: done.dynamic,
            keyword,
        }),
    };
    *at_start = match token {
        Token::Op(op) => op == Op::Open,
        Token::Word(ref word) => word.keyword && OPENERS.contains(&word.text.as_str()),
    };
    tokens.push(token);
}

#[cfg(test)]
mod tests {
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
}
