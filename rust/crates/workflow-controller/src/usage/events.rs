//! Appends usage events and reads the history used for notification identity.

use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

use workflow_core::pyfmt::datetime::{self, Parsed};

use super::*;
use crate::{
    pynum::Num,
    runtime,
    value::{self, LoadsError},
    worker_stream::replace_lone_surrogates,
};

pub(crate) const OCCURRENCE_TAIL_LINES: usize = 50;
pub(crate) const OCCURRENCE_TAIL_BYTES: u64 = 1 << 17;
pub(crate) const NOTIFIED_EVENTS: [&str; 4] = [
    "usage_paused",
    "usage_resumed",
    "usage_released",
    "usage_reservation_expired",
];

const DAY_SECONDS: i64 = 86_400;
const SECOND_MICROS: i128 = 1_000_000;
const UNIX_MICROS: i128 = 719_162 * 86_400 * SECOND_MICROS;

fn timestamp_overflow() -> WorkflowError {
    WorkflowError::builtin(
        "OverflowError",
        "timestamp out of range for platform time_t",
    )
}

fn year_error(year: i64) -> WorkflowError {
    WorkflowError::builtin("ValueError", format!("year must be in 1..9999, not {year}"))
}

// Converts days since 1970 using March-based 400-year Gregorian cycles.
fn calendar_date(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day = days.rem_euclid(146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let day = day - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    (year + era * 400 + i64::from(month <= 2), month, day)
}

/// Formats a UTC timestamp to seconds after rounding to microseconds.
pub(crate) fn iso(epoch: &Value) -> Result<String> {
    let seconds = match epoch {
        Value::Bool(value) => i64::from(*value),
        Value::Int(value) => value.parse::<i64>().map_err(|_| timestamp_overflow())?,
        Value::Float(value) => {
            if value.is_nan() {
                return Err(WorkflowError::builtin(
                    "ValueError",
                    "Invalid value NaN (not a number)",
                ));
            }
            // CPython rounds the signed fraction, then normalizes it into the second.
            let fraction = (value.fract() * SECOND_MICROS as f64).round_ties_even();
            let seconds = value.trunc() + (fraction / SECOND_MICROS as f64).floor();
            if !(-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&seconds) {
                return Err(timestamp_overflow());
            }
            seconds as i64
        }
        _ => {
            return Err(type_error(format!(
                "argument must be int or float, not {}",
                epoch.type_name()
            )))
        }
    };
    let (year, month, day) = calendar_date(seconds.div_euclid(DAY_SECONDS));
    if i32::try_from(year - 1900).is_err() {
        return Err(WorkflowError::builtin(
            "OSError",
            "[Errno 75] Value too large for defined data type",
        ));
    }
    if !(1..=9999).contains(&year) {
        return Err(year_error(year));
    }
    let time = seconds.rem_euclid(DAY_SECONDS);
    let (hour, minute, second) = (time / 3600, time / 60 % 60, time % 60);
    Ok(format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}+00:00"
    ))
}

fn read_tail(path: &Path) -> std::io::Result<(Vec<u8>, bool)> {
    let mut file = File::open(path)?;
    let size = file.seek(SeekFrom::End(0))?;
    file.seek(SeekFrom::Start(size.saturating_sub(OCCURRENCE_TAIL_BYTES)))?;
    let mut data = Vec::new();
    file.read_to_end(&mut data)?;
    Ok((data, size > OCCURRENCE_TAIL_BYTES))
}

fn split_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((i, ch)) = chars.next() {
        if matches!(
            ch,
            '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{1c}'
                ..='\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}'
        ) {
            lines.push(&text[start..i]);
            start = i + ch.len_utf8();
            if ch == '\r' && chars.next_if(|(_, next)| *next == '\n').is_some() {
                start += 1;
            }
        }
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

/// One line of a log of JSON objects. A lone surrogate is read as U+FFFD (D-006); a line of more than
/// 1000 levels (D-011) is passed over, as a damaged one is.
pub(crate) fn history_line(line: &str) -> Option<Value> {
    match value::loads(line) {
        Ok(value) => Some(value),
        Err(LoadsError::OutOfDomain(message)) if message.contains("surrogate") => {
            value::loads(&replace_lone_surrogates(line)).ok()
        }
        Err(_) => None,
    }
}

/// Reads the most recent parseable object lines from the bounded file tail.
pub(crate) fn tail_lines(path: &Path) -> Vec<Value> {
    let Ok((data, partial)) = read_tail(path) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&data);
    let lines = split_lines(&text);
    let start = lines
        .len()
        .saturating_sub(OCCURRENCE_TAIL_LINES)
        .max(usize::from(partial));
    lines
        .get(start..)
        .unwrap_or_default()
        .iter()
        .filter_map(|line| history_line(line))
        .filter(|value| matches!(value, Value::Dict(_)))
        .collect()
}

/// Converts a real JSON number to a float, ignoring booleans and non-numbers.
pub(crate) fn number(value: &Value) -> Result<Option<f64>> {
    match value {
        Value::Int(_) | Value::Float(_) => Num::from_value(value).map(|n| n.to_f64()).transpose(),
        _ => Ok(None),
    }
}

