//! What runs of a job by its record. One rule, for `resume`, `--abandon` and its flag and for every kind
//! of job.

use std::path::Path;

use workflow_core::pyfmt::conv::PyInt;
use workflow_core::pyfmt::os::py_is_dir;
use workflow_core::pyfmt::py_repr_str;

use super::files::{abandon_command, follow_command, group_label, resume_command};
use super::holds::{owned_work, shown, unverifiable_guidance};
use super::lifecycle::anchor_orphan_seconds;
use super::processes::Processes;
use super::{repr, string, text_of, JobError, Result};
use crate::errors::{ControllerError, ErrorKind};
use crate::value::Value;
use crate::worker::{
    carries_tag, int_text, recorded_group, LivenessAssessment, OwnedProcess, ACTIVE, INACTIVE,
    LIVE, NOT_LIVE, POSSIBLY_LIVE, UNVERIFIABLE,
};

/// What a person can do about a process that no signal of the Controller ends.
pub(super) const BY_HAND: &str =
    "End them by hand with the account that may, wait until they have ended, or restart the computer; \
     then run";

/// Finds the job's other processes in a record, and whether every process could be read.
type Scan<'a> = dyn Fn(&Value) -> Result<(Vec<OwnedProcess>, bool)> + 'a;

/// The processes of a job that were looked for once.
pub(super) struct JobFound {
    /// The recorded worker, when there is one.
    pub worker: Option<LivenessAssessment>,
    /// The job's other processes.
    pub owned: Vec<OwnedProcess>,
    /// [`LIVE`], [`crate::worker::NOT_LIVE`] or [`POSSIBLY_LIVE`].
    pub anchor: &'static str,
    /// Something cannot be decided.
    pub is_undecided: bool,
}

/// 1. A process is the job's when it is the recorded leader or anchor (number, start time and boot; a
///    zombie leader counts), carries the job's mark, or is named in `owned_processes` with its start time,
///    in this boot.
/// 2. A group's members are the job's while its leader is matched so. In another boot, or when another process
///    has the leader's number, the group is over, and its number says nothing. When the leader has only ended, a
///    running member that is not the job's by 1 cannot be decided.
/// 3. What cannot be decided (such a member, no start time, a foreign or unreadable `/proc`, a damaged block)
///    is never ended and never waited for: the refusal names the flag.
pub(super) fn job_processes(
    record: &Value,
    scan: &Scan,
    processes: &Processes,
) -> Result<JobFound> {
    let (owned, is_verifiable) = scan(record)?;
    let worker = worker_among(record, &owned, scan, processes)?;
    let anchor = processes.anchor_state(record)?;
    let is_open = |found: &LivenessAssessment| found.verdict == UNVERIFIABLE;
    Ok(JobFound {
        is_undecided: worker.as_ref().is_some_and(is_open)
            || !is_verifiable
            || anchor == POSSIBLY_LIVE,
        worker,
        owned,
        anchor,
    })
}

/// The liveness of the worker of `record`, when there is one, without the members of its group that are surely
/// the job's.
pub(crate) fn recorded_worker(
    record: &Value,
    processes: &Processes,
) -> Result<Option<LivenessAssessment>> {
    let scan = |record: &Value| owned_work(record, processes);
    let worker = assessed(record, processes)?;
    if worker.as_ref().is_none_or(|it| it.left_members().is_none()) {
        return Ok(worker);
    }
    worker_among(record, &scan(record)?.0, &scan, processes)
}

fn assessed(record: &Value, processes: &Processes) -> Result<Option<LivenessAssessment>> {
    match record.get("worker_process") {
        None | Some(Value::None) => Ok(None),
        Some(process) => Ok(Some(processes.assess(process).map_err(JobError::Raised)?)),
    }
}

