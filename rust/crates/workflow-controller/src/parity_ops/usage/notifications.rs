use std::{
    path::Path,
    sync::{Arc, Mutex, PoisonError},
};

use workflow_platform::process::Interrupts;

use super::{calls, object, text, Args, BadRequest, Outcome};
use crate::{
    notify::{self, Attempt, Credentials, Notifier, NotifierConfig, Seams},
    usage,
    value::{self, Value},
};

pub(super) fn run(args: &Args) -> Result<Outcome, BadRequest> {
    let root = Path::new(text(args.required(0, "root")?)?);
    std::fs::create_dir_all(root).map_err(|error| BadRequest(error.to_string()))?;
    let Value::List(lines) = args.required(2, "lines")? else {
        return Err(BadRequest("expected usage lines".into()));
    };
    let requests = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&requests);
    let interrupts = Interrupts::never();
    let flush = || {
        if notify::flush(Some(5.0), false, &interrupts) {
            Ok(())
        } else {
            Err(BadRequest("usage notifications did not flush".into()))
        }
    };
    notify::uninstall();
    if args.optional(3, "installed") != Some(&Value::Bool(false)) {
        notify::install(Notifier::new(
            NotifierConfig {
                events: Some(object([(
                    "events",
                    object(
                        ["usage_released", "usage_reservation_expired"]
                            .map(|event| (event, object([("enabled", Value::Bool(true))]))),
                    ),
                )])),
                ..Default::default()
            },
            root,
            Credentials {
                url: Some("https://example.invalid".into()),
                key: Some("parity-key".into()),
                ..Default::default()
            },
            Seams {
                transport: Box::new(move |outgoing| {
                    captured
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push((outgoing.idempotency_key.clone(), outgoing.body.clone()));
                    Attempt::Answered(200)
                }),
                clock: Box::new(|| "2026-10-12T00:00:00Z".into()),
                ..Default::default()
            },
        ));
    }

    let result = (|| {
        let Outcome::Value(steps) = calls::run_sequence(args, false)? else {
            return Err(BadRequest("expected usage call results".into()));
        };
        flush()?;
        for line in lines {
            usage::notify(line);
            flush()?;
        }
        let sent = requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(key, body)| delivered(key, body))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Outcome::Value(object([
            ("steps", steps),
            ("sent", Value::List(sent)),
        ])))
    })();
    notify::uninstall();
    result
}

fn delivered(key: &str, body: &[u8]) -> Result<Value, BadRequest> {
    let body = value::loads_bytes(body).map_err(|error| BadRequest(format!("{error:?}")))?;
    let metadata = body.get("metadata").unwrap_or(&Value::None);
    let event = metadata.get("event_type").unwrap_or(&Value::None);
    let repository = metadata.get("repository").unwrap_or(&Value::None);
    let prefix = format!("wc-{}-{}-", text(event)?, text(repository)?);
    // Test repositories are short enough for the wire key to carry the full identity.
    let ident = key
        .strip_prefix(&prefix)
        .ok_or_else(|| BadRequest(format!("usage notification key lost its identity: {key}")))?;
    Ok(object([
        ("event_type", event.clone()),
        ("repository", repository.clone()),
        ("ident", Value::Str(ident.into())),
        ("title", body.get("title").cloned().unwrap_or(Value::None)),
        (
            "message",
            body.get("message").cloned().unwrap_or(Value::None),
        ),
    ]))
}
