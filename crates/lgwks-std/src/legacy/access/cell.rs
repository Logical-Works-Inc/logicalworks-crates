//! Cells: one column of one cracked row, decoded.
//!
//! Byte, 16-bit and 32-bit integers become [`CellValue::Integer`](crate::legacy::access::CellValue::Integer); money is
//! an exact decimal of scale 4; a datetime is an IEEE double of days since
//! 1899-12-30 whose fraction is the time of day, taken apart in integers so
//! no float arithmetic decides a millisecond. A memo is read only when its
//! value sits in the row (flag 0x80 on the 12-byte long-value header); one on
//! long-value pages is an
//! [`AccessError::UnsupportedType`](crate::legacy::access::AccessError::UnsupportedType), so its table alone
//! is unreadable.

use super::row::{Malformed, RowView};
use super::tdef::{Column, ColumnKind, Storage};
use super::text;
use super::{AccessError, Budget, CellValue, mismatch};
use crate::legacy::decimal::Decimal;

/// Milliseconds in a day.
const MILLIS_PER_DAY: u128 = 86_400_000;

/// Bytes of a long-value header: length and flags, page pointer, unused.
const LONG_VALUE_HEADER: usize = 12;

/// The long-value flag: the value follows the header in the row.
const INLINE: u8 = 0x80;

/// `value >> by`, where a shift past the width leaves nothing.
fn shr(value: u128, by: u32) -> u128 {
    let Some(shifted) = value.checked_shr(by) else {
        return 0;
    };
    shifted
}

/// The datetime a bit pattern names as whole days and milliseconds into the
/// day, or `None` when it is not a finite date within `i32` days.
///
/// A negative value keeps its fraction as time forward from midnight, as
/// Access stores it (Jackcess `fromLocalDateDouble`), so a fraction that
/// rounds up to a whole day lifts the day count by one, toward zero.
fn date(bits: u64) -> Option<(i32, u32)> {
    let negative = bits >> 63 == 1;
    let exponent = (bits >> 52) & 0x7FF;
    if exponent == 0x7FF {
        return None;
    }
    let mantissa = u128::from((bits & 0x000F_FFFF_FFFF_FFFF) | 0x0010_0000_0000_0000);
    let (whole, mut millis) = if exponent == 0 {
        (0_u128, 0_u128)
    } else if exponent >= 1075 {
        let Ok(up) = u32::try_from(exponent.checked_sub(1075)?) else {
            return None;
        };
        if up > 10 {
            return None;
        }
        (mantissa.checked_shl(up)?, 0)
    } else {
        let Ok(down) = u32::try_from(1075_u64.checked_sub(exponent)?) else {
            return None;
        };
        if down >= u128::BITS {
            (0, 0)
        } else {
            let part = mantissa & 1_u128.checked_shl(down)?.checked_sub(1)?;
            let scaled = part.checked_mul(MILLIS_PER_DAY)?;
            let half = 1_u128.checked_shl(down.checked_sub(1)?)?;
            (shr(mantissa, down), shr(scaled.checked_add(half)?, down))
        }
    };
    let Ok(whole) = i32::try_from(whole) else {
        return None;
    };
    let mut days = if negative {
        whole.checked_neg()?
    } else {
        whole
    };
    if millis >= MILLIS_PER_DAY {
        days = days.checked_add(1)?;
        millis = 0;
    }
    let Ok(millis) = u32::try_from(millis) else {
        return None;
    };
    Some((days, millis))
}

/// Text of a short value or a long value's data.
fn text_of(
    bytes: &[u8],
    jet3: bool,
    (table, column): (&str, &str),
    budget: &mut Budget<'_>,
) -> Result<String, AccessError> {
    let decoded = if jet3 {
        Ok(text::cp1252(bytes))
    } else {
        text::jet4(bytes)
    };
    let text = match decoded {
        Ok(text) => text,
        Err(fault) => return mismatch(table, column, fault.why()),
    };
    budget.output(text.len())?;
    Ok(text)
}

