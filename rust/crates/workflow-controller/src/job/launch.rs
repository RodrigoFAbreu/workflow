//! The part of a step from the job's `PLANNED` record to its end. The caller holds the job's supervisor
//! lock for all of it.
//!
//! The record is written before the act that it announces, and once more after it:
//!
//! 1. `LAUNCHED`, with the streams' files, before the last look at the Workflow and the start;
//! 2. the worker's process and its anchor, as soon as both run and before anything waits for them;
//! 3. each change that the supervision sees;
//! 4. `COMPLETED`, with all figures of the worker's end;
//! 5. the end of the job, as the Workflow judges it.
//!
//! A worker that never started ends the job at once. Whatever else stops the Controller leaves the record
//! as the last write made it, for `resume`. `codex_job` and `codex_apply` do the same for a worker of
//! Codex.

use std::io::Write;
use std::path::Path;

use workflow_core::pyfmt::conv::PyInt;

use super::codex_apply::run_codex_apply;
use super::codex_job::{codex_plan, codex_stream_end, is_breach, operator_home, run_codex_worker};
use super::codex_review::{recovered, tell};
use super::own_job::tell_end;
use super::plan::{disallowed_tools, is_codex_harness};
use super::reattach::Recorder;
use super::record::{final_event, now, set};
use super::step::Result;
use super::{
    announce_group_drain, create_worker_streams, dict, follow_command, is_codex_apply_route,
    is_codex_review_route, job_ending, land_and_record, name_kept_clone, persist,
    record_drain_detached, reservation_seconds, resume_command, run_codex_review, set_worker_state,
    string, telemetry_block, text_of, usage_end_block, worker_dict, worker_task,
    worker_usage_field, CodexReview, Decided, Fields, JobError, Ran, RunRecord, RuntimeRoots, Site,
    Step, StepError, UsageTicker, STATUS_COMPLETED, STATUS_FAILED, STATUS_LAUNCHED,
    WORKER_NOT_STARTED_CODE,
};
use crate::codex_worker::launch_codex_worker;
use crate::codex_worker_job::LaunchOptions;
use crate::console::Stderr;
use crate::decision::phase_to_wire;
use crate::errors::ErrorKind;
use crate::lock::LifecycleLock;
use crate::protocol_decision::{check_currency, Repo, DECISION_STALE_AT_LAUNCH, DECISION_UNSTABLE};
use crate::routing::ResolvedRoute;
use crate::telemetry;
use crate::value::Value;
use crate::worker::{
    self, int_value, Caller, Launch, Supervised, Timing, WorkerProcess, WorkerResult, ENDED,
    STARTING,
};

/// A job whose `PLANNED` record is on disk.
#[derive(Clone, Copy)]
pub(super) struct JobLaunch<'a> {
    pub step: &'a Step<'a>,
    pub decided: &'a Decided,
    pub route: &'a ResolvedRoute,
    pub job_id: &'a str,
    pub lifecycle: &'a LifecycleLock,
    /// The path of the supervisor lock, which the caller holds.
    pub supervisor_lock: &'a Path,
}

/// The end of a job, and what its worker's stream says about the usage windows.
pub(super) struct Launched {
    pub record: Value,
    /// The first reading of each window, by window, and the last ones as a list. `None` when there is no
    /// reading to charge from.
    pub first: Value,
    pub last: Value,
}

impl Launched {
    pub fn without_readings(record: Value) -> Self {
        Launched {
            record,
            first: Value::None,
            last: Value::None,
        }
    }
}

impl<'a> JobLaunch<'a> {
    pub fn site(&self) -> Site<'a, 'static> {
        let plan = &self.step.plan;
        let root = &plan.repo.root;
        Site::new(root, plan.runtime_root, self.step.clock, plan.interrupts)
    }

    /// The command that the worker gets.
    pub fn task(&self) -> String {
        let action = self.decided.decision.action.as_ref();
        action.map(worker_task).unwrap_or_default()
    }

    /// Ends a job whose worker never started.
    pub fn end_not_started(
        &self,
        record: &mut Value,
        evidence: Value,
        error: &str,
        run: Option<&mut RunRecord<'_>>,
    ) -> super::Result<()> {
        let fields = vec![
            ("status", string(STATUS_FAILED)),
            ("transition_verified", Value::Bool(false)),
            ("reconciliation_evidence", evidence),
        ];
        let details = dict(vec![("error", string(error))]);
        let site = self.site();
        site.write(record, fields, "worker_not_started", &details)?;
        tell_end(self.job_id, STATUS_FAILED, record, run);
        Ok(())
    }

