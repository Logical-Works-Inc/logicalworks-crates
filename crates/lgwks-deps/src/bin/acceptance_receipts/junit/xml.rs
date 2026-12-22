//! Well-formed XML scanning for nextest JUnit reports, with typed malformation errors.

use crate::{head_of, tail_of};

/// The attribute `key` of a tag.
fn attribute(tag: &Tag, key: &str) -> Option<String> {
    tag.attributes
        .iter()
        .find(|pair| pair.0 == key)
        .map(|pair| pair.1.clone())
}

/// The character an XML entity stands for.
fn entity_char(entity: &str) -> Option<char> {
    match entity {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        numeric => numeric
            .strip_prefix('#')
            .and_then(|digits| match digits.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok(),
                None => digits.parse::<u32>().ok(),
            })
            .and_then(char::from_u32),
    }
}

/// A decoded XML attribute value.
fn decode_entities(raw: &str) -> String {
    let mut out = String::new();
    let mut rest = raw;
    while let Some(start) = rest.find('&') {
        out.push_str(head_of(rest, start));
        let after = tail_of(rest, start.saturating_add(1));
        let Some((entity, remainder)) = after.split_once(';') else {
            out.push('&');
            rest = after;
            continue;
        };
        match entity_char(entity) {
            Some(ch) => out.push(ch),
            None => {
                out.push('&');
                out.push_str(entity);
                out.push(';');
            }
        }
        rest = remainder;
    }
    out.push_str(rest);
    out
}

/// One element's tag, as the scanner reads it.
struct Tag {
    /// The element name.
    name: String,
    /// The attributes, decoded.
    attributes: Vec<(String, String)>,
    /// Whether the tag closes itself.
    empty: bool,
}

/// Reads the inside of a start tag (between `<` and `>`).
fn read_tag(inside: &str) -> Option<Tag> {
    let trimmed = inside.trim();
    let (body, empty) = match trimmed.strip_suffix('/') {
        Some(front) => (front, true),
        None => (trimmed, false),
    };
    let (name, after_name) = match body.split_once(char::is_whitespace) {
        Some(parts) => parts,
        None => (body, ""),
    };
    if name.is_empty() {
        return None;
    }
    let mut attributes = Vec::new();
    let mut rest = after_name.trim_start();
    while !rest.is_empty() {
        let (key, after_key) = rest.split_once('=')?;
        let after_key = after_key.trim_start();
        let quote = after_key
            .chars()
            .next()
            .filter(|ch| *ch == '"' || *ch == '\'')?;
        let (value, remainder) = tail_of(after_key, 1).split_once(quote)?;
        attributes.push((key.trim().to_owned(), decode_entities(value)));
        rest = remainder.trim_start();
    }
    Some(Tag {
        name: name.to_owned(),
        attributes,
        empty,
    })
}

/// A `<testcase>` as the report states it.
pub(super) struct Case {
    /// Its `name`, when it has one.
    pub(super) name: Option<String>,
    /// Its `classname`, when it has one.
    pub(super) classname: Option<String>,
    /// Its `time` in seconds, as written.
    pub(super) time: Option<String>,
    /// Whether a `<failure>` or `<error>` child is present.
    pub(super) failed: bool,
    /// Whether a `<skipped>` child is present.
    pub(super) skipped: bool,
}

/// Why a JUnit XML document is not well-formed.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum XmlError {
    /// An XML comment was never closed.
    CommentNotClosed,
    /// A CDATA section was never closed.
    CdataNotClosed,
    /// An opening angle bracket had no closing bracket.
    TagNotClosed,
    /// A closing tag had no matching start tag.
    MissingStartTag,
    /// A closing tag named a different element than the open start tag.
    MismatchedTag {
        /// The open start tag.
        open: String,
        /// The observed closing tag.
        close: String,
    },
    /// A start tag could not be parsed.
    MalformedTag,
    /// More than one root element appeared.
    ExtraRoot,
    /// An element remained open at end of input.
    UnclosedElement,
    /// The document held no root element.
    NoDocumentElement,
}

