//! The settings of an invocation, and the command `settings`.

use std::path::Path;

use workflow_core::pyfmt::os::path_text;

use super::{Args, Invocation, Result, EXIT_OK};
use crate::console::Stderr;
use crate::errors::ControllerError;
use crate::notify::{self, Credentials, Notifier, NotifierConfig, Seams};
use crate::review_rounds::{effective_caps, DEFAULT_REVIEW_ROUND_CAP};
use crate::routing::{load_routing_config_file, RoutingConfig};
use crate::runtime::evidence;
use crate::settings::{self, EffectiveSettings, SOURCE_CLI};
use crate::value::{dumps_with, DumpOptions, Value};

/// The settings that an option overrides, with the option.
const OVERRIDES: [(&str, &str); 9] = [
    ("worker.timeout_seconds", "timeout"),
    ("run.max_steps", "max_steps"),
    ("worker.drain_detach_seconds", "drain_timeout"),
    ("usage.run_cap_percent", "usage_cap"),
    ("review.round_cap", "review_round_cap"),
    ("review.local_round_cap", "review_local_round_cap"),
    ("review.external_round_cap", "review_external_round_cap"),
    ("review.mode", "review_mode"),
    ("usage.codex_run_cap_percent", "usage_codex_cap"),
];

fn text(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

/// Settings from the command line, `Value::None` where the option was not given.
pub(super) type Overrides = Vec<(String, Value)>;

pub(super) fn overrides(
    args: &Args,
) -> Result<(Overrides, Option<RoutingConfig>), ControllerError> {
    let routing = match args.path("routing_config") {
        Some(file) => {
            let shown = match file.to_str() {
                Some(shown) => shown.to_owned(),
                None => path_text(&file),
            };
            Some(load_routing_config_file(&file, &shown)?)
        }
        None => None,
    };
    let values = OVERRIDES.map(|(key, option)| (key.to_owned(), args.value(option)));
    Ok((values.to_vec(), routing))
}

/// The sender's part of the settings.
pub(super) fn notifier_config(settings: &EffectiveSettings) -> NotifierConfig {
    let value = |name: &str| settings.get(&format!("notifications.{name}"));
    let words = |name| match value(name) {
        Some(Value::Str(words)) => Some(words.clone()),
        _ => None,
    };
    let defaults = NotifierConfig::default();
    // The settings are checked: each number is in the range of its row.
    let number = |name, default| match value(name) {
        Some(Value::Int(digits)) => digits.parse().unwrap_or(default),
        _ => default,
    };
    NotifierConfig {
        enabled: matches!(value("enabled"), Some(Value::Bool(true))),
        url: words("url"),
        api_key_file: words("api_key_file"),
        timeout_seconds: number("timeout_seconds", defaults.timeout_seconds),
        attempts: number("attempts", defaults.attempts),
        retry_seconds: number("retry_seconds", defaults.retry_seconds),
        events: value("events").cloned(),
    }
}

pub(super) fn credentials(
    config: &NotifierConfig,
) -> Result<Credentials, workflow_core::errors::WorkflowError> {
    notify::find_credentials(
        None,
        config.url.as_deref(),
        config.api_key_file.as_deref(),
        None,
    )
}

/// A review round cap in force and where it comes from.
pub(super) struct CapInForce {
    which: &'static str,
    pub(super) cap: i64,
    pub(super) origin: &'static str,
}

/// Each cap is that of its own setting or option, else the deprecated one when that was given, else
/// the built-in one.
pub(super) fn round_caps_in_force(settings: &EffectiveSettings) -> [CapInForce; 2] {
    let number = |key: &str| match settings.get(key) {
        Some(Value::Int(digits)) => digits.parse::<i64>().ok(),
        _ => None,
    };
    let deprecated = number("review.round_cap").unwrap_or(DEFAULT_REVIEW_ROUND_CAP);
    let is_given = settings.source("review.round_cap") == Some(SOURCE_CLI)
        || deprecated != DEFAULT_REVIEW_ROUND_CAP;
    let local = number("review.local_round_cap");
    let external = number("review.external_round_cap");
    let caps = effective_caps(local, external, deprecated, is_given);
    let origin = |own: Option<i64>| match own {
        Some(_) => "its own setting or option",
        None if is_given => "deprecated review.round_cap",
        None => "built-in",
    };
    [
        CapInForce {
            which: "local",
            cap: caps.local,
            origin: origin(local),
        },
        CapInForce {
            which: "external",
            cap: caps.external,
            origin: origin(external),
        },
    ]
}

impl Invocation<'_> {
    /// The settings in force. Every command but `settings` resolves them before its own work.
    pub(super) fn effective(&self) -> &EffectiveSettings {
        let settings = self.settings.as_ref();
        settings.expect("the settings are resolved before the command starts")
    }

    /// `_apply_settings`: resolves the settings once, before any thread starts, and gives the
    /// process its values. A command that `writes` completes the file first. With a runtime root
    /// the notifier starts there.
    pub(super) fn apply_settings(&mut self, writes: bool, root: Option<&Path>) -> Result<()> {
        let (values, routing) = overrides(self.args)?;
        let path = settings::resolve_path(self.args.path("settings").as_deref(), None, None)?;
        let loaded = if writes {
            settings::fill(&path)?
        } else {
            settings::load(&path)?
        };
        let effective = settings::resolve(&loaded, &values, routing.as_ref());
        settings::apply_process_defaults(&effective);
        if let Some(root) = root {
            install_notifier(&effective, root, true);
        }
        self.settings = Some(effective);
        Ok(())
    }

    /// The notifier for a command that resolves its runtime root itself. Without `warn` it says
    /// nothing about credentials that are missing.
    pub(super) fn install_notifier(&self, runtime_root: &Path, warn: bool) {
        install_notifier(self.effective(), runtime_root, warn);
    }

    /// `cmd_settings`: it touches the settings file only.
    pub(super) fn settings_command(&mut self) -> Result<u8> {
        let path = settings::resolve_path(self.args.path("settings").as_deref(), None, None)?;
        let shown = path_text(&path);
        let json = self.args.flag("json");
        match self.args.text("settings_action") {
            Some("path") if json => {
                let answer = Value::Dict(evidence(vec![("path", text(shown))]));
                self.out.json(&answer, &DumpOptions::DEFAULT)?;
            }
            Some("path") => self.out.line(&shown),
            Some("clean") => {
                let (_, removed) = settings::clean(&path)?;
                if json {
                    let removed = Value::List(removed.into_iter().map(Value::Str).collect());
                    let answer = evidence(vec![("path", text(shown)), ("removed", removed)]);
                    self.out.json(&Value::Dict(answer), &DumpOptions::SORTED)?;
                } else if removed.is_empty() {
                    self.out.line(&format!("nothing to remove from {shown}"));
                } else {
                    let removed = removed.join(", ");
                    self.out.line(&format!("removed from {shown}: {removed}"));
                }
            }
            _ => self.show_settings(&path, &shown, json)?,
        }
        Ok(EXIT_OK)
    }

    fn show_settings(&mut self, path: &Path, shown: &str, json: bool) -> Result<()> {
        let (values, routing) = overrides(self.args)?;
        let loaded = settings::load(path)?;
        let effective = settings::resolve(&loaded, &values, routing.as_ref());
        let caps = round_caps_in_force(&effective);
        if json {
            let caps = caps.map(|cap| {
                let entry = evidence(vec![
                    ("cap", Value::int(cap.cap)),
                    ("origin", text(cap.origin)),
                ]);
                (cap.which, Value::Dict(entry))
            });
            let sources = effective.sources.iter();
            let sources = sources.map(|(key, source)| (key.clone(), text(*source)));
            let answer = evidence(vec![
                ("path", text(shown)),
                ("exists", Value::Bool(loaded.exists)),
                ("sha256", loaded.sha256.map_or(Value::None, Value::Str)),
                ("values", Value::Dict(effective.values.clone())),
                ("sources", Value::Dict(sources.collect())),
                ("round_caps_in_force", Value::Dict(evidence(caps.into()))),
            ]);
            self.out
                .json(&Value::Dict(answer), &DumpOptions::INDENT2_SORTED)?;
            return Ok(());
        }
        let missing = if loaded.exists {
            ""
        } else {
            " (not created yet)"
        };
        let mut lines = vec![format!("settings file: {shown}{missing}")];
        for (key, value) in &effective.values {
            let value = dumps_with(value, &DumpOptions::SORTED)?;
            let source = effective.source(key).unwrap_or_default();
            let note = if key == "review.round_cap" {
                " (deprecated: use the local and external caps)"
            } else {
                ""
            };
            lines.push(format!("{key} = {value} ({source}){note}"));
            if key == "review.external_round_cap" {
                lines.extend(caps.iter().map(|cap| {
                    let CapInForce { which, cap, origin } = cap;
                    format!("review.{which}_round_cap in force = {cap} ({origin})")
                }));
            }
        }
        self.out.line(&lines.join("\n"));
        Ok(())
    }
}

/// Makes the notifier of the process. A command never fails over it.
fn install_notifier(settings: &EffectiveSettings, runtime_root: &Path, warn: bool) {
    let config = notifier_config(settings);
    match credentials(&config) {
        Ok(found) => {
            let notifier = Notifier::new(config, runtime_root, found, Seams::default());
            let notifier = notify::install(notifier);
            if warn {
                notify::warn_once(&notifier, &mut Stderr);
            }
        }
        Err(_) => notify::uninstall(),
    }
}
