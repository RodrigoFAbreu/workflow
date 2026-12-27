use std::path::Path;

use crate::{
    job::{self, Processes},
    value::Value,
    worker::{self, OwnedProcess},
};

use super::{
    as_str, get, is_terminal, live_not_owned, minutes, object, pids_text, plural, recorded_minutes,
    resume_command, stream_age, string, waiting_text, worker_liveness, Clock,
};

/// The worker runs.
pub const ACTIVITY_ACTIVE: &str = "active";
/// The worker waits for its tasks, wakeups or harness commands.
pub const ACTIVITY_WAITING: &str = "waiting";
/// The worker ends or has ended, and something of the job may still run.
pub const ACTIVITY_DRAINING: &str = "draining";
/// Something of the job may run, and no Controller watches it.
pub const ACTIVITY_UNSUPERVISED: &str = "unsupervised";
/// Nothing of the job runs any more; only `resume` can end it.
pub const ACTIVITY_PENDING: &str = "pending reconciliation";
/// The job has ended.
pub const ACTIVITY_TERMINAL: &str = "terminal";

/// What a job with a `worker_state` is doing.
#[derive(Clone, Debug)]
pub struct Activity {
    /// One of the `ACTIVITY_*` labels.
    pub label: &'static str,
    /// The line that `status`, `inspect`, `explain` and the heartbeat of `follow` print.
    pub text: String,
    /// The command that attaches a Controller again, or ends the job.
    pub resume_command: String,
    pub worker_state: Value,
    pub waiting_on: Value,
    /// What a new scan found.
    pub owned_processes: Vec<OwnedProcess>,
    /// The known daemons that still run. A job never owns them.
    pub not_owned: Vec<Value>,
    /// The answer about the supervisor lock and its holders; `None` once the job has ended.
    pub supervisor: Option<(&'static str, Vec<i64>)>,
}

impl Activity {
    /// Whether the worker or work that it owns may still run.
    pub fn is_live(&self) -> bool {
        !matches!(self.label, ACTIVITY_PENDING | ACTIVITY_TERMINAL)
    }

