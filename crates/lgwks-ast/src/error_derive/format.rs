//! String interpolation and format attribute handling for `#[derive(Error)]` (#842).

use proc_macro2::{Literal, Span, TokenStream};

/// Appends a field placeholder to `out`.
fn push_field_placeholder(out: &mut String, idx: usize, spec_part: &str) {
    out.push_str("{__field_");
    out.push_str(&idx.to_string());
    out.push_str(spec_part);
    out.push('}');
}

/// Appends character twice to out.
fn push_pair(out: &mut String, ch: char) {
    out.push(ch);
    out.push(ch);
}

/// Why a format string cannot be rewritten onto the variant's fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum FormatError {
    /// A placeholder names a field index the variant does not have.
    IndexOutOfBounds {
        /// Whether the index came from an empty `{}` rather than a written one.
        is_auto: bool,
        /// The index the placeholder asked for.
        index: usize,
        /// How many fields the variant has.
        field_count: usize,
    },
    /// A `{` with no `}` after it.
    UnclosedBrace,
    /// A `}` that closes nothing.
    UnmatchedBrace,
    /// A named placeholder in a tuple variant, which has no field names.
    NamedFieldInTuple {
        /// The name the placeholder used.
        name: String,
    },
    /// A named placeholder that matches no field.
    UnknownField {
        /// The name the placeholder used.
        name: String,
    },
}

impl core::fmt::Display for FormatError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match *self {
            Self::IndexOutOfBounds {
                is_auto,
                index,
                field_count,
            } => {
                let label = if is_auto { "positional index" } else { "index" };
                write!(formatter, "{label} {index} >= {field_count}")
            }
            Self::UnclosedBrace => formatter.write_str("unclosed '{' in format string"),
            Self::UnmatchedBrace => formatter.write_str("unmatched '}' in format string"),
            Self::NamedFieldInTuple { ref name } => write!(
                formatter,
                "named field '{name}' used in format string for tuple variant"
            ),
            Self::UnknownField { ref name } => {
                write!(
                    formatter,
                    "unknown field '{name}' referenced in format string"
                )
            }
        }
    }
}

fn validate_and_push_index(
    out: &mut String,
    idx: usize,
    field_count: usize,
    spec_part: &str,
    is_auto: bool,
) -> Result<(), FormatError> {
    if idx >= field_count {
        tracing::debug!(idx, field_count, "out of bounds format index");
        return Err(FormatError::IndexOutOfBounds {
            is_auto,
            index: idx,
            field_count,
        });
    }
    push_field_placeholder(out, idx, spec_part);
    Ok(())
}

/// Format attribute details.
#[derive(Clone)]
pub(super) struct FormatAttr {
    /// Unescaped format string text.
    pub(super) format: String,
    /// Original literal token.
    pub(super) literal: Literal,
    /// Extra format arguments, if any.
    pub(super) extra_args: Option<TokenStream>,
    /// Span of the attribute.
    pub(super) span: Span,
}

/// Unescape a string literal without external dependencies.
pub(super) fn unescape_string_literal(lit_str: &str) -> Option<String> {
    if lit_str.starts_with('r') {
        let first_quote = lit_str.find('"')?;
        let last_quote = lit_str.rfind('"')?;
        if first_quote >= last_quote {
            return None;
        }
        return lit_str
            .get(first_quote.saturating_add(1)..last_quote)
            .map(|sub| sub.to_owned());
    }

    if lit_str.starts_with('"') && lit_str.ends_with('"') && lit_str.len() >= 2 {
        let content = lit_str.get(1..lit_str.len().saturating_sub(1))?;
        let mut out = String::with_capacity(content.len());
        let mut chars = content.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                let esc_ch = chars.next()?;
                match esc_ch {
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    '\\' => out.push('\\'),
                    '0' => out.push('\0'),
                    '"' => out.push('"'),
                    '\'' => out.push('\''),
                    '\n' => while chars.next_if(|next_ch| next_ch.is_whitespace()).is_some() {},
                    other => {
                        out.push('\\');
                        out.push(other);
                    }
                }
            } else {
                out.push(ch);
            }
        }
        return Some(out);
    }

    None
}

