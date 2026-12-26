//! What a job takes from the usage budget: the `usage` block of its record, the renewal of its
//! reservation while the worker runs, and the one charge at its end.
//!
//! A charge is two writes, and the program can end between them:
//!
//! 1. `usage.json`: the reservation goes, and the ledger entry, the spending and the `settled` mark
//!    come, all in one write;
//! 2. the job's record: `accounting` becomes `done`.
//!
//! Only a reservation can be charged, and the first write removes it. So whoever comes after a stop
//! finds either the reservation, and charges it, or none, and only marks the record.
//! [`Accounts::settle`] finds the records by the reservations, and [`Accounts::dispatch`] takes the
//! records whose reservation is gone already.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use workflow_core::clock::Clock;
use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::py_join;

use super::record::{persist, set};
use super::{
    dict, get, read_job_record, string, JobError, Result, FUNCTIONAL_KIND, REVIEW_KIND,
    STATUS_FAILED, STATUS_INTERRUPTED, TERMINAL_STATUSES,
};
use crate::console::Stderr;
use crate::decision::in_set;
use crate::errors::ErrorKind;
use crate::protocol_decision::DECISION_STALE_AT_LAUNCH;
use crate::pynum::Num;
use crate::route_select;
use crate::runtime::{self, Raised};
use crate::usage::{self, ticker, Completion, Settled, FIVE_HOUR, WEEKLY};
use crate::value::Value;

/// The code in the evidence of a job whose worker never started.
pub const WORKER_NOT_STARTED_CODE: &str = "WorkerNotStarted";

/// The figures of a ledger entry that a job's record repeats.
const FIGURES: [&str; 6] = [
    "five_hour",
    "weekly",
    "five_hour_after_reset",
    "weekly_after_reset",
    "charged",
    "delta",
];
/// How long the end of a job waits for a renewal that is under way.
const TICKER_JOIN: Duration = Duration::from_secs(5);

/// The usage budget admits no job now. Nothing was recorded and no worker started.
#[derive(Clone, Debug)]
pub struct UsageHold {
    pub provider: String,
    pub window: String,
    pub percent: Value,
    pub forecast: Value,
    pub resume_at: Value,
    pub reason: String,
    pub waitable: bool,
    pub resets_at: Value,
    pub outstanding: bool,
    /// What the step did to the branch before it was held.
    pub preflight_events: Vec<String>,
    /// A worker ran, met the limit and changed nothing: a message must not say that nothing started.
    /// A hold of the budget never has it.
    pub mid_job: bool,
}

impl UsageHold {
    pub(crate) fn new(hold: usage::Hold, preflight_events: Vec<String>) -> Self {
        UsageHold {
            provider: hold.provider,
            window: hold.window.to_owned(),
            percent: hold.percent,
            forecast: hold.forecast,
            resume_at: hold.resume_at,
            reason: hold.reason,
            waitable: hold.waitable,
            resets_at: hold.resets_at,
            outstanding: hold.outstanding,
            preflight_events,
            mid_job: false,
        }
    }
}

impl route_select::Hold for UsageHold {
    fn waitable(&self) -> bool {
        self.waitable
    }

    fn resume_at(&self) -> Option<f64> {
        Num::from_value(&self.resume_at).and_then(|at| at.to_f64().ok())
    }
}

/// The time of the usage budget, in seconds since 1970.
pub fn usage_now() -> f64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(since) => since.as_secs_f64(),
        Err(before) => -before.duration().as_secs_f64(),
    }
}

/// Whether the record itself shows that its worker never started. Only then is its reservation
/// given back without a charge.
///
/// An ordinary job is `INTERRUPTED` and was never written as launched, or `FAILED` with one of the
/// two codes of a refused start.
pub fn never_launched(record: &Value) -> bool {
    let is = |key: &str, text: &str| matches!(record.get(key), Some(Value::Str(s)) if s == text);
    if is("kind", REVIEW_KIND) {
        return block_never_launched(record.get("review"));
    }
    if is("kind", FUNCTIONAL_KIND) {
        return block_never_launched(record.get("functional"));
    }
    if is("status", STATUS_INTERRUPTED) {
        return record.get("expected_transition").is_none();
    }
    let evidence = record.get("reconciliation_evidence");
    let code = evidence.and_then(|evidence| evidence.get("code"));
    is("status", STATUS_FAILED)
        && matches!(code, Some(Value::Str(code))
            if [WORKER_NOT_STARTED_CODE, DECISION_STALE_AT_LAUNCH].contains(&code.as_str()))
}

