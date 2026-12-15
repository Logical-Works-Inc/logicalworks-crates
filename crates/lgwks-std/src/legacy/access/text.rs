//! Text: Windows code page 1252 for Jet 3, UCS-2 for Jet 4 names, and Jet 4
//! values with Unicode compression.
//!
//! A Jet 4 value that starts `FF FE` is compressed: it opens in compressed
//! mode, where each non-zero byte `b` is the unit `00 b` and a `00` byte
//! switches to uncompressed mode; there each pair of bytes is a UTF-16LE unit
//! until a `00 00` unit switches back (mdbtools `iconv.c`, Jackcess
//! `ColumnImpl`). Output is at most three bytes of UTF-8 per input byte.

/// The characters of code page 1252 at 0x80 to 0x9F; the five bytes the
/// page leaves unassigned keep their C1 control character.
const CP1252_HIGH: [char; 32] = [
    '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}', '\u{017D}', '\u{008F}',
    '\u{0090}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
];

/// The compression marker a Jet 4 value starts with.
const COMPRESSED: [u8; 2] = [0xFF, 0xFE];

/// Why UCS-2 text did not decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextFault {
    /// A run of units has a half unit at its end.
    OddLength,
    /// A surrogate has no partner.
    LoneSurrogate,
}

impl TextFault {
    /// The refusal reason a table or column error carries.
    pub(crate) const fn why(self) -> &'static str {
        match self {
            Self::OddLength => "UCS-2 text has an odd byte count",
            Self::LoneSurrogate => "UCS-2 text has an unpaired surrogate",
        }
    }
}

impl std::fmt::Display for TextFault {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.why())
    }
}

/// Text in code page 1252: every byte is a character.
pub(crate) fn cp1252(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&byte| {
            let high = usize::from(byte)
                .checked_sub(0x80)
                .and_then(|offset| CP1252_HIGH.get(offset));
            match high {
                Some(&character) => character,
                None => char::from(byte),
            }
        })
        .collect()
}

/// Plain UTF-16LE: an even byte count of well-paired units.
pub(crate) fn ucs2(bytes: &[u8]) -> Result<String, TextFault> {
    if bytes.len().checked_rem(2) != Some(0) {
        return crate::legacy::refuse(TextFault::OddLength);
    }
    let units = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair));
    let mut text = String::with_capacity(bytes.len());
    for decoded in char::decode_utf16(units) {
        let Ok(character) = decoded else {
            return crate::legacy::refuse(TextFault::LoneSurrogate);
        };
        text.push(character);
    }
    Ok(text)
}

/// A Jet 4 value: plain UCS-2, or compressed when it starts `FF FE`.
pub(crate) fn jet4(bytes: &[u8]) -> Result<String, TextFault> {
    if bytes.get(..2) != Some(COMPRESSED.as_slice()) {
        return ucs2(bytes);
    }
    let mut text = String::with_capacity(bytes.len());
    let mut at = 2_usize;
    let mut compressed = true;
    while let Some(&byte) = bytes.get(at) {
        if compressed {
            if byte == 0 {
                compressed = false;
            } else {
                text.push(char::from(byte));
            }
            at = at.saturating_add(1);
        } else {
            let mut end = at;
            while bytes
                .get(end..end.saturating_add(2))
                .is_some_and(|pair| pair != [0, 0])
            {
                end = end.saturating_add(2);
            }
            let stopped_on_zero_unit = bytes.get(end..end.saturating_add(2)).is_some();
            // `end` only advanced over whole pairs: a stop short of the end
            // on anything but a zero unit leaves half a unit.
            let Some(run) = bytes.get(at..end) else {
                return crate::legacy::refuse(TextFault::OddLength);
            };
            if !stopped_on_zero_unit && end != bytes.len() {
                return crate::legacy::refuse(TextFault::OddLength);
            }
            text.push_str(&ucs2(run)?);
            compressed = true;
            at = end.saturating_add(2);
        }
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::{TextFault, cp1252, jet4, ucs2};

    #[test]
    fn code_page_1252_maps_the_high_block_and_latin_one() {
        assert_eq!(
            cp1252(&[0x80, 0xE9, 0x41, 0x99, 0x81]),
            "\u{20AC}\u{E9}A\u{2122}\u{81}",
            "the high block, Latin-1, ASCII and an unassigned byte"
        );
    }

    #[test]
    fn plain_ucs2_pairs_surrogates_and_refuses_an_odd_or_lone_one() {
        assert_eq!(
            ucs2(&[0x3D, 0xD8, 0x00, 0xDE]),
            Ok(String::from("\u{1F600}")),
            "a surrogate pair"
        );
        assert_eq!(
            ucs2(&[0x41]),
            Err(TextFault::OddLength),
            "an odd byte count"
        );
        assert_eq!(
            ucs2(&[0x3D, 0xD8]),
            Err(TextFault::LoneSurrogate),
            "a lone high surrogate"
        );
    }

    #[test]
    fn compressed_runs_switch_modes_on_a_zero_byte_and_a_zero_unit() {
        let value = [
            0xFF, 0xFE, b'a', b'b', 0x00, 0xAC, 0x20, 0x00, 0x00, b'c', 0xE9,
        ];
        assert_eq!(
            jet4(&value),
            Ok(String::from("ab\u{20AC}c\u{E9}")),
            "compressed, uncompressed, compressed"
        );
        assert_eq!(jet4(&[0xFF, 0xFE]), Ok(String::new()), "the marker alone");
        assert_eq!(
            jet4(&[b'h', 0, b'i', 0]),
            Ok(String::from("hi")),
            "no marker is plain"
        );
        assert_eq!(
            jet4(&[0xFF, 0xFE, b'a', 0x00, 0x41]),
            Err(TextFault::OddLength),
            "an odd uncompressed run"
        );
    }
}