    /// Ends a job whose worker never started because of `error`, a refusal by the Controller. `clone` is
    /// the path of a clone that could not be removed.
    pub fn end_refused(
        &self,
        record: &mut Value,
        error: &StepError,
        clone: Option<Value>,
        run: Option<&mut RunRecord<'_>>,
    ) -> super::Result<()> {
        let mut evidence = dict(vec![
            ("code", string(WORKER_NOT_STARTED_CODE)),
            ("error", string(error.class())),
            ("message", string(error.message())),
            ("evidence", error.evidence().unwrap_or(Value::None)),
        ]);
        if let Some(clone) = clone {
            set(&mut evidence, "clone", clone);
        }
        self.end_not_started(record, evidence, error.class(), run)
    }

    /// The last write of a job whose worker has ended, with the Workflow's judgement.
    pub fn end(
        &self,
        record: &mut Value,
        fields: Fields,
        is_codex: bool,
        run: Option<&mut RunRecord<'_>>,
    ) -> super::Result<()> {
        let (runtime_root, clock) = (self.step.plan.runtime_root, self.step.clock);
        let mut ended = record.clone();
        for (key, value) in fields {
            set(&mut ended, &key, value);
        }
        set(&mut ended, "updated_at", now(clock));
        if is_codex {
            name_kept_clone(&mut ended, runtime_root, None)?;
        }
        let status = &text_of(&ended, "status")?;
        let of = |key, default| ended.get(key).cloned().unwrap_or(default);
        let details = dict(vec![
            (
                "observed_phase_after",
                of("observed_phase_after", Value::None),
            ),
            (
                "transition_verified",
                of("transition_verified", Value::Bool(false)),
            ),
        ]);
        let event = final_event(status);
        persist(
            runtime_root,
            self.job_id,
            &mut ended,
            &event,
            &details,
            clock,
        )?;
        *record = ended;
        tell_end(self.job_id, status, record, run);
        Ok(())
    }
}

