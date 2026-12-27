//! The command `status`: which program runs, and what the runtime root holds. It also has the lines
//! about jobs that `inspect` shows too.

use std::path::Path;

use workflow_core::clock::{Clock as _, SystemClock};
use workflow_core::pyfmt::os::path_text;

use super::pinned::Pinned;
use super::{Failure, Invocation, Result, EXIT_OK};
use crate::identity::describe_runtime;
use crate::job::{self, text_of, Processes};
use crate::milestone_branch::{binding_entries, binding_lines};
use crate::observe::{
    active_jobs, active_runs, drain_text, job_activity, job_command, job_summary_text, list_jobs,
    recent_jobs, Clock, STATUS_RECENT_JOBS,
};
use crate::runtime::evidence;
use crate::telemetry::{last_finished, last_job_entry, last_job_text};
use crate::value::{DumpOptions, Value};

fn text(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn field(record: &Value, key: &str) -> Value {
    record.get(key).cloned().unwrap_or(Value::None)
}

/// `record.get(key) or {}`, and then the field `name` of it.
fn field_of_block(record: &Value, key: &str, name: &str) -> Result<Value> {
    match record.get(key) {
        Some(block) if block.truthy() => Ok(job::get(block, name)?.clone()),
        _ => Ok(Value::None),
    }
}

/// `value or other`, as text.
fn text_or(value: &Value, other: &str) -> Result<String> {
    if value.truthy() {
        Ok(value.py_str()?)
    } else {
        Ok(other.to_owned())
    }
}

fn verdict(liveness: Option<&'static str>) -> Value {
    liveness.map_or(Value::None, text)
}

fn follow_command(runtime_root: &Path, record: &Value) -> Result<Value> {
    let target = text_of(record, "target_repo")?;
    Ok(text(job::follow_command(runtime_root, Path::new(&target))))
}

/// What an open job is doing, as one line. A record without a `worker_state` has the line of its
/// worker only.
pub(super) fn job_activity_text(
    runtime_root: &Path,
    record: &Value,
    liveness: Option<&'static str>,
    processes: &Processes,
) -> Result<String> {
    let clock = Clock::system();
    if let Some(activity) = job_activity(record, runtime_root, None, processes, &clock)? {
        return Ok(activity.text);
    }
    if let Some(drain) = drain_text(record)? {
        return Ok(drain);
    }
    let Some(liveness) = liveness else {
        return Ok("no worker recorded".to_owned());
    };
    let pid = field_of_block(record, "worker_process", "pid")?.py_str()?;
    Ok(format!("worker pid {pid} {liveness}"))
}

/// `_active_view`: the running runs and the open jobs of every target, each with the command that
/// follows it.
fn active_view(runtime_root: &Path, processes: &Processes) -> Result<Value> {
    let (mut runs, mut jobs) = (Vec::new(), Vec::new());
    for (run, liveness) in active_runs(runtime_root, processes)? {
        runs.push(Value::Dict(evidence(vec![
            ("run_id", field(&run, "run_id")),
            ("command", field(&run, "command")),
            ("target_repo", field(&run, "target_repo")),
            ("started_at", field(&run, "started_at")),
            (
                "controller_pid",
                field_of_block(&run, "controller_process", "pid")?,
            ),
            ("liveness", text(liveness)),
            ("follow", follow_command(runtime_root, &run)?),
        ])));
    }
    for (record, liveness) in active_jobs(runtime_root, processes)? {
        let activity = job_activity_text(runtime_root, &record, liveness, processes)?;
        jobs.push(Value::Dict(evidence(vec![
            ("job_id", field(&record, "job_id")),
            ("status", field(&record, "status")),
            ("command", job_command(&record).clone()),
            ("work_item_id", field(&record, "work_item_id")),
            ("target_repo", field(&record, "target_repo")),
            ("started_at", field(&record, "created_at")),
            ("liveness", verdict(liveness)),
            ("activity", text(activity)),
            ("follow", follow_command(runtime_root, &record)?),
        ])));
    }
    Ok(Value::Dict(evidence(vec![
        ("runs", Value::List(runs)),
        ("jobs", Value::List(jobs)),
    ])))
}

/// `_status_view`: everything that `status` tells. `found` is what the runtime root held before this
/// command wrote its own identity there.
fn status_view(pinned: &Pinned, found: &Value) -> Result<Value> {
    let root = pinned.runtime_root;
    let runtime = describe_runtime(pinned.identity)?;
    let controller = format!(
        "workflow-controller {} -- {runtime}",
        pinned.identity.version
    );
    let had_any = field(found, "had_any_state");
    let has_state = had_any.truthy();
    let mut view = vec![
        ("controller", text(controller)),
        ("runtime_root", text(path_text(root))),
        ("ladder_row", field(found, "ladder_row")),
        ("runtime_state", had_any),
    ];
    if has_state {
        let known = match found.get("job_ids") {
            Some(Value::List(ids)) => ids.as_slice(),
            _ => &[],
        };
        let mut records = list_jobs(root)?;
        records.retain(|record| record.get("job_id").is_some_and(|id| known.contains(id)));
        let now = text(SystemClock.utc_now_stamp());
        let last = last_finished(&records, &Value::None)?;
        let last = last.map(last_job_entry).transpose()?;
        let jobs = evidence(vec![
            ("count", Value::int(known.len() as i64)),
            (
                "recent",
                Value::List(recent_jobs(&records, &now, STATUS_RECENT_JOBS)?),
            ),
        ]);
        view.extend([
            ("pinned_identity", field(found, "identity")),
            ("jobs", Value::Dict(jobs)),
            ("handoff", field(found, "handoff")),
            ("active", active_view(root, &Processes::system())?),
            ("last_job_telemetry", last.unwrap_or(Value::None)),
            ("bindings", Value::List(binding_entries(root)?)),
        ]);
    }
    Ok(Value::Dict(evidence(view)))
}

fn entries<'a>(view: &'a Value, key: &str) -> &'a [Value] {
    match view.get(key) {
        Some(Value::List(entries)) => entries,
        _ => &[],
    }
}

