//! What a launch starts and ends beside the worker: the task on its stdin, the anchor that then
//! holds that stdin, and a supervisor lock for a caller that holds none.

use std::fs::File;
use std::io::{self, Write};
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::Duration;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{oserror, read_text};
use workflow_core::pyfmt::py_split_ws;
use workflow_core::sys_access::{poll, PollFd};
use workflow_core::temp::{SystemTempRoot, TempRoot};
use workflow_platform::process::{self, StartError, StartPart, Streams};

use super::identity::WorkerProcess;
use super::reaping::Reaper;
use super::supervision::Timing;
use super::task_line;
use crate::anchor;
use crate::runtime::{open_lock_file, Raised};

/// The number of SIGUSR1 in a signal set.
const SIGUSR1: u32 = 10;

/// A supervisor lock in a directory of its own, held and there until this is dropped. With it the
/// anchor's rule for orphans works for every caller.
#[derive(Debug)]
pub struct PrivateSupervisorLock {
    directory: PathBuf,
    path: PathBuf,
    file: Option<File>,
}

impl PrivateSupervisorLock {
    pub fn take() -> Result<PrivateSupervisorLock, Raised> {
        let os = |e: &io::Error| Raised::from(oserror(e, None, None));
        let made = SystemTempRoot.make_dir("workflow-controller-supervisor-");
        let directory = made.map_err(|e| os(&e))?;
        let mut lock = PrivateSupervisorLock {
            path: directory.join("supervisor.lock"),
            directory,
            file: None,
        };
        let file = open_lock_file(&lock.directory, "supervisor.lock")?;
        file.lock().map_err(|e| os(&e))?;
        lock.file = Some(file);
        Ok(lock)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for PrivateSupervisorLock {
    fn drop(&mut self) {
        self.file = None;
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_dir(&self.directory);
    }
}

/// Write the whole task line. A worker that ended before it read it is no error: its output says
/// what happened. The pipe must be a blocking one ([`std::io::pipe`]).
///
/// A worker that does not read can fill the pipe for ever, so `check` is asked at least every
/// 50 ms, and its error ends the write.
pub fn write_task<E: From<WorkflowError>>(
    stdin: &mut (impl Write + AsFd),
    task: &str,
    mut check: impl FnMut() -> Result<(), E>,
) -> Result<(), E> {
    /// A pipe that is ready has room for this much (`PIPE_BUF`).
    const ROOM: usize = 4096;
    let line = task_line(task)?;
    for chunk in line.as_bytes().chunks(ROOM) {
        loop {
            check()?;
            let mut waited = [PollFd::writable(stdin)];
            match poll(&mut waited, Some(Duration::from_millis(50))) {
                Ok(()) if waited[0].is_ready() => break,
                Err(e) if e.kind() != io::ErrorKind::Interrupted => {
                    return Err(oserror(&e, None, None).into())
                }
                _ => {}
            }
        }
        match stdin.write_all(chunk) {
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => break,
            Err(e) => return Err(oserror(&e, None, None).into()),
            Ok(()) => {}
        }
    }
    Ok(())
}

/// Start the anchor of `worker` in a session of its own, with an empty environment and `/` as its
/// directory. A Ctrl-C from the terminal cannot end it once this returns.
///
/// It gets the lifecycle lock as its standard input and the write end of the worker's stdin as
/// its standard output, and moves both away from there.
pub fn spawn_anchor(
    write_end: &impl AsFd,
    worker: &WorkerProcess,
    tag: &str,
    supervisor_lock: &Path,
    lifecycle_lock: Option<&File>,
    timing: &Timing,
) -> Result<Child, StartError> {
    let failed = |error| StartError {
        part: StartPart::Launcher,
        error,
    };
    let null = File::open("/dev/null").map_err(failed)?;
    let write_end = write_end.as_fd().try_clone_to_owned().map_err(failed)?;
    let ticks = worker.start_ticks.as_ref();
    let words = anchor::command(
        anchor::STDIN_SLOT,
        worker.pid,
        ticks,
        tag,
        supervisor_lock,
        Some(timing.anchor_poll_seconds),
        Some(timing.anchor_orphan_seconds),
    );
    let command = process::Command::new(&words[0]).args(&words[1..]);
    let command = command.env::<&str, &str>([]).directory("/");
    command.hand_over(Streams {
        input: lifecycle_lock.unwrap_or(&null).as_fd(),
        lock: None,
        output: write_end.into(),
        errors: Stdio::null(),
    })
}

/// SIGKILL and reap the anchor. Until it is reaped nobody else can have its id.
pub fn end_anchor(anchor: &mut Child) {
    // An error means that it was reaped already.
    if let Ok(None) = anchor.try_wait() {
        let _ = anchor.kill();
        let _ = anchor.wait();
    }
}

/// Whether the anchor `pid` can take a request. No where `/proc` has the numbers of another
/// namespace: the request then goes out after the usual waiting time.
pub(super) fn anchor_is_ready(reaper: &Reaper, pid: i32) -> bool {
    reaper.numbers_own_namespace() && catches_sigusr1(reaper.proc_root(), pid)
}

/// Whether `pid` has a SIGUSR1 handler: the anchor is ready for a request. Yes when that cannot
/// be read.
pub fn catches_sigusr1(proc_root: &Path, pid: i32) -> bool {
    let Ok(status) = read_text(&proc_root.join(pid.to_string()).join("status")) else {
        return true;
    };
    let line = status.lines().find(|line| line.starts_with("SigCgt:"));
    let set = line.and_then(|line| u64::from_str_radix(py_split_ws(line).get(1)?, 16).ok());
    set.is_none_or(|set| set & (1 << (SIGUSR1 - 1)) != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_of_another_namespace_says_nothing_of_the_anchor() {
        let root = std::env::temp_dir().join(format!("wc-c38-ready-{}", std::process::id()));
        std::fs::create_dir_all(root.join("7")).unwrap();
        std::fs::write(root.join("7/status"), "SigCgt:\t0000000000000200\n").unwrap();
        let ready = |numbers_own, pid| {
            let reaper = Reaper::with(&root, numbers_own, Box::new(|_| Ok(false)));
            anchor_is_ready(&reaper, pid)
        };
        let own = ready(|_| true, 7);
        let others = [7, 8].map(|pid| ready(|_| false, pid)); // 8 is not there.
        std::fs::remove_dir_all(&root).unwrap();
        assert!(own && others == [false, false]);
    }
}
