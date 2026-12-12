//! The arguments after the verb: `--json`, `--top`, `--rule`, `--base` and the
//! paths to read, refused as a typed [`OptionError`] the caller prints above
//! the usage.

use std::fmt;
use std::path::PathBuf;

use super::{Verb, census};

/// What the arguments after `script <verb>` asked for.
pub(super) struct Options {
    /// `--json`: one document instead of text.
    pub(super) json: bool,
    /// `--top`: the rows a census prints.
    pub(super) top: usize,
    /// `--rule`: the scan detectors to run, as they were typed; empty means
    /// every one of them.
    pub(super) rules: Vec<String>,
    /// `--base`: the git revision whose added lines alone are judged; `None`
    /// judges every line.
    pub(super) base: Option<String>,
    /// The paths to read; `.` when none was named.
    pub(super) roots: Vec<PathBuf>,
}

/// An argument the verb does not take, printed above the usage.
#[derive(Debug)]
pub(super) enum OptionError {
    /// The option needs a value and none followed it.
    Missing {
        /// The option as typed, such as `--top`.
        option: &'static str,
        /// What its value is, such as `a row count`.
        needs: &'static str,
    },
    /// `--top` was given a value that is not a whole number from 1 to `max`.
    Rows {
        /// The value as it was typed.
        value: String,
        /// The most rows a census prints.
        max: usize,
    },
    /// An option the verb does not take.
    NotForVerb {
        /// The option as it was typed.
        option: String,
    },
}

impl fmt::Display for OptionError {
    /// The line printed above the usage, worded as the tool always printed it.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Missing { option, needs } => write!(formatter, "{option} needs {needs}"),
            Self::Rows { ref value, max } => {
                write!(
                    formatter,
                    "--top takes a row count from 1 to {max}, not `{value}`"
                )
            }
            Self::NotForVerb { ref option } => write!(formatter, "unknown option `{option}`"),
        }
    }
}

impl std::error::Error for OptionError {}

/// Read the arguments after `script <verb>`.
///
/// # Errors
///
/// [`OptionError`] for the first argument `verb` does not take.
pub(super) fn options(verb: Verb, rest: &[String]) -> Result<Options, OptionError> {
    let mut parsed = Options {
        json: false,
        top: census::DEFAULT_TOP,
        rules: Vec::new(),
        base: None,
        roots: Vec::new(),
    };
    let mut arguments = rest.iter();
    while let Some(argument) = arguments.next() {
        take(verb, argument, &mut arguments, &mut parsed)?;
    }
    if parsed.roots.is_empty() {
        parsed.roots.push(PathBuf::from("."));
    }
    Ok(parsed)
}

/// The value that follows `option` in `rest`.
///
/// # Errors
///
/// [`OptionError::Missing`] when the arguments end at `option`.
fn value_of<'a>(
    rest: &mut std::slice::Iter<'a, String>,
    option: &'static str,
    needs: &'static str,
) -> Result<&'a String, OptionError> {
    rest.next().ok_or(OptionError::Missing { option, needs })
}

/// Apply one argument to `parsed`, taking its value from `rest` when it has one.
///
/// # Errors
///
/// [`OptionError`] when `verb` does not take `argument` or its value is missing.
fn take(
    verb: Verb,
    argument: &str,
    rest: &mut std::slice::Iter<'_, String>,
    parsed: &mut Options,
) -> Result<(), OptionError> {
    match argument {
        "--json" if verb != Verb::Census => {
            parsed.json = true;
            Ok(())
        }
        "--top" if verb == Verb::Census => {
            let value = value_of(rest, "--top", "a row count")?;
            parsed.top = census::rows(value).ok_or_else(|| OptionError::Rows {
                value: value.clone(),
                max: census::MAX_TOP,
            })?;
            Ok(())
        }
        "--rule" if verb == Verb::Scan => {
            parsed
                .rules
                .push(value_of(rest, "--rule", "a detector name")?.clone());
            Ok(())
        }
        "--base" if verb == Verb::Scan => {
            parsed.base = Some(value_of(rest, "--base", "a git revision")?.clone());
            Ok(())
        }
        unknown if unknown.starts_with("--") => {
            lgwks_std::trace::debug!(unknown, "options: an option this verb does not take");
            Err(OptionError::NotForVerb {
                option: unknown.to_owned(),
            })
        }
        path => {
            parsed.roots.push(PathBuf::from(path));
            Ok(())
        }
    }
}
