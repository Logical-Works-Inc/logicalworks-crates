//! Splits a document into overlapping passages sized for retrieval.

/// Split `text` into passages of about `max_chars` characters, breaking only on
/// whitespace, each starting with up to `overlap` characters of the passage
/// before it so a sentence cut at a boundary is still found whole.
///
/// A single word longer than `max_chars` becomes a passage of its own rather
/// than being cut mid-character. Empty or all-whitespace text gives no passage.
///
/// ```
/// let parts = lgwks_rag::passages("one two three four five", 10, 5);
/// assert_eq!(parts, ["one two", "two three", "three four", "four five"], "overlap");
/// ```
#[must_use]
pub fn passages(text: &str, max_chars: usize, overlap: usize) -> Vec<String> {
    let budget = max_chars.max(1);
    let mut out = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    for word in text.split_whitespace() {
        let size = word.chars().count();
        if joined(width(&current), size) > budget && !current.is_empty() {
            out.push(current.join(" "));
            // The carried words and the new one must fit together.
            let room = budget.saturating_sub(size.saturating_add(1));
            current = tail(&current, overlap.min(room));
        }
        current.push(word);
    }
    if !current.is_empty() {
        out.push(current.join(" "));
    }
    out
}

/// The width of a run of `width` characters once a word of `size` joins it.
const fn joined(width: usize, size: usize) -> usize {
    if width == 0 {
        size
    } else {
        width.saturating_add(1).saturating_add(size)
    }
}

/// The trailing words of `words` whose joined width fits in `overlap`.
fn tail<'text>(words: &[&'text str], overlap: usize) -> Vec<&'text str> {
    let mut kept: Vec<&'text str> = Vec::new();
    let mut used = 0_usize;
    for word in words.iter().rev() {
        let next = joined(used, word.chars().count());
        if next > overlap {
            break;
        }
        used = next;
        kept.push(word);
    }
    kept.reverse();
    kept
}

/// The character width of `words` joined by single spaces.
fn width(words: &[&str]) -> usize {
    words
        .iter()
        .fold(0_usize, |acc, word| joined(acc, word.chars().count()))
}
