//! What a Controller does with a worker that an earlier one started: follow it from the job
//! record, or only look at what it still owns. A record may have any shape.
//!
//! Its processes are no children of this one, so each is known by its id and start ticks alone,
//! and no exit status can be read. Only the anchor is ever signalled, and only while it is
//! surely the recorded one.

use std::path::Path;
use std::sync::Arc;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::conv::PyInt;
use workflow_core::sys_access::{group_exists, Signal};

use super::supervision::{
    unless_gone, Caller, Check, Host, Job, Role, Stop, Supervised, Supervision, System, Timing,
    World, STARTING, WORKER_STATES,
};
use super::{
    anchor_is_ready, assess_in_context, c_int, group_members, identity_alive, int_of, int_text,
    read_process_context, reaper, recorded_anchor_state, recorded_group, split_recorded_entries,
    start_recorded, OwnedProcess, Ownership, ProcessContext, Reaper, WorkerProcess, ACTIVE,
    NOT_LIVE, NO_GROUP,
};
use crate::anchor::ANCHOR_ORPHAN_SECONDS;
use crate::errors::{ControllerError, ErrorKind};
use crate::pynum::round_to_int;
use crate::runtime::Raised;
use crate::value::Value;
use crate::worker_stream::WorkerStream;

/// How often a followed process is looked at.
const FOLLOW_POLL_SECONDS: f64 = 0.05;

/// What the job record says about the worker. A value that is missing is `None`.
#[derive(Clone, Debug)]
pub struct Reattach<'a> {
    pub stdout_path: &'a Path,
    pub stderr_path: &'a Path,
    /// `{"pid", "pgid", "start_ticks", ...}`.
    pub worker_process: &'a Value,
    pub anchor: &'a Value,
    pub ownership_tag: Option<&'a str>,
    /// One of [`WORKER_STATES`]; anything else is [`STARTING`].
    pub state: &'a Value,
    pub owned_processes: &'a [Value],
    pub owned_processes_seen_count: &'a Value,
    /// Set when a Controller ended the session: its request to the anchor is repeated.
    pub ending_offset: &'a Value,
    pub wakeup_overdue_declared_at: &'a Value,
    pub command_lifecycle_overdue_declared_at: &'a Value,
    pub command_lifecycle_overdue_command_uuid: &'a Value,
    pub settled_wakeups: &'a [Value],
    /// Whether to publish `ENDED` and classify the stream at the end. Without it the session is
    /// one that no Controller ended.
    pub classify: bool,
    pub timing: Timing,
}

impl<'a> Reattach<'a> {
    /// A worker of which nothing else is recorded, to be classified.
    pub fn new(
        stdout_path: &'a Path,
        stderr_path: &'a Path,
        worker_process: &'a Value,
        anchor: &'a Value,
    ) -> Reattach<'a> {
        Reattach {
            stdout_path,
            stderr_path,
            worker_process,
            anchor,
            ownership_tag: None,
            state: &Value::None,
            owned_processes: &[],
            owned_processes_seen_count: &Value::None,
            ending_offset: &Value::None,
            wakeup_overdue_declared_at: &Value::None,
            command_lifecycle_overdue_declared_at: &Value::None,
            command_lifecycle_overdue_command_uuid: &Value::None,
            settled_wakeups: &[],
            classify: true,
            timing: Timing::default(),
        }
    }
}

/// Go on with the supervision of a worker that a lost Controller started, as
/// [`launch`](super::launch) would from the same state. It starts nothing.
///
/// The stream is replayed from its start. Only the lost Controller's timers are not known: they
/// start again, so this one may declare or settle something later, never earlier.
///
/// No error ends a process, not even one of [`Caller::on_state_change`]: the record names each of
/// them, and the anchor holds the lifecycle lock. [`Caller::on_spawn`] and
/// [`Caller::on_group_drain`] are not called. `None` is the end without `classify`.
pub fn reattach<C: Caller>(
    record: &Reattach<'_>,
    caller: &mut C,
) -> Result<Option<Supervised>, C::Error> {
    reattach_in(record, &read_process_context(), caller, reaper(), System).map_err(Stop::into_error)
}

