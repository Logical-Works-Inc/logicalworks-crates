//! The bash a workflow `run:` body holds, read into words and operators, so
//! rule 7 judges what the shell runs and not how a line is spelled.
//!
//! Not a full parser: it reads quotes (`$'…'` too), escapes, comments, `$( )`,
//! backticks, `${ }`, here-documents, redirects and the control operators. A part
//! bash would not close is reported as unreadable, never guessed at.

use std::iter::Peekable;
use std::str::Chars;

/// The deepest `$( )` nesting read. A deeper body is reported, never skipped,
/// so nesting cannot hide a command from the rule.
const MAX_DEPTH: usize = 32;

/// The reserved words after which the shell expects a command.
pub(super) const OPENERS: [&str; 9] = [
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

/// A lexed body: the script itself first, then the body of each `$( )` and
/// backtick in it.
pub(super) struct Lexed {
    /// The top-level script, then every command substitution's script.
    pub(super) scripts: Vec<Vec<Token>>,
    /// Whether a `$( )` nested past [`MAX_DEPTH`].
    pub(super) too_deep: bool,
    /// Whether a quote, substitution, expansion or here-document never closed,
    /// so what runs is not read.
    pub(super) unreadable: bool,
}

/// A here-document whose `<<` the current line opened; its body follows the line.
struct HereDoc {
    /// The line that ends the body.
    delimiter: String,
    /// Whether `<<-` strips each body line's leading tabs.
    strip_tabs: bool,
    /// Whether the delimiter was quoted, so the body is not expanded.
    quoted: bool,
}

/// Where a script ends: at the end of the text, or at the `)` closing a `$( )`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    /// The end of the text.
    Text,
    /// The `)` that closes a `$( )`.
    Paren,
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
    /// Whether some part never closed.
    unreadable: bool,
    /// The here-documents the current line opened, read after its newline.
    heredocs: Vec<HereDoc>,
}

/// Lexes `text`, a whole `run:` body.
pub(super) fn lex(text: &str) -> Lexed {
    let mut lexer = Lexer::new(text);
    let top = lexer.script(0, End::Text);
    let mut scripts = vec![top];
    scripts.append(&mut lexer.inner);
    Lexed {
        scripts,
        too_deep: lexer.too_deep,
        unreadable: lexer.unreadable || !lexer.heredocs.is_empty(),
    }
}

impl<'text> Lexer<'text> {
    /// A reader at the start of `text`.
    fn new(text: &'text str) -> Self {
        Self {
            chars: text.chars().peekable(),
            inner: Vec::new(),
            too_deep: false,
            unreadable: false,
            heredocs: Vec::new(),
        }
    }

