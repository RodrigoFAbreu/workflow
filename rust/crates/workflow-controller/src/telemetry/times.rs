use std::{fs, os::unix::fs::MetadataExt, path::Path};

use workflow_core::{
    errors::WorkflowError,
    pyfmt::{conv::refuse_nul_path, datetime, int_of_digits, os::errno_error},
};

use super::{path_error, text, Result, Value};

const DAY: i64 = 86_400;
const UNIX_EPOCH: i64 = 719_162 * DAY;

/// A whole-second UTC time in Python's datetime range.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct UtcTime(i64);

impl UtcTime {
    pub(crate) fn unix_seconds(self) -> i64 {
        self.0 - UNIX_EPOCH
    }

    /// Formats the time with a four-digit year.
    pub fn isoformat(self) -> String {
        self.format(4)
    }

    fn format(self, year_width: usize) -> String {
        let days = self.0.div_euclid(DAY);
        let clock = self.0.rem_euclid(DAY);
        let year = calendar_year(days);
        let mut day = days - days_before_year(year) + 1;
        let leap = (days_before_year(year + 1) - days_before_year(year)) == 366;
        let mut month = 1;
        for length in [31, 28 + i64::from(leap), 31, 30, 31, 30, 31, 31, 30, 31, 30] {
            if day <= length {
                break;
            }
            day -= length;
            month += 1;
        }
        let (hour, minute, second) = (clock / 3600, clock / 60 % 60, clock % 60);
        format!("{year:0year_width$}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
    }
}

fn days_before_year(year: i64) -> i64 {
    let y = year - 1;
    365 * y + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400)
}

fn calendar_year(days: i64) -> i64 {
    let first = days.div_euclid(146_097) * 400 + 1;
    let (mut lo, mut hi) = (first, first + 400);
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        if days_before_year(mid) <= days {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

// Only the positions written as \d in strptime accept Unicode decimal digits.
fn field(
    raw: &str,
    single: &str,
    first_unicode: &str,
    first_ascii: &str,
    padded: Option<&str>,
) -> Option<u8> {
    let mut chars = raw.chars();
    let first = chars.next()?;
    match chars.next() {
        None if single.is_empty() || single.contains(first) => {}
        Some(second)
            if chars.next().is_none()
                && (first_unicode.contains(first)
                    || (first_ascii.contains(first) && second.is_ascii_digit())
                    || (first == ' '
                        && padded.is_some_and(|p| p.is_empty() || p.contains(second)))) => {}
        _ => return None,
    }
    int_of_digits(raw.strip_prefix(' ').unwrap_or(raw))
        .ok()?
        .parse()
        .ok()
}

fn parse(raw: &str, date_only: bool) -> Option<UtcTime> {
    let (date, time) = if date_only {
        (raw, None)
    } else {
        let (date, time) = raw.split_once(['T', 't'])?;
        (date, Some(time.strip_suffix(['Z', 'z'])?))
    };
    let (year, rest) = date.split_once('-')?;
    let (month, day) = rest.split_once('-')?;
    if year.chars().count() != 4 {
        return None;
    }
    let year: u16 = int_of_digits(year).ok()?.parse().ok()?;
    let month = field(month, "123456789", "", "01", None)?;
    let day = field(day, "123456789", "12", "03", Some("123456789"))?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let (hour, minute, second) = if let Some(time) = time {
        let (hour, rest) = time.split_once(':')?;
        let (minute, second) = rest.split_once(':')?;
        (
            field(hour, "", "01", "2", Some(""))?,
            field(minute, "", "012345", "", None)?,
            field(second, "", "012345", "", None)?,
        )
    } else {
        (0, 0, 0)
    };
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let normalized = format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z");
    match datetime::fromisoformat(&normalized) {
        datetime::Parsed::Aware(micros) => Some(UtcTime(i64::try_from(micros / 1_000_000).ok()?)),
        _ => None,
    }
}

/// Parses a recorded UTC time.
pub fn parse_time(value: &Value) -> Option<UtcTime> {
    parse(text(value)?, false)
}

/// Parses a UTC date or time for the since filter.
pub fn parse_since(value: &Value) -> Result<UtcTime> {
    let raw = value.py_str()?;
    if let Some(time) = parse(&raw, false).or_else(|| parse(&raw, true)) {
        return Ok(time);
    }
    let repr = value.py_repr()?;
    Err(WorkflowError::builtin(
        "ValueError",
        format!("not a UTC date or time (YYYY-MM-DD or YYYY-MM-DDTHH:MM:SSZ): {repr}"),
    ))
}

/// Returns whole seconds for a valid nonnegative interval.
pub fn seconds_between(start: &Value, end: &Value) -> Option<i64> {
    let elapsed = parse_time(end)?.0 - parse_time(start)?.0;
    (elapsed >= 0).then_some(elapsed)
}

/// Returns the path's modification time in UTC.
pub fn mtime_time(path: &Path) -> Result<String> {
    refuse_nul_path(path, Some("stat"))?;
    let meta = fs::metadata(path).map_err(|error| path_error(&error, Some(path)))?;
    let stamp = meta.mtime() as f64 + meta.mtime_nsec() as f64 * 1e-9;
    let micros = (stamp.fract() * 1e6).round_ties_even();
    let whole = stamp.trunc() + (micros / 1e6).floor();
    if whole >= -(i64::MIN as f64) {
        return Err(WorkflowError::builtin(
            "OverflowError",
            "timestamp out of range for platform time_t",
        ));
    }
    let year = calendar_year((whole as i64).div_euclid(DAY) + UNIX_EPOCH / DAY);
    if i32::try_from(year - 1900).is_err() {
        return Err(path_error(&errno_error(75), None));
    }
    if !(1..=9999).contains(&year) {
        return Err(WorkflowError::builtin(
            "ValueError",
            format!("year {year} is out of range"),
        ));
    }
    // strftime on this platform does not zero-pad years below 1000.
    Ok(UtcTime(whole as i64 + UNIX_EPOCH).format(0))
}
