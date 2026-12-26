//! Whether a recorded worker still runs. `inactive` lets another worker start in the same
//! repository, so only an observation gives it: whatever cannot be read is `unverifiable`.

use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::conv::{py_int_from_str, PyInt};
use workflow_core::sys_access;

use super::identity::{
    c_int, int_of, int_text, int_value, is_vanished, list_ids, proc_numbers_own_namespace,
    read_process_context, read_stat, NoAnswer, ProcStat, ProcessContext, CONTEXT_FIELDS,
};
use crate::value::Value;

/// A running member of the recorded group is observed.
pub const ACTIVE: &str = "active";
/// No process of the recorded group can run.
pub const INACTIVE: &str = "inactive";
/// Neither can be shown.
pub const UNVERIFIABLE: &str = "unverifiable";

/// The answers of [`process_test`].
pub const LIVE: &str = "live";
pub const NOT_LIVE: &str = "not live";
pub const POSSIBLY_LIVE: &str = "possibly live";

/// The answer of [`process_test`], and what it rests on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessAnswer {
    /// [`LIVE`], [`NOT_LIVE`] or [`POSSIBLY_LIVE`].
    pub answer: &'static str,
    /// `leader_running`, `member_scan`, `leader_pid_reused`, `no_running_member`,
    /// `killpg_no_such_group` or `killpg_possibly_live`.
    pub basis: &'static str,
    /// The running members that a `member_scan` found, in order.
    pub members: Vec<PyInt>,
}

impl ProcessAnswer {
    fn new(answer: &'static str, basis: &'static str) -> Self {
        ProcessAnswer {
            answer,
            basis,
            members: Vec::new(),
        }
    }
}

/// Why a scan ended without an answer.
#[derive(Debug)]
pub(crate) enum Failed {
    NoAnswer,
    /// An exception that Python does not catch: a directory name such as `²`, which `isdigit`
    /// accepts and `int` refuses. The kernel makes none.
    Raised(WorkflowError),
}

impl From<NoAnswer> for Failed {
    fn from(_: NoAnswer) -> Self {
        Failed::NoAnswer
    }
}

