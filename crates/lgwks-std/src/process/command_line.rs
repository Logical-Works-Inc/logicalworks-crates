//! What a Windows process start reads as text: the command line and the
//! environment block, as UTF-16 units.
//!
//! Pure, so every host judges it. A Windows process receives one string and
//! splits it itself, so the arguments arrive whole only if they are quoted the
//! way the splitter unquotes them; the rules are Microsoft's, on the
//! `CommandLineToArgvW` page. The environment is one sorted block of
//! `name=value` strings (the `CreateProcessW` page).
//!
//! The Windows launch reads it (`windows::launch`); elsewhere only the tests
//! compile it.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

#[cfg(test)]
mod tests;

/// The longest command line `CreateProcessW` takes, its closing NUL included.
const MAX_COMMAND_LINE: usize = 32_767;

/// `"`.
const QUOTE: u16 = 0x22;
/// `\`.
const BACKSLASH: u16 = 0x5C;
/// `=`.
const EQUALS: u16 = 0x3D;
/// A space, which ends an unquoted argument.
const SPACE: u16 = 0x20;
/// A tab, which ends an unquoted argument.
const TAB: u16 = 0x09;

/// Why a command line or an environment block was refused. No variant carries
/// the text: an argument or a value may be a secret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TextRefusal {
    /// The program holds `"`, which its place in the line cannot escape.
    QuoteInProgram,
    /// The program or an argument holds a NUL, which would end the line there.
    NulInArgument,
    /// The line is longer than `CreateProcessW` takes.
    CommandLineTooLong,
    /// A variable has no name.
    EmptyName,
    /// A name holds `=` past its first unit, so it would read back shorter.
    EqualsInName,
    /// A name or a value holds a NUL, which would end the variable there.
    NulInVariable,
    /// The caller changes one variable twice, its names equal but for case.
    ChangedTwice,
}

impl TextRefusal {
    /// What is wrong, with none of the text.
    pub(super) const fn reason(self) -> &'static str {
        match self {
            Self::QuoteInProgram => "the program holds a quotation mark",
            Self::NulInArgument => "the program or an argument holds a NUL",
            Self::CommandLineTooLong => "the command line is longer than Windows takes",
            Self::EmptyName => "a variable has no name",
            Self::EqualsInName => "a variable's name holds an equals sign",
            Self::NulInVariable => "a variable holds a NUL",
            Self::ChangedTwice => "one variable is changed twice",
        }
    }
}

impl fmt::Display for TextRefusal {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(self.reason())
    }
}

impl std::error::Error for TextRefusal {}

/// `refusal` as an `Err`, traced on the way out.
fn refused<T>(refusal: TextRefusal) -> Result<T, TextRefusal> {
    #[cfg(feature = "trace")]
    crate::trace::debug!(error = %refusal, "windows start text: returning an error to the caller");
    Err(refusal)
}

/// The command line that splits back into `program` and `arguments`, with its
/// closing NUL.
///
/// It is for a program that splits its line by Microsoft's rules. A batch file
/// is not one: `cmd.exe` reads the line again by rules of its own.
///
/// # Errors
///
/// A `"` in the program, a NUL anywhere, and a line past the length
/// `CreateProcessW` takes.
pub(super) fn command_line<'text>(
    program: &[u16],
    arguments: impl IntoIterator<Item = &'text [u16]>,
) -> Result<Vec<u16>, TextRefusal> {
    if program.contains(&QUOTE) {
        return refused(TextRefusal::QuoteInProgram);
    }
    if program.contains(&0) {
        return refused(TextRefusal::NulInArgument);
    }
    let mut line = vec![QUOTE];
    line.extend_from_slice(program);
    line.push(QUOTE);
    for argument in arguments {
        if argument.contains(&0) {
            return refused(TextRefusal::NulInArgument);
        }
        line.push(SPACE);
        quote_into(&mut line, argument);
        if line.len() >= MAX_COMMAND_LINE {
            break;
        }
    }
    line.push(0);
    if line.len() > MAX_COMMAND_LINE {
        return refused(TextRefusal::CommandLineTooLong);
    }
    Ok(line)
}

