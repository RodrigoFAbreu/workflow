//! Port of `controller/settings.py`: the user settings file.
//!
//! [`TABLE`] is the closed list of settings. [`load`] reads and checks the file, [`fill`] adds what
//! it lacks under its lock, [`clean`] removes unknown keys, [`resolve`] gives the effective values
//! and [`apply_process_defaults`] hands the process-wide ones to their modules.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use workflow_core::errors::WorkflowError;
use workflow_core::git::Timeout;
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::{path_text, py_join};
use workflow_core::pyfmt::{decode_utf8_strict, is_space, py_repr_list};
use workflow_core::temp::py_abspath;

use crate::errors::{ControllerError, ErrorKind};
use crate::routing::{self, RoutingConfig, UnknownKeys};
use crate::runtime::{self, Raised};
use crate::value::{
    dict_from_pairs, dumps, dumps_with, duplicate_keys, loads_with_pairs_hook, DumpOptions,
    HookError, LoadsError, Value,
};
use crate::{forge, gitrepo, harness, notify, release_txn, workflow_contract};

type Result<T, E = Raised> = std::result::Result<T, E>;

pub const SCHEMA_VERSION: i64 = 1;

/// The environment variable that names the settings file.
pub const ENV_SETTINGS: &str = "WORKFLOW_CONTROLLER_SETTINGS";

/// The settings file under `$XDG_CONFIG_HOME` or `~/.config`.
pub const RELATIVE_PATH: &str = "workflow-controller/settings.json";

pub const TYPE_INT: &str = "int";
/// An integer, or `null`.
pub const TYPE_OPTIONAL_INT: &str = "optional-int";
/// Only JSON `true`/`false`.
pub const TYPE_BOOL: &str = "bool";
/// A string of `minimum` to `maximum` characters, or `null`.
pub const TYPE_OPTIONAL_STRING: &str = "optional-string";
/// The `notifications.events` mapping.
pub const TYPE_NOTIFICATIONS: &str = "notifications";
/// The routing section.
pub const TYPE_ROUTING: &str = "routing";
/// `harness.models`: registered harness name to a list of model strings.
pub const TYPE_HARNESS_MODELS: &str = "harness-models";
/// A string among the row's `choices`.
pub const TYPE_CHOICE: &str = "choice";

pub const ROUTING_KEY: &str = "routing";
/// The values of `review.mode`, default first.
pub const REVIEW_MODES: &[&str] = &["auto", "cross-model", "single-provider", "manual"];
pub const NOTIFICATIONS_EVENTS_KEY: &str = "notifications.events";
pub const NOTIFICATIONS_URL_KEY: &str = "notifications.url";
pub const HARNESS_MODELS_KEY: &str = "harness.models";
pub const REVIEWER_BRIEF_KEY: &str = "reviewer.brief";

/// Where an effective value came from.
pub const SOURCE_CLI: &str = "cli";
pub const SOURCE_FILE: &str = "file";
pub const SOURCE_DEFAULT: &str = "default";

const SCHEMA_KEY: &str = "schema_version";
const DEFAULTS_WRITTEN: &str = "_defaults_written";
const TABLE_GENERATION_KEY: &str = "_table_generation";

/// A row's default.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefaultValue {
    Null,
    Bool(bool),
    Int(i64),
    Text(&'static str),
    /// A mapping with these keys, each an empty mapping.
    Object(&'static [&'static str]),
}

/// One row of [`TABLE`]. `key` is `section.name`, or `routing`. `minimum` and `maximum` bound an
/// integer or a string's length, both inclusive. `generation` is the release generation that last
/// set `default`.
#[derive(Clone, Copy, Debug)]
pub struct Setting {
    pub key: &'static str,
    pub kind: &'static str,
    pub default: DefaultValue,
    pub minimum: Option<i64>,
    pub maximum: Option<i64>,
    pub cli_flag: Option<&'static str>,
    pub generation: i64,
    pub choices: &'static [&'static str],
}

const fn row(
    key: &'static str,
    kind: &'static str,
    default: DefaultValue,
    bounds: Option<(i64, i64)>,
    cli_flag: Option<&'static str>,
    generation: i64,
) -> Setting {
    let (minimum, maximum) = match bounds {
        Some((low, high)) => (Some(low), Some(high)),
        None => (None, None),
    };
    Setting {
        key,
        kind,
        default,
        minimum,
        maximum,
        cli_flag,
        generation,
        choices: &[],
    }
}

const fn int(
    key: &'static str,
    default: i64,
    low: i64,
    high: i64,
    cli_flag: Option<&'static str>,
    generation: i64,
) -> Setting {
    let bounds = Some((low, high));
    row(
        key,
        TYPE_INT,
        DefaultValue::Int(default),
        bounds,
        cli_flag,
        generation,
    )
}

const fn optional_int(
    key: &'static str,
    low: i64,
    high: i64,
    cli_flag: Option<&'static str>,
    generation: i64,
) -> Setting {
    let bounds = Some((low, high));
    row(
        key,
        TYPE_OPTIONAL_INT,
        DefaultValue::Null,
        bounds,
        cli_flag,
        generation,
    )
}

const fn boolean(key: &'static str, generation: i64) -> Setting {
    row(
        key,
        TYPE_BOOL,
        DefaultValue::Bool(true),
        None,
        None,
        generation,
    )
}

const fn string(key: &'static str, low: i64, high: i64, generation: i64) -> Setting {
    let bounds = Some((low, high));
    row(
        key,
        TYPE_OPTIONAL_STRING,
        DefaultValue::Null,
        bounds,
        None,
        generation,
    )
}

