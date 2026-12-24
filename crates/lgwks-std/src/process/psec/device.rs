//! The names Windows keeps for devices. A path that holds one can open the device
//! and not a file, so a rule for it would guard nothing.

/// The names that are a device by themselves.
const WHOLE: [&str; 6] = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];
/// The names that are a device with one digit after them.
const NUMBERED: [&str; 2] = ["COM", "LPT"];

/// Whether `name`, one name of a path, is a device's.
///
/// Microsoft lists them in "Naming Files, Paths, and Namespaces": in any case, with
/// any extension (`NUL.txt`), and with a superscript one, two or three for the digit.
/// Newer Windows versions read some of these as files. They are refused all the same,
/// `COM0` and `LPT0` included, because the answer differs from one to the next.
pub(super) fn names_one(name: &str) -> bool {
    let stem = name.split_once('.').map_or(name, |(stem, _extension)| stem);
    let stem = stem.trim_end_matches(' ').to_ascii_uppercase();
    let numbered = |device: &&str| {
        stem.strip_prefix(*device).is_some_and(|rest| {
            let mut rest = rest.chars();
            let digit = rest.next().is_some_and(|digit| {
                digit.is_ascii_digit() || ['\u{b9}', '\u{b2}', '\u{b3}'].contains(&digit)
            });
            digit && rest.next().is_none()
        })
    };
    WHOLE.contains(&stem.as_str()) || NUMBERED.iter().any(numbered)
}
