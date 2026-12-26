//! The tests of the Controller's `tests/test_settings.py` that a parity case cannot show, with the
//! same names. The cases `c14-*` compare files, bytes, modes, refusals and warnings.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use workflow_controller::errors::ErrorKind;
use workflow_controller::routing::{self, UnknownKeys};
use workflow_controller::runtime::{self, Raised};
use workflow_controller::settings::{self, DefaultValue, TABLE};
use workflow_controller::value::{loads, Value};
use workflow_controller::{forge, gitrepo, release_txn, workflow_contract};
use workflow_core::git::Timeout;
use workflow_core::temp::{SystemTempRoot, TempRoot};

struct Temp {
    dir: PathBuf,
    path: PathBuf,
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn temp() -> Temp {
    let dir = SystemTempRoot.make_dir("settings-test-").unwrap();
    let path = dir.join("cfg/settings.json");
    Temp { dir, path }
}

fn write(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn read(path: &Path) -> Value {
    loads(&fs::read_to_string(path).unwrap()).unwrap()
}

fn at<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().try_fold(value, |node, key| node.get(key))
}

/// The pinned table: key, type, default, minimum, maximum, generation.
type Row = (&'static str, &'static str, DefaultValue, i64, i64, i64);

const NONE: i64 = -1;

#[rustfmt::skip]
const TABLE_ROWS: &[Row] = &[
    ("worker.drain_detach_seconds", "int", DefaultValue::Int(10800), 60, 604800, 1),
    ("worker.timeout_seconds", "optional-int", DefaultValue::Null, 60, 172800, 1),
    ("run.max_steps", "int", DefaultValue::Int(20), 1, 1000, 1),
    ("follow.heartbeat_seconds", "int", DefaultValue::Int(30), 1, 3600, 1),
    ("follow.replay_events", "int", DefaultValue::Int(20), 0, 10000, 1),
    ("timeouts.git_seconds", "int", DefaultValue::Int(600), 30, 7200, 1),
    ("timeouts.release_command_seconds", "int", DefaultValue::Int(1800), 60, 21600, 1),
    ("timeouts.workflow_query_seconds", "int", DefaultValue::Int(120), 10, 3600, 1),
    ("forge.pr_list_limit", "int", DefaultValue::Int(200), 50, 1000, 1),
    ("merge.auto", "bool", DefaultValue::Bool(true), NONE, NONE, 2),
    ("merge.wait_seconds", "int", DefaultValue::Int(3600), 0, 86400, 2),
    ("merge.poll_seconds", "int", DefaultValue::Int(30), 10, 600, 2),
    ("usage.enabled", "bool", DefaultValue::Bool(true), NONE, NONE, 4),
    ("usage.pause_at_percent", "int", DefaultValue::Int(85), 1, 100, 4),
    ("usage.weekly_pause_at_percent", "int", DefaultValue::Int(95), 1, 100, 4),
    ("usage.codex_pause_at_percent", "int", DefaultValue::Int(85), 1, 100, 4),
    ("usage.codex_weekly_pause_at_percent", "int", DefaultValue::Int(95), 1, 100, 4),
    ("usage.resume_grace_seconds", "int", DefaultValue::Int(180), 0, 3600, 4),
    ("usage.max_wait_seconds", "int", DefaultValue::Int(21600), 0, 604800, 4),
    ("usage.reservation_seconds", "int", DefaultValue::Int(7200), 60, 86400, 4),
    ("usage.default_job_percent", "int", DefaultValue::Int(8), 0, 100, 4),
    ("usage.default_job_weekly_percent", "int", DefaultValue::Int(1), 0, 100, 4),
    ("usage.codex_default_job_percent", "int", DefaultValue::Int(8), 0, 100, 4),
    ("usage.codex_default_job_weekly_percent", "int", DefaultValue::Int(1), 0, 100, 4),
    ("usage.run_cap_percent", "optional-int", DefaultValue::Null, 1, 100, 4),
    ("usage.repository_cap_percent", "optional-int", DefaultValue::Null, 1, 100, 4),
    ("usage.codex_run_cap_percent", "optional-int", DefaultValue::Null, 1, 100, 4),
    ("usage.codex_repository_cap_percent", "optional-int", DefaultValue::Null, 1, 100, 4),
    ("notifications.enabled", "bool", DefaultValue::Bool(true), NONE, NONE, 5),
    ("notifications.url", "optional-string", DefaultValue::Null, 1, 2048, 5),
    ("notifications.api_key_file", "optional-string", DefaultValue::Null, 1, 1024, 5),
    ("notifications.timeout_seconds", "int", DefaultValue::Int(5), 1, 60, 5),
    ("notifications.attempts", "int", DefaultValue::Int(3), 1, 10, 5),
    ("notifications.retry_seconds", "int", DefaultValue::Int(2), 1, 60, 5),
    ("notifications.events", "notifications", DefaultValue::Object(&["kinds", "events"]), NONE, NONE, 5),
    ("reviewer.harness", "optional-string", DefaultValue::Null, 1, 64, 6),
    ("reviewer.model", "optional-string", DefaultValue::Null, 1, 128, 6),
    ("reviewer.effort", "optional-string", DefaultValue::Null, 1, 32, 6),
    ("reviewer.timeout_seconds", "int", DefaultValue::Int(3600), 60, 86400, 6),
    ("reviewer.binary", "optional-string", DefaultValue::Null, 1, 1024, 6),
    ("review.round_cap", "int", DefaultValue::Int(4), 1, 100, 7),
    ("review.mode", "choice", DefaultValue::Text("auto"), NONE, NONE, 8),
    ("reviewer.same_provider_model", "optional-string", DefaultValue::Null, 1, 128, 8),
    ("reviewer.same_provider_effort", "optional-string", DefaultValue::Null, 1, 32, 8),
    ("review.local_round_cap", "optional-int", DefaultValue::Null, 1, 100, 12),
    ("review.external_round_cap", "optional-int", DefaultValue::Null, 1, 100, 12),
    ("functional.automated", "bool", DefaultValue::Bool(true), NONE, NONE, 13),
    ("functional.timeout_seconds", "int", DefaultValue::Int(3600), 60, 86400, 13),
    ("reviewer.brief", "optional-string", DefaultValue::Null, 0, 2000, 14),
    ("harness.models", "harness-models", DefaultValue::Object(&[]), NONE, NONE, 16),
    ("functional.host_rerun", "bool", DefaultValue::Bool(true), NONE, NONE, 18),
    ("routing", "routing", DefaultValue::Object(&["default", "roles"]), NONE, NONE, 1),
];

#[test]
fn test_the_table_is_pinned() {
    let rows: Vec<Row> = TABLE
        .iter()
        .map(|s| {
            let bound = |b: Option<i64>| b.unwrap_or(NONE);
            (
                s.key,
                s.kind,
                s.default,
                bound(s.minimum),
                bound(s.maximum),
                s.generation,
            )
        })
        .collect();
    assert_eq!(rows, TABLE_ROWS);
    assert_eq!(settings::TABLE_GENERATION, 18);
    assert!(TABLE
        .iter()
        .all(|s| s.generation <= settings::TABLE_GENERATION));
    assert_eq!(routing::ROLES.len(), 15);
    assert_eq!(routing::FIELDS, ["model", "effort", "harness"]);
    assert_eq!(routing::SECTION_KEYS, ["default", "roles"]);
}

#[test]
fn test_every_default_fits_every_generation_of_its_key() {
    for row in TABLE {
        match row.default {
            DefaultValue::Int(n) => {
                assert!(
                    row.minimum.unwrap() <= n && n <= row.maximum.unwrap(),
                    "{}",
                    row.key
                );
            }
            DefaultValue::Text(text) => assert!(row.choices.contains(&text), "{}", row.key),
            DefaultValue::Null => assert!(["optional-int", "optional-string"].contains(&row.kind)),
            DefaultValue::Bool(_) => assert_eq!(row.kind, "bool"),
            DefaultValue::Object(_) => assert!(row.choices.is_empty()),
        }
    }
    let routing_default = settings::default_value(settings::setting("routing").unwrap());
    let checked = routing::validate_routing_mapping(
        &routing_default,
        "<table>",
        "routing.",
        false,
        UnknownKeys::Refuse,
    );
    assert!(checked.unwrap().1.is_empty());
}

#[test]
fn test_the_cli_flags_are_named() {
    let flag = |key| settings::setting(key).unwrap().cli_flag;
    assert_eq!(
        flag("worker.drain_detach_seconds"),
        Some("resume --drain-timeout")
    );
    assert_eq!(flag("worker.timeout_seconds"), Some("--timeout"));
    assert_eq!(flag("run.max_steps"), Some("run --max-steps"));
    assert_eq!(flag("follow.replay_events"), Some("follow --from-start"));
    assert_eq!(flag("timeouts.git_seconds"), None);
}

fn env(pairs: &[(&str, &str)]) -> BTreeMap<OsString, OsString> {
    pairs
        .iter()
        .map(|(k, v)| (OsString::from(k), OsString::from(v)))
        .collect()
}

#[test]
fn test_the_location_order() {
    let home = Path::new("/home/someone");
    let resolve = |cli: Option<&str>, pairs: &[(&str, &str)]| {
        settings::resolve_path(cli.map(Path::new), Some(&env(pairs)), Some(home)).unwrap()
    };
    let both = [
        ("WORKFLOW_CONTROLLER_SETTINGS", "/env/s.json"),
        ("XDG_CONFIG_HOME", "/xdg"),
    ];
    let fallback = home.join(".config/workflow-controller/settings.json");
    assert_eq!(
        resolve(Some("/cli/s.json"), &both),
        Path::new("/cli/s.json")
    );
    assert_eq!(resolve(None, &both), Path::new("/env/s.json"));
    assert_eq!(
        resolve(None, &both[1..]),
        Path::new("/xdg/workflow-controller/settings.json")
    );
    assert_eq!(resolve(None, &[]), fallback);
    let empty = [
        ("WORKFLOW_CONTROLLER_SETTINGS", ""),
        ("XDG_CONFIG_HOME", ""),
    ];
    assert_eq!(resolve(None, &empty), fallback);
}

#[test]
fn test_a_relative_path_is_made_absolute() {
    let cwd = std::env::current_dir().unwrap();
    let none = env(&[]);
    let found = settings::resolve_path(Some(Path::new("rel/s.json")), Some(&none), None).unwrap();
    assert_eq!(found, cwd.join("rel/s.json"));
    let named = env(&[("WORKFLOW_CONTROLLER_SETTINGS", "e.json")]);
    let found = settings::resolve_path(None, Some(&named), None).unwrap();
    assert_eq!(found, cwd.join("e.json"));
}

#[test]
fn test_concurrent_fills_leave_one_valid_file() {
    let temp = temp();
    let alone = temp.dir.join("alone.json");
    settings::fill(&alone).unwrap();
    thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| settings::fill(&temp.path).unwrap());
        }
    });
    assert_eq!(fs::read(&temp.path).unwrap(), fs::read(&alone).unwrap());
    let left: Vec<_> = fs::read_dir(temp.path.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .filter(|name| name.to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

/// Long enough for a thread to reach the lock.
const HOLD: Duration = Duration::from_millis(300);

/// Runs `child` while the lock is held, then writes the edited file before releasing it.
fn under_held_lock(temp: &Temp, child: fn(&Path), edit: impl FnOnce(&mut Vec<(String, Value)>)) {
    settings::fill(&temp.path).unwrap();
    thread::scope(|scope| {
        let lock = runtime::settings_lock(&temp.path).unwrap();
        let running = scope.spawn(|| child(&temp.path));
        thread::sleep(HOLD);
        assert!(!running.is_finished(), "it did not wait for the lock");
        let Value::Dict(mut data) = read(&temp.path) else {
            panic!("an object");
        };
        edit(&mut data);
        runtime::write_settings_atomically(&temp.path, &Value::Dict(data)).unwrap();
        drop(lock);
    });
}

fn entry<'a>(items: &'a mut [(String, Value)], key: &str) -> &'a mut Vec<(String, Value)> {
    match items.iter_mut().find(|(k, _)| k == key) {
        Some((_, Value::Dict(inner))) => inner,
        _ => panic!("no object {key}"),
    }
}

