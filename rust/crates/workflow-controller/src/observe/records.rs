use std::fs;
use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
use std::path::{Path, PathBuf};

use workflow_core::pyfmt::{
    conv::refuse_nul_path,
    os::{py_join, py_normalize, py_path_sort_key},
};

use crate::telemetry::item as required;
use crate::{
    job::{self, Processes},
    runtime, telemetry,
    value::Value,
    worker,
};

use super::{
    age_text, as_str, controller_liveness, get, items, job_live, join_text, object, seconds_text,
    type_error, unhashable, worker_liveness, Clock, Result,
};

/// Reads a record object, ignoring missing or unreadable records.
pub fn read_record(path: &Path) -> Option<Value> {
    let value = runtime::read_json(path).ok()??;
    matches!(value, Value::Dict(_)).then_some(value)
}

/// Returns the path of a run record.
pub fn run_record_path(runtime_root: &Path, run_id: &str) -> PathBuf {
    py_join(
        &py_join(runtime_root, Path::new("runs")),
        Path::new(&format!("{run_id}.json")),
    )
}

/// Returns the path of a job record.
pub fn job_record_path(runtime_root: &Path, job_id: &str) -> PathBuf {
    py_join(
        &py_join(runtime_root, Path::new("jobs")),
        Path::new(&format!("{job_id}.json")),
    )
}

/// Reads the run with the given ID; none for an ID that is a path.
pub fn read_run(runtime_root: &Path, run_id: &str) -> Option<Value> {
    let path = runtime::plain_name(run_id).then(|| run_record_path(runtime_root, run_id));
    read_record(&path?)
}

/// Reads the job with the given ID; none for an ID that is a path.
pub fn read_job(runtime_root: &Path, job_id: &str) -> Option<Value> {
    let path = runtime::plain_name(job_id).then(|| job_record_path(runtime_root, job_id));
    read_record(&path?)
}

/// Reads the immediate JSON records in file name order.
pub fn records(directory: &Path) -> Result<Vec<Value>> {
    refuse_nul_path(directory, Some("scandir"))?;
    let listed: std::io::Result<Vec<_>> = fs::read_dir(py_normalize(directory))
        .and_then(|entries| entries.map(|e| e.map(|e| e.path())).collect());
    let mut paths = listed.unwrap_or_default();
    paths.retain(|path| path.as_os_str().as_bytes().ends_with(b".json"));
    paths.sort_by_cached_key(|path| py_path_sort_key(path));
    Ok(paths.iter().filter_map(|path| read_record(path)).collect())
}

fn ordered(records: impl IntoIterator<Item = Value>, id: &str, time: &str) -> Result<Vec<Value>> {
    let mut keyed = Vec::new();
    for record in records {
        if let Some(id) = as_str(get(&record, id)) {
            keyed.push((get(&record, time).py_str()?, id.to_owned(), record));
        }
    }
    keyed.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    Ok(keyed.into_iter().map(|(_, _, record)| record).collect())
}

/// Lists readable runs oldest first.
pub fn list_runs(runtime_root: &Path) -> Result<Vec<Value>> {
    ordered(
        records(&py_join(runtime_root, Path::new("runs")))?,
        "run_id",
        "started_at",
    )
}

/// Lists readable jobs oldest first.
pub fn list_jobs(runtime_root: &Path) -> Result<Vec<Value>> {
    refuse_nul_path(runtime_root, Some("scandir"))?;
    ordered(
        job::job_file_paths(runtime_root)
            .iter()
            .filter_map(|path| read_record(path)),
        "job_id",
        "created_at",
    )
}

/// Checks whether a job has a terminal status.
pub fn is_terminal(record: &Value) -> Result<bool> {
    let status = get(record, "status");
    if unhashable(status) {
        let name = status.type_name();
        return Err(type_error(format!(
            "cannot use '{name}' as a set element (unhashable type: '{name}')"
        )));
    }
    Ok(as_str(status).is_some_and(|s| job::TERMINAL_STATUSES.contains(&s)))
}

fn running(record: &Value) -> bool {
    as_str(get(record, "state")) == Some(job::RUN_STATE_RUNNING)
}

/// Checks whether a running job's Controller may still own it.
pub fn controller_owns_job(runtime_root: &Path, record: &Value, processes: &Processes) -> bool {
    as_str(get(record, "run_id"))
        .and_then(|id| read_run(runtime_root, id))
        .is_some_and(|run| {
            running(&run)
                && controller_liveness(get(&run, "controller_process"), processes)
                    != worker::INACTIVE
        })
}

/// Lists running runs with their Controller verdicts.
pub fn active_runs(
    runtime_root: &Path,
    processes: &Processes,
) -> Result<Vec<(Value, &'static str)>> {
    Ok(list_runs(runtime_root)?
        .into_iter()
        .filter(running)
        .map(|run| {
            let verdict = controller_liveness(get(&run, "controller_process"), processes);
            (run, verdict)
        })
        .collect())
}

