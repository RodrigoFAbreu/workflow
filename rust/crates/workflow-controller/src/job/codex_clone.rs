//! What a job of Codex leaves behind: its processes, the copy of the credentials, and the clone, which
//! is kept and named while it has commits that did not land.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{
    oserror, path_text, py_exists, py_is_dir, py_is_file, scandir_names,
};
use workflow_core::sys_access::Signal;

use super::files::group_label;
use super::holds::shown;
use super::job_processes::{ending_command, job_processes, pids_of, refused, BY_HAND};
use super::processes::Processes;
use super::record::{optional, set};
use super::resolution::dict_of;
use super::{dict, python_error, string, text_of, Result, Site};
use crate::codex_worker_sandbox::WorkerLayout;
use crate::errors::ErrorKind;
use crate::review::{copy_back_credentials, CODEX_CREDENTIALS};
use crate::runtime::{remove_tree, Raised};
use crate::value::Value;
use crate::worker::{
    identity_alive, int_of, int_text, kill_drained_group, recorded_group, signal_listed,
    LivenessAssessment, OwnedProcess, SignalledProcesses,
};

/// How long the processes of a job may take to end once they are killed.
const KILL_SETTLE: Duration = Duration::from_secs(5);
const KILL_POLL: Duration = Duration::from_millis(50);

const OTHER_NUMBERS: &str = " in another PID namespace, whose /proc this is: no signal was sent";

/// The `code` of the evidence that only names a kept clone.
pub const CODEX_CLONE_KEPT_CODE: &str = "CodexCloneKept";
/// What a record says when its clone is gone. Who removed it cannot be told.
pub(super) const CLONE_NOT_ON_DISK: &str =
    "the clone is not on disk (an earlier recovery or the operator removed it)";

/// The processes that a job still owns, and whether every process could be judged.
pub type Owned = (Vec<OwnedProcess>, bool);

/// How [`end_group`] learns about the processes of a record.
#[derive(Clone, Copy)]
pub struct JobProcesses<'a> {
    pub on: &'a Processes<'a>,
    pub scan: &'a dyn Fn(&Value) -> Result<Owned>,
    /// What the user can do about a worker that cannot be judged.
    pub guidance: &'a dyn Fn(&LivenessAssessment) -> Result<String>,
}

/// `str(record["job_id"])`
pub(super) fn job_id(record: &Value) -> Result<String> {
    let id = record.get("job_id");
    let id = id.ok_or_else(|| python_error("KeyError", "'job_id'"))?;
    Ok(id.py_str().map_err(Raised::Exception)?)
}

/// Ends what is the job's ([`job_processes`]) and returns when none of it is left. The tag finds the group
/// also when the Controller ended before it recorded the process. What got a signal is the job's until it has
/// gone ([`SignalledProcesses`]). Nothing is written. What cannot be decided gets no signal and is a refusal
/// after that: it is never waited for and never assumed gone.
pub fn end_group(record: &Value, processes: &JobProcesses, site: &Site) -> Result<()> {
    let id = job_id(record)?;
    let root = site.managed_root;
    let look = || job_processes(record, processes.scan, processes.on);
    let proc_root = processes.on.root();
    let (started, mut all_sent) = (Instant::now(), true);
    let (mut signalled, mut exiting) = (SignalledProcesses::default(), Vec::new());
    let mut found = look()?;
    while found.run() || !exiting.is_empty() {
        site.interrupts.check()?;
        if let Some(led) = found.led() {
            match recorded_group(led) {
                Some(group) => signalled.group = Some(group),
                None => all_sent &= kill_leader(led, proc_root).map_err(Raised::Exception)?,
            }
        }
        if let Some(group) = signalled.group {
            kill_group(group).map_err(Raised::Exception)?;
        }
        for process in &found.owned {
            if kill(process, proc_root).map_err(Raised::Exception)? {
                signalled.add(process);
            } else {
                all_sent = false;
            }
        }
        if started.elapsed() >= KILL_SETTLE {
            let leader = found.led().map(|led| text_of(&led.recorded, "pid"));
            let mut pids: Vec<String> = leader.transpose()?.into_iter().collect();
            for pid in pids_of(&found.owned)
                .into_iter()
                .chain(exiting.iter().map(int_text))
            {
                if !pids.contains(&pid) {
                    pids.push(pid);
                }
            }
            let message = format!(
                "job {id}'s {} process group could not be ended (pids {}{}); nothing was reconciled. \
                 {BY_HAND} `{}`",
                group_label(record)?,
                pids.join(", "),
                if all_sent { "" } else { OTHER_NUMBERS },
                ending_command(&id, root)
            );
            let evidence = ("owned_processes", shown(&found.owned));
            return refused(
                ErrorKind::LifecycleWorkerActiveError,
                message,
                &id,
                evidence,
            );
        }
        std::thread::sleep(KILL_POLL);
        // Before the look at the record: what has gone is not in that.
        exiting = signalled.running(proc_root).map_err(Raised::Exception)?;
        found = look()?;
    }
    if !found.is_undecided {
        return Ok(());
    }
    let message = format!(
        "job {id}'s {} processes cannot be judged from here: {}",
        group_label(record)?,
        found.undecided_guidance(record, processes.guidance, root)?
    );
    let evidence = ("worker_liveness", found.liveness());
    refused(
        ErrorKind::LifecycleWorkerUnverifiableError,
        message,
        &id,
        evidence,
    )
}