fn set(items: &mut [(String, Value)], key: &str, value: Value) {
    items.iter_mut().find(|(k, _)| k == key).unwrap().1 = value;
}

#[test]
fn test_the_fill_re_reads_under_the_lock() {
    let temp = temp();
    under_held_lock(
        &temp,
        |path| drop(settings::fill(path).unwrap()),
        |data| {
            set(entry(data, "run"), "max_steps", Value::int(7));
            entry(data, "follow").retain(|(k, _)| k != "replay_events");
            entry(data, "_defaults_written").retain(|(k, _)| k != "follow.replay_events");
        },
    );
    let data = read(&temp.path);
    assert_eq!(at(&data, &["run", "max_steps"]), Some(&Value::int(7)));
    assert_eq!(
        at(&data, &["follow", "replay_events"]),
        Some(&Value::int(20))
    );
}

#[test]
fn test_clean_re_reads_under_the_lock() {
    let temp = temp();
    under_held_lock(
        &temp,
        |path| drop(settings::clean(path).unwrap()),
        |data| {
            set(entry(data, "run"), "max_steps", Value::int(7));
            data.push(("late".into(), Value::int(1)));
        },
    );
    let data = read(&temp.path);
    assert_eq!(at(&data, &["run", "max_steps"]), Some(&Value::int(7)));
    assert_eq!(data.get("late"), None);
}