/// Starts the worker of a job and brings the job to its end. `record` is the one that is on disk.
pub(super) fn launch_job(
    job: &JobLaunch<'_>,
    mut record: Value,
    mut run: Option<&mut RunRecord<'_>>,
) -> Result<Launched> {
    let (step, decision) = (job.step, &job.decided.decision);
    let (runtime_root, root) = (step.plan.runtime_root, step.plan.repo.root.as_path());
    let site = job.site();
    let expected = dict(vec![
        ("from", string(phase_to_wire(&decision.observed_phase))),
        ("to_any_of", Value::List(Vec::new())),
    ]);
    let starting = dict(vec![
        ("state", string(STARTING)),
        ("since", now(step.clock)),
    ]);
    for (key, value) in [
        ("expected_transition", expected),
        ("status", string(STATUS_LAUNCHED)),
        // With it the processes can be found of a Controller that was lost before it wrote their ids.
        ("ownership_tag", string(job.job_id)),
        ("worker_state", starting),
    ] {
        set(&mut record, key, value);
    }
    let streams = match create_worker_streams(runtime_root, job.job_id) {
        Ok(streams) => streams,
        Err(error) => {
            let error = StepError::from(error);
            if error.evidence().is_some() {
                job.end_refused(&mut record, &error, None, run)?;
            }
            return Err(error);
        }
    };
    let fields = vec![("worker_streams", streams.clone())];
    site.write(&mut record, fields, "launched", &Value::None)?;

    let usage = record.get("usage");
    let token = usage.and_then(|usage| usage.get("token"));
    let ticker = token.filter(|token| token.truthy()).map(|token| {
        let seconds = reservation_seconds(&record);
        UsageTicker::new(runtime_root, token, &seconds, step.now)
    });
    let ticker = ticker.transpose()?;

    let repo = &Repo::from(step.plan.repo);
    let currency = match check_currency(repo, decision, None, step.plan.interrupts) {
        Ok(currency) => currency,
        Err(error) => {
            let error = StepError::from(error);
            if error.evidence().is_some() {
                job.end_refused(&mut record, &error, None, run)?;
            }
            return Err(error);
        }
    };
    if !currency.current {
        let message = format!(
            "the decision was no longer the Workflow's answer immediately before the spawn ({}); no \
             worker was started, and the next run re-decides",
            currency.reason.unwrap_or("None")
        );
        let evidence = dict(vec![
            ("code", string(DECISION_STALE_AT_LAUNCH)),
            ("gate", string(DECISION_UNSTABLE)),
            ("message", string(message)),
            ("evidence", currency.evidence()),
        ]);
        job.end_not_started(&mut record, evidence, DECISION_STALE_AT_LAUNCH, run)?;
        return Ok(Launched::without_readings(record));
    }

    if is_codex_apply_route(job.route)? {
        return run_codex_apply(job, record, ticker, run);
    }
    if is_codex_review_route(job.route)? {
        return review(job, record, ticker, run);
    }
    let is_codex = is_codex_harness(job.route)?;
    let (result, spawned_at) = match is_codex {
        true => {
            let head = job.decided.pre_state.target_head.as_deref();
            let base = head.unwrap_or("None");
            let run = run.as_deref_mut();
            let launched = &record.clone();
            let result = run_codex_worker(job, launched, &mut record, base, None, ticker, run)?;
            (result, Value::None)
        }
        false => run_claude(job, &mut record, &streams, ticker, run.as_deref_mut())?,
    };

    let mut next = record.clone();
    let completed_at = now(step.clock);
    let (first, last) = if is_codex {
        codex_stream_end(&mut next, job.route, &result)?
    } else {
        let ran = Ran::Here {
            spawned_at: &spawned_at,
        };
        let telemetry = telemetry_block(&record, &streams, &completed_at, ran);
        let stdout = &text_of(&streams, "stdout_path")?;
        let (key, figures) = worker_usage_field(Path::new(stdout));
        set(&mut next, "telemetry", telemetry);
        set(&mut next, key, figures);
        match record.get("usage") {
            Some(usage @ Value::Dict(_)) => {
                let read = usage_end_block(usage, Path::new(stdout));
                set(&mut next, "usage", read.block);
                (read.first, windows(read.last))
            }
            _ => (Value::None, Value::None),
        }
    };
    write_completed(job, &mut record, next, &result, completed_at)?;

    if is_codex {
        let breach = is_breach(&result);
        if !land_and_record(&site, &mut record, breach)? {
            tell_end(job.job_id, STATUS_FAILED, &record, run);
            return Ok(Launched {
                record,
                first,
                last,
            });
        }
    }
    let roots = RuntimeRoots {
        read: runtime_root,
        write: runtime_root,
    };
    let outcome = &string(result.outcome);
    let fields = job_ending(&record, root, roots, outcome, step.plan.interrupts)?;
    job.end(&mut record, fields, is_codex, run)?;
    Ok(Launched {
        record,
        first,
        last,
    })
}

/// The readings of the windows as a list.
pub(super) fn windows(readings: Value) -> Value {
    let readings = match readings {
        Value::Dict(windows) => windows.into_iter().map(|(_, reading)| reading).collect(),
        _ => Vec::new(),
    };
    Value::List(readings)
}

/// Writes how the worker ended and what it used. `next` is the record with the figures already in it.
pub(super) fn write_completed(
    job: &JobLaunch<'_>,
    record: &mut Value,
    mut next: Value,
    result: &WorkerResult,
    completed_at: Value,
) -> super::Result<()> {
    let clock = job.step.clock;
    let state = record.get("worker_state").and_then(|it| it.get("state"));
    if state != Some(&string(ENDED)) {
        set_worker_state(&mut next, ENDED, &dict(vec![]), clock);
    }
    let streams = next.get("worker_streams").unwrap_or(&Value::None);
    let stdout = text_of(streams, "stdout_path")?;
    let stderr = text_of(streams, "stderr_path")?;
    for (key, value) in [
        ("status", string(STATUS_COMPLETED)),
        ("worker", worker_dict(result, &stdout, &stderr)),
        ("worker_outcome", string(result.outcome)),
        ("updated_at", completed_at),
    ] {
        set(&mut next, key, value);
    }
    let code = result.returncode;
    let code = code.map_or(Value::None, |code| Value::int(code.into()));
    let telemetry = next.get("telemetry").unwrap_or(&Value::None);
    let telemetry = telemetry::completed_summary(telemetry).map_err(JobError::Raised)?;
    let details = dict(vec![
        ("outcome", string(result.outcome)),
        ("exit_code", code),
        ("telemetry", telemetry),
    ]);
    let root = job.step.plan.runtime_root;
    persist(root, job.job_id, &mut next, "completed", &details, clock)?;
    *record = next;
    Ok(())
}