/// The closed table, in Python's order.
///
/// A release never moves a default outside the bounds any earlier generation gave the key and
/// never changes a key's type. Changing a default raises that row's `generation`; adding or
/// retiring a key, a routing role or a route field raises [`TABLE_GENERATION`].
pub const TABLE: &[Setting] = &[
    int(
        "worker.drain_detach_seconds",
        10800,
        60,
        604800,
        Some("resume --drain-timeout"),
        1,
    ),
    optional_int("worker.timeout_seconds", 60, 172800, Some("--timeout"), 1),
    int("run.max_steps", 20, 1, 1000, Some("run --max-steps"), 1),
    int("follow.heartbeat_seconds", 30, 1, 3600, None, 1),
    int(
        "follow.replay_events",
        20,
        0,
        10000,
        Some("follow --from-start"),
        1,
    ),
    int("timeouts.git_seconds", 600, 30, 7200, None, 1),
    int("timeouts.release_command_seconds", 1800, 60, 21600, None, 1),
    int("timeouts.workflow_query_seconds", 120, 10, 3600, None, 1),
    int("forge.pr_list_limit", 200, 50, 1000, None, 1),
    boolean("merge.auto", 2),
    int("merge.wait_seconds", 3600, 0, 86400, None, 2),
    int("merge.poll_seconds", 30, 10, 600, None, 2),
    boolean("usage.enabled", 4),
    int("usage.pause_at_percent", 85, 1, 100, None, 4),
    int("usage.weekly_pause_at_percent", 95, 1, 100, None, 4),
    int("usage.codex_pause_at_percent", 85, 1, 100, None, 4),
    int("usage.codex_weekly_pause_at_percent", 95, 1, 100, None, 4),
    int("usage.resume_grace_seconds", 180, 0, 3600, None, 4),
    int("usage.max_wait_seconds", 21600, 0, 604800, None, 4),
    int("usage.reservation_seconds", 7200, 60, 86400, None, 4),
    int("usage.default_job_percent", 8, 0, 100, None, 4),
    int("usage.default_job_weekly_percent", 1, 0, 100, None, 4),
    int("usage.codex_default_job_percent", 8, 0, 100, None, 4),
    int("usage.codex_default_job_weekly_percent", 1, 0, 100, None, 4),
    optional_int("usage.run_cap_percent", 1, 100, Some("--usage-cap"), 4),
    optional_int("usage.repository_cap_percent", 1, 100, None, 4),
    optional_int(
        "usage.codex_run_cap_percent",
        1,
        100,
        Some("usage --usage-codex-cap"),
        4,
    ),
    optional_int("usage.codex_repository_cap_percent", 1, 100, None, 4),
    boolean("notifications.enabled", 5),
    string(NOTIFICATIONS_URL_KEY, 1, 2048, 5),
    string("notifications.api_key_file", 1, 1024, 5),
    int("notifications.timeout_seconds", 5, 1, 60, None, 5),
    int("notifications.attempts", 3, 1, 10, None, 5),
    int("notifications.retry_seconds", 2, 1, 60, None, 5),
    row(
        NOTIFICATIONS_EVENTS_KEY,
        TYPE_NOTIFICATIONS,
        DefaultValue::Object(&["kinds", "events"]),
        None,
        None,
        5,
    ),
    string("reviewer.harness", 1, 64, 6),
    string("reviewer.model", 1, 128, 6),
    string("reviewer.effort", 1, 32, 6),
    int("reviewer.timeout_seconds", 3600, 60, 86400, None, 6),
    string("reviewer.binary", 1, 1024, 6),
    int(
        "review.round_cap",
        4,
        1,
        100,
        Some("run/step --review-round-cap"),
        7,
    ),
    Setting {
        choices: REVIEW_MODES,
        ..row(
            "review.mode",
            TYPE_CHOICE,
            DefaultValue::Text("auto"),
            None,
            Some("run/step --review-mode"),
            8,
        )
    },
    string("reviewer.same_provider_model", 1, 128, 8),
    string("reviewer.same_provider_effort", 1, 32, 8),
    optional_int(
        "review.local_round_cap",
        1,
        100,
        Some("run/step --review-local-round-cap"),
        12,
    ),
    optional_int(
        "review.external_round_cap",
        1,
        100,
        Some("run/step --review-external-round-cap"),
        12,
    ),
    boolean("functional.automated", 13),
    int("functional.timeout_seconds", 3600, 60, 86400, None, 13),
    string(REVIEWER_BRIEF_KEY, 0, 2000, 14),
    row(
        HARNESS_MODELS_KEY,
        TYPE_HARNESS_MODELS,
        DefaultValue::Object(&[]),
        None,
        None,
        16,
    ),
    boolean("functional.host_rerun", 18),
    row(
        ROUTING_KEY,
        TYPE_ROUTING,
        DefaultValue::Object(&["default", "roles"]),
        None,
        Some("--routing-config, --model, --effort, --role-model, --role-effort, --role-harness"),
        1,
    ),
];

/// The highest generation of [`TABLE`], raised as well by a release that adds or retires a key or
/// a routing role. It only ever increases.
pub const TABLE_GENERATION: i64 = 18;

/// The row of `key`.
pub fn setting(key: &str) -> Option<&'static Setting> {
    TABLE.iter().find(|row| row.key == key)
}

fn is_section(name: &str) -> bool {
    TABLE.iter().any(|row| {
        row.key
            .split_once('.')
            .is_some_and(|(section, _)| section == name)
    })
}

/// A fresh copy of the row's default.
pub fn default_value(setting: &Setting) -> Value {
    match setting.default {
        DefaultValue::Null => Value::None,
        DefaultValue::Bool(flag) => Value::Bool(flag),
        DefaultValue::Int(number) => Value::int(number),
        DefaultValue::Text(text) => Value::Str(text.to_owned()),
        DefaultValue::Object(keys) => Value::Dict(
            keys.iter()
                .map(|key| ((*key).to_owned(), Value::Dict(Vec::new())))
                .collect(),
        ),
    }
}

// ---------------------------------------------------------------------------
// Location.
// ---------------------------------------------------------------------------

