//! What the jobs have in common in which the Controller itself acts at an external gate: the external
//! review and the functional test.
//!
//! The record of such a job is written at these points, and a stop between any two leaves what the one
//! before says:
//!
//! 1. `PLANNED`, when the budget admitted the job;
//! 2. `LAUNCHED`, when the gate was seen to be still the Workflow's answer, and before the start;
//! 3. the process, straight after the start;
//! 4. the end. It is one write, and only then come the account of the budget and the run's record.
//!
//! A block of its own in the record, `review` or `functional`, says how far the job came.

use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{path_text, py_join};
use workflow_platform::process::Interrupts;

use super::notices::notify_job_record;
use super::record::{final_event, identity_block, now, persist, set};
use super::{
    dict, reservation_seconds, review_usage_field, string, strings, usage_end_fields,
    usage_start_block, Accounts, EndReadings, JobError, PreState, Result, RunRecord, UsageHold,
    UsageTicker, Writer, REVIEW_SCHEMA_VERSION, STATUS_FAILED, STATUS_LAUNCHED, STATUS_PLANNED,
    TERMINAL_STATUSES, WORKER_NOT_STARTED_CODE,
};
use crate::decision::Decision;
use crate::errors::ErrorKind;
use crate::protocol_decision::{self, Repo, DECISION_STALE_AT_LAUNCH, DECISION_UNSTABLE};
use crate::review::{LaunchResult, ReviewError, ReviewHarness};
use crate::route_select::Admission;
use crate::routing::ResolvedRoute;
use crate::runtime::Raised;
use crate::telemetry;
use crate::usage;
use crate::value::Value;
use crate::worker::{capture_worker_process, PROC};

