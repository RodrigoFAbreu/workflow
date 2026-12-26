//! `resume --abandon`: the operator gives up a job that `resume` cannot end.
//!
//! No flag gives up a job while something of it runs. The operator can only take the responsibility
//! for processes that nobody can check from here.

use std::ffi::OsStr;
use std::fs;
use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{path_text, py_is_dir, py_join, read_bytes};
use workflow_core::pyfmt::py_repr_str;

use super::files::file_job_id;
use super::holds::{active_guidance, owned_guidance, shown};
use super::pending::{checked, Checked};
use super::record::set;
use super::resolution::required;
use super::resume::Resuming;
use super::supervise::{candidate, Purpose};
use super::supervisor::supervisor_lock_in;
use super::validity::repr;
use super::{
    abandon_command, apply_landing, carry_progress, dict, end_without_carry_out, event_seq,
    follow_command, is_codex_carry_record, is_codex_owned_record, is_codex_review_record,
    is_codex_worker_record, is_functional_record, is_review_record, job_entry, job_file_paths,
    lock_lifecycle, manual_removal, name_kept_clone, new_job_id, newer_generation,
    newer_generation_clearing, owned_work, pending_jobs, persist, resume_command,
    settle_credentials, settle_worker_dir, string, strings, text, text_of, unreadable_clearing,
    unverifiable_guidance, with_landing_evidence, JobEntry, JobError, Result, SCHEMA_VERSION,
    STATUS_COMPLETED, STATUS_FAILED, TERMINAL_STATUSES,
};
use crate::codex_review_role::{recover, RecoveryPath};
use crate::codex_worker_sandbox::WorkerLayout;
use crate::errors::{ControllerError, ErrorKind};
use crate::runtime;
use crate::value::{loads_bytes, LoadsBytesError, LoadsError, Value};
use crate::worker::{
    self, end_recorded_process, LivenessAssessment, ACTIVE, KILL_SETTLE, UNVERIFIABLE,
};

/// The evidence of a job that its operator gave up.
pub const OPERATOR_ABANDONED_CODE: &str = "OperatorAbandoned";

const JOB_ID_CONSTRAINT: &str =
    "JOB_ID must name a pending job file directly: the non-empty, bare stem (no '/', no NUL, not \
     '.' or '..') of a regular file <runtime>/jobs/<JOB_ID>.json -- not a symlink, and not under \
     jobs/abandoned/";

/// Whether a file directly in a folder can have the name `<id>.json` and be the job `id`.
fn is_bare_stem(id: &str) -> bool {
    !id.is_empty() && !id.contains(['/', '\0']) && ![".", ".."].contains(&id)
}

/// Whether the record's own `job_id` is such a name.
pub(super) fn names_job_file(record: &Value) -> bool {
    matches!(record.get("job_id"), Some(Value::Str(id)) if is_bare_stem(id))
}

/// The job that is given up.
struct Given<'a> {
    path: &'a Path,
    id: &'a str,
    /// Processes that nobody can check do not hold it back.
    acknowledge: bool,
}

impl Given<'_> {
    /// `because` begins with what follows the word `refused`.
    fn refusal(&self, because: &str, evidence: Vec<(&str, Value)>) -> JobError {
        self.error(ErrorKind::JobAbandonRefusedError, because, evidence)
    }

    fn error(&self, kind: ErrorKind, because: &str, evidence: Vec<(&str, Value)>) -> JobError {
        let message = format!(
            "`resume --abandon {}` refused{because}",
            py_repr_str(self.id)
        );
        let mut facts = vec![("job_id", string(self.id))];
        facts.extend(evidence);
        let error = ControllerError::new(kind, message);
        error.with_evidence(runtime::evidence(facts)).into()
    }
}