fn absolute(path: &Path) -> Result<PathBuf> {
    let expanded = runtime::expanduser(path)?;
    py_abspath(&expanded)
        .map_err(|e| Raised::from(workflow_core::pyfmt::os::oserror(&e, None, None)))
}

/// The settings file's path: the first set of `--settings`, `$WORKFLOW_CONTROLLER_SETTINGS`,
/// `$XDG_CONFIG_HOME/...` and `~/.config/...`. An empty variable is unset. `env` replaces the
/// process environment for the two variables (`~` always uses the real one), `home` the home
/// directory of the last row.
pub fn resolve_path(
    cli_path: Option<&Path>,
    env: Option<&BTreeMap<OsString, OsString>>,
    home: Option<&Path>,
) -> Result<PathBuf> {
    let get = |name: &str| {
        match env {
            Some(env) => env.get(OsStr::new(name)).cloned(),
            None => std::env::var_os(name),
        }
        .filter(|value| !value.is_empty())
    };
    if let Some(path) = cli_path {
        return absolute(path);
    }
    if let Some(named) = get(ENV_SETTINGS) {
        return absolute(Path::new(&named));
    }
    if let Some(xdg) = get("XDG_CONFIG_HOME") {
        return Ok(py_join(
            &absolute(Path::new(&xdg))?,
            Path::new(RELATIVE_PATH),
        ));
    }
    let home = match home {
        Some(home) => home.to_path_buf(),
        None => runtime::home()?,
    };
    Ok(py_join(
        &py_join(&home, Path::new(".config")),
        Path::new(RELATIVE_PATH),
    ))
}

// ---------------------------------------------------------------------------
// Paths inside the file.
// ---------------------------------------------------------------------------

fn segments(key: &str) -> Vec<&str> {
    key.split('.').collect()
}

fn lookup<'a, S: AsRef<str>>(data: &'a Value, path: &[S]) -> Option<&'a Value> {
    path.iter()
        .try_fold(data, |node, segment| node.get(segment.as_ref()))
}

fn entry_mut<'a>(items: &'a mut Vec<(String, Value)>, key: &str, absent: Value) -> &'a mut Value {
    let at = match items.iter().position(|(name, _)| name == key) {
        Some(at) => at,
        None => {
            items.push((key.to_owned(), absent));
            items.len() - 1
        }
    };
    &mut items[at].1
}

/// `node[path] = value`, making the mappings on the way. A checked file has no other container
/// there.
fn store(node: &mut Value, path: &[&str], value: Value) {
    let (Value::Dict(items), Some((first, rest))) = (node, path.split_first()) else {
        return;
    };
    let slot = entry_mut(items, first, Value::Dict(Vec::new()));
    if rest.is_empty() {
        *slot = value;
    } else {
        store(slot, rest, value);
    }
}

fn drop_path(node: &mut Value, path: &[String]) {
    let (Value::Dict(items), Some((first, rest))) = (node, path.split_first()) else {
        return;
    };
    if rest.is_empty() {
        items.retain(|(name, _)| name != first);
    } else if let Some((_, child)) = items.iter_mut().find(|(name, _)| name == first) {
        drop_path(child, rest);
    }
}

/// A dotted path that was left out, with the key segments it names.
type Unknown = (String, Vec<String>);

fn owned(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| (*part).to_owned()).collect()
}

/// `dict.fromkeys(items)`.
fn first_of_each<'a>(items: impl IntoIterator<Item = &'a String>) -> Vec<&'a String> {
    let mut seen = BTreeSet::new();
    items
        .into_iter()
        .filter(|item| seen.insert(item.as_str()))
        .collect()
}

/// Every reading of each ignored routing path that is present in `section` and whose last
/// segment is unknown at its own level (a role name may hold a dot).
fn routing_unknown(section: &Value, ignored: &[String]) -> Vec<Unknown> {
    let mut roles = routing::ROLES.to_vec();
    roles.sort_unstable();
    let mut found = Vec::new();
    for dotted in first_of_each(ignored) {
        let rest = dotted.strip_prefix("routing.").unwrap_or(dotted);
        let mut readings: Vec<Vec<&str>> = Vec::new();
        if !routing::SECTION_KEYS.contains(&rest) {
            readings.push(vec![rest]);
        }
        if let Some(field) = rest.strip_prefix("default.") {
            if !routing::FIELDS.contains(&field) {
                readings.push(vec!["default", field]);
            }
        }
        if let Some(tail) = rest.strip_prefix("roles.") {
            if !routing::ROLES.contains(&tail) {
                readings.push(vec!["roles", tail]);
            }
            for role in &roles {
                let field = tail.strip_prefix(role).and_then(|t| t.strip_prefix('.'));
                if let Some(field) = field {
                    if !routing::FIELDS.contains(&field) && field != routing::FALLBACK_KEY {
                        readings.push(vec!["roles", role, field]);
                    }
                }
            }
        }
        for reading in readings {
            if lookup(section, &reading).is_some() {
                let mut path = vec![ROUTING_KEY.to_owned()];
                path.extend(owned(&reading));
                found.push((dotted.clone(), path));
            }
        }
    }
    found
}

/// The key path in `node` that the dotted `tokens` name, joining tokens when a key holds a dot.
fn dotted_segments(node: &Value, tokens: &[&str]) -> Option<Vec<String>> {
    if tokens.is_empty() {
        return Some(Vec::new());
    }
    for count in 1..=tokens.len() {
        let key = tokens[..count].join(".");
        if let Some(child) = node.get(&key) {
            if let Some(mut rest) = dotted_segments(child, &tokens[count..]) {
                rest.insert(0, key);
                return Some(rest);
            }
        }
    }
    None
}

fn events_unknown(value: &Value, ignored: &[String]) -> Vec<Unknown> {
    let mut found = Vec::new();
    for dotted in first_of_each(ignored) {
        if let Some(rest) = dotted_segments(value, &segments(dotted)) {
            let mut path = owned(&segments(NOTIFICATIONS_EVENTS_KEY));
            path.extend(rest);
            found.push((format!("{NOTIFICATIONS_EVENTS_KEY}.{dotted}"), path));
        }
    }
    found
}

