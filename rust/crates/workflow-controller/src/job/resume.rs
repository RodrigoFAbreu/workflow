//! `resume`: the end of each job whose Controller was lost.
//!
//! Without the lifecycle lock, the workers that still run are followed to their end first. Then,
//! under that lock, each open record of the target is judged by the Workflow as it is now, in the
//! order of the file names. The first record that cannot be judged stops the call; the records
//! before it keep their end. No worker is started here.

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{path_text, py_is_dir, read_text, ReadTextFail};
use workflow_core::pyfmt::py_repr_str;

use super::codex_clone::job_id;
use super::files::file_job_id;
use super::record::{now, set};
use super::release::{changed_scripts, ManifestError};
use super::resolution::{before, dict_or_empty, no_protocol, phase_before};
use super::resolution::{required, VERIFYING_WORKER_OUTCOMES};
use super::validity::repr;
use super::{
    abandon_command, apply_landing, carry_progress, dict, end_without_carry_out, error_dict,
    failure_evidence, get, installed_release, invalid_record_clearing, is_codex_carry_record,
    is_codex_owned_record, is_codex_review_record, is_codex_worker_record, is_functional_record,
    is_review_record, job_ending, job_entry, job_file_paths, limit_moved_nothing, lock_lifecycle,
    manual_removal, name_kept_clone, observe_post_phase, owned_work, owned_work_hold, persist,
    reconcile_codex_carry, reconcile_codex_review, reconcile_codex_worker, reconciled_details,
    recover_job_notices, recover_merge_notices, settle_credentials, settle_worker_dir, string,
    strings, unreadable_clearing, unverifiable_guidance, usage_limit_interrupted, usage_limit_of,
    validate_record, with_landing_evidence, Accounts, Fields, Invalid, JobEntry, JobError,
    JobProcesses, Result, RuntimeRoots, Site, Supervising, NON_TERMINAL_STATUSES, STATUS_COMPLETED,
    STATUS_FAILED, STATUS_INTERRUPTED, STATUS_LAUNCHED, STATUS_PLANNED, TERMINAL_STATUSES,
    WORKFLOW_RELEASE_CHANGED_REASON,
};
use crate::codex_review_role::{recover, RecoveryPath};
use crate::decision::{in_set, phase_to_wire};
use crate::errors::{ControllerError, ErrorKind};
use crate::protocol::{managed_digests, managed_word};
use crate::review::sweep_retained;
use crate::runtime;
use crate::value::{loads, LoadsError, Value};

/// The restart of a Controller for one target, and [`Resuming::abandon`], which gives one job up.
pub struct Resuming<'a> {
    pub on: Supervising<'a>,
    /// Why the Workflow's installation is not the one that its manifest names, when it is not.
    pub drift: Option<&'a ControllerError>,
}