/// A review and a functional test say it in their own block. A launch that was intended counts as
/// one; a block that cannot be read is no proof.
fn block_never_launched(block: Option<&Value>) -> bool {
    let Some(block @ Value::Dict(_)) = block else {
        return false;
    };
    let is_true = |key| matches!(block.get(key), Some(Value::Bool(true)));
    !is_true("launched") || is_true("not_started")
}

/// How long a renewal keeps the reservation: the setting that the job recorded, or the default.
pub(crate) fn reservation_seconds(record: &Value) -> Value {
    let recorded = record
        .get("controller_settings")
        .and_then(|settings| settings.get("values"))
        .and_then(|values| values.get("usage.reservation_seconds"));
    match recorded {
        Some(seconds @ (Value::Int(_) | Value::Float(_))) if is_positive(seconds) => {
            seconds.clone()
        }
        _ => usage::Limits::default().reservation_seconds,
    }
}

fn is_positive(number: &Value) -> bool {
    Num::from_value(number)
        .is_some_and(|n| n.compare(&Num::from(0)) == Some(std::cmp::Ordering::Greater))
}

/// The `usage` block of a new record: the reservation of `token` as it is now, so that the job keeps
/// its first figures when the reservation is gone.
pub(crate) fn usage_start_block(runtime_root: &Path, token: &str) -> Result<Value> {
    let shared = usage::load_record(runtime_root)?;
    let of = |section: &str| shared.get(section).and_then(|section| section.get(token));
    let reservation = of("reservations").or_else(|| of("lapsed"));
    let at = |path: &[&str]| {
        let found = path
            .iter()
            .try_fold(reservation?, |value, key| value.get(key));
        found.cloned()
    };
    let field = |path: &[&str]| at(path).unwrap_or(Value::None);
    Ok(dict(vec![
        ("token", string(token)),
        ("provider", field(&["provider"])),
        ("role", field(&["role"])),
        ("model", field(&["model"])),
        ("repository", field(&["repository"])),
        ("run_id", field(&["run_id"])),
        ("started_at", field(&["created_at"])),
        (
            "window_resets_at",
            field(&["baseline", FIVE_HOUR, "window_resets_at"]),
        ),
        ("five_hour_start", field(&["baseline", FIVE_HOUR, "start"])),
        ("weekly_start", field(&["baseline", WEEKLY, "start"])),
        ("reserved_five_hour", field(&[FIVE_HOUR, "amount"])),
        ("reserved_weekly", field(&[WEEKLY, "amount"])),
        ("accounting", string("open")),
    ]))
}

/// What the worker's stream says about the usage windows.
pub(crate) struct StreamUsage {
    /// The `usage` block for the `COMPLETED` record.
    pub(crate) block: Value,
    /// The first reading of each window, and the last.
    pub(crate) first: Value,
    pub(crate) last: Value,
}

/// Reads the worker's stream at the end of a job. A stream that cannot be read has no readings, and
/// the job is charged what it had reserved.
pub(crate) fn usage_end_block(block: &Value, stdout_path: &Path) -> StreamUsage {
    let source = usage::ClaudeSource::Path(stdout_path);
    let read = usage::read_claude_stream_span(source, &Value::None);
    let (first, last) = read.unwrap_or_else(|_| (dict(vec![]), dict(vec![])));
    StreamUsage {
        block: usage_end_fields(block, &first, &last),
        first,
        last,
    }
}

