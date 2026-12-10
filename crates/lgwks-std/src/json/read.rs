//! The direct reader behind `str::parse::<Value>()`: one pass over the bytes
//! into the tree, with no serde visitor between the text and the nodes (#831).
//!
//! It reads the plain shapes a document is made of (literals, unescaped
//! strings, integers that fit 64 bits, arrays and objects) itself, and hands
//! each token it does not read plainly (an escaped string, a fraction, an
//! exponent, an integer past 64 bits) to `serde_json`, so every value it
//! returns is the value `serde_json` would. Any text it cannot read is read
//! again by `serde_json`, whose error is the one returned, so a refusal keeps
//! `serde_json`'s message, line and column.

use super::text::INLINE_CAPACITY;
use super::{Map, Number, Text, Value};

/// The deepest nesting read directly: `serde_json` reads 127 nested containers
/// and refuses the 128th, so a deeper document falls through and is refused
/// there with its error.
const DEPTH_LIMIT: usize = 127;

/// The members an object reserves before its first, as the serde reader does.
const FIRST_MEMBERS: usize = 8;

/// SWAR byte-lane constants for scanning JSON string terminators eight bytes
/// at a time (`"`, `\`, or any control byte `< 0x20`).
const LO_BITS: u64 = 0x0101_0101_0101_0101;
/// High bit of each byte lane in a 64-bit word.
const HI_BITS: u64 = 0x8080_8080_8080_8080;
/// Control-byte threshold (`0x20`) replicated across all eight byte lanes.
const CTRL_BOUND: u64 = 0x2020_2020_2020_2020;
/// ASCII quote (`"`) replicated across all eight byte lanes.
const QUOTE_MASK: u64 = 0x2222_2222_2222_2222;
/// ASCII backslash (`\`) replicated across all eight byte lanes.
const SLASH_MASK: u64 = 0x5c5c_5c5c_5c5c_5c5c;

/// Computes the SWAR lane mask with bit 7 set for every lane holding `"`, `\`,
/// or a control byte (`< 0x20`).
#[inline]
const fn swar_stop_mask(word: u64) -> u64 {
    let ctrl = word.wrapping_sub(CTRL_BOUND) & !word & HI_BITS;
    let quote_xor = word ^ QUOTE_MASK;
    let quote = quote_xor.wrapping_sub(LO_BITS) & !quote_xor & HI_BITS;
    let slash_xor = word ^ SLASH_MASK;
    let slash = slash_xor.wrapping_sub(LO_BITS) & !slash_xor & HI_BITS;
    ctrl | quote | slash
}

/// Keeps the lowest `count` (`0..8`) little-endian bytes of `word` and zeroes
/// all higher lanes.
#[inline]
const fn mask_low_bytes(word: u64, count: u8) -> u64 {
    if count == 0 {
        return 0;
    }
    let shift = 8_u8.saturating_sub(count) << 3;
    word & (u64::MAX >> shift)
}

/// The byte lane (`0..8`) of the lowest set bit of a non-zero SWAR `hit`.
///
/// `trailing_zeros` is at most 64, so its low byte holds it whole and the lane
/// is that byte over eight: no narrowing conversion can fail.
#[inline]
const fn first_lane(hit: u64) -> u8 {
    let [low, ..] = hit.trailing_zeros().to_le_bytes();
    low >> 3
}

/// Finds the byte offset of the first `"`, `\`, or control byte (`< 0x20`) in
/// `bytes`, scanning eight bytes per step with SWAR word arithmetic.
#[inline]
fn find_string_stop(bytes: &[u8]) -> Option<usize> {
    let mut offset = 0_usize;
    let (chunks, remainder) = bytes.as_chunks::<8>();
    for chunk in chunks {
        let hit = swar_stop_mask(u64::from_le_bytes(*chunk));
        if hit != 0 {
            return Some(offset.saturating_add(usize::from(first_lane(hit))));
        }
        offset = offset.saturating_add(8);
    }
    for (index, &byte) in remainder.iter().enumerate() {
        if byte == b'"' || byte == b'\\' || byte < 0x20 {
            return Some(offset.saturating_add(index));
        }
    }
    None
}

