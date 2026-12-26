//! A Controller goes on with the worker of a job that another one started.
//!
//! Each change is one write of the record and then its event, so after a stop between any two of
//! them the record says how far the job came: it stays `LAUNCHED`, with the last state of the
//! worker, until the one write that makes it `COMPLETED`. The next Controller begins again from
//! there.

use std::path::Path;

use workflow_core::clock::Clock;
use workflow_core::errors::WorkflowError;
use workflow_platform::process::Interrupts;

use super::accounting::{
    renew, renew_failed, reservation_seconds, usage_end_block, Accounts, EndReadings, StreamUsage,
    UsageTicker,
};
use super::figures::{telemetry_block, worker_usage_field, Ran};
use super::holds::shown;
use super::record::{now, set};
use super::supervise::{Follow, Supervising};
use super::{
    dict, get, persist, resume_command, set_worker_state, string, text, text_of, worker_dict,
    worker_state_event, worker_state_event_details, JobError, Result, STATUS_COMPLETED,
    TERMINAL_STATUSES,
};
use crate::errors::{ControllerError, ErrorKind};
use crate::runtime;
use crate::telemetry;
use crate::value::Value;
use crate::worker::{
    Caller, DrainDetached, Reattach, Supervised, Timing, WorkerResult, DRAINING,
    DRAIN_DETACH_SECONDS, ENDED,
};

/// Writes what a followed worker does into its job's record.
pub(crate) struct Recorder<'a> {
    pub(super) runtime_root: &'a Path,
    pub(super) job_id: &'a str,
    /// The record as it is on disk.
    pub(super) record: Value,
    pub(super) clock: &'a dyn Clock,
    pub(super) interrupts: &'a Interrupts,
}

impl Caller for Recorder<'_> {
    type Error = JobError;

    fn is_interrupt(error: &JobError) -> bool {
        matches!(error, JobError::Interrupted)
    }

    fn check_interrupt(&mut self) -> Result<()> {
        Ok(self.interrupts.check()?)
    }

    fn on_state_change(&mut self, state: &'static str, details: Value) -> Result<()> {
        let before = self.record.get("worker_state");
        let is_same = before.and_then(|before| before.get("state")) == Some(&string(state));
        let mut record = self.record.clone();
        set_worker_state(&mut record, state, &details, self.clock);
        let event = worker_state_event(state);
        let details = worker_state_event_details(&record, &details, !is_same);
        self.write(record, &event, &details)
    }
}

impl Recorder<'_> {
    /// After an error the record is as it was, here and on disk.
    pub(super) fn write(&mut self, mut record: Value, event: &str, details: &Value) -> Result<()> {
        let (root, id) = (self.runtime_root, self.job_id);
        persist(root, id, &mut record, event, details, self.clock)?;
        self.record = record;
        Ok(())
    }
}

