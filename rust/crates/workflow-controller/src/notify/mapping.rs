//! The event table and the `notifications.events` setting: kind defaults, then the setting's entry
//! for the kind, then its entry for the event, field by field.

use std::fmt;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::{py_repr_str, py_upper};

use crate::value::Value;

pub const KINDS: [&str; 4] = ["state", "info", "gate", "blocker"];
const CATEGORIES: [&str; 4] = ["ACTION_REQUIRED", "BLOCKED", "COMPLETED", "INFO"];
const SEVERITIES: [&str; 4] = ["LOW", "NORMAL", "HIGH", "CRITICAL"];

/// Each event type and its kind, in the order of the `notifications` command.
pub const EVENT_TABLE: [(&str, &str); 17] = [
    ("step_done", "state"),
    ("usage_paused", "state"),
    ("usage_resumed", "state"),
    ("usage_released", "state"),
    ("usage_reservation_expired", "state"),
    ("run_finished", "state"),
    ("review_wait", "state"),
    ("checks_wait", "state"),
    ("orchestrator_wait", "state"),
    ("milestone_started", "info"),
    ("milestone_planned", "info"),
    ("approval_recorded", "info"),
    ("milestone_accepted", "info"),
    ("pr_merged", "info"),
    ("release_published", "info"),
    ("user_gate", "gate"),
    ("lane_blocked", "blocker"),
];

/// Off unless the setting turns them on: `usage_released` is written for every job, so each step
/// would send two notices.
const DEFAULT_DISABLED: [&str; 2] = ["usage_released", "usage_reservation_expired"];

/// The kind of an event type of [`EVENT_TABLE`].
pub fn kind_of(event_type: &str) -> Option<&'static str> {
    EVENT_TABLE
        .iter()
        .find(|(name, _)| *name == event_type)
        .map(|(_, kind)| *kind)
}

fn kind_defaults(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "state" => ("INFO", "LOW"),
        "info" => ("INFO", "NORMAL"),
        "gate" => ("ACTION_REQUIRED", "HIGH"),
        _ => ("BLOCKED", "CRITICAL"),
    }
}

/// A known field of `notifications.events` with a bad value. In Python a `ValueError`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventsMappingError {
    /// The dotted path of the field below `notifications.events`; empty for the whole value.
    pub path: String,
    pub reason: String,
}

impl fmt::Display for EventsMappingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let dot = if self.path.is_empty() { "" } else { "." };
        write!(f, "notifications.events{dot}{}: {}", self.path, self.reason)
    }
}

impl std::error::Error for EventsMappingError {}

fn refuse<T>(path: &str, reason: impl Into<String>) -> Result<T, EventsMappingError> {
    Err(EventsMappingError {
        path: path.to_owned(),
        reason: reason.into(),
    })
}

/// The entries of a dict whose name does not start with `_`: those are notes, at every level.
fn entries<'a>(
    value: &'a Value,
    path: &str,
) -> Result<impl Iterator<Item = &'a (String, Value)>, EventsMappingError> {
    match value {
        Value::Dict(items) => Ok(items.iter().filter(|(name, _)| !name.starts_with('_'))),
        _ => refuse(path, "must be an object"),
    }
}

/// Validate the `notifications.events` setting. Returns the clean mapping, which holds only what
/// is known, with category and severity in upper case, and the dotted path of everything unknown.
pub fn validate_events_mapping(value: &Value) -> Result<(Value, Vec<String>), EventsMappingError> {
    let (mut kinds, mut events, mut ignored) = (Vec::new(), Vec::new(), Vec::new());
    if !matches!(value, Value::None) {
        let top = entries(value, "")?;
        let is_kind = |name: &str| KINDS.contains(&name);
        let is_event = |name: &str| kind_of(name).is_some();
        read_section(value, "kinds", is_kind, &mut kinds, &mut ignored)?;
        read_section(value, "events", is_event, &mut events, &mut ignored)?;
        ignored.extend(
            top.map(|(key, _)| key.clone())
                .filter(|key| key != "kinds" && key != "events"),
        );
    }
    let clean = Value::Dict(vec![
        ("kinds".to_owned(), Value::Dict(kinds)),
        ("events".to_owned(), Value::Dict(events)),
    ]);
    Ok((clean, ignored))
}

