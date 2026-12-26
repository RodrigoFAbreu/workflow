//! A review that the route gives to Codex, as a job of its own: its run, its end, and its end after its
//! Controller was lost.
//!
//! [`run_codex_review`] writes the record in this order:
//!
//! 1. `codex_review` at the stage `preparing`, before the Workflow is asked whether it takes a verdict;
//! 2. the process, as soon as Codex runs;
//! 3. `codex_review` at `recording`, before the one call that gives the Workflow the verdict;
//! 4. `codex_review` at `recorded`, with the Workflow's answer;
//! 5. `COMPLETED`, with how Codex ended and what it used;
//! 6. the end of the job.
//!
//! So after a stop at any point the stage says what can have happened, and [`reconcile_codex_review`]
//! ends the job without a second call. After a stop at `recording` nobody knows whether the Workflow took
//! the verdict, so its own `reconcile` judges the job from its state.

use std::cell::RefCell;
use std::path::Path;

use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::{path_text, py_join, read_bytes};
use workflow_platform::process::Interrupts;

use super::accounting::{usage_end_fields, UsageTicker, WORKER_NOT_STARTED_CODE};
use super::carry_gate::field;
use super::codex_clone::{end_group, job_id, settle_credentials, JobProcesses};
use super::figures::{codex_tester_telemetry, usage_field};
use super::record::{final_event, now, persist, set, set_worker_state, worker_dict};
use super::resolution::{dict_of, protocol_observed_phase, required};
use super::TERMINAL_STATUSES;
use super::{
    dict, failure_evidence, job_ending, notify_job_record, string, Fields, JobError, Result,
    RunRecord, RuntimeRoots, Site, WORKFLOW_RELEASE_CHANGED_REASON,
};
use super::{STATUS_COMPLETED, STATUS_FAILED, STATUS_FINISHED, STATUS_INTERRUPTED};
use crate::codex_review_role::{
    recover, run_review, without_message, without_message_streams, CodexReviewRecoveryError,
    Ending, Launch, RecoverError, RecoveryPath, ReviewJob, NOT_RECORDED, RECORDED,
    RECORD_INTERRUPTED, RECORD_PENDING, RECORD_REFUSED, RELEASE_CHANGED, STAGES_IN_ORDER,
    WORKER_FAILED,
};
use crate::codex_worker::SUBTYPE_BREACH;
use crate::codex_worker_job::usage_record;
use crate::errors::{ControllerError, ErrorKind};
use crate::pynum::Num;
use crate::review::ReviewError;
use crate::review_recorder::Stage;
use crate::routing::{ResolvedRoute, REVIEW_PLAN};
use crate::runtime::{self, Raised};
use crate::value::Value;
use crate::worker::{capture_worker_process, WorkerResult, ENDED, PROC};
use crate::worker_stream::SUCCESS;

/// The `code` of the evidence of a finished review whose verdict the Workflow has yet to commit.
pub const CODEX_REVIEW_COMMIT_PENDING_CODE: &str = "recorder_commit_pending";
/// The `format` of the stream files of Codex.
pub const CODEX_STREAM_FORMAT: &str = "text";

/// A failed recovery as every other refusal.
impl From<RecoverError> for JobError {
    fn from(error: RecoverError) -> Self {
        match error {
            RecoverError::Refused(CodexReviewRecoveryError { message, evidence }) => {
                let error = ControllerError::new(ErrorKind::CodexReviewRecoveryError, message);
                JobError::Refused(error.with_evidence(evidence))
            }
            RecoverError::Raised(error) => JobError::Raised(error),
        }
    }
}

pub(super) fn of_review(error: ReviewError) -> JobError {
    match error {
        ReviewError::Raised(error) => error.into(),
        ReviewError::Interrupted => JobError::Interrupted,
    }
}

fn for_review(error: JobError) -> ReviewError {
    match error {
        JobError::Refused(error) => ReviewError::Raised(Raised::Refusal(error)),
        JobError::Raised(error) => ReviewError::Raised(Raised::Exception(error)),
        JobError::Interrupted => ReviewError::Interrupted,
    }
}

