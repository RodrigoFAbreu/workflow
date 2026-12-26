//! Why a record must wait: its worker, or something that the worker left, still runs or cannot be
//! checked. Only an observation says that nothing runs. Whatever cannot be read holds the record.

use std::path::Path;

use super::processes::Processes;
use super::record::set;
use super::{
    abandon_command, dict, repr, resume_command, string, text_of, Result, STATUS_LAUNCHED,
};
use crate::value::Value;
use crate::worker::{self, LivenessAssessment, OwnedProcess, ACTIVE, INACTIVE, POSSIBLY_LIVE};

/// The recorded worker runs.
pub const RESUME_WORKER_ACTIVE: &str = "worker_active";
/// Nobody can tell whether the recorded worker, or what it owns, runs.
pub const RESUME_WORKER_UNVERIFIABLE: &str = "worker_unverifiable";
/// The worker has ended, and processes that the job owns still run.
pub const RESUME_OWNED_WORK_ACTIVE: &str = "owned_work_active";
/// The outcomes under which `resume` leaves a record as it is.
pub const RESUME_HELD_OUTCOMES: [&str; 3] = [
    RESUME_WORKER_ACTIVE,
    RESUME_WORKER_UNVERIFIABLE,
    RESUME_OWNED_WORK_ACTIVE,
];

