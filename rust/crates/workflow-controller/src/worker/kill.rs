//! The signals that end a worker's group or one recorded process. Every group goes through
//! [`signalable_group`] first, and one process is signalled only while it is the recorded one.

use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::conv::PyInt;
use workflow_core::pyfmt::os::oserror;
use workflow_core::sys_access::{self, Signal};

use super::identity::{
    c_int, identity_alive, int_of, proc_numbers_own_namespace, start_recorded, WorkerProcess,
};
use super::liveness::{process_test, NOT_LIVE};
use crate::runtime::signalable_group;
use crate::value::Value;

/// How often a killed group or process is looked at again, and for how long at most.
pub(super) const KILL_POLL: Duration = Duration::from_millis(50);
pub const KILL_SETTLE: Duration = Duration::from_secs(2);

const EPERM: i32 = 1;
const ESRCH: i32 = 3;

/// Whether a signal had nobody to go to.
pub(super) fn is_gone(e: &io::Error) -> bool {
    e.raw_os_error() == Some(ESRCH)
}

/// `suppress(ProcessLookupError, PermissionError)`: the answer is `or` then.
pub(super) fn unless_gone_or_refused<T>(sent: io::Result<T>, or: T) -> io::Result<T> {
    match sent {
        Err(e) if is_gone(&e) || e.raw_os_error() == Some(EPERM) => Ok(or),
        sent => sent,
    }
}

fn kill_group(pgid: i32) -> io::Result<()> {
    sys_access::signal_group(pgid, Signal::Kill)
}

/// Signal a process whose number was found or confirmed in the `/proc` at `proc_root`. The process
/// numbers of another namespace name nothing here: then the signal is held back, and the answer is
/// `false`.
pub(crate) fn signal_listed(proc_root: &Path, pid: i32, signal: Signal) -> io::Result<bool> {
    if !proc_numbers_own_namespace(proc_root) {
        return Ok(false);
    }
    sys_access::signal_process(pid, signal).map(|()| true)
}

/// SIGKILL the group of `pid`, which has not been reaped. A group that is gone is no error; one
/// that may not be signalled is a `PermissionError`.
pub fn kill_process_group(pid: i32) -> Result<(), WorkflowError> {
    kill_group_of(pid, sys_access::group_of, kill_group)
}

fn kill_group_of(
    pid: i32,
    group_of: impl FnOnce(i32) -> io::Result<i32>,
    kill: impl FnOnce(i32) -> io::Result<()>,
) -> Result<(), WorkflowError> {
    match group_of(pid) {
        Ok(pgid) => kill_if_signalable(&Value::int(pgid.into()), kill),
        Err(e) if is_gone(&e) => Ok(()),
        Err(e) => Err(oserror(&e, None, None)),
    }
}

/// SIGKILL the recorded group `pgid`, whose leader was reaped: Linux never gives out an id that
/// still names a group. Whatever is no worker group is left alone.
pub fn kill_drained_group(pgid: &Value) -> Result<(), WorkflowError> {
    kill_if_signalable(pgid, kill_group)
}

pub(crate) fn kill_if_signalable(
    pgid: &Value,
    kill: impl FnOnce(i32) -> io::Result<()>,
) -> Result<(), WorkflowError> {
    let Some(group) = int_of(pgid).filter(|_| signalable_group(pgid)) else {
        return Ok(());
    };
    match kill(c_int(&group)?) {
        Err(e) if !is_gone(&e) => Err(oserror(&e, None, None)),
        _ => Ok(()),
    }
}

/// The `pgid` of a followed worker whose recorded group number says nothing.
pub(crate) const NO_GROUP: i32 = -1;

/// Whether the worker's group is empty once its leader was reaped, and its running members. Only
/// [`NOT_LIVE`] is empty. Without a `/proc` no member is known. [`NO_GROUP`] has none.
pub fn group_members(
    proc_root: &Path,
    worker: &WorkerProcess,
) -> Result<(bool, Vec<PyInt>), WorkflowError> {
    if worker.pgid == Some(NO_GROUP) {
        return Ok((true, Vec::new()));
    }
    let pid = PyInt::from_i64(worker.pid.into());
    let answer = process_test(proc_root, &pid, &pid, worker.start_ticks.as_ref())?;
    Ok((answer.answer == NOT_LIVE, answer.members))
}

/// SIGKILL what is left of the worker's group and wait until it is empty, for at most
/// [`KILL_SETTLE`].
pub fn end_drained_group(proc_root: &Path, worker: &WorkerProcess) -> Result<(), WorkflowError> {
    kill_drained_group(&Value::int(worker.pid.into()))?;
    let started = Instant::now();
    while !group_members(proc_root, worker)?.0 && started.elapsed() < KILL_SETTLE {
        std::thread::sleep(KILL_POLL);
    }
    Ok(())
}