/// The verdict that the review left for the operator to record by hand: where it is, and its digest.
/// `None` when it cannot be read. From here on only its owner can read the file.
fn verdict_file(runtime_root: &Path, job_id: &str) -> Option<Value> {
    let name = format!("reviews/{job_id}-verdict.md");
    let path = py_join(runtime_root, Path::new(&name));
    let data = read_bytes(&path).ok()?;
    runtime::restrict_to_owner(runtime_root, &name).ok()?;
    Some(dict(vec![
        ("path", string(path_text(&path))),
        ("sha256", string(sha256_hex(&data))),
        ("mode", string("0600")),
    ]))
}

/// The record fields for the ending of a review. The Workflow's `reconcile` judges the job when the
/// verdict was recorded, when nobody knows whether it was, and after a worker that failed; every other
/// ending says by itself what the job is.
///
/// The text of the verdict is in no field. Besides what [`job_ending`] writes, this sets the mode of the
/// verdict's file, below [`RuntimeRoots::read`], when the Workflow refused the verdict.
pub fn codex_review_fields(
    ending: &Ending,
    record: &Value,
    root: &Path,
    roots: RuntimeRoots,
    interrupts: &Interrupts,
) -> Result<Fields> {
    let facts = ending.evidence.iter().filter(|(key, _)| key != "verdict");
    let facts: Fields = facts.cloned().collect();
    let observed = protocol_observed_phase(record, root)?;
    let mut block = Value::Dict(dict_of(required(record, "protocol")?)?);
    let code = ("code", string(ending.code));
    let cause = ("cause", ending.cause.clone());
    let named = |facts: Fields| {
        let mut evidence = dict(vec![code.clone(), cause.clone()]);
        for (key, value) in facts {
            set(&mut evidence, &key, value);
        }
        evidence
    };
    let judged = |outcome: &Value| job_ending(record, root, roots, outcome, interrupts);
    let recorded_outcome = record.get("worker_outcome").unwrap_or(&Value::None);
    let mut failed = |evidence: Value| {
        set(&mut block, "reconcile", Value::None);
        runtime::evidence(vec![
            ("status", string(STATUS_FAILED)),
            ("transition_verified", Value::Bool(false)),
            ("observed_phase_after", string(observed.as_str())),
            ("protocol", block.clone()),
            ("reconciliation_evidence", evidence),
        ])
    };
    Ok(match ending.code {
        RECORDED => judged(&string(SUCCESS))?,
        RECORD_PENDING => {
            let mut fields = judged(&string(SUCCESS))?;
            if field(&fields, "status") == &string(STATUS_FINISHED) {
                let evidence = dict(vec![
                    ("code", string(CODEX_REVIEW_COMMIT_PENDING_CODE)),
                    cause,
                    ("message", field(&facts, "message").clone()),
                    ("next", field(&facts, "next").clone()),
                ]);
                fields.push(("reconciliation_evidence".to_owned(), evidence));
            }
            fields
        }
        RECORD_INTERRUPTED => judged(&Value::None)?,
        NOT_RECORDED => runtime::evidence(vec![
            ("status", string(STATUS_INTERRUPTED)),
            ("observed_phase_after", string(observed.as_str())),
            ("reconciliation_evidence", named(facts)),
        ]),
        WORKER_FAILED if ending.cause != string(SUBTYPE_BREACH) => {
            let mut fields = judged(recorded_outcome)?;
            if field(&fields, "status") == &string(STATUS_FAILED) {
                for (key, evidence) in &mut fields {
                    if key == "reconciliation_evidence" {
                        set(
                            evidence,
                            "codex_review",
                            dict(vec![code.clone(), cause.clone()]),
                        );
                    }
                }
            }
            fields
        }
        RELEASE_CHANGED => failed(failure_evidence(
            WORKFLOW_RELEASE_CHANGED_REASON,
            &observed,
            recorded_outcome,
            vec![("codex_review", named(facts))],
        )),
        RECORD_REFUSED => {
            let mut evidence = named(facts);
            if let Some(kept) = verdict_file(roots.read, &job_id(record)?) {
                set(&mut evidence, "verdict_file", kept);
            }
            failed(evidence)
        }
        // Nothing was recorded.
        _ => failed(named(facts)),
    })
}