pub(crate) fn reattach_in<C: Caller, H: Host>(
    record: &Reattach<'_>,
    context: &ProcessContext,
    caller: &mut C,
    reaper: &Arc<Reaper>,
    host: H,
) -> Result<Option<Supervised>, Stop<C::Error>> {
    let proc_root = reaper.proc_root();
    let raised = Raised::Exception;
    let found =
        assess_in_context(proc_root, record.worker_process, context.clone()).map_err(raised)?;
    let mut worker = recorded_worker_process(record.worker_process);
    worker.pgid = Some(recorded_group(&found).unwrap_or(NO_GROUP));
    let (owned, _) = split_recorded_entries(proc_root, record.owned_processes, Some(&found));
    // A number of another boot, or one that is used again, is followed as gone.
    let anchor = recorded_anchor_state(proc_root, record.anchor, record.worker_process, context);
    let anchor = match anchor.map_err(raised)? {
        NOT_LIVE => &Value::None,
        _ => record.anchor,
    };
    let (anchor_pid, _) = identity(anchor);
    let anchor_pid = int_of(anchor_pid).and_then(|pid| c_int(&pid).ok());
    let ownership = recorded_ownership(
        record.ownership_tag,
        &worker,
        anchor_pid.filter(|pid| *pid > 0),
        &owned,
        record.owned_processes_seen_count,
    )?;
    let (stdout, stderr) = (record.stdout_path, record.stderr_path);
    let mut world = Followed {
        host,
        job: Job::new(worker, ownership, reaper, stdout, stderr)?,
        worker: match found.verdict {
            ACTIVE => record.worker_process,
            _ => &Value::None,
        },
        anchor,
    };
    let settled = record.settled_wakeups.iter();
    let settled = settled.filter(|id| matches!(id, Value::Str(id) if !id.is_empty()));
    let settled: Vec<Value> = settled.cloned().collect();
    let written = world.job.read_new()?;
    let classify = record.classify;
    let role = Role::Reattached { classify };
    let mut supervision = Supervision::new(caller, world, role, record.timing.clone(), None);
    let stream = replay_stream(&written, &settled)?;
    supervision.turns_reported = stream.turns().len() - usize::from(stream.turn_open());
    supervision.stream = stream;
    supervision.settled = settled;
    supervision.ending_offset = record.ending_offset.clone();
    supervision.wakeup_overdue_declared_at = record.wakeup_overdue_declared_at.clone();
    supervision.lifecycle_overdue_declared_at =
        record.command_lifecycle_overdue_declared_at.clone();
    supervision.lifecycle_overdue_command_uuid =
        record.command_lifecycle_overdue_command_uuid.clone();
    let known = |state: &&str| matches!(record.state, Value::Str(text) if text == state);
    supervision.state = WORKER_STATES.into_iter().find(known).unwrap_or(STARTING);
    let ending = !matches!(record.ending_offset, Value::None);
    let release = ending && !supervision.world.worker_ended();
    supervision.run(release)
}

/// The stream as the lost Controller had it after the same bytes: every whole line of `data`, then
/// the wakeups that it had settled. The start of a line waits for the rest.
pub fn replay_stream(data: &[u8], settled_wakeups: &[Value]) -> Result<WorkerStream, Raised> {
    let mut stream = WorkerStream::new();
    stream.feed(data)?;
    let settled = settled_wakeups.iter().filter(|id| id.truthy());
    let settled: Vec<Value> = settled.cloned().collect();
    stream.settle_wakeups(&settled)?;
    Ok(stream)
}

/// Look once for what the worker of a record still owns, without supervising it: the processes,
/// and whether every process of this user could be judged and every recorded number be decided. Without
/// that, an empty list does not mean that none is left. The worker's group counts while its recorded
/// leader is matched. It is so for each `/proc` that has the numbers of another PID namespace:
/// they name other processes here.
pub fn scan_recorded_owned_processes(
    ownership_tag: Option<&str>,
    worker_process: &Value,
    anchor: &Value,
    owned_processes: &[Value],
) -> Result<(Vec<OwnedProcess>, bool), Raised> {
    let of = (ownership_tag, worker_process, anchor, owned_processes);
    scan_recorded_in(of, reaper(), &read_process_context())
}