/// SIGKILL the recorded process `{"pid", "start_ticks"}` and wait for at most `settle` until it is
/// gone or a zombie: whether it is. Not known is `false`. Without a recorded start time nothing is
/// signalled.
pub fn end_recorded_process(
    proc_root: &Path,
    identity: &Value,
    settle: Duration,
) -> Result<bool, WorkflowError> {
    if !proc_numbers_own_namespace(proc_root) {
        return Ok(false); // Nobody can tell, and nobody may get the signal.
    }
    let kill = |pid| signal_listed(proc_root, pid, Signal::Kill).map(drop);
    end_recorded_with(proc_root, identity, settle, kill)
}

pub(crate) fn end_recorded_with(
    proc_root: &Path,
    identity: &Value,
    settle: Duration,
    kill: impl FnOnce(i32) -> io::Result<()>,
) -> Result<bool, WorkflowError> {
    if !matches!(identity, Value::Dict(_)) {
        return Ok(true);
    }
    let field = |name| identity.get(name).unwrap_or(&Value::None);
    let (pid, start_ticks) = (field("pid"), field("start_ticks"));
    let alive = || identity_alive(proc_root, pid, start_ticks);
    let is_running = start_recorded(identity) && alive() == Some(true);
    if let (true, Some(pid)) = (is_running, int_of(pid)) {
        unless_gone_or_refused(kill(c_int(&pid)?), ()).map_err(|e| oserror(&e, None, None))?;
    }
    let started = Instant::now();
    while alive() != Some(false) {
        if started.elapsed() >= settle {
            return Ok(false);
        }
        std::thread::sleep(KILL_POLL);
    }
    Ok(true)
}

/// `UnsafeGroupNeverReachesTheOsTest` of `tests/test_unsafe_process_group.py`: a recorder stands
/// in for the system call. What concerns `review` and `job` is not here.
#[cfg(test)]
mod tests {
    use super::*;

    fn unsafe_ids() -> Vec<Value> {
        let own = sys_access::group_of(0).unwrap();
        let mut ids = vec![Value::None, Value::Bool(true), Value::Bool(false)];
        ids.extend([-1, 0, 1, own].map(|id| Value::int(id.into())));
        ids
    }

    fn sent_to(pgid: &Value) -> Vec<i32> {
        let mut sent = Vec::new();
        kill_if_signalable(pgid, |group| {
            sent.push(group);
            Ok(())
        })
        .unwrap();
        sent
    }

    #[test]
    fn test_kill_drained_group_refuses_every_unsafe_id() {
        for bad in unsafe_ids() {
            assert!(sent_to(&bad).is_empty(), "{bad:?}");
        }
    }

    #[test]
    fn test_kill_drained_group_still_ends_a_worker_group() {
        assert_eq!(sent_to(&Value::int(424_242)), [424_242]);
    }

    #[test]
    fn test_kill_process_group_refuses_a_leader_whose_group_is_unsafe() {
        for bad in [1, 0, sys_access::group_of(0).unwrap()] {
            kill_group_of(99_999, |_| Ok(bad), |group| panic!("a signal to {group}")).unwrap();
        }
    }

    #[test]
    fn test_kill_process_group_still_ends_a_worker_group() {
        let mut sent = Vec::new();
        let kill = |group| {
            sent.push(group);
            Ok(())
        };
        kill_group_of(424_242, |_| Ok(424_242), kill).unwrap();
        assert_eq!(sent, [424_242]);
    }

    /// Python's `_killpg` is two functions here: the signal and the question.
    #[test]
    fn test_the_killpg_seam_refuses_a_real_signal_to_an_unsafe_group_but_not_the_probe() {
        for bad in [1, 0, -1] {
            let refused = kill_group(bad).unwrap_err();
            assert_eq!(refused.kind(), io::ErrorKind::InvalidInput);
        }
        assert!(!sys_access::group_exists(i32::MAX).unwrap());
    }

    #[test]
    fn only_a_missing_group_is_no_error() {
        let fail = |errno| {
            let kill = move |_| Err(io::Error::from_raw_os_error(errno));
            kill_if_signalable(&Value::int(424_242), kill).map_err(|e| e.class())
        };
        assert_eq!(fail(ESRCH), Ok(()));
        assert_eq!(fail(EPERM), Err("PermissionError"));
        let group = |errno| {
            let group_of = move |_| Err(io::Error::from_raw_os_error(errno));
            kill_group_of(5, group_of, |_| unreachable!()).map_err(|e| e.class())
        };
        assert_eq!(group(ESRCH), Ok(()));
        assert_eq!(group(EPERM), Err("PermissionError"));
        let huge = Value::Int("4294967298".to_owned()); // 2 in 32 bits
        let refused = kill_if_signalable(&huge, |_| unreachable!()).unwrap_err();
        assert_eq!(refused.class(), "OverflowError");
    }
}