fn same(left: &Value, right: &Value) -> Result<bool> {
    Ok(dumps_with(left, &DumpOptions::SORTED)? == dumps_with(right, &DumpOptions::SORTED)?)
}

// ---------------------------------------------------------------------------
// Parsing and checking.
// ---------------------------------------------------------------------------

fn text(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn texts<S: AsRef<str>>(values: &[S]) -> Value {
    Value::List(values.iter().map(|v| text(v.as_ref())).collect())
}

fn refuse(path: &Path, key: &str, problem: &str, more: Vec<(&str, Value)>) -> Raised {
    let shown = path_text(path);
    let mut evidence = vec![
        ("path".to_owned(), text(shown.as_str())),
        ("key".to_owned(), text(key)),
    ];
    evidence.extend(runtime::evidence(more));
    ControllerError::new(
        ErrorKind::SettingsError,
        format!("the settings file {shown} cannot be used: {problem}"),
    )
    .with_evidence(evidence)
    .into()
}

fn parse(raw: &[u8], path: &Path) -> Result<Value> {
    let decoded = decode_utf8_strict(raw)
        .map_err(|e| refuse(path, "", &format!("it is not UTF-8 ({e})"), vec![]))?;
    let read = loads_with_pairs_hook(&decoded, |pairs| {
        let duplicates = duplicate_keys(&pairs);
        if let Some(first) = duplicates.first() {
            return Err(refuse(
                path,
                first,
                &format!("duplicate key(s) {}", py_repr_list(&duplicates)),
                vec![("duplicate_keys", texts(&duplicates))],
            ));
        }
        Ok(dict_from_pairs(pairs))
    });
    let data = read.map_err(|error| match error {
        HookError::Hook(refusal) => refusal,
        // Python lets this one through: it is no `JSONDecodeError`.
        HookError::Loads(LoadsError::Value(message)) => {
            WorkflowError::builtin("ValueError", message).into()
        }
        // `OutOfDomain`: Python reads it, this port does not, so it must refuse.
        HookError::Loads(error) => refuse(path, "", &format!("it is not JSON ({error})"), vec![]),
    })?;
    if !matches!(data, Value::Dict(_)) {
        return Err(refuse(
            path,
            "",
            "its top level must be a JSON object",
            vec![],
        ));
    }
    Ok(data)
}

/// `type(value) is int and value >= 1`.
fn is_positive_int(value: &Value) -> bool {
    matches!(value, Value::Int(n) if n != "0" && !n.starts_with('-'))
}

/// Whether a positive integer, of any size, is greater than `than`.
fn exceeds(digits: &str, than: i64) -> bool {
    digits.parse::<i64>().map_or(true, |n| n > than)
}

fn check_setting(path: &Path, setting: &Setting, value: &Value) -> Result<()> {
    let key = setting.key;
    if setting.kind == TYPE_OPTIONAL_INT && *value == Value::None {
        return Ok(());
    }
    if setting.kind == TYPE_OPTIONAL_STRING {
        return check_string(path, setting, value);
    }
    if setting.kind == TYPE_CHOICE {
        if matches!(value, Value::Str(s) if setting.choices.contains(&s.as_str())) {
            return Ok(());
        }
        let problem = format!(
            "{key} must be one of {}, got {}",
            setting.choices.join(", "),
            dumps(value)?
        );
        let more = vec![
            ("value", value.clone()),
            ("choices", texts(setting.choices)),
        ];
        return Err(refuse(path, key, &problem, more));
    }
    if setting.kind == TYPE_BOOL {
        if matches!(value, Value::Bool(_)) {
            return Ok(());
        }
        let problem = format!("{key} must be true or false, got {}", dumps(value)?);
        return Err(refuse(path, key, &problem, vec![("value", value.clone())]));
    }
    let (low, high) = (setting.minimum.unwrap_or(0), setting.maximum.unwrap_or(0));
    let within =
        matches!(value, Value::Int(n) if n.parse::<i64>().is_ok_and(|n| low <= n && n <= high));
    if within {
        return Ok(());
    }
    let null = if setting.kind == TYPE_OPTIONAL_INT {
        ", or null"
    } else {
        ""
    };
    let problem = format!(
        "{key} must be an integer from {low} to {high}{null}, got {}",
        dumps(value)?
    );
    Err(refuse(path, key, &problem, bounded(value, low, high)))
}

fn bounded(value: &Value, low: i64, high: i64) -> Vec<(&'static str, Value)> {
    vec![
        ("value", value.clone()),
        ("minimum", Value::int(low)),
        ("maximum", Value::int(high)),
    ]
}

/// `re.fullmatch(r"https?://[^\s/?#]+\S*", value)`.
fn is_http_url(value: &str) -> bool {
    let rest = value
        .strip_prefix("http://")
        .or_else(|| value.strip_prefix("https://"));
    rest.is_some_and(|rest| {
        rest.chars().next().is_some_and(|c| !"/?#".contains(c)) && !rest.chars().any(is_space)
    })
}

fn check_string(path: &Path, setting: &Setting, value: &Value) -> Result<()> {
    if *value == Value::None {
        return Ok(());
    }
    let key = setting.key;
    let (low, high) = (setting.minimum.unwrap_or(0), setting.maximum.unwrap_or(0));
    let held = match value {
        Value::Str(s) if (low..=high).contains(&(s.chars().count() as i64)) => s,
        _ => {
            let problem = format!(
                "{key} must be a string of {low} to {high} characters, or null, got {}",
                dumps(value)?
            );
            return Err(refuse(path, key, &problem, bounded(value, low, high)));
        }
    };
    let control = |c: char| matches!(c, '\0'..='\u{8}' | '\u{b}'..='\u{1f}' | '\u{7f}'..='\u{9f}');
    if key == REVIEWER_BRIEF_KEY && held.chars().any(control) {
        let problem = format!(
            "{key} must not contain a control character other than newline and tab, got {}",
            dumps(value)?
        );
        return Err(refuse(path, key, &problem, vec![("value", value.clone())]));
    }
    if key == NOTIFICATIONS_URL_KEY && !is_http_url(held) {
        let problem = format!("{key} must be an http or https URL, got {}", dumps(value)?);
        return Err(refuse(path, key, &problem, vec![("value", value.clone())]));
    }
    Ok(())
}

fn check_events(path: &Path, value: &Value) -> Result<(Value, Vec<String>)> {
    notify::validate_events_mapping(value).map_err(|error| {
        let key = format!("{NOTIFICATIONS_EVENTS_KEY}.{}", error.path);
        let reason = vec![("reason", text(error.reason.as_str()))];
        refuse(path, key.trim_end_matches('.'), &error.to_string(), reason)
    })
}

/// The clean `harness.models` mapping and the harness names left out because no adapter has
/// them.
fn check_harness_models(path: &Path, value: &Value) -> Result<(Value, Vec<String>)> {
    let key = HARNESS_MODELS_KEY;
    let Value::Dict(items) = value else {
        let problem = format!(
            "{key} must be an object of lists of model strings, got {}",
            dumps(value)?
        );
        return Err(refuse(path, key, &problem, vec![]));
    };
    let mut items: Vec<&(String, Value)> = items.iter().collect();
    items.sort_by(|a, b| a.0.cmp(&b.0));
    let (mut clean, mut ignored) = (Vec::new(), Vec::new());
    for (name, models) in items {
        let at = format!("{key}.{name}");
        let Value::List(list) = models else {
            let problem = format!(
                "{at} must be a list of model strings, got {}",
                dumps(models)?
            );
            return Err(refuse(path, &at, &problem, vec![]));
        };
        for model in list {
            if let Err(error) = routing::check_value(model) {
                let problem = format!("{at} holds an unusable model: {error}");
                return Err(refuse(path, &at, &problem, vec![]));
            }
        }
        if harness::ADAPTERS.iter().any(|adapter| adapter.name == name) {
            clean.push((name.clone(), models.clone()));
        } else {
            ignored.push(name.clone());
        }
    }
    Ok((Value::Dict(clean), ignored))
}

fn check_routing(path: &Path, value: &Value) -> Result<(RoutingConfig, Vec<String>)> {
    let shown = path_text(path);
    routing::validate_routing_mapping(value, &shown, "routing.", false, UnknownKeys::Ignore)
        .map_err(|error| {
            let prefix = format!("the routing config {shown} cannot be used: ");
            let problem = error
                .message
                .strip_prefix(&prefix)
                .unwrap_or(&error.message);
            let key = match error.evidence.iter().find(|(name, _)| name == "key") {
                Some((_, Value::Str(key))) => key.as_str(),
                _ => ROUTING_KEY,
            };
            let evidence = Value::Dict(error.evidence.clone());
            refuse(path, key, problem, vec![("routing_evidence", evidence)])
        })
}

struct Checked {
    values: Vec<(String, Value)>,
    routing_config: Option<RoutingConfig>,
    unknown: Vec<Unknown>,
    table_generation: Option<String>,
}

fn sorted_items(items: &[(String, Value)]) -> Vec<&(String, Value)> {
    let mut items: Vec<&(String, Value)> = items.iter().collect();
    items.sort_by(|a, b| a.0.cmp(&b.0));
    items
}

/// Check a parsed file: the known settings present, the routing config, the unknown keys and the
/// stored `_table_generation`.
fn validate(data: &Value, path: &Path) -> Result<Checked> {
    let Value::Dict(items) = data else {
        return Err(refuse(
            path,
            "",
            "its top level must be a JSON object",
            vec![],
        ));
    };
    if let Some(schema) = data.get(SCHEMA_KEY) {
        if !matches!(schema, Value::Int(n) if *n == SCHEMA_VERSION.to_string()) {
            let problem = format!(
                "schema_version must be {SCHEMA_VERSION}, got {}",
                dumps(schema)?
            );
            return Err(refuse(path, SCHEMA_KEY, &problem, vec![]));
        }
    }
    let table_generation = match data.get(TABLE_GENERATION_KEY) {
        None => None,
        Some(value @ Value::Int(n)) if is_positive_int(value) => Some(n.clone()),
        Some(other) => {
            let problem = format!(
                "_table_generation must be a positive integer, got {}",
                dumps(other)?
            );
            return Err(refuse(path, TABLE_GENERATION_KEY, &problem, vec![]));
        }
    };

    let mut unknown: Vec<Unknown> = Vec::new();
    for (key, value) in sorted_items(items) {
        if [
            SCHEMA_KEY,
            DEFAULTS_WRITTEN,
            TABLE_GENERATION_KEY,
            ROUTING_KEY,
        ]
        .contains(&key.as_str())
        {
            continue;
        }
        if !is_section(key) {
            unknown.push((key.clone(), vec![key.clone()]));
            continue;
        }
        let Value::Dict(section) = value else {
            let problem = format!("{key} must be an object, got {}", dumps(value)?);
            return Err(refuse(path, key, &problem, vec![]));
        };
        for (name, _) in sorted_items(section) {
            let dotted = format!("{key}.{name}");
            if setting(&dotted).is_none() {
                unknown.push((dotted, vec![key.clone(), name.clone()]));
            }
        }
    }

    let mut values = Vec::new();
    let mut routing_config = None;
    for row in TABLE {
        let Some(value) = lookup(data, &segments(row.key)) else {
            continue;
        };
        let value = if row.kind == TYPE_ROUTING {
            let (config, ignored) = check_routing(path, value)?;
            unknown.extend(routing_unknown(value, &ignored));
            let mapping = routing_mapping(&config);
            routing_config = Some(config);
            mapping
        } else if row.kind == TYPE_NOTIFICATIONS {
            let (clean, ignored) = check_events(path, value)?;
            unknown.extend(events_unknown(value, &ignored));
            clean
        } else if row.kind == TYPE_HARNESS_MODELS {
            let (clean, ignored) = check_harness_models(path, value)?;
            for name in ignored {
                let mut at = owned(&segments(HARNESS_MODELS_KEY));
                at.push(name.clone());
                unknown.push((format!("{HARNESS_MODELS_KEY}.{name}"), at));
            }
            clean
        } else {
            check_setting(path, row, value)?;
            value.clone()
        };
        values.push((row.key.to_owned(), value));
    }

    if let Some(written) = data.get(DEFAULTS_WRITTEN) {
        let Value::Dict(entries) = written else {
            let problem = format!(
                "_defaults_written must be an object, got {}",
                dumps(written)?
            );
            return Err(refuse(path, DEFAULTS_WRITTEN, &problem, vec![]));
        };
        for (key, entry) in sorted_items(entries) {
            let at = format!("{DEFAULTS_WRITTEN}.{key}");
            let well_formed = matches!(entry, Value::Dict(fields) if fields.len() == 2)
                && entry.get("value").is_some()
                && entry.get("generation").is_some_and(is_positive_int);
            if !well_formed {
                let problem = format!(
                    "{at} must be {{\"value\": ..., \"generation\": <positive integer>}}, got {}",
                    dumps(entry)?
                );
                return Err(refuse(path, &at, &problem, vec![]));
            }
            if lookup(data, &segments(key)).is_none() {
                let problem =
                    format!("{at} records a default for {key}, which the file does not hold");
                return Err(refuse(path, &at, &problem, vec![]));
            }
        }
    }
    Ok(Checked {
        values,
        routing_config,
        unknown,
        table_generation,
    })
}

fn pairs(value: &Value) -> &[(String, Value)] {
    match value {
        Value::Dict(items) => items,
        _ => &[],
    }
}

/// A routing config as the `{"default": ..., "roles": ...}` mapping it was read from, without
/// what was ignored.
pub fn routing_mapping(config: &RoutingConfig) -> Value {
    let mut roles: BTreeMap<String, Value> = pairs(&config.roles).iter().cloned().collect();
    for (role, chain) in pairs(&config.chains) {
        let entry = roles
            .entry(role.clone())
            .or_insert_with(|| Value::Dict(Vec::new()));
        store(entry, &[routing::FALLBACK_KEY], chain.clone());
    }
    Value::Dict(vec![
        ("default".to_owned(), config.default.clone()),
        ("roles".to_owned(), Value::Dict(roles.into_iter().collect())),
    ])
}

// ---------------------------------------------------------------------------
// The loaded file.
// ---------------------------------------------------------------------------

/// A checked settings file as read, or as just written.
#[derive(Clone, Debug)]
pub struct SettingsFile {
    pub path: PathBuf,
    pub exists: bool,
    /// Of the file's bytes; `None` when there is no file.
    pub sha256: Option<String>,
    /// The known settings present, in [`TABLE`]'s order.
    pub values: Vec<(String, Value)>,
    pub routing_config: Option<RoutingConfig>,
    /// The dotted unknown keys.
    pub unknown: Vec<String>,
    /// The digits of the stored `_table_generation`.
    pub table_generation: Option<String>,
}

impl SettingsFile {
    pub fn value(&self, key: &str) -> Option<&Value> {
        found(&self.values, key)
    }
}

fn found<'a>(values: &'a [(String, Value)], key: &str) -> Option<&'a Value> {
    values.iter().find(|(name, _)| name == key).map(|(_, v)| v)
}

