use std::time::{SystemTime, UNIX_EPOCH};

use workflow_core::{
    errors::WorkflowError,
    pyfmt::int_of_digits,
    sys_access::{local_time, LocalTime},
};

use crate::{pynum, telemetry, value::Value};

use super::{as_str, Result};

const FIRST_SECOND: i64 = -62_135_596_800;
const LAST_SECOND: i64 = 253_402_300_799;

/// A parsed UTC timestamp, including its fractional part.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RecordedTime {
    pub unix_seconds: i64,
    pub microsecond: u32,
}

/// Parses a recorded UTC time with optional fractional seconds.
pub fn parse_at(at: &Value) -> Option<RecordedTime> {
    let at = as_str(at)?;
    let (whole, microsecond) = if let Some((whole, fraction)) = at.split_once('.') {
        let fraction = fraction.strip_suffix(['Z', 'z'])?;
        if fraction.is_empty()
            || fraction.len() > 6
            || !fraction.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let micros: u32 = int_of_digits(fraction).ok()?.parse().ok()?;
        (
            format!("{whole}Z"),
            micros * 10_u32.pow(6 - fraction.len() as u32),
        )
    } else {
        (at.to_owned(), 0)
    };
    let time = telemetry::parse_time(&Value::Str(whole))?;
    Some(RecordedTime {
        unix_seconds: time.unix_seconds(),
        microsecond,
    })
}

/// Supplies the current time; local times are those of the process's time zone.
pub struct Clock {
    now: Option<i64>,
}

impl Clock {
    /// Reads the current clock whenever a timestamp is missing.
    pub fn system() -> Self {
        Self { now: None }
    }

    /// Uses a fixed epoch second whenever a timestamp is missing.
    pub fn fixed(now: i64) -> Self {
        Self { now: Some(now) }
    }

    fn now_nanos(&self) -> i128 {
        self.now.map_or_else(
            || match SystemTime::now().duration_since(UNIX_EPOCH) {
                Ok(duration) => duration.as_nanos() as i128,
                Err(error) => -(error.duration().as_nanos() as i128),
            },
            |now| i128::from(now) * 1_000_000_000,
        )
    }

    pub(super) fn epoch_seconds(&self) -> f64 {
        self.now_nanos() as f64 / 1e9
    }

    /// Returns seconds since a recorded UTC time.
    pub fn since(&self, at: &Value) -> Option<f64> {
        let at = parse_at(at)?;
        let micros = i128::from(at.unix_seconds) * 1_000_000 + i128::from(at.microsecond);
        Some((self.now_nanos().div_euclid(1000) - micros) as f64 / 1e6)
    }

    pub(super) fn clock(&self, at: &Value) -> Result<String> {
        let epoch = parse_at(at).map_or_else(
            || self.now.unwrap_or_else(system_seconds),
            |t| t.unix_seconds,
        );
        local(epoch)
            .map(|at| time_text(&at))
            .ok_or_else(|| WorkflowError::builtin("OverflowError", "date value out of range"))
    }

    /// A time of the usage budget as local time with the epoch, or the epoch alone when no local
    /// date exists for it.
    pub(crate) fn epoch_text(&self, epoch: &Value) -> Result<String> {
        let (integer, whole) = match epoch {
            Value::Int(digits) => (epoch.py_str()?, digits.parse::<i64>().ok()),
            Value::Float(value) => {
                let integer = pynum::round_to_int(value.trunc())?;
                let micros = (value.fract() * 1_000_000.0).round_ties_even();
                let whole = integer
                    .parse::<i64>()
                    .ok()
                    .and_then(|seconds| seconds.checked_add((micros / 1_000_000.0).floor() as i64));
                (integer, whole)
            }
            _ => return epoch.py_str(),
        };
        Ok(match whole.and_then(local).filter(has_days_around) {
            Some(at) => format!(
                "{:04}-{:02}-{:02} {} {} (epoch {integer})",
                at.year,
                at.month,
                at.day,
                time_text(&at),
                at.zone
            ),
            None => format!("epoch {integer}"),
        })
    }
}

fn system_seconds() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_secs() as i64,
        Err(error) => {
            let duration = error.duration();
            -(duration.as_secs() as i64) - i64::from(duration.subsec_nanos() != 0)
        }
    }
}

fn time_text(at: &LocalTime) -> String {
    format!("{:02}:{:02}:{:02}", at.hour, at.minute, at.second)
}

/// Python looks a day back and ahead for a change of the clock, so it has no local time for an epoch
/// on the first or the last day of the calendar.
fn has_days_around(at: &LocalTime) -> bool {
    !matches!((at.year, at.month, at.day), (1, 1, 1) | (9999, 12, 31))
}

/// Both the UTC time and its local one must fit the calendar.
fn local(epoch: i64) -> Option<LocalTime> {
    if !(FIRST_SECOND..=LAST_SECOND).contains(&epoch) {
        return None;
    }
    local_time(epoch).filter(|at| (1..=9999).contains(&at.year))
}
