//! The job files of a runtime root: how they are found and read, what kind of job a record is of,
//! and the commands that a message about one of them names.

use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{path_text, py_is_dir, py_join, py_path_sort_key, read_text};

use super::validity::{is_newer, Invalid};
use super::{JobError, Result};
use crate::decision::unhashable;
use crate::functional_review;
use crate::review::{CLAUDE, HARNESSES};
use crate::runtime::Raised;
use crate::value::{loads, Value};

/// The `kind` of a review's record.
pub const REVIEW_KIND: &str = "review";
/// The `kind` of a functional test's record.
pub const FUNCTIONAL_KIND: &str = functional_review::JOB_KIND;
/// The `schema_version` of both, so that an older Controller refuses them.
pub const REVIEW_SCHEMA_VERSION: i64 = 2;

/// Whether this is the record of a review.
pub fn is_review_record(record: &Value) -> bool {
    is_of_kind(record, REVIEW_KIND)
}

/// Whether this is the record of a functional test.
pub fn is_functional_record(record: &Value) -> bool {
    is_of_kind(record, FUNCTIONAL_KIND)
}

fn is_of_kind(record: &Value, kind: &str) -> bool {
    matches!(record.get("kind"), Some(Value::Str(found)) if found == kind)
        && record.get("schema_version") == Some(&Value::int(REVIEW_SCHEMA_VERSION))
}

/// Whether an ordinary record has the block `key`. The block says what ran; the name of an adapter
/// is never read.
fn has_block(record: &Value, key: &str) -> bool {
    !is_review_record(record)
        && !is_functional_record(record)
        && matches!(record.get(key), Some(Value::Dict(_)))
}

/// Whether Codex ran the job as a worker that implements.
pub fn is_codex_worker_record(record: &Value) -> bool {
    has_block(record, "codex_worker") && !is_codex_carry_record(record)
}

/// Whether Codex applied a review. Such a record has the block of a worker too, but its recovery is
/// another one.
pub fn is_codex_carry_record(record: &Value) -> bool {
    has_block(record, "codex_carry")
}

/// Whether Codex ran the job as a review of the route's own.
pub fn is_codex_review_record(record: &Value) -> bool {
    has_block(record, "codex_review")
}

/// Whether the job's process is Codex, which `resume` ends and never follows.
pub fn is_codex_owned_record(record: &Value) -> bool {
    is_codex_worker_record(record)
        || is_codex_review_record(record)
        || is_codex_carry_record(record)
}

/// `value` cannot be a key of a Python dict: the `TypeError` of looking for it in one.
pub(super) fn unhashable_key(value: &Value) -> Result<()> {
    let Some(name) = unhashable(value) else {
        return Ok(());
    };
    let message = format!("cannot use '{name}' as a dict key (unhashable type: '{name}')");
    let error = WorkflowError::builtin("TypeError", message);
    Err(JobError::Raised(error))
}

/// The name of the harness that ran a review or a functional test. The records of the first
/// reviews do not have one: Codex ran them.
pub fn review_display(record: &Value) -> Result<&'static str> {
    if matches!(record.get("kind"), Some(Value::Str(kind)) if kind == FUNCTIONAL_KIND) {
        return Ok(CLAUDE.display);
    }
    let name = record.get("review").and_then(|block| block.get("harness"));
    let name = name.unwrap_or(&Value::None);
    unhashable_key(name)?;
    let known = HARNESSES
        .iter()
        .find(|known| matches!(name, Value::Str(name) if name == known.name));
    Ok(known.map_or("Codex", |known| known.display))
}

/// What a message about the end of a process group calls the job.
pub fn group_label(record: &Value) -> Result<String> {
    if is_codex_worker_record(record) || is_codex_carry_record(record) {
        return Ok("Codex worker".to_owned());
    }
    if is_codex_review_record(record) {
        return Ok("Codex review".to_owned());
    }
    Ok(format!("{} review", review_display(record)?))
}

/// The `*.json` entries of `<runtime_root>/jobs`, sorted: files, and also links, folders and hidden
/// names. The folders below are not looked at. None when the folder cannot be listed.
pub fn job_file_paths(runtime_root: &Path) -> Vec<PathBuf> {
    json_paths(&py_join(runtime_root, Path::new("jobs")))
}