/// Rewrite `{0}`, `{1}`, `{}` placeholders in `fmt` to `{__field_0}`, `{__field_1}`, etc.
pub(super) fn rewrite_format_string(
    fmt: &str,
    is_tuple: bool,
    field_names: &[String],
    field_count: usize,
) -> Result<String, FormatError> {
    let mut out = String::with_capacity(fmt.len().saturating_add(16));
    let mut chars = fmt.chars().peekable();
    let mut auto_idx: usize = 0;

    while let Some(ch) = chars.next() {
        if ch == '{' {
            if chars.next_if_eq(&'{').is_some() {
                push_pair(&mut out, '{');
                continue;
            }
            let mut inside = String::new();
            let mut closed = false;
            for inner_ch in chars.by_ref() {
                if inner_ch == '}' {
                    closed = true;
                    break;
                }
                inside.push(inner_ch);
            }
            if !closed {
                tracing::debug!("unclosed '{{' in format string");
                return Err(FormatError::UnclosedBrace);
            }

            let (arg_part, spec_part) = match inside.find(':') {
                Some(idx) => {
                    let mut arg_slice: &str = "";
                    if let Some(slice) = inside.get(..idx) {
                        arg_slice = slice;
                    }
                    let mut spec_slice: &str = "";
                    if let Some(slice) = inside.get(idx..) {
                        spec_slice = slice;
                    }
                    (arg_slice.trim(), spec_slice)
                }
                None => (inside.trim(), ""),
            };

            if arg_part.is_empty() {
                validate_and_push_index(&mut out, auto_idx, field_count, spec_part, true)?;
                auto_idx = auto_idx.saturating_add(1);
            } else if let Ok(num) = arg_part.parse::<usize>() {
                validate_and_push_index(&mut out, num, field_count, spec_part, false)?;
            } else {
                if is_tuple {
                    tracing::debug!(
                        arg_part,
                        "named field used in format string for tuple variant"
                    );
                    return Err(FormatError::NamedFieldInTuple {
                        name: arg_part.to_owned(),
                    });
                }
                if !field_names.iter().any(|name_item| name_item == arg_part) {
                    tracing::debug!(arg_part, "unknown field referenced in format string");
                    return Err(FormatError::UnknownField {
                        name: arg_part.to_owned(),
                    });
                }
                out.push('{');
                out.push_str(arg_part);
                out.push_str(spec_part);
                out.push('}');
            }
        } else if ch == '}' {
            if chars.next_if_eq(&'}').is_some() {
                push_pair(&mut out, '}');
                continue;
            }
            tracing::debug!("unmatched '}}' in format string");
            return Err(FormatError::UnmatchedBrace);
        } else {
            out.push(ch);
        }
    }

    Ok(out)
}

/// The extra arguments of an `#[error("...", args)]` with each field shorthand
/// rewritten onto the binding the arm makes for that field (#1151): `.0` reads
/// tuple field 0 and `.name` reads field `name`, as thiserror documents.
///
/// A `.` is a shorthand where an expression may start: first in a group or
/// after any punctuation but `.`. After a name, a literal or a group it is a
/// method call or a field access and is kept. The lexer reads `.1.len()` as
/// `.` then the float `1.`, so a literal splits at its `.` into the index and
/// what follows.
pub(super) fn rewrite_shorthands(
    tokens: TokenStream,
    names: Option<&[String]>,
    field_count: usize,
) -> Result<TokenStream, super::cursor::ErrorDeriveError> {
    use proc_macro2::{Group, Ident, Punct, Spacing, TokenTree};
    let mut out: Vec<TokenTree> = Vec::new();
    let mut trees = tokens.into_iter();
    let mut starts = true;
    while let Some(tree) = trees.next() {
        match tree {
            TokenTree::Punct(ref dot) if dot.as_char() == '.' && starts => {
                let field = trees.next();
                match (field, names) {
                    (Some(TokenTree::Ident(name)), Some(names))
                        if names.iter().any(|known| name == known.as_str()) =>
                    {
                        out.push(TokenTree::Ident(name));
                    }
                    (Some(TokenTree::Literal(index)), None) => {
                        let text = index.to_string();
                        let (head, tail) = match text.split_once('.') {
                            Some((head, tail)) => (head.to_owned(), Some(tail.to_owned())),
                            None => (text, None),
                        };
                        let slot = match head.parse::<usize>() {
                            Ok(slot) if slot < field_count => slot,
                            Ok(_) | Err(_) => {
                                return super::cursor::refuse(
                                    index.span(),
                                    format!("`.{head}` names no field of this shape"),
                                );
                            }
                        };
                        out.push(TokenTree::Ident(Ident::new(
                            &format!("__field_{slot}"),
                            Span::call_site(),
                        )));
                        if let Some(tail) = tail {
                            out.push(TokenTree::Punct(Punct::new('.', Spacing::Alone)));
                            if !tail.is_empty() {
                                let Ok(nested) = tail.parse::<usize>() else {
                                    return super::cursor::refuse(
                                        index.span(),
                                        format!("`.{text}` is not a field path", text = index),
                                    );
                                };
                                out.push(TokenTree::Literal(Literal::usize_unsuffixed(nested)));
                            }
                        }
                    }
                    (other, _) => {
                        let at = match other {
                            Some(ref tree) => tree.span(),
                            None => dot.span(),
                        };
                        return super::cursor::refuse(
                            at,
                            "expected `.0` or `.field` naming a field of this shape",
                        );
                    }
                }
                starts = false;
            }
            TokenTree::Punct(punct) => {
                starts = punct.as_char() != '.';
                out.push(TokenTree::Punct(punct));
            }
            TokenTree::Group(group) => {
                let inner = rewrite_shorthands(group.stream(), names, field_count)?;
                let mut rebuilt = Group::new(group.delimiter(), inner);
                rebuilt.set_span(group.span());
                out.push(TokenTree::Group(rebuilt));
                starts = false;
            }
            TokenTree::Ident(_) | TokenTree::Literal(_) => {
                starts = false;
                out.push(tree);
            }
        }
    }
    Ok(out.into_iter().collect())
}