/// Lists nonterminal jobs with their worker verdicts.
pub fn active_jobs(
    runtime_root: &Path,
    processes: &Processes,
) -> Result<Vec<(Value, Option<&'static str>)>> {
    let mut active = Vec::new();
    for record in list_jobs(runtime_root)? {
        if !is_terminal(&record)? {
            let verdict = worker_liveness(&record, processes)?;
            active.push((record, verdict));
        }
    }
    Ok(active)
}

/// Chooses the newest eligible run or job for a repository.
pub fn select_active(
    runtime_root: &Path,
    target_repo: &str,
    processes: &Processes,
    clock: &Clock,
) -> job::Result<Option<(&'static str, String)>> {
    let for_repo = |record: &Value| as_str(get(record, "target_repo")) == Some(target_repo);
    for (run, verdict) in active_runs(runtime_root, processes)?.into_iter().rev() {
        if for_repo(&run) && verdict != worker::INACTIVE {
            return Ok(as_str(get(&run, "run_id")).map(|id| ("run", id.to_owned())));
        }
    }
    for (record, verdict) in active_jobs(runtime_root, processes)?.into_iter().rev() {
        if for_repo(&record)
            && (verdict == Some(worker::ACTIVE)
                || (record.get("worker_state").is_some()
                    && job_live(&record, runtime_root, processes, clock)?))
        {
            return Ok(as_str(get(&record, "job_id")).map(|id| ("job", id.to_owned())));
        }
    }
    Ok(None)
}

/// Finds the newest run for a repository in any state.
pub fn last_run(runtime_root: &Path, target_repo: &str) -> Result<Option<Value>> {
    Ok(list_runs(runtime_root)?
        .into_iter()
        .rfind(|run| as_str(get(run, "target_repo")) == Some(target_repo)))
}

/// Returns the recorded selected command.
pub fn job_command(record: &Value) -> &Value {
    get(get(record, "selected_action"), "command")
}

fn seconds(value: Option<i64>) -> Value {
    value.map_or(Value::None, Value::int)
}

/// Summarizes one job for status.
pub fn job_summary(record: &Value, now: &Value) -> Result<Value> {
    let finished = is_terminal(record)?;
    let block = get(record, "telemetry");
    let created = get(record, "created_at");
    let wall = get(block, "job_seconds");
    let (age, wall, cost) = if finished {
        let wall = if matches!(wall, Value::None) {
            seconds(telemetry::seconds_between(
                created,
                get(record, "updated_at"),
            ))
        } else {
            wall.clone()
        };
        let cost = if telemetry::unavailable(block) {
            Value::None
        } else {
            get(block, "cost_usd").clone()
        };
        (Value::None, wall, cost)
    } else {
        (
            seconds(telemetry::seconds_between(created, now)),
            Value::None,
            Value::None,
        )
    };
    let mut fields = vec![
        ("job_id".into(), get(record, "job_id").clone()),
        ("status".into(), get(record, "status").clone()),
        ("command".into(), job_command(record).clone()),
        ("work_item_id".into(), get(record, "work_item_id").clone()),
        ("created_at".into(), created.clone()),
        ("finished".into(), Value::Bool(finished)),
        ("age_seconds".into(), age),
        ("wall_seconds".into(), wall),
        ("cost_usd".into(), cost),
    ];
    if let protocol @ Value::Dict(_) = get(record, "protocol") {
        let reconcile = get(protocol, "reconcile");
        let reasons = match get(reconcile, "invalid_reasons") {
            Value::List(reasons) => reasons
                .iter()
                .filter(|reason| matches!(reason, Value::Dict(_)))
                .map(|reason| {
                    object([
                        ("code", get(reason, "code").clone()),
                        ("text", get(reason, "text").clone()),
                    ])
                })
                .collect(),
            _ => Vec::new(),
        };
        fields.push(("reconcile_class".into(), get(reconcile, "class").clone()));
        fields.push(("invalid_reasons".into(), Value::List(reasons)));
    }
    Ok(Value::Dict(fields))
}

/// The default number of recent jobs shown by status.
pub const STATUS_RECENT_JOBS: i64 = 10;

/// Summarizes the last jobs from an oldest-first list.
pub fn recent_jobs(records: &[Value], now: &Value, limit: i64) -> Result<Vec<Value>> {
    let n = usize::try_from(limit.unsigned_abs()).unwrap_or(usize::MAX);
    let count = if limit < 0 {
        records.len().saturating_sub(n)
    } else {
        n
    };
    records
        .iter()
        .rev()
        .take(count)
        .map(|record| job_summary(record, now))
        .collect()
}

