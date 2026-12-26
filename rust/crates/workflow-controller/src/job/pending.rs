//! The open jobs of a target: every job file that `resume` still has to bring to an end, or stops
//! at. No new step starts while there is one.
//!
//! A file that cannot be read could be the record of this target's running job, so it counts.

use std::path::Path;

use workflow_core::pyfmt::os::{path_text, read_text, ReadTextFail};

use super::files::file_job_id;
use super::holds::pending_activity;
use super::processes::Processes;
use super::validity::Invalid;
use super::{
    abandon_command, dict, job_entry, job_file_paths, manual_removal, newer_generation,
    newer_generation_clearing, repr, resume_command, string, unreadable_clearing, validate_record,
    JobEntry, JobError, Result, NON_TERMINAL_STATUSES, STATUS_COMPLETED, STATUS_LAUNCHED,
    TERMINAL_STATUSES,
};
use crate::errors::{ControllerError, ErrorKind};
use crate::runtime;
use crate::value::{loads, LoadsError, Value};
use crate::version::read_text_exception;

/// A job file that is still to be reconciled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingJob {
    /// The name of the file without `.json`.
    pub job_id: String,
    /// `None` when the file has no record, or its status is no text.
    pub status: Option<String>,
    pub clearing_command: String,
    pub reason: String,
}

impl PendingJob {
    pub fn to_dict(&self) -> Value {
        dict(vec![
            ("job_id", string(&self.job_id)),
            ("status", self.status.as_ref().map_or(Value::None, string)),
            ("clearing_command", string(&self.clearing_command)),
        ])
    }
}

/// How [`checked`] finds a record.
pub(super) enum Checked {
    Valid,
    Invalid(Box<Invalid>),
    /// A malformed field ended the check with an error.
    Unreadable,
}

/// [`validate_record`] for a report: an error that a record's own content causes is an answer. A
/// refusal, as for the target's own state, is still an error.
pub(super) fn checked(record: &Value, root: &Path, generation: Option<&Value>) -> Result<Checked> {
    const OF_THE_CONTENT: [&str; 5] = [
        "AttributeError",
        "TypeError",
        "ValueError",
        "KeyError",
        "OSError",
    ];
    match validate_record(record, root, generation) {
        Ok(None) => Ok(Checked::Valid),
        Ok(Some(fault)) => Ok(Checked::Invalid(Box::new(fault))),
        Err(JobError::Raised(error)) if OF_THE_CONTENT.iter().any(|class| error.is_a(class)) => {
            Ok(Checked::Unreadable)
        }
        Err(error) => Err(error),
    }
}

/// The open jobs of the target at `root`, in the order of their files. It writes nothing, and it
/// opens regular files only. `generation` is the running Controller's.
///
/// Each says how it is cleared: `resume` takes a record that it can reconcile, `resume --abandon`
/// one that it cannot, the `resume` of a newer Controller that Controller's own, and a person the
/// file that no command can replace.
pub fn pending_jobs(
    runtime_root: &Path,
    root: &Path,
    generation: Option<&Value>,
    processes: &Processes,
) -> Result<Vec<PendingJob>> {
    let mut pending = Vec::new();
    for path in job_file_paths(runtime_root) {
        let job_id = file_job_id(&path);
        let without_record = |job_id: String, clearing_command, reason: String| PendingJob {
            job_id,
            status: None,
            clearing_command,
            reason,
        };
        match job_entry(&path) {
            JobEntry::Vanished => continue,
            JobEntry::Other => {
                let reason = "not a regular file: it is never opened, and `resume --abandon` \
                              replaces only regular files";
                let clearing = manual_removal(&path);
                pending.push(without_record(job_id, clearing, reason.to_owned()));
                continue;
            }
            JobEntry::Regular => {}
        }
        let record = match read_text(&path) {
            Ok(text) => match loads(&text) {
                // `resume --abandon` refuses it: nobody can tell whether its worker runs.
                Err(LoadsError::OutOfDomain(error)) => {
                    let reason = format!(
                        "it holds JSON that this Controller does not read ({error}), so its target \
                         cannot be read (it could be this target's record); it is removed by hand \
                         once nothing of its job runs"
                    );
                    pending.push(without_record(job_id, manual_removal(&path), reason));
                    continue;
                }
                read => read.ok(),
            },
            Err(ReadTextFail::Decode(_)) => None,
            Err(failed) => {
                let reason = format!(
                    "it cannot be read ({}), and `resume --abandon` cannot set unreadable bytes \
                     aside (it could be this target's record)",
                    read_text_exception(&path, failed).message()
                );
                pending.push(without_record(job_id, unreadable_clearing(&path), reason));
                continue;
            }
        };
        let Some(record @ Value::Dict(_)) = record else {
            let reason = "it does not parse as a JSON object, so its target cannot be read (it \
                          could be this target's record)";
            let clearing = abandon_command(&job_id, root, false);
            pending.push(without_record(job_id, clearing, reason.to_owned()));
            continue;
        };
        if record.get("target_repo") != Some(&string(path_text(root))) {
            continue;
        }
        let status = match record.get("status") {
            Some(Value::Str(status)) => Some(status.clone()),
            _ => None,
        };
        let has_ended = |status: &String| TERMINAL_STATUSES.contains(&status.as_str());
        if status.as_ref().is_some_and(has_ended) {
            continue;
        }
        let status_text = status.as_deref();
        let (clearing_command, reason) =
            clearing(&record, &job_id, status_text, root, generation, processes)?;
        pending.push(PendingJob {
            job_id,
            status,
            clearing_command,
            reason,
        });
    }
    Ok(pending)
}

