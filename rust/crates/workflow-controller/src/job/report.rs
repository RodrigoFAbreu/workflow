//! The job that reports a pull request: at the Workflow's gate for it, the Controller asks the forge
//! and hands the answer, as it came, to the Workflow.
//!
//! The job has one record, written at its end. Before it there is only the file that the Workflow was
//! given, `jobs/<job_id>/pr-review-result.json`. After a stop between the two the next step asks
//! again, and the Workflow takes the same report once.

use std::path::Path;
use std::time::{Duration, Instant};

use workflow_core::pyfmt::os::path_text;
use workflow_platform::process::Interrupts;

use super::events::of_branch;
use super::own_job::{own_action, tell_end};
use super::record::{
    final_event, human_gate_dict, identity_block, now, optional, persist, protocol_block,
    protocol_gate_block, set,
};
use super::{
    admitted_digests, binding_events, dict, pending_seconds, python_error, stored_job_records,
    string, text, JobError, NewJobId, PreState, Result, RunRecord, Writer, STATUS_FINISHED,
    STATUS_GATE_BLOCKED,
};
use crate::decision::Decision;
use crate::errors::ControllerError;
use crate::forge::{Forge, ForgeFailure};
use crate::gitrepo::common_dir;
use crate::managed_repo::ManagedRepository;
use crate::milestone_branch::{
    self, keyboard_interrupt, poll_waitable, BranchError, Context, Wait, WaitError,
    WaitInterrupted, WaitSeams,
};
use crate::pr_report::{self, NO_WAIT};
use crate::protocol;
use crate::protocol_decision::{gate_for, is_stale, Item, Repo};
use crate::runtime;
use crate::target_state::WorkItemView;
use crate::value::{dumps_with, DumpOptions, LoadsError, Value};

/// The `selected_action.command` of a report. It is a step of the Controller, not a command of the
/// Workflow.
pub const PR_REPORT_COMMAND: &str = "pr.report";

/// The report at one gate.
#[derive(Clone, Copy)]
pub struct ReportStep<'a, 'c> {
    pub writer: Writer<'a>,
    pub work_item: &'a WorkItemView,
    /// The gate, for which [`pr_report_row`] gave `row`.
    pub decision: &'a Decision,
    pub row: &'a str,
    pub pre_state: &'a PreState,
    /// The forge, the time, and how long to wait for pending checks.
    pub ctx: &'a Context<'c>,
    /// `None` sleeps until a Ctrl-C, on the real time.
    pub seams: &'a WaitSeams<'a>,
    pub new_job_id: &'a NewJobId<'a>,
    /// The time in nanoseconds since 1970.
    pub now_ns: fn() -> u64,
    pub interrupts: &'a Interrupts,
}

/// Why a report step has no record.
#[derive(Clone, Debug)]
pub enum ReportError {
    Job(JobError),
    /// A Ctrl-C while the step waited for the checks.
    WaitInterrupted(WaitInterrupted),
}

impl<E: Into<JobError>> From<E> for ReportError {
    fn from(error: E) -> Self {
        ReportError::Job(error.into())
    }
}

/// The row of `decision` when it is a gate at which the Controller reports the pull request: the gate
/// waits for just that report, and the acceptance needs no person.
pub fn pr_report_row(decision: &Decision) -> Option<&str> {
    let info = decision.protocol.as_ref()?;
    let is = |value: Option<&Value>, wanted: &str| matches!(value, Some(Value::Str(text)) if text == wanted);
    let document = &info.document;
    let policy = document.get("policy");
    let policy = |key| policy.and_then(|policy| policy.get(key));
    let is_here = info.disposition == "external_gate"
        && info.action_id.as_deref() == Some(pr_report::REPORT_ACTION_ID)
        && is(document.get("satisfied_by"), pr_report::REPORT_SATISFIED_BY)
        && pr_report::REPORT_ROWS.contains(&info.row.as_str())
        && is(policy("gate"), "acceptance")
        && is(policy("mode"), "automatic");
    is_here.then_some(info.row.as_str())
}

/// The commit whose pull request the Workflow asks about.
fn anchor_commit(item: &WorkItemView) -> Result<Option<String>> {
    let (approval, head) = (&item.technical_approval, &item.reviewed_implementation_head);
    pr_report::anchor_commit(Some(approval), Some(head)).map_err(JobError::Raised)
}

/// The number of the pull request in the binding `record`; `None` when it has none.
fn pull_request(record: &Value) -> Option<&Value> {
    let number = record.get("pr")?.get("number")?;
    (!matches!(number, Value::None)).then_some(number)
}

