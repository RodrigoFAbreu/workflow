//! The lifecycle lock of a target, and what a refusal of it tells: who holds the lock, and what
//! brings that to an end.

use std::path::Path;

use workflow_core::pyfmt::os::{path_text, py_join, read_text};
use workflow_core::pyfmt::splitlines;

use super::files::json_paths;
use super::holds::{active_guidance, owned_work};
use super::processes::Processes;
use super::supervisor::supervisor_probe_in;
use super::{
    dict, follow_command, job_file_paths, read_job_record, resume_command, string, text_of,
    JobError, Result, RUN_STATE_RUNNING, STATUS_LAUNCHED, SUPERVISOR_ATTACHED,
};
use crate::anchor::ANCHOR_ORPHAN_SECONDS;
use crate::errors::{ControllerError, ErrorKind};
use crate::lock::{self, LifecycleLock};
use crate::runtime::{self, Raised};
use crate::value::{loads, Value};
use crate::worker::{self, LivenessAssessment, ACTIVE, INACTIVE};

const OTHER_HOLDER_SENTENCE: &str = "Any holder those commands name that is not a recorded worker \
    is that job's recorded stdin anchor (worker_anchor), which holds the lock for the job's whole \
    owned lifetime -- while the worker waits on background work and while owned processes drain -- \
    or a member of the worker's own process group; a tool process the worker started never receives \
    the descriptor. The lock is released only when the job's owned work has ended.";

/// How long an anchor outlives the last process of its job, in whole seconds.
pub(super) fn anchor_orphan_seconds() -> i64 {
    ANCHOR_ORPHAN_SECONDS as i64
}

fn is_of_target(record: &Value, root: &Path) -> bool {
    record.get("target_repo") == Some(&string(path_text(root)))
}

/// The recorded workers of the target's `LAUNCHED` jobs: what a refusal says about them, and the
/// verdict on each. The number of a group is named only while the worker is seen to run: after a
/// restart it can be another group's.
fn recorded_workers(
    runtime_root: &Path,
    root: &Path,
    processes: &Processes,
) -> Result<(String, Value)> {
    let (mut parts, mut verdicts) = (Vec::new(), Vec::new());
    for path in job_file_paths(runtime_root) {
        let Some(record) = read_job_record(&path) else {
            continue;
        };
        let is_launched = record.get("status") == Some(&string(STATUS_LAUNCHED));
        let Some(worker_process @ Value::Dict(_)) = record.get("worker_process") else {
            continue;
        };
        if !is_launched || !is_of_target(&record, root) {
            continue;
        }
        let assessment = processes.assess(worker_process).map_err(JobError::Raised)?;
        let job_id = &text_of(&record, "job_id")?;
        verdicts.push(dict(vec![
            (
                "job_id",
                record.get("job_id").cloned().unwrap_or(Value::None),
            ),
            ("verdict", string(assessment.verdict)),
        ]));
        parts.push(match assessment.verdict == ACTIVE {
            true => active_guidance(job_id, &assessment, root, None)?,
            false => format!(
                "Job {job_id}'s recorded worker process group is not named: its liveness verdict \
                 is {} ({}), so its number may name an unrelated process group here (for example \
                 after a reboot).",
                assessment.verdict, assessment.reason
            ),
        });
        parts.extend(anchor_sentence(
            &record,
            &assessment,
            runtime_root,
            root,
            processes,
        )?);
    }
    if parts.is_empty() {
        let none = "No recorded worker process group is named: no LAUNCHED job record for this \
                    target carries a worker process.";
        parts.push(none.to_owned());
    }
    parts.push(OTHER_HOLDER_SENTENCE.to_owned());
    Ok((parts.join(" "), Value::List(verdicts)))
}