/// Reads `text` as one JSON document, or `None` when the direct reader leaves
/// it to `serde_json` (malformed, or deeper than [`DEPTH_LIMIT`]).
pub(super) fn document(text: &str) -> Option<Value> {
    let mut reader = Reader {
        text,
        bytes: text.as_bytes(),
        at: 0,
    };
    reader.skip_space();
    let value = reader.value(0)?;
    reader.skip_space();
    (reader.at == reader.bytes.len()).then_some(value)
}

/// A cursor over the document.
struct Reader<'text> {
    /// The whole document.
    text: &'text str,
    /// The document's UTF-8 bytes, kept beside `text` so tight loops scan slices.
    bytes: &'text [u8],
    /// The byte offset of the next unread byte.
    at: usize,
}

impl Reader<'_> {
    /// The next unread byte.
    #[inline]
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    /// Steps past one byte.
    #[inline]
    const fn bump(&mut self) {
        self.at = self.at.saturating_add(1);
    }

    /// Steps past the four whitespace bytes RFC 8259 §2 allows.
    #[inline]
    fn skip_space(&mut self) {
        if !matches!(self.bytes.get(self.at), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            return;
        }
        let Some(rest) = self.bytes.get(self.at..) else {
            return;
        };
        let skipped = rest
            .iter()
            .take_while(|byte| matches!(**byte, b' ' | b'\t' | b'\n' | b'\r'))
            .count();
        self.at = self.at.saturating_add(skipped);
    }

    /// Steps past `byte` when it is next, and says whether it was.
    #[inline]
    fn eat(&mut self, byte: u8) -> bool {
        let next = self.peek() == Some(byte);
        if next {
            self.bump();
        }
        next
    }

    /// The value at the cursor, `depth` containers deep.
    ///
    /// Leaf tokens are dispatched inline while container parsers stay out of
    /// line, eliminating recursive call frames for strings, literals, and numbers.
    #[inline]
    fn value(&mut self, depth: usize) -> Option<Value> {
        match self.peek()? {
            b'"' => self.string().map(Value::String),
            b'n' => self.literal("null", Value::Null),
            b't' => self.literal("true", Value::Bool(true)),
            b'f' => self.literal("false", Value::Bool(false)),
            b'-' | b'0'..=b'9' => self.number().map(Value::Number),
            b'[' => self.array(depth),
            b'{' => self.object(depth),
            _ => None,
        }
    }

    /// `word` at the cursor, read as `value`.
    #[inline]
    fn literal(&mut self, word: &str, value: Value) -> Option<Value> {
        let end = self.at.checked_add(word.len())?;
        (self.bytes.get(self.at..end)? == word.as_bytes()).then(|| {
            self.at = end;
            value
        })
    }

    /// The string at the cursor, its opening quote next.
    ///
    /// Short unescaped strings (`<= 15` bytes with at least 8 or 16 input bytes
    /// ahead) pack straight from the SWAR register words into inline [`Text`]
    /// storage, avoiding variable-length `memcpy` and duplicate scans.
    #[inline]
    fn string(&mut self) -> Option<Text> {
        let open = self.at;
        let start = open.saturating_add(1);
        let rest = self.bytes.get(start..)?;
        let (chunks, _) = rest.as_chunks::<8>();
        let mut buf = [0_u8; INLINE_CAPACITY];
        // The first two words only: a run of 16 bytes or more takes the
        // general scan, and 15 bytes always fit the inline buffer.
        for (base, chunk) in [0_u8, 8].into_iter().zip(chunks) {
            let word = u64::from_le_bytes(*chunk);
            let hit = swar_stop_mask(word);
            let slot = buf.get_mut(usize::from(base)..usize::from(base.saturating_add(8)))?;
            if hit == 0 {
                slot.copy_from_slice(chunk);
                continue;
            }
            let lane = first_lane(hit);
            let length = base.saturating_add(lane);
            let end = start.saturating_add(usize::from(length));
            match chunk.get(usize::from(lane)).copied()? {
                b'"' => {
                    slot.copy_from_slice(&mask_low_bytes(word, lane).to_le_bytes());
                    self.at = end.saturating_add(1);
                    return Some(Text::from_raw_inline(length, buf));
                }
                b'\\' => {
                    self.at = end;
                    return self.escaped_string(open);
                }
                // RFC 8259 §7: a raw control must be escaped.
                _ => return None,
            }
        }
        self.string_general(open, start, rest)
    }

    /// General string scan for strings longer than 15 bytes or near the end of
    /// the document.
    fn string_general(&mut self, open: usize, start: usize, rest: &[u8]) -> Option<Text> {
        let stop = find_string_stop(rest)?;
        let found = rest.get(stop).copied()?;
        let end = start.saturating_add(stop);
        if found == b'"' {
            // Both quotes are ASCII, so the run between them is cut on
            // character boundaries and is valid UTF-8 as `str`.
            let run = self.text.get(start..end)?;
            self.at = end.saturating_add(1);
            return Some(Text::from(run));
        }
        if found == b'\\' {
            self.at = end;
            return self.escaped_string(open);
        }
        // RFC 8259 §7: a raw control must be escaped.
        None
    }

    /// The string opened at `open` that holds an escape, decoded by
    /// `serde_json` so its escapes and surrogates are read exactly as there.
    #[cold]
    fn escaped_string(&mut self, open: usize) -> Option<Text> {
        loop {
            match self.peek()? {
                b'"' => {
                    self.bump();
                    let token = self.text.get(open..self.at)?;
                    return serde_json::from_str::<String>(token).ok().map(Text::from);
                }
                b'\\' => {
                    self.bump();
                    self.bump();
                }
                _ => self.bump(),
            }
        }
    }

    /// The number at the cursor: a 64-bit integer read here, any other number
    /// read by `serde_json` so its fractions and overflow match.
    fn number(&mut self) -> Option<Number> {
        let start = self.at;
        let rest = self.bytes.get(start..)?;
        let len = rest
            .iter()
            .take_while(|byte| matches!(**byte, b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E'))
            .count();
        self.at = start.saturating_add(len);
        let token = self.text.get(start..self.at)?;
        let (negative, digits) = match token.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, token),
        };
        let plain = !digits.is_empty()
            && digits.bytes().all(|byte| byte.is_ascii_digit())
            && (digits.len() == 1 || !digits.starts_with('0'))
            && !(negative && digits == "0");
        if plain {
            let integer = if negative {
                token.parse::<i64>().ok().map(Number::from)
            } else {
                token.parse::<u64>().ok().map(Number::from)
            };
            if integer.is_some() {
                return integer;
            }
        }
        serde_json::from_str::<Number>(token).ok()
    }

    /// The array at the cursor, `depth` containers deep.
    fn array(&mut self, depth: usize) -> Option<Value> {
        let inner = depth.checked_add(1).filter(|level| *level <= DEPTH_LIMIT)?;
        self.bump();
        self.skip_space();
        if self.eat(b']') {
            return Some(Value::Array(Vec::new()));
        }
        let mut items = Vec::with_capacity(4);
        loop {
            items.push(self.value(inner)?);
            self.skip_space();
            if self.eat(b']') {
                return Some(Value::Array(items));
            }
            if !self.eat(b',') {
                return None;
            }
            self.skip_space();
        }
    }

    /// The object at the cursor, `depth` containers deep.
    fn object(&mut self, depth: usize) -> Option<Value> {
        let inner = depth.checked_add(1).filter(|level| *level <= DEPTH_LIMIT)?;
        self.bump();
        self.skip_space();
        if self.eat(b'}') {
            return Some(Value::Object(Map::new()));
        }
        let mut entries = Vec::with_capacity(FIRST_MEMBERS);
        loop {
            if self.peek()? != b'"' {
                return None;
            }
            let key = self.string()?;
            self.skip_space();
            if !self.eat(b':') {
                return None;
            }
            self.skip_space();
            entries.push((key, self.value(inner)?));
            self.skip_space();
            if self.eat(b'}') {
                return Some(Value::Object(Map::from_members(entries)));
            }
            if !self.eat(b',') {
                return None;
            }
            self.skip_space();
        }
    }
}