/// What the next step does at the gate `decision`: the pull request and the commit that it asks about,
/// whether pending checks can hold the report, and the digest of the last one. `None` when it reports
/// nothing. This only reads, and asks no forge.
pub fn pr_report_forecast(
    runtime_root: &Path,
    repo: &ManagedRepository,
    work_item: Option<&WorkItemView>,
    decision: &Decision,
) -> Result<Option<Value>> {
    let (Some(row), Some(item)) = (pr_report_row(decision), work_item) else {
        return Ok(None);
    };
    let Some(commit) = anchor_commit(item)? else {
        return Ok(None);
    };
    let folder = common_dir(&repo.root, None).map_err(of_branch)?;
    let key = milestone_branch::repo_key(&folder).map_err(of_branch)?;
    let id = &item.work_item_id;
    let binding = milestone_branch::read_record(runtime_root, &key, id).map_err(of_branch)?;
    let Some(number) = binding.as_ref().and_then(pull_request) else {
        return Ok(None);
    };
    let last = last_reported_sha(runtime_root, &path_text(&repo.root), id);
    Ok(Some(dict(vec![
        ("row", string(row)),
        ("queried_commit", string(commit)),
        ("pull_request", number.clone()),
        ("waits", Value::Bool(row == pr_report::ROW_EVIDENCE_NEEDED)),
        ("last_report", optional(last.as_deref())),
    ])))
}

/// The digest of what the last report of the work item sent. A record with other fields than a report
/// has is passed over.
pub fn last_reported_sha(
    runtime_root: &Path,
    target_repo: &str,
    work_item_id: &str,
) -> Option<String> {
    let mut best: Option<((String, String), String)> = None;
    for record in stored_job_records(runtime_root) {
        let is = |value: Option<&Value>, wanted: &str| matches!(value, Some(Value::Str(text)) if text == wanted);
        let report = |key| record.get("pr_report").and_then(|report| report.get(key));
        let Some(Value::Str(sha)) = report("raw_sha256") else {
            continue;
        };
        if !is(record.get("kind"), pr_report::JOB_KIND)
            || !is(record.get("target_repo"), target_repo)
            || !is(record.get("work_item_id"), work_item_id)
            || !is(report("outcome"), pr_report::REPORTED)
        {
            continue;
        }
        // A value that was read from a file always has a text.
        let shown = |key| text(record.get(key).unwrap_or(&Value::None)).unwrap_or_default();
        let key = (shown("created_at"), shown("job_id"));
        if best.as_ref().is_none_or(|(known, _)| key > *known) {
            best = Some((key, sha.clone()));
        }
    }
    best.map(|(_, sha)| sha)
}

/// One question to the forge, and what came of it.
struct Attempt {
    /// One of [`pr_report::OUTCOMES`].
    outcome: &'static str,
    detail: String,
    raw_sha256: Option<String>,
    wait: pr_report::Wait,
    /// The job that the Workflow was told of.
    job_id: Option<String>,
    /// Where the Workflow keeps the report.
    stored: Value,
    /// The code and the message of the Workflow's refusal.
    refusal: Option<(String, String)>,
    phase_after: Option<String>,
}

impl Attempt {
    fn new(outcome: &'static str, detail: impl Into<String>) -> Self {
        Attempt {
            outcome,
            detail: detail.into(),
            raw_sha256: None,
            wait: NO_WAIT,
            job_id: None,
            stored: Value::None,
            refusal: None,
            phase_after: None,
        }
    }

    fn refused(code: impl Into<String>, message: &str) -> Self {
        Attempt {
            refusal: Some((code.into(), message.to_owned())),
            ..Attempt::new(pr_report::REFUSED, message)
        }
    }

    fn refused_by(error: &ControllerError) -> Self {
        Attempt::refused(error.kind.class_name(), &error.message)
    }
}

/// What a report asks, and where.
struct Question<'a, 'c> {
    step: &'a ReportStep<'a, 'c>,
    forge: Box<dyn Forge + 'c>,
    commit: String,
    /// The repository at the forge.
    repository: String,
}

impl Question<'_, '_> {
    /// Asks once, and reports the answer unless the last report said the same or its checks are to be
    /// waited for.
    fn ask(&self) -> Result<Attempt> {
        let step = self.step;
        step.interrupts.check()?;
        let raw = match self.forge.query_pull_requests(&self.commit) {
            Ok(raw) => raw,
            Err(ForgeFailure::Refused(error)) => {
                // A Ctrl-C reaches the program too, and then it is why it failed.
                step.interrupts.check()?;
                return Ok(Attempt::new(pr_report::FORGE_UNAVAILABLE, error.message));
            }
            Err(error) => return Err(of_branch(error)),
        };
        let attempt = self.report(&raw)?;
        Ok(Attempt {
            raw_sha256: Some(pr_report::raw_sha256(&raw)),
            ..attempt
        })
    }