/// The command that clears a record of this target, and why it is open.
fn clearing(
    record: &Value,
    job_id: &str,
    status: Option<&str>,
    root: &Path,
    generation: Option<&Value>,
    processes: &Processes,
) -> Result<(String, String)> {
    if let Some(newer) = newer_generation(record, generation) {
        let shown = super::text(newer)?;
        let reason = format!(
            "written by Controller generation {shown}, newer than this one; that generation's own \
             `resume` clears it"
        );
        return Ok((newer_generation_clearing(newer, root)?, reason));
    }
    let abandon = || abandon_command(job_id, root, false);
    let why = match checked(record, root, generation)? {
        Checked::Valid => None,
        Checked::Invalid(fault) => Some(fault.reason),
        Checked::Unreadable => Some("its fields could not be read"),
    };
    if let Some(why) = why {
        return Ok((abandon(), format!("`resume` cannot reconcile it ({why})")));
    }
    let Some(status) = status.filter(|status| NON_TERMINAL_STATUSES.contains(status)) else {
        let status = repr(record.get("status").unwrap_or(&Value::None))?;
        let reason = format!("its status {status} is outside the job-status enumeration");
        return Ok((abandon(), reason));
    };
    let had_worker = [STATUS_LAUNCHED, STATUS_COMPLETED].contains(&status);
    let reason = match had_worker && record.get("worker_state").is_some() {
        true => pending_activity(record, root, processes)?,
        false => "not yet reconciled".to_owned(),
    };
    Ok((resume_command(root, None), reason))
}

/// Refuses a step while a job of the target is open, so that a worker which a lost Controller
/// started never gets a second one beside it. The caller holds the lifecycle lock.
pub fn refuse_pending_jobs(
    runtime_root: &Path,
    root: &Path,
    generation: Option<&Value>,
    processes: &Processes,
) -> Result<()> {
    let pending = pending_jobs(runtime_root, root, generation, processes)?;
    if pending.is_empty() {
        return Ok(());
    }
    let one = |entry: &PendingJob| {
        let status = entry.status.as_deref().filter(|status| !status.is_empty());
        format!(
            "job {} ({}: {}) -- clear it with `{}`",
            entry.job_id,
            status.unwrap_or("unreadable"),
            entry.reason,
            entry.clearing_command
        )
    };
    let listed: Vec<String> = pending.iter().map(one).collect();
    let message = format!(
        "refusing to decide or launch for {}: {} earlier job file(s) are pending reconciliation, \
         and `step`/`run` refuse until each is cleared -- {}",
        path_text(root),
        pending.len(),
        listed.join("; ")
    );
    let shown = pending.iter().map(PendingJob::to_dict).collect();
    let evidence = runtime::evidence(vec![("pending_jobs", Value::List(shown))]);
    let error = ControllerError::new(ErrorKind::PendingJobReconciliationError, message);
    Err(error.with_evidence(evidence).into())
}