/// A memo whose text sits in the row after its long-value header.
fn memo(
    bytes: &[u8],
    jet3: bool,
    names: (&str, &str),
    budget: &mut Budget<'_>,
) -> Result<CellValue, AccessError> {
    let (table, column) = names;
    let Some(&[low, middle, high, flags]) = bytes.first_chunk::<4>() else {
        return mismatch(table, column, "a memo is shorter than its header");
    };
    if flags & INLINE == 0 {
        return crate::legacy::refuse(AccessError::UnsupportedType {
            table: String::from(table),
            column: String::from(column),
            tag: ColumnKind::Memo.code(),
        });
    }
    let length = usize::from(low)
        .saturating_add(usize::from(middle).saturating_mul(256))
        .saturating_add(usize::from(high).saturating_mul(65_536));
    let body = bytes.get(LONG_VALUE_HEADER..LONG_VALUE_HEADER.saturating_add(length));
    let Some(body) = body else {
        return mismatch(table, column, "a memo runs past its row");
    };
    Ok(CellValue::Memo(text_of(body, jet3, names, budget)?))
}

/// A fixed-size value of `column`'s kind.
fn fixed(bytes: &[u8], column: &Column, table: &str) -> Result<CellValue, AccessError> {
    let value = match column.kind {
        ColumnKind::Byte => bytes
            .first()
            .map(|&byte| CellValue::Integer(i32::from(byte))),
        ColumnKind::Int16 => bytes
            .first_chunk::<2>()
            .map(|&raw| CellValue::Integer(i32::from(i16::from_le_bytes(raw)))),
        ColumnKind::Long => bytes
            .first_chunk::<4>()
            .map(|&raw| CellValue::Integer(i32::from_le_bytes(raw))),
        ColumnKind::Money => bytes
            .first_chunk::<8>()
            .map(|&raw| CellValue::Currency(Decimal::new(i128::from(i64::from_le_bytes(raw)), 4))),
        ColumnKind::Single => bytes
            .first_chunk::<4>()
            .map(|&raw| CellValue::Float(f64::from(f32::from_le_bytes(raw)))),
        ColumnKind::Double => bytes
            .first_chunk::<8>()
            .map(|&raw| CellValue::Float(f64::from_le_bytes(raw))),
        ColumnKind::DateTime => {
            let Some(&raw) = bytes.first_chunk::<8>() else {
                return mismatch(table, &column.name, "a datetime is shorter than its type");
            };
            let Some((days, millis)) = date(u64::from_le_bytes(raw)) else {
                return mismatch(table, &column.name, "a datetime is not a finite date");
            };
            Some(CellValue::Date { days, millis })
        }
        other @ ColumnKind::Bool
        | other @ ColumnKind::Binary
        | other @ ColumnKind::Text
        | other @ ColumnKind::Ole
        | other @ ColumnKind::Memo
        | other @ ColumnKind::Guid
        | other @ ColumnKind::Numeric
        | other @ ColumnKind::BigBinary
        | other @ ColumnKind::Complex
        | other @ ColumnKind::BigInt
        | other @ ColumnKind::ExtDateTime => return unsupported(table, column, other),
    };
    match value {
        Some(cell) => Ok(cell),
        None => mismatch(
            table,
            &column.name,
            "a fixed value is shorter than its type",
        ),
    }
}

/// Refuses a kind this reader does not decode, naming table and column.
fn unsupported<T>(table: &str, column: &Column, kind: ColumnKind) -> Result<T, AccessError> {
    crate::legacy::refuse(AccessError::UnsupportedType {
        table: String::from(table),
        column: column.name.clone(),
        tag: kind.code(),
    })
}