/// Follows the worker of `record` and everything it owns until they have ended, and writes the job's
/// end. The caller holds the job's supervisor lock. `alive`: the recorded worker itself runs.
///
/// `record` is a valid `LAUNCHED` one with a `worker_process` and the paths of both streams. When it
/// stays `LAUNCHED`, the worker had ended with a session that no Controller ended.
pub(super) fn follow_to_the_end(
    on: &Supervising<'_>,
    record: Value,
    alive: bool,
    follow: Follow,
) -> Result<()> {
    let job_id = &text_of(&record, "job_id")?;
    let started = record.clone();
    let field = |key| started.get(key).unwrap_or(&Value::None);
    let ownership_tag = match field("ownership_tag") {
        Value::Str(tag) => Some(tag.as_str()),
        tag if !tag.truthy() => None,
        // Without the tag, what the worker left running could be missed. Python fails at the first
        // process that has one.
        tag => {
            let text = format!("'{}' object has no attribute 'encode'", tag.type_name());
            return Err(JobError::Raised(WorkflowError::builtin(
                "AttributeError",
                text,
            )));
        }
    };
    let list = |value: Option<&'_ Value>| match value {
        Some(Value::List(items)) => items.clone(),
        _ => Vec::new(),
    };
    let usage = Some(field("usage")).filter(|usage| matches!(usage, Value::Dict(_)));
    let is_open = usage.is_some_and(|usage| usage.get("accounting") == Some(&string("open")));
    let ticker = match usage.and_then(|usage| usage.get("token")) {
        Some(token) if alive && is_open && token.truthy() => {
            Some(start_renewals(on, token, &reservation_seconds(&record))?)
        }
        _ => None,
    };
    let (streams, state) = (field("worker_streams"), field("worker_state"));
    let (stdout, stderr) = (
        &text_of(streams, "stdout_path")?,
        &text_of(streams, "stderr_path")?,
    );
    let (owned, settled) = (
        list(state.get("owned_processes")),
        list(started.get("settled_wakeups")),
    );
    let mut timing = Timing::default();
    if let Some(seconds) = &on.drain_detach_seconds {
        timing.drain_detach_seconds = seconds.clone();
    }
    let recorded = Reattach {
        stdout_path: Path::new(stdout),
        stderr_path: Path::new(stderr),
        worker_process: field("worker_process"),
        anchor: field("worker_anchor"),
        ownership_tag,
        state: state.get("state").unwrap_or(&Value::None),
        owned_processes: &owned,
        owned_processes_seen_count: state
            .get("owned_processes_seen_count")
            .unwrap_or(&Value::None),
        ending_offset: field("ending_offset"),
        wakeup_overdue_declared_at: field("wakeup_overdue_declared_at"),
        command_lifecycle_overdue_declared_at: field("command_lifecycle_overdue_declared_at"),
        command_lifecycle_overdue_command_uuid: field("command_lifecycle_overdue_command_uuid"),
        settled_wakeups: &settled,
        classify: alive || !matches!(field("ending_offset"), Value::None),
        timing,
    };
    let mut recorder = Recorder {
        runtime_root: on.runtime_root,
        job_id,
        record,
        clock: on.clock,
        interrupts: on.interrupts,
    };
    let followed = follow(&recorded, &mut recorder);
    drop(ticker);
    match followed? {
        None => Ok(()),
        Some(Supervised::Detached(detached)) => {
            let pid = field("worker_process").get("pid").unwrap_or(&Value::None);
            let record = recorder.record;
            Err(record_drain_detached(
                on.runtime_root,
                on.root,
                record,
                &detached,
                pid,
                on.clock,
            ))
        }
        Some(Supervised::Ended(result)) => complete(on, recorder, &result, streams, usage),
    }
}

/// Renews the reservation at once, because it may have lapsed while no Controller ran, and from then
/// on in time. A renewal that fails is an event, never the end of the job.
fn start_renewals(on: &Supervising<'_>, token: &Value, seconds: &Value) -> Result<UsageTicker> {
    let ticker = UsageTicker::new(on.runtime_root, token, seconds, on.now)?;
    if let Err(error) = renew(on.runtime_root, token, seconds, (on.now)()) {
        let reason = format!("{}: {error}", error.class_name());
        renew_failed(on.runtime_root, token, reason, (on.now)());
    }
    ticker.start()?;
    Ok(ticker)
}