pub(crate) fn scan_recorded_in(
    (tag, worker_process, anchor, owned): (Option<&str>, &Value, &Value, &[Value]),
    reaper: &Arc<Reaper>,
    context: &ProcessContext,
) -> Result<(Vec<OwnedProcess>, bool), Raised> {
    if !reaper.numbers_own_namespace() {
        return Ok((Vec::new(), false));
    }
    let (proc_root, raised) = (reaper.proc_root(), Raised::Exception);
    let found = match worker_process {
        Value::Dict(_) => {
            Some(assess_in_context(proc_root, worker_process, context.clone()).map_err(raised)?)
        }
        _ => None,
    };
    let led = found.as_ref().filter(|found| found.verdict == ACTIVE);
    let mut worker = recorded_worker_process(led.map_or(&Value::None, |_| worker_process));
    worker.pgid = Some(led.and_then(recorded_group).unwrap_or(NO_GROUP));
    let anchor_state = recorded_anchor_state(proc_root, anchor, worker_process, context);
    let anchor_pid = match identity(anchor).0 {
        _ if anchor_state.map_err(raised)? == NOT_LIVE => None,
        pid @ (Value::Int(_) | Value::Bool(_)) => small_int(pid),
        _ => None,
    };
    let (named, undecided) = split_recorded_entries(proc_root, owned, found.as_ref());
    let mut ownership = recorded_ownership(tag, &worker, anchor_pid, &named, &Value::None)?;
    ownership.scan(reaper);
    let entries = ownership.entries();
    let is_found = |pid: &PyInt| entries.iter().any(|entry| entry.pid == *pid);
    let is_verifiable = ownership.verifiable() && undecided.iter().all(is_found);
    Ok((entries, is_verifiable))
}

/// The id and the start ticks of a recorded process.
fn identity(record: &Value) -> (&Value, &Value) {
    let field = |name| record.get(name).unwrap_or(&Value::None);
    (field("pid"), field("start_ticks"))
}

/// The integer that Python finds equal to `value`.
fn equal_int(value: &Value) -> Option<PyInt> {
    match value {
        Value::Bool(b) => Some(PyInt::from_u64((*b).into())),
        Value::Float(x) if x.fract() == 0.0 => int_of(&Value::Int(round_to_int(*x).ok()?)),
        value => int_of(value),
    }
}

fn small_int(value: &Value) -> Option<i32> {
    equal_int(value)?.to_i64()?.try_into().ok()
}

/// The recorded worker for comparisons with `/proc`. Whatever no process can have becomes -1.
fn recorded_worker_process(record: &Value) -> WorkerProcess {
    const NOBODY: i32 = -1;
    let (pid, start_ticks) = identity(record);
    let pgid = record.get("pgid").filter(|pgid| pgid.truthy());
    let ticks = || equal_int(start_ticks).unwrap_or(PyInt::from_i64(NOBODY.into()));
    WorkerProcess {
        pid: int_of(pid)
            .and_then(|pid| c_int(&pid).ok())
            .unwrap_or(NOBODY),
        pgid: pgid.map(|pgid| small_int(pgid).unwrap_or(NOBODY)),
        start_ticks: (!matches!(start_ticks, Value::None)).then(ticks),
        context: ProcessContext::default(),
    }
}

/// What the record says the worker owns, without the entries that name no process.
pub(crate) fn recorded_ownership(
    tag: Option<&str>,
    worker: &WorkerProcess,
    anchor_pid: Option<i32>,
    owned: &[Value],
    seen_count: &Value,
) -> Result<Ownership, Raised> {
    let recorded = owned.iter().filter_map(|entry| {
        let or = |name, default: &str| match entry.get(name).filter(|value| value.truthy()) {
            Some(value) => value.clone(),
            None => Value::Str(default.to_owned()),
        };
        let (pid, start_ticks) = identity(entry);
        Some(OwnedProcess {
            pid: int_of(pid)?,
            start_ticks: start_ticks.clone(),
            source: or("source", "recorded"),
            cmdline: or("cmdline", ""),
        })
    });
    let count = int_of(seen_count);
    let tag = tag.unwrap_or_default();
    Ok(Ownership::recorded(
        tag, worker, anchor_pid, recorded, count,
    )?)
}

/// The world of a Controller that did not start the worker.
struct Followed<'a, H> {
    host: H,
    job: Job,
    worker: &'a Value,
    anchor: &'a Value,
}

