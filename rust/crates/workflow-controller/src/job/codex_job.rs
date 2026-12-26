//! A worker of Codex in a job of its own: its private clone, its start, and its end when something fails.
//!
//! The record names the operator's home and then the clone before Codex starts, and the process as soon
//! as it runs. After a stop at any point, `resume` finds from these what has to be cleared up. Codex
//! holds no lock of ours: its Controller ends it, or the next one does.

use std::cell::Cell;
use std::path::{Path, PathBuf};

use workflow_core::pyfmt::os::path_text;

use super::codex_review::{last_readings, of_review};
use super::launch::{windows, JobLaunch};
use super::own_job::{tell_end, to_review};
use super::record::{final_event, set};
use super::step::Result;
use super::{
    carry_progress, clone_path, codex_tester_telemetry, dict, is_codex_implement_route,
    settle_credentials, settle_worker_dir, string, text_of, usage_end_fields, usage_field,
    with_kept_clone, JobError, RunRecord, Step, StepError, UsageTicker, CODEX_STREAM_FORMAT,
    STATUS_FAILED,
};
use crate::checkpoint_claims::{self, ClaimsError, ManagedStateRefused};
use crate::codex_carry::{carry_in, CarrySet};
use crate::codex_worker::{launch_codex_worker, CodexWorkerPlan, SUBTYPE_BREACH};
use crate::codex_worker_job::{stream_texts, usage_record, LaunchOptions};
use crate::codex_worker_sandbox::WorkerLayout;
use crate::codex_worker_tree::{self as tree, prepare, Prepared, TreeError};
use crate::pynum::Num;
use crate::review::{sha256_file, CODEX_CREDENTIALS};
use crate::routing::ResolvedRoute;
use crate::runtime;
use crate::value::Value;
use crate::verify_command::codex_home;
use crate::worker::{capture_worker_process, WorkerResult, PROC};

impl From<ManagedStateRefused> for StepError {
    fn from(error: ManagedStateRefused) -> Self {
        StepError::other(ManagedStateRefused::CODE, error.message, error.evidence)
    }
}

impl From<ClaimsError> for StepError {
    fn from(error: ClaimsError) -> Self {
        match error {
            ClaimsError::Refused(error) => error.into(),
            ClaimsError::Raised(error) => crate::review::snapshot::raised(error).into(),
        }
    }
}

/// The operator's Codex home, which has the credentials.
pub(super) fn operator_home(step: &Step<'_>) -> super::Result<PathBuf> {
    codex_home(step.host.tester.inherited_env).map_err(JobError::Raised)
}

pub(super) fn codex_plan<'a>(
    step: &Step<'a>,
    task: &'a str,
    prompt: Option<&'a str>,
) -> CodexWorkerPlan<'a> {
    let host = &step.host.tester;
    CodexWorkerPlan {
        task,
        prompt,
        binary: step.plan.codex_bin,
        stand_ins: host.stand_ins,
        inherited_env: host.inherited_env,
        real_home: host.real_home,
        system_dirs: host.codex_system_dirs,
        system_dir: host.codex_system_dir,
        interrupts: step.plan.interrupts,
    }
}

/// Whether the launcher found that the sandbox did not hold.
pub(super) fn is_breach(result: &WorkerResult) -> bool {
    result.field("subtype") == &string(SUBTYPE_BREACH)
}

/// Sets the figures of a run of Codex in `next`, the record that is to be `COMPLETED`. Gives the first
/// readings of the usage windows, which Codex does not have, and the last ones.
pub(super) fn codex_stream_end(
    next: &mut Value,
    route: &ResolvedRoute,
    result: &WorkerResult,
) -> super::Result<(Value, Value)> {
    let milliseconds = Num::from_value(result.field("duration_ms"));
    let seconds = milliseconds.unwrap_or_else(|| Num::from(0)).div(1000);
    let seconds = Value::Float(seconds.map_err(JobError::Raised)?);
    let telemetry = codex_tester_telemetry(next, &seconds);
    set(next, "telemetry", telemetry);
    let (key, figures) = usage_field(usage_record(result, route));
    set(next, key, figures);
    if let Some(mut streams) = next.get("worker_streams").cloned() {
        set(&mut streams, "format", string(CODEX_STREAM_FORMAT));
        set(next, "worker_streams", streams);
    }
    let Some(usage @ Value::Dict(_)) = next.get("usage") else {
        return Ok((Value::None, Value::None));
    };
    let (first, last) = (dict(vec![]), Value::Dict(last_readings(result)));
    let usage = usage_end_fields(usage, &first, &last);
    set(next, "usage", usage);
    Ok((first, windows(last)))
}