struct Read {
    loaded: SettingsFile,
    data: Value,
}

fn settings_file(path: &Path, raw: Option<&[u8]>) -> Result<Read> {
    let data = match raw {
        Some(raw) => parse(raw, path)?,
        None => Value::Dict(Vec::new()),
    };
    let checked = validate(&data, path)?;
    let dotted = first_of_each(checked.unknown.iter().map(|(dotted, _)| dotted));
    let loaded = SettingsFile {
        path: path.to_path_buf(),
        exists: raw.is_some(),
        sha256: raw.map(sha256_hex),
        values: checked.values,
        routing_config: checked.routing_config,
        unknown: dotted.into_iter().cloned().collect(),
        table_generation: checked.table_generation,
    };
    Ok(Read { loaded, data })
}

fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    runtime::read_settings_bytes(path).map_err(|error| {
        if !error.is_a("OSError") {
            return error;
        }
        let shown = error.to_string();
        let problem = format!("it cannot be read ({shown})");
        refuse(path, "", &problem, vec![("os_error", text(shown))])
    })
}

/// The `(path, dotted key)` pairs already warned about in this process.
static WARNED: Mutex<BTreeSet<(String, String)>> = Mutex::new(BTreeSet::new());

fn warn(text: &str) {
    // A closed stderr is not a configuration failure.
    let line = format!("workflow-controller: warning: {text}\n");
    let _ = crate::console::Stderr.write_all(line.as_bytes());
}