    fn report(&self, raw: &str) -> Result<Attempt> {
        let ReportStep {
            writer,
            work_item,
            decision,
            row,
            ctx,
            interrupts,
            ..
        } = *self.step;
        let unreadable = |message| python_error("ValueError", message);
        let records = pr_report::records_of(raw);
        let records =
            records.map_err(|error: LoadsError| unreadable(error.message().to_owned()))?;
        if records.is_some_and(|records| records.is_empty()) {
            let detail = format!("no pull request carries {}", self.commit);
            return Ok(Attempt::new(pr_report::NO_PULL_REQUEST, detail));
        }
        let info = decision.protocol.as_ref();
        let reason = info.and_then(|info| info.document.get("reason")?.get("text"));
        let reason = match reason {
            Some(Value::Str(text)) => text,
            _ => "",
        };
        let wait = pr_report::pending_checks(raw, Some(row), reason).map_err(unreadable)?;
        if wait.applies {
            return Ok(Attempt {
                wait,
                ..Attempt::new(pr_report::PENDING, pr_report::pending_text(wait, ""))
            });
        }
        let (root, item) = (writer.repo.root.as_path(), work_item.work_item_id.as_str());
        let last = last_reported_sha(writer.runtime_root, &path_text(root), item);
        if pr_report::is_unchanged(raw, last.as_deref()) {
            let detail = "the query output equals what the last report sent";
            return Ok(Attempt::new(pr_report::UNCHANGED, detail));
        }
        let digests = admitted_digests(&Repo::from(writer.repo));
        let options = protocol::Options {
            expected_digests: digests.as_ref(),
            ..protocol::Options::new(interrupts)
        };
        if let Some(identity) = info.and_then(|info| info.state_identity.as_deref()) {
            match protocol::next_action(root, Some(item), Some(identity), options) {
                Ok(_) => {}
                Err(JobError::Refused(error)) if is_stale(&error) => {
                    let detail = "the Workflow state changed before the report";
                    return Ok(Attempt::new(pr_report::STALE, detail));
                }
                Err(JobError::Refused(error)) => return Ok(Attempt::refused_by(&error)),
                Err(error) => return Err(error),
            }
        }
        let job_id = (self.step.new_job_id)().map_err(JobError::Raised)?;
        let run_ref = format!("controller:{job_id}");
        let fetched_at = (ctx.clock)();
        let version = &writer.identity.version;
        let block =
            pr_report::forge_block(&self.repository, &self.commit, raw, &fetched_at, version);
        let document = pr_report::input_document(&block, &run_ref);
        let document = dumps_with(&document, &DumpOptions::INDENT2_SORTED);
        let document = document.map_err(JobError::Raised)?;
        let rel = format!("jobs/{job_id}/pr-review-result.json");
        let path = runtime::write_bytes(writer.runtime_root, rel, document.as_bytes())?;
        let kind = protocol::PR_REVIEW_RESULT_KIND;
        let run_ref = Some(run_ref.as_str());
        let answer =
            match protocol::record_external_result(root, item, kind, &path, run_ref, options) {
                Ok(answer) => answer,
                Err(JobError::Refused(error)) => {
                    return Ok(Attempt {
                        job_id: Some(job_id),
                        ..Attempt::refused_by(&error)
                    })
                }
                Err(error) => return Err(error),
            };
        if let Some(refusal) = answer.refusal {
            return Ok(Attempt {
                job_id: Some(job_id),
                ..Attempt::refused(refusal.code, &refusal.message)
            });
        }
        Ok(Attempt {
            job_id: Some(job_id),
            stored: dict(vec![
                ("pr_review", optional(answer.stage.as_deref())),
                ("slot", optional(answer.slot.as_deref())),
                ("fact_id", optional(answer.fact_id.as_deref())),
            ]),
            phase_after: answer.basis.map(|basis| basis.phase),
            ..Attempt::new(pr_report::REPORTED, "reported")
        })
    }
}