/// SIGKILL the group of a worker whose recorded leader was matched. The next look tells what is left.
fn kill_group(group: i32) -> Result<(), WorkflowError> {
    match kill_drained_group(&Value::int(group.into())) {
        Err(error) if error.class() == "PermissionError" => Ok(()),
        done => done,
    }
}

/// SIGKILL a matched leader that is not in its own group. `false` as for [`kill`].
fn kill_leader(led: &LivenessAssessment, proc_root: &Path) -> Result<bool, WorkflowError> {
    let field = |name| led.recorded.get(name).cloned().unwrap_or(Value::None);
    let (pid, start_ticks) = (field("pid"), field("start_ticks"));
    match int_of(&pid) {
        Some(number) if identity_alive(proc_root, &pid, &start_ticks) == Some(true) => {
            let leader = OwnedProcess {
                pid: number,
                start_ticks,
                source: Value::None,
                cmdline: Value::None,
            };
            kill(&leader, proc_root)
        }
        _ => Ok(true),
    }
}

/// The operator says that what cannot be judged is not the job's. Nothing is signalled. Gives what was
/// known of the recorded worker, for the record; refused while something runs that is surely the job's.
pub(super) fn acknowledge_group(
    record: &Value,
    processes: &JobProcesses,
    root: &Path,
) -> Result<Option<Value>> {
    let found = job_processes(record, processes.scan, processes.on)?;
    found.refuse_running(record, root)?;
    Ok(found.acknowledged())
}

/// SIGKILL a process that the last scan found. One that is gone, or that may not be signalled, is no
/// error: the next scan tells. `false` when it cannot be signalled from here.
fn kill(process: &OwnedProcess, proc_root: &Path) -> Result<bool, WorkflowError> {
    const EPERM: i32 = 1;
    const ESRCH: i32 = 3;
    let pid = process.pid.to_i64().and_then(|pid| pid.try_into().ok());
    match pid.map(|pid| signal_listed(proc_root, pid, Signal::Kill)) {
        Some(Err(error)) if !matches!(error.raw_os_error(), Some(EPERM | ESRCH)) => {
            Err(oserror(&error, None, None))
        }
        Some(Ok(is_sent)) => Ok(is_sent),
        _ => Ok(true),
    }
}

/// Copies the credentials that a job of Codex refreshed back to the operator's home, where the record
/// says which they were, and then removes the job's copy. No failure ends the recovery.
pub fn settle_credentials(record: &Value, runtime_root: &Path) -> Result<()> {
    let layout = WorkerLayout::new(runtime_root, job_id(record)?);
    let block = record.get("codex_worker").unwrap_or(&Value::None);
    let file = CODEX_CREDENTIALS.file;
    if let (Some(Value::Str(digest)), Some(Value::Str(home))) =
        (block.get("captured_digest"), block.get("operator_home"))
    {
        if py_is_file(&layout.codex_home().join(file)) {
            let _ = copy_back_credentials(&layout.job, Path::new(home), digest, &CODEX_CREDENTIALS);
        }
    }
    let _ = remove_tree(runtime_root, layout.rel(&["codex-home", file]), &[]);
    Ok(())
}

/// Removes the folder of a job of Codex but its `codex-home/sessions` and, with `keep_tree`, the clone.
/// Gives why the clone was left, when its removal failed; no other failure is told, not even one to list
/// the folder.
pub fn settle_worker_dir(runtime_root: &Path, job_id: &str, keep_tree: bool) -> Option<String> {
    let layout = WorkerLayout::new(runtime_root, job_id);
    let mut names = scandir_names(&layout.base()).ok()?;
    names.sort_unstable();
    let mut left = None;
    for name in names {
        let is_tree = name == "tree";
        if is_tree && keep_tree {
            continue;
        }
        let has_sessions = name == "codex-home" && py_is_dir(&layout.codex_home().join("sessions"));
        let keep: &[&str] = if has_sessions { &["sessions"] } else { &[] };
        match remove_tree(runtime_root, layout.rel(&[]).join(&name), keep) {
            Err(error) if is_tree => left = Some(format!("{}: {error}", error.class_name())),
            _ => {}
        }
    }
    left
}