    /// The fields in Python's order; [`super::activity_fields`] takes those that `--json` shows.
    pub fn to_dict(&self) -> Value {
        let owned = self.owned_processes.iter().map(OwnedProcess::to_dict);
        let supervisor = match &self.supervisor {
            None => Value::None,
            Some((state, pids)) => object([
                ("state", string(*state)),
                (
                    "pids",
                    Value::List(pids.iter().copied().map(Value::int).collect()),
                ),
            ]),
        };
        object([
            ("worker_state", self.worker_state.clone()),
            ("waiting_on", self.waiting_on.clone()),
            ("resume_command", string(&self.resume_command)),
            ("activity", string(self.label)),
            ("text", string(&self.text)),
            ("owned_processes", Value::List(owned.collect())),
            ("not_owned", Value::List(self.not_owned.clone())),
            ("supervisor", supervisor),
        ])
    }
}

/// What the job of `record` is doing, from the record, a look at who holds its supervisor lock and
/// a new scan for the processes that it owns. `None` for a record without a `worker_state`.
///
/// It only reads: it takes no lock and sends no signal. `last_event_seconds` is the age of the last
/// event that the caller saw; without it, the age of the worker's stream is shown.
pub fn job_activity(
    record: &Value,
    runtime_root: &Path,
    last_event_seconds: Option<f64>,
    processes: &Processes,
    clock: &Clock,
) -> job::Result<Option<Activity>> {
    let Some(worker_state) = record.get("worker_state") else {
        return Ok(None);
    };
    let state = get(worker_state, "state");
    let waiting_on = match get(worker_state, "waiting_on") {
        waiting_on @ Value::Dict(_) => waiting_on.clone(),
        _ => Value::Dict(Vec::new()),
    };
    let resume = resume_command(record, runtime_root)?;
    let status = get(record, "status");
    if is_terminal(record)? {
        return Ok(Some(Activity {
            label: ACTIVITY_TERMINAL,
            text: format!("job {}", status.py_str()?),
            resume_command: resume,
            worker_state: state.clone(),
            waiting_on,
            owned_processes: Vec::new(),
            not_owned: Vec::new(),
            supervisor: None,
        }));
    }

    let (supervisor, holders) = job::supervisor_probe_in(runtime_root, record, processes)?;
    let (owned, verifiable) = job::owned_work(record, processes)?;
    let not_owned = live_not_owned(worker_state, processes.root());
    let worker_live =
        worker_liveness(record, processes)?.is_some_and(|verdict| verdict != worker::INACTIVE);
    let pid = get(get(record, "worker_process"), "pid");
    let since = |key| clock.since(get(record, key)).unwrap_or(0.0);
    let launched = as_str(status) == Some(job::STATUS_LAUNCHED);
    let entries: Vec<Value> = owned.iter().map(OwnedProcess::to_dict).collect();
    let owns = || -> job::Result<String> {
        if entries.is_empty() {
            return Ok(String::new());
        }
        let count = plural(entries.len() as i64, "process");
        Ok(format!("; owns {count} ({})", pids_text(&entries)?))
    };

    let (mut label, mut text) = match as_str(state) {
        Some(worker::STARTING | worker::RUNNING) if launched && worker_live => {
            let age = match last_event_seconds {
                Some(age) => Some(age),
                None => stream_age(record, runtime_root, clock)?,
            };
            let turns = match get(worker_state, "turns") {
                turns if turns.truthy() => turns.py_str()?,
                _ => "0".to_owned(),
            };
            let mut text = format!(
                "worker pid {} running (turn {turns}), elapsed {}",
                pid.py_str()?,
                minutes(since("created_at"))?
            );
            if let Some(age) = age {
                text.push_str(&format!(", last event {}s ago", age as i64));
            }
            (ACTIVITY_ACTIVE, text + &owns()?)
        }
        Some(worker::WAITING) if launched && worker_live => {
            let attached = supervisor == job::SUPERVISOR_ATTACHED;
            let text = waiting_text(pid, &waiting_on, attached, since("updated_at"), clock)?;
            (ACTIVITY_WAITING, text + &owns()?)
        }
        _ if worker_live || !entries.is_empty() || !verifiable => {
            let mut text = match worker_live {
                true => format!("worker pid {} ending ({})", pid.py_str()?, state.py_str()?),
                false => "worker ended".to_owned(),
            };
            if !entries.is_empty() {
                let count = plural(entries.len() as i64, "owned process");
                let pids = pids_text(&entries)?;
                text.push_str(&format!("; {count} still running (pids {pids})"));
            } else if !verifiable {
                text.push_str("; its owned processes cannot be verified from here");
            }
            if get(record, "drain_detached_at").truthy() {
                // The bound that the drain applied, not the setting of this program.
                let bound = recorded_minutes(&job::applied_drain_bound(record))?;
                text.push_str(&format!(
                    "; detached after {bound} -- end them, then {resume}"
                ));
            }
            (ACTIVITY_DRAINING, text)
        }
        _ => {
            let outcome = match get(record, "worker_outcome") {
                outcome if outcome.truthy() => outcome.py_str()?,
                _ => "not classified".to_owned(),
            };
            let text = format!("worker ended ({outcome}); pending reconciliation -- {resume}");
            (ACTIVITY_PENDING, text)
        }
    };
    if label != ACTIVITY_PENDING {
        if !not_owned.is_empty() {
            let shown = not_owned.iter().map(daemon_text);
            let shown = shown.collect::<job::Result<Vec<_>>>()?;
            text.push_str(&format!("; not owned: {}", shown.join(", ")));
        }
        if supervisor == job::SUPERVISOR_UNATTACHED {
            label = ACTIVITY_UNSUPERVISED;
            text.push_str(&format!("; no Controller attached -- {resume} re-attaches"));
        } else if supervisor == job::SUPERVISOR_UNKNOWN {
            text.push_str("; whether a Controller is attached cannot be read from /proc/locks");
        }
    }
    Ok(Some(Activity {
        label,
        text,
        resume_command: resume,
        worker_state: state.clone(),
        waiting_on,
        owned_processes: owned,
        not_owned,
        supervisor: Some((supervisor, holders)),
    }))
}

fn daemon_text(entry: &Value) -> job::Result<String> {
    let cmdline = match get(entry, "cmdline") {
        cmdline if cmdline.truthy() => cmdline.py_str()?,
        _ => "command line unreadable".to_owned(),
    };
    Ok(format!("pid {} ({cmdline})", get(entry, "pid").py_str()?))
}

/// Whether the worker of `record` or work that it owns may still run.
pub fn job_live(
    record: &Value,
    runtime_root: &Path,
    processes: &Processes,
    clock: &Clock,
) -> job::Result<bool> {
    if let Some(activity) = job_activity(record, runtime_root, None, processes, clock)? {
        return Ok(activity.is_live());
    }
    Ok(worker_liveness(record, processes)? == Some(worker::ACTIVE))
}