/// The code and the words of the gate at which a step stops that reported nothing: what it did, then
/// the Workflow's own gate. `None` for a report that the Workflow took.
fn stop(attempt: &Attempt, required: &str) -> Option<(&'static str, String)> {
    let detail = &attempt.detail;
    let (code, words) = match attempt.outcome {
        pr_report::REPORTED => return None,
        pr_report::UNCHANGED => (
            pr_report::GATE_UNCHANGED,
            "reported; the report changed nothing -- the pull request's state is as the Workflow \
             already holds it"
                .to_owned(),
        ),
        pr_report::PENDING => (pr_report::GATE_CHECKS_PENDING, detail.clone()),
        pr_report::NO_PULL_REQUEST => (
            pr_report::GATE_NO_PULL_REQUEST,
            format!("nothing was reported: {detail}"),
        ),
        pr_report::FORGE_UNAVAILABLE => (
            pr_report::GATE_FORGE_UNAVAILABLE,
            format!("nothing was reported: the query could not be answered ({detail})"),
        ),
        pr_report::STALE => (
            pr_report::GATE_STALE,
            "nothing was reported: the Workflow state changed first; the next step re-decides"
                .to_owned(),
        ),
        _ => {
            let (code, message) = attempt.refusal.clone().unwrap_or_default();
            let words =
                format!("the Workflow refused the report ({code}: {message}); nothing was written");
            (pr_report::GATE_REFUSED, words)
        }
    };
    Some((code, format!("{words}. The Workflow's gate: {required}")))
}

fn to_branch(error: JobError) -> BranchError {
    match error {
        JobError::Refused(error) => error.into(),
        JobError::Raised(error) => error.into(),
        JobError::Interrupted => keyboard_interrupt(),
    }
}

/// `binding["repository"]["forge_repository"]`
fn forge_repository(binding: &Value) -> Result<String> {
    let found = binding.get("repository");
    match found.and_then(|repository| repository.get("forge_repository")) {
        Some(Value::Str(name)) => Ok(name.clone()),
        Some(other) => {
            let message = format!("forge_repository must be str, not {}", other.type_name());
            Err(python_error("TypeError", message))
        }
        None => Err(python_error("KeyError", "'forge_repository'")),
    }
}

/// Reports the pull request at the gate `step.decision` and returns the job's record: `FINISHED` for a
/// report that the Workflow took, else `GATE_BLOCKED`. While its checks are pending the forge is asked
/// again, for as long as the context waits. `None` when no pull request or no commit is known; then
/// the gate stays what it is.
pub fn run_pr_report(
    step: &ReportStep<'_, '_>,
    run: Option<&mut RunRecord<'_>>,
) -> Result<Option<Value>, ReportError> {
    let ReportStep {
        writer,
        work_item,
        ctx,
        seams,
        ..
    } = *step;
    let root = writer.repo.root.as_path();
    let id = &work_item.work_item_id;
    let folder = common_dir(root, ctx.runner.as_deref()).map_err(of_branch)?;
    let key = milestone_branch::repo_key(&folder).map_err(of_branch)?;
    let binding = milestone_branch::read_record(writer.runtime_root, &key, id);
    let Some(binding) = binding.map_err(of_branch)? else {
        return Ok(None);
    };
    let (Some(number), Some(commit)) = (pull_request(&binding), anchor_commit(work_item)?) else {
        return Ok(None);
    };
    let repository = forge_repository(&binding)?;
    let question = Question {
        step,
        forge: ctx.forge(&repository).map_err(of_branch)?,
        commit,
        repository,
    };
    let start = Instant::now();
    let sleep = |seconds| {
        let slept = step.interrupts.sleep(Duration::from_secs_f64(seconds));
        slept.map_err(|_| keyboard_interrupt())
    };
    let monotonic = || start.elapsed().as_secs_f64();
    let wait = Wait {
        wait_seconds: ctx.wait_seconds,
        poll_seconds: ctx.poll_seconds,
        clock: &*ctx.clock,
        on_wait: seams.on_wait.unwrap_or(&|_, _| {}),
        sleep: seams.sleep.unwrap_or(&sleep),
        monotonic: seams.monotonic.unwrap_or(&monotonic),
    };
    let is_pending = |attempt: &Attempt| {
        let is_pending = attempt.outcome == pr_report::PENDING;
        is_pending.then(|| pr_report::GATE_CHECKS_PENDING.to_owned())
    };
    let again = || question.ask().map_err(to_branch);
    let last = match poll_waitable(question.ask()?, again, is_pending, &wait) {
        Ok(last) => last,
        Err(WaitError::Interrupted(wait)) => return Err(ReportError::WaitInterrupted(wait)),
        Err(WaitError::Raised(error)) => return Err(of_branch(error).into()),
    };
    let report = report_block(&question, &last, number, || {
        let events = binding_events(writer.runtime_root, &key, &binding)?;
        Ok(pending_seconds(&events, Some(&(ctx.clock)())))
    })?;
    Ok(Some(write_record(step, last, report, run)?))
}