/// Parses an ISO timestamp. Without an offset it is UTC, where Python takes local time; the
/// Controller itself always writes the offset.
pub(crate) fn epoch_of(at: &Value) -> Result<Option<f64>> {
    let input = match at {
        Value::Str(raw) => raw.clone(),
        _ => match at.py_repr() {
            Ok(raw) => raw,
            Err(error) if error.class() == "ValueError" => return Ok(None),
            Err(error) => return Err(error),
        },
    };
    match datetime::fromisoformat(&input) {
        Parsed::Invalid => Ok(None),
        Parsed::Aware(micros) => Num::Int((micros - UNIX_MICROS).to_string())
            .div(SECOND_MICROS as u32)
            .map(Some),
        Parsed::Naive => Ok(datetime::fromisoformat_utc(&input).map(|micros| {
            let micros = micros - UNIX_MICROS;
            let (seconds, rest) = (
                micros.div_euclid(SECOND_MICROS),
                micros.rem_euclid(SECOND_MICROS),
            );
            seconds as f64 + rest as f64 / SECOND_MICROS as f64
        })),
    }
}

/// Keeps the identity of the last matching pause within its window.
pub(crate) fn occurrence(root: &Path, line: &Value, now: &Value) -> Result<Value> {
    match prior_occurrence(root, line, now) {
        Ok(result) => Ok(result),
        Err(_) => {
            require_get(line)?;
            Ok(field(line, "at").clone())
        }
    }
}

fn prior_occurrence(root: &Path, line: &Value, now: &Value) -> Result<Value> {
    require_get(line)?;
    let own = number(field(line, "resume_at"))?;
    let resets = number(field(line, "window_resets_at"))?;
    let window = field(line, "window");
    let at = field(line, "at");
    if own.is_none() {
        if window == &text("run_cap") {
            return Ok(Value::None);
        }
        if window != &text("repository_cap") {
            return Ok(at.clone());
        }
    }
    let value = own.or(resets);
    let tail = tail_lines(&root.join(EVENTS_FILE));
    let same_scope = |e| {
        field(e, "provider") == field(line, "provider")
            && field(e, "repository") == field(line, "repository")
    };
    if let Some((i, prev)) = tail.iter().enumerate().rfind(|(_, e)| {
        field(e, "event") == &text("usage_paused") && same_scope(e) && field(e, "window") == window
    }) {
        let name = if own.is_some() {
            "resume_at"
        } else {
            "window_resets_at"
        };
        let prev_value = number(field(prev, name))?;
        let prev_occurrence = match field(prev, "occurrence") {
            Value::None => prev_value.map_or_else(|| field(prev, "at").clone(), Value::Float),
            existing => existing.clone(),
        };
        match (value, prev_value) {
            (Some(value), Some(prev)) if (prev - value).abs() <= WINDOW_JITTER_SECONDS as f64 => {
                return Ok(prev_occurrence);
            }
            (None, _) => {
                let resumed = tail[i + 1..]
                    .iter()
                    .any(|e| field(e, "event") == &text("usage_resumed") && same_scope(e));
                let prev_at = epoch_of(field(prev, "at"))?;
                if let Some(prev_at) = prev_at.filter(|_| !resumed) {
                    let now =
                        Num::from_value(now).ok_or_else(|| type_error("invalid timestamp"))?;
                    if now.to_f64()? - prev_at <= WINDOW_SECONDS[0].1 as f64 {
                        return Ok(prev_occurrence);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(value.map_or_else(|| at.clone(), Value::Float))
}

/// Appends a usage event and hands its line to the notifier after the write attempt.
pub(crate) fn append_event(
    root: &Path,
    event: &str,
    now: &Value,
    fields: &Pairs,
    notify: &dyn Fn(&Value),
) -> Result<bool> {
    let mut line = obj([
        ("event", text(event)),
        ("at", text(iso(now)?)),
        ("provider", Value::None),
        ("window", Value::None),
        ("percent", Value::None),
        ("forecast", Value::None),
        ("resume_at", Value::None),
        ("reason", Value::None),
        ("token", Value::None),
        ("repository", Value::None),
        ("run_id", Value::None),
    ]);
    if let Value::Dict(items) = &mut line {
        for (key, value) in fields {
            set(items, key, value.clone());
        }
    }
    if event == "usage_paused" {
        let identity = occurrence(root, &line, now)?;
        if let Value::Dict(items) = &mut line {
            set(items, "occurrence", identity);
        }
    }
    let written = runtime::append_jsonl_best_effort(root, EVENTS_FILE, &line);
    notify(&line);
    Ok(written)
}

/// Emits each maintenance event in order.
pub(crate) fn emit(
    root: &Path,
    events: &[(impl AsRef<str>, Value)],
    now: &Value,
    notify: &dyn Fn(&Value),
) -> Result<()> {
    for (event, fields) in events {
        let Value::Dict(fields) = fields else {
            return Err(type_error("event fields must be a dict"));
        };
        append_event(root, event.as_ref(), now, fields, notify)?;
    }
    Ok(())
}