#[test]
fn test_clean_racing_a_fill_keeps_both_changes() {
    let temp = temp();
    let alone = temp.dir.join("alone.json");
    settings::fill(&alone).unwrap();
    write(&temp.path, r#"{"bogus": 1}"#);
    thread::scope(|scope| {
        let lock = runtime::settings_lock(&temp.path).unwrap();
        scope.spawn(|| settings::fill(&temp.path).unwrap());
        scope.spawn(|| settings::clean(&temp.path).unwrap());
        thread::sleep(HOLD);
        drop(lock);
    });
    assert_eq!(fs::read(&temp.path).unwrap(), fs::read(&alone).unwrap());
}

/// D-006: Python reads a lone-surrogate escape; this port refuses the file and leaves it alone.
#[test]
fn a_lone_surrogate_is_refused_and_the_file_is_left_alone() {
    let temp = temp();
    let content = "{\"later\": \"\\ud800\"}";
    write(&temp.path, content);
    for action in [settings::load, settings::fill] {
        let Err(Raised::Refusal(refusal)) = action(&temp.path) else {
            panic!("a refusal");
        };
        assert_eq!(refusal.kind, ErrorKind::SettingsError);
    }
    assert_eq!(fs::read_to_string(&temp.path).unwrap(), content);
}

/// The only test of this file that writes the process-wide values.
#[test]
fn test_process_defaults_restores_what_was_there() {
    let value = |key: &str, n| vec![(key.to_owned(), Value::int(n))];
    let outer = settings::process_defaults(&value("timeouts.git_seconds", 31));
    let inner = settings::process_defaults(&value("timeouts.git_seconds", 32));
    assert_eq!(gitrepo::timeout_seconds(), Timeout::Int(32));
    drop(inner);
    assert_eq!(gitrepo::timeout_seconds(), Timeout::Int(31));
    drop(outer);
    assert_eq!(gitrepo::timeout_seconds(), gitrepo::DEFAULT_TIMEOUT_SECONDS);

    let temp = temp();
    write(
        &temp.path,
        r#"{"timeouts": {"git_seconds": 61, "release_command_seconds": 62,
            "workflow_query_seconds": 63}, "forge": {"pr_list_limit": 64}}"#,
    );
    let restore = settings::process_defaults(&[]);
    let loaded = settings::load(&temp.path).unwrap();
    settings::apply_process_defaults(&settings::resolve(&loaded, &[], None));
    assert_eq!(gitrepo::timeout_seconds(), Timeout::Int(61));
    assert_eq!(release_txn::command_timeout_seconds(), Timeout::Int(62));
    assert_eq!(workflow_contract::query_timeout_seconds(), Timeout::Int(63));
    assert_eq!(forge::pr_list_limit(), 64);
    drop(restore);
}