/// The `usage` block with the figures of a job's end: its state is now `pending`. `first` and `last`
/// hold a reading for each window; with the first ones a later run lowers the start as this one does.
pub(crate) fn usage_end_fields(block: &Value, first: &Value, last: &Value) -> Value {
    let of = |readings: &Value, window: &str, key: &str| {
        let reading = readings.get(window).and_then(|reading| reading.get(key));
        reading.cloned().unwrap_or(Value::None)
    };
    let observed = match last.get(FIVE_HOUR) {
        Some(_) => of(last, FIVE_HOUR, "observed_at"),
        None => of(last, WEEKLY, "observed_at"),
    };
    let mut block = block.clone();
    for (key, value) in [
        ("five_hour_end", of(last, FIVE_HOUR, "percent")),
        ("weekly_end", of(last, WEEKLY, "percent")),
        ("end_window_resets_at", of(last, FIVE_HOUR, "resets_at")),
        ("weekly_end_resets_at", of(last, WEEKLY, "resets_at")),
        ("five_hour_first", of(first, FIVE_HOUR, "percent")),
        (
            "five_hour_first_resets_at",
            of(first, FIVE_HOUR, "resets_at"),
        ),
        ("weekly_first", of(first, WEEKLY, "percent")),
        ("weekly_first_resets_at", of(first, WEEKLY, "resets_at")),
        ("end_observed_at", observed),
        ("accounting", string("pending")),
    ] {
        set(&mut block, key, value);
    }
    block
}

/// Renews a job's reservation from a thread of its own, whatever the worker prints. Dropping it
/// stops the thread, so it ends with the launch that owns it.
///
/// A renewal that fails is an event, never the end of the job. Between two renewals no lock is held.
pub struct UsageTicker(ticker::RenewalTicker);

impl UsageTicker {
    /// A ticker that [`UsageTicker::start`] starts. Only a damaged record has a token that is no text.
    pub(crate) fn new(
        runtime_root: &Path,
        token: &Value,
        seconds: &Value,
        now: impl Fn() -> f64 + Send + Sync + 'static,
    ) -> Result<Self> {
        let interval = renewal_interval(seconds)?;
        let now = Arc::new(now);
        let (root, name, seconds, clock) = (
            runtime_root.to_owned(),
            token.clone(),
            seconds.clone(),
            Arc::clone(&now),
        );
        let renew = move || renew(&root, &name, &seconds, clock());
        let (root, name) = (runtime_root.to_owned(), token.clone());
        let failed = move |failure: ticker::RenewalFailure<'_>| {
            let reason = match failure {
                ticker::RenewalFailure::Error(error) => format!("{}: {error}", error.class_name()),
                ticker::RenewalFailure::Panic(payload) => {
                    let text = payload.downcast_ref::<String>().map(String::as_str);
                    let text = text.or_else(|| payload.downcast_ref::<&str>().copied());
                    format!("panic: {}", text.unwrap_or("no message"))
                }
            };
            renew_failed(&root, &name, reason, now());
        };
        let ticker =
            ticker::RenewalTicker::new(renew, interval, Some(Arc::new(failed)), TICKER_JOIN);
        Ok(UsageTicker(ticker))
    }

    /// Starts the thread. The first renewal comes after the first interval.
    pub(crate) fn start(&self) -> Result<()> {
        self.0.start().map_err(|_| {
            let error = WorkflowError::builtin("RuntimeError", "can't start new thread");
            JobError::Raised(error)
        })
    }
}

impl Drop for UsageTicker {
    fn drop(&mut self) {
        self.0.stop();
    }
}

/// Renews the reservation of `token`, also one that has lapsed.
pub(crate) fn renew(
    runtime_root: &Path,
    token: &Value,
    seconds: &Value,
    now: f64,
) -> std::result::Result<(), Raised> {
    let now = Value::Float(now);
    match token {
        Value::Str(token) => usage::renew(runtime_root, token, seconds, &now).map(|_| ()),
        other => without_reservation(runtime_root, other, &now),
    }
}

/// The event of a renewal that failed.
pub(crate) fn renew_failed(runtime_root: &Path, token: &Value, reason: String, now: f64) {
    let fields = [("token", token.clone()), ("reason", string(reason))];
    let fields = runtime::evidence(fields.into());
    let now = Value::Float(now);
    // It fails only for a time that no calendar has.
    let _ = usage::append_event(
        runtime_root,
        "usage_renew_failed",
        &now,
        &fields,
        &usage::notify,
    );
}

/// The time between two renewals: a quarter of the reservation, and at most a minute.
pub(crate) fn renewal_interval(seconds: &Value) -> Result<Duration> {
    let seconds = Num::from_value(seconds).unwrap_or_else(|| Num::from(0));
    let quarter = seconds.div(4).map_err(Raised::Exception)?;
    Ok(Duration::from_secs_f64(usage::renewal_interval(
        quarter * 4.0,
    )))
}