/// The path of the clone that the record names; else the one that follows from the job's id, when
/// something is there.
pub fn clone_path(record: &Value, runtime_root: &Path) -> Result<Option<String>> {
    let block = record.get("codex_worker").and_then(|it| it.get("clone"));
    if let Some(Value::Str(path)) = block.and_then(|block| block.get("path")) {
        return Ok(Some(path.clone()));
    }
    let derived = WorkerLayout::new(runtime_root, job_id(record)?).worktree();
    Ok(py_exists(&derived).then(|| path_text(&derived)))
}

/// [`clone_path`], when something is there.
pub fn standing_clone_path(record: &Value, runtime_root: &Path) -> Result<Option<String>> {
    let path = clone_path(record, runtime_root)?;
    Ok(path.filter(|path| fs::symlink_metadata(path).is_ok()))
}

/// The evidence with the path of the clone as `clone`, when the clone stands and the evidence has no
/// `clone`, which can also be null. Without evidence it becomes one that says how to remove the clone.
pub fn with_kept_clone(
    evidence: Option<&Value>,
    record: &Value,
    runtime_root: &Path,
) -> Result<Option<Value>> {
    if let Some(Value::Dict(_)) = evidence.filter(|it| it.get("clone").is_some()) {
        return Ok(evidence.cloned());
    }
    let clone = standing_clone_path(record, runtime_root)?;
    Ok(match (evidence, clone) {
        (None, None) => None,
        (Some(evidence), None) => Some(Value::Dict(dict_of(evidence)?)),
        (None, Some(clone)) => Some(dict(vec![
            ("code", string(CODEX_CLONE_KEPT_CODE)),
            ("clone", Value::Str(clone)),
            (
                "message",
                string(
                    "the Codex worker's clone is kept on disk; remove it with rm -rf of exactly \
                     this path when its commits no longer matter",
                ),
            ),
        ])),
        (Some(evidence @ Value::Dict(_)), Some(clone)) => {
            let mut named = evidence.clone();
            set(&mut named, "clone", Value::Str(clone));
            Some(named)
        }
        (Some(other), Some(_)) => {
            let message = format!("'{}' object is not a mapping", other.type_name());
            return Err(python_error("TypeError", message));
        }
    })
}

/// Names the clone that stands in the record's `reconciliation_evidence`, and tells whether it did.
/// `seed` is the evidence of a record that has none.
pub fn name_kept_clone(
    record: &mut Value,
    runtime_root: &Path,
    seed: Option<&Value>,
) -> Result<bool> {
    let current = record
        .get("reconciliation_evidence")
        .filter(|it| !matches!(it, Value::None));
    let is_named = current.is_some_and(|it| it.get("clone").is_some());
    let named = with_kept_clone(current.or(seed), record, runtime_root)?;
    match named.filter(|named| !is_named && named.get("clone").is_some()) {
        None => Ok(false),
        Some(named) => {
            set(record, "reconciliation_evidence", named);
            Ok(true)
        }
    }
}

/// [`name_kept_clone`] for a record whose end is already written: a second write, when it names one. A
/// stop between the two leaves the path in `codex_worker.clone` only.
pub(super) fn persist_named_clone(
    site: &Site,
    record: &mut Value,
    seed: Option<&Value>,
) -> Result<()> {
    let mut named = record.clone();
    if !name_kept_clone(&mut named, site.runtime_root, seed)? {
        return Ok(());
    }
    let evidence = named.get("reconciliation_evidence");
    let clone = evidence.and_then(|it| it.get("clone")).cloned();
    let details = dict(vec![("clone", clone.unwrap_or(Value::None))]);
    site.write(&mut named, vec![], "codex_clone_named", &details)?;
    *record = named;
    Ok(())
}

/// The evidence of a refused landing. The operator removes the clone at exactly this path.
pub fn landing_refusal_evidence(block: &Value, clone: Option<&str>) -> Result<Value> {
    let cause = block.get("cause").cloned().unwrap_or(Value::None);
    let message = match block.get("message").filter(|message| message.truthy()) {
        Some(message) => message.clone(),
        None => {
            let cause = cause.py_str().map_err(Raised::Exception)?;
            let message = "the landing of the Codex worker's commits was refused";
            Value::Str(format!("{message} ({cause})"))
        }
    };
    Ok(dict(vec![
        ("code", string(super::CODEX_LANDING_REFUSED_CODE)),
        ("cause", cause),
        ("message", message),
        ("clone", optional(clone)),
        ("landing", block.clone()),
    ]))
}
