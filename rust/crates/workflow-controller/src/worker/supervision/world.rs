//! What a supervision sees and does: its clocks, its files, its worker and its anchor.

use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::LazyLock;
use std::time::{Duration, Instant, UNIX_EPOCH};

use workflow_core::clock::{Clock, SystemClock};
use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::conv::PyInt;
use workflow_core::pyfmt::os::{oserror, read_bytes};
use workflow_core::sys_access::Signal;

use super::{Check, Stop};
use crate::runtime::Raised;
use crate::worker::kill::{is_gone, signal_listed};
use crate::worker::{group_members, read_stream, Ownership, Reaper, WorkerProcess};

/// The longest a wait goes on without a look at the caller's interrupt.
const CHECK: f64 = 0.05;

/// Python's `time`, and the signal to a process that `/proc` confirmed.
pub(crate) trait Host {
    fn monotonic(&self) -> f64;
    fn wall(&self) -> f64;
    /// The time for a record.
    fn utc_now(&self) -> String;
    /// Sleep, and ask `check` meanwhile.
    fn sleep<E>(&self, seconds: f64, check: Check<E>) -> Result<(), Stop<E>>;
    /// `false`: held back, see [`signal_listed`].
    fn signal(&self, proc_root: &Path, pid: i32, signal: Signal) -> io::Result<bool>;
}

/// The real one.
#[derive(Clone, Copy, Debug)]
pub(crate) struct System;

impl Host for System {
    fn monotonic(&self) -> f64 {
        static START: LazyLock<Instant> = LazyLock::new(Instant::now);
        START.elapsed().as_secs_f64()
    }

    fn wall(&self) -> f64 {
        UNIX_EPOCH
            .elapsed()
            .map_or(0.0, |since| since.as_secs_f64())
    }

    fn utc_now(&self) -> String {
        SystemClock.utc_now_stamp()
    }

    fn sleep<E>(&self, seconds: f64, check: Check<E>) -> Result<(), Stop<E>> {
        let end = self.monotonic() + seconds;
        loop {
            check()?;
            let left = end - self.monotonic();
            if left <= 0.0 {
                return Ok(());
            }
            std::thread::sleep(Duration::from_secs_f64(left.min(CHECK)));
        }
    }

    fn signal(&self, proc_root: &Path, pid: i32, signal: Signal) -> io::Result<bool> {
        signal_listed(proc_root, pid, signal)
    }
}

pub(crate) fn os_error(e: io::Error) -> Raised {
    oserror(&e, None, None).into()
}

/// A signal to a process that is gone is no error: the answer is `or` then.
pub(crate) fn unless_gone<T>(signalled: io::Result<T>, or: T) -> Result<T, Raised> {
    match signalled {
        Err(e) if is_gone(&e) => Ok(or),
        signalled => signalled.map_err(os_error),
    }
}

/// The files and the processes of the supervised worker.
pub(crate) struct Job {
    pub worker: WorkerProcess,
    pub ownership: Ownership,
    pub reaper: Arc<Reaper>,
    stdout: File,
    stdout_path: PathBuf,
    stderr_path: PathBuf,
}

impl Job {
    /// Opens the stream for reading.
    pub fn new(
        worker: WorkerProcess,
        ownership: Ownership,
        reaper: &Arc<Reaper>,
        stdout_path: &Path,
        stderr_path: &Path,
    ) -> Result<Job, Raised> {
        let stdout = File::open(stdout_path).map_err(|e| oserror(&e, Some(stdout_path), None))?;
        Ok(Job {
            worker,
            ownership,
            reaper: Arc::clone(reaper),
            stdout,
            stdout_path: stdout_path.to_owned(),
            stderr_path: stderr_path.to_owned(),
        })
    }

    /// What the worker wrote since the last call. Nothing when the file became shorter.
    pub fn read_new(&mut self) -> Result<Vec<u8>, Raised> {
        let mut new = Vec::new();
        // Python refuses a folder when it opens it, so its message has the path.
        let folder = |e: &io::Error| e.kind() == io::ErrorKind::IsADirectory;
        let read = self.stdout.read_to_end(&mut new);
        read.map_err(|e| oserror(&e, folder(&e).then_some(&*self.stdout_path), None))?;
        Ok(new)
    }

    pub fn read_stdout(&self) -> Result<Vec<u8>, Raised> {
        let read = read_bytes(&self.stdout_path);
        read.map_err(|e| e.exception(&self.stdout_path).into())
    }

    pub fn read_stderr(&self) -> Result<String, WorkflowError> {
        read_stream(&self.stderr_path)
    }

    pub fn scan(&mut self) {
        self.ownership.scan(&self.reaper);
    }
}

/// The worker and the anchor as a supervision has them, and the clocks.
///
/// What ends or reaps processes does nothing by default: only the Controller that started a
/// worker may do that, and a killed anchor is the one exception.
pub(crate) trait World {
    type Host: Host;

    fn host(&self) -> &Self::Host;
    fn job(&self) -> &Job;
    fn job_mut(&mut self) -> &mut Job;

    fn worker_pid(&self) -> i32 {
        self.job().worker.pid
    }
    /// It has ended. `None` for its status means that this is not known.
    fn worker_ended(&mut self) -> bool;
    fn returncode(&self) -> Option<i32>;
    /// Wait until the worker has ended, for at most `seconds`.
    fn wait_worker<E>(&mut self, seconds: Option<f64>, check: Check<E>) -> Result<(), Stop<E>>;

    fn anchor_ended(&mut self) -> bool;
    /// It takes a request.
    fn anchor_is_ready(&self) -> bool;
    /// Ask it to let go of the worker's stdin.
    fn ask_anchor(&mut self) -> Result<(), Raised>;
    fn end_anchor<E>(&mut self, check: Check<E>) -> Result<(), Stop<E>>;

    fn group_members(&self) -> Result<(bool, Vec<PyInt>), WorkflowError> {
        group_members(self.job().reaper.proc_root(), &self.job().worker)
    }

    /// Record and reap the orphans that have ended.
    fn collect(&mut self, _force_full: bool) {}
    /// End the running worker with its group, and wait for it.
    fn end_worker(&mut self) -> Result<(), Raised> {
        Ok(())
    }
    /// End what is left of the group of a worker that has ended.
    fn end_drained_group(&mut self) -> Result<(), Raised> {
        Ok(())
    }
    /// `false` when some of them could not be signalled from here.
    fn end_outside_group(&mut self) -> Result<bool, Raised> {
        Ok(true)
    }
    /// Reap what was killed.
    fn reap_killed(&mut self) {}
}
