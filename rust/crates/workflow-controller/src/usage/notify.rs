use std::{borrow::Cow, path::Path};

use super::{field, iso, NOTIFIED_EVENTS};
use crate::{notify, value::Value};

fn display(value: &Value) -> Option<Cow<'_, str>> {
    match value {
        Value::Str(text) => Some(Cow::Borrowed(text)),
        other => other.py_repr().ok().map(Cow::Owned),
    }
}

/// Sends a notification for a written usage event when a notifier is installed.
pub(crate) fn notify(line: &Value) {
    let Value::Str(event) = field(line, "event") else {
        return;
    };
    if !NOTIFIED_EVENTS.contains(&event.as_str()) || notify::installed().is_none() {
        return;
    }
    let repository = match field(line, "repository") {
        Value::Str(path) if !path.is_empty() => {
            Cow::Owned(notify::repository_name(Path::new(path)))
        }
        value if !value.truthy() => Cow::Borrowed(notify::DEFAULT_CONTEXT),
        _ => return,
    };
    let Some((ident, title, message)) = description(line, event, &repository) else {
        return;
    };
    notify::send(
        event,
        &notify::Occurrence {
            repository: &repository,
            ident: &ident,
            title: &title,
            message: Some(&message),
            ..Default::default()
        },
        None,
        false,
    );
}

fn description(line: &Value, event: &str, repository: &str) -> Option<(String, String, String)> {
    let provider = field(line, "provider");
    let run_id = field(line, "run_id");
    let (ident, title, message) = if event == "usage_paused" {
        let window = field(line, "window");
        let occurrence = field(line, "occurrence");
        let ident =
            notify::usage_paused_identity(provider, window, repository, occurrence, run_id).ok()?;
        let provider = display(provider)?;
        let label = display(window)?.replace('_', " ");
        let message = if matches!(window, Value::Str(name) if name == "run_cap" || name == "repository_cap")
        {
            format!("The {provider} {label} holds new jobs; it is not lifted by waiting.")
        } else {
            let reset = match occurrence {
                Value::Bool(_) | Value::Int(_) | Value::Float(_) => {
                    Cow::Owned(iso(occurrence).ok()?)
                }
                _ => Cow::Borrowed("unknown"),
            };
            format!(
                "The {provider} {label} window is paused; jobs resume when it resets ({reset})."
            )
        };
        (ident, format!("Usage paused: {provider} {label}"), message)
    } else {
        let ident = notify::usage_identity(
            event,
            field(line, "at"),
            provider,
            field(line, "token"),
            run_id,
            repository,
        )
        .ok()?;
        let title = match event {
            "usage_resumed" => "Usage resumed",
            "usage_released" => "Usage reservation released",
            "usage_reservation_expired" => "Usage reservation expired",
            _ => return None,
        };
        (
            ident,
            title.to_owned(),
            format!("{title} for {}.", display(provider)?),
        )
    };
    Some((ident, title, message))
}