/// Each rule of [`rewrite_shorthands`] (#1151), read off the rewritten tokens.
#[cfg(test)]
mod shorthand_tests {
    use core::str::FromStr;

    use proc_macro2::TokenStream;

    use super::rewrite_shorthands;

    /// The rewrite of `args` for a tuple shape of `count` fields.
    fn tuple(args: &str, count: usize) -> Result<String, String> {
        let tokens = TokenStream::from_str(args).map_err(|error| error.to_string())?;
        rewrite_shorthands(tokens, None, count)
            .map(|out| out.to_string())
            .map_err(|refusal| refusal.message().to_owned())
    }

    /// The rewrite of `args` for a named shape with `names`.
    fn named(args: &str, names: &[&str]) -> Result<String, String> {
        let tokens = TokenStream::from_str(args).map_err(|error| error.to_string())?;
        let names: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
        rewrite_shorthands(tokens, Some(&names), names.len())
            .map(|out| out.to_string())
            .map_err(|refusal| refusal.message().to_owned())
    }

    #[test]
    fn a_leading_or_punctuated_dot_reads_a_field() -> Result<(), String> {
        assert_eq!(tuple(".0", 1)?, "__field_0");
        assert_eq!(tuple(".0 , .1", 2)?, "__field_0 , __field_1");
        assert_eq!(tuple("* .1", 2)?, "* __field_1");
        assert_eq!(tuple("f (.1)", 2)?, "f (__field_1)");
        assert_eq!(tuple(".1.len()", 2)?, "__field_1 . len ()");
        assert_eq!(tuple(".0.1", 1)?, "__field_0 . 1");
        assert_eq!(
            named(".what , .path.display()", &["what", "path"])?,
            "what , path . display ()"
        );
        Ok(())
    }

    #[test]
    fn a_dot_after_a_name_or_group_is_kept() -> Result<(), String> {
        assert_eq!(tuple("x.len()", 0)?, "x . len ()");
        assert_eq!(tuple("(x).len()", 0)?, "(x) . len ()");
        assert_eq!(tuple("1.max(2)", 0)?, "1 . max (2)");
        assert_eq!(named("self_.what", &["what"])?, "self_ . what");
        Ok(())
    }

    #[test]
    fn a_shorthand_naming_no_field_is_refused() {
        assert!(tuple(".2", 2).is_err(), "index 2 of two fields");
        assert!(tuple(".0", 0).is_err(), "a unit shape has no field");
        assert!(tuple(".name", 1).is_err(), "a tuple shape has no names");
        assert!(
            named(".0", &["what"]).is_err(),
            "a named shape has no positions"
        );
        assert!(named(".who", &["what"]).is_err(), "an unknown name");
        assert!(tuple(".", 1).is_err(), "a dot naming nothing");
    }
}