/// What the supervision of a worker of Claude tells, written into the record.
struct Live<'a> {
    recorder: Recorder<'a>,
    ticker: Option<UsageTicker>,
    /// The worker and its anchor, once both run.
    started: Option<(WorkerProcess, WorkerProcess)>,
    /// When the record that names them was written.
    spawned_at: Option<Value>,
    is_drained: bool,
}

impl Caller for Live<'_> {
    type Error = JobError;

    fn is_interrupt(error: &JobError) -> bool {
        Recorder::is_interrupt(error)
    }

    fn check_interrupt(&mut self) -> super::Result<()> {
        self.recorder.check_interrupt()
    }

    /// When the record cannot be written, the launch ends both.
    fn on_spawn(
        &mut self,
        worker: &WorkerProcess,
        anchor: &WorkerProcess,
        ownership_tag: &str,
    ) -> super::Result<()> {
        self.started = Some((worker.clone(), anchor.clone()));
        let mut record = self.recorder.record.clone();
        let updated_at = now(self.recorder.clock);
        let pgid = worker.pgid.map_or(Value::None, |id| Value::int(id.into()));
        for (key, value) in [
            ("worker_process", worker.to_dict()),
            ("updated_at", updated_at.clone()),
            ("worker_anchor", anchor.to_dict()),
            ("ownership_tag", string(ownership_tag)),
        ] {
            set(&mut record, key, value);
        }
        let details = dict(vec![("pid", Value::int(worker.pid.into())), ("pgid", pgid)]);
        self.recorder.write(record, "worker_spawned", &details)?;
        self.spawned_at = Some(updated_at);
        self.ticker.as_ref().map_or(Ok(()), UsageTicker::start)
    }

    fn on_group_drain(&mut self, pid: i32, remaining: &[PyInt]) -> super::Result<()> {
        let pids = Value::List(remaining.iter().map(int_value).collect());
        let mut record = self.recorder.record.clone();
        let drain = dict(vec![
            ("direct_child_exited_at", now(self.recorder.clock)),
            ("remaining_pids", pids.clone()),
        ]);
        set(&mut record, "worker_group_drain", drain);
        set(&mut record, "updated_at", now(self.recorder.clock));
        let details = dict(vec![
            ("pid", Value::int(pid.into())),
            ("remaining_pids", pids),
        ]);
        self.recorder.write(record, "worker_exited", &details)?;
        self.is_drained = true;
        announce_group_drain(pid, remaining);
        Ok(())
    }

    fn on_state_change(&mut self, state: &'static str, details: Value) -> super::Result<()> {
        self.recorder.on_state_change(state, details)
    }
}