/// Whether the process, or a thread of it, runs. A process whose first thread has ended reads `Z`
/// while another thread still runs.
pub(crate) fn is_running(root: &Path, pid: &PyInt, stat: &ProcStat) -> Result<bool, NoAnswer> {
    if !stat.has_ended() {
        return Ok(true);
    }
    let tasks = root.join(int_text(pid)).join("task");
    let threads = match list_ids(&tasks) {
        Ok(threads) => threads,
        Err(e) if is_vanished(&e) => return Ok(false),
        Err(_) => return Err(NoAnswer),
    };
    for thread in threads {
        if read_stat(&tasks.join(thread).join("stat"))?.is_some_and(|stat| !stat.has_ended()) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn proc_scan(
    root: &Path,
    pid: &PyInt,
    pgid: &PyInt,
    start_ticks: Option<&PyInt>,
) -> Result<ProcessAnswer, Failed> {
    let leader = read_stat(&root.join(int_text(pid)).join("stat"))?;
    if let (Some(leader), Some(start_ticks)) = (leader, start_ticks) {
        if leader.start_ticks != *start_ticks {
            // Linux never gives out a pid that still names a group, so the recorded one is over.
            return Ok(ProcessAnswer::new(NOT_LIVE, "leader_pid_reused"));
        }
        if is_running(root, pid, &leader)? {
            return Ok(ProcessAnswer::new(LIVE, "leader_running"));
        }
    }
    // The members can outlive their leader.
    let mut members = Vec::new();
    for name in list_ids(root).map_err(|_| Failed::NoAnswer)? {
        let Some(stat) = read_stat(&root.join(&name).join("stat"))? else {
            continue;
        };
        if stat.pgrp != *pgid {
            continue;
        }
        let member = py_int_from_str(&name).map_err(Failed::Raised)?;
        if is_running(root, &member, &stat)? {
            members.push(member);
        }
    }
    if members.is_empty() {
        return Ok(ProcessAnswer::new(NOT_LIVE, "no_running_member"));
    }
    members.sort();
    Ok(ProcessAnswer {
        members,
        ..ProcessAnswer::new(LIVE, "member_scan")
    })
}

/// The answer of `scan`, asked a second time when it found no running member: a process that
/// starts during a scan can be missed. `None` when `/proc` has no answer.
fn confirmed(
    mut scan: impl FnMut() -> Result<ProcessAnswer, Failed>,
) -> Result<Option<ProcessAnswer>, WorkflowError> {
    let answer = match scan() {
        Ok(first) if first.basis == "no_running_member" => scan(),
        first => first,
    };
    match answer {
        Ok(answer) => Ok(Some(answer)),
        Err(Failed::NoAnswer) => Ok(None),
        Err(Failed::Raised(e)) => Err(e),
    }
}

/// The answer of `/proc`; `None` when it has none or does not number our own namespace.
pub(crate) fn proc_form(
    root: &Path,
    pid: &PyInt,
    pgid: &PyInt,
    start_ticks: Option<&PyInt>,
) -> Result<Option<ProcessAnswer>, WorkflowError> {
    if !proc_numbers_own_namespace(root) {
        return Ok(None);
    }
    confirmed(|| proc_scan(root, pid, pgid, start_ticks))
}

/// The answer of `killpg` with signal 0, which cannot tell a zombie from a running process.
fn killpg_form(pgid: &PyInt) -> Result<ProcessAnswer, WorkflowError> {
    Ok(match sys_access::group_exists(c_int(pgid)?) {
        Ok(false) => ProcessAnswer::new(NOT_LIVE, "killpg_no_such_group"),
        Ok(true) | Err(_) => ProcessAnswer::new(POSSIBLY_LIVE, "killpg_possibly_live"),
    })
}

/// Whether the recorded group has a running process, by `/proc` or, where that has no answer, by
/// `killpg`. Only `/proc` can say [`LIVE`]. An `OverflowError` for a group id over a C `int` that
/// `/proc` cannot answer for.
pub fn process_test(
    proc_root: &Path,
    pid: &PyInt,
    pgid: &PyInt,
    start_ticks: Option<&PyInt>,
) -> Result<ProcessAnswer, WorkflowError> {
    match proc_form(proc_root, pid, pgid, start_ticks)? {
        Some(answer) => Ok(answer),
        None => killpg_form(pgid),
    }
}

/// The verdict on a recorded worker, with everything it rests on.
#[derive(Clone, Debug)]
pub struct LivenessAssessment {
    /// [`ACTIVE`], [`INACTIVE`] or [`UNVERIFIABLE`].
    pub verdict: &'static str,
    /// The rule that decided: `same_boot`, `other_boot_same_host`, `other_host`,
    /// `no_boot_identity` or `malformed`.
    pub row: &'static str,
    pub reason: String,
    /// `None` where the process test did not run.
    pub process: Option<ProcessAnswer>,
    /// The recorded values that were compared.
    pub recorded: Value,
    pub current: ProcessContext,
}

impl LivenessAssessment {
    pub fn to_dict(&self) -> Value {
        let text = |s: &str| Value::Str(s.to_owned());
        let process = self.process.as_ref();
        let members = process.map_or(&[][..], |p| &p.members);
        let items = [
            ("verdict", text(self.verdict)),
            ("row", text(self.row)),
            ("reason", text(&self.reason)),
            (
                "process_answer",
                process.map_or(Value::None, |p| text(p.answer)),
            ),
            (
                "process_basis",
                process.map_or(Value::None, |p| text(p.basis)),
            ),
            (
                "members",
                Value::List(members.iter().map(int_value).collect()),
            ),
            ("recorded", self.recorded.clone()),
            ("current", self.current.to_dict()),
        ];
        Value::Dict(items.map(|(name, value)| (name.to_owned(), value)).into())
    }
}

/// The verdict on the recorded `worker_process`, in this boot of this host. A value that is not a
/// dict counts as an empty one.
pub fn assess_worker_liveness(
    proc_root: &Path,
    worker_process: &Value,
) -> Result<LivenessAssessment, WorkflowError> {
    assess_in_context(proc_root, worker_process, read_process_context())
}

/// The `verdict` alone.
pub fn classify_worker_liveness(
    proc_root: &Path,
    worker_process: &Value,
) -> Result<&'static str, WorkflowError> {
    Ok(assess_worker_liveness(proc_root, worker_process)?.verdict)
}

/// [`assess_worker_liveness`] against `current` instead of the context now.
///
/// - The same boot: in the same pid namespace the process test decides, whatever the host name.
/// - Another boot of the same host (host name and machine id both read and equal): over.
/// - Another boot, not shown to be the same host: not verifiable.
/// - A boot id is missing: only on the same host, with the namespaces equal or both unread, can
///   the process test show that nothing runs. A live process may belong to a later boot.
pub fn assess_in_context(
    proc_root: &Path,
    worker_process: &Value,
    current: ProcessContext,
) -> Result<LivenessAssessment, WorkflowError> {
    let field = |name: &str| worker_process.get(name).cloned().unwrap_or(Value::None);
    let (pid, pgid, start_ticks) = (field("pid"), field("pgid"), field("start_ticks"));
    let [boot, namespace, hostname, machine] = CONTEXT_FIELDS.map(field);
    let recorded = ["pid", "pgid", "start_ticks"]
        .iter()
        .chain(&CONTEXT_FIELDS)
        .map(|name| ((*name).to_owned(), field(name)))
        .collect();
    let verdict = |verdict, row, reason: &str, process| {
        Ok(LivenessAssessment {
            verdict,
            row,
            reason: reason.to_owned(),
            process,
            recorded: Value::Dict(recorded),
            current: current.clone(),
        })
    };

    let above_one = |value| int_of(value).filter(|n| *n > PyInt::from_u64(1));
    let ticks = int_of(&start_ticks);
    let ticks_usable = ticks.is_some() || matches!(start_ticks, Value::None);
    let (Some(leader), Some(group), true) = (above_one(&pid), above_one(&pgid), ticks_usable)
    else {
        let reason = format!(
            "the recorded worker_process carries no usable pid/pgid/start_ticks (pid={}, pgid={}, \
             start_ticks={})",
            pid.py_repr()?,
            pgid.py_repr()?,
            start_ticks.py_repr()?
        );
        return verdict(UNVERIFIABLE, "malformed", &reason, None);
    };
    let test = || process_test(proc_root, &leader, &group, ticks.as_ref());

    // Equal only when both were read.
    let same = |recorded: &Value, current: &Option<String>| matches!((recorded, current), (Value::Str(a), Some(b)) if a == b);
    let same_host = same(&hostname, &current.hostname) && same(&machine, &current.machine_id);
    let same_namespace = same(&namespace, &current.pid_namespace);

    if !matches!(boot, Value::None) && current.boot_id.is_some() {
        let row = "same_boot";
        if !same(&boot, &current.boot_id) {
            return if same_host {
                let reason =
                    "the recorded boot of this host is over, so no process from it can exist";
                verdict(INACTIVE, "other_boot_same_host", reason, None)
            } else {
                let reason = "the record comes from another host, or from a host whose identity \
                     (hostname and machine id together) cannot be established here";
                verdict(UNVERIFIABLE, "other_host", reason, None)
            };
        }
        if !same_namespace {
            let reason = "same boot, but the recorded pid namespace differs from this one or \
                 could not be read on one side -- the recorded numbers may belong to another \
                 container";
            return verdict(UNVERIFIABLE, row, reason, None);
        }
        let process = test()?;
        let (value, reason) = match process.answer {
            LIVE => (
                ACTIVE,
                "a running member of the recorded process group is observed in this boot and pid \
                 namespace",
            ),
            NOT_LIVE => (
                INACTIVE,
                "no running member of the recorded process group exists in this boot and pid \
                 namespace",
            ),
            _ => (
                UNVERIFIABLE,
                "only killpg could be asked, and it cannot tell a running member of the recorded \
                 group from a zombie",
            ),
        };
        return verdict(value, row, reason, Some(process));
    }

    let row = "no_boot_identity";
    if !same_host {
        let reason = "no boot identity, and the host (hostname and machine id together) cannot be \
             shown to be this one";
        return verdict(UNVERIFIABLE, row, reason, None);
    }
    let both_unread = matches!(namespace, Value::None) && current.pid_namespace.is_none();
    if !same_namespace && !both_unread {
        let reason = "no boot identity, and the recorded pid namespace differs from this one or \
             could not be read on one side";
        return verdict(UNVERIFIABLE, row, reason, None);
    }
    let process = test()?;
    let (value, reason) = if process.answer == NOT_LIVE {
        (
            INACTIVE,
            "no running member of the recorded process group exists now, whichever boot recorded \
             it",
        )
    } else {
        (
            UNVERIFIABLE,
            "without a boot identity, a live member of the recorded group may be a later boot's \
             reuse of the same number",
        )
    };
    verdict(value, row, reason, Some(process))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `LivenessZombieTest` of `tests/test_worker.py`; the rest is in `tests/worker.rs`.
    #[test]
    fn test_not_live_from_the_member_scan_is_confirmed_by_one_rescan() {
        let none = || Ok(ProcessAnswer::new(NOT_LIVE, "no_running_member"));
        let live = || Ok(ProcessAnswer::new(LIVE, "member_scan"));
        let leader = || Ok(ProcessAnswer::new(LIVE, "leader_running"));
        let reused = || Ok(ProcessAnswer::new(NOT_LIVE, "leader_pid_reused"));
        let unreadable = || Err(Failed::NoAnswer);
        let cases = [
            (vec![none(), live()], live().ok(), 2),
            (vec![none(), none()], none().ok(), 2),
            (vec![none(), unreadable()], None, 2),
            (vec![leader()], leader().ok(), 1),
            (vec![reused()], reused().ok(), 1),
            (vec![unreadable()], None, 1),
        ];
        for (answers, expected, scans) in cases {
            let (mut answers, mut asked) = (answers.into_iter(), 0);
            let got = confirmed(|| {
                asked += 1;
                answers.next().unwrap()
            });
            assert_eq!((got.unwrap(), asked), (expected, scans));
        }
    }
}