/// Decodes `column` from `view`; an absent value is [`CellValue::Null`](crate::legacy::access::CellValue::Null).
///
/// Every cell is charged to the output budget, and every text byte after it.
pub(crate) fn decode(
    table: &str,
    column: &Column,
    view: &RowView<'_>,
    jet3: bool,
    budget: &mut Budget<'_>,
) -> Result<CellValue, AccessError> {
    budget.output(size_of::<CellValue>())?;
    let storage = column.kind.storage();
    if storage == Storage::Bit {
        return Ok(CellValue::Bool(view.present(column.number)));
    }
    if !view.present(column.number) {
        return Ok(CellValue::Null);
    }
    match storage {
        Storage::Fixed(size) => match view.fixed(column.fixed_offset, size) {
            Ok(bytes) => fixed(bytes, column, table),
            Err(Malformed) => mismatch(table, &column.name, "a fixed value lies outside its row"),
        },
        Storage::Variable => {
            let slot = match view.var(column.var_index) {
                Ok(Some(bytes)) => bytes,
                Ok(None) => return Ok(CellValue::Null),
                Err(Malformed) => {
                    return mismatch(table, &column.name, "a variable value lies outside its row");
                }
            };
            let names = (table, column.name.as_str());
            match column.kind {
                ColumnKind::Text => Ok(CellValue::Text(text_of(slot, jet3, names, budget)?)),
                ColumnKind::Memo => memo(slot, jet3, names, budget),
                other @ ColumnKind::Bool
                | other @ ColumnKind::Byte
                | other @ ColumnKind::Int16
                | other @ ColumnKind::Long
                | other @ ColumnKind::Money
                | other @ ColumnKind::Single
                | other @ ColumnKind::Double
                | other @ ColumnKind::DateTime
                | other @ ColumnKind::Binary
                | other @ ColumnKind::Ole
                | other @ ColumnKind::Guid
                | other @ ColumnKind::Numeric
                | other @ ColumnKind::BigBinary
                | other @ ColumnKind::Complex
                | other @ ColumnKind::BigInt
                | other @ ColumnKind::ExtDateTime => unsupported(table, column, other),
            }
        }
        Storage::Bit => Ok(CellValue::Bool(view.present(column.number))),
    }
}

#[cfg(test)]
mod tests {
    use super::date;

    /// The bits of an `f64` day count.
    fn days(value: f64) -> u64 {
        value.to_bits()
    }

    #[test]
    fn a_datetime_splits_into_days_and_milliseconds_without_float_error() {
        assert_eq!(date(days(0.0)), Some((0, 0)), "the epoch");
        assert_eq!(date(days(1.5)), Some((1, 43_200_000)), "noon, day one");
        assert_eq!(date(days(27_293.0)), Some((27_293, 0)), "an integral day");
        assert_eq!(
            date(days(-1.25)),
            Some((-1, 21_600_000)),
            "before the epoch: time counts forward"
        );
        assert_eq!(
            date(days(36_526.999_999_999_99)),
            Some((36_527, 0)),
            "a fraction that rounds up to the next day carries"
        );
        assert_eq!(
            date(days(-1.999_999_999_99)),
            Some((0, 0)),
            "a negative fraction that rounds up to a whole day carries toward zero"
        );
        assert_eq!(date(days(f64::NAN)), None, "NaN is not a date");
        assert_eq!(date(days(f64::INFINITY)), None, "infinity is not a date");
        assert_eq!(date(days(1.0e12)), None, "past i32 days");
        assert_eq!(
            date(days(5.0e-324)),
            Some((0, 0)),
            "a subnormal is the epoch"
        );
    }

    /// Jackcess `fromLocalDateDouble` adds the rounded time of day to the
    /// day count truncated toward zero, so a full day of time lifts a
    /// negative date by a day, never drops it by one.
    #[test]
    fn a_negative_datetime_that_rounds_up_to_midnight_carries_toward_zero() {
        for (value, expected) in [
            (-0.999_999_999_99, (1, 0)),
            (-1.999_999_999_99, (0, 0)),
            (-36_526.999_999_999_99, (-36_525, 0)),
            (-1.5, (-1, 43_200_000)),
        ] {
            assert_eq!(date(days(value)), Some(expected), "{value}");
        }
        assert_eq!(
            date(days(-f64::from(i32::MAX))),
            Some((i32::MIN.saturating_add(1), 0)),
            "the largest negative whole day still fits"
        );
    }

    #[test]
    fn a_normal_double_far_below_one_millisecond_is_the_epoch() {
        for exponent in [947_u64, 900, 1] {
            let bits = (exponent << 52) | 0x000F_FFFF_FFFF_FFFF;
            assert_eq!(
                date(bits),
                Some((0, 0)),
                "biased exponent {exponent}: a positive value below 2^-128"
            );
            assert_eq!(
                date(bits | (1 << 63)),
                Some((0, 0)),
                "biased exponent {exponent}, negative"
            );
        }
    }
}
