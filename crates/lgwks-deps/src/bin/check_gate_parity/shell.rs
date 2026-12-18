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

/// The text a process substitution (`<( )` or `>( )`) leaves in its word.
pub(super) const PROCESS: &str = "<()";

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
    /// The indexes in [`Lexed::scripts`] of the `$( )` and backtick bodies in it, in order.
    pub(super) subs: Vec<usize>,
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
    /// The substitutions in it, as [`Word::subs`].
    subs: Vec<usize>,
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
        let mut cases: Vec<Case> = Vec::new();
        while let Some(ch) = self.chars.next() {
            match ch {
                ' ' | '\t' | '\r' => end_word(&mut tokens, &mut word, &mut at_start, &mut cases),
                '\n' => {
                    end_word(&mut tokens, &mut word, &mut at_start, &mut cases);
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
                '$' => self.dollar(&mut word, depth, false),
                '`' => self.backtick(&mut word, depth),
                '<' | '>' if self.chars.next_if_eq(&'(').is_some() => {
                    self.process(&mut word, depth);
                }
                '|' | '&' | ';' | '(' | ')' | '<' | '>' => {
                    if matches!(ch, '<' | '>') && word.is_fd() {
                        word = Partial::default();
                    } else {
                        end_word(&mut tokens, &mut word, &mut at_start, &mut cases);
                    }
                    if ch == '<' && self.chars.next_if_eq(&'<').is_some() {
                        tokens.push(Token::Op(Op::Redirect));
                        if self.chars.next_if_eq(&'<').is_none() {
                            let delimiter = self.here_doc();
                            tokens.push(Token::Word(delimiter));
                        }
                        continue;
                    }
                    let pattern = cases.last() == Some(&Case::Pattern);
                    if ch == ')' && !pattern {
                        if parens == 0 && end == End::Paren {
                            return tokens;
                        }
                        parens = parens.saturating_sub(1);
                    }
                    if ch == '(' && !pattern {
                        parens = parens.saturating_add(1);
                    }
                    let op = self.operator(ch);
                    tokens.push(Token::Op(op));
                    if op != Op::Redirect {
                        at_start = op != Op::Close || function_head(&tokens);
                    }
                    let arm = match (op, cases.last().copied()) {
                        (Op::Close, Some(Case::Pattern)) => Some(Case::Body),
                        (Op::CaseEnd, Some(Case::Body)) => Some(Case::Pattern),
                        _ => None,
                    };
                    if let Some(arm) = arm
                        && let Some(state) = cases.last_mut()
                    {
                        *state = arm;
                        at_start |= arm == Case::Body;
                    }
                }
                other => word.push(other),
            }
        }
        end_word(&mut tokens, &mut word, &mut at_start, &mut cases);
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
            subs: Vec::new(),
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
                '$' => inner.dollar(&mut word, depth, true),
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
                '$' => self.dollar(word, depth, true),
                '`' => self.backtick(word, depth),
                other => word.text.push(other),
            }
        }
        self.unreadable = true;
    }

    /// Reads a parameter expansion's word, after its `${`, to the `}` that
    /// closes it. Quotes nest inside it as they do in bash: a `}` in `"..."` (or
    /// in `'...'` when the expansion is not itself double-quoted, where `'` is
    /// plain text) closes nothing, and a `$( )`, backtick or inner `${ }` is read
    /// whole. One that never closes leaves the text unreadable.
    fn parameter(&mut self, word: &mut Partial, depth: usize, in_double: bool) {
        if depth >= MAX_DEPTH {
            self.too_deep = true;
            self.unreadable = true;
            return;
        }
        let mut open = 1_usize;
        while let Some(ch) = self.chars.next() {
            match ch {
                '\\' => {
                    word.text.push(ch);
                    if let Some(next) = self.chars.next() {
                        word.text.push(next);
                    }
                }
                '\'' if !in_double => {
                    word.text.push(ch);
                    while let Some(inner) = self.chars.next_if(|peek| *peek != '\'') {
                        word.text.push(inner);
                    }
                    match self.chars.next() {
                        Some(close) => word.text.push(close),
                        None => break,
                    }
                }
                '"' => self.double(word, depth.saturating_add(1)),
                '$' => self.dollar(word, depth.saturating_add(1), in_double),
                '`' => self.backtick(word, depth.saturating_add(1)),
                '{' => {
                    open = open.saturating_add(1);
                    word.text.push(ch);
                }
                '}' => {
                    open = open.saturating_sub(1);
                    word.text.push(ch);
                    if open == 0 {
                        return;
                    }
                }
                other => word.text.push(other),
            }
        }
        self.unreadable = true;
    }

    /// Reads what follows a `$`: a command substitution is lexed as a script of
    /// its own, an arithmetic or parameter expansion is kept as text, and `$'…'`
    /// is a quote whose backslash escapes the next character. `in_double` says
    /// the `$` is inside double quotes, where `$'` is no quote.
    fn dollar(&mut self, word: &mut Partial, depth: usize, in_double: bool) {
        word.started = true;
        if self.chars.next_if_eq(&'(').is_some() {
            word.dynamic = true;
            if self.chars.next_if_eq(&'(').is_some() {
                self.arithmetic(word, depth);
            } else {
                self.substitution(word, depth, "$()");
            }
        } else if !in_double && self.chars.next_if_eq(&'\'').is_some() {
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
            self.parameter(word, depth, in_double);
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

    /// Reads a substitution's script after its `(`, to the `)` that closes it,
    /// and marks `word` with `marker`.
    fn substitution(&mut self, word: &mut Partial, depth: usize, marker: &str) {
        if depth >= MAX_DEPTH {
            self.too_deep = true;
            self.unreadable |= !self.skip_balanced('(', ')', 1);
        } else {
            let body = self.script(depth.saturating_add(1), End::Paren);
            self.inner.push(body);
            word.subs.push(self.inner.len());
        }
        word.text.push_str(marker);
    }

    /// Reads a process substitution after its `<(` or `>(`. Bash never reads
    /// its status, so [`PROCESS`] marks it and no assignment keeps it.
    fn process(&mut self, word: &mut Partial, depth: usize) {
        word.started = true;
        word.dynamic = true;
        self.substitution(word, depth, PROCESS);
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
        word.subs.push(self.inner.len().saturating_add(1));
        self.inner.push(script);
        self.inner.append(&mut inner.inner);
        self.too_deep |= inner.too_deep;
        self.unreadable |= inner.unreadable || !inner.heredocs.is_empty();
    }

    /// Reads an arithmetic expansion after its `$((`, to its `))`, keeping its
    /// text so a verdict sum names its variables. A `$( )` or backtick in it
    /// runs, so each is read as a script.
    fn arithmetic(&mut self, word: &mut Partial, depth: usize) {
        word.text.push_str("$((");
        let mut open = 2_usize;
        while open > 0
            && let Some(ch) = self.chars.next()
        {
            match ch {
                '(' => open = open.saturating_add(1),
                ')' => open = open.saturating_sub(1),
                _ => {}
            }
            match ch {
                '$' => self.dollar(word, depth.saturating_add(1), true),
                '`' => self.backtick(word, depth.saturating_add(1)),
                other => word.text.push(other),
            }
        }
        self.unreadable |= open > 0;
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

/// Where a `case` the script is inside stands.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Case {
    /// Between `case` and `in`.
    Head,
    /// Reading the patterns of an arm, up to the `)` that ends them.
    Pattern,
    /// Reading an arm's commands, up to its `;;`.
    Body,
}

/// Follows the `case` words of `tokens`, whose last token was just read.
fn track_case(tokens: &[Token], cases: &mut Vec<Case>) {
    let Some(word) = tokens.last().and_then(Token::word) else {
        return;
    };
    match (word.text.as_str(), word.keyword, cases.last().copied()) {
        ("case", true, _) => cases.push(Case::Head),
        ("in", _, Some(Case::Head)) => {
            if let Some(state) = cases.last_mut() {
                *state = Case::Pattern;
            }
        }
        ("esac", true, Some(Case::Body | Case::Pattern)) => {
            cases.pop();
        }
        _ => {}
    }
}

/// Ends the word being read, if one began: a `{` or `}` where a command starts
/// is a group's brace, anything else a word. The name after `function` leaves
/// a command start behind it, so the body's `{` is a brace.
fn end_word(
    tokens: &mut Vec<Token>,
    word: &mut Partial,
    at_start: &mut bool,
    cases: &mut Vec<Case>,
) {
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
            subs: done.subs,
        }),
    };
    *at_start = named
        || match token {
            Token::Op(op) => op == Op::Open,
            Token::Word(ref word) => word.keyword && OPENERS.contains(&word.text.as_str()),
        };
    tokens.push(token);
    track_case(tokens, cases);
}

#[cfg(test)]
mod tests;