impl<H: Host> Followed<'_, H> {
    /// Not surely gone.
    fn runs(&self, record: &Value) -> bool {
        self.alive(record) != Some(false)
    }

    fn alive(&self, record: &Value) -> Option<bool> {
        let (pid, start_ticks) = identity(record);
        if !self.job.reaper.numbers_own_namespace() {
            // `/proc` has nothing to say about a number of ours. But both the worker and the anchor
            // lead a group, and the kernel tells when there is none.
            let group = int_of(pid).and_then(|pid| c_int(&pid).ok());
            let is_gone = group.is_none_or(|pid| matches!(group_exists(pid), Ok(false)));
            return is_gone.then_some(false);
        }
        identity_alive(self.job.reaper.proc_root(), pid, start_ticks)
    }

    fn wait<E>(&self, of: &Value, seconds: Option<f64>, check: Check<E>) -> Result<(), Stop<E>> {
        let end = seconds.map(|seconds| self.host.monotonic() + seconds);
        while self.runs(of) {
            let mut pause = FOLLOW_POLL_SECONDS;
            if let Some(end) = end {
                if self.host.monotonic() >= end {
                    break;
                }
                pause = pause.min(end - self.host.monotonic()).max(0.0);
            }
            self.host.sleep(pause, check)?;
        }
        Ok(())
    }

    /// Only to a process that is surely the anchor: its start time is recorded and still the same. An
    /// error when it may run and cannot be signalled from here: a wait for its end would never end, and
    /// without one the job would look over.
    fn signal_anchor(&self, signal: Signal) -> Result<(), Raised> {
        let proc_root = self.job.reaper.proc_root();
        let alive = self.alive(self.anchor);
        let Some(pid) = int_of(identity(self.anchor).0) else {
            return Ok(());
        };
        let is_nameless = alive == Some(true) && !start_recorded(self.anchor);
        let is_sent = match alive {
            Some(true) if is_nameless => false,
            Some(true) => unless_gone(self.host.signal(proc_root, c_int(&pid)?, signal), true)?,
            Some(false) => true,
            None => self.job.reaper.numbers_own_namespace(),
        };
        if is_sent {
            return Ok(());
        }
        let why = if is_nameless {
            "was recorded without its start time: the process with that number may be another \
             program's and got no signal"
        } else {
            "still runs and cannot be reached from here: /proc shows the process numbers of another \
             PID namespace"
        };
        let message = format!(
            "the stdin anchor (pid {}) {why}. It ends itself {} s after the last process \
             of the job; then run this again",
            int_text(&pid),
            ANCHOR_ORPHAN_SECONDS
        );
        Err(ControllerError::new(ErrorKind::LifecycleWorkerUnverifiableError, message).into())
    }
}

impl<H: Host> World for Followed<'_, H> {
    type Host = H;

    fn host(&self) -> &H {
        &self.host
    }
    fn job(&self) -> &Job {
        &self.job
    }
    fn job_mut(&mut self) -> &mut Job {
        &mut self.job
    }

    fn group_members(&self) -> Result<(bool, Vec<PyInt>), WorkflowError> {
        group_members(self.job.reaper.proc_root(), &self.job.worker)
    }

    fn worker_ended(&mut self) -> bool {
        !self.runs(self.worker)
    }

    fn returncode(&self) -> Option<i32> {
        None
    }

    fn wait_worker<E>(&mut self, seconds: Option<f64>, check: Check<E>) -> Result<(), Stop<E>> {
        self.wait(self.worker, seconds, check)
    }

    fn anchor_ended(&mut self) -> bool {
        !self.runs(self.anchor)
    }

    fn anchor_is_ready(&self) -> bool {
        let pid = int_of(identity(self.anchor).0).and_then(|pid| c_int(&pid).ok());
        pid.is_none_or(|pid| anchor_is_ready(&self.job.reaper, pid))
    }

    fn ask_anchor(&mut self) -> Result<(), Raised> {
        self.signal_anchor(Signal::User1)
    }

    fn end_anchor<E>(&mut self, check: Check<E>) -> Result<(), Stop<E>> {
        if self.runs(self.anchor) {
            self.signal_anchor(Signal::Kill)?;
        }
        self.wait(self.anchor, None, check)
    }
}
