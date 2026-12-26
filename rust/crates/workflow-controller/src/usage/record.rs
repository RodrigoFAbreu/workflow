//! Validates and persists the shared usage record.

use std::path::Path;

use workflow_core::pyfmt::os::{path_text, py_join, py_normalize};

use super::*;
use crate::{
    errors::{ControllerError, ErrorKind},
    runtime::{self, Raised},
};

/// Returns a fresh record in the order used when loading from disk.
pub(crate) fn empty_record() -> Value {
    let empty = || Value::Dict(Vec::new());
    obj([
        ("version", Value::int(RECORD_VERSION)),
        ("readings", empty()),
        ("reservations", empty()),
        ("lapsed", empty()),
        ("ledger", Value::List(Vec::new())),
        ("settled", empty()),
        ("spend", obj([("run", empty()), ("repository", empty())])),
    ])
}

/// Reports a malformed field or section.
pub(crate) fn shape(condition: bool, what: &str) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(malformed(what))
    }
}

fn malformed(what: &str) -> WorkflowError {
    WorkflowError::builtin("ValueError", format!("{what} is malformed"))
}

/// Accepts a valid number or null.
pub(crate) fn number_or_none(value: &Value) -> bool {
    matches!(value, Value::None) || is_number(value)
}

/// Accepts a valid nonnegative accounting number.
pub(crate) fn amount(value: &Value) -> bool {
    is_number(value)
        && match value {
            Value::Int(n) => !n.starts_with('-'),
            Value::Float(n) => *n >= 0.0,
            _ => false,
        }
}

/// Accepts an accounting number or null.
pub(crate) fn amount_or_none(value: &Value) -> bool {
    matches!(value, Value::None) || amount(value)
}

/// Accepts text or null.
pub(crate) fn string_or_none(value: &Value) -> bool {
    matches!(value, Value::None | Value::Str(_))
}

fn checked_dict<'a>(value: &'a Value, what: &str) -> Result<&'a Pairs> {
    match value {
        Value::Dict(entries) => Ok(entries),
        _ => Err(malformed(what)),
    }
}

/// Validates the indexed fields of a reservation or baseline window.
pub(crate) fn validate_component(component: &Value, what: &str, with_amount: bool) -> Result<()> {
    shape(matches!(component, Value::Dict(_)), what)?;
    if with_amount {
        shape(
            amount(field(component, "amount")),
            &format!("{what}.amount"),
        )?;
    }
    for key in ["start", "window_resets_at"] {
        shape(
            component.get(key).is_some_and(number_or_none),
            &format!("{what}.{key}"),
        )?;
    }
    Ok(())
}

/// Validates one live or lapsed reservation.
pub(crate) fn validate_reservation(token: &Value, entry: &Value, section: &str) -> Result<()> {
    let what = format!("{section}[{}]", token.py_repr()?);
    shape(matches!(field(entry, "provider"), Value::Str(_)), &what)?;
    for key in ["created_at", "expires_at"]
        .into_iter()
        .chain((section == "lapsed").then_some("lapsed_at"))
    {
        shape(is_number(field(entry, key)), &format!("{what}.{key}"))?;
    }
    for key in ["role", "model", "repository", "run_id", "job_id"] {
        shape(string_or_none(field(entry, key)), &format!("{what}.{key}"))?;
    }
    shape(
        entry.get("rolled_over").is_none_or(amount),
        &format!("{what}.rolled_over"),
    )?;
    for window in WINDOWS {
        validate_component(field(entry, window), &format!("{what}.{window}"), true)?;
    }
    let baseline = field(entry, "baseline");
    shape(
        matches!(baseline, Value::Dict(_)),
        &format!("{what}.baseline"),
    )?;
    for window in WINDOWS {
        validate_component(
            field(baseline, window),
            &format!("{what}.baseline.{window}"),
            false,
        )?;
    }
    Ok(())
}

fn validate_readings(entries: &mut Pairs) -> Result<()> {
    for (provider, windows) in entries {
        let what = format!("readings[{}]", py_repr_str(provider));
        let Value::Dict(windows) = windows else {
            return shape(false, &what);
        };
        for (window, reading) in windows {
            let what = format!("{what}[{}]", py_repr_str(window));
            shape(
                WINDOWS.contains(&window.as_str())
                    && is_percent(field(reading, "percent"))
                    && is_number(field(reading, "resets_at"))
                    && number_or_none(field(reading, "observed_at")),
                &what,
            )?;
            if let Value::Dict(reading) = reading {
                set(reading, "provider", text(provider.as_str()));
                set(reading, "window", text(window.as_str()));
                if reading
                    .iter()
                    .any(|(key, value)| key == "source" && value == &text("job-record"))
                {
                    set(reading, "source", text("shared-record"));
                }
            }
        }
    }
    Ok(())
}

