//! What a Codex reviewer wrote about its run: a usage limit, its sub-agents and their figures.

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::conv::refuse_nul_path;
use workflow_core::pyfmt::os::{oserror, py_join, py_path_sort_key};

use crate::pynum::Num;
use crate::runtime::{evidence, raw_text, relative_to};
use crate::usage::{self, read_line, rollout_paths, Line};
use crate::value::{dumps, Value};

/// The values of `codex_error_info` that mean a limit, in both spellings.
pub const LIMIT_ERRORS: [&str; 4] = [
    "usage_limit_exceeded",
    "rate_limit_exceeded",
    "usageLimitExceeded",
    "rateLimitExceeded",
];

pub fn is_limit_error(info: &Value) -> bool {
    match info {
        Value::Str(text) => LIMIT_ERRORS.contains(&text.as_str()),
        Value::Dict(items) => {
            let too_many = Some(&Value::int(429));
            items
                .iter()
                .any(|(key, _)| LIMIT_ERRORS.contains(&key.as_str()))
                || ["http_connection_failed", "httpConnectionFailed"]
                    .iter()
                    .filter_map(|key| info.get(key))
                    .any(|failed| {
                        failed.get("http_status_code") == too_many
                            || failed.get("httpStatusCode") == too_many
                    })
        }
        _ => false,
    }
}

/// What the rollouts of a job say, across every file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RolloutScan {
    /// A limit in the telemetry counts too; it never says why a run failed.
    pub limit: bool,
    pub limit_detail: Option<String>,
    /// Codex's own record of an error states a limit.
    pub limit_error: bool,
    /// `rollout` and `total_tokens` of each session of a sub-agent.
    pub subagents: Vec<Value>,
    /// `subagent` and the last `usage` of every file, for the usage record.
    pub rollouts: Vec<Value>,
}

/// Reads every rollout below `sessions`, line by line. A line that is no JSON is left out.
pub fn scan_rollouts(codex_home: &Path) -> Result<RolloutScan, WorkflowError> {
    let mut scan = RolloutScan::default();
    let root = py_join(codex_home, Path::new("sessions"));
    refuse_nul_path(&root, Some("scandir"))?;
    let mut files: Vec<PathBuf> = Vec::new();
    rollout_paths(&root, 3, &mut files);
    files.sort_by_cached_key(|path| py_path_sort_key(path));
    for path in files {
        let Ok(file) = File::open(&path) else {
            continue;
        };
        scan_rollout(file, &relative_to(&path, &root).unwrap_or(path), &mut scan)?;
    }
    Ok(scan)
}

fn scan_rollout(file: File, name: &Path, scan: &mut RolloutScan) -> Result<(), WorkflowError> {
    let mut file = BufReader::new(file);
    let (mut subagent, mut tokens, mut last_usage) = (false, Value::None, Value::None);
    let mut raw = Vec::new();
    loop {
        raw.clear();
        let read = file.read_until(b'\n', &mut raw);
        if read.map_err(|e| oserror(&e, None, None))? == 0 {
            break;
        }
        let (Line::Json(event) | Line::Repaired(event)) = read_line(&raw) else {
            continue;
        };
        let Some(payload @ Value::Dict(_)) = event.get("payload") else {
            continue;
        };
        let is =
            |value: Option<&Value>, text: &str| matches!(value, Some(Value::Str(s)) if s == text);
        let kind = payload.get("type");
        if is(event.get("type"), "session_meta") {
            let spawn = payload
                .get("source")
                .and_then(|source| source.get("subagent"));
            let thread = spawn.and_then(|spawn| spawn.get("thread_spawn"));
            subagent = thread.is_some_and(Value::truthy);
        } else if is(kind, "token_count") {
            let used = payload
                .get("info")
                .and_then(|info| info.get("total_token_usage"));
            if let Some(used @ Value::Dict(_)) = used {
                last_usage = used.clone();
                if let Some(total @ (Value::Int(_) | Value::Bool(_))) = used.get("total_tokens") {
                    tokens = total.clone();
                }
            }
            if let Some(limits @ Value::Dict(_)) = payload.get("rate_limits") {
                let reached = limits
                    .get("rate_limit_reached_type")
                    .unwrap_or(&Value::None);
                let full = ["primary", "secondary"]
                    .iter()
                    .any(|window| limits.get(window).is_some_and(is_full));
                if full || !matches!(reached, Value::None) {
                    scan.limit = true;
                    let reached = reached.py_repr()?;
                    scan.limit_detail = Some(format!("rate_limit_reached_type={reached}"));
                }
            }
        } else if is(kind, "task_complete") {
            let info = payload.get("error").and_then(|e| e.get("codex_error_info"));
            if let Some(info) = info.filter(|info| is_limit_error(info)) {
                scan.limit = true;
                scan.limit_error = true;
                scan.limit_detail = Some(dumps(info)?);
            }
        }
    }
    let facts = |items| Value::Dict(evidence(items));
    scan.rollouts.push(facts(vec![
        ("subagent", Value::Bool(subagent)),
        ("usage", last_usage),
    ]));
    if subagent {
        scan.subagents.push(facts(vec![
            ("rollout", Value::Str(raw_text(name))),
            ("total_tokens", tokens),
        ]));
    }
    Ok(())
}

/// Whether a window is used up.
fn is_full(window: &Value) -> bool {
    let used = window.get("used_percent").and_then(Num::from_value);
    let order = used.and_then(|used| used.compare(&Num::from(100)));
    order.is_some_and(|order| order.is_ge())
}

/// The usage readings that a Codex reviewer left in its home.
pub fn codex_end_readings(codex_home: &Path) -> Result<Vec<Value>, WorkflowError> {
    usage::read_codex_home(codex_home, usage::CODEX_FILES_SCANNED)
}