    /// Reads tokens to the end of the text or, for [`End::Paren`], to the `)`
    /// that closes the `$( )`; `depth` counts the substitutions around it.
    fn script(&mut self, depth: usize, end: End) -> Vec<Token> {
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
                    self.here_bodies(depth);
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
                    self.unreadable |= self.chars.next().is_none();
                }
                '"' => self.double(&mut word, depth),
                '$' => self.dollar(&mut word, depth),
                '`' => self.backtick(&mut word, depth),
                '|' | '&' | ';' | '(' | ')' | '<' | '>' => {
                    if matches!(ch, '<' | '>') && word.is_fd() {
                        word = Partial::default();
                    } else {
                        end_word(&mut tokens, &mut word, &mut at_start);
                    }
                    if ch == '<' && self.chars.next_if_eq(&'<').is_some() {
                        tokens.push(Token::Op(Op::Redirect));
                        if self.chars.next_if_eq(&'<').is_none() {
                            let delimiter = self.here_doc();
                            tokens.push(Token::Word(delimiter));
                        }
                        continue;
                    }
                    if ch == ')' {
                        if parens == 0 && end == End::Paren {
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
                        at_start = op != Op::Close || function_head(&tokens);
                    }
                }
                other => word.push(other),
            }
        }
        end_word(&mut tokens, &mut word, &mut at_start);
        self.unreadable |= end == End::Paren;
        tokens
    }

    /// Reads a here-document's delimiter after its `<<` and queues its body,
    /// which bash reads once the line ends.
    fn here_doc(&mut self) -> Word {
        let strip_tabs = self.chars.next_if_eq(&'-').is_some();
        while self
            .chars
            .next_if(|next| matches!(next, ' ' | '\t'))
            .is_some()
        {}
        let mut delimiter = String::new();
        let mut quoted = false;
        while let Some(ch) = self
            .chars
            .next_if(|next| !next.is_whitespace() && !";&|()<>".contains(*next))
        {
            match ch {
                '\'' | '"' => {
                    quoted = true;
                    while let Some(inner) = self.chars.next_if(|next| *next != ch) {
                        delimiter.push(inner);
                    }
                    self.unreadable |= self.chars.next().is_none();
                }
                '\\' => {
                    quoted = true;
                    if let Some(next) = self.chars.next() {
                        delimiter.push(next);
                    }
                }
                other => delimiter.push(other),
            }
        }
        self.unreadable |= delimiter.is_empty();
        self.heredocs.push(HereDoc {
            delimiter: delimiter.clone(),
            strip_tabs,
            quoted,
        });
        Word {
            text: delimiter,
            dynamic: false,
            keyword: false,
        }
    }

    /// Reads the bodies of the here-documents the line just ended opened, in
    /// order. An unquoted body's `$( )` and backticks run, so they are read as
    /// scripts; a body that never meets its delimiter leaves the text unreadable.
    fn here_bodies(&mut self, depth: usize) {
        for doc in std::mem::take(&mut self.heredocs) {
            let mut closed = false;
            let mut body = String::new();
            loop {
                let mut line = String::new();
                let mut ended = false;
                for ch in self.chars.by_ref() {
                    if ch == '\n' {
                        ended = true;
                        break;
                    }
                    line.push(ch);
                }
                let text = if doc.strip_tabs {
                    line.trim_start_matches('\t')
                } else {
                    line.as_str()
                };
                if text == doc.delimiter {
                    closed = true;
                    break;
                }
                body.push_str(text);
                body.push('\n');
                if !ended {
                    break;
                }
            }
            self.unreadable |= !closed;
            if !doc.quoted {
                self.expansions(&body, depth);
            }
        }
    }

    /// Reads the `$( )` and backtick scripts of `text`, a here-document body:
    /// its quotes are text, so only the expansions are lexed.
    fn expansions(&mut self, text: &str, depth: usize) {
        let mut inner = Lexer::new(text);
        let mut word = Partial::default();
        while let Some(ch) = inner.chars.next() {
            match ch {
                '\\' => {
                    inner.chars.next();
                }
                '$' if inner.chars.peek() != Some(&'\'') => inner.dollar(&mut word, depth),
                '`' => inner.backtick(&mut word, depth),
                _ => {}
            }
        }
        self.inner.append(&mut inner.inner);
        self.too_deep |= inner.too_deep;
        self.unreadable |= inner.unreadable || !inner.heredocs.is_empty();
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
                '`' => self.backtick(word, depth),
                other => word.text.push(other),
            }
        }
        self.unreadable = true;
    }

    /// Reads what follows a `$`: a command substitution is lexed as a script of
    /// its own, an arithmetic or parameter expansion is kept as text, and `$'…'`
    /// is a quote whose backslash escapes the next character.
    fn dollar(&mut self, word: &mut Partial, depth: usize) {
        word.started = true;
        if self.chars.next_if_eq(&'(').is_some() {
            word.dynamic = true;
            if self.chars.next_if_eq(&'(').is_some() {
                self.unreadable |= !self.skip_balanced('(', ')', 2);
                word.text.push_str("$(())");
            } else if depth >= MAX_DEPTH {
                self.too_deep = true;
                self.unreadable |= !self.skip_balanced('(', ')', 1);
                word.text.push_str("$()");
            } else {
                let body = self.script(depth.saturating_add(1), End::Paren);
                self.inner.push(body);
                word.text.push_str("$()");
            }
        } else if self.chars.next_if_eq(&'\'').is_some() {
            word.quoted = true;
            while let Some(ch) = self.chars.next() {
                match ch {
                    '\'' => return,
                    '\\' => match self.chars.next() {
                        Some(next) => word.text.push(next),
                        None => break,
                    },
                    other => word.text.push(other),
                }
            }
            self.unreadable = true;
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
            self.unreadable |= open > 0;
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

    /// Reads a backtick substitution, after its opening backtick: the body, with
    /// the `` \` ``, `\\` and `\$` escapes bash undoes there, is a script of its own.
    fn backtick(&mut self, word: &mut Partial, depth: usize) {
        word.dynamic = true;
        word.started = true;
        word.text.push_str("$()");
        let mut body = String::new();
        let mut closed = false;
        while let Some(ch) = self.chars.next() {
            match ch {
                '`' => {
                    closed = true;
                    break;
                }
                '\\' => match self.chars.next() {
                    Some(next @ ('`' | '\\' | '$')) => body.push(next),
                    Some(next) => {
                        body.push('\\');
                        body.push(next);
                    }
                    None => body.push('\\'),
                },
                other => body.push(other),
            }
        }
        self.unreadable |= !closed;
        if depth >= MAX_DEPTH {
            self.too_deep = true;
            return;
        }
        let mut inner = Lexer::new(&body);
        let script = inner.script(depth.saturating_add(1), End::Text);
        self.inner.push(script);
        self.inner.append(&mut inner.inner);
        self.too_deep |= inner.too_deep;
        self.unreadable |= inner.unreadable || !inner.heredocs.is_empty();
    }

    /// Skips to the close that balances `open` openings already read; whether it
    /// found that close.
    fn skip_balanced(&mut self, opener: char, closer: char, open: usize) -> bool {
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
        open == 0
    }
}

/// Whether `tokens` ends `name ( )`, a function's head, so a `{` next opens its body.
fn function_head(tokens: &[Token]) -> bool {
    matches!(
        tokens,
        [
            ..,
            Token::Word(_),
            Token::Op(Op::Open),
            Token::Op(Op::Close)
        ]
    )
}

/// Ends the word being read, if one began: a `{` or `}` where a command starts
/// is a group's brace, anything else a word. The name after `function` leaves
/// a command start behind it, so the body's `{` is a brace.
fn end_word(tokens: &mut Vec<Token>, word: &mut Partial, at_start: &mut bool) {
    if !word.started {
        return;
    }
    let named = tokens
        .last()
        .and_then(Token::word)
        .is_some_and(|last| last.keyword && last.text == "function");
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
    *at_start = named
        || match token {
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