impl Invocation<'_> {
    /// `cmd_status`
    pub(super) fn status(&mut self, pinned: &Pinned, found: &Value) -> Result<u8> {
        let view = status_view(pinned, found)?;
        if self.args.flag("json") {
            self.out.json(&view, &DumpOptions::SORTED)?;
            return Ok(EXIT_OK);
        }
        let shown = |key| text_of(&view, key).map_err(Failure::from);
        self.out
            .line(&format!("controller: {}", shown("controller")?));
        let (root, row) = (shown("runtime_root")?, shown("ladder_row")?);
        let Some(jobs) = view.get("jobs") else {
            let line = format!("no Controller runtime state at {root} (ladder row {row})");
            self.out.line(&line);
            return Ok(EXIT_OK);
        };
        self.print_identity(&field(&view, "pinned_identity"))?;
        self.out.line(&match text_of(jobs, "count")?.as_str() {
            "0" => "jobs: none".to_owned(),
            count => format!("jobs: {count} recorded"),
        });
        for entry in entries(jobs, "recent") {
            self.out.line(&format!("  {}", job_summary_text(entry)?));
        }
        self.out.line(&match view.get("handoff") {
            None | Some(Value::None) => "handoff: none".to_owned(),
            Some(handoff) => format!("handoff: pending ({})", handoff.py_str()?),
        });
        self.print_active(&field(&view, "active"))?;
        if let Some(last @ Value::Dict(_)) = view.get("last_job_telemetry") {
            self.out.line(&last_job_text(last)?);
        }
        for line in binding_lines(pinned.runtime_root)? {
            self.out.line(&line);
        }
        self.out
            .line(&format!("runtime root: {root} (ladder row {row})"));
        Ok(EXIT_OK)
    }

    fn print_identity(&mut self, identity: &Value) -> Result<()> {
        if *identity == Value::None {
            self.out.line("pinned identity: none recorded yet");
            return Ok(());
        }
        let shown = |key| -> Result<String> { Ok(job::get(identity, key)?.py_str()?) };
        self.out.line(&format!(
            "pinned identity: source_kind={} source_commit={} generation={} tree_digest={}",
            shown("source_kind")?,
            shown("source_commit")?,
            shown("generation")?,
            shown("tree_digest")?
        ));
        Ok(())
    }

    fn print_active(&mut self, active: &Value) -> Result<()> {
        let (runs, jobs) = (entries(active, "runs"), entries(active, "jobs"));
        if runs.is_empty() && jobs.is_empty() {
            self.out.line("active: none");
            return Ok(());
        }
        self.out.line("active:");
        for run in runs {
            self.out.line(&format!(
                "  run {} ({}, target {}, started {}): controller pid {} {}\n    follow: {}",
                text_of(run, "run_id")?,
                text_of(run, "command")?,
                text_of(run, "target_repo")?,
                text_of(run, "started_at")?,
                text_of(run, "controller_pid")?,
                text_of(run, "liveness")?,
                text_of(run, "follow")?
            ));
        }
        for job in jobs {
            self.out.line(&format!(
                "  job {} ({}, {}, work item {}, target {}, started {}): {}\n    follow: {}",
                text_of(job, "job_id")?,
                text_of(job, "status")?,
                text_or(&field(job, "command"), "no command")?,
                text_or(&field(job, "work_item_id"), "none")?,
                text_of(job, "target_repo")?,
                text_of(job, "started_at")?,
                text_of(job, "activity")?,
                text_of(job, "follow")?
            ));
        }
        Ok(())
    }
}
