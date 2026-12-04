//! The `Clock` seam (D-005, C2).
//!
//! Replaces `scripts/workflow_state.py:20501` `_utc_now_stamp()`:
//! `datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")`, second
//! resolution, truncated (never rounded). Python's own `now` parameters
//! (`_satisfy_acceptance_cli(..., now=...)`, line ~20515) take a callable
//! returning exactly this string; a `FixedClock` plays that role.

use std::time::{SystemTime, UNIX_EPOCH};

/// A source of the current UTC time.
pub trait Clock {
    /// Whole seconds since the Unix epoch.
    fn now_unix_seconds(&self) -> i64;

    /// `_utc_now_stamp()`: `YYYY-MM-DDTHH:MM:SSZ`.
    fn utc_now_stamp(&self) -> String {
        format_utc_stamp(self.now_unix_seconds())
    }
}

/// The wall clock.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_unix_seconds(&self) -> i64 {
        match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_secs() as i64,
            Err(e) => -(e.duration().as_secs() as i64) - i64::from(e.duration().subsec_nanos() > 0),
        }
    }
}

/// A clock that always reports one instant.
#[derive(Debug, Clone, Copy)]
pub struct FixedClock(pub i64);

impl FixedClock {
    /// A clock fixed at the instant a stamp (`YYYY-MM-DDTHH:MM:SSZ`) names.
    pub fn from_stamp(stamp: &str) -> Option<Self> {
        parse_utc_stamp(stamp).map(FixedClock)
    }
}

impl Clock for FixedClock {
    fn now_unix_seconds(&self) -> i64 {
        self.0
    }
}

/// Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if m > 2 { m - 3 } else { m + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `strftime("%Y-%m-%dT%H:%M:%SZ")` of a UTC instant. `%Y` is the plain
/// decimal year, as glibc prints it, so years below 1000 are not padded.
pub fn format_utc_stamp(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// The inverse of [`format_utc_stamp`] for well-formed stamps.
pub fn parse_utc_stamp(stamp: &str) -> Option<i64> {
    let b = stamp.as_bytes();
    if b.len() != 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
        || b[19] != b'Z'
    {
        return None;
    }
    let num = |a: usize, z: usize| -> Option<i64> {
        let s = &stamp[a..z];
        if s.bytes().all(|c| c.is_ascii_digit()) {
            s.parse().ok()
        } else {
            None
        }
    };
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (h, mi, s) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || s > 59 {
        return None;
    }
    let secs = days_from_civil(y, mo as u32, d as u32) * 86_400 + h * 3600 + mi * 60 + s;
    (format_utc_stamp(secs) == stamp).then_some(secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_and_known_instants() {
        assert_eq!(format_utc_stamp(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc_stamp(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(format_utc_stamp(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(format_utc_stamp(-1), "1969-12-31T23:59:59Z");
    }

    #[test]
    fn stamp_round_trips() {
        for s in [0, 59, 86_399, 951_782_400, 1_700_000_000, 4_102_444_799] {
            assert_eq!(parse_utc_stamp(&format_utc_stamp(s)), Some(s));
        }
        assert_eq!(parse_utc_stamp("2023-02-30T00:00:00Z"), None);
        assert_eq!(parse_utc_stamp("garbage"), None);
    }

    #[test]
    fn fixed_clock_is_fixed() {
        let c = FixedClock::from_stamp("2026-11-06T12:34:56Z").unwrap();
        assert_eq!(c.utc_now_stamp(), "2026-11-06T12:34:56Z");
        assert_eq!(c.utc_now_stamp(), "2026-11-06T12:34:56Z");
    }

    #[test]
    fn system_clock_has_the_stamp_shape() {
        let s = SystemClock.utc_now_stamp();
        assert!(parse_utc_stamp(&s).is_some(), "{s}");
        assert!(SystemClock.now_unix_seconds() > 1_700_000_000);
    }
}
