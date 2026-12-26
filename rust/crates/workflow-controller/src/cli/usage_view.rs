//! What `usage` shows of each provider: its windows, the reservations, the forecasts and the caps.

use std::cmp::Ordering;

use super::usage_text::local_time;
use super::Result;
use crate::pynum::{format_fixed, Num};
use crate::runtime::evidence;
use crate::telemetry::item;
use crate::usage::{self, Limits, FIVE_HOUR, WEEKLY, WINDOWS};
use crate::usage_probe::ProbeResult;
use crate::value::Value;

pub(super) fn text(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

pub(super) fn dict(fields: Vec<(&str, Value)>) -> Value {
    Value::Dict(evidence(fields))
}

/// The number of a checked record, setting or forecast.
pub(super) fn number(value: &Value) -> Result<f64> {
    Ok(match Num::from_value(value) {
        Some(number) => number.to_f64()?,
        None => f64::NAN,
    })
}

/// `f"{value:.Nf}"`
pub(super) fn fixed(value: &Value, digits: usize) -> Result<String> {
    Ok(format_fixed(number(value)?, digits))
}

/// `value or "-"`
fn or_dash(value: &Value) -> Result<String> {
    Ok(if value.truthy() {
        value.py_str()?
    } else {
        "-".to_owned()
    })
}

fn label(window: &str) -> &'static str {
    if window == FIVE_HOUR {
        "five-hour"
    } else {
        "weekly"
    }
}

/// For which job, run and repository a `usage` command asks; `Value::None` for what it does not name.
pub(super) struct Context {
    pub(super) role: Value,
    pub(super) model: Value,
    pub(super) repository: Value,
    pub(super) run_id: Value,
}

/// `_usage_view`: one provider's part, the same for the text and the JSON.
pub(super) fn usage_view(
    record: &Value,
    provider: &str,
    limits: &Limits,
    context: &Context,
    now: f64,
) -> Result<Value> {
    let at = Value::Float(now);
    let field = |entry: &Value, key: &str| entry.get(key).cloned().unwrap_or(Value::None);
    let is_ours = |entry: &Value| entry.get("provider") == Some(&text(provider));

    let readings = usage::current_readings(record, provider)?;
    let mut windows = Vec::new();
    for window in WINDOWS {
        let shown = match readings.get(window) {
            None => Value::None,
            Some(reading) => {
                let observed = usage::observed_stamp(reading)?;
                let age = observed.map(|observed| {
                    let age = now - observed;
                    Value::Float(if age > 0.0 { age } else { 0.0 })
                });
                dict(vec![
                    ("percent", usage::window_percent(reading, &at)?),
                    ("stored_percent", item(reading, "percent")?.clone()),
                    ("resets_at", item(reading, "resets_at")?.clone()),
                    ("observed_at", observed.map_or(Value::None, Value::Float)),
                    ("age_seconds", age.unwrap_or(Value::None)),
                    ("source", field(reading, "source")),
                ])
            }
        };
        windows.push((window, shown));
    }

    let mut reservations = Vec::new();
    for (section, state) in [("reservations", "live"), ("lapsed", "lapsed")] {
        let Value::Dict(entries) = item(record, section)? else {
            continue;
        };
        for (token, entry) in entries.iter().filter(|(_, entry)| is_ours(entry)) {
            let mut shown = vec![("token", text(token)), ("state", text(state))];
            for key in [
                "role",
                "model",
                "repository",
                "run_id",
                "job_id",
                "expires_at",
            ] {
                shown.push((key, field(entry, key)));
            }
            for window in WINDOWS {
                shown.push((window, item(item(entry, window)?, "amount")?.clone()));
            }
            reservations.push(dict(shown));
        }
    }

    let ledger = match item(record, "ledger")? {
        Value::List(entries) => entries.as_slice(),
        _ => &[],
    };
    let ledger: Vec<&Value> = ledger.iter().filter(|entry| is_ours(entry)).collect();
    let mut groups: Vec<(Value, Value)> = Vec::new();
    for entry in &ledger {
        let group = (field(entry, "role"), field(entry, "model"));
        if !groups.contains(&group) {
            groups.push(group);
        }
    }
    let mut named = Vec::new();
    for (role, model) in groups {
        named.push(((role.py_str()?, model.py_str()?), role, model));
    }
    named.sort_by(|a, b| a.0.cmp(&b.0));
    let mut forecasts = Vec::new();
    for (_, role, model) in named {
        let [five_hour, weekly] = usage::forecast(record, provider, &role, &model, limits)?;
        let is_sample = |entry: &&&Value| {
            field(entry, "role") == role
                && field(entry, "model") == model
                && field(entry, FIVE_HOUR) != Value::None
        };
        let samples = ledger.iter().filter(is_sample).count();
        forecasts.push(dict(vec![
            ("role", role.clone()),
            ("model", model.clone()),
            (FIVE_HOUR, five_hour),
            (WEEKLY, weekly),
            ("samples", Value::int(samples as i64)),
        ]));
    }

    let [five_hour, weekly] =
        usage::forecast(record, provider, &context.role, &context.model, limits)?;
    let (run, repository) = (&context.run_id, &context.repository);
    let run = match run {
        Value::None => Value::None,
        run => dict(vec![
            ("run_id", run.clone()),
            ("cap", limits.run_cap_percent.clone()),
            ("spent", usage::run_spent(record, provider, run)?),
            (
                "outstanding",
                usage::run_outstanding(record, provider, run)?,
            ),
        ]),
    };
    let repository = match repository {
        Value::None => Value::None,
        repository => dict(vec![
            ("repository", repository.clone()),
            ("cap", limits.repository_cap_percent.clone()),
            (
                "spent",
                usage::repository_spent(record, provider, repository, &at)?,
            ),
            (
                "outstanding",
                usage::repository_outstanding(record, provider, repository, &at)?,
            ),
        ]),
    };
    let thresholds = vec![
        (FIVE_HOUR, limits.pause_at_percent.clone()),
        (WEEKLY, limits.weekly_pause_at_percent.clone()),
    ];
    Ok(dict(vec![
        ("windows", dict(windows)),
        ("reservations", Value::List(reservations)),
        ("forecasts", Value::List(forecasts)),
        ("thresholds", dict(thresholds)),
        (
            "forecast",
            dict(vec![(FIVE_HOUR, five_hour), (WEEKLY, weekly)]),
        ),
        ("run", run),
        ("repository", repository),
    ]))
}