fn read_section(
    value: &Value,
    section: &str,
    known: impl Fn(&str) -> bool,
    clean: &mut Vec<(String, Value)>,
    ignored: &mut Vec<String>,
) -> Result<(), EventsMappingError> {
    let Some(raw) = value.get(section).filter(|v| !matches!(v, Value::None)) else {
        return Ok(());
    };
    for (name, entry) in entries(raw, section)? {
        let path = format!("{section}.{name}");
        if known(name) {
            clean.push((name.clone(), read_entry(&path, entry, ignored)?));
        } else {
            ignored.push(path);
        }
    }
    Ok(())
}

fn read_entry(
    path: &str,
    entry: &Value,
    ignored: &mut Vec<String>,
) -> Result<Value, EventsMappingError> {
    let mut out = Vec::new();
    for (name, item) in entries(entry, path)? {
        let path = format!("{path}.{name}");
        let clean = match name.as_str() {
            "enabled" => match item {
                Value::Bool(_) => item.clone(),
                _ => return refuse(&path, "must be true or false"),
            },
            "category" => Value::Str(one_of(&path, item, &CATEGORIES)?),
            "severity" => Value::Str(one_of(&path, item, &SEVERITIES)?),
            _ => {
                ignored.push(path);
                continue;
            }
        };
        out.push((name.clone(), clean));
    }
    Ok(Value::Dict(out))
}

fn one_of(path: &str, item: &Value, allowed: &[&str]) -> Result<String, EventsMappingError> {
    match item {
        Value::Str(text) if allowed.contains(&py_upper(text).as_str()) => Ok(py_upper(text)),
        _ => refuse(path, format!("must be one of {}", allowed.join(", "))),
    }
}

/// Which layer set each field last: `default`, `kind`, `event`, or `master switch`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sources {
    pub enabled: &'static str,
    pub category: &'static str,
    pub severity: &'static str,
}

/// What applies to one event type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub event_type: String,
    pub kind: &'static str,
    pub enabled: bool,
    pub category: String,
    pub severity: String,
    pub sources: Sources,
}

/// Resolve one event type. `events_config` comes from [`validate_events_mapping`]. An unknown event
/// type is a `KeyError`.
pub fn resolve(event_type: &str, events_config: Option<&Value>) -> Result<Resolved, WorkflowError> {
    let kind = kind_of(event_type)
        .ok_or_else(|| WorkflowError::builtin("KeyError", py_repr_str(event_type)))?;
    let (category, severity) = kind_defaults(kind);
    let mut out = Resolved {
        event_type: event_type.to_owned(),
        kind,
        enabled: !DEFAULT_DISABLED.contains(&event_type),
        category: category.to_owned(),
        severity: severity.to_owned(),
        sources: Sources {
            enabled: "default",
            category: "default",
            severity: "default",
        },
    };
    for (layer, section, name) in [("kind", "kinds", kind), ("event", "events", event_type)] {
        let entry = events_config.and_then(|config| config.get(section)?.get(name));
        let field = |name| entry.and_then(|entry| entry.get(name));
        if let Some(Value::Bool(enabled)) = field("enabled") {
            (out.enabled, out.sources.enabled) = (*enabled, layer);
        }
        if let Some(Value::Str(category)) = field("category") {
            (out.category, out.sources.category) = (category.clone(), layer);
        }
        if let Some(Value::Str(severity)) = field("severity") {
            (out.severity, out.sources.severity) = (severity.clone(), layer);
        }
    }
    Ok(out)
}

/// Every event type resolved, in table order. With the master switch off every row is off.
pub fn effective_table(events_config: Option<&Value>, master_enabled: bool) -> Vec<Resolved> {
    EVENT_TABLE
        .iter()
        .filter_map(|(name, _)| resolve(name, events_config).ok())
        .map(|mut row| {
            if !master_enabled {
                (row.enabled, row.sources.enabled) = (false, "master switch");
            }
            row
        })
        .collect()
}