impl Resuming<'_> {
    /// Gives up the open job of the file `<runtime_root>/jobs/<id>.json` and gives the final record.
    ///
    /// A record of this target is marked `FAILED`. A file that is no record, or one in an unknown
    /// format, is copied to `jobs/abandoned/` and then replaced. Refused, with nothing written: an id
    /// that names no job file, a record that is final, of another target or of a newer Controller, and a
    /// job of which something runs. When nobody can tell, `acknowledge` decides.
    pub fn abandon(&self, id: &OsStr, acknowledge: bool) -> Result<Value> {
        self.refuse_unnameable_roots()?;
        let Some(id) = id.to_str() else {
            let message = format!("the job id {} is not UTF-8", path_text(Path::new(id)));
            let error = WorkflowError::domain_refusal("D-007", message);
            return Err(JobError::Raised(error));
        };
        let (runtime_root, root) = (self.on.runtime_root, self.on.root);
        let path = self.named_file(id)?;
        let given = Given {
            path: &path,
            id: &file_job_id(&path),
            acknowledge,
        };
        let _lock = if py_is_dir(root) {
            // An anchor that is left may hold the lifecycle lock.
            self.clear_supervision(&given)?;
            Some(lock_lifecycle(runtime_root, root, self.on.processes)?)
        } else {
            None
        };
        self.on.interrupts.check()?;
        self.give_up(&given)
    }

    /// The job file that `id` names. An id that is no plain name is refused.
    fn named_file(&self, id: &str) -> Result<std::path::PathBuf> {
        let (runtime_root, root) = (self.on.runtime_root, self.on.root);
        let jobs = py_join(runtime_root, Path::new("jobs"));
        let refused = |detail: String| {
            let (generation, processes) = (self.on.generation, self.on.processes);
            let mut open: Vec<String> = pending_jobs(runtime_root, root, generation, processes)?
                .into_iter()
                .map(|job| job.job_id)
                .collect();
            open.sort_unstable();
            let named = match open.is_empty() {
                true => "none".to_owned(),
                false => open.join(", "),
            };
            let because = format!(
                ": {detail}. {JOB_ID_CONSTRAINT}. Pending job files for {}: {named}",
                path_text(root)
            );
            let open = strings(open.iter().map(String::as_str));
            let given = Given {
                path: &jobs,
                id,
                acknowledge: false,
            };
            Err(given.refusal(&because, vec![("pending_job_ids", open)]))
        };
        if !is_bare_stem(id) {
            return refused("it is not a bare job-file stem".to_owned());
        }
        let path = jobs.join(format!("{id}.json"));
        let shown = path_text(&path);
        if !job_file_paths(runtime_root).contains(&path) {
            return refused(format!("there is no job file {shown}"));
        }
        if job_entry(&path) != JobEntry::Regular {
            return refused(format!(
                "{shown} is not a regular file (a symlink, directory, FIFO or other special file is \
                 never read or replaced -- remove it by hand)"
            ));
        }
        let resolved = fs::canonicalize(&path).ok();
        let folder = resolved.as_deref().and_then(Path::parent);
        if folder.is_none() || folder != fs::canonicalize(&jobs).ok().as_deref() {
            return refused(format!(
                "{shown} does not resolve directly under {}",
                path_text(&jobs)
            ));
        }
        Ok(path)
    }

    /// Under the job's supervisor lock: refuses while something of the job runs, then ends an anchor
    /// that a lost Controller left. The anchor is the Controller's own process and does no work.
    fn clear_supervision(&self, given: &Given) -> Result<()> {
        let read = || {
            let (root, generation) = (self.on.root, self.on.generation);
            candidate(given.path, root, generation, Purpose::Abandon)
        };
        let Some(before) = read()? else {
            return Ok(());
        };
        let _lock = supervisor_lock_in(
            self.on.runtime_root,
            given.id,
            &before,
            "nothing was abandoned",
            self.on.processes,
            self.on.interrupts,
        )?;
        let Some(record) = read()? else {
            return Ok(());
        };
        let root = self.on.root;
        let is_codex = is_codex_owned_record(&record);
        self.refuse_live_worker(given, &record, |assessment| {
            let guidance = active_guidance(given.id, assessment, root, None)?;
            Ok(if is_codex {
                let resume = resume_command(root, None);
                format!("{guidance} `{resume}` ends a Codex worker it finds.")
            } else {
                self.with_follow(&guidance)
            })
        })?;
        let (owned, is_verifiable) = owned_work(&record, self.on.processes)?;
        if !owned.is_empty() {
            let then = abandon_command(given.id, root, false);
            let guidance = owned_guidance(given.id, &owned, root, Some(&then), is_codex)?;
            return Err(given.error(
                ErrorKind::LifecycleWorkerActiveError,
                &format!(", and no flag overrides it: {guidance}"),
                vec![("owned_processes", shown(&owned))],
            ));
        }
        if !is_verifiable && !given.acknowledge {
            let because = format!(
                " without --acknowledge-unverifiable-worker: job {}'s owned processes cannot be \
                 verified from here (/proc could not be listed, or a same-uid process's stat could \
                 not be read). If they are gone, state so with `{}`.",
                given.id,
                abandon_command(given.id, root, true)
            );
            let kind = ErrorKind::LifecycleWorkerUnverifiableError;
            return Err(given.error(kind, &because, Vec::new()));
        }
        let Some(anchor @ Value::Dict(_)) = record.get("worker_anchor") else {
            return Ok(());
        };
        self.on.interrupts.check()?;
        if !worker::proc_numbers_own_namespace(self.on.processes.root()) {
            // It cannot be ended from here. The lifecycle lock, which it holds, tells whether it runs.
            return Ok(());
        }
        let has_ended = end_recorded_process(self.on.processes.root(), anchor, KILL_SETTLE);
        if has_ended.map_err(JobError::Raised)? {
            return Ok(());
        }
        let message = format!(
            "`resume --abandon {}` could not end job {}'s stdin anchor (pid {}), which holds the \
             lifecycle lock -- nothing was abandoned",
            py_repr_str(given.id),
            given.id,
            text_of(anchor, "pid")?
        );
        let evidence = vec![
            ("job_id", string(given.id)),
            ("worker_anchor", anchor.clone()),
        ];
        let error = ControllerError::new(ErrorKind::LifecycleWorkerActiveError, message);
        Err(error.with_evidence(runtime::evidence(evidence)).into())
    }

    fn with_follow(&self, guidance: &str) -> String {
        let follow = follow_command(self.on.runtime_root, self.on.root);
        format!("{guidance} Follow it: `{follow}`")
    }

    /// What is known of the recorded worker, when there is one. It is refused while it runs, and also
    /// when nobody can tell, unless the operator takes the responsibility.
    fn refuse_live_worker(
        &self,
        given: &Given,
        record: &Value,
        guidance: impl FnOnce(&LivenessAssessment) -> Result<String>,
    ) -> Result<Option<LivenessAssessment>> {
        let nothing = dict(Vec::new());
        let process = match record.get("worker_process") {
            None | Some(Value::None) => return Ok(None),
            Some(process @ Value::Dict(_)) => process,
            Some(_) => &nothing,
        };
        let assessment = self.on.processes.assess(process);
        let assessment = assessment.map_err(JobError::Raised)?;
        let (kind, because) = if assessment.verdict == ACTIVE {
            let guidance = guidance(&assessment)?;
            (
                ErrorKind::LifecycleWorkerActiveError,
                format!(", and no flag overrides it: {guidance}"),
            )
        } else if assessment.verdict == UNVERIFIABLE && !given.acknowledge {
            let guidance = unverifiable_guidance(given.id, &assessment, self.on.root)?;
            (
                ErrorKind::LifecycleWorkerUnverifiableError,
                format!(" without --acknowledge-unverifiable-worker: {guidance}"),
            )
        } else {
            return Ok(Some(assessment));
        };
        let evidence = vec![("worker_liveness", assessment.to_dict())];
        Err(given.error(kind, &because, evidence))
    }

    /// The file is read again here, under the lifecycle lock.
    fn give_up(&self, given: &Given) -> Result<Value> {
        let (path, root) = (given.path, self.on.root);
        let shown = path_text(path);
        if job_entry(path) != JobEntry::Regular {
            let because = format!(": {shown} is no longer a regular file");
            return Err(given.refusal(&because, Vec::new()));
        }
        let raw = match read_bytes(path) {
            Ok(raw) => raw,
            Err(failed) => {
                let (error, clearing) = (failed.text(path), unreadable_clearing(path));
                let because = format!(
                    ": {shown} cannot be read ({error}), so its bytes cannot be set aside under \
                     jobs/abandoned/ -- {clearing}"
                );
                let evidence = vec![
                    ("error", string(error)),
                    ("clearing_command", string(clearing)),
                ];
                return Err(given.refusal(&because, evidence));
            }
        };
        let record = match loads_bytes(&raw) {
            Ok(record @ Value::Dict(_)) => record,
            // Only this reader refuses it. The record could name a worker that runs.
            Err(LoadsBytesError::Loads(LoadsError::OutOfDomain(error))) => {
                let clearing = manual_removal(path);
                let because = format!(
                    ": {shown} holds JSON that this Controller does not read ({error}), so it cannot \
                     tell whether its worker runs -- once nothing of the job runs, {clearing}"
                );
                let evidence = vec![
                    ("error", string(error)),
                    ("clearing_command", string(clearing)),
                ];
                return Err(given.refusal(&because, evidence));
            }
            _ => return self.replace(given, &raw, None),
        };
        if let Some(generation) = newer_generation(&record, self.on.generation) {
            let running = self.on.generation.unwrap_or(&Value::None);
            let because = format!(
                ": job {} was written by Controller generation {}, newer than this one ({}); it is \
                 left untouched, and `{}` clears it",
                given.id,
                text(generation)?,
                text(running)?,
                newer_generation_clearing(generation, root)?
            );
            let evidence = vec![
                ("record_generation", generation.clone()),
                ("running_generation", running.clone()),
            ];
            return Err(given.refusal(&because, evidence));
        }
        let (is_review, is_functional) = (is_review_record(&record), is_functional_record(&record));
        let is_ordinary = record.get("schema_version") == Some(&Value::int(SCHEMA_VERSION));
        if !is_review && !is_functional && !is_ordinary {
            return self.replace(given, &raw, event_seq(&record).map(Value::from));
        }
        self.refuse_foreign_or_final(given, &record)?;
        if (is_review || is_functional) && !names_job_file(&record) {
            let clearing = manual_removal(path);
            let because = format!(
                ": the `job_id` in {shown} names no job file -- once nothing of the job runs, {clearing}"
            );
            let evidence = vec![("clearing_command", string(clearing))];
            return Err(given.refusal(&because, evidence));
        }
        if is_review {
            self.end_review(record)
        } else if is_functional {
            self.end_functional(record)
        } else {
            self.mark_failed(given, record)
        }
    }

    fn refuse_foreign_or_final(&self, given: &Given, record: &Value) -> Result<()> {
        let root = path_text(self.on.root);
        let target = record.get("target_repo").unwrap_or(&Value::None);
        if *target != string(root.as_str()) {
            let because = format!(
                ": job {} belongs to target {}, not {root}",
                given.id,
                repr(target)?
            );
            return Err(given.refusal(&because, vec![("target_repo", target.clone())]));
        }
        match record.get("status") {
            Some(Value::Str(status)) if TERMINAL_STATUSES.contains(&status.as_str()) => {
                let because = format!(
                    ": job {} is already terminal ({status}) -- it is history, not a pending job",
                    given.id
                );
                Err(given.refusal(&because, vec![("status", string(status.as_str()))]))
            }
            _ => Ok(()),
        }
    }

    /// The final record of a job whose record can be read, whatever else is wrong with it.
    fn mark_failed(&self, given: &Given, mut record: Value) -> Result<Value> {
        let (runtime_root, root) = (self.on.runtime_root, self.on.root);
        let status = record.get("status").cloned().unwrap_or(Value::None);
        let is_codex = is_codex_owned_record(&record);
        let assessment = self.refuse_live_worker(given, &record, |assessment| {
            if is_codex {
                let then = abandon_command(given.id, root, false);
                active_guidance(given.id, assessment, root, Some(&then))
            } else {
                let guidance = active_guidance(given.id, assessment, root, None)?;
                Ok(self.with_follow(&guidance))
            }
        })?;
        if is_codex {
            settle_credentials(&record, runtime_root)?;
        }
        let recovered = if is_codex_worker_record(&record) {
            if status == string(STATUS_COMPLETED) {
                Some(self.with_site(|site| apply_landing(site, &mut record))?)
            } else {
                settle_worker_dir(runtime_root, given.id, true);
                None
            }
        } else if is_codex_carry_record(&record) {
            self.with_site(|site| end_without_carry_out(site, &mut record))?
        } else {
            None
        };
        let review = if is_codex_review_record(&record) {
            let block = required(&record, "codex_review")?;
            let ending = recover(runtime_root, given.id, block, RecoveryPath::Abandon)?;
            Some(Value::Dict(ending.evidence))
        } else {
            None
        };
        let validity = match checked(&record, root, self.on.generation)? {
            Checked::Valid => Value::None,
            Checked::Invalid(fault) => string(fault.reason),
            Checked::Unreadable => string("validate_record could not read the record's fields"),
        };
        let now = self.time();
        let evidence = dict(vec![
            ("code", string(OPERATOR_ABANDONED_CODE)),
            ("abandoned_status", status.clone()),
            ("validity", validity),
        ]);
        let mut evidence = with_landing_evidence(evidence, &record, recovered.as_ref());
        if let Some(review) = review {
            set(&mut evidence, "codex_review", review);
        }
        let is_carry = is_codex_carry_record(&record);
        if is_carry {
            let progress = carry_progress(required(&record, "codex_carry")?, root);
            set(&mut evidence, "codex_carry", progress);
        }
        set(&mut record, "status", string(STATUS_FAILED));
        set(&mut record, "transition_verified", Value::Bool(false));
        set(&mut record, "reconciliation_evidence", evidence);
        set(&mut record, "reconciled_at", now.clone());
        set(&mut record, "updated_at", now);
        if is_carry || is_codex_worker_record(&record) {
            name_kept_clone(&mut record, runtime_root, None)?;
        }
        if let Some(assessment) = assessment {
            let mut liveness = assessment.to_dict();
            let is_unverifiable = assessment.verdict == UNVERIFIABLE;
            set(&mut liveness, "acknowledged", Value::Bool(is_unverifiable));
            set(&mut record, "worker_liveness", liveness);
        }
        let details = dict(vec![("abandoned_status", status)]);
        self.write_abandoned(given, record, &details)
    }

    /// Copies the bytes to `jobs/abandoned/`, where no scan of the jobs looks, and then replaces the
    /// file. Of a record in an unknown format only the number of its last event is kept, so that the
    /// job's log goes on.
    fn replace(&self, given: &Given, raw: &[u8], event_seq: Option<Value>) -> Result<Value> {
        let runtime_root = self.on.runtime_root;
        let name = path_text(Path::new(given.path.file_name().unwrap_or_default()));
        let mut original = format!("jobs/abandoned/{name}");
        if py_join(runtime_root, Path::new(&original)).exists() {
            let id = new_job_id(self.on.clock).map_err(JobError::Raised)?;
            original = format!("{original}.{id}");
        }
        runtime::write_bytes(runtime_root, &original, raw)?;
        let now = self.time();
        let mut evidence = vec![
            ("code", string(OPERATOR_ABANDONED_CODE)),
            ("original", string(original.as_str())),
        ];
        let clone = WorkerLayout::new(runtime_root, given.id).worktree();
        if fs::symlink_metadata(&clone).is_ok() {
            evidence.push(("clone", string(path_text(&clone))));
        }
        let mut record = dict(vec![
            ("schema_version", Value::int(SCHEMA_VERSION)),
            ("job_id", string(given.id)),
            ("target_repo", Value::None),
            ("status", string(STATUS_FAILED)),
            ("reconciliation_evidence", dict(evidence)),
            ("reconciled_at", now.clone()),
            ("updated_at", now),
        ]);
        if let Some(event_seq) = event_seq {
            set(&mut record, "event_seq", event_seq);
        }
        let details = dict(vec![("original", string(original))]);
        self.write_abandoned(given, record, &details)
    }

    fn write_abandoned(&self, given: &Given, mut record: Value, details: &Value) -> Result<Value> {
        let (root, clock) = (self.on.runtime_root, self.on.clock);
        persist(root, given.id, &mut record, "abandoned", details, clock)?;
        Ok(record)
    }
}
