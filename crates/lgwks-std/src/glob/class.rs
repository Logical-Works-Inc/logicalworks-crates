//! Character classes: a `[...]` body compiled into sorted, merged Unicode
//! scalar intervals, and the one membership lookup the row matcher and the
//! bit-parallel NFA both read.

use super::{GlobDialect, PatternError, PatternErrorKind, Work, refusal};

/// One inclusive Unicode scalar interval compiled from a class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ScalarRange {
    /// Lowest included Unicode scalar.
    start: char,
    /// Highest included Unicode scalar.
    end: char,
}

/// Compiles the members of one class into intervals sorted for binary lookup.
pub(super) fn compile_class(
    body: &[char],
    dialect: GlobDialect,
    class_offset: usize,
    work: &mut Work,
) -> Result<Vec<ScalarRange>, PatternError> {
    let mut ranges = Vec::with_capacity(body.len());
    let mut index = 0;
    while let Some(&start) = body.get(index) {
        work.parser_step();
        let dash = body.get(index.saturating_add(1));
        let last = body.get(index.saturating_add(2));
        if let (Some(&'-'), Some(&end)) = (dash, last) {
            if start > end && dialect == GlobDialect::Strict {
                let refusal = Err(refusal(PatternErrorKind::DescendingRange, class_offset));
                #[cfg(feature = "trace")]
                crate::trace::debug!(error = ?refusal.as_ref().err(), "compile_class: returning an error to the caller");
                return refusal;
            }
            if start <= end {
                ranges.push(ScalarRange { start, end });
            }
            index = index.saturating_add(3);
        } else {
            ranges.push(ScalarRange { start, end: start });
            index = index.saturating_add(1);
        }
    }
    for _range in &ranges {
        work.parser_step();
    }
    ranges.sort_unstable_by_key(|range| (range.start, range.end));
    merge_overlapping_ranges(&mut ranges, work);
    Ok(ranges)
}

/// Merges overlapping intervals so binary-search membership remains monotone.
fn merge_overlapping_ranges(ranges: &mut Vec<ScalarRange>, work: &mut Work) {
    ranges.dedup_by(|current, kept| {
        work.parser_step();
        let overlaps = current.start <= kept.end;
        if overlaps && current.end > kept.end {
            kept.end = current.end;
        }
        overlaps
    });
}

/// Looks up one scalar in pre-sorted, disjointness-independent intervals.
pub(super) fn class_contains(ranges: &[ScalarRange], value: char, work: &mut Work) -> bool {
    if ranges.len() <= 16 {
        ranges.iter().any(|range| {
            work.transition_step();
            range.start <= value && value <= range.end
        })
    } else {
        ranges
            .binary_search_by(|range| {
                work.transition_step();
                if value < range.start {
                    core::cmp::Ordering::Greater
                } else if value > range.end {
                    core::cmp::Ordering::Less
                } else {
                    core::cmp::Ordering::Equal
                }
            })
            .is_ok()
    }
}
