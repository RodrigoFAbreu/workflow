//! What `resume` does before it takes the lifecycle lock: it finds the jobs whose Controller is gone,
//! and goes on with the worker of each until everything that the job owns has ended.
//!
//! The supervisor lock of a job is held for all of it, and only what is read under that lock
//! decides. The lifecycle lock cannot be taken before, because the job's anchor holds it.

use std::path::Path;

use workflow_core::clock::Clock;
use workflow_core::pyfmt::os::path_text;
use workflow_platform::process::Interrupts;

use super::files::file_job_id;
use super::holds::{by_hand, listed, owned_guidance, owned_work, shown, tagged};
use super::job_processes::{after_the_anchor, anchor_end, job_processes, let_it_finish, JobFound};
use super::lifecycle::anchor_orphan_seconds;
use super::pending::{checked, Checked};
use super::processes::Processes;
use super::reattach::{follow_to_the_end, Recorder};
use super::{
    dict, is_codex_owned_record, job_file_paths, newer_generation, read_job_record, repr,
    resume_command, string, supervisor_lock_in, text_of, Result, SCHEMA_VERSION, STATUS_COMPLETED,
    STATUS_LAUNCHED, TERMINAL_STATUSES,
};
use crate::errors::{ControllerError, ErrorKind};
use crate::pynum::Num;
use crate::runtime;
use crate::value::Value;
use crate::worker::{
    self, LivenessAssessment, Reattach, Supervised, NOT_LIVE, POSSIBLY_LIVE, UNVERIFIABLE,
};

/// Follows a recorded worker: [`worker::reattach`], but for the parity cases, whose worker is a script.
pub(crate) type Follow<'a> =
    &'a dyn Fn(&Reattach<'_>, &mut Recorder<'_>) -> Result<Option<Supervised>>;

/// The Controller that goes on with the jobs of one target.
pub struct Supervising<'a> {
    pub runtime_root: &'a Path,
    /// The target.
    pub root: &'a Path,
    /// The running Controller's generation.
    pub generation: Option<&'a Value>,
    pub processes: &'a Processes<'a>,
    /// How long processes may outlive the worker before the job is left to them, in seconds. `None`
    /// is [`worker::DRAIN_DETACH_SECONDS`].
    pub drain_detach_seconds: Option<Num>,
    pub clock: &'a dyn Clock,
    /// The time of the usage budget, see [`usage_now`](super::usage_now).
    pub now: fn() -> f64,
    pub interrupts: &'a Interrupts,
}

/// Which records [`candidate`] takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Purpose {
    /// Valid ones whose worker was started.
    Resume,
    /// Also those that `resume` cannot reconcile, but not a newer Controller's.
    Abandon,
}

/// The record at `path`, when it is one to look after: a job of the target at `root`, named by its
/// own file, whose record has the state of a worker. An old record without it has no supervisor.
pub(crate) fn candidate(
    path: &Path,
    root: &Path,
    generation: Option<&Value>,
    purpose: Purpose,
) -> Result<Option<Value>> {
    let Some(record) = read_job_record(path) else {
        return Ok(None);
    };
    let is = |key: &str, text: String| record.get(key) == Some(&string(text));
    if !is("target_repo", path_text(root))
        || !is("job_id", file_job_id(path))
        || record.get("worker_state").is_none()
    {
        return Ok(None);
    }
    let status = match record.get("status") {
        Some(Value::Str(status)) => status.as_str(),
        _ => return Ok(None),
    };
    let is_open = match purpose {
        Purpose::Resume => {
            [STATUS_LAUNCHED, STATUS_COMPLETED].contains(&status)
                && matches!(checked(&record, root, generation)?, Checked::Valid)
        }
        Purpose::Abandon => {
            record.get("schema_version") == Some(&Value::int(SCHEMA_VERSION))
                && !TERMINAL_STATUSES.contains(&status)
                && newer_generation(&record, generation).is_none()
        }
    };
    Ok(is_open.then_some(record))
}