fn validate_ledger(entries: &[Value]) -> Result<()> {
    for entry in entries {
        shape(
            is_number(field(entry, "finished_at"))
                && matches!(field(entry, "provider"), Value::Str(_)),
            "ledger entry",
        )?;
        for key in ["role", "model", "repository", "run_id"] {
            shape(
                string_or_none(field(entry, key)),
                &format!("ledger entry.{key}"),
            )?;
        }
        for key in [
            "started_at",
            "start_window_resets_at",
            "end_window_resets_at",
        ] {
            shape(
                number_or_none(field(entry, key)),
                &format!("ledger entry.{key}"),
            )?;
        }
        for key in [
            "five_hour",
            "weekly",
            "five_hour_after_reset",
            "weekly_after_reset",
            "reserved_five_hour",
            "reserved_weekly",
            "charged",
        ] {
            shape(
                amount_or_none(field(entry, key)),
                &format!("ledger entry.{key}"),
            )?;
        }
    }
    Ok(())
}

fn validate_spend(spend: &Value) -> Result<()> {
    for (scope, time_field) in [("run", "updated_at"), ("repository", "window_resets_at")] {
        for (provider, entries) in checked_dict(field(spend, scope), &format!("spend.{scope}"))? {
            let what = format!("spend.{scope}[{}]", py_repr_str(provider));
            for (name, entry) in checked_dict(entries, &what)? {
                shape(
                    amount(field(entry, "charged")) && is_number(field(entry, time_field)),
                    &format!("{what}[{}]", py_repr_str(name)),
                )?;
            }
        }
    }
    Ok(())
}

/// Checks version-two sections and sets each reading's identity from its keys.
pub(crate) fn validate_record(record: &mut Value) -> Result<()> {
    for key in ["readings", "reservations", "lapsed", "settled", "spend"] {
        shape(matches!(index(record, key)?, Value::Dict(_)), key)?;
    }
    shape(matches!(index(record, "ledger")?, Value::List(_)), "ledger")?;

    if let Value::Dict(entries) = record {
        if let Some((_, Value::Dict(readings))) =
            entries.iter_mut().find(|(key, _)| key == "readings")
        {
            validate_readings(readings)?;
        }
    }
    for section in ["reservations", "lapsed"] {
        for (token, entry) in checked_dict(field(record, section), section)? {
            validate_reservation(&text(token), entry, section)?;
        }
    }
    for (token, at) in checked_dict(field(record, "settled"), "settled")? {
        shape(is_number(at), &format!("settled[{}]", py_repr_str(token)))?;
    }
    if let Value::List(entries) = field(record, "ledger") {
        validate_ledger(entries)?;
    }
    validate_spend(field(record, "spend"))?;

    let sections = ["reservations", "lapsed", "settled"];
    for (i, first) in sections.iter().enumerate() {
        let tokens = checked_dict(field(record, first), first)?;
        for second in &sections[i + 1..] {
            let other = field(record, second);
            if let Some(token) = tokens
                .iter()
                .map(|(key, _)| key)
                .filter(|key| other.get(key).is_some())
                .min()
            {
                return shape(
                    false,
                    &format!("token {} in both {first} and {second}", py_repr_str(token)),
                );
            }
        }
    }
    Ok(())
}

const REPAIR: &str = "repair or remove it, or set usage.enabled=false to run without the budget";

fn unreadable(path: &str, error: impl std::fmt::Display) -> Raised {
    ControllerError::new(
        ErrorKind::UsageRecordError,
        format!("the usage record at {path} cannot be read: {error}; {REPAIR}"),
    )
    .with_evidence(vec![("path".into(), text(path))])
    .into()
}

/// Loads the shared record, returning a fresh record for an absent file.
pub(crate) fn load_record(runtime_root: &Path) -> std::result::Result<Value, Raised> {
    let path = py_join(runtime_root, Path::new(USAGE_FILE));
    let label = path_text(&path);
    let raw = match runtime::read_json(&path) {
        Ok(value) => value.unwrap_or(Value::None),
        Err(error) if error.is_a("ValueError") || error.is_a("OSError") => {
            return Err(unreadable(&label, error));
        }
        Err(error) => return Err(error),
    };
    let mut record = empty_record();
    if matches!(raw, Value::None) && !path.exists() {
        return Ok(record);
    }
    let version = field(&raw, "version");
    if version != &Value::int(RECORD_VERSION) {
        return Err(ControllerError::new(
            ErrorKind::UsageRecordError,
            format!(
                "the usage record at {label} is not a version {RECORD_VERSION} object; {REPAIR}"
            ),
        )
        .with_evidence(vec![
            ("path".into(), text(label)),
            ("version".into(), version.clone()),
        ])
        .into());
    }
    if let Value::Dict(sections) = &mut record {
        for (key, value) in sections {
            let Some(section) = raw.get(key) else {
                let what = format!("the section {} is missing", py_repr_str(key));
                return Err(unreadable(&label, malformed(&what)));
            };
            *value = section.clone();
        }
    }
    match validate_record(&mut record) {
        Ok(()) => Ok(record),
        Err(error) if error.is_a("ValueError") => Err(unreadable(&label, error)),
        Err(error) => Err(error.into()),
    }
}

/// Atomically writes the shared record in canonical JSON.
pub(crate) fn save(runtime_root: &Path, record: &Value) -> std::result::Result<(), Raised> {
    runtime::write_json(&py_normalize(runtime_root), USAGE_FILE, record).map(|_| ())
}