/// [`recorded_worker`] beside the job's `owned` processes. One with the mark that is not among them is a
/// recognised daemon.
fn worker_among(
    record: &Value,
    owned: &[OwnedProcess],
    scan: &Scan,
    processes: &Processes,
) -> Result<Option<LivenessAssessment>> {
    let nothing = Value::None;
    let holders = [record, record.get("regeneration").unwrap_or(&nothing)];
    let tag = |holder: &&Value| match holder.get("ownership_tag") {
        Some(Value::Str(tag)) if !tag.is_empty() => Some(tag.clone()),
        _ => None,
    };
    let tags: Vec<String> = holders.iter().filter_map(tag).collect();
    let is_marked = |pid: &PyInt| {
        let pid = pid.to_i64().and_then(|pid| i32::try_from(pid).ok());
        pid.is_some_and(|pid| {
            tags.iter()
                .any(|tag| carries_tag(processes.root(), pid, tag))
        })
    };
    let rest = |found: LivenessAssessment, owned: &[OwnedProcess]| {
        found.rest_of_group(|pid| owned.iter().any(|it| it.pid == *pid) || is_marked(pid))
    };
    let Some(found) = assessed(record, processes)? else {
        return Ok(None);
    };
    let found = rest(found, owned);
    if found.verdict == INACTIVE || found.left_members().is_none() {
        return Ok(Some(found));
    }
    // A member may have ended or started between the two looks.
    let again = assessed(record, processes)?;
    let owned = scan(record)?.0;
    Ok(again.map(|found| rest(found, &owned)))
}

impl JobFound {
    /// The recorded worker, when its leader runs or is a zombie whose group runs.
    pub fn led(&self) -> Option<&LivenessAssessment> {
        self.worker.as_ref().filter(|found| found.verdict == ACTIVE)
    }

    pub fn run(&self) -> bool {
        self.led().is_some() || !self.owned.is_empty()
    }

    pub fn liveness(&self) -> Value {
        let worker = self.worker.as_ref();
        worker.map_or(Value::None, LivenessAssessment::to_dict)
    }

    /// The liveness for the record of a job that its operator closed.
    pub fn acknowledged(&self) -> Option<Value> {
        let mut liveness = self.worker.as_ref()?.to_dict();
        super::record::set(
            &mut liveness,
            "acknowledged",
            Value::Bool(self.is_undecided),
        );
        Some(liveness)
    }

    /// What a person can do about what cannot be decided. No process is named to end.
    pub fn undecided_guidance(
        &self,
        record: &Value,
        of_worker: &dyn Fn(&LivenessAssessment) -> Result<String>,
        root: &Path,
    ) -> Result<String> {
        if let Some(worker) = self.worker.as_ref().filter(|it| it.verdict == UNVERIFIABLE) {
            let guidance = of_worker(worker)?;
            return Ok(match self.anchor == NOT_LIVE {
                true => guidance,
                false => format!("{guidance} {}", anchor_end()),
            });
        }
        let id = text_of(record, "job_id")?;
        if self.anchor == POSSIBLY_LIVE {
            let pid = record
                .get("worker_anchor")
                .and_then(|anchor| anchor.get("pid"));
            return Ok(format!(
                "Job {id}'s recorded stdin anchor (pid {}) cannot be verified from here: a process with \
                 that number may be another program's, so it gets no signal. {} {}.",
                repr(pid.unwrap_or(&Value::None))?,
                anchor_end(),
                after_the_anchor(&id, root)
            ));
        }
        Ok(format!(
            "Job {id}'s processes cannot be verified from here: /proc could not be listed or belongs to \
             another pid namespace, a same-uid process's stat could not be read, or a process has the number \
             of a recorded one that has no start time, so none is assumed gone. If they are gone, state so \
             with `{}`.",
            abandon_command(&id, root, true)
        ))
    }

    /// No flag closes a record while a process that is surely the job's runs. `resume` ends those.
    pub fn refuse_running(&self, record: &Value, root: &Path) -> Result<()> {
        if !self.run() {
            return Ok(());
        }
        let id = text_of(record, "job_id")?;
        let (listed, by_hand, evidence);
        if let Some(led) = self.led() {
            let pid = text_of(&led.recorded, "pid")?;
            listed = format!("pid {pid}, process group {pid}");
            by_hand = end_by_hand(led)?;
            evidence = ("worker_liveness", led.to_dict());
        } else {
            let pids = pids_of(&self.owned);
            listed = format!("pids {}", pids.join(", "));
            by_hand = format!("kill {}", pids.join(" "));
            evidence = ("owned_processes", shown(&self.owned));
        }
        let message = format!(
            "`resume --abandon {}` refused, and no flag overrides it: job {id}'s {} processes run ({listed}). \
             `{}` ends them; or end them yourself (`{by_hand}`) and run this again",
            py_repr_str(&id),
            group_label(record)?,
            ending_command(&id, root)
        );
        refused(
            ErrorKind::LifecycleWorkerActiveError,
            message,
            &id,
            evidence,
        )
    }

