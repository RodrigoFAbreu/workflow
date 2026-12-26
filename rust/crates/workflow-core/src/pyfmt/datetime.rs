//! `datetime.fromisoformat` of CPython 3.14 (`Modules/_datetimemodule.c`,
//! `datetime_fromisoformat` and its helpers), for `workflow_forge._check_time`.
//!
//! The C parser works on the UTF-8 bytes of the string, NUL-terminated, with pointer
//! arithmetic that reads up to (never past) the terminator; this port keeps the same byte
//! offsets and reads a `0` at the terminator, so an embedded NUL and every quirk of the C
//! code (the separator found by position, any single character as the separator, a
//! fraction directly after a compact `HHMMSS`, extra fraction digits ignored, `24:00`
//! rolled over to the next day) give the same answer. `_check_time` only needs three
//! outcomes: a `ValueError` (any failure, including the range checks of the `datetime`,
//! `timedelta` and `timezone` constructors), a naive value, or an aware instant, which is
//! all comparisons of aware values with fixed offsets depend on (CPython compares them by
//! UTC instant, without converting, so year 1 with a positive offset does not overflow).
//!
//! Accepted forms (everything else is a `ValueError`); `T` stands for the separator, which
//! is any one character (a multi-byte one included) at byte 7, 8 or 10:
//! - date: `YYYY-MM-DD`, `YYYYMMDD`, `YYYY-Www`, `YYYYWww`, `YYYY-Www-D`, `YYYYWwwD`
//!   (ISO week dates; `YYYY` 0001..9999 after conversion);
//! - time after the separator: `HH`, `HH:MM`, `HH:MM:SS`, `HHMM`, `HHMMSS`. After seconds,
//!   a fraction follows `.` or `,` (or follows compact `HHMMSS` directly). Digits past the sixth
//!   are dropped. Hour 24 with zero minutes, seconds and fraction means the next midnight;
//! - offset: `Z`, or `+`/`-` then the same `HH[:MM[:SS[.f]]]` shapes, strictly within
//!   ±24 hours (minutes and seconds are not range-checked, `+00:99` is 99 minutes).

/// Microseconds from 0001-01-01T00:00:00 UTC.
pub type Instant = i128;

/// The result of `datetime.fromisoformat(text)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Parsed {
    /// `ValueError` (or any failure of the constructors it calls).
    Invalid,
    /// A naive `datetime` (no offset).
    Naive,
    /// An aware `datetime`, as its UTC instant.
    Aware(Instant),
}

const US_PER_DAY: i128 = 86_400_000_000;

/// The C string: the bytes plus the terminating NUL; reads past it answer NUL too.
struct Buf<'a>(&'a [u8]);

impl Buf<'_> {
    fn at(&self, i: isize) -> u8 {
        if i < 0 {
            return 0;
        }
        self.0.get(i as usize).copied().unwrap_or(0)
    }
}

fn is_digit(c: u8) -> bool {
    c.is_ascii_digit()
}

/// `parse_digits`: `n` ASCII digits accumulated into `var`, or `None` at a non-digit.
fn parse_digits(b: &Buf, mut p: isize, var: &mut i64, n: isize) -> Option<isize> {
    for _ in 0..n {
        let c = b.at(p);
        p += 1;
        if !is_digit(c) {
            return None;
        }
        *var = *var * 10 + i64::from(c - b'0');
    }
    Some(p)
}

fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn days_in_month(year: i64, month: i64) -> i64 {
    const DIM: [i64; 13] = [0, 31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if month == 2 && is_leap(year) {
        29
    } else {
        DIM.get(month as usize).copied().unwrap_or(0)
    }
}

/// `ymd_to_ord`: the proleptic Gregorian ordinal, 0001-01-01 is 1.
fn ymd_to_ord(year: i64, month: i64, day: i64) -> i64 {
    let y = year - 1;
    let days_before_year = y * 365 + y / 4 - y / 100 + y / 400;
    let mut days_before_month = 0;
    for m in 1..month {
        days_before_month += days_in_month(year, m);
    }
    days_before_year + days_before_month + day
}

/// `ord_to_ymd` for a positive ordinal.
fn ord_to_ymd(ordinal: i64) -> (i64, i64, i64) {
    // Walk from the 400-year cycle, as CPython does; only positive ordinals reach here.
    let n0 = ordinal - 1;
    let n400 = n0 / 146_097;
    let mut n = n0 % 146_097;
    let mut year = n400 * 400 + 1;
    let n100 = n / 36_524;
    n %= 36_524;
    let n4 = n / 1_461;
    n %= 1_461;
    let n1 = n / 365;
    n %= 365;
    year += n100 * 100 + n4 * 4 + n1;
    if n1 == 4 || n100 == 4 {
        return (year - 1, 12, 31);
    }
    let mut month = 1;
    let mut left = n;
    while left >= days_in_month(year, month) {
        left -= days_in_month(year, month);
        month += 1;
    }
    (year, month, left + 1)
}

/// `weekday`: 0 is Monday.
fn weekday(year: i64, month: i64, day: i64) -> i64 {
    (ymd_to_ord(year, month, day) + 6) % 7
}

fn iso_week1_monday(year: i64) -> i64 {
    let first_day = ymd_to_ord(year, 1, 1);
    let first_weekday = (first_day + 6) % 7;
    let mut week1_monday = first_day - first_weekday;
    if first_weekday > 3 {
        week1_monday += 7;
    }
    week1_monday
}

/// `iso_to_ymd`: 0 or a negative code.
fn iso_to_ymd(iso_year: i64, iso_week: i64, iso_day: i64) -> Result<(i64, i64, i64), i32> {
    if !(1..=9999).contains(&iso_year) {
        return Err(-4);
    }
    if iso_week <= 0 || iso_week >= 53 {
        let mut out_of_range = true;
        if iso_week == 53 {
            let first_weekday = weekday(iso_year, 1, 1);
            if first_weekday == 3 || (first_weekday == 2 && is_leap(iso_year)) {
                out_of_range = false;
            }
        }
        if out_of_range {
            return Err(-2);
        }
    }
    if iso_day <= 0 || iso_day >= 8 {
        return Err(-3);
    }
    let day_1 = iso_week1_monday(iso_year);
    let offset = (iso_week - 1) * 7 + iso_day - 1;
    Ok(ord_to_ymd(day_1 + offset))
}

/// `parse_isoformat_date(dtstr, len, ...)`: 0 on success, else a negative code.
fn parse_date(b: &Buf, len: usize) -> Result<(i64, i64, i64), i32> {
    let (mut year, mut month, mut day) = (0, 0, 0);
    let mut p = parse_digits(b, 0, &mut year, 4).ok_or(-1)?;
    let uses_separator = b.at(p) == b'-';
    if uses_separator {
        p += 1;
    }
    if b.at(p) == b'W' {
        p += 1;
        let (mut iso_week, mut iso_day) = (0, 0);
        p = parse_digits(b, p, &mut iso_week, 2).ok_or(-3)?;
        if (p as usize) < len {
            if uses_separator {
                let c = b.at(p);
                p += 1;
                if c != b'-' {
                    return Err(-2);
                }
            }
            parse_digits(b, p, &mut iso_day, 1).ok_or(-4)?;
        } else {
            iso_day = 1;
        }
        return iso_to_ymd(year, iso_week, iso_day).map_err(|rv| -3 + rv);
    }
    p = parse_digits(b, p, &mut month, 2).ok_or(-1)?;
    if uses_separator {
        let c = b.at(p);
        p += 1;
        if c != b'-' {
            return Err(-2);
        }
    }
    parse_digits(b, p, &mut day, 2).ok_or(-1)?;
    Ok((year, month, day))
}

/// `parse_hh_mm_ss_ff(tstr, tstr_end, ...)`: (rv, [h, m, s, us]); rv 0 at the end of the
/// string, 1 when something follows, negative on failure.
fn parse_hh_mm_ss_ff(b: &Buf, start: isize, p_end: isize) -> (i32, [i64; 4]) {
    let mut vals = [0i64; 4];
    let mut p = start;
    let mut has_separator = true;
    for i in 0..3 {
        match parse_digits(b, p, &mut vals[i], 2) {
            Some(q) => p = q,
            None => return (-3, vals),
        }
        let c = b.at(p);
        p += 1;
        if i == 0 {
            has_separator = c == b':';
        }
        if c == b'.' || c == b',' {
            if i < 2 {
                return (-3, vals);
            }
            if p >= p_end {
                return (-3, vals);
            }
            break;
        } else if p >= p_end {
            return (i32::from(c != 0), vals);
        } else if has_separator && c == b':' {
            if i == 2 {
                return (-4, vals);
            }
            continue;
        } else if !has_separator {
            p -= 1;
        } else {
            return (-4, vals);
        }
    }
    // The fraction: up to six digits, scaled; the rest of a digit run is skipped.
    let len_remains = p_end - p;
    let to_parse = if len_remains >= 6 { 6 } else { len_remains };
    let mut us = 0i64;
    match parse_digits(b, p, &mut us, to_parse) {
        Some(q) => p = q,
        None => return (-3, vals),
    }
    const CORRECTION: [i64; 5] = [100_000, 10_000, 1_000, 100, 10];
    if to_parse < 6 {
        // `to_parse` is at least 1 here: the loop only falls through with `p < p_end`.
        us *= CORRECTION[(to_parse - 1) as usize];
    }
    vals[3] = us;
    while is_digit(b.at(p)) {
        p += 1;
    }
    (i32::from(b.at(p) != 0), vals)
}

/// `parse_isoformat_time`: (rv, [h, m, s, us], offset seconds, offset microseconds); rv 0 is a
/// naive time, 1 an offset, negative a failure.
fn parse_time(b: &Buf, start: isize, dtlen: isize) -> (i32, [i64; 4], i64, i64) {
    let p_end = start + dtlen;
    let mut tz = start;
    loop {
        let c = b.at(tz);
        if c == b'Z' || c == b'+' || c == b'-' {
            break;
        }
        tz += 1;
        if tz >= p_end {
            break;
        }
    }
    let (rv, vals) = parse_hh_mm_ss_ff(b, start, tz);
    if rv < 0 {
        return (rv, vals, 0, 0);
    }
    if tz == p_end {
        return (if rv == 1 { -5 } else { 0 }, vals, 0, 0);
    }
    if b.at(tz) == b'Z' {
        return (if b.at(tz + 1) != 0 { -5 } else { 1 }, vals, 0, 0);
    }
    let sign: i64 = if b.at(tz) == b'-' { -1 } else { 1 };
    let (trv, tv) = parse_hh_mm_ss_ff(b, tz + 1, p_end);
    let offset = sign * (tv[0] * 3600 + tv[1] * 60 + tv[2]);
    let offset_us = tv[3] * sign;
    (if trv != 0 { -5 } else { 1 }, vals, offset, offset_us)
}

/// `_find_isoformat_datetime_separator(dtstr, len)`.
fn find_separator(b: &Buf, len: isize) -> isize {
    if len == 7 {
        return 7;
    }
    if b.at(4) == b'-' {
        if b.at(5) == b'W' {
            if len < 8 {
                return -1;
            }
            if len > 8 && b.at(8) == b'-' {
                if len == 9 {
                    return -1;
                }
                if len > 10 && is_digit(b.at(10)) {
                    return 8;
                }
                return 10;
            }
            8
        } else {
            10
        }
    } else if b.at(4) == b'W' {
        let mut idx = 7;
        while idx < len {
            if !is_digit(b.at(idx)) {
                break;
            }
            idx += 1;
        }
        if idx < 9 {
            return idx;
        }
        if idx % 2 == 0 {
            7
        } else {
            8
        }
    } else {
        8
    }
}

/// `datetime.fromisoformat(text)` for a `str`.
pub fn fromisoformat(text: &str) -> Parsed {
    parse_datetime(text, false)
}

/// Parses an ISO date or time, treating a missing offset as UTC.
pub fn fromisoformat_utc(text: &str) -> Option<Instant> {
    match parse_datetime(text, true) {
        Parsed::Aware(micros) => Some(micros),
        _ => None,
    }
}

fn parse_datetime(text: &str, assume_utc: bool) -> Parsed {
    // `_sanitize_isoformat_str`: fewer than 7 code points is invalid (a Rust string holds no
    // surrogate, so its separator replacement never applies).
    if text.chars().count() < 7 {
        return Parsed::Invalid;
    }
    let bytes = text.as_bytes();
    let b = Buf(bytes);
    let mut len = bytes.len() as isize;
    let sep = find_separator(&b, len);
    // A separator of -1 ("YYYY-Www-") always fails the date (its day digit is the NUL).
    let date_len = if sep < 0 { usize::MAX } else { sep as usize };
    let (mut year, mut month, mut day) = match parse_date(&b, date_len) {
        Ok(d) => d,
        Err(_) => return Parsed::Invalid,
    };
    let (mut hour, mut minute, mut second, mut us) = (0, 0, 0, 0);
    let (mut rv, mut offset, mut offset_us) = (0, 0, 0);
    if len > sep {
        if sep < 0 {
            return Parsed::Invalid;
        }
        let mut p = sep;
        let lead = b.at(p);
        p += if lead & 0x80 == 0 {
            1
        } else {
            match lead & 0xf0 {
                0xe0 => 3,
                0xf0 => 4,
                _ => 2,
            }
        };
        len -= p;
        let (r, vals, off, off_us) = parse_time(&b, p, len);
        rv = r;
        [hour, minute, second, us] = vals;
        offset = off;
        offset_us = off_us;
    }
    if rv < 0 {
        return Parsed::Invalid;
    }
    // `tzinfo_from_isoformat_results`: a zero offset is UTC; any other must lie strictly
    // within ±24 hours (`new_timezone`).
    let offset_total = if rv == 1 {
        let total = i128::from(offset) * 1_000_000 + i128::from(offset_us);
        if total != 0 && (total <= -US_PER_DAY || total >= US_PER_DAY) {
            return Parsed::Invalid;
        }
        Some(total)
    } else {
        None
    };
    if hour == 24 && (1..=12).contains(&month) {
        let d_in_month = days_in_month(year, month);
        if day <= d_in_month {
            if minute == 0 && second == 0 && us == 0 {
                hour = 0;
                day += 1;
                if day > d_in_month {
                    day = 1;
                    month += 1;
                    if month > 12 {
                        month = 1;
                        year += 1;
                    }
                }
            } else {
                return Parsed::Invalid;
            }
        }
    }
    // `check_date_args`, `check_time_args`.
    if !(1..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || day < 1
        || day > days_in_month(year, month)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=59).contains(&second)
        || !(0..=999_999).contains(&us)
    {
        return Parsed::Invalid;
    }
    let offset_total = match offset_total {
        Some(offset) => offset,
        None if assume_utc => 0,
        None => return Parsed::Naive,
    };
    let local = i128::from(ymd_to_ord(year, month, day) - 1) * US_PER_DAY
        + i128::from(hour * 3600 + minute * 60 + second) * 1_000_000
        + i128::from(us);
    Parsed::Aware(local - offset_total)
}

/// `_FIRST_INSTANT`: `datetime(1, 1, 1, tzinfo=timezone.utc)`.
pub const FIRST_INSTANT: Instant = 0;
/// `_LAST_INSTANT`: `datetime(9999, 12, 31, 23, 59, 59, 999999, tzinfo=timezone.utc)`.
pub const LAST_INSTANT: Instant = 3_652_059 * US_PER_DAY - 1;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_helpers_round_trip() {
        for ord in [
            1, 59, 60, 365, 366, 1461, 36_524, 36_525, 146_097, 146_098, 3_652_059,
        ] {
            let (y, m, d) = ord_to_ymd(ord);
            assert_eq!(ymd_to_ord(y, m, d), ord, "{ord}");
        }
        assert_eq!(ymd_to_ord(9999, 12, 31), 3_652_059);
        assert_eq!(ord_to_ymd(3_652_060), (10000, 1, 1));
    }

    #[test]
    fn common_forms() {
        let day = |y, m, d| i128::from(ymd_to_ord(y, m, d) - 1) * US_PER_DAY;
        assert_eq!(
            fromisoformat("2026-01-02T03:04:05+00:00"),
            Parsed::Aware(day(2026, 1, 2) + 11_045_000_000)
        );
        assert_eq!(fromisoformat("2026-01-02T03:04:05"), Parsed::Naive);
        assert_eq!(fromisoformat("2026-01-02"), Parsed::Naive);
        assert_eq!(
            fromisoformat("0001-01-01T00:00:00+00:00"),
            Parsed::Aware(FIRST_INSTANT)
        );
        assert_eq!(fromisoformat("2026-01-02T03:04:05+24:00"), Parsed::Invalid);
        assert_eq!(fromisoformat("2026-13-02T03:04:05+00:00"), Parsed::Invalid);
        assert_eq!(fromisoformat("short"), Parsed::Invalid);
    }
}
