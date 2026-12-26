//! The supervisor lock of a job: the Controller that watches the job's worker holds it.
//!
//! It is an `flock` on `jobs/<job_id>/supervisor.lock`. The descriptor closes on `exec` and no child
//! gets it, so the lock ends with its Controller. The file stays: its content means nothing.
//!
//! The job's anchor takes the lock too, for a moment, to see whether a Controller is left. So the lock
//! is tried for a second before anyone is called its holder, and [`supervisor_probe`] does not count
//! the recorded anchor.

use std::fs::{File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use workflow_core::pyfmt::os::{oserror, path_text, py_join};
use workflow_platform::process::Interrupts;

use super::processes::Processes;
use super::{string, JobError, Result};
use crate::errors::{ControllerError, ErrorKind};
use crate::lock;
use crate::runtime;
use crate::value::Value;
use crate::worker::identity_alive;

/// How long a held lock is tried again.
pub const SUPERVISOR_LOCK_RETRY: Duration = Duration::from_secs(1);
const RETRY_PAUSE: Duration = Duration::from_millis(50);

/// A Controller holds the job's supervisor lock.
pub const SUPERVISOR_ATTACHED: &str = "attached";
/// No Controller holds it.
pub const SUPERVISOR_UNATTACHED: &str = "unattached";
/// `/proc/locks` cannot tell. It never means that none does.
pub const SUPERVISOR_UNKNOWN: &str = "unknown";

/// The lock file of a job, below the runtime root.
pub fn supervisor_lock_rel_path(job_id: &str) -> String {
    format!("jobs/{job_id}/supervisor.lock")
}

/// Whether a Controller watches the job of `record`, and the ids of those that do. It only reads
/// `/proc/locks`, for a message: only taking the lock decides whether a job may be taken over.
pub fn supervisor_probe(runtime_root: &Path, record: &Value) -> Result<(&'static str, Vec<i64>)> {
    supervisor_probe_in(runtime_root, record, &Processes::system())
}

/// [`supervisor_probe`] with the processes and the locks of another view.
pub(crate) fn supervisor_probe_in(
    runtime_root: &Path,
    record: &Value,
    processes: &Processes,
) -> Result<(&'static str, Vec<i64>)> {
    let job_id = match record.get("job_id") {
        Some(Value::Str(job_id)) => job_id,
        _ => "",
    };
    probe(runtime_root, job_id, record, processes)
}

fn probe(
    runtime_root: &Path,
    job_id: &str,
    record: &Value,
    processes: &Processes,
) -> Result<(&'static str, Vec<i64>)> {
    if job_id.is_empty() || job_id.contains('/') || job_id == "." || job_id == ".." {
        return Ok((SUPERVISOR_UNKNOWN, Vec::new()));
    }
    let path = py_join(runtime_root, Path::new(&supervisor_lock_rel_path(job_id)));
    let (answer, holders) = lock::probe_file_lock_in(&path, processes.locks())?;
    Ok(controllers(answer, holders, record, processes.root()))
}

/// The answer for the holders that `/proc/locks` shows, without the recorded anchor.
pub(crate) fn controllers(
    answer: &str,
    holders: Vec<i64>,
    record: &Value,
    proc_root: &Path,
) -> (&'static str, Vec<i64>) {
    if answer == lock::UNKNOWN {
        return (SUPERVISOR_UNKNOWN, Vec::new());
    }
    let anchor = record.get("worker_anchor").unwrap_or(&Value::None);
    let field = |key| anchor.get(key).unwrap_or(&Value::None);
    let is_anchor = |pid: i64| {
        let pid = Value::int(pid);
        *field("pid") == pid && identity_alive(proc_root, &pid, field("start_ticks")) == Some(true)
    };
    let controllers: Vec<i64> = holders.into_iter().filter(|pid| !is_anchor(*pid)).collect();
    match controllers.is_empty() {
        true => (SUPERVISOR_UNATTACHED, controllers),
        false => (SUPERVISOR_ATTACHED, controllers),
    }
}

/// The supervisor lock of a job, held until this is dropped.
#[derive(Debug)]
#[must_use = "the lock is released when this is dropped"]
pub struct SupervisorLock {
    path: PathBuf,
    _file: File,
}

impl SupervisorLock {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Takes the supervisor lock of a job. When another process holds it for longer than
/// [`SUPERVISOR_LOCK_RETRY`], the refusal names the Controllers that hold it; `record` tells the
/// job's anchor from them, and `nothing_done` ends the message.
pub fn supervisor_lock(
    runtime_root: &Path,
    job_id: &str,
    record: &Value,
    nothing_done: &str,
    interrupts: &Interrupts,
) -> Result<SupervisorLock> {
    let processes = &Processes::system();
    supervisor_lock_in(
        runtime_root,
        job_id,
        record,
        nothing_done,
        processes,
        interrupts,
    )
}

/// [`supervisor_lock`], whose refusal names the holders that `processes` shows.
pub(crate) fn supervisor_lock_in(
    runtime_root: &Path,
    job_id: &str,
    record: &Value,
    nothing_done: &str,
    processes: &Processes,
    interrupts: &Interrupts,
) -> Result<SupervisorLock> {
    let rel_path = supervisor_lock_rel_path(job_id);
    let file = runtime::open_lock_file(runtime_root, &rel_path)?;
    let path = py_join(runtime_root, Path::new(&rel_path));
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(SupervisorLock { path, _file: file }),
            Err(TryLockError::Error(e)) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(TryLockError::Error(e)) => return Err(JobError::Raised(oserror(&e, None, None))),
            Err(TryLockError::WouldBlock) if started.elapsed() < SUPERVISOR_LOCK_RETRY => {
                interrupts.sleep(RETRY_PAUSE)?;
            }
            Err(TryLockError::WouldBlock) => break,
        }
    }
    let (answer, holders) = probe(runtime_root, job_id, record, processes)?;
    let pids: Vec<String> = holders.iter().map(i64::to_string).collect();
    let named = match pids.is_empty() {
        true => "its pid could not be read from /proc/locks".to_owned(),
        false => format!("pid {}", pids.join(", ")),
    };
    let path = path_text(&path);
    let message = format!(
        "job {job_id}'s supervisor lock {path} is held by another Controller ({named}), which is \
         attached to the job and supervising it -- {nothing_done}"
    );
    let error = ControllerError::new(ErrorKind::LifecycleWorkerActiveError, message);
    let evidence = runtime::evidence(vec![
        ("job_id", string(job_id)),
        ("supervisor_lock", string(path)),
        ("supervisor", string(answer)),
        (
            "supervisor_pids",
            Value::List(holders.into_iter().map(Value::int).collect()),
        ),
    ]);
    Err(error.with_evidence(evidence).into())
}