    pub fn guidance(&self, record: &Value, root: &Path) -> Result<String> {
        let id = text_of(record, "job_id")?;
        let of_worker = |found: &LivenessAssessment| unverifiable_guidance(&id, found, root);
        self.undecided_guidance(record, &of_worker, root)
    }

    pub fn has_anchor(&self) -> bool {
        self.anchor == LIVE
    }
}

/// What becomes of a stdin anchor that gets no signal.
pub(super) fn anchor_end() -> String {
    format!(
        "The stdin anchor ends itself within {} s of the last process that carries the job's mark, and holds \
         the lifecycle lock until then. The open record keeps `step` away until it is closed.",
        anchor_orphan_seconds()
    )
}

/// The way on after that. The number of an anchor that cannot be judged can stay in use.
pub(super) fn after_the_anchor(id: &str, root: &Path) -> String {
    let then = ending_command(id, root);
    format!(
        "After that run `{then}`; if the number is still in use then, close the record with `{}`, which signals \
         nothing that is not surely the job's",
        abandon_command(id, root, true)
    )
}

pub(super) fn refused<T>(
    kind: ErrorKind,
    message: String,
    id: &str,
    evidence: (&str, Value),
) -> Result<T> {
    let evidence = crate::runtime::evidence(vec![("job_id", string(id)), evidence]);
    Err(ControllerError::new(kind, message)
        .with_evidence(evidence)
        .into())
}

pub(super) fn pids_of(owned: &[OwnedProcess]) -> Vec<String> {
    owned.iter().map(|it| int_text(&it.pid)).collect()
}

/// The command that ends a worker whose recorded leader is matched: its group, or its number alone when it is
/// not in its own group. For a zombie the running members are named then.
pub(super) fn end_by_hand(found: &LivenessAssessment) -> Result<String> {
    if let Some(group) = recorded_group(found) {
        return Ok(format!("kill -TERM -- -{group}"));
    }
    let process = found.process.as_ref();
    Ok(match process.filter(|it| it.basis == "member_scan") {
        Some(process) => {
            let members: Vec<String> = process.members.iter().map(int_text).collect();
            format!("kill {}", members.join(" "))
        }
        None => format!("kill {}", text_of(&found.recorded, "pid")?),
    })
}

/// The command that ends the processes of a review, a tester or a Codex job. `resume` refuses a record whose
/// root is gone.
pub(super) fn ending_command(id: &str, root: &Path) -> String {
    match py_is_dir(root) {
        true => resume_command(root, None),
        false => abandon_command(id, root, false),
    }
}

/// What to do about a worker that surely is the job's and that cannot be followed. The command that ends it is
/// named only while the recorded leader is matched at this moment.
pub(super) fn let_it_finish(
    record: &Value,
    root: &Path,
    runtime_root: &Path,
    processes: &Processes,
    anchor: &str,
) -> Result<String> {
    let follow = follow_command(runtime_root, root);
    let text = format!(
        "Its worker may still be doing good work: watch its log with `{follow}` and let its turn finish"
    );
    let mut then = format!("run `{}`", resume_command(root, None));
    if anchor == POSSIBLY_LIVE {
        let seconds = anchor_orphan_seconds();
        then = format!("wait up to {seconds} s, in which the anchor ends itself, and {then}");
    }
    let found = recorded_worker(record, processes)?.filter(|found| found.verdict == ACTIVE);
    let Some(found) = found else {
        return Ok(format!("{text}; then {then}"));
    };
    Ok(format!(
        "{text}. It does not end by itself then, because its input stays open: when its turn has finished, or \
         to stop it now, end it (`{}`); then {then}",
        end_by_hand(&found)?
    ))
}