/// The text of the warning about the unknown keys of `loaded` that this process has not yet
/// reported, and marks them reported.
pub fn unknown_warning(loaded: &SettingsFile) -> Option<String> {
    let shown = path_text(&loaded.path);
    let fresh: Vec<&str> = {
        let mut warned = WARNED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loaded
            .unknown
            .iter()
            .filter(|key| warned.insert((shown.clone(), (*key).clone())))
            .map(String::as_str)
            .collect()
    };
    if fresh.is_empty() {
        return None;
    }
    let why = match &loaded.table_generation {
        Some(stored) if exceeds(stored, TABLE_GENERATION) => format!(
            "the file was last filled by a newer Controller release (table generation {stored}, \
             this release's is {TABLE_GENERATION}), whose keys these probably are"
        ),
        _ => "`workflow-controller settings clean` removes them".to_owned(),
    };
    Some(format!(
        "the settings file {shown} has unknown key(s) {}; they are ignored ({why})",
        fresh.join(", ")
    ))
}

/// Print [`unknown_warning`] on standard error.
pub fn warn_unknown(loaded: &SettingsFile) {
    if let Some(line) = unknown_warning(loaded) {
        warn(&line);
    }
}

/// The loaded form of no file at `path`. Reads nothing.
pub fn empty(path: &Path) -> Result<SettingsFile> {
    Ok(settings_file(path, None)?.loaded)
}