/// Runs a worker of Claude until everything that it owns has ended, and gives its result and when its
/// process was recorded. `record` is always the one that is on disk.
fn run_claude(
    job: &JobLaunch<'_>,
    record: &mut Value,
    streams: &Value,
    ticker: Option<UsageTicker>,
    run: Option<&mut RunRecord<'_>>,
) -> Result<(WorkerResult, Value)> {
    let (step, route) = (job.step, job.route);
    let (runtime_root, root) = (step.plan.runtime_root, step.plan.repo.root.as_path());
    let task = &job.task();
    let (stdout, stderr) = (
        &text_of(streams, "stdout_path")?,
        &text_of(streams, "stderr_path")?,
    );
    let mut timing = Timing::default();
    if let Some(seconds) = step.drain_detach_seconds {
        timing.drain_detach_seconds = seconds.clone();
    }
    let mode = step.plan.permission_mode;
    let launch = Launch {
        timeout: step.timeout,
        claude_bin: step.plan.claude_bin,
        lifecycle_lock: job.lifecycle.file(),
        model: route.model.as_deref(),
        effort: route.effort.as_deref(),
        disallowed_tools: &disallowed_tools(route, job.decided.binding.as_ref()),
        ownership_tag: Some(job.job_id),
        supervisor_lock: Some(job.supervisor_lock),
        timing,
        ..Launch::new(task, root, mode, Path::new(stdout), Path::new(stderr))
    };
    let mut live = Live {
        recorder: Recorder {
            runtime_root,
            job_id: job.job_id,
            record: record.clone(),
            clock: step.clock,
            interrupts: step.plan.interrupts,
        },
        ticker,
        started: None,
        spawned_at: None,
        is_drained: false,
    };
    let ended = worker::launch(&launch, &mut live);
    let Live {
        recorder,
        ticker,
        started,
        spawned_at,
        is_drained,
    } = live;
    *record = recorder.record;
    let ended = match ended {
        Ok(ended) => ended,
        Err(error) => {
            if let (JobError::Interrupted, Some(_), Some((worker, anchor))) =
                (&error, &spawned_at, &started)
            {
                announce_orphan(worker, anchor, is_drained, root, runtime_root);
            }
            let is_refused = matches!(&error, JobError::Refused(error)
                if error.kind.is_a(ErrorKind::UserOnlyCommandError)
                    || error.kind.is_a(ErrorKind::WorkerLaunchError));
            let error = StepError::from(error);
            if is_refused && started.is_none() {
                job.end_refused(record, &error, None, run)?;
            }
            return Err(error);
        }
    };
    drop(ticker);
    match ended {
        Supervised::Ended(result) => Ok((*result, spawned_at.unwrap_or(Value::None))),
        Supervised::Detached(detached) => {
            let pid = started.map_or(Value::None, |(worker, _)| Value::int(worker.pid.into()));
            let record = record.clone();
            let clock = step.clock;
            let error = record_drain_detached(runtime_root, root, record, &detached, &pid, clock);
            Err(error.into())
        }
    }
}

/// Tells the user on stderr that the worker goes on after a Ctrl-C, how to wait for it and how to end it.
/// Nothing stops over a stderr that is closed.
fn announce_orphan(
    worker: &WorkerProcess,
    anchor: &WorkerProcess,
    is_drained: bool,
    root: &Path,
    runtime_root: &Path,
) {
    let pid = worker.pid;
    let pgid = worker.pgid.map_or("None".to_owned(), |id| id.to_string());
    let (resume, follow) = (
        resume_command(root, None),
        follow_command(runtime_root, root),
    );
    let shown = root.display();
    let worker = match is_drained {
        true => format!(
            "worker pid {pid} exited; its process group {pgid} still has members running in their own \
             session and holding the worktree {shown}; wait for them, or end the group"
        ),
        false => format!(
            "the worker (pid {pid}, process group {pgid}) keeps running in its own session and holds \
             the worktree {shown}; wait for it, or end the group"
        ),
    };
    let text = format!(
        "workflow-controller: interrupted -- {worker} (`kill -TERM -- -{pgid}`), then run `{resume}`\n\
         workflow-controller: its stdin anchor (pid {}) keeps the session open and holds the lifecycle \
         lock; `{resume}` re-attaches to the job and supervises it to its end\n\
         workflow-controller: follow it: `{follow}`\n",
        anchor.pid
    );
    let _ = Stderr.write_all(text.as_bytes());
}

/// Runs a review that the route gives to Codex.
fn review(
    job: &JobLaunch<'_>,
    record: Value,
    ticker: Option<UsageTicker>,
    run: Option<&mut RunRecord<'_>>,
) -> Result<Launched> {
    let (step, site) = (job.step, &job.site());
    let operator_home = match operator_home(step) {
        Ok(home) => home,
        // The job ends as one that was stopped before its first stage.
        Err(error) => {
            let told = recovered(site, &record).and_then(|ended| tell(run, &ended));
            if let Err(JobError::Interrupted) = told {
                return Err(StepError::INTERRUPTED);
            }
            return Err(error.into());
        }
    };
    let info = job.decided.decision.protocol.as_ref();
    let reviewer = step.plan.review.reviewer;
    let review = CodexReview {
        site,
        route: job.route,
        state_identity: info.and_then(|info| info.state_identity.as_deref()),
        operator_home: &operator_home,
        timeout: step.timeout,
        brief: reviewer.and_then(|reviewer| reviewer.brief),
    };
    let mut launch = |task: &str, prompt: &str, options: LaunchOptions<'_>| {
        launch_codex_worker(&codex_plan(step, task, Some(prompt)), options)
    };
    let ended = run_codex_review(&review, run, record, ticker, &mut launch)?;
    Ok(Launched {
        record: ended.record,
        first: dict(vec![]),
        last: ended.readings.unwrap_or(Value::None),
    })
}