/// The `*.json` entries of a folder, sorted, whatever they are.
pub(super) fn json_paths(folder: &Path) -> Vec<PathBuf> {
    if !py_is_dir(folder) {
        return Vec::new();
    }
    let listed: std::io::Result<Vec<_>> = fs::read_dir(folder)
        .and_then(|entries| entries.map(|e| e.map(|e| e.file_name())).collect());
    let mut paths: Vec<PathBuf> = listed
        .unwrap_or_default()
        .iter()
        .filter(|name| name.as_bytes().ends_with(b".json"))
        .map(|name| py_join(folder, Path::new(name)))
        .collect();
    paths.sort_by_cached_key(|path| py_path_sort_key(path));
    paths
}

/// The id that the name of a job file gives: the name without `.json`, or as in `Path.stem` the whole
/// name when nothing but dots is before the suffix.
pub(super) fn file_job_id(path: &Path) -> String {
    let name = path_text(Path::new(path.file_name().unwrap_or_default()));
    let stem = name.strip_suffix(".json").unwrap_or_default();
    if stem.trim_start_matches('.').is_empty() {
        name
    } else {
        stem.to_owned()
    }
}

/// What a job entry is, without following a link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobEntry {
    /// The only one that is ever opened.
    Regular,
    Vanished,
    /// A link, a folder or a special file. A FIFO would block its reader.
    Other,
}

pub fn job_entry(path: &Path) -> JobEntry {
    match fs::symlink_metadata(path) {
        Ok(found) if found.is_file() => JobEntry::Regular,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => JobEntry::Vanished,
        _ => JobEntry::Other,
    }
}

/// The record in a job file; `None` for one that is no regular file, that cannot be read or that
/// holds no JSON object.
pub fn read_job_record(path: &Path) -> Option<Value> {
    if job_entry(path) != JobEntry::Regular {
        return None;
    }
    let record = loads(&read_text(path).ok()?).ok()?;
    matches!(record, Value::Dict(_)).then_some(record)
}

/// The command that goes on after an interruption, with `--runtime-dir` where that is given.
pub fn resume_command(root: &Path, runtime_root: Option<&Path>) -> String {
    let root = path_text(root);
    match runtime_root {
        None => format!("workflow-controller resume {root}"),
        Some(runtime) => {
            let runtime = path_text(runtime);
            format!("workflow-controller --runtime-dir {runtime} resume {root}")
        }
    }
}

/// The command that follows the running job of the target.
pub fn follow_command(runtime_root: &Path, root: &Path) -> String {
    let (runtime, root) = (path_text(runtime_root), path_text(root));
    format!("workflow-controller --runtime-dir {runtime} follow {root}")
}

/// The command that gives a job up. `acknowledge` is for a worker that nobody can check.
pub fn abandon_command(job_id: &str, root: &Path, acknowledge: bool) -> String {
    let flag = match acknowledge {
        true => " --acknowledge-unverifiable-worker",
        false => "",
    };
    let root = path_text(root);
    format!("workflow-controller resume --abandon {job_id}{flag} {root}")
}

pub fn manual_removal(path: &Path) -> String {
    format!("remove {} by hand", path_text(path))
}

/// The way out of a job file that nobody can read, not even `--abandon`.
pub fn unreadable_clearing(path: &Path) -> String {
    format!(
        "make {} readable again, or remove it by hand",
        path_text(path)
    )
}

/// The record's `controller_generation` when it is an integer above the running one.
pub fn newer_generation<'a>(record: &'a Value, running: Option<&Value>) -> Option<&'a Value> {
    let recorded = record.get("controller_generation")?;
    let is_newer = matches!(recorded, Value::Int(_)) && is_newer(recorded, running?);
    is_newer.then_some(recorded)
}

pub fn newer_generation_clearing(generation: &Value, root: &Path) -> Result<String> {
    let generation = generation.py_str().map_err(Raised::Exception)?;
    let resume = resume_command(root, None);
    Ok(format!(
        "{resume}, run by Controller generation {generation}"
    ))
}

/// How a record that cannot be believed is cleared: a newer Controller's by that Controller, any
/// other with `--abandon`. `stem` is the name of its file without `.json`.
pub fn invalid_record_clearing(
    record: &Value,
    fault: &Invalid,
    stem: &str,
    root: &Path,
) -> Result<String> {
    if fault.reason != "newer_controller_generation" {
        let abandon = abandon_command(stem, root, false);
        return Ok(format!("`{abandon}` marks it FAILED"));
    }
    let generation = record.get("controller_generation").unwrap_or(&Value::None);
    let shown = generation.py_str().map_err(Raised::Exception)?;
    let clearing = newer_generation_clearing(generation, root)?;
    Ok(format!(
        "it belongs to Controller generation {shown}, newer than this one, and is left untouched: \
         `{clearing}` clears it"
    ))
}