impl Supervising<'_> {
    /// Goes on with every job of the target whose worker was started and that is not Codex's, one
    /// after the other. The first error ends it: a job that another Controller watches, processes
    /// that nobody recorded, a drain that took too long, or a Ctrl-C.
    ///
    /// Afterwards a record is `COMPLETED`, or it is as before and the caller looks at it under the
    /// lifecycle lock.
    pub fn supervise_jobs(&self) -> Result<()> {
        self.supervise_jobs_with(&|record, recorder| worker::reattach(record, recorder))
    }

    pub(crate) fn supervise_jobs_with(&self, follow: Follow) -> Result<()> {
        for path in job_file_paths(self.runtime_root) {
            self.interrupts.check()?;
            let found = self.candidate(&path)?;
            if found.is_some_and(|record| !is_codex_owned_record(&record)) {
                self.supervise_job(&path, follow)?;
            }
        }
        Ok(())
    }

    fn candidate(&self, path: &Path) -> Result<Option<Value>> {
        candidate(path, self.root, self.generation, Purpose::Resume)
    }

    /// One job, under its supervisor lock, which every way out of here releases.
    ///
    /// The worker is followed when it runs, and when it is gone and a Controller had ended its
    /// session: then its stream says how the job ended. When it is gone and nobody had ended the
    /// session, only what it left is waited for. A worker that nobody can check is left alone.
    pub(crate) fn supervise_job(&self, path: &Path, follow: Follow) -> Result<()> {
        // For the message of a refusal, which tells the job's anchor from a Controller.
        let before = self.candidate(path)?.unwrap_or_else(|| dict(vec![]));
        let _lock = supervisor_lock_in(
            self.runtime_root,
            &file_job_id(path),
            &before,
            "nothing was reconciled",
            self.processes,
            self.interrupts,
        )?;
        let Some(record) = self.candidate(path)? else {
            return Ok(());
        };
        if record.get("status") != Some(&string(STATUS_LAUNCHED)) {
            return Ok(());
        }
        let Some(Value::Dict(_)) = record.get("worker_process") else {
            self.refuse_unrecorded_worker(&record)?;
            let scan = |record: &Value| owned_work(record, self.processes);
            let found = job_processes(&record, &scan, self.processes)?;
            return match found.worker.is_none() && found.anchor == POSSIBLY_LIVE {
                true => self.refuse_unusable_anchor(&record, &found, false),
                false => Ok(()),
            };
        };
        let streams = record.get("worker_streams").unwrap_or(&Value::None);
        let is_text = |key| matches!(streams.get(key), Some(Value::Str(_)));
        if !is_text("stdout_path") || !is_text("stderr_path") {
            return Ok(());
        }
        let found = job_processes(
            &record,
            &|record| owned_work(record, self.processes),
            self.processes,
        )?;
        self.refuse_unjudged_group(&record, &found)?;
        if found
            .worker
            .as_ref()
            .is_some_and(|it| it.verdict == UNVERIFIABLE)
        {
            return Ok(());
        }
        let is_running = found
            .worker
            .as_ref()
            .is_some_and(LivenessAssessment::leader_runs);
        self.refuse_unusable_anchor(&record, &found, is_running)?;
        if found.is_undecided && !found.run() {
            return Ok(());
        }
        follow_to_the_end(self, record, is_running, follow)
    }

    /// The worker has ended, and processes that may be the job's run in its group. Nothing is waited for or
    /// signalled. The anchor, which holds the lifecycle lock, goes on.
    fn refuse_unjudged_group(&self, record: &Value, found: &JobFound) -> Result<()> {
        let is_open =
            |it: &&LivenessAssessment| it.verdict == UNVERIFIABLE && it.left_members().is_some();
        if found.worker.as_ref().filter(is_open).is_none() {
            return Ok(());
        }
        let id = text_of(record, "job_id")?;
        let guidance = match found.owned.is_empty() {
            true => found.guidance(record, self.root)?,
            false => owned_guidance(&id, &found.owned, self.root, None, false, false)?,
        };
        let message = format!("job {id} was not followed and nothing was reconciled. {guidance}");
        let evidence = runtime::evidence(vec![
            ("job_id", string(id)),
            ("worker_liveness", found.liveness()),
            ("owned_processes", shown(&found.owned)),
        ]);
        let error = ControllerError::new(ErrorKind::LifecycleWorkerUnverifiableError, message);
        Err(error.with_evidence(evidence).into())
    }

    /// The job's stdin anchor cannot be decided, or the worker runs and its anchor is missing or gone. Without
    /// an anchor to signal, the standard input of the worker stays open and its session does not end. So
    /// nothing is followed, and nothing is signalled.
    fn refuse_unusable_anchor(
        &self,
        record: &Value,
        found: &JobFound,
        is_running: bool,
    ) -> Result<()> {
        if found.has_anchor() || (found.anchor == NOT_LIVE && !is_running) {
            return Ok(());
        }
        let id = text_of(record, "job_id")?;
        let anchor = record.get("worker_anchor").unwrap_or(&Value::None);
        let mut shown = "stdin anchor".to_owned();
        if let Value::Dict(_) = anchor {
            let pid = repr(anchor.get("pid").unwrap_or(&Value::None))?;
            shown = format!("stdin anchor (pid {pid})");
        }
        let why = if found.anchor == NOT_LIVE {
            "is not running or not recorded"
        } else if matches!(anchor, Value::Dict(_)) && !worker::start_recorded(anchor) {
            "was recorded without its start time: the process with that number may be another program's and \
             gets no signal"
        } else {
            "cannot be judged from its record and gets no signal"
        };
        let what = if is_running {
            let_it_finish(
                record,
                self.root,
                self.runtime_root,
                self.processes,
                found.anchor,
            )?
        } else {
            format!("{} {}", anchor_end(), after_the_anchor(&id, self.root))
        };
        let message = format!(
            "job {id}'s {shown} {why}, so the job was not followed and nothing was reconciled. {what}"
        );
        let evidence = runtime::evidence(vec![
            ("job_id", string(id)),
            ("worker_anchor", anchor.clone()),
            ("worker_liveness", found.liveness()),
        ]);
        let error = ControllerError::new(ErrorKind::LifecycleWorkerUnverifiableError, message);
        Err(error.with_evidence(evidence).into())
    }

    /// The Controller was lost after it had started the worker and before it had recorded it, so
    /// there is nothing to follow. A process with the job's tag is that worker, and only a person can
    /// end it. Without one the caller brings the record to an end, unless it is held.
    fn refuse_unrecorded_worker(&self, record: &Value) -> Result<()> {
        let tag = match record.get("ownership_tag") {
            Some(Value::Str(tag)) if !tag.is_empty() => tag,
            _ => return Ok(()),
        };
        let (found, _) = tagged(tag, self.processes)?;
        if found.is_empty() {
            return Ok(());
        }
        let (lines, pids) = listed(&found)?;
        let message = format!(
            "job {}'s Controller was lost between spawning its worker and recording it, so there \
             is nothing to re-attach to, but process(es) carrying its ownership tag are running: \
             {lines}. End that worker by hand {}; its stdin anchor then ends itself \
             within {} s, and a later `{}` reconciles the record (fail-closed) -- nothing was \
             reconciled",
            text_of(record, "job_id")?,
            by_hand(&pids),
            anchor_orphan_seconds(),
            resume_command(self.root, None)
        );
        let evidence = runtime::evidence(vec![
            (
                "job_id",
                record.get("job_id").cloned().unwrap_or(Value::None),
            ),
            ("tagged_processes", shown(&found)),
        ]);
        let error = ControllerError::new(ErrorKind::LifecycleWorkerActiveError, message);
        Err(error.with_evidence(evidence).into())
    }
}
