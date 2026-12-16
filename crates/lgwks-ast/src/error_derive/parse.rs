//! Attribute and token parsing for `#[derive(Error)]` (#842).

use proc_macro2::{Delimiter, Ident, Span, TokenStream, TokenTree};
use quote::quote;

use super::cursor::{ErrorDeriveError, TokenCursor, refuse};
use super::format::{FormatAttr, unescape_string_literal};

/// An attribute parsed from source tokens.
pub(super) enum Attribute {
    /// `#[error("...")]` with optional extra arguments.
    ErrorFormat(FormatAttr),
    /// `#[error(transparent)]`.
    Transparent(Span),
    /// `#[from]`.
    From,
    /// `#[source]`.
    Source,
    /// An ignored attribute (such as `#[doc]`, `#[derive]`, `#[allow]`).
    Other,
}

impl Attribute {
    pub(super) fn error_format(&self) -> Option<&FormatAttr> {
        match *self {
            Self::ErrorFormat(ref fmt) => Some(fmt),
            Self::Transparent(_) | Self::From | Self::Source | Self::Other => None,
        }
    }

    pub(super) fn transparent_span(&self) -> Option<Span> {
        match *self {
            Self::Transparent(ref sp) => Some(*sp),
            Self::ErrorFormat(_) | Self::From | Self::Source | Self::Other => None,
        }
    }
}

/// A parsed field of a struct or variant.
pub(super) struct ParsedField {
    /// Field name if named field, None if tuple field.
    pub(super) name: Option<Ident>,
    /// Whether field has `#[from]`.
    pub(super) is_from: bool,
    /// Whether field has `#[source]` or is named `source`.
    pub(super) is_source: bool,
    /// Type of the field as tokens.
    pub(super) ty: TokenStream,
    /// Whether the type is written `Option<..>`, by any path to `Option`: such a
    /// source makes `source()` that option (#1151).
    pub(super) is_optional: bool,
    /// Span of the field.
    pub(super) span: Span,
}

/// A parsed enum variant.
pub(super) struct ParsedVariant {
    /// Variant name.
    pub(super) name: Ident,
    /// Format string attribute if present.
    pub(super) error_format: Option<FormatAttr>,
    /// Whether marked `#[error(transparent)]`.
    pub(super) is_transparent: bool,
    /// Fields of the variant.
    pub(super) fields: Vec<ParsedField>,
    /// Whether fields are named.
    pub(super) is_named: bool,
}