/// The file of a job's record; `None` for an id that names no file of the folder.
fn job_record_path(runtime_root: &Path, job_id: &Value) -> Option<PathBuf> {
    match job_id {
        Value::Str(id) if !(id.is_empty() || id.contains('/') || id == "." || id == "..") => {
            let name = format!("jobs/{id}.json");
            Some(py_join(runtime_root, Path::new(&name)))
        }
        _ => None,
    }
}

/// What the budget does for a token that is no text: the upkeep of its record, and nothing else,
/// because no reservation has such a token.
fn without_reservation(
    runtime_root: &Path,
    token: &Value,
    now: &Value,
) -> std::result::Result<(), Raised> {
    let _lock = runtime::usage_lock(runtime_root)?;
    let mut shared = usage::load_record(runtime_root)?;
    let events = usage::maintain(&mut shared, now)?;
    usage::ensure_hashable(token)?;
    usage::save(runtime_root, &shared)?;
    usage::emit(runtime_root, &events, now, &usage::notify)?;
    Ok(())
}

/// The readings at a job's end, when this process has them. Without them the record's own count.
#[derive(Clone, Copy)]
pub(crate) struct EndReadings<'a> {
    /// The last readings, or `None`.
    pub(crate) end: &'a Value,
    /// The first reading of each window, or `None`.
    pub(crate) first: &'a Value,
}

impl EndReadings<'_> {
    pub(crate) const OF_THE_RECORD: Self = EndReadings {
        end: &Value::None,
        first: &Value::None,
    };
}

/// The accounts of the jobs of one runtime root.
///
/// A usage record that cannot be read, or that a newer Controller wrote, never stops a job: the
/// records stay as they are, until a Controller that can read it settles them.
#[derive(Clone, Copy)]
pub(crate) struct Accounts<'a> {
    pub(crate) runtime_root: &'a Path,
    /// The time of the budget, see [`usage_now`].
    pub(crate) now: &'a dyn Fn() -> f64,
    /// The clock of the job's events.
    pub(crate) clock: &'a dyn Clock,
}