fn display_or(value: &Value, default: &str) -> Result<String> {
    if value.truthy() {
        value.py_str()
    } else {
        Ok(default.to_owned())
    }
}

/// Formats one status summary line.
pub fn job_summary_text(entry: &Value) -> Result<String> {
    let mut head = format!(
        "{} {} {} (work item {})",
        required(entry, "job_id")?.py_str()?,
        required(entry, "status")?.py_str()?,
        display_or(required(entry, "command")?, "no command")?,
        display_or(required(entry, "work_item_id")?, "none")?,
    );
    let reconcile = get(entry, "reconcile_class");
    if !matches!(reconcile, Value::None) {
        let codes = items(get(entry, "invalid_reasons"))?
            .iter()
            .map(|reason| required(reason, "code")?.py_str())
            .collect::<Result<Vec<_>>>()?;
        head.push_str(&format!(" [reconcile {}", reconcile.py_str()?));
        if !codes.is_empty() {
            head.push_str(&format!(": {}", codes.join(", ")));
        }
        head.push(']');
    }
    if !required(entry, "finished")?.truthy() {
        return Ok(format!(
            "{head}: age {}",
            age_text(required(entry, "age_seconds")?)?
        ));
    }
    let cost = required(entry, "cost_usd")?;
    let cost = if matches!(cost, Value::None) {
        String::new()
    } else {
        format!(", {}", telemetry::money_text(cost)?)
    };
    Ok(format!(
        "{head}: wall {}{cost}",
        seconds_text(required(entry, "wall_seconds")?)?
    ))
}

/// Describes the process group recorded at the start of a drain.
pub fn drain_text(record: &Value) -> Result<Option<String>> {
    let drain = get(record, "worker_group_drain");
    if as_str(get(record, "status")) != Some(job::STATUS_LAUNCHED)
        || !matches!(drain, Value::Dict(_))
    {
        return Ok(None);
    }
    let pids = join_text(&items(get(drain, "remaining_pids"))?)?;
    Ok(Some(format!(
        "worker exited; waiting on process group: {} process(es) at drain start ({})",
        pids.len(),
        pids.join(" ")
    )))
}

/// Returns the command that resumes the recorded job.
pub fn resume_command(record: &Value, runtime_root: &Path) -> Result<String> {
    let repo = get(record, "target_repo").py_str()?;
    Ok(job::resume_command(Path::new(&repo), Some(runtime_root)))
}

/// Returns seconds since the worker stream was last written.
pub fn stream_age(record: &Value, runtime_root: &Path, clock: &Clock) -> Result<Option<f64>> {
    let fallback;
    let path = match as_str(get(get(record, "worker_streams"), "stdout_path")) {
        Some("") => return Ok(None),
        Some(path) => Path::new(path),
        None => {
            let id = as_str(get(record, "job_id")).filter(|id| runtime::plain_name(id));
            let Some(id) = id else {
                return Ok(None);
            };
            fallback = py_join(
                &py_join(&py_join(runtime_root, Path::new("jobs")), Path::new(id)),
                Path::new("worker.stdout"),
            );
            &fallback
        }
    };
    let now = clock.epoch_seconds();
    refuse_nul_path(path, Some("stat"))?;
    Ok(fs::metadata(path).ok().map(|metadata| {
        let mtime = metadata.mtime() as f64 + metadata.mtime_nsec() as f64 * 1e-9;
        (now - mtime).max(0.0)
    }))
}

/// Copies the structured fields from a job activity.
pub fn activity_fields(activity: &Value) -> Result<Value> {
    let keys = [
        "activity",
        "worker_state",
        "waiting_on",
        "owned_processes",
        "not_owned",
        "supervisor",
        "resume_command",
    ];
    let fields = keys
        .into_iter()
        .map(|key| Ok((key.to_owned(), required(activity, key)?.clone())))
        .collect::<Result<Vec<_>>>()?;
    Ok(Value::Dict(fields))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_that_is_a_path_reads_nothing() {
        let root = std::env::temp_dir().join(format!("wc-c45-names-{}", std::process::id()));
        let found = r#"{"found": true}"#;
        for folder in ["runs/sub", "jobs/sub"] {
            fs::create_dir_all(root.join(folder)).unwrap();
            fs::write(root.join(folder).with_file_name("plain.json"), found).unwrap();
            fs::write(root.join(folder).join("x.json"), found).unwrap();
        }
        fs::write(root.join("identity.json"), found).unwrap();
        let absolute = root.join("identity").display().to_string();
        let names = ["../identity", "sub/x", &absolute, "", ".", "..", "a\0b"];
        let is_read = [read_run, read_job].map(|read| {
            let others = names.map(|name| read(&root, name).is_some());
            (read(&root, "plain").is_some(), others)
        });
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(is_read, [(true, [false; 7]); 2]);
    }
}
