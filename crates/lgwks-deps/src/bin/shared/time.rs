//! Whole-second UTC stamps for the gate tools, with one formatting owner.

use std::time::{SystemTime, UNIX_EPOCH};

/// A whole-second UTC stamp, with the gate's epoch fallback.
pub(crate) fn stamp_at(instant: SystemTime) -> String {
    let elapsed = match instant.duration_since(UNIX_EPOCH) {
        Ok(elapsed) => elapsed.as_secs(),
        Err(error) => {
            lgwks_std::trace::debug!(%error, "the clock reads before the epoch");
            return "1970-01-01T00:00:00Z".to_owned();
        }
    };
    let parts = match i64::try_from(elapsed) {
        Ok(seconds) => lgwks_std::time::format::from_unix_parts(seconds, 0),
        Err(cause) => Err(lgwks_std::time::UnixTimeError::SystemTimeOutsideI64Range {
            before_epoch: false,
            cause,
        }),
    };
    let rendered = parts
        .map_err(lgwks_std::time::FormatError::UnixTime)
        .and_then(lgwks_std::time::format::to_rfc3339);
    match rendered {
        Ok(stamp) => stamp,
        Err(error) => {
            lgwks_std::trace::debug!(%error, "the clock cannot be formatted");
            "1970-01-01T00:00:00Z".to_owned()
        }
    }
}

/// The current time as a whole-second UTC stamp.
pub(crate) fn stamp() -> String {
    stamp_at(SystemTime::now())
}