/// What a recorded anchor does with the lock, unless it is seen to be gone.
fn anchor_sentence(
    record: &Value,
    assessment: &LivenessAssessment,
    runtime_root: &Path,
    root: &Path,
    processes: &Processes,
) -> Result<Option<String>> {
    let Some(anchor @ Value::Dict(_)) = record.get("worker_anchor") else {
        return Ok(None);
    };
    // Where `/proc` has the numbers of another namespace, nothing can be said of this one.
    if processes.alive(anchor) == Some(false)
        || !worker::proc_numbers_own_namespace(processes.root())
    {
        return Ok(None);
    }
    let head = format!(
        "Job {}'s stdin anchor (pid {}) holds the lock",
        text_of(record, "job_id")?,
        text_of(anchor, "pid")?
    );
    let (supervisor, holders) = supervisor_probe_in(runtime_root, record, processes)?;
    if supervisor == SUPERVISOR_ATTACHED {
        let holders: Vec<String> = holders.iter().map(i64::to_string).collect();
        return Ok(Some(format!(
            "{head}, and a Controller (pid {}) is attached to the job, supervising it.",
            holders.join(", ")
        )));
    }
    let owns_work = match record.get("worker_state") {
        None => false,
        Some(_) => !owned_work(record, processes)?.0.is_empty(),
    };
    let resume = resume_command(root, None);
    Ok(Some(match assessment.verdict != INACTIVE || owns_work {
        true => format!(
            "{head} for the job's owned lifetime, and no Controller is attached: `{resume}` \
             re-attaches to it."
        ),
        false => format!(
            "{head}; its worker and owned work have ended, so it ends itself within {} s of its \
             last owned process, or `{resume}` ends it now.",
            anchor_orphan_seconds()
        ),
    }))
}

/// The run that holds the target's lifecycle lock while it waits at a gate: its id and its last
/// event. The run must be one of another Controller that is seen to live and to hold the lock.
fn waiting_run(
    runtime_root: &Path,
    root: &Path,
    processes: &Processes,
) -> Result<Option<(String, Value)>> {
    let runs = py_join(runtime_root, Path::new("runs"));
    let paths = json_paths(&runs);
    let (_, holders) = lock::probe_git_dir(root, processes.locks())?;
    let own = Value::int(std::process::id().into());
    let read = |path: &Path| read_text(path).ok();
    for path in paths {
        let Some(record @ Value::Dict(_)) = read(&path).and_then(|text| loads(&text).ok()) else {
            continue;
        };
        let Some(Value::Str(run_id)) = record.get("run_id") else {
            continue;
        };
        let is_running = record.get("state") == Some(&string(RUN_STATE_RUNNING));
        let Some(process @ Value::Dict(_)) = record.get("controller_process") else {
            continue;
        };
        let pid = process.get("pid").unwrap_or(&Value::None);
        let holds_it = *pid != own && holders.iter().any(|holder| *pid == Value::int(*holder));
        if !is_running
            || !is_of_target(&record, root)
            || !holds_it
            || processes.alive(process) != Some(true)
        {
            continue;
        }
        let log = py_join(&runs, &Path::new(run_id).join("events.jsonl"));
        let Some(log) = read(&log) else {
            continue;
        };
        let last = splitlines(&log, false).pop().map(loads);
        let Some(Ok(last)) = last else {
            continue;
        };
        if last.get("event") == Some(&string("waiting")) {
            return Ok(Some((run_id.clone(), last)));
        }
    }
    Ok(None)
}

/// Takes the lifecycle lock of the target at `root`. When another process holds it, the refusal
/// says what the job records and the runs of `runtime_root` tell about that holder.
pub fn lock_lifecycle(
    runtime_root: &Path,
    root: &Path,
    processes: &Processes,
) -> Result<LifecycleLock> {
    let refused = match lock::acquire_lifecycle_lock(root) {
        Err(Raised::Refusal(error)) if error.kind == ErrorKind::LifecycleWorkerActiveError => error,
        taken => return Ok(taken?),
    };
    let follow = follow_command(runtime_root, root);
    let (told, more) = match waiting_run(runtime_root, root, processes)? {
        Some((run_id, event)) => {
            let told = format!(
                "Run {run_id} holds it: it is waiting at {} until {} (for checks, the merge or the \
                 release), and no worker is running. Wait for it, or press Ctrl-C in that run (the \
                 next step continues from the binding's last state).",
                text_of(&event, "gate")?,
                text_of(&event, "deadline")?
            );
            let more = vec![
                ("recorded_workers", Value::List(Vec::new())),
                ("waiting_run", string(run_id)),
            ];
            (told, more)
        }
        None => {
            let (told, verdicts) = recorded_workers(runtime_root, root, processes)?;
            (told, vec![("recorded_workers", verdicts)])
        }
    };
    let message = format!("{}. {told} Follow it: `{follow}`", refused.message);
    let mut evidence = refused.evidence;
    evidence.extend(runtime::evidence(more));
    let error = ControllerError::new(ErrorKind::LifecycleWorkerActiveError, message);
    Err(error.with_evidence(evidence).into())
}
