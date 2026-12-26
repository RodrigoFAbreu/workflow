//! What stays of a review job: the verdicts that it obtained, and the sessions of Codex, which a
//! later admission still reads.

use std::cmp::Ordering;
use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::{
    py_exists, py_is_dir, py_join, py_path_sort_key, read_bytes, read_text, str_units,
};
use workflow_core::pyfmt::{int_of_digits, is_digit, py_strip};

use super::outcome::LaunchResult;
use super::verdict::{preamble, STATUSES};
use super::{JobLayout, Result, CODEX_CREDENTIALS};
use crate::pynum::Num;
use crate::runtime::{self, evidence, scandir};
use crate::usage;
use crate::value::Value;

/// The folder of the review jobs below the runtime root.
const REVIEWS: &str = "reviews";

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn optional(value: Option<&str>) -> Value {
    value.map_or(Value::None, string)
}

/// The entry of a verdict in the job's record.
fn entry(attempt: Value, digest: String, status: Option<&str>, end: &str, path: Value) -> Value {
    Value::Dict(evidence(vec![
        ("attempt", attempt),
        ("sha256", string(digest)),
        ("status", optional(status)),
        ("disposition", string(end)),
        ("path", path),
    ]))
}

/// Writes a verdict to `reviews/JOB-verdict-NUMBER.md`, with the first free number from `attempt` on,
/// and returns its entry. The entry of one that cannot be written names no file.
pub fn retain_verdict(
    runtime_root: &Path,
    job_id: &str,
    attempt: usize,
    text: &str,
    status: Option<&str>,
    disposition: &str,
) -> Result<Value> {
    let mut number = attempt;
    let rel = loop {
        let rel = format!("{REVIEWS}/{job_id}-verdict-{number}.md");
        if !py_exists(&py_join(runtime_root, Path::new(&rel))) {
            break rel;
        }
        number += 1;
    };
    let digest = sha256_hex(text.as_bytes());
    let number = Value::int(number as i64);
    let made = |path| entry(number, digest, status, disposition, path);
    match runtime::write_bytes(runtime_root, &rel, text.as_bytes()) {
        Ok(_) => Ok(made(string(rel))),
        Err(error) if error.is_a("OSError") => {
            let mut entry = made(Value::None);
            if let Value::Dict(facts) = &mut entry {
                facts.push(("write_error".to_owned(), string(error.to_string())));
            }
            Ok(entry)
        }
        Err(error) => Err(error.into()),
    }
}

/// The first status in the header of a verdict that is one of [`STATUSES`].
fn text_status(text: &str) -> Option<&str> {
    preamble(text)
        .filter_map(|line| line.strip_prefix("Status:"))
        .map(py_strip)
        .find(|status| STATUSES.contains(status))
}

/// Adds every verdict of the job that has no entry yet, before the job's files are removed: files
/// that were written already, and the job's own verdict file.
pub fn retain_pending_verdict(
    result: &mut LaunchResult,
    runtime_root: &Path,
    job_id: &str,
) -> Result<()> {
    const INTERRUPTED: &str = "not-ingested: interrupted";
    let folder = py_join(runtime_root, Path::new(REVIEWS));
    let prefix = format!("{job_id}-verdict-");
    let names = scandir(&folder).unwrap_or_default().into_iter();
    let mut names: Vec<String> = names
        .filter_map(|(name, _)| name.into_string().ok())
        .collect();
    names.sort_unstable();
    let has = |result: &LaunchResult, name: &str, value: &str| {
        let mut entries = result.verdicts().iter();
        entries.any(|entry| matches!(entry.get(name), Some(Value::Str(s)) if s == value))
    };
    for name in names {
        let number = name.strip_prefix(&prefix);
        let Some(number) = number.and_then(|rest| rest.strip_suffix(".md")) else {
            continue;
        };
        let Ok(data) = read_bytes(&py_join(&folder, Path::new(&name))) else {
            continue;
        };
        let (rel, digest) = (format!("{REVIEWS}/{name}"), sha256_hex(&data));
        let is_number = !number.is_empty() && number.chars().all(is_digit);
        if has(result, "path", &rel) || has(result, "sha256", &digest) || !is_number {
            continue;
        }
        let number =
            int_of_digits(number).map_err(|text| WorkflowError::builtin("ValueError", text))?;
        let text = String::from_utf8_lossy(&data);
        let status = text_status(&text);
        let path = string(rel);
        result.add_verdict(entry(Value::Int(number), digest, status, INTERRUPTED, path));
    }
    let Ok(text) = read_text(&JobLayout::new(runtime_root, job_id).verdict()) else {
        return Ok(());
    };
    if py_strip(&text).is_empty() || has(result, "sha256", &sha256_hex(text.as_bytes())) {
        return Ok(());
    }
    let (attempt, status) = (result.verdicts().len() + 1, text_status(&text));
    let entry = retain_verdict(runtime_root, job_id, attempt, &text, status, INTERRUPTED)?;
    result.add_verdict(entry);
    Ok(())
}

/// The Codex homes of earlier reviews that still have their sessions.
pub fn retained_codex_homes(runtime_root: &Path) -> Vec<PathBuf> {
    let folder = py_join(runtime_root, Path::new(REVIEWS));
    let jobs = scandir(&folder).unwrap_or_default().into_iter();
    let homes = jobs.map(|(name, _)| folder.join(name).join(CODEX_CREDENTIALS.home_name));
    let mut homes: Vec<PathBuf> = homes
        .filter(|home| py_is_dir(&home.join("sessions")))
        .collect();
    homes.sort_by_cached_key(|home| py_path_sort_key(home));
    homes
}

/// Removes each review job that is over and has only sessions left, once all of its usage windows
/// were reset before `now`. Returns the ids of the removed jobs.
pub fn sweep_retained(runtime_root: &Path, now: f64) -> Result<Vec<OsString>> {
    let folder = py_join(runtime_root, Path::new(REVIEWS));
    let mut jobs = names_in(&folder).unwrap_or_default();
    jobs.retain(|name| py_is_dir(&folder.join(name)));
    jobs.sort_by_cached_key(|name| str_units(name.as_bytes()));
    let mut removed = Vec::new();
    for name in jobs {
        let job = folder.join(&name);
        let home = job.join(CODEX_CREDENTIALS.home_name);
        let Ok(entries) = names_in(&job) else {
            continue;
        };
        let sessions = if py_is_dir(&home) {
            names_in(&home)
        } else {
            Ok(Vec::new())
        };
        let Ok(sessions) = sessions else {
            continue;
        };
        if entries
            .iter()
            .any(|name| name != CODEX_CREDENTIALS.home_name)
            || sessions.iter().any(|name| name != "sessions")
        {
            continue;
        }
        let is_open = |reading: &Value| {
            let resets = reading.get("resets_at").and_then(Num::from_value);
            let order = resets.and_then(|resets| resets.compare(&Num::from(now)));
            order == Some(Ordering::Greater)
        };
        let readings = usage::read_codex_home(&home, usage::CODEX_FILES_SCANNED)?;
        if readings.iter().any(is_open) {
            continue;
        }
        runtime::remove_tree(runtime_root, Path::new(REVIEWS).join(&name), &[])?;
        removed.push(name);
    }
    Ok(removed)
}

fn names_in(folder: &Path) -> Result<Vec<OsString>, WorkflowError> {
    Ok(scandir(folder)?.into_iter().map(|(name, _)| name).collect())
}