/// Append `argument`, quoted only where the splitter would otherwise change
/// it, as `std` does: some programs read their line raw.
fn quote_into(line: &mut Vec<u16>, argument: &[u16]) {
    let quoted = argument.is_empty()
        || argument
            .iter()
            .any(|unit| [SPACE, TAB, QUOTE].contains(unit));
    if !quoted {
        line.extend_from_slice(argument);
        return;
    }
    line.push(QUOTE);
    let mut backslashes = 0_usize;
    for &unit in argument {
        if unit == QUOTE {
            // Doubled, and one more: the quotation mark is then a literal.
            line.extend(std::iter::repeat_n(
                BACKSLASH,
                backslashes.saturating_add(1),
            ));
        }
        backslashes = if unit == BACKSLASH {
            backslashes.saturating_add(1)
        } else {
            0
        };
        line.push(unit);
    }
    // Doubled, so the closing quotation mark still closes.
    line.extend(std::iter::repeat_n(BACKSLASH, backslashes));
    line.push(QUOTE);
}

/// The environment block of `inherited` with `changes` laid over it: sorted by
/// name without regard to case, each variable closed by a NUL and the block by
/// one more.
///
/// A change replaces the value of the inherited variable whose name is equal
/// but for case, whose own spelling stays, as in `std`; a change to `None`
/// removes it. A name may start with `=`: `cmd.exe` keeps each drive's
/// directory in one (`=C:`). Where the parent holds one name twice, the first
/// stays.
///
/// # Errors
///
/// An empty name, `=` past a name's first unit, a NUL, and two changes to one
/// variable, because neither is more the caller's than the other.
pub(super) fn environment_block<'text>(
    inherited: impl IntoIterator<Item = (&'text [u16], &'text [u16])>,
    changes: impl IntoIterator<Item = (&'text [u16], Option<&'text [u16]>)>,
) -> Result<Vec<u16>, TextRefusal> {
    let mut variables: BTreeMap<Vec<u16>, (&[u16], &[u16])> = BTreeMap::new();
    for (name, value) in inherited {
        variable_is_sound(name, value)?;
        variables.entry(folded(name)).or_insert((name, value));
    }
    let mut changed: BTreeSet<Vec<u16>> = BTreeSet::new();
    for (name, change) in changes {
        variable_is_sound(name, change.unwrap_or_default())?;
        let key = folded(name);
        if !changed.insert(key.clone()) {
            return refused(TextRefusal::ChangedTwice);
        }
        match change {
            Some(value) => {
                variables
                    .entry(key)
                    .and_modify(|held| held.1 = value)
                    .or_insert((name, value));
            }
            None => {
                variables.remove(&key);
            }
        }
    }
    let mut block = Vec::new();
    for &(name, value) in variables.values() {
        block.extend_from_slice(name);
        block.push(EQUALS);
        block.extend_from_slice(value);
        block.push(0);
    }
    if block.is_empty() {
        // An empty block is still two NULs long.
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

/// Whether `name=value` reads back as the same name and value.
fn variable_is_sound(name: &[u16], value: &[u16]) -> Result<(), TextRefusal> {
    if name.is_empty() {
        return refused(TextRefusal::EmptyName);
    }
    if name.iter().skip(1).any(|&unit| unit == EQUALS) {
        return refused(TextRefusal::EqualsInName);
    }
    if name.contains(&0) || value.contains(&0) {
        return refused(TextRefusal::NulInVariable);
    }
    Ok(())
}

/// `text` with each unit in upper case, the form in which Windows compares
/// variable names and paths.
///
/// Windows maps single UTF-16 units by a table of its own. This is Unicode's
/// mapping cut to that shape: a surrogate stays, and so does a letter whose
/// upper case is several letters or crosses into or out of ASCII (`ı`, `ſ`).
/// The two agree on ASCII; elsewhere they can differ by a Unicode version.
pub(super) fn folded(text: &[u16]) -> Vec<u16> {
    text.iter().map(|&unit| upper(unit)).collect()
}

/// The upper case of one UTF-16 unit, or the unit itself.
fn upper(unit: u16) -> u16 {
    let Some(letter) = char::from_u32(u32::from(unit)) else {
        return unit;
    };
    let mut mapped = letter.to_uppercase();
    match (mapped.next(), mapped.next()) {
        (Some(only), None) if only.is_ascii() == letter.is_ascii() => {
            u16::try_from(u32::from(only)).unwrap_or(unit)
        }
        _ => unit,
    }
}