impl std::fmt::Display for XmlError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::CommentNotClosed => formatter.write_str("a comment is not closed"),
            Self::CdataNotClosed => formatter.write_str("a CDATA section is not closed"),
            Self::TagNotClosed => formatter.write_str("a tag is not closed"),
            Self::MissingStartTag => formatter.write_str("an end tag has no start tag"),
            Self::MismatchedTag {
                ref open,
                ref close,
            } => {
                write!(formatter, "</{close}> closes <{open}>")
            }
            Self::MalformedTag => formatter.write_str("a tag is malformed"),
            Self::ExtraRoot => formatter.write_str("junk after the document element"),
            Self::UnclosedElement => formatter.write_str("an element is not closed"),
            Self::NoDocumentElement => formatter.write_str("no document element"),
        }
    }
}

impl std::error::Error for XmlError {}

/// Logs why a document is not well-formed, then hands the typed error back.
fn xml_error<T>(error: XmlError) -> Result<T, XmlError> {
    lgwks_std::trace::debug!(%error, "a JUnit document is malformed");
    Err(error)
}

/// Every `<testcase>` of a well-formed XML document, or why it is not one.
pub(super) fn read_cases(text: &str) -> Result<Vec<Case>, XmlError> {
    let mut cases: Vec<Case> = Vec::new();
    let mut stack: Vec<(String, Option<usize>)> = Vec::new();
    let mut roots = 0_usize;
    let mut rest = text;
    while let Some(open) = rest.find('<') {
        rest = tail_of(rest, open.saturating_add(1));
        if let Some(after) = rest.strip_prefix("!--") {
            let Some(end) = after.find("-->") else {
                return xml_error(XmlError::CommentNotClosed);
            };
            rest = tail_of(after, end.saturating_add(3));
            continue;
        }
        if let Some(after) = rest.strip_prefix("![CDATA[") {
            let Some(end) = after.find("]]>") else {
                return xml_error(XmlError::CdataNotClosed);
            };
            rest = tail_of(after, end.saturating_add(3));
            continue;
        }
        let Some(end) = rest.find('>') else {
            return xml_error(XmlError::TagNotClosed);
        };
        let inside = head_of(rest, end);
        rest = tail_of(rest, end.saturating_add(1));
        if inside.starts_with('?') || inside.starts_with('!') {
            continue;
        }
        if let Some(closing) = inside.strip_prefix('/') {
            let Some((name, _)) = stack.pop() else {
                return xml_error(XmlError::MissingStartTag);
            };
            if name != closing.trim() {
                return xml_error(XmlError::MismatchedTag {
                    open: name,
                    close: closing.trim().to_owned(),
                });
            }
            continue;
        }
        let Some(tag) = read_tag(inside) else {
            return xml_error(XmlError::MalformedTag);
        };
        if stack.is_empty() {
            roots = roots.saturating_add(1);
            if roots > 1 {
                return xml_error(XmlError::ExtraRoot);
            }
        }
        let parent_case = stack.last().and_then(|entry| entry.1);
        if let Some(case) = parent_case.and_then(|index| cases.get_mut(index)) {
            match tag.name.as_str() {
                "failure" | "error" => case.failed = true,
                "skipped" => case.skipped = true,
                _ => {}
            }
        }
        let own_case = if tag.name == "testcase" {
            cases.push(Case {
                name: attribute(&tag, "name"),
                classname: attribute(&tag, "classname"),
                time: attribute(&tag, "time"),
                failed: false,
                skipped: false,
            });
            Some(cases.len().saturating_sub(1))
        } else {
            None
        };
        if !tag.empty {
            stack.push((tag.name, own_case));
        }
    }
    if !stack.is_empty() {
        return xml_error(XmlError::UnclosedElement);
    }
    if roots == 0 {
        return xml_error(XmlError::NoDocumentElement);
    }
    Ok(cases)
}