/// What a job carries into the clone: the paths, and the record's `codex_carry` block.
pub(super) type Carry<'a> = (&'a CarrySet, &'a mut Value);

/// Makes the clone of `base` and runs Codex in it until it ends. `record` is always the one that is on
/// disk.
///
/// An error before the start removes the clone. After it the clone is kept, because it may have commits.
/// Either way the job ends as `FAILED` and the error is given back. After a Ctrl-C the record stays
/// `LAUNCHED`, and nothing is cleared up.
///
/// The end of a job whose start the Controller refused is written over `launched`, the job's first
/// `LAUNCHED` record: what was recorded since then is not in it.
pub(super) fn run_codex_worker(
    job: &JobLaunch<'_>,
    launched: &Value,
    record: &mut Value,
    base: &str,
    mut carry: Option<Carry<'_>>,
    ticker: Option<UsageTicker>,
    run: Option<&mut RunRecord<'_>>,
) -> Result<WorkerResult> {
    let is_spawned = Cell::new(false);
    let reborrowed = carry.as_mut().map(|(set, block)| (*set, &mut **block));
    let error = match attempt(job, record, base, reborrowed, ticker.as_ref(), &is_spawned) {
        Ok(result) => return Ok(result),
        Err(error) if error.is_interrupt() => return Err(error),
        Err(error) => error,
    };
    let is_spawned = is_spawned.get();
    let runtime_root = job.step.plan.runtime_root;
    if is_spawned {
        // First the credentials, which Codex can have renewed.
        let _ = settle_credentials(record, runtime_root);
    }
    settle_worker_dir(runtime_root, job.job_id, is_spawned);
    if !is_spawned && error.evidence().is_some() {
        let kept = with_kept_clone(Some(&dict(vec![])), record, runtime_root)?;
        let clone = kept.and_then(|kept| kept.get("clone").cloned());
        *record = launched.clone();
        job.end_refused(record, &error, clone.filter(|it| it != &Value::None), run)?;
        return Err(error);
    }
    // The first error is the one to report.
    let _ = (|| {
        let mut evidence = dict(vec![
            ("code", string(error.class())),
            ("message", string(error.message())),
        ]);
        if is_spawned {
            if let Some(clone) = clone_path(record, runtime_root)? {
                set(&mut evidence, "clone", string(clone));
            }
            if let Some((_, block)) = &carry {
                let progress = carry_progress(block, &job.step.plan.repo.root);
                set(&mut evidence, "codex_carry", progress);
            }
        } else if let Some(named) = with_kept_clone(Some(&evidence), record, runtime_root)? {
            evidence = named;
        }
        end_failed(job, record, evidence, &error, run)
    })();
    Err(error)
}

/// Ends a job as `FAILED` over an error that is no refusal of its start.
pub(super) fn end_failed(
    job: &JobLaunch<'_>,
    record: &mut Value,
    evidence: Value,
    error: &StepError,
    run: Option<&mut RunRecord<'_>>,
) -> super::Result<()> {
    let fields = vec![
        ("status", string(STATUS_FAILED)),
        ("transition_verified", Value::Bool(false)),
        ("reconciliation_evidence", evidence),
    ];
    let details = dict(vec![("error", string(error.class()))]);
    let event = final_event(STATUS_FAILED);
    job.site().write(record, fields, &event, &details)?;
    tell_end(job.job_id, STATUS_FAILED, record, run);
    Ok(())
}