impl Resuming<'_> {
    /// Brings every open job of the target to its end, and gives the records of all its jobs. A record
    /// that this call ended has `reconciled_this_call`; one that was left as it is, because something
    /// of its job still runs or it cannot be believed, has `resume_marked`. Neither is ever on disk.
    pub fn resume(&self) -> Result<Vec<Value>> {
        self.refuse_unnameable_roots()?;
        let accounts = Accounts {
            runtime_root: self.on.runtime_root,
            now: &self.on.now,
            clock: self.on.clock,
        };
        accounts.settle(false)?;
        // The kept sessions of reviews are only a convenience.
        let _ = sweep_retained(self.on.runtime_root, (self.on.now)());
        let results = self.phases()?;
        accounts.settle(true)?;
        accounts.dispatch(results, true)
    }

    /// A record, a message and a command name both folders as text.
    pub(super) fn refuse_unnameable_roots(&self) -> Result<()> {
        self.on.interrupts.check()?;
        for (what, path) in [("target", self.on.root), ("runtime", self.on.runtime_root)] {
            if path.to_str().is_none() {
                let message = format!("the path of the {what} root is not UTF-8");
                let error = WorkflowError::domain_refusal("D-007", message);
                return Err(JobError::Raised(error));
            }
        }
        Ok(())
    }

    fn phases(&self) -> Result<Vec<Value>> {
        if let Some(drift) = self.drift {
            self.refuse_undecided_drift(drift)?;
        }
        let _lock = if py_is_dir(self.on.root) {
            // The anchor of a job holds the lifecycle lock for as long as anything of the job runs.
            self.on.supervise_jobs()?;
            let (runtime_root, root) = (self.on.runtime_root, self.on.root);
            Some(lock_lifecycle(runtime_root, root, self.on.processes)?)
        } else {
            None
        };
        let results = self.records()?;
        self.recover_notices(&results);
        self.on.interrupts.check()?;
        Ok(results)
    }

    fn recover_notices(&self, results: &[Value]) {
        let (runtime_root, root) = (self.on.runtime_root, self.on.root);
        recover_merge_notices(root, runtime_root, None);
        let now = Duration::try_from_secs_f64((self.on.now)()).ok();
        let now = now.and_then(|now| UNIX_EPOCH.checked_add(now));
        recover_job_notices(
            results,
            runtime_root,
            root,
            now.unwrap_or_else(SystemTime::now),
        );
    }

    fn is_of_target(&self, record: &Value) -> bool {
        record.get("target_repo") == Some(&string(path_text(self.on.root)))
    }

    /// Under a drifted installation nothing is written unless every open job of the target is one that
    /// [`Self::drift_decides`]. A record that only Python can read could be another one.
    fn refuse_undecided_drift(&self, drift: &ControllerError) -> Result<()> {
        let mut is_decided = false;
        for path in job_file_paths(self.on.runtime_root) {
            self.on.interrupts.check()?;
            if job_entry(&path) != JobEntry::Regular {
                continue;
            }
            let Ok(text) = read_text(&path) else {
                continue;
            };
            let record = match loads(&text) {
                Ok(record @ Value::Dict(_)) => record,
                Err(LoadsError::OutOfDomain(_)) => return Err(drift.clone().into()),
                _ => continue,
            };
            let status = record.get("status").unwrap_or(&Value::None);
            if !self.is_of_target(&record)
                || !in_set(status, &NON_TERMINAL_STATUSES)?
                || is_review_record(&record)
                || is_functional_record(&record)
            {
                continue;
            }
            if !self.drift_decides(&record)? {
                return Err(drift.clone().into());
            }
            is_decided = true;
        }
        if is_decided {
            Ok(())
        } else {
            Err(drift.clone().into())
        }
    }

    /// Whether the scripts that the job was decided under are verifiably not the ones on disk now. The
    /// digests come from the files alone; no script runs.
    fn drift_decides(&self, record: &Value) -> Result<bool> {
        let Some(block @ Value::Dict(_)) = record.get("protocol") else {
            return Ok(false);
        };
        let Some(now) = managed_digests(self.on.root)? else {
            return Ok(false);
        };
        let recorded = dict_or_empty(get(block, "script_sha256")?)?;
        Ok(!changed_scripts(&recorded, &now).is_empty())
    }

    fn records(&self) -> Result<Vec<Value>> {
        let mut results = Vec::new();
        for path in job_file_paths(self.on.runtime_root) {
            self.on.interrupts.check()?;
            let record = self.read(&path)?;
            if self.is_of_target(&record) {
                results.push(self.bring_to_end(&path, record)?);
            }
        }
        Ok(results)
    }

    fn read(&self, path: &Path) -> Result<Value> {
        let (shown, stem) = (path_text(path), file_job_id(path));
        let refused = |message: String, facts: Vec<(&str, String)>| {
            let mut evidence = vec![("path", string(shown.as_str()))];
            evidence.extend(facts.into_iter().map(|(key, fact)| (key, string(fact))));
            Err(stale(message, runtime::evidence(evidence)))
        };
        if job_entry(path) != JobEntry::Regular {
            let message = format!(
                "job file {shown} is not a regular file (a symlink, directory, FIFO or other special \
                 file); it is never opened, and `resume --abandon` handles only regular files -- \
                 remove it by hand"
            );
            let clearing = manual_removal(path);
            return refused(
                message,
                vec![("job_id", stem), ("clearing_command", clearing)],
            );
        }
        let damaged = |error: String| {
            let abandon = abandon_command(&stem, self.on.root, false);
            let message = format!(
                "job record at {shown} could not be read or parsed as JSON: {error} -- `{abandon}` \
                 sets its bytes aside under jobs/abandoned/ and replaces it with a terminal record"
            );
            refused(
                message,
                vec![("error", error), ("clearing_command", abandon)],
            )
        };
        let text = match read_text(path) {
            Ok(text) => text,
            Err(ReadTextFail::Decode(error)) => return damaged(error.to_string()),
            Err(ReadTextFail::Os(failed)) => {
                let (error, clearing) = (failed.text(path), unreadable_clearing(path));
                let message = format!(
                    "job file {shown} cannot be read: {error} -- `resume --abandon` cannot set \
                     unreadable bytes aside, so it is cleared by hand: {clearing}"
                );
                return refused(
                    message,
                    vec![("error", error), ("clearing_command", clearing)],
                );
            }
        };
        match loads(&text) {
            Ok(record) => Ok(record),
            Err(LoadsError::Decode(error)) => damaged(error),
            Err(LoadsError::OutOfDomain(error)) => {
                let clearing = manual_removal(path);
                let message = format!(
                    "job record at {shown} holds JSON that this Controller does not read: {error} -- \
                     once nothing of its job runs, {clearing}"
                );
                refused(
                    message,
                    vec![("error", error), ("clearing_command", clearing)],
                )
            }
            Err(error) => Err(JobError::Raised(WorkflowError::from_loads_error(&error))),
        }
    }

    /// One record of the target, as [`Self::resume`] gives it.
    fn bring_to_end(&self, path: &Path, record: Value) -> Result<Value> {
        let root = self.on.root;
        let stem = &file_job_id(path);
        let named = record.get("job_id").unwrap_or(&Value::None);
        let status = record.get("status").unwrap_or(&Value::None);
        let is_final =
            matches!(status, Value::Str(status) if TERMINAL_STATUSES.contains(&status.as_str()));
        if *named != string(stem.as_str()) && !is_final {
            // Everything that the job writes is found by its id: with another one it would go to the files
            // of another job.
            let (shown, clearing) = (path_text(path), abandon_command(stem, root, false));
            let message = format!(
                "job file {shown} holds a record of job {}, not of {}: it was copied, renamed or damaged, \
                 and nothing was written -- `{clearing}` marks it FAILED",
                repr(named)?,
                py_repr_str(stem)
            );
            let evidence = vec![
                ("path", string(shown)),
                ("job_id", string(stem.as_str())),
                ("recorded_job_id", named.clone()),
                ("clearing_command", string(clearing)),
            ];
            return Err(stale(message, runtime::evidence(evidence)));
        }
        if let Some(fault) = validate_record(&record, root, self.on.generation)? {
            if fault.terminal {
                return Ok(marked_invalid(record, &fault));
            }
            let clearing = invalid_record_clearing(&record, &fault, stem, root)?;
            let mut evidence = fault.evidence;
            evidence.push(("clearing_command".to_owned(), string(clearing.as_str())));
            return Err(stale(format!("{} -- {clearing}", fault.message), evidence));
        }
        let status = record.get("status").unwrap_or(&Value::None);
        if in_set(status, &TERMINAL_STATUSES)? {
            return Ok(record);
        }
        let abandon = abandon_command(stem, root, false);
        let status = match status {
            Value::Str(status) if status == STATUS_PLANNED => STATUS_PLANNED,
            Value::Str(status) if status == STATUS_LAUNCHED => STATUS_LAUNCHED,
            Value::Str(status) if status == STATUS_COMPLETED => STATUS_COMPLETED,
            other => {
                let id = record.get("job_id").unwrap_or(&Value::None);
                let message = format!(
                    "job {} has status {}, which is outside the closed job-status enumeration this \
                     generation recognises -- `{abandon}` marks it FAILED",
                    repr(id)?,
                    repr(other)?
                );
                let evidence = vec![
                    ("job_id", id.clone()),
                    ("status", other.clone()),
                    ("clearing_command", string(abandon)),
                ];
                return Err(stale(message, runtime::evidence(evidence)));
            }
        };
        let mut ended = match self.end(record, status)? {
            Ended::Held(marked) => return Ok(marked),
            Ended::Reconciled(record) => record,
        };
        set(&mut ended, "reconciled_this_call", Value::Bool(true));
        Ok(ended)
    }

    /// The end of a believable open record. What ran decides who judges it, before its status does.
    fn end(&self, record: Value, status: &str) -> Result<Ended> {
        if is_review_record(&record) {
            return self.end_review(record, false).map(Ended::Reconciled);
        }
        if is_functional_record(&record) {
            return self.end_functional(record, false).map(Ended::Reconciled);
        }
        let was_launched = status != STATUS_PLANNED;
        if self.drift.is_none() && was_launched && is_codex_owned_record(&record) {
            return self.end_codex(record).map(Ended::Reconciled);
        }
        if was_launched {
            let held = owned_work_hold(&record, self.on.root, self.on.processes)?;
            if let Some(hold) = held {
                return Ok(Ended::Held(hold.marked(&record)));
            }
        }
        if let Some(drift) = self.drift {
            if !self.drift_decides(&record)? {
                return Err(drift.clone().into());
            }
            if is_codex_owned_record(&record) {
                settle_credentials(&record, self.on.runtime_root)?;
            }
            return self.end_drifted(record, drift).map(Ended::Reconciled);
        }
        if was_launched {
            return self.judge(record).map(Ended::Reconciled);
        }
        // The record of a planned job is older than any worker of it.
        let now = self.time();
        let fields = vec![("status".to_owned(), string(STATUS_INTERRUPTED))];
        self.write_end(record, fields, now).map(Ended::Reconciled)
    }

    /// What `resume` asks about the processes of a job that it ends itself.
    pub(super) fn with_processes<T>(
        &self,
        record: &Value,
        then: impl FnOnce(&JobProcesses) -> Result<T>,
    ) -> Result<T> {
        let id = job_id(record)?;
        then(&JobProcesses {
            on: self.on.processes,
            scan: &|record| owned_work(record, self.on.processes),
            guidance: &|assessment| unverifiable_guidance(&id, assessment, self.on.root),
        })
    }

    fn end_codex(&self, record: Value) -> Result<Value> {
        let copy = record.clone();
        self.with_processes(&copy, |processes| {
            self.with_site(|site| {
                if is_codex_review_record(&copy) {
                    reconcile_codex_review(site, &copy, processes)
                } else if is_codex_carry_record(&copy) {
                    reconcile_codex_carry(site, record, processes, &runtime::random_hex)
                } else {
                    reconcile_codex_worker(site, record, processes, |record| self.judge(record))
                }
            })
        })
    }

    pub(super) fn with_site<T>(&self, then: impl FnOnce(&Site) -> T) -> T {
        let on = &self.on;
        then(&Site::new(
            on.root,
            on.runtime_root,
            on.clock,
            on.interrupts,
        ))
    }

    /// The time that a record gets, now.
    pub(super) fn time(&self) -> Value {
        now(self.on.clock)
    }

    /// Writes the last fields of a job, then its event.
    pub(super) fn write_end(&self, mut record: Value, fields: Fields, now: Value) -> Result<Value> {
        for (key, value) in fields {
            set(&mut record, &key, value);
        }
        set(&mut record, "reconciled_at", now.clone());
        set(&mut record, "updated_at", now);
        let (id, details) = (job_id(&record)?, reconciled_details(&record));
        persist(
            self.on.runtime_root,
            &id,
            &mut record,
            "reconciled",
            &details,
            self.on.clock,
        )?;
        Ok(record)
    }

    /// The end of a launched or completed job, whose worker is gone, by what the target shows now.
    fn judge(&self, record: Value) -> Result<Value> {
        if !matches!(record.get("protocol"), Some(Value::Dict(_))) {
            return self.end_without_protocol(record);
        }
        let roots = RuntimeRoots {
            read: self.on.runtime_root,
            write: self.on.runtime_root,
        };
        let outcome = worker_outcome(&record);
        let fields = job_ending(&record, self.on.root, roots, &outcome, self.on.interrupts)?;
        let now = self.time();
        self.write_end(record, fields, now)
    }

    /// The end of a job of a release without the orchestration protocol. No such release is served any
    /// more, so whatever its worker did is not judged: the job failed, unless its worker met the usage
    /// limit and moved nothing.
    fn end_without_protocol(&self, record: Value) -> Result<Value> {
        let root = self.on.root;
        let (work_item_id, pre_state) = before(&record)?;
        let observed = observe_post_phase(root, work_item_id, pre_state)?;
        let observed = phase_to_wire(&observed);
        let outcome = worker_outcome(&record);
        let has_failed = is_completed(&record) && !in_set(&outcome, &VERIFYING_WORKER_OUTCOMES)?;
        let (reason, more) = if has_failed {
            ("worker_outcome", Vec::new())
        } else {
            let error = error_dict(&self.dropped_release(&record)?);
            let more = vec![("workflow_error", error)];
            (WORKFLOW_RELEASE_CHANGED_REASON, more)
        };
        let now = self.time();
        let limit = usage_limit_of(&record).filter(|_| is_completed(&record));
        if let Some(limit) = &limit {
            if limit_moved_nothing(root, pre_state, observed, self.on.interrupts)? {
                let mut fields = usage_limit_interrupted(limit, observed);
                fields.push(("transition_verified".to_owned(), Value::Bool(false)));
                return self.write_end(record, fields, now);
            }
        }
        let mut evidence = failure_evidence(reason, observed, &outcome, more);
        set(&mut evidence, "expected_to_any_of", expected(&record));
        if let Some(limit) = limit {
            set(&mut evidence, "usage_limit", limit);
        }
        let fields = runtime::evidence(vec![
            ("status", string(STATUS_FAILED)),
            ("transition_verified", Value::Bool(false)),
            ("observed_phase_after", string(observed)),
            ("reconciliation_evidence", evidence),
        ]);
        self.write_end(record, fields, now)
    }

    /// Why nothing can be proven under the release that the job was launched under.
    fn dropped_release(&self, record: &Value) -> Result<ControllerError> {
        let root = path_text(self.on.root);
        let recorded = record.get("target_workflow_version");
        let recorded = recorded.unwrap_or(&Value::None);
        let shown = repr(recorded)?;
        let mut evidence = vec![("recorded", recorded.clone())];
        let message = match installed_release(self.on.root)? {
            Err(problem) => {
                let ManifestError { code, message } = &problem;
                evidence.push(("installed", Value::None));
                evidence.push(("manifest_error", problem.value()));
                format!(
                    "the installed Workflow release of {root} cannot be established ({code}: \
                     {message}); the job was launched under Workflow {shown} and is not verified \
                     under any other"
                )
            }
            Ok(installed) => {
                let is_same = *recorded == string(installed.as_str());
                let now = py_repr_str(&installed);
                evidence.push(("installed", string(installed)));
                if is_same {
                    let error = no_protocol(record, self.on.root)?;
                    let error = dict(vec![
                        ("code", string(error.kind.code())),
                        ("message", string(error.message)),
                    ]);
                    evidence.push(("contract_error", error));
                    format!(
                        "the job was launched under Workflow {shown}, for which this Controller \
                         holds no Workflow contract; it is not verified"
                    )
                } else {
                    format!(
                        "{root} now runs Workflow {now}, not Workflow {shown}, which the job was \
                         launched under; it is not verified under any other"
                    )
                }
            }
        };
        let kind = ErrorKind::WorkflowReleaseChangedError;
        Ok(ControllerError::new(kind, message).with_evidence(runtime::evidence(evidence)))
    }

    /// The end of an open job whose scripts are not the installed ones any more: it failed. No script
    /// of the Workflow runs, and nothing of a job of Codex is carried into the target but commits whose
    /// landing had begun.
    fn end_drifted(&self, mut record: Value, drift: &ControllerError) -> Result<Value> {
        let (root, runtime_root) = (self.on.root, self.on.runtime_root);
        let observed = phase_before(before(&record)?.1)?;
        let outcome = worker_outcome(&record);
        let id = job_id(&record)?;
        let recovered = if is_codex_worker_record(&record) && is_completed(&record) {
            Some(self.with_site(|site| apply_landing(site, &mut record))?)
        } else if is_codex_worker_record(&record) {
            settle_worker_dir(runtime_root, &id, true);
            None
        } else if is_codex_carry_record(&record) {
            self.with_site(|site| end_without_carry_out(site, &mut record))?
        } else {
            None
        };
        let review = if is_codex_review_record(&record) {
            let block = required(&record, "codex_review")?;
            Some(recover(runtime_root, &id, block, RecoveryPath::Drift)?)
        } else {
            None
        };
        let now = self.time();
        // The files may have become unreadable since the scripts were compared.
        let Some(digests) = managed_digests(root)? else {
            return Err(drift.clone().into());
        };
        let mut block = Value::Dict(dict_or_empty(required(&record, "protocol")?)?);
        let recorded = dict_or_empty(get(&block, "script_sha256")?)?;
        let changed = changed_scripts(&recorded, &digests);
        let message = format!(
            "{}'s Workflow installation has drifted and its {} are not the ones the job was decided \
             under; it is not reconciled",
            path_text(root),
            managed_word(changed.iter().copied())
        );
        let error =
            ControllerError::new(ErrorKind::WorkflowReleaseChangedError, message).with_evidence(
                runtime::evidence(vec![("changed_scripts", strings(changed))]),
            );
        let more = vec![("workflow_error", error_dict(&error))];
        let evidence = failure_evidence(WORKFLOW_RELEASE_CHANGED_REASON, &observed, &outcome, more);
        let mut evidence = with_landing_evidence(evidence, &record, recovered.as_ref());
        if let Some(review) = review {
            set(&mut evidence, "codex_review", Value::Dict(review.evidence));
        }
        if is_codex_carry_record(&record) {
            let progress = carry_progress(required(&record, "codex_carry")?, root);
            set(&mut evidence, "codex_carry", progress);
        }
        set(&mut block, "reconcile", Value::None);
        set(&mut record, "status", string(STATUS_FAILED));
        set(&mut record, "transition_verified", Value::Bool(false));
        set(&mut record, "observed_phase_after", string(observed));
        set(&mut record, "protocol", block);
        set(&mut record, "reconciliation_evidence", evidence);
        if is_codex_worker_record(&record) || is_codex_carry_record(&record) {
            name_kept_clone(&mut record, runtime_root, None)?;
        }
        self.write_end(record, Vec::new(), now)
    }
}