/// Asks the usage budget of a provider for a job on this route.
pub type UsageGate<'a> =
    dyn FnMut(&ResolvedRoute, &'static str) -> Result<Admission<UsageHold>> + 'a;

/// Makes the id of a new job, see [`new_job_id`](super::new_job_id).
pub type NewJobId<'a> = dyn Fn() -> Result<String, WorkflowError> + 'a;

/// An error of a launch as one of a job.
pub(super) fn of_review(error: ReviewError) -> JobError {
    match error {
        ReviewError::Raised(error) => error.into(),
        ReviewError::Interrupted => JobError::Interrupted,
    }
}

pub(super) fn to_review(error: JobError) -> ReviewError {
    match error {
        JobError::Refused(error) => Raised::Refusal(error).into(),
        JobError::Raised(error) => Raised::Exception(error).into(),
        JobError::Interrupted => ReviewError::Interrupted,
    }
}

/// `selected_action` of a step that the Controller takes itself instead of starting a worker.
pub(super) fn own_action(kind: &str, command: &str, decision: &Decision) -> Value {
    dict(vec![
        ("kind", string(kind)),
        ("command", string(command)),
        ("task_addendum", Value::None),
        ("automatic", Value::Bool(false)),
        ("declined", Value::Bool(false)),
        ("reason", string(&decision.reason)),
        (
            "evidence",
            strings(decision.evidence.iter().map(String::as_str)),
        ),
    ])
}

/// `value` when it is a list, or none of its items.
pub(super) fn items(value: Option<&Value>) -> &[Value] {
    match value {
        Some(Value::List(items)) => items,
        _ => &[],
    }
}

/// The last of the readings for each window, by window.
fn by_window(readings: Option<&Value>) -> Value {
    let mut found = dict(Vec::new());
    for reading in items(readings) {
        if let Some(Value::Str(window)) = reading.get("window") {
            set(&mut found, window, reading.clone());
        }
    }
    found
}

/// `fields` put over `block`: a known name keeps its place.
pub(super) fn merged(mut block: Value, fields: Value) -> Value {
    if let Value::Dict(fields) = fields {
        for (key, value) in fields {
            set(&mut block, &key, value);
        }
    }
    block
}

/// A fact of a launch; `None` for one that it did not leave.
pub(super) fn fact(out: &LaunchResult, name: &str) -> Value {
    out.get(name).cloned().unwrap_or(Value::None)
}

/// What the first record of a job says.
pub(super) struct Planned<'a> {
    pub kind: &'static str,
    pub work_item_id: &'a str,
    pub decision: &'a Decision,
    pub pre_state: &'a PreState,
    pub selected_action: Value,
    pub lifecycle_lock: &'a Path,
    pub worker_route: Value,
    /// The blocks after the route, the job's own one among them.
    pub blocks: Vec<(&'static str, Value)>,
}

/// The first record of a job, which was made at `created_at`.
pub(super) fn planned_record(
    writer: &Writer<'_>,
    job_id: &str,
    planned: Planned<'_>,
    created_at: Value,
) -> Value {
    let mut record = identity_block(
        writer.repo,
        writer.identity,
        Some(planned.work_item_id),
        &planned.decision.observed_phase,
        job_id,
    );
    let lock = string(path_text(planned.lifecycle_lock));
    let fields = [
        ("schema_version", Value::int(REVIEW_SCHEMA_VERSION)),
        ("kind", string(planned.kind)),
        ("pre_state", planned.pre_state.to_record()),
        ("selected_action", planned.selected_action),
        ("status", string(STATUS_PLANNED)),
        ("human_gate_pending", Value::None),
        ("handoff_pending", Value::Bool(false)),
        ("lifecycle_lock", dict(vec![("path", lock)])),
        ("worker_route", planned.worker_route),
    ];
    let times = [
        ("created_at", created_at.clone()),
        ("updated_at", created_at),
    ];
    for (key, value) in fields.into_iter().chain(planned.blocks).chain(times) {
        set(&mut record, key, value);
    }
    record
}

/// The end of a job, except for what the launch left.
pub(super) struct Ending {
    pub status: &'static str,
    /// New fields of the job's own block.
    pub fields: Value,
    pub evidence: Option<Value>,
    /// The phase after a result that the Workflow recorded; `None` for every other end.
    pub recorded: Option<Value>,
    /// In place of the status's own event.
    pub event: Option<&'static str>,
}

impl Ending {
    pub fn new(status: &'static str, fields: Value, evidence: Vec<(&str, Value)>) -> Self {
        Ending {
            status,
            fields,
            evidence: Some(dict(evidence)),
            recorded: None,
            event: None,
        }
    }

    /// The end of a job that the gate no longer asks for, or that nobody could ask about.
    fn not_started(evidence: Vec<(&str, Value)>) -> Self {
        let fields = dict(vec![
            ("not_started", Value::Bool(true)),
            ("outcome", string("stale")),
        ]);
        Ending {
            event: Some("worker_not_started"),
            ..Ending::new(STATUS_FAILED, fields, evidence)
        }
    }
}

/// The last record of a job while it is made.
pub(super) struct Ended {
    pub record: Value,
    status: &'static str,
    event: String,
    /// Whether the program was started. Then the run was paid for, whatever came of it.
    pub is_started: bool,
    /// How long the run took.
    pub seconds: Option<i64>,
}

/// What the last look at the gate before the start says.
pub(super) enum Gate {
    Current,
    /// It is no longer the Workflow's answer: the job ends here.
    Stale(Ending),
    /// The Workflow could not be asked. The job ends here, and then the error is given back.
    Unknown(Ending, JobError),
}

pub(super) struct OwnJob<'a> {
    pub writer: Writer<'a>,
    /// The time of the usage budget.
    pub now: fn() -> f64,
    pub job_id: &'a str,
    /// The name of the job's own block.
    pub block: &'static str,
    /// The record as it is on disk, once it is there.
    pub record: Value,
}