/// Read and check the settings file without writing. A missing file loads as empty.
pub fn load(path: &Path) -> Result<SettingsFile> {
    let raw = read(path)?;
    let loaded = settings_file(path, raw.as_deref())?.loaded;
    warn_unknown(&loaded);
    Ok(loaded)
}

/// `data` with every missing setting added at its default and every untouched value moved
/// forward to a newer default.
fn filled(data: &Value) -> Result<Value> {
    let mut new = data.clone();
    let Value::Dict(top) = &mut new else {
        return Ok(new);
    };
    entry_mut(top, SCHEMA_KEY, Value::int(SCHEMA_VERSION));
    entry_mut(top, DEFAULTS_WRITTEN, Value::Dict(Vec::new()));
    for row in TABLE {
        let path = segments(row.key);
        let default = default_value(row);
        let moves = match lookup(&new, &path) {
            None => true,
            Some(value) => {
                let recorded = new.get(DEFAULTS_WRITTEN).and_then(|w| w.get(row.key));
                match recorded {
                    Some(recorded) if row.kind != TYPE_ROUTING => {
                        let was = recorded.get("value").unwrap_or(&Value::None);
                        let older = matches!(recorded.get("generation"),
                            Some(Value::Int(n)) if !exceeds(n, row.generation - 1));
                        same(value, was)? && !same(value, &default)? && older
                    }
                    _ => false,
                }
            }
        };
        if moves {
            let record = Value::Dict(vec![
                ("value".to_owned(), default.clone()),
                ("generation".to_owned(), Value::int(row.generation)),
            ]);
            store(&mut new, &path, default);
            if let Value::Dict(top) = &mut new {
                let written = entry_mut(top, DEFAULTS_WRITTEN, Value::Dict(Vec::new()));
                // The record's key is the dotted one, not a path.
                store(written, &[row.key], record);
            }
        }
    }
    let stored = match new.get(TABLE_GENERATION_KEY) {
        Some(Value::Int(n)) if exceeds(n, TABLE_GENERATION) => n.clone(),
        _ => TABLE_GENERATION.to_string(),
    };
    store(&mut new, &[TABLE_GENERATION_KEY], Value::Int(stored));
    Ok(new)
}

/// Write `new` when it differs from `data`, then return it checked. The caller holds the lock.
fn rewrite(path: &Path, raw: Option<&[u8]>, data: &Value, new: &Value) -> Result<SettingsFile> {
    let canonical = runtime::canonical_json(new)?;
    if raw.is_some() && canonical == runtime::canonical_json(data)? {
        return Ok(settings_file(path, raw)?.loaded);
    }
    runtime::write_settings_atomically(path, new)?;
    Ok(settings_file(path, Some(&canonical))?.loaded)
}

fn fill_locked(path: &Path) -> Result<SettingsFile> {
    let _lock = runtime::settings_lock(path)?;
    let raw = read(path)?;
    let data = settings_file(path, raw.as_deref())?.data;
    rewrite(path, raw.as_deref(), &data, &filled(&data)?)
}

/// Fill the settings file under its lock and write only when something changed.
///
/// An invalid file is refused and not rewritten. When the fill cannot write, one warning says so
/// and the file is loaded without writing.
pub fn fill(path: &Path) -> Result<SettingsFile> {
    match fill_locked(path) {
        Ok(loaded) => {
            warn_unknown(&loaded);
            Ok(loaded)
        }
        Err(error) if cannot_write(&error) => {
            warn(&format!(
                "could not fill the settings file {} ({error}); using its current values, \
                 and the built-in defaults for missing keys",
                path_text(path)
            ));
            load(path)
        }
        Err(error) => Err(error),
    }
}

/// `except (OSError, RuntimeContainmentError)`.
fn cannot_write(error: &Raised) -> bool {
    match error {
        Raised::Refusal(refusal) => refusal.kind.is_a(ErrorKind::RuntimeContainmentError),
        Raised::Exception(_) => error.is_a("OSError"),
    }
}

/// `settings clean`: under the lock, fill the file, then remove every unknown key and its record.
/// Returns the file and the dotted keys removed. Refuses a file last filled by a newer release.
pub fn clean(path: &Path) -> Result<(SettingsFile, Vec<String>)> {
    let _lock = runtime::settings_lock(path)?;
    let raw = read(path)?;
    let Read { loaded, data } = settings_file(path, raw.as_deref())?;
    if let Some(stored) = &loaded.table_generation {
        if exceeds(stored, TABLE_GENERATION) {
            let problem = format!(
                "it was last filled by a newer Controller release (table generation {stored}, this \
                 release's is {TABLE_GENERATION}), so this release cannot tell that release's keys \
                 from retired ones; run `workflow-controller settings clean` from the newest \
                 installed release"
            );
            let more = vec![
                ("file_generation", Value::Int(stored.clone())),
                ("table_generation", Value::int(TABLE_GENERATION)),
            ];
            return Err(refuse(path, TABLE_GENERATION_KEY, &problem, more));
        }
    }
    let mut new = filled(&data)?;
    let unknown = validate(&new, path)?.unknown;
    for (_, at) in &unknown {
        drop_path(&mut new, at);
        if let Value::Dict(top) = &mut new {
            if let Value::Dict(written) = entry_mut(top, DEFAULTS_WRITTEN, Value::Dict(Vec::new()))
            {
                // By segments: a top-level key named `worker.timeout_seconds` is not the known
                // setting's record.
                written.retain(|(key, _)| {
                    let key = segments(key);
                    key.len() < at.len() || !at.iter().zip(&key).all(|(a, b)| a == b)
                });
            }
        }
    }
    let file = rewrite(path, raw.as_deref(), &data, &new)?;
    let removed = first_of_each(unknown.iter().map(|(dotted, _)| dotted));
    Ok((file, removed.into_iter().cloned().collect()))
}