/// Judges the ending of a review and writes the end of its job. `event` names the event of that write,
/// `None` the status itself; `is_recovered` is for a job that was stopped.
fn end_job(
    site: &Site,
    record: &Value,
    ending: &Ending,
    event: Option<&str>,
    is_recovered: bool,
) -> Result<Value> {
    let roots = RuntimeRoots {
        read: site.runtime_root,
        write: site.runtime_root,
    };
    let fields = codex_review_fields(ending, record, site.managed_root, roots, site.interrupts)?;
    let event = match (event, field(&fields, "status")) {
        (Some(event), _) => event.to_owned(),
        (None, Value::Str(status)) => final_event(status),
        (None, _) => final_event(""),
    };
    let mut ended = record.clone();
    for (key, value) in fields {
        set(&mut ended, &key, value);
    }
    let time = now(site.clock);
    set(&mut ended, "updated_at", time.clone());
    if is_recovered {
        set(&mut ended, "reconciled_at", time);
    }
    let of = |key: &str, default| ended.get(key).cloned().unwrap_or(default);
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
    let id = job_id(record)?;
    let root = site.runtime_root;
    persist(root, &id, &mut ended, &event, &details, site.clock)?;
    Ok(ended)
}

/// Tells the run, and then the user, of the end of a job.
pub(super) fn tell(run: Option<&mut RunRecord<'_>>, record: &Value) -> Result<()> {
    let status = match record.get("status") {
        Some(Value::Str(status)) => status.as_str(),
        _ => "",
    };
    let run_id = match run {
        Some(run) => {
            run.job_ended(&job_id(record)?, status);
            Some(run.run_id().to_owned())
        }
        None => None,
    };
    notify_job_record(record, run_id.as_deref());
    Ok(())
}

/// How a review is run, besides the job's record. The record has the work item, the commit to review,
/// the stream files and the `usage` block.
#[derive(Clone, Copy)]
pub struct CodexReview<'a, 'r> {
    pub site: &'a Site<'a, 'r>,
    /// A route to the review of a plan or of an implementation by Codex:
    /// [`super::is_codex_review_route`].
    pub route: &'a ResolvedRoute,
    /// The state that the Workflow decided on; `None` for a decision without the protocol.
    pub state_identity: Option<&'a str>,
    /// The operator's Codex home, for the credentials.
    pub operator_home: &'a Path,
    /// In seconds; `None` waits as long as it takes.
    pub timeout: Option<f64>,
    pub brief: Option<&'a str>,
}

/// The end of a review's job.
#[derive(Clone, Debug)]
pub struct EndedReview {
    pub record: Value,
    /// The last reading of each usage window, as a list; `None` for a job without a `usage` block or
    /// without a worker. There are no first readings.
    pub readings: Option<Value>,
}

/// Runs the review of a `LAUNCHED` job and brings the job to its end. `launch` starts Codex.
///
/// When something fails on the way, the job is ended as after a stop at that point, and the error is given
/// back. After a Ctrl-C the record stays as it is, for `resume`.
///
/// `ticker` keeps the job's reservation from the moment that Codex runs until this returns.
pub fn run_codex_review(
    review: &CodexReview,
    run: Option<&mut RunRecord<'_>>,
    record: Value,
    ticker: Option<UsageTicker>,
    launch: Launch,
) -> Result<EndedReview> {
    let site = review.site;
    let mut record = record;
    let Some(state_identity) = review.state_identity else {
        let role = &review.route.role;
        let message = format!(
            "a routed {role} review needs the Workflow's protocol decision, which this decision does \
             not carry; nothing was started"
        );
        let evidence = vec![
            ("role", string(role)),
            ("harness", string(&review.route.harness)),
        ];
        let error = string("CodexReviewNeedsProtocolDecision");
        not_started(site, &mut record, error, string(message), dict(evidence))?;
        tell(run, &record)?;
        return Ok(EndedReview {
            record,
            readings: None,
        });
    };
    let state = RefCell::new(record);
    let done = attempt(review, state_identity, &state, ticker.as_ref(), launch);
    let record = state.into_inner();
    let failure = match done {
        Ok(readings) => {
            tell(run, &record)?;
            return Ok(EndedReview { record, readings });
        }
        Err(JobError::Interrupted) => return Err(JobError::Interrupted),
        Err(failure) => failure,
    };
    let has_ended = |status: &str| record.get("status") == Some(&string(status));
    if !TERMINAL_STATUSES.into_iter().any(has_ended) {
        let told = recovered(site, &record).and_then(|ended| tell(run, &ended));
        if let Err(JobError::Interrupted) = told {
            return Err(JobError::Interrupted);
        }
    }
    Err(failure)
}