/// Writes the `COMPLETED` record, with all figures of the worker's end, and then charges the job from
/// its reservation. A Controller that ends in between leaves the figures for the next one.
fn complete(
    on: &Supervising<'_>,
    mut recorder: Recorder<'_>,
    result: &WorkerResult,
    streams: &Value,
    usage: Option<&Value>,
) -> Result<()> {
    let mut record = recorder.record.clone();
    let state = record.get("worker_state");
    if state.and_then(|state| state.get("state")) != Some(&string(ENDED)) {
        set_worker_state(&mut record, ENDED, &dict(vec![]), on.clock);
    }
    let completed_at = now(on.clock);
    let block = telemetry_block(&record, streams, &completed_at, Ran::Before);
    let (stdout, stderr) = (
        &text_of(streams, "stdout_path")?,
        &text_of(streams, "stderr_path")?,
    );
    let (usage_key, usage_figures) = worker_usage_field(Path::new(stdout));
    for (key, value) in [
        ("status", string(STATUS_COMPLETED)),
        ("worker", worker_dict(result, stdout, stderr)),
        ("worker_outcome", string(result.outcome)),
        ("telemetry", block.clone()),
        (usage_key, usage_figures),
        ("updated_at", completed_at),
    ] {
        set(&mut record, key, value);
    }
    let (mut first, mut last) = (dict(vec![]), Vec::new());
    let open = usage.filter(|usage| usage.get("accounting") == Some(&string("open")));
    if let Some(usage) = open {
        let read: StreamUsage = usage_end_block(usage, Path::new(stdout));
        set(&mut record, "usage", read.block);
        first = read.first;
        if let Value::Dict(windows) = read.last {
            last = windows.into_iter().map(|(_, reading)| reading).collect();
        }
    }
    let code = result.returncode;
    let details = dict(vec![
        ("outcome", string(result.outcome)),
        (
            "exit_code",
            code.map_or(Value::None, |code| Value::int(code.into())),
        ),
        ("reattached", Value::Bool(true)),
        (
            "telemetry",
            telemetry::completed_summary(&block).map_err(JobError::Raised)?,
        ),
    ]);
    recorder.write(record, "completed", &details)?;
    if usage.is_none() {
        return Ok(());
    }
    let accounts = Accounts {
        runtime_root: on.runtime_root,
        now: &on.now,
        clock: on.clock,
    };
    let readings = EndReadings {
        end: &Value::List(last),
        first: &first,
    };
    let ended = [&TERMINAL_STATUSES[..], &[STATUS_COMPLETED]].concat();
    accounts.account(recorder.record, readings, &ended)?;
    Ok(())
}

/// Leaves a job to the processes that outlived its worker for too long: the record stays `LAUNCHED`
/// at `DRAINING` with the time and the bound, and the answer is the refusal that names them. The
/// job's anchor keeps the lifecycle lock. The caller still holds the supervisor lock.
pub(crate) fn record_drain_detached(
    runtime_root: &Path,
    root: &Path,
    mut record: Value,
    detached: &DrainDetached,
    worker_pid: &Value,
    clock: &dyn Clock,
) -> JobError {
    let written = (|| {
        let job_id = &text_of(&record, "job_id")?;
        let mut details = detached.worker_state.clone();
        set(
            &mut details,
            "supervisor_facts",
            detached.supervisor_facts.clone(),
        );
        set_worker_state(&mut record, DRAINING, &details, clock);
        let at = string(&detached.drain_detached_at);
        set(&mut record, "drain_detached_at", at.clone());
        let bound = Value::from(detached.drain_detach_seconds.clone());
        set(&mut record, "drain_detach_seconds", bound);
        let remaining = shown(&detached.remaining);
        let (mut short, mut lines) = (Vec::new(), Vec::new());
        if let Value::List(remaining) = &remaining {
            for process in remaining {
                let (pid, cmdline) = (get(process, "pid")?, get(process, "cmdline")?);
                lines.push(format!("{} ({})", text(pid)?, text(cmdline)?));
                short.push(dict(vec![
                    ("pid", pid.clone()),
                    ("cmdline", cmdline.clone()),
                ]));
            }
        }
        let details = dict(vec![
            ("drain_detached_at", at.clone()),
            ("remaining", Value::List(short)),
        ]);
        let event = "worker_drain_detached";
        persist(runtime_root, job_id, &mut record, event, &details, clock)?;
        let message = format!(
            "worker pid {} exited, but {} owned process(es) are still running after {} s: {} -- \
             job {job_id} stays held (LAUNCHED, DRAINING); either run `{}` to re-attach and keep \
             draining, or end them, then run it",
            text(worker_pid)?,
            lines.len(),
            text(&applied_drain_bound(&record))?,
            lines.join(", "),
            resume_command(root, None)
        );
        let evidence = runtime::evidence(vec![
            ("job_id", string(job_id)),
            ("drain_detached_at", at),
            ("remaining", remaining),
        ]);
        let error = ControllerError::new(ErrorKind::OwnedWorkDetachedError, message);
        Ok::<_, JobError>(error.with_evidence(evidence))
    })();
    written.map_or_else(|error| error, JobError::from)
}

/// After how many seconds the job's drain was left. A record from before the field has the default.
pub fn applied_drain_bound(record: &Value) -> Value {
    match record.get("drain_detach_seconds") {
        Some(seconds @ (Value::Int(_) | Value::Float(_))) => seconds.clone(),
        _ => Value::int(DRAIN_DETACH_SECONDS),
    }
}