enum Ended {
    /// Something of the job still runs, or nobody can tell: the record on disk is as it was.
    Held(Value),
    Reconciled(Value),
}

fn is_completed(record: &Value) -> bool {
    record.get("status") == Some(&string(STATUS_COMPLETED))
}

/// How the worker ended. A launched job may have a value only by damage.
fn worker_outcome(record: &Value) -> Value {
    let outcome = record.get("worker_outcome").cloned();
    outcome
        .filter(|_| is_completed(record))
        .unwrap_or(Value::None)
}

/// The phases that the job could have ended in, as it was launched with them.
fn expected(record: &Value) -> Value {
    let expected = record.get("expected_transition");
    let mut phases = match expected.and_then(|expected| expected.get("to_any_of")) {
        Some(Value::List(phases)) => phases.clone(),
        _ => Vec::new(),
    };
    phases.sort_by(|a, b| match (a, b) {
        (Value::Str(a), Value::Str(b)) => a.cmp(b),
        _ => std::cmp::Ordering::Equal,
    });
    Value::List(phases)
}

fn marked_invalid(mut record: Value, fault: &Invalid) -> Value {
    let outcome = match fault.case {
        4 => "malformed",
        _ => "unreadable",
    };
    let mark = dict(vec![
        ("outcome", string(outcome)),
        ("case", Value::int(fault.case.into())),
        ("code", string(ErrorKind::StaleJobRecordError.class_name())),
        ("reason", string(fault.reason)),
        ("message", string(&fault.message)),
    ]);
    set(&mut record, "resume_marked", mark);
    record
}

fn stale(message: String, evidence: Fields) -> JobError {
    ControllerError::new(ErrorKind::StaleJobRecordError, message)
        .with_evidence(evidence)
        .into()
}