/// The `pr_report` block. `pending` tells for how long the checks are pending.
fn report_block(
    question: &Question<'_, '_>,
    last: &Attempt,
    number: &Value,
    pending: impl FnOnce() -> Result<Option<i64>>,
) -> Result<Value> {
    let step = question.step;
    let wait = match last.outcome == pr_report::PENDING {
        true => dict(vec![
            ("checks_empty", Value::Bool(last.wait.empty)),
            ("waited", Value::Bool(step.ctx.wait_seconds > 0)),
            (
                "pending_seconds",
                pending()?.map_or(Value::None, Value::int),
            ),
        ]),
        false => Value::None,
    };
    let refusal = last
        .refusal
        .as_ref()
        .map(|(code, message)| dict(vec![("code", string(code)), ("message", string(message))]));
    Ok(dict(vec![
        ("outcome", string(last.outcome)),
        ("row", string(step.row)),
        ("queried_commit", string(&question.commit)),
        ("repository", string(&question.repository)),
        ("pull_request", number.clone()),
        ("raw_sha256", optional(last.raw_sha256.as_deref())),
        ("detail", string(&last.detail)),
        ("wait", wait),
        ("result", last.stored.clone()),
        ("refusal", refusal.unwrap_or(Value::None)),
    ]))
}

/// The one write of the job.
fn write_record(
    step: &ReportStep<'_, '_>,
    last: Attempt,
    report: Value,
    mut run: Option<&mut RunRecord<'_>>,
) -> Result<Value> {
    let ReportStep {
        writer,
        work_item,
        decision,
        ..
    } = *step;
    let job_id = match &last.job_id {
        Some(job_id) => job_id.clone(),
        None => (step.new_job_id)().map_err(JobError::Raised)?,
    };
    let created_at = now(writer.clock);
    let required = decision.gate.as_ref();
    let required = required.map_or("", |gate| gate.what_is_required.as_str());
    let stop = stop(&last, required)
        .map(|(code, words)| {
            let (repo, item) = (Repo::from(writer.repo), Item::from(work_item));
            gate_for(&repo, Some(item), decision, code, &words, &[])
        })
        .transpose()?;
    let status = match stop {
        None => STATUS_FINISHED,
        Some(_) => STATUS_GATE_BLOCKED,
    };
    let gate = stop.as_ref().and_then(|stop| stop.gate.as_ref());
    let info = decision.protocol.as_ref().ok_or_else(|| {
        let message = "'NoneType' object has no attribute 'document'";
        python_error("AttributeError", message)
    })?;
    let mut record = identity_block(
        writer.repo,
        writer.identity,
        Some(&work_item.work_item_id),
        &decision.observed_phase,
        &job_id,
    );
    let details = |key| (key, report.get(key).cloned().unwrap_or(Value::None));
    let details = dict(vec![details("outcome"), details("raw_sha256")]);
    let details = dict(vec![("pr_report", details)]);
    for (key, value) in [
        ("kind", string(pr_report::JOB_KIND)),
        ("pre_state", step.pre_state.to_record()),
        (
            "selected_action",
            own_action(pr_report::JOB_KIND, PR_REPORT_COMMAND, decision),
        ),
        ("status", string(status)),
        (
            "human_gate_pending",
            gate.map_or(Value::None, human_gate_dict),
        ),
        ("handoff_pending", Value::Bool(false)),
        ("protocol", protocol_block(info, (step.now_ns)())?),
        ("pr_report", report),
        ("created_at", created_at.clone()),
        ("updated_at", created_at),
    ] {
        set(&mut record, key, value);
    }
    match &stop {
        None => {
            set(&mut record, "transition_verified", Value::Bool(true));
            let after = optional(last.phase_after.as_deref());
            set(&mut record, "observed_phase_after", after);
        }
        Some(stop) => {
            if let Some(block) = protocol_gate_block(stop) {
                set(&mut record, "protocol_gate", block);
            }
        }
    }
    if let Some(run) = &mut run {
        set(&mut record, "run_id", string(run.run_id()));
        run.job_started(&job_id);
    }
    let event = final_event(status);
    let runtime_root = writer.runtime_root;
    persist(
        runtime_root,
        &job_id,
        &mut record,
        &event,
        &details,
        writer.clock,
    )?;
    tell_end(&job_id, status, &record, run);
    Ok(record)
}