/// Parse attributes starting at `cursor`.
pub(super) fn parse_attributes(
    cursor: &mut TokenCursor,
) -> Result<Vec<Attribute>, ErrorDeriveError> {
    let mut attrs = Vec::new();
    while let Some(TokenTree::Punct(punct)) = cursor.peek() {
        if punct.as_char() != '#' {
            break;
        }
        let _hash = cursor.next();
        let Some(TokenTree::Group(grp)) = cursor.next() else {
            break;
        };
        if grp.delimiter() != Delimiter::Bracket {
            continue;
        }
        let mut inner_cursor = TokenCursor::new(grp.stream());
        let Some(TokenTree::Ident(ident)) = inner_cursor.next() else {
            continue;
        };
        let ident_str = ident.to_string();
        if ident_str == "error" {
            let Some(TokenTree::Group(paren_group)) = inner_cursor.next() else {
                return refuse(
                    ident.span(),
                    "expected #[error(\"...\")] or #[error(transparent)]",
                );
            };
            if paren_group.delimiter() != Delimiter::Parenthesis {
                return refuse(ident.span(), "expected parenthesis after #[error ...]");
            }
            let mut paren_cursor = TokenCursor::new(paren_group.stream());
            let Some(first_tok) = paren_cursor.next() else {
                return refuse(ident.span(), "#[error(...)] requires arguments");
            };
            match first_tok {
                TokenTree::Ident(ref inner_id) if inner_id == "transparent" => {
                    attrs.push(Attribute::Transparent(ident.span()));
                }
                TokenTree::Literal(lit) => {
                    let lit_str = lit.to_string();
                    let Some(unescaped) = unescape_string_literal(&lit_str) else {
                        return refuse(lit.span(), "expected string literal inside #[error(...)]");
                    };
                    let extra_args = if let Some(TokenTree::Punct(punct)) = paren_cursor.peek() {
                        if punct.as_char() == ',' {
                            paren_cursor.advance();
                            let mut extra_tokens = Vec::new();
                            while let Some(tok) = paren_cursor.next() {
                                extra_tokens.push(tok);
                            }
                            if extra_tokens.is_empty() {
                                None
                            } else {
                                Some(extra_tokens.into_iter().collect::<TokenStream>())
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    attrs.push(Attribute::ErrorFormat(FormatAttr {
                        format: unescaped,
                        literal: lit,
                        extra_args,
                        span: ident.span(),
                    }));
                }
                other @ TokenTree::Group(_)
                | other @ TokenTree::Ident(_)
                | other @ TokenTree::Punct(_) => {
                    return refuse(
                        other.span(),
                        "expected string literal or 'transparent' inside #[error(...)]",
                    );
                }
            }
        } else if ident_str == "from" {
            attrs.push(Attribute::From);
        } else if ident_str == "source" {
            attrs.push(Attribute::Source);
        } else {
            attrs.push(Attribute::Other);
        }
    }
    Ok(attrs)
}

/// Parse fields from a delimited stream (parenthesis or braces).
pub(super) fn parse_fields(
    stream: TokenStream,
    is_named: bool,
) -> Result<Vec<ParsedField>, ErrorDeriveError> {
    let mut cursor = TokenCursor::new(stream);
    let mut fields = Vec::new();

    while !cursor.is_empty() {
        let attrs = parse_attributes(&mut cursor)?;
        let mut is_from = false;
        let mut is_source = false;

        for attr in attrs {
            match attr {
                Attribute::From => is_from = true,
                Attribute::Source => is_source = true,
                Attribute::ErrorFormat(_) | Attribute::Transparent(_) | Attribute::Other => {}
            }
        }

        cursor.skip_visibility();

        let name = if is_named {
            let Some(TokenTree::Ident(ident_val)) = cursor.next() else {
                break;
            };
            if let Some(TokenTree::Punct(punct)) = cursor.next() {
                if punct.as_char() != ':' {
                    return refuse(punct.span(), "expected ':' after field name");
                }
            } else {
                return refuse(ident_val.span(), "expected ':' after field name");
            }
            Some(ident_val)
        } else {
            None
        };

        let mut span = cursor.current_span();
        if let Some(ref ident_val) = name {
            span = ident_val.span();
        }

        if let Some(ref ident_val) = name
            && ident_val == "source"
        {
            is_source = true;
        }
        if is_from {
            is_source = true;
        }

        let mut ty_tokens = Vec::new();
        let mut angle_depth: usize = 0;
        let mut prev_dash_joint = false;
        while let Some(tok_ref) = cursor.peek() {
            let is_top_comma = matches!(
                tok_ref,
                TokenTree::Punct(ref punct) if punct.as_char() == ',' && angle_depth == 0
            );
            if is_top_comma {
                cursor.advance();
                break;
            }
            match tok_ref {
                TokenTree::Punct(ref punct) if punct.as_char() == '<' => {
                    angle_depth = angle_depth.saturating_add(1);
                    prev_dash_joint = false;
                }
                TokenTree::Punct(ref punct) if punct.as_char() == '>' => {
                    if !prev_dash_joint {
                        angle_depth = angle_depth.saturating_sub(1);
                    }
                    prev_dash_joint = false;
                }
                TokenTree::Punct(ref punct) => {
                    prev_dash_joint =
                        punct.as_char() == '-' && punct.spacing() == proc_macro2::Spacing::Joint;
                }
                TokenTree::Group(_) | TokenTree::Ident(_) | TokenTree::Literal(_) => {
                    prev_dash_joint = false;
                }
            }
            if let Some(tok) = cursor.next() {
                ty_tokens.push(tok);
            }
        }

        if ty_tokens.is_empty() && name.is_none() {
            break;
        }

        let is_optional = spells_option(&ty_tokens);
        fields.push(ParsedField {
            name,
            is_from,
            is_source,
            is_optional,
            ty: ty_tokens.into_iter().collect(),
            span,
        });
    }

    Ok(fields)
}

/// Whether the type tokens spell `Option<..>`: a path whose last segment before
/// the first `<` is `Option`. A derive sees only the written type, so an alias
/// for `Option` is not recognised, as in thiserror. A box needs no spelling: the
/// generated `source` reads it from the real type.
fn spells_option(ty_tokens: &[TokenTree]) -> bool {
    let mut last: Option<&Ident> = None;
    for tree in ty_tokens {
        match *tree {
            TokenTree::Ident(ref ident) => last = Some(ident),
            TokenTree::Punct(ref punct) if punct.as_char() == '<' => {
                return last.is_some_and(|name| name == "Option");
            }
            TokenTree::Punct(ref punct) if punct.as_char() == ':' => {}
            TokenTree::Punct(_) | TokenTree::Group(_) | TokenTree::Literal(_) => return false,
        }
    }
    false
}

/// Parse generics from `cursor` if leading token is `<`.
pub(super) fn parse_generics(
    cursor: &mut TokenCursor,
) -> Result<(Option<TokenStream>, Option<TokenStream>), ErrorDeriveError> {
    let Some(TokenTree::Punct(punct)) = cursor.peek() else {
        return Ok((None, None));
    };
    if punct.as_char() != '<' {
        return Ok((None, None));
    }
    cursor.advance();

    let mut depth: usize = 1;
    let mut generics_tokens = Vec::new();
    let mut prev_dash_joint = false;

    while let Some(tok) = cursor.next() {
        match tok {
            TokenTree::Punct(ref punct) if punct.as_char() == '<' => {
                depth = depth.saturating_add(1);
                prev_dash_joint = false;
                generics_tokens.push(TokenTree::Punct(punct.clone()));
            }
            // The `>` of a `->` closes no generic; any other `>` closes one.
            TokenTree::Punct(ref punct) if punct.as_char() == '>' => {
                let arrow = prev_dash_joint;
                prev_dash_joint = false;
                if !arrow {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        break;
                    }
                }
                generics_tokens.push(TokenTree::Punct(punct.clone()));
            }
            TokenTree::Punct(ref punct)
                if punct.as_char() == '-' && punct.spacing() == proc_macro2::Spacing::Joint =>
            {
                prev_dash_joint = true;
                generics_tokens.push(TokenTree::Punct(punct.clone()));
            }
            other @ TokenTree::Group(_)
            | other @ TokenTree::Ident(_)
            | other @ TokenTree::Punct(_)
            | other @ TokenTree::Literal(_) => {
                prev_dash_joint = false;
                generics_tokens.push(other);
            }
        }
    }

    if depth != 0 {
        return refuse(cursor.current_span(), "unclosed '<' in generic parameters");
    }

    let impl_generics = Some(quote!( < #(#generics_tokens)* > ));
    let param_names = split_generic_param_names(generics_tokens);

    let ty_generics = if param_names.is_empty() {
        None
    } else {
        Some(quote!( < #(#param_names),* > ))
    };

    Ok((impl_generics, ty_generics))
}

/// Split generic parameter tokens on top-level commas and extract each
/// parameter's identifier or lifetime for `ty_generics`.
fn split_generic_param_names(generics_tokens: Vec<TokenTree>) -> Vec<TokenStream> {
    let mut param_names: Vec<TokenStream> = Vec::new();
    let mut current_param: Vec<TokenTree> = Vec::new();
    let mut angle_depth: usize = 0;
    let mut prev_is_dash_joint = false;

    for tok in generics_tokens {
        match tok {
            TokenTree::Group(grp) => {
                prev_is_dash_joint = false;
                current_param.push(TokenTree::Group(grp));
            }
            TokenTree::Punct(ref punct) if punct.as_char() == '<' => {
                angle_depth = angle_depth.saturating_add(1);
                prev_is_dash_joint = false;
                current_param.push(TokenTree::Punct(punct.clone()));
            }
            TokenTree::Punct(ref punct) if punct.as_char() == '>' => {
                if !prev_is_dash_joint {
                    angle_depth = angle_depth.saturating_sub(1);
                }
                prev_is_dash_joint = false;
                current_param.push(TokenTree::Punct(punct.clone()));
            }
            TokenTree::Punct(ref punct)
                if punct.as_char() == '-' && punct.spacing() == proc_macro2::Spacing::Joint =>
            {
                prev_is_dash_joint = true;
                current_param.push(TokenTree::Punct(punct.clone()));
            }
            TokenTree::Punct(ref punct) if punct.as_char() == ',' && angle_depth == 0 => {
                if let Some(name_stream) = extract_param_name(&current_param) {
                    param_names.push(name_stream);
                }
                current_param.clear();
                prev_is_dash_joint = false;
            }
            other @ TokenTree::Ident(_)
            | other @ TokenTree::Punct(_)
            | other @ TokenTree::Literal(_) => {
                prev_is_dash_joint = false;
                current_param.push(other);
            }
        }
    }
    if !current_param.is_empty()
        && let Some(name_stream) = extract_param_name(&current_param)
    {
        param_names.push(name_stream);
    }

    param_names
}

/// Extract parameter identifier or lifetime from a slice of generic parameter tokens.
fn extract_param_name(tokens: &[TokenTree]) -> Option<TokenStream> {
    let first = tokens.first()?;
    match *first {
        TokenTree::Punct(ref punct) if punct.as_char() == '\'' => {
            let second = tokens.get(1)?;
            Some(quote!( #first #second ))
        }
        TokenTree::Ident(ref ident_tok) if ident_tok == "const" => {
            let second = tokens.get(1)?;
            Some(quote!( #second ))
        }
        TokenTree::Ident(_) => Some(quote!( #first )),
        TokenTree::Group(_) | TokenTree::Punct(_) | TokenTree::Literal(_) => None,
    }
}

/// Parse where clause from `cursor` if present.
pub(super) fn parse_where_clause(cursor: &mut TokenCursor) -> Option<TokenStream> {
    if let Some(TokenTree::Ident(ident_tok)) = cursor.peek()
        && ident_tok == "where"
    {
        cursor.advance();
        let mut where_tokens = Vec::new();
        while let Some(tok_ref) = cursor.peek() {
            match tok_ref {
                TokenTree::Group(grp)
                    if grp.delimiter() == Delimiter::Brace
                        || grp.delimiter() == Delimiter::Parenthesis =>
                {
                    break;
                }
                TokenTree::Punct(punct) if punct.as_char() == ';' => break,
                TokenTree::Group(_)
                | TokenTree::Ident(_)
                | TokenTree::Punct(_)
                | TokenTree::Literal(_) => {
                    if let Some(tok) = cursor.next() {
                        where_tokens.push(tok);
                    }
                }
            }
        }
        return Some(quote!( where #(#where_tokens)* ));
    }
    None
}