/// Why a record is not reconciled yet.
#[derive(Clone, Debug)]
pub struct Hold {
    /// One of [`RESUME_HELD_OUTCOMES`].
    pub outcome: &'static str,
    /// What runs, and what to do about it.
    pub reason: String,
    /// What was observed: `liveness` or `owned_processes`.
    observed: Option<(&'static str, Value)>,
}

impl Hold {
    /// The record with this hold as `resume_marked`. It is for the answer of `resume`, never for
    /// the disk.
    pub fn marked(self, record: &Value) -> Value {
        let mut mark = dict(vec![
            ("outcome", string(self.outcome)),
            ("reason", string(self.reason)),
        ]);
        if let Some((key, observed)) = self.observed {
            set(&mut mark, key, observed);
        }
        let mut record = record.clone();
        set(&mut record, "resume_marked", mark);
        record
    }
}

/// What to do about a worker that runs. `then` is the command to run afterwards, `resume` unless
/// it is given. When only members of the group were found, its number may be in use again, so they
/// are to be looked at first.
pub(crate) fn active_guidance(
    job_id: &str,
    assessment: &LivenessAssessment,
    root: &Path,
    then: Option<&str>,
) -> Result<String> {
    let resume = resume_command(root, None);
    let then = then.unwrap_or(&resume);
    let pid = text_of(&assessment.recorded, "pid")?;
    let pgid = text_of(&assessment.recorded, "pgid")?;
    let scanned = assessment.process.as_ref();
    let Some(scanned) = scanned.filter(|process| process.basis == "member_scan") else {
        return Ok(format!(
            "Job {job_id}'s recorded worker is running: pid {pid}, process group {pgid}. Wait for \
             it, or end that group (`kill -TERM -- -{pgid}`); then run `{then}`."
        ));
    };
    let members: Vec<String> = scanned.members.iter().map(worker::int_text).collect();
    let members = members.join(", ");
    Ok(format!(
        "Job {job_id}'s recorded worker leader (pid {pid}) is not running, but running process(es) \
         {members} are in its recorded process group {pgid}. That group number may have been \
         reused since the job started: verify those processes (`ps -o pid,pgid,lstart,args -g \
         {pgid}`) before ending the group (`kill -TERM -- -{pgid}`), or wait for them; then run \
         `{then}`."
    ))
}

fn context_text(context: &Value) -> Result<String> {
    let fields = ["hostname", "machine_id", "boot_id", "pid_namespace"];
    let shown: Result<Vec<String>> = fields
        .into_iter()
        .map(|field| {
            let value = context.get(field).unwrap_or(&Value::None);
            Ok(format!("{field}={}", repr(value)?))
        })
        .collect();
    Ok(shown?.join(", "))
}

/// What to do about a worker that cannot be checked. It names no process group, because nothing
/// here ties the recorded number to a process.
pub(crate) fn unverifiable_guidance(
    job_id: &str,
    assessment: &LivenessAssessment,
    root: &Path,
) -> Result<String> {
    let process = assessment.process.as_ref();
    let zombie = match process.is_some_and(|process| process.answer == POSSIBLY_LIVE) {
        true => "killpg cannot tell a running member of the recorded process group from a zombie. ",
        false => "",
    };
    Ok(format!(
        "Job {job_id}'s recorded worker cannot be verified from here: {}. Recorded context: {}; \
         current context: {}. {zombie}No process group is named, because the recorded one cannot \
         be tied to anything running here. If that worker is gone, state so with `{}`.",
        assessment.reason,
        context_text(&assessment.recorded)?,
        context_text(&assessment.current.to_dict())?,
        abandon_command(job_id, root, true)
    ))
}

/// `pid N (COMMAND LINE)` for each process, and their ids for a `kill`.
pub(super) fn listed(processes: &[OwnedProcess]) -> Result<(String, String)> {
    let mut lines = Vec::new();
    for process in processes {
        let cmdline = match process.cmdline.truthy() {
            true => super::text(&process.cmdline)?,
            false => "command line unreadable".to_owned(),
        };
        lines.push(format!(
            "pid {} ({cmdline})",
            worker::int_text(&process.pid)
        ));
    }
    let pids: Vec<String> = processes
        .iter()
        .map(|process| worker::int_text(&process.pid))
        .collect();
    Ok((lines.join(", "), pids.join(" ")))
}

/// The command that ends the processes `pids`, for a sentence. A number that `/proc` has from another
/// namespace is no argument for it.
pub(super) fn by_hand(pids: &str) -> String {
    match worker::proc_numbers_own_namespace(Path::new(worker::PROC)) {
        true => format!("(`kill {pids}`)"),
        false => {
            "(their numbers are those of another PID namespace and mean nothing here)".to_owned()
        }
    }
}

/// What to do about the processes that a job still owns. `then` is as for a running worker.
/// `resume_ends` is for a record of Codex, whose processes `resume` ends itself.
pub(crate) fn owned_guidance(
    job_id: &str,
    owned: &[OwnedProcess],
    root: &Path,
    then: Option<&str>,
    resume_ends: bool,
) -> Result<String> {
    let (lines, pids) = listed(owned)?;
    let resume = resume_command(root, None);
    let (then, count, by_hand) = (then.unwrap_or(&resume), owned.len(), by_hand(&pids));
    if resume_ends {
        return Ok(format!(
            "Job {job_id}'s {count} process(es) it owns are still running: {lines}. `{resume}` \
             ends them (it ends a Codex worker it finds); or end them yourself {by_hand} and \
             then run `{then}`."
        ));
    }
    Ok(format!(
        "Job {job_id}'s worker has ended, but {count} process(es) it owns are still running: \
         {lines}. Wait for them, or end them {by_hand}; then run `{then}`."
    ))
}

/// The processes that the job of `record` still owns, and whether every process of this user could
/// be judged. Without that, an empty list does not mean that none is left.
///
/// A process is the job's when it is in the worker's group, carries the job's tag, or is one that
/// the record names. The run of a generator has a tag of its own.
pub fn owned_work(record: &Value, processes: &Processes) -> Result<(Vec<OwnedProcess>, bool)> {
    let tag_of = |block: &'_ Value| match block.get("ownership_tag") {
        Some(Value::Str(tag)) if !tag.is_empty() => Some(tag.clone()),
        _ => None,
    };
    let field = |key| record.get(key).unwrap_or(&Value::None);
    let recorded = match field("worker_state").get("owned_processes") {
        Some(Value::List(recorded)) => recorded.as_slice(),
        _ => &[],
    };
    let tag = tag_of(record);
    let of = (
        tag.as_deref(),
        field("worker_process"),
        field("worker_anchor"),
        recorded,
    );
    let (mut owned, mut verifiable) = worker::scan_recorded_in(of, processes.reaper())?;
    if let Some(tag) = tag_of(field("regeneration")) {
        let (more, all_seen) = tagged(&tag, processes)?;
        let is_new = |process: &OwnedProcess| owned.iter().all(|known| known.pid != process.pid);
        let more: Vec<OwnedProcess> = more.into_iter().filter(is_new).collect();
        owned.extend(more);
        verifiable &= all_seen;
    }
    Ok((owned, verifiable))
}