impl Accounts<'_> {
    fn now(&self) -> Value {
        Value::Float((self.now)())
    }

    fn event(&self, name: &str, now: &Value, fields: Vec<(&str, Value)>) -> Result<()> {
        let fields = runtime::evidence(fields);
        usage::append_event(self.runtime_root, name, now, &fields, &usage::notify)
            .map_err(JobError::Raised)?;
        Ok(())
    }

    /// Accounts for a job that this process holds, when its status is one of `statuses`, and returns
    /// the record as it is then on disk. A job is charged only through its reservation.
    pub(crate) fn account(
        &self,
        record: Value,
        readings: EndReadings<'_>,
        statuses: &[&str],
    ) -> Result<Value> {
        match self.account_readable(&record, readings, statuses) {
            Ok(written) => Ok(written.unwrap_or(record)),
            Err(error) => {
                self.unreadable(error, false)?;
                Ok(record)
            }
        }
    }

    /// `None` when the record was not written.
    fn account_readable(
        &self,
        record: &Value,
        readings: EndReadings<'_>,
        statuses: &[&str],
    ) -> Result<Option<Value>> {
        let Some((block, token)) = open_account(record) else {
            return Ok(None);
        };
        if !in_set(get(record, "status")?, statuses)? {
            return Ok(None);
        }
        let now = &self.now();
        let (outcome, end, first, of_block) = if is_accounting(block, "pending") {
            (usage::OUTCOME_OK, readings.end, readings.first, block)
        } else if never_launched(record) {
            let none = &Value::None;
            (usage::OUTCOME_NOT_STARTED, none, none, none)
        } else {
            // Readings, but none of any window: the reserved amount is charged.
            let none = &Value::None;
            (usage::OUTCOME_OK, &dict(vec![]), none, none)
        };
        let completion = Completion {
            end_readings: end,
            outcome,
            now,
            usage_block: of_block,
            stream_start: first,
        };
        let done = self.complete(token, completion)?;
        let action = match (done.status, &done.entry) {
            (usage::COMPLETE_CHARGED, Some(entry))
                if entry.get("delta") != Some(&string("unknown")) =>
            {
                "charged"
            }
            (usage::COMPLETE_CHARGED, _) => "unknown",
            (usage::COMPLETE_NOT_STARTED, _) => "not_started",
            _ if done.reason == Some("already_settled") => "already_settled",
            _ => {
                self.orphan(block, token, now)?;
                "orphan"
            }
        };
        let id = record
            .get("job_id")
            .ok_or_else(|| JobError::Raised(WorkflowError::builtin("KeyError", "'job_id'")))?;
        self.mark_done(id, token, action, done.entry.as_ref(), statuses)
    }

    fn complete(&self, token: &Value, completion: Completion<'_>) -> Result<usage::CompleteResult> {
        if let Value::Str(token) = token {
            return Ok(usage::complete(self.runtime_root, token, completion)?);
        }
        without_reservation(self.runtime_root, token, completion.now)?;
        let fields = vec![("token", token.clone())];
        self.event("usage_complete_unknown_token", completion.now, fields)?;
        Ok(usage::CompleteResult {
            status: usage::COMPLETE_NOOP,
            entry: None,
            reason: Some("unknown_token"),
        })
    }

    /// The event for a token that is neither reserved nor settled. It is never charged.
    fn orphan(&self, block: &Value, token: &Value, now: &Value) -> Result<()> {
        let field = |key| block.get(key).cloned().unwrap_or(Value::None);
        let fields = vec![
            ("token", token.clone()),
            ("repository", field("repository")),
            ("run_id", field("run_id")),
        ];
        self.event("usage_accounting_orphan", now, fields)
    }

    /// Writes `accounting: "done"` into the record on disk, and with it the figures of a charge.
    /// `None` when that record is gone, has another token or is not at one of `statuses`.
    pub(crate) fn mark_done(
        &self,
        job_id: &Value,
        token: &Value,
        action: &str,
        entry: Option<&Value>,
        statuses: &[&str],
    ) -> Result<Option<Value>> {
        let path = job_record_path(self.runtime_root, job_id);
        let record = path.and_then(|path| read_job_record(&path));
        let (Some(mut record), Value::Str(job_id)) = (record, job_id) else {
            return Ok(None);
        };
        let Some(block @ Value::Dict(_)) = record.get("usage") else {
            return Ok(None);
        };
        if get(block, "token")? != token || !in_set(get(&record, "status")?, statuses)? {
            return Ok(None);
        }
        if is_accounting(block, "done") {
            return Ok(Some(record));
        }
        let mut block = block.clone();
        set(&mut block, "accounting", string("done"));
        let shared;
        let entry = match entry {
            None if ["charged", "unknown"].contains(&action) => {
                shared = usage::load_record(self.runtime_root)?;
                let ledger = match shared.get("ledger") {
                    Some(Value::List(entries)) => entries.as_slice(),
                    _ => &[],
                };
                let is_ours = |entry: &&Value| entry.get("id").unwrap_or(&Value::None) == token;
                ledger.iter().rfind(is_ours)
            }
            given => given,
        };
        if let Some(entry) = entry {
            for key in FIGURES {
                let figure = entry.get(key).cloned().unwrap_or(Value::None);
                set(&mut block, key, figure);
            }
        }
        set(&mut record, "usage", block);
        let details = dict(vec![("token", token.clone()), ("action", string(action))]);
        persist(
            self.runtime_root,
            job_id,
            &mut record,
            "usage_accounted",
            &details,
            self.clock,
        )?;
        Ok(Some(record))
    }

    /// Settles every reservation whose job has ended, for all targets. This is how a job is charged
    /// whose Controller stopped before it could. `quiet` leaves the warning about a usage record that
    /// cannot be read to the caller.
    pub(crate) fn settle(&self, quiet: bool) -> Result<Vec<Settled>> {
        if !self.has_usage_record() {
            return Ok(Vec::new());
        }
        self.settle_readable().or_else(|error| {
            self.unreadable(error, quiet)?;
            Ok(Vec::new())
        })
    }

    fn settle_readable(&self) -> Result<Vec<Settled>> {
        let load_job = |job_id: &str| {
            let path = job_record_path(self.runtime_root, &string(job_id));
            let Some(path) = path.filter(|path| path.symlink_metadata().is_ok()) else {
                return Ok(None);
            };
            // A record that is there and cannot be read is no missing one: it is left alone.
            let unreadable = || dict(vec![("status", Value::None)]);
            Ok(Some(read_job_record(&path).unwrap_or_else(unreadable)))
        };
        let is_terminal = |record: &Value| {
            let status = record.get("status").unwrap_or(&Value::None);
            in_set(status, &TERMINAL_STATUSES).map_err(|error| match error {
                crate::decision::DecisionError::Refused(error) => Raised::Refusal(error),
                crate::decision::DecisionError::Raised(error) => Raised::Exception(error),
            })
        };
        let settled = usage::settle_pending(
            self.runtime_root,
            &load_job,
            &|record| Ok(never_launched(record)),
            &is_terminal,
            &self.now(),
        )?;
        for item in &settled {
            let (job_id, token) = (string(&item.job_id), string(&item.token));
            self.mark_done(&job_id, &token, item.action, None, &TERMINAL_STATUSES)?;
        }
        Ok(settled)
    }

    /// Brings the accounts of the records that `resume` reports to an end, and returns the records as
    /// they are then on disk. A record that `resume` marked as invalid is never written again.
    pub(crate) fn dispatch(&self, results: Vec<Value>, quiet: bool) -> Result<Vec<Value>> {
        if !self.has_usage_record() {
            return Ok(results);
        }
        let written: Result<Vec<Value>> = results.iter().map(|r| self.dispatch_one(r)).collect();
        written.or_else(|error| {
            self.unreadable(error, quiet)?;
            Ok(results)
        })
    }

    fn dispatch_one(&self, result: &Value) -> Result<Value> {
        if result.get("resume_marked").is_some()
            || !in_set(get(result, "status")?, &TERMINAL_STATUSES)?
        {
            return Ok(result.clone());
        }
        let Some((block, token)) = open_account(result) else {
            return Ok(result.clone());
        };
        let job_id = get(result, "job_id")?;
        let now = self.now();
        let state = match token {
            Value::Str(token) => usage::token_state(self.runtime_root, token, &now)?,
            other => {
                let _lock = runtime::usage_lock(self.runtime_root)?;
                usage::load_record(self.runtime_root)?;
                usage::ensure_hashable(other).map_err(JobError::Raised)?;
                "orphan"
            }
        };
        let mark = |action| self.mark_done(job_id, token, action, None, &TERMINAL_STATUSES);
        let written = match state {
            "present" => job_record_path(self.runtime_root, job_id)
                .and_then(|path| read_job_record(&path))
                .map(|now| self.account(now, EndReadings::OF_THE_RECORD, &TERMINAL_STATUSES))
                .transpose()?,
            "settled" => mark("already_settled")?,
            _ => {
                self.orphan(block, token, &self.now())?;
                mark("orphan")?
            }
        };
        let Some(mut written) = written else {
            return Ok(result.clone());
        };
        if let Some(mark) = result.get("reconciled_this_call") {
            set(&mut written, "reconciled_this_call", mark.clone());
        }
        Ok(written)
    }

    fn has_usage_record(&self) -> bool {
        py_join(self.runtime_root, Path::new(usage::USAGE_FILE)).exists()
    }

    /// Warns of a usage record that cannot be read, and writes the event of it. `quiet` leaves out
    /// the warning. Any other error is given back.
    fn unreadable(&self, error: JobError, quiet: bool) -> Result<()> {
        let error = match error {
            JobError::Refused(error) if error.kind.is_a(ErrorKind::UsageRecordError) => error,
            other => return Err(other),
        };
        if !quiet {
            let line = format!(
                "workflow-controller: the usage record cannot be read, so usage accounting is \
                 skipped ({error})\n"
            );
            let _ = Stderr.write_all(line.as_bytes());
        }
        let fields = vec![("error", string(error.to_string()))];
        self.event("usage_record_unreadable", &self.now(), fields)
    }
}

/// The `usage` block of a record and its token, unless the job has none or is accounted for.
fn open_account(record: &Value) -> Option<(&Value, &Value)> {
    let block = record.get("usage")?;
    let token = block.get("token").filter(|token| token.truthy())?;
    (!is_accounting(block, "done")).then_some((block, token))
}

fn is_accounting(block: &Value, state: &str) -> bool {
    matches!(block.get("accounting"), Some(Value::Str(found)) if found == state)
}

#[cfg(test)]
mod tests;