impl OwnJob<'_> {
    /// After an error the record is as it was, here and on disk.
    fn write(&mut self, mut record: Value, event: &str, details: &Value) -> Result<()> {
        let (root, clock) = (self.writer.runtime_root, self.writer.clock);
        persist(root, self.job_id, &mut record, event, details, clock)?;
        self.record = record;
        Ok(())
    }

    /// Ties the reservation to the job and writes its first record. When that fails and there is no
    /// record, the reservation is given back.
    pub fn plan(
        &mut self,
        token: Option<&str>,
        controller_settings: Option<&Value>,
        command: &str,
        run: Option<&mut RunRecord<'_>>,
    ) -> Result<()> {
        let planned = self.write_planned(token, controller_settings, command, run);
        let root = self.writer.runtime_root;
        let file = py_join(root, Path::new(&format!("jobs/{}.json", self.job_id)));
        if let (Err(_), Some(token), Err(_)) = (&planned, token, file.symlink_metadata()) {
            let completion = usage::Completion {
                end_readings: &Value::None,
                outcome: usage::OUTCOME_NOT_STARTED,
                now: &Value::Float((self.now)()),
                usage_block: &Value::None,
                stream_start: &Value::None,
            };
            // The first error is the one to report.
            let _ = usage::complete(root, token, completion);
        }
        planned
    }

    fn write_planned(
        &mut self,
        token: Option<&str>,
        controller_settings: Option<&Value>,
        command: &str,
        run: Option<&mut RunRecord<'_>>,
    ) -> Result<()> {
        let mut record = self.record.clone();
        if let Some(run) = &run {
            set(&mut record, "run_id", string(run.run_id()));
        }
        if let Some(settings) = controller_settings {
            set(&mut record, "controller_settings", settings.clone());
        }
        if let Some(token) = token {
            let root = self.writer.runtime_root;
            usage::bind_job(root, token, self.job_id, &Value::Float((self.now)()))?;
            set(&mut record, "usage", usage_start_block(root, token)?);
        }
        if let Some(run) = run {
            run.job_started(self.job_id);
        }
        let details = dict(vec![("command", string(command))]);
        self.write(record, "planned", &details)
    }

    /// Looks at the gate for the last time before the start of the `program`, as a message names it.
    pub fn check_gate(
        &self,
        decision: &Decision,
        program: &str,
        interrupts: &Interrupts,
    ) -> Result<Gate> {
        let repo = &Repo::from(self.writer.repo);
        let currency = match protocol_decision::check_currency(repo, decision, None, interrupts) {
            Ok(currency) => currency,
            Err(JobError::Refused(error)) => {
                // A release that changed is an answer of the check.
                let message = match error.kind.is_a(ErrorKind::WorkflowReleaseChangedError) {
                    true => error.message.as_str(),
                    false => "the currency check could not run",
                };
                let ending = Ending::not_started(vec![
                    ("code", string(WORKER_NOT_STARTED_CODE)),
                    ("message", string(message)),
                ]);
                return Ok(Gate::Unknown(ending, JobError::Refused(error)));
            }
            Err(error) => return Err(error),
        };
        if currency.current {
            return Ok(Gate::Current);
        }
        let message = format!(
            "the gate was no longer the Workflow's answer immediately before the {program} ({}); \
             nothing was started, and the next run re-decides",
            currency.reason.unwrap_or("None")
        );
        Ok(Gate::Stale(Ending::not_started(vec![
            ("code", string(DECISION_STALE_AT_LAUNCH)),
            ("gate", string(DECISION_UNSTABLE)),
            ("message", string(message)),
            ("evidence", currency.evidence()),
        ])))
    }

    /// Says that the program is about to start. From here on the job counts as started, until its end
    /// says otherwise.
    pub fn write_launched(&mut self) -> Result<()> {
        let clock = self.writer.clock;
        let mut record = self.record.clone();
        set(&mut record, "status", string(STATUS_LAUNCHED));
        set(&mut record, "ownership_tag", string(self.job_id));
        set(&mut record, "updated_at", now(clock));
        let launched = dict(vec![
            ("launched", Value::Bool(true)),
            ("launched_at", now(clock)),
        ]);
        let block = self.own_block();
        set(&mut record, self.block, merged(block, launched));
        self.write(record, "launched", &Value::None)
    }

    pub fn own_block(&self) -> Value {
        self.record.get(self.block).cloned().unwrap_or(Value::None)
    }

    /// Renews the reservation `token` once it is started.
    pub fn ticker(&self, token: Option<String>) -> Result<Option<UsageTicker>> {
        let ticker = |token| {
            let seconds = reservation_seconds(&self.record);
            let root = self.writer.runtime_root;
            UsageTicker::new(root, &string(token), &seconds, self.now)
        };
        token.map(ticker).transpose()
    }

    /// Names the process that was started, so that a later Controller can look for it.
    pub fn name_process(&mut self, pid: i32, pgid: i32) -> Result<()> {
        let mut record = self.record.clone();
        let process = capture_worker_process(Path::new(PROC), pid);
        set(&mut record, "worker_process", process.to_dict());
        set(&mut record, "updated_at", now(self.writer.clock));
        let details = dict(vec![
            ("pid", Value::int(pid.into())),
            ("pgid", Value::int(pgid.into())),
        ]);
        self.write(record, "worker_spawned", &details)
    }

    /// Whether the end of the job is on disk. It is written once.
    pub fn has_ended(&self) -> bool {
        matches!(self.record.get("status"), Some(Value::Str(status))
            if TERMINAL_STATUSES.contains(&status.as_str()))
    }

    /// The last record with what `ending` says. Nothing is written yet.
    pub fn ended(&self, ending: Ending) -> Ended {
        let mut record = self.record.clone();
        let block = merged(self.own_block(), ending.fields);
        let updated_at = now(self.writer.clock);
        let is = |key, wanted| block.get(key) == Some(&Value::Bool(wanted));
        let is_started = is("launched", true) && !is("not_started", true);
        let launched_at = block.get("launched_at").unwrap_or(&Value::None);
        let seconds = telemetry::seconds_between(launched_at, &updated_at);
        set(&mut record, "status", string(ending.status));
        let is_recorded = Value::Bool(ending.recorded.is_some());
        set(&mut record, "transition_verified", is_recorded);
        let after = ending.recorded.unwrap_or(Value::None);
        set(&mut record, "observed_phase_after", after);
        set(&mut record, self.block, block);
        set(&mut record, "updated_at", updated_at);
        if let Some(evidence) = ending.evidence {
            set(&mut record, "reconciliation_evidence", evidence);
        }
        let event = ending.event.map(str::to_owned);
        Ended {
            record,
            status: ending.status,
            event: event.unwrap_or_else(|| final_event(ending.status)),
            is_started,
            seconds,
        }
    }

    /// The one write that ends the job. Then the budget is settled and the run told. The event has the
    /// fields `details` of the job's own block.
    pub fn end(
        &mut self,
        ended: Ended,
        out: &LaunchResult,
        details: [&str; 3],
        run: Option<&mut RunRecord<'_>>,
    ) -> Result<Value> {
        let Ended {
            mut record,
            status,
            event,
            is_started,
            ..
        } = ended;
        let block = record.get(self.block).unwrap_or(&Value::None);
        let details = details.map(|key| (key, block.get(key).cloned().unwrap_or(Value::None)));
        let details = dict(vec![(self.block, dict(details.to_vec()))]);
        let (first, last) = (
            by_window(out.get("first_readings")),
            by_window(out.get("readings")),
        );
        let usage = record.get("usage").cloned();
        if let Some(usage) = usage.as_ref().filter(|_| is_started) {
            set(&mut record, "usage", usage_end_fields(usage, &first, &last));
        }
        self.write(record, &event, &details)?;
        if usage.is_some() {
            let last = match last {
                Value::Dict(last) => last.into_iter().map(|(_, reading)| reading).collect(),
                _ => Vec::new(),
            };
            let last = Value::List(last);
            let readings = match is_started {
                true => EndReadings {
                    end: &last,
                    first: &first,
                },
                false => EndReadings::OF_THE_RECORD,
            };
            let accounts = Accounts {
                runtime_root: self.writer.runtime_root,
                now: &self.now,
                clock: self.writer.clock,
            };
            let record = self.record.clone();
            self.record = accounts.account(record, readings, &TERMINAL_STATUSES)?;
        }
        tell_end(self.job_id, status, &self.record, run);
        Ok(self.record.clone())
    }
}

impl Ended {
    /// What the run used, when there was one.
    pub fn add_usage(&mut self, harness: &ReviewHarness, out: &LaunchResult, model: &str) {
        if !self.is_started {
            return;
        }
        let wall_ms = self.seconds.map_or(Value::None, |s| Value::int(s * 1000));
        let (key, value) = review_usage_field(harness, out, model, &wall_ms);
        set(&mut self.record, key, value);
    }
}

/// Tells the run, and then the notifier, about the end of a job.
pub(super) fn tell_end(
    job_id: &str,
    status: &str,
    record: &Value,
    run: Option<&mut RunRecord<'_>>,
) {
    let run_id = run.map(|run| {
        run.job_ended(job_id, status);
        run.run_id()
    });
    notify_job_record(record, run_id);
}