/// Ends a job whose run failed as `resume` would end it after a stop there.
pub(super) fn recovered(site: &Site, record: &Value) -> Result<Value> {
    // A run can fail before the first stage is written.
    let mut block = dict(vec![("stage", string(STAGES_IN_ORDER[0]))]);
    if let Some(Value::Dict(items)) = record.get("codex_review") {
        for (key, value) in items {
            set(&mut block, key, value.clone());
        }
    }
    let id = job_id(record)?;
    let ending = recover(site.runtime_root, &id, &block, RecoveryPath::Resume)?;
    end_job(site, record, &ending, None, true)
}

/// Writes the end of a job whose worker never started.
fn not_started(
    site: &Site,
    record: &mut Value,
    error: Value,
    message: Value,
    evidence: Value,
) -> Result<()> {
    let evidence = dict(vec![
        ("code", string(WORKER_NOT_STARTED_CODE)),
        ("error", error.clone()),
        ("message", message),
        ("evidence", evidence),
    ]);
    let fields = vec![
        ("status", string(STATUS_FAILED)),
        ("transition_verified", Value::Bool(false)),
        ("reconciliation_evidence", evidence),
    ];
    let details = dict(vec![("error", error)]);
    site.write(record, fields, "worker_not_started", &details)
}

/// Runs the review and writes the record up to the end of the job. `state` is always the record as it was
/// last written. Gives the last readings of the usage windows.
fn attempt(
    review: &CodexReview,
    state_identity: &str,
    state: &RefCell<Value>,
    ticker: Option<&UsageTicker>,
    launch: Launch,
) -> Result<Option<Value>> {
    let site = review.site;
    let mut on_spawn = |pid: i32, pgid: i32| {
        let process = capture_worker_process(Path::new(PROC), pid).to_dict();
        let details = dict(vec![
            ("pid", Value::int(pid.into())),
            ("pgid", Value::int(pgid.into())),
        ]);
        let fields = vec![("worker_process", process)];
        let written = site.write(&mut state.borrow_mut(), fields, "worker_spawned", &details);
        written.map_err(for_review)?;
        ticker
            .map_or(Ok(()), UsageTicker::start)
            .map_err(for_review)
    };
    let mut on_progress = |block: Value| {
        let stage = block.get("stage").unwrap_or(&Value::None).py_str()?;
        let (fields, event) = (
            vec![("codex_review", block)],
            format!("codex_review_{stage}"),
        );
        let written = site.write(&mut state.borrow_mut(), fields, &event, &dict(vec![]));
        written.map_err(for_review)
    };
    let (id, work_item_id, base) = {
        let record = state.borrow();
        let text = |value: &Value| value.py_str().map_err(JobError::Raised);
        let work_item_id = text(required(&record, "work_item_id")?)?;
        let base = text(required(required(&record, "pre_state")?, "target_head")?)?;
        (job_id(&record)?, work_item_id, base)
    };
    let job = ReviewJob {
        root: site.managed_root,
        runtime_root: site.runtime_root,
        job_id: &id,
        operator_home: review.operator_home,
        stage: match review.route.role.as_str() {
            REVIEW_PLAN => Stage::Plan,
            _ => Stage::Implementation,
        },
        work_item_id: &work_item_id,
        base: &base,
        route: review.route,
        state_identity,
        timeout: review.timeout,
        brief: review.brief,
        clock: site.clock,
        interrupts: site.interrupts,
    };
    let ending = run_review(&job, &mut on_progress, &mut on_spawn, launch).map_err(of_review)?;
    let mut state = state.borrow_mut();
    let Some(result) = &ending.worker else {
        no_worker(site, &mut state, &ending)?;
        return Ok(None);
    };
    // The Workflow may have the verdict by now, so a Ctrl-C is not looked for before the record says how
    // the worker ended.
    let readings = write_completed(site, review.route, &mut state, result)?;
    *state = end_job(site, &state, &ending, None, false)?;
    Ok(readings)
}

/// Writes the end of a review that Codex was not started for.
fn no_worker(site: &Site, record: &mut Value, ending: &Ending) -> Result<()> {
    let mut next = record.clone();
    let worker_state = vec![("state", string(ENDED)), ("since", now(site.clock))];
    set(&mut next, "worker_state", dict(worker_state));
    let (message, evidence): (Fields, Fields) = ending
        .evidence
        .iter()
        .cloned()
        .partition(|(key, _)| key == "message");
    let message = message.into_iter().next();
    let message = message.map_or(Value::None, |(_, message)| message);
    let evidence = Value::Dict(evidence);
    not_started(site, &mut next, ending.cause.clone(), message, evidence)?;
    *record = next;
    Ok(())
}