// ---------------------------------------------------------------------------
// Effective values.
// ---------------------------------------------------------------------------

/// Every setting's effective value and its source: a flag of the command line, else the file, else
/// the built-in default.
#[derive(Clone, Debug)]
pub struct EffectiveSettings {
    pub path: PathBuf,
    pub sha256: Option<String>,
    pub values: Vec<(String, Value)>,
    pub sources: Vec<(String, &'static str)>,
    /// The routing in force: `--routing-config`'s file, else the file's section, else `None`.
    pub routing_config: Option<RoutingConfig>,
}

impl EffectiveSettings {
    pub fn get(&self, key: &str) -> Option<&Value> {
        found(&self.values, key)
    }

    pub fn source(&self, key: &str) -> Option<&'static str> {
        self.sources
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, source)| *source)
    }
}

/// The effective settings of a loaded file and the command line's values (`cli`: key and value,
/// `Value::None` meaning not given; they are not checked here).
pub fn resolve(
    loaded: &SettingsFile,
    cli: &[(String, Value)],
    cli_routing: Option<&RoutingConfig>,
) -> EffectiveSettings {
    let mut values = Vec::new();
    let mut sources = Vec::new();
    for row in TABLE.iter().filter(|row| row.kind != TYPE_ROUTING) {
        let given = found(cli, row.key).filter(|v| **v != Value::None);
        let (value, source) = match (given, loaded.value(row.key)) {
            (Some(value), _) => (value.clone(), SOURCE_CLI),
            (None, Some(value)) => (value.clone(), SOURCE_FILE),
            (None, None) => (default_value(row), SOURCE_DEFAULT),
        };
        values.push((row.key.to_owned(), value));
        sources.push((row.key.to_owned(), source));
    }
    let (config, source) = match (cli_routing, &loaded.routing_config) {
        (Some(config), _) => (Some(config.clone()), SOURCE_CLI),
        (None, Some(config)) => (Some(config.clone()), SOURCE_FILE),
        (None, None) => (None, SOURCE_DEFAULT),
    };
    let routing = match &config {
        Some(config) => routing_mapping(config),
        None => Value::Dict(vec![
            ("default".to_owned(), Value::Dict(Vec::new())),
            ("roles".to_owned(), Value::Dict(Vec::new())),
        ]),
    };
    values.push((ROUTING_KEY.to_owned(), routing));
    sources.push((ROUTING_KEY.to_owned(), source));
    EffectiveSettings {
        path: loaded.path.clone(),
        sha256: loaded.sha256.clone(),
        values,
        sources,
        routing_config: config,
    }
}

// ---------------------------------------------------------------------------
// The process-wide values.
// ---------------------------------------------------------------------------

/// The settings with no options path: each is a process-wide value of one module, and this
/// section is its only writer.
pub const PROCESS_DEFAULTS: &[&str] = &[
    "timeouts.git_seconds",
    "timeouts.release_command_seconds",
    "timeouts.workflow_query_seconds",
    "forge.pr_list_limit",
];

fn timeout(value: Option<&Value>) -> Option<Timeout> {
    match value {
        Some(Value::Int(n)) => n.parse().ok().map(Timeout::Int),
        Some(Value::Float(x)) => Some(Timeout::Float(*x)),
        _ => None,
    }
}

/// A key left out is the module's built-in value.
fn set_process_values(values: &[(String, Value)]) {
    gitrepo::set_process_timeout_seconds(timeout(found(values, PROCESS_DEFAULTS[0])));
    release_txn::set_process_command_timeout_seconds(timeout(found(values, PROCESS_DEFAULTS[1])));
    workflow_contract::set_process_query_timeout_seconds(timeout(found(
        values,
        PROCESS_DEFAULTS[2],
    )));
    forge::set_process_pr_list_limit(match found(values, PROCESS_DEFAULTS[3]) {
        Some(Value::Int(n)) => n.parse().ok(),
        _ => None,
    });
}

/// Set the process-wide values from `effective`. The command line calls this once, after the
/// settings are resolved and before any thread starts.
pub fn apply_process_defaults(effective: &EffectiveSettings) {
    set_process_values(&effective.values);
}

fn timeout_value(timeout: Timeout) -> Value {
    match timeout {
        Timeout::Int(n) => Value::Int(n.to_string()),
        Timeout::Float(x) => Value::Float(x),
    }
}

/// The values in force, in the order of [`PROCESS_DEFAULTS`].
pub fn process_values() -> Vec<(String, Value)> {
    let values = [
        timeout_value(gitrepo::timeout_seconds()),
        timeout_value(release_txn::command_timeout_seconds()),
        timeout_value(workflow_contract::query_timeout_seconds()),
        Value::Int(forge::pr_list_limit().to_string()),
    ];
    PROCESS_DEFAULTS
        .iter()
        .map(|key| (*key).to_owned())
        .zip(values)
        .collect()
}

/// Puts back the values that were in force when [`process_defaults`] made it.
#[must_use = "the values are restored when this is dropped"]
pub struct ProcessDefaultsGuard(Vec<(String, Value)>);

impl Drop for ProcessDefaultsGuard {
    fn drop(&mut self) {
        set_process_values(&self.0);
    }
}

/// The tests' writer of the process-wide values, until the guard is dropped.
pub fn process_defaults(values: &[(String, Value)]) -> ProcessDefaultsGuard {
    let saved = process_values();
    set_process_values(values);
    ProcessDefaultsGuard(saved)
}
