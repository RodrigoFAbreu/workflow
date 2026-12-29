//! Whether a recorded worker still runs. `inactive` lets another worker start in the same
//! repository, so only an observation gives it: whatever cannot be read is `unverifiable`.

use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::conv::{py_int_from_str, PyInt};
use workflow_core::sys_access;

use super::identity::{
    c_int, identity_alive, int_of, int_text, int_value, is_vanished, list_ids,
    proc_numbers_own_namespace, read_process_context, read_stat, start_recorded, NoAnswer,
    ProcStat, ProcessContext, CONTEXT_FIELDS,
};
use super::ownership::OwnedProcess;
use crate::value::Value;
use crate::workflow_contract;

/// The recorded process runs, or it is a zombie and a member of its group runs.
pub const ACTIVE: &str = "active";
/// The recorded process is gone.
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
    /// `leader_running`, `member_scan`, `leader_gone`, `leader_start_unknown`, `leader_pid_reused`,
    /// `no_running_member`, `killpg_no_such_group` or `killpg_possibly_live`.
    pub basis: &'static str,
    /// The running members that a `member_scan` or a `leader_gone` found, in order.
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

/// [`process_test`] for a process that another Controller recorded. The members of the group are the job's
/// while the recorded leader is there with its start time, running or a zombie. While another process has the
/// leader's number, the group is over: Linux gives no new process a number that still names a group. Without
/// either, the members may be the job's or another program's.
fn recorded_test(
    root: &Path,
    pid: &PyInt,
    pgid: &PyInt,
    start_ticks: Option<&PyInt>,
) -> Result<ProcessAnswer, WorkflowError> {
    let mut leader = None;
    if proc_numbers_own_namespace(root) {
        let Ok(found) = read_stat(&root.join(int_text(pid)).join("stat")) else {
            return killpg_form(pgid);
        };
        if let (Some(stat), None) = (&found, start_ticks) {
            match is_running(root, pid, stat) {
                Ok(true) => return Ok(ProcessAnswer::new(POSSIBLY_LIVE, "leader_start_unknown")),
                Ok(false) => {}
                Err(NoAnswer) => return killpg_form(pgid),
            }
        }
        leader = found;
    }
    let answer = process_test(root, pid, pgid, start_ticks)?;
    let is_led = leader.is_some_and(|stat| Some(&stat.start_ticks) == start_ticks);
    Ok(match answer.basis {
        "member_scan" if !is_led => ProcessAnswer {
            members: answer.members,
            ..ProcessAnswer::new(POSSIBLY_LIVE, "leader_gone")
        },
        _ => answer,
    })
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

/// Equal only when both were read.
fn is_same(recorded: &Value, current: &Option<String>) -> bool {
    matches!((recorded, current), (Value::Str(a), Some(b)) if a == b)
}

impl LivenessAssessment {
    /// Whether the recorded numbers are of this boot and pid namespace. `None`: not known.
    pub(crate) fn same_context(&self) -> Option<bool> {
        if self.row == "other_boot_same_host" {
            return Some(false);
        }
        let field = |name| self.recorded.get(name).unwrap_or(&Value::None);
        let is_ours = is_same(field("boot_id"), &self.current.boot_id)
            && is_same(field("pid_namespace"), &self.current.pid_namespace);
        is_ours.then_some(true)
    }

    /// The recorded leader runs. A zombie does not.
    pub(crate) fn leader_runs(&self) -> bool {
        self.verdict == ACTIVE
            && self
                .process
                .as_ref()
                .is_some_and(|it| it.basis == "leader_running")
    }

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

/// [`assess_worker_liveness`] against `current` instead of the context now. The process test asks for
/// the recorded leader, by its number and its start time, and then for its group.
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
    let (Some(leader), true) = (above_one(&pid), ticks_usable) else {
        let reason = format!(
            "the recorded worker_process carries no usable pid/pgid/start_ticks (pid={}, pgid={}, \
             start_ticks={})",
            pid.py_repr()?,
            pgid.py_repr()?,
            start_ticks.py_repr()?
        );
        return verdict(UNVERIFIABLE, "malformed", &reason, None);
    };
    // A worker leads its own group, whatever number the record has for it.
    let group = leader.clone();
    let test = || recorded_test(proc_root, &leader, &group, ticks.as_ref());

    let same = is_same;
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
            _ if process.basis == "leader_gone" => {
                let reason = leader_gone(&process.members);
                return verdict(UNVERIFIABLE, row, &reason, Some(process));
            }
            _ if process.basis == "leader_start_unknown" => (
                UNVERIFIABLE,
                "a process has the recorded number, and the record has no start time for it, so it may \
                 be another program's",
            ),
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
    if process.basis == "leader_gone" {
        let reason = leader_gone(&process.members);
        return verdict(UNVERIFIABLE, row, &reason, Some(process));
    }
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

/// Why running members of a group whose recorded leader has ended are not judged.
fn leader_gone(members: &[PyInt]) -> String {
    let members: Vec<String> = members.iter().map(int_text).collect();
    format!(
        "the recorded leader has ended, and running process(es) {} have the number of its process group \
         without a readable mark of the job, so they may be the job's or another program's",
        members.join(", ")
    )
}

impl LivenessAssessment {
    /// The members of the group of a worker whose recorded leader has ended.
    pub(crate) fn left_members(&self) -> Option<&[PyInt]> {
        let process = self.process.as_ref()?;
        (process.basis == "leader_gone").then_some(&process.members)
    }

    /// This one of a worker whose recorded leader has ended, without the members of its group that are surely
    /// the job's: those for which `is_owned`. It is [`INACTIVE`] when nothing else runs in the group.
    pub(crate) fn rest_of_group(mut self, is_owned: impl Fn(&PyInt) -> bool) -> Self {
        let Some(process) = self.process.as_mut().filter(|it| it.basis == "leader_gone") else {
            return self;
        };
        process.members.retain(|pid| !is_owned(pid));
        if process.members.is_empty() {
            process.answer = NOT_LIVE;
            self.verdict = INACTIVE;
            self.reason =
                "the recorded leader has ended, and nothing runs in its process group but the \
                           job's marked processes"
                    .to_owned();
        } else {
            self.reason = leader_gone(&process.members);
        }
        self
    }
}

/// What runs of a record's stdin anchor: [`LIVE`], [`NOT_LIVE`] or, when that cannot be decided,
/// [`POSSIBLY_LIVE`]. It is judged as the worker is; one that was recorded without a context is read in
/// the worker's. Without a recorded anchor none runs.
pub(crate) fn recorded_anchor_state(
    proc_root: &Path,
    anchor: &Value,
    worker_process: &Value,
    current: &ProcessContext,
) -> Result<&'static str, WorkflowError> {
    let mut fields = match anchor {
        Value::None => return Ok(NOT_LIVE),
        Value::Dict(fields) => fields.clone(),
        _ => return Ok(POSSIBLY_LIVE),
    };
    let has = |name: &&str| anchor.get(name).is_some_and(Value::truthy);
    if !CONTEXT_FIELDS.iter().any(has) && matches!(worker_process, Value::Dict(_)) {
        for name in CONTEXT_FIELDS {
            let field = worker_process.get(name).cloned().unwrap_or(Value::None);
            workflow_contract::set(&mut fields, name, field);
        }
    }
    let found = assess_in_context(proc_root, &Value::Dict(fields), current.clone())?;
    Ok(match found.verdict {
        // The anchor is one process.
        _ if found.left_members().is_some() => NOT_LIVE,
        UNVERIFIABLE => POSSIBLY_LIVE,
        // A zombie has closed its descriptors, the lifecycle lock's included.
        _ if found.leader_runs() => LIVE,
        _ => NOT_LIVE,
    })
}

/// The process group of a recorded worker. `None` when its number says nothing: it counts only while the
/// recorded leader, running or a zombie, still has its number, start time and boot, and leads that group. A
/// worker leads its own group, whatever number the record has for it.
pub(crate) fn recorded_group(found: &LivenessAssessment) -> Option<i32> {
    if found.verdict != ACTIVE {
        return None;
    }
    let leader = c_int(&found.recorded.get("pid").and_then(int_of)?).ok()?;
    let group = sys_access::group_of(leader).ok()?;
    (group == leader).then_some(group)
}

/// What a command ended while it was surely the job's. It stays the job's until it is seen gone: a process
/// that exits has an empty environment, so its mark is gone before it is. A group that is not empty keeps its
/// number, since Linux gives no new process a number that names a group.
#[derive(Default)]
pub(crate) struct SignalledProcesses {
    pub group: Option<i32>,
    entries: Vec<(PyInt, Value)>,
}

impl SignalledProcesses {
    pub fn add(&mut self, process: &OwnedProcess) {
        let entry = (process.pid.clone(), process.start_ticks.clone());
        if !self.entries.contains(&entry) {
            self.entries.push(entry);
        }
    }

    /// Those that still run. The number of a group that is seen empty is forgotten.
    pub fn running(&mut self, proc_root: &Path) -> Result<Vec<PyInt>, WorkflowError> {
        let mut found = Vec::new();
        if let Some(group) = self.group {
            let group = PyInt::from_i64(group.into());
            if let Some(answer) = proc_form(proc_root, &group, &group, None)? {
                found = answer.members;
                self.group = self.group.filter(|_| !found.is_empty());
            }
        }
        self.entries.retain(|(pid, ticks)| {
            identity_alive(proc_root, &int_value(pid), ticks) != Some(false)
        });
        found.extend(self.entries.iter().map(|(pid, _)| pid.clone()));
        found.sort();
        found.dedup();
        Ok(found)
    }
}

/// The `owned_processes` of a record: those that name a process here, and the ids of those that cannot be
/// decided. An entry names a process by its number and its start time, in the boot and pid namespace of the
/// worker: a start time counts from the start of the computer. Without one of these it may be another
/// program's, and is undecided while a process has the number.
pub(crate) fn split_recorded_entries(
    proc_root: &Path,
    entries: &[Value],
    found: Option<&LivenessAssessment>,
) -> (Vec<Value>, Vec<PyInt>) {
    let (mut named, mut undecided) = (Vec::new(), Vec::new());
    let here = found.and_then(LivenessAssessment::same_context);
    if here == Some(false) {
        return (named, undecided);
    }
    for entry in entries
        .iter()
        .filter(|entry| matches!(entry, Value::Dict(_)))
    {
        let field = |name| entry.get(name).unwrap_or(&Value::None);
        let ticks = match start_recorded(entry) {
            true if here == Some(true) => {
                named.push(entry.clone());
                continue;
            }
            true => field("start_ticks"),
            false => &Value::None,
        };
        if identity_alive(proc_root, field("pid"), ticks) == Some(true) {
            undecided.extend(int_of(field("pid")));
        }
    }
    (named, undecided)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worker::{capture_worker_process, PROC};
    use std::os::unix::process::CommandExt;

    #[test]
    fn a_number_that_got_a_signal_is_forgotten_with_its_process() {
        let mut sleep = std::process::Command::new("sleep");
        let mut child = sleep.arg("60").process_group(0).spawn().unwrap();
        let (proc_root, pid) = (Path::new(PROC), i32::try_from(child.id()).unwrap());
        let number = PyInt::from_i64(pid.into());
        let ticks = capture_worker_process(proc_root, pid).start_ticks.unwrap();
        let earlier = PyInt::from_i64(ticks.to_i64().unwrap() - 1);
        let entry = |ticks: &PyInt| OwnedProcess {
            pid: number.clone(),
            start_ticks: int_value(ticks),
            source: Value::None,
            cmdline: Value::None,
        };
        let mut signalled = SignalledProcesses {
            group: Some(pid),
            ..Default::default()
        };
        signalled.add(&entry(&ticks));
        assert_eq!(signalled.running(proc_root).unwrap(), vec![number.clone()]);
        // Another process has the number of a remembered one now.
        let mut other = SignalledProcesses::default();
        other.add(&entry(&earlier));
        assert_eq!(other.running(proc_root).unwrap(), []);
        assert!(other.entries.is_empty());
        // Without an answer nothing is taken for gone.
        assert_eq!(
            signalled.running(Path::new("/nonexistent")).unwrap(),
            [number]
        );
        assert_eq!(signalled.group, Some(pid));
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(signalled.running(proc_root).unwrap(), []);
        assert_eq!((signalled.group, signalled.entries.len()), (None, 0));
    }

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