fn list<'a>(view: &'a Value, key: &str) -> &'a [Value] {
    match view.get(key) {
        Some(Value::List(items)) => items,
        _ => &[],
    }
}

/// `_usage_view_text`
pub(super) fn view_lines(view: &Value, provider: &str) -> Result<Vec<String>> {
    let shown = |value: &Value, key: &str| -> Result<String> { Ok(item(value, key)?.py_str()?) };
    let mut lines = vec![format!("{provider}:")];
    for window in WINDOWS {
        let reading = item(item(view, "windows")?, window)?;
        let threshold = shown(item(view, "thresholds")?, window)?;
        let label = label(window);
        if *reading == Value::None {
            lines.push(format!("  {label}: no reading (threshold {threshold}%)"));
            continue;
        }
        let age = match item(reading, "age_seconds")? {
            Value::Float(age) => format!("{} s ago", age.trunc() as i64),
            _ => "at an unknown time".to_owned(),
        };
        lines.push(format!(
            "  {label}: {}% (threshold {threshold}%), resets {}, read {age} from {}",
            fixed(item(reading, "percent")?, 0)?,
            local_time(item(reading, "resets_at")?)?,
            shown(reading, "source")?
        ));
    }
    let reservations = list(view, "reservations");
    let live = reservations
        .iter()
        .filter(|entry| entry.get("state") == Some(&text("live")))
        .count();
    lines.push(format!(
        "  reservations: {live} live, {} lapsed",
        reservations.len() - live
    ));
    for entry in reservations {
        let token: String = shown(entry, "token")?.chars().take(8).collect();
        lines.push(format!(
            "    {token} {} {}/{} {}% five-hour, {}% weekly, repository {}, run {}",
            shown(entry, "state")?,
            or_dash(item(entry, "role")?)?,
            or_dash(item(entry, "model")?)?,
            fixed(item(entry, FIVE_HOUR)?, 0)?,
            fixed(item(entry, WEEKLY)?, 0)?,
            or_dash(item(entry, "repository")?)?,
            or_dash(item(entry, "run_id")?)?
        ));
    }
    let forecasts = list(view, "forecasts");
    if forecasts.is_empty() {
        lines.push("  forecast: the provider default (no jobs recorded)".to_owned());
    } else {
        lines.push("  forecast per role/model:".to_owned());
    }
    for forecast in forecasts {
        lines.push(format!(
            "    {}/{}: {}% five-hour, {}% weekly from {} measured jobs",
            or_dash(item(forecast, "role")?)?,
            or_dash(item(forecast, "model")?)?,
            fixed(item(forecast, FIVE_HOUR)?, 1)?,
            fixed(item(forecast, WEEKLY)?, 1)?,
            shown(forecast, "samples")?
        ));
    }
    for (scope, option) in [("run", "run-id"), ("repository", "repo")] {
        let part = item(view, scope)?;
        if *part == Value::None {
            lines.push(format!("  {scope} cap: not evaluated (no --{option})"));
            continue;
        }
        let cap = match item(part, "cap")? {
            Value::None => "none".to_owned(),
            cap => format!("{}%", cap.py_str()?),
        };
        lines.push(format!(
            "  {scope} cap {cap}: spent {}%, outstanding {}%",
            fixed(item(part, "spent")?, 0)?,
            fixed(item(part, "outstanding")?, 0)?
        ));
    }
    Ok(lines)
}