/// The processes that carry `tag`, and whether every process could be judged.
pub(super) fn tagged(tag: &str, processes: &Processes) -> Result<(Vec<OwnedProcess>, bool)> {
    let of = (Some(tag), &Value::None, &Value::None, &[][..]);
    Ok(worker::scan_recorded_in(of, processes.reaper())?)
}

pub(super) fn shown(owned: &[OwnedProcess]) -> Value {
    Value::List(owned.iter().map(OwnedProcess::to_dict).collect())
}

/// The hold of a recorded worker that runs or cannot be checked. A record that names no worker is
/// not held by this.
fn worker_hold(record: &Value, root: &Path, processes: &Processes) -> Result<Option<Hold>> {
    let worker_process = match record.get("worker_process") {
        None | Some(Value::None) => return Ok(None),
        Some(worker_process) => worker_process,
    };
    let assessment = processes
        .assess(worker_process)
        .map_err(super::JobError::Raised)?;
    if assessment.verdict == INACTIVE {
        return Ok(None);
    }
    let job_id = &text_of(record, "job_id")?;
    let (outcome, reason) = match assessment.verdict == ACTIVE {
        true => (
            RESUME_WORKER_ACTIVE,
            active_guidance(job_id, &assessment, root, None)?,
        ),
        false => (
            RESUME_WORKER_UNVERIFIABLE,
            unverifiable_guidance(job_id, &assessment, root)?,
        ),
    };
    Ok(Some(Hold {
        outcome,
        reason,
        observed: Some(("liveness", assessment.to_dict())),
    }))
}

/// Why the record must not be reconciled yet, or `None` when nothing of its job runs any more.
///
/// A record without `worker_state` is an old one. It is judged by its worker alone, and only while
/// it is `LAUNCHED`. The job's anchor is no work: it holds nothing here.
pub fn owned_work_hold(record: &Value, root: &Path, processes: &Processes) -> Result<Option<Hold>> {
    let is_old = record.get("worker_state").is_none();
    if is_old && record.get("status") != Some(&string(STATUS_LAUNCHED)) {
        return Ok(None);
    }
    let held = worker_hold(record, root, processes)?;
    if is_old || held.is_some() {
        return Ok(held);
    }
    let job_id = &text_of(record, "job_id")?;
    let (owned, verifiable) = owned_work(record, processes)?;
    if !owned.is_empty() {
        return Ok(Some(Hold {
            outcome: RESUME_OWNED_WORK_ACTIVE,
            reason: owned_guidance(job_id, &owned, root, None, false)?,
            observed: Some(("owned_processes", shown(&owned))),
        }));
    }
    if verifiable {
        return Ok(None);
    }
    let reason = format!(
        "Job {job_id}'s owned processes cannot be verified from here: /proc could not be listed, or \
         a same-uid process's stat could not be read, so none is assumed gone. Run `{}` again once \
         /proc is readable.",
        resume_command(root, None)
    );
    Ok(Some(Hold {
        outcome: RESUME_WORKER_UNVERIFIABLE,
        reason,
        observed: None,
    }))
}

/// What the worker of an open job, or what it left, is doing.
pub(super) fn pending_activity(
    record: &Value,
    root: &Path,
    processes: &Processes,
) -> Result<String> {
    if let Some(held) = owned_work_hold(record, root, processes)? {
        return Ok(format!("not yet reconciled, and held: {}", held.reason));
    }
    let state = text_of(record.get("worker_state").unwrap_or(&Value::None), "state")?;
    Ok(format!(
        "not yet reconciled (worker_state {state}; no worker or owned process is running)"
    ))
}