fn attempt(
    job: &JobLaunch<'_>,
    record: &mut Value,
    base: &str,
    carry: Option<Carry<'_>>,
    ticker: Option<&UsageTicker>,
    is_spawned: &Cell<bool>,
) -> Result<WorkerResult> {
    let (step, site) = (job.step, &job.site());
    let (runtime_root, root) = (step.plan.runtime_root, step.plan.repo.root.as_path());
    let interrupts = step.plan.interrupts;
    let operator_home = operator_home(step)?;
    let is_implementer = is_codex_implement_route(job.route)?;
    let is_uncarried = is_implementer && carry.is_none();
    let digest = sha256_file(&operator_home.join(CODEX_CREDENTIALS.file));
    let mut block = dict(vec![
        ("operator_home", string(path_text(&operator_home))),
        ("captured_digest", digest.map_or(Value::None, Value::Str)),
        ("lock_inherited", Value::Bool(false)),
    ]);
    if is_implementer {
        set(&mut block, "implementer", Value::Bool(true));
    }
    let fields = vec![("codex_worker", block.clone())];
    site.write(record, fields, "codex_worker_prepared", &Value::None)?;

    let layout = WorkerLayout::new(runtime_root, job.job_id);
    let prepared = match carry {
        Some((set, block)) => {
            let mut persist = |block: &Value| {
                let stage = block.get("stage").unwrap_or(&Value::None).py_str()?;
                let fields = vec![("codex_carry", block.clone())];
                let event = format!("codex_carry_{stage}");
                let written = site.write(record, fields, &event, &Value::None);
                written.map_err(to_review)
            };
            carry_in(root, &layout, set, block, &mut persist, interrupts)?
        }
        None if is_uncarried => prepare_implementer_tree(job, record, &layout, base)?,
        None => prepare(root, &layout, base, &tree::Options::default(), interrupts)?,
    };
    set(&mut block, "clone", prepared.to_value());
    let fields = vec![("codex_worker", block)];
    site.write(record, fields, "codex_worker_clone", &Value::None)?;

    let mut on_spawn = |pid: i32, pgid: i32| {
        is_spawned.set(true);
        let process = capture_worker_process(Path::new(PROC), pid).to_dict();
        let details = dict(vec![
            ("pid", Value::int(pid.into())),
            ("pgid", Value::int(pgid.into())),
        ]);
        let fields = vec![("worker_process", process)];
        let written = site.write(record, fields, "worker_spawned", &details);
        let started = written.and_then(|()| ticker.map_or(Ok(()), UsageTicker::start));
        started.map_err(to_review)
    };
    let options = LaunchOptions {
        runtime_root,
        job_id: job.job_id,
        operator_home: &operator_home,
        cwd: &prepared.path,
        timeout: step.timeout,
        on_spawn: &mut on_spawn,
        route: job.route,
        workflow_metadata: is_uncarried,
    };
    let task = &job.task();
    let result = launch_codex_worker(&codex_plan(step, task, None), options);
    let result = result.map_err(of_review)?;
    let (stdout, stderr) = stream_texts(&result);
    for (name, text) in [("stdout", stdout), ("stderr", stderr)] {
        let name = format!("jobs/{}/worker.{name}", job.job_id);
        runtime::fill_log_file(runtime_root, name, text.as_bytes())?;
    }
    Ok(result)
}

/// The clone of the implementer. A claim or an amendment that the clone would not show is refused, and so
/// is a managed repository with changes, which no landing could bring back.
fn prepare_implementer_tree(
    job: &JobLaunch<'_>,
    record: &Value,
    layout: &WorkerLayout,
    base: &str,
) -> Result<Prepared> {
    let (root, interrupts) = (&job.step.plan.repo.root, job.step.plan.interrupts);
    interrupts.check()?;
    let runner = job.step.host.claims_runner(&layout.base());
    let claims = checkpoint_claims::check(root, &text_of(record, "work_item_id")?, &runner);
    // A Ctrl-C reaches Git too, and then it is why the command failed.
    interrupts.check()?;
    claims?;
    let options = tree::Options {
        workflow_metadata: true,
        ..tree::Options::default()
    };
    match prepare(root, layout, base, &options, interrupts) {
        Err(TreeError::Refused(error)) if error.cause == tree::Cause::ManagedTreeNotClean => {
            let message = "the managed repository has uncommitted changes, which a clone cannot \
                           receive and a landing could not return";
            let cause = checkpoint_claims::Cause::TreeNotClean;
            Err(ManagedStateRefused::new(cause, message, error.evidence).into())
        }
        prepared => Ok(prepared?),
    }
}
