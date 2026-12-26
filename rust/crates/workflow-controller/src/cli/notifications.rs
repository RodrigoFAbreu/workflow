//! The command `notifications`: the effective table, or one test event. It never shows the API key.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use workflow_core::pyfmt::os::{oserror, read_text};
use workflow_core::temp::{gettempdir, make_dir_in};

use super::settings::{credentials, notifier_config};
use super::{Failure, Invocation, Result, EXIT_OK};
use crate::notify::{self, Credentials, Notifier, NotifierConfig, Occurrence, Resolved, Seams};
use crate::runtime::evidence;
use crate::value::{loads, DumpOptions, Value};

/// An event type of the kind `info`, so that a test follows what the user set for those.
const TEST_EVENT: &str = "milestone_started";

/// The exit codes of `--test` when the event did not arrive.
const EXIT_REJECTED: u8 = 1;
const EXIT_INERT: u8 = 2;
const EXIT_FAILED: u8 = 3;

fn text(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn optional(value: Option<&String>) -> Value {
    value.map_or(Value::None, text)
}

fn list(items: &[String]) -> Value {
    Value::List(items.iter().map(text).collect())
}

fn url(credentials: &Credentials) -> Value {
    let url = credentials.url.as_deref();
    url.map_or(Value::None, |url| text(notify::redact_url(url)))
}

impl Invocation<'_> {
    pub(super) fn notifications(&mut self) -> Result<u8> {
        let config = self.settings.as_ref().map(notifier_config);
        let config = config.unwrap_or_default();
        let credentials = credentials(&config)?;
        if self.args.flag("test") {
            return self.notifications_test(config, credentials);
        }
        let table = notify::effective_table(config.events.as_ref(), config.enabled);
        let inert = if !config.enabled || credentials.disabled {
            Some("disabled")
        } else if credentials.configured() {
            None
        } else {
            Some("not_configured")
        };
        if self.args.flag("json") {
            let answer = evidence(vec![
                ("enabled", Value::Bool(config.enabled)),
                ("inert", inert.map_or(Value::None, text)),
                ("url", url(&credentials)),
                ("url_source", optional(credentials.url_source.as_ref())),
                ("key_found", Value::Bool(credentials.key.is_some())),
                ("key_source", optional(credentials.key_source.as_ref())),
                ("kill_switch", optional(credentials.disabled_path.as_ref())),
                ("looked_in", list(&credentials.tried)),
                ("warnings", list(&credentials.warnings)),
                ("events", Value::List(table.iter().map(row).collect())),
            ]);
            self.out
                .json(&Value::Dict(answer), &DumpOptions::INDENT2_SORTED)?;
            return Ok(EXIT_OK);
        }
        let mut lines = vec![format!("notifications.enabled: {}", config.enabled)];
        if let Some(switch) = &credentials.disabled_path {
            lines.push(format!(
                "kill switch: {switch} exists -- notifications are off"
            ));
        }
        lines.push(match (&credentials.url, &credentials.url_source) {
            (Some(url), Some(source)) => format!("url: {} ({source})", notify::redact_url(url)),
            _ => "url: not found".to_owned(),
        });
        lines.push(match &credentials.key_source {
            Some(source) => format!("api key: found ({source})"),
            None => "api key: not found".to_owned(),
        });
        if inert == Some("not_configured") {
            lines.push(format!("looked in: {}", credentials.tried.join(", ")));
        }
        lines.extend(credentials.warnings.iter().map(|w| format!("warning: {w}")));
        lines.extend(table.iter().map(table_line));
        self.out.line(&lines.join("\n"));
        Ok(EXIT_OK)
    }

    fn notifications_test(
        &mut self,
        config: NotifierConfig,
        credentials: Credentials,
    ) -> Result<u8> {
        let (outcome, detail) = self.send_test(&config, &credentials)?;
        let status = match outcome {
            notify::SENT | notify::DUPLICATE => EXIT_OK,
            notify::DISABLED | notify::NOT_CONFIGURED => EXIT_INERT,
            notify::FAILED => EXIT_FAILED,
            _ => EXIT_REJECTED,
        };
        if self.args.flag("json") {
            let answer = evidence(vec![
                ("outcome", text(outcome)),
                ("detail", text(detail)),
                ("exit_code", Value::int(status.into())),
                ("url", url(&credentials)),
                ("url_source", optional(credentials.url_source.as_ref())),
                ("key_source", optional(credentials.key_source.as_ref())),
            ]);
            self.out.json(&Value::Dict(answer), &DumpOptions::SORTED)?;
        } else if detail.is_empty() {
            self.out.line(&format!("notifications --test: {outcome}"));
        } else {
            self.out
                .line(&format!("notifications --test: {outcome} ({detail})"));
        }
        Ok(status)
    }

    /// Sends the event, or says why nothing is sent: the outcome and a word on it.
    fn send_test(
        &self,
        config: &NotifierConfig,
        credentials: &Credentials,
    ) -> Result<(&'static str, String)> {
        let scratch = Scratch::new()?;
        let notifier = Notifier::new(
            config.clone(),
            &scratch.0,
            credentials.clone(),
            Seams::default(),
        );
        if let Some(reason) = notifier.inert_reason() {
            let detail = match &credentials.disabled_path {
                Some(switch) => format!("disabled: {switch}"),
                None if !config.enabled => "notifications.enabled is false".to_owned(),
                None => format!(
                    "no SignalHub URL or API key; looked in: {}",
                    credentials.tried.join(", ")
                ),
            };
            return Ok((reason, detail));
        }
        if !notify::resolve(TEST_EVENT, config.events.as_ref())?.enabled {
            let detail = format!("the {TEST_EVENT} event type is disabled by notifications.events");
            return Ok((notify::DISABLED, detail));
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = Value::Int(now.unwrap_or_default().as_nanos().to_string());
        let process = Value::int(std::process::id().into());
        let ident = notify::identity(&[&text("notifications-test"), &now, &process])?;
        let metadata = evidence(vec![("test", Value::Bool(true))]);
        let what = Occurrence {
            repository: "notifications-test",
            ident: &ident,
            title: "workflow-controller notifications --test",
            message: Some("A test event from `workflow-controller notifications --test`."),
            metadata: &metadata,
            ..Occurrence::default()
        };
        let event = notify::build_event(TEST_EVENT, &what, config.events.as_ref())?;
        notifier.emit(event, None, false);
        let drained = notifier.flush(None, false, self.interrupts);
        self.interrupts.check()?;
        if !drained {
            let detail = "the server did not answer within the flush bound";
            return Ok((notify::FAILED, detail.to_owned()));
        }
        let counts = notifier.counts();
        let outcomes = [
            notify::SENT,
            notify::DUPLICATE,
            notify::CONFLICT,
            notify::REJECTED,
            notify::FAILED,
        ];
        let seen = |outcome: &&str| counts.iter().any(|(name, n)| name == outcome && *n > 0);
        let outcome = outcomes.into_iter().find(seen).unwrap_or(notify::FAILED);
        Ok((outcome, last_detail(&scratch.0)))
    }
}

fn row(row: &Resolved) -> Value {
    let sources = evidence(vec![
        ("enabled", text(row.sources.enabled)),
        ("category", text(row.sources.category)),
        ("severity", text(row.sources.severity)),
    ]);
    Value::Dict(evidence(vec![
        ("event_type", text(&row.event_type)),
        ("kind", text(row.kind)),
        ("enabled", Value::Bool(row.enabled)),
        ("category", text(&row.category)),
        ("severity", text(&row.severity)),
        ("sources", Value::Dict(sources)),
    ]))
}

fn table_line(row: &Resolved) -> String {
    let on = if row.enabled { "on " } else { "off" };
    let sources = &row.sources;
    format!(
        "{:<27} {:<8} {on} {:<16} {:<8} (enabled: {}, category: {}, severity: {})",
        row.event_type,
        row.kind,
        row.category,
        row.severity,
        sources.enabled,
        sources.category,
        sources.severity
    )
}

/// What the outcome log says of the one event.
fn last_detail(folder: &Path) -> String {
    let log = read_text(&folder.join(notify::NOTIFICATIONS_LOG)).unwrap_or_default();
    let line = log.lines().last().and_then(|line| loads(line).ok());
    match line.as_ref().and_then(|line| line.get("detail")) {
        Some(Value::Str(detail)) => detail.clone(),
        _ => String::new(),
    }
}

/// A folder of the test's own, which goes with it.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self, Failure> {
        let made = gettempdir().and_then(|root| make_dir_in(&root, "wc-notify-test-"));
        let folder = made.map_err(|error| oserror(&error, None, None))?;
        Ok(Scratch(folder))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