/// `_usage_refresh_block`: how the probe ended, and each window as the record has it after that.
pub(super) fn refresh_block(probe: &ProbeResult, view: &Value, now: f64) -> Result<Value> {
    let mut windows = Vec::new();
    for window in WINDOWS {
        let reading = item(item(view, "windows")?, window)?;
        if *reading == Value::None {
            windows.push((window, Value::None));
            continue;
        }
        let resets_at = item(reading, "resets_at")?;
        let is_reset = matches!(
            usage::compare(resets_at, &Value::Float(now), "<=")?,
            Some(Ordering::Less | Ordering::Equal)
        );
        let shown = dict(vec![
            ("percent", item(reading, "stored_percent")?.clone()),
            ("resets_at", resets_at.clone()),
            ("resets_at_local", text(local_time(resets_at)?)),
            ("observed_at", item(reading, "observed_at")?.clone()),
            ("source", item(reading, "source")?.clone()),
            ("reset", Value::Bool(is_reset)),
        ]);
        windows.push((window, shown));
    }
    let mut read = Vec::new();
    for reading in &probe.readings {
        read.push(item(reading, "window")?.clone());
    }
    Ok(dict(vec![
        ("outcome", text(probe.outcome)),
        ("detail", probe.detail.clone().map_or(Value::None, text)),
        ("read", Value::List(read)),
        ("windows", dict(windows)),
    ]))
}

/// `_usage_refresh_text`
pub(super) fn refresh_lines(block: &Value) -> Result<Vec<String>> {
    let outcome = item(block, "outcome")?.py_str()?;
    let cause = match item(block, "detail")? {
        Value::None => String::new(),
        detail => format!(": {}", detail.py_str()?),
    };
    let mut lines = vec![format!("  refresh: {outcome}{cause}")];
    for window in WINDOWS {
        let reading = item(item(block, "windows")?, window)?;
        let label = label(window);
        if *reading == Value::None {
            lines.push(format!("    {label}: no reading"));
            continue;
        }
        let state = if item(reading, "reset")?.truthy() {
            "window already reset, "
        } else {
            ""
        };
        let observed = match item(reading, "observed_at")? {
            Value::None => "an unknown time".to_owned(),
            observed => local_time(observed)?,
        };
        lines.push(format!(
            "    {label}: stored {}%, {state}resets {}, observed {observed} from {}",
            fixed(item(reading, "percent")?, 0)?,
            item(reading, "resets_at_local")?.py_str()?,
            item(reading, "source")?.py_str()?
        ));
    }
    Ok(lines)
}