/// Writes how Codex ended and what it used. The final message is the verdict, whose only copy is the
/// verdict's file: neither the record nor a stream file gets it.
fn write_completed(
    site: &Site,
    route: &ResolvedRoute,
    record: &mut Value,
    result: &WorkerResult,
) -> Result<Option<Value>> {
    let id = job_id(record)?;
    let (stdout, stderr) = without_message_streams(result);
    for (name, text) in [("stdout", stdout), ("stderr", stderr)] {
        let name = format!("jobs/{id}/worker.{name}");
        runtime::fill_log_file(site.runtime_root, name, text.as_bytes())?;
    }
    let completed_at = now(site.clock);
    let mut streams = required(record, "worker_streams")?.clone();
    let path = |key| required(&streams, key)?.py_str().map_err(JobError::Raised);
    let (stdout, stderr) = (path("stdout_path")?, path("stderr_path")?);
    let kept = without_message(result).map_err(JobError::Raised)?;
    let milliseconds = Num::from_value(result.field("duration_ms"));
    let seconds = milliseconds.unwrap_or_else(|| Num::from(0)).div(1000);
    let seconds = Value::Float(seconds.map_err(JobError::Raised)?);
    let (usage_key, usage) = usage_field(usage_record(result, route));
    set(&mut streams, "format", string(CODEX_STREAM_FORMAT));

    let mut next = record.clone();
    for (key, value) in [
        ("worker", worker_dict(&kept, &stdout, &stderr)),
        ("worker_outcome", string(result.outcome)),
        ("telemetry", codex_tester_telemetry(record, &seconds)),
        (usage_key, usage),
        ("worker_streams", streams),
        ("updated_at", completed_at),
    ] {
        set(&mut next, key, value);
    }
    let readings = match record.get("usage") {
        Some(block @ Value::Dict(_)) => {
            let last = last_readings(result);
            let block = usage_end_fields(block, &dict(vec![]), &Value::Dict(last.clone()));
            set(&mut next, "usage", block);
            let readings = last.into_iter().map(|(_, reading)| reading);
            Some(Value::List(readings.collect()))
        }
        _ => None,
    };
    let worker_state = next.get("worker_state").and_then(|it| it.get("state"));
    if worker_state != Some(&string(ENDED)) {
        set_worker_state(&mut next, ENDED, &dict(vec![]), site.clock);
    }
    set(&mut next, "status", string(STATUS_COMPLETED));
    let code = result.returncode;
    let code = code.map_or(Value::None, |code| Value::int(code.into()));
    let details = dict(vec![
        ("outcome", string(result.outcome)),
        ("exit_code", code),
    ]);
    let root = site.runtime_root;
    persist(root, &id, &mut next, "completed", &details, site.clock)?;
    *record = next;
    Ok(readings)
}

/// The last reading of each usage window that Codex left in its session files, by the window.
pub(super) fn last_readings(result: &WorkerResult) -> Fields {
    let diagnosis = result.stream_diagnosis.as_ref();
    let Some(Value::List(readings)) = diagnosis.and_then(|it| it.get("readings")) else {
        return Vec::new();
    };
    let mut last = dict(vec![]);
    for reading in readings {
        if let Some(Value::Str(window)) = reading.get("window") {
            set(&mut last, window, reading.clone());
        }
    }
    match last {
        Value::Dict(last) => last,
        _ => Vec::new(),
    }
}

/// Brings the job of a review by Codex whose Controller was lost to its end, from the stage that its
/// record is at. Its processes are ended, the copy of the credentials and the clone go, and the
/// Workflow never gets the verdict again.
///
/// An error of [`end_group`] comes before anything is written.
pub fn reconcile_codex_review(
    site: &Site,
    record: &Value,
    processes: &JobProcesses,
) -> Result<Value> {
    end_group(record, processes, site)?;
    settle_credentials(record, site.runtime_root)?;
    let id = job_id(record)?;
    let block = required(record, "codex_review")?;
    let ending = recover(site.runtime_root, &id, block, RecoveryPath::Resume)?;
    end_job(site, record, &ending, Some("reconciled"), true)
}
