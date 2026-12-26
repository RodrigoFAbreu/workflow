//! The supervision of one worker, from its first turn until it and every process it owns have
//! ended (`_Supervision` and `_ReattachedSupervision`).
//!
//! It decides only from its stream, its clocks and what [`World`] answers, so the parity cases can
//! run it against Python's with all three scripted. The order of effects is Python's. What must
//! hold:
//! - `ENDING`, with its offset, is published before the worker's stdin is released;
//! - the worker's end, an empty group and a scan that found nothing are needed for `ENDED`;
//! - an interrupt ends nothing. It is noticed only in a wait, never between a change and its
//!   record, nor while processes are being ended.

#[cfg(test)]
mod tests;
mod world;

use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};

use workflow_core::pyfmt::conv::PyInt;

pub(crate) use world::{os_error, unless_gone, Host, Job, System, World};

use super::ownership::{ExcludedDaemon, OwnedProcess};
use super::{extract_fields, WorkerResult};
use crate::anchor::{ANCHOR_ORPHAN_SECONDS, ANCHOR_POLL_SECONDS};
use crate::pynum::{round_ndigits, Num};
use crate::runtime::Raised;
use crate::value::{dumps, Value};
use crate::worker_stream::{
    classify, iso, SupervisorFacts, WorkerStream, FIRE_MATCHED, OPEN, PENDING, STREAMING,
    WAKEUP_MAX_DELAY_SECONDS, WAKEUP_SKEW_SECONDS,
};

/// The caller writes it before the start.
pub const STARTING: &str = "STARTING";
/// A turn is open.
pub const RUNNING: &str = "RUNNING";
/// No turn is open and the worker waits for work of its own.
pub const WAITING: &str = "WAITING";
/// The session is over and stdin is about to be released.
pub const ENDING: &str = "ENDING";
/// The worker has ended and processes of its own still run.
pub const DRAINING: &str = "DRAINING";
/// Nothing is left.
pub const ENDED: &str = "ENDED";
pub const WORKER_STATES: [&str; 6] = [STARTING, RUNNING, WAITING, ENDING, DRAINING, ENDED];

/// How often the stream is read.
pub const SUPERVISE_POLL_SECONDS: f64 = 0.2;
/// The same while bytes arrived within the last [`ACTIVE_STREAM_SECONDS`].
pub const ACTIVE_POLL_SECONDS: f64 = 0.05;
pub const ACTIVE_STREAM_SECONDS: f64 = 1.0;
/// How often the owned processes are looked for while waiting or draining.
pub const OWNERSHIP_SCAN_SECONDS: f64 = 1.0;
/// How long the anchor may take to catch SIGUSR1 before it gets the signal anyway.
pub const ANCHOR_READY_SECONDS: f64 = 10.0;
/// How often the group is looked at after the worker's end.
pub const DRAIN_POLL_SECONDS: f64 = 0.2;
/// A pending wakeup that is overdue by this much of idle time ends the session.
pub const WAKEUP_GRACE_SECONDS: f64 = 300.0;
/// So does a command bracket without progress for this long.
pub const COMMAND_LIFECYCLE_GRACE_SECONDS: f64 = 300.0;
/// The idle time after which a matched wakeup counts as settled.
pub const WAKEUP_SETTLE_SECONDS: f64 = WAKEUP_GRACE_SECONDS + WAKEUP_SKEW_SECONDS as f64;
/// How long the owned processes may outlive the worker before the supervision lets go of them.
pub const DRAIN_DETACH_SECONDS: i64 = 10_800;

/// The intervals and limits of one supervision, by their names in Python.
#[derive(Clone, Debug)]
pub struct Timing {
    pub supervise_poll_seconds: f64,
    pub active_poll_seconds: f64,
    pub active_stream_seconds: f64,
    pub ownership_scan_seconds: f64,
    pub quiescence_confirm_seconds: f64,
    pub notification_confirm_seconds: f64,
    pub anchor_ready_seconds: f64,
    /// Given to the anchor at its start.
    pub anchor_poll_seconds: f64,
    pub anchor_orphan_seconds: f64,
    pub drain_poll_seconds: f64,
    pub wakeup_grace_seconds: f64,
    pub command_lifecycle_grace_seconds: f64,
    pub wakeup_settle_seconds: f64,
    /// As the caller wrote it: the record shows it.
    pub drain_detach_seconds: Num,
}

impl Default for Timing {
    fn default() -> Timing {
        Timing {
            supervise_poll_seconds: SUPERVISE_POLL_SECONDS,
            active_poll_seconds: ACTIVE_POLL_SECONDS,
            active_stream_seconds: ACTIVE_STREAM_SECONDS,
            ownership_scan_seconds: OWNERSHIP_SCAN_SECONDS,
            quiescence_confirm_seconds: super::QUIESCENCE_CONFIRM_SECONDS,
            notification_confirm_seconds: super::NOTIFICATION_CONFIRM_SECONDS,
            anchor_ready_seconds: ANCHOR_READY_SECONDS,
            anchor_poll_seconds: ANCHOR_POLL_SECONDS,
            anchor_orphan_seconds: ANCHOR_ORPHAN_SECONDS,
            drain_poll_seconds: DRAIN_POLL_SECONDS,
            wakeup_grace_seconds: WAKEUP_GRACE_SECONDS,
            command_lifecycle_grace_seconds: COMMAND_LIFECYCLE_GRACE_SECONDS,
            wakeup_settle_seconds: WAKEUP_SETTLE_SECONDS,
            drain_detach_seconds: Num::from(DRAIN_DETACH_SECONDS),
        }
    }
}

/// Who asked for a worker and records what happens to it.
///
/// Every method but [`is_interrupt`](Caller::is_interrupt) may fail, and the caller gets that
/// error back unchanged. A method that panics ends the worker and everything it owns, except after
/// a [`reattach`](super::reattach), which never ends them.
pub trait Caller {
    type Error: From<Raised>;

    /// Whether `error` is a Ctrl-C. Such an error from
    /// [`on_state_change`](Caller::on_state_change) ends nothing; any other one ends everything.
    fn is_interrupt(_error: &Self::Error) -> bool {
        false
    }

    /// The error of a Ctrl-C that arrived. Asked at least every 50 ms in each wait, and before the
    /// worker and the anchor are started.
    fn check_interrupt(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Both processes exist and the supervision has not begun. An error ends both.
    fn on_spawn(
        &mut self,
        _worker: &super::WorkerProcess,
        _anchor: &super::WorkerProcess,
        _ownership_tag: &str,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    /// The worker has ended and these members of its group still run (none are known without a
    /// `/proc`). Called at most once. An error ends them, an interrupt too.
    fn on_group_drain(&mut self, _pid: i32, _remaining: &[PyInt]) -> Result<(), Self::Error> {
        Ok(())
    }

    /// The state changed, or what the worker owns or waits for.
    fn on_state_change(
        &mut self,
        _state: &'static str,
        _details: Value,
    ) -> Result<(), Self::Error> {
        Ok(())
    }
}

/// Why a step did not finish.
pub(crate) enum Stop<E> {
    /// An error of the step itself.
    Own(Raised),
    /// The caller's error.
    Caller(E),
    /// A panic, to be resumed once everything was ended.
    Panic(Box<dyn std::any::Any + Send>),
}

impl<E, R: Into<Raised>> From<R> for Stop<E> {
    fn from(e: R) -> Self {
        Stop::Own(e.into())
    }
}

impl<E: From<Raised>> Stop<E> {
    /// The error for the caller. A panic goes on here.
    pub fn into_error(self) -> E {
        match self {
            Stop::Own(e) => e.into(),
            Stop::Caller(e) => e,
            Stop::Panic(panic) => resume_unwind(panic),
        }
    }
}

/// `step`, with a panic in it as [`Stop::Panic`].
pub(crate) fn catching<T, E>(step: impl FnOnce() -> Result<T, Stop<E>>) -> Result<T, Stop<E>> {
    catch_unwind(AssertUnwindSafe(step)).unwrap_or_else(|panic| Err(Stop::Panic(panic)))
}

/// Asked in every wait: an error ends it.
pub(crate) type Check<'a, E> = &'a mut dyn FnMut() -> Result<(), Stop<E>>;

/// How a supervision ended.
#[derive(Clone, Debug)]
pub enum Supervised {
    /// The worker and everything it owned have ended.
    Ended(Box<WorkerResult>),
    /// Processes of the worker still run.
    Detached(Box<DrainDetached>),
}

/// Owned processes outlived the worker by `drain_detach_seconds`, or by as much as the caller's
/// time left when they cannot be signalled from here. None was ended, and the anchor still holds
/// the lifecycle lock.
#[derive(Clone, Debug)]
pub struct DrainDetached {
    pub drain_detached_at: String,
    /// The owned processes that still run.
    pub remaining: Vec<OwnedProcess>,
    pub returncode: Option<i32>,
    /// The last details of `DRAINING`.
    pub worker_state: Value,
    pub supervisor_facts: Value,
    pub drain_detach_seconds: Num,
}

impl DrainDetached {
    pub fn remaining_pids(&self) -> Vec<PyInt> {
        self.remaining
            .iter()
            .map(|process| process.pid.clone())
            .collect()
    }
}

/// Whose worker it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    Launched,
    /// Another Controller started it. A failed record ends nothing. Without `classify` it only
    /// drains and ends the anchor.
    Reattached {
        classify: bool,
    },
}

/// A command bracket's progress, and since when there was none.
struct Stall {
    command_uuid: String,
    turns: usize,
    last_closed: bool,
    since: f64,
}

/// What the worker waits for, without any time.
#[derive(PartialEq)]
struct WaitingKey {
    tasks: Vec<String>,
    wakeups: Vec<(String, &'static str)>,
    brackets: Vec<(String, usize)>,
}

pub(crate) struct Supervision<'a, C: Caller, W: World> {
    pub caller: &'a mut C,
    pub world: W,
    role: Role,
    timing: Timing,
    deadline: Option<f64>,
    pub stream: WorkerStream,
    pub state: &'static str,
    pub turns_reported: usize,
    waiting_key: Option<WaitingKey>,
    published: Option<String>,
    last_bytes_at: f64,
    next_scan: f64,
    timed_out: bool,
    /// `None` until the session was ended.
    pub ending_offset: Value,
    pub wakeup_overdue_declared_at: Value,
    pub lifecycle_overdue_declared_at: Value,
    pub lifecycle_overdue_command_uuid: Value,
    pub settled: Vec<Value>,
    /// Since when no turn and no task was open, by both clocks.
    idle_task_free: Option<(f64, f64)>,
    /// The same without an open bracket.
    idle_full: Option<f64>,
    marks_task_free: Option<(usize, usize)>,
    marks_full: Option<((usize, usize), usize, usize)>,
    stall: Vec<Stall>,
    /// By the id of the wakeup: when it was first seen matched, and first seen at all.
    matched_at: Vec<(String, f64)>,
    first_seen_wall: Vec<(String, f64)>,
}

fn text(text: &str) -> Value {
    Value::Str(text.to_owned())
}

fn dict<const N: usize>(items: [(&str, Value); N]) -> Value {
    Value::Dict(items.map(|(name, value)| (name.to_owned(), value)).into())
}

fn count(n: usize) -> Value {
    Value::Int(n.to_string())
}

fn is_none(value: &Value) -> bool {
    matches!(value, Value::None)
}

fn set_default(times: &mut Vec<(String, f64)>, id: &str, now: f64) {
    if time_of(times, id).is_none() {
        times.push((id.to_owned(), now));
    }
}

fn time_of(times: &[(String, f64)], id: &str) -> Option<f64> {
    let found = times.iter().find(|(known, _)| known == id);
    found.map(|(_, at)| *at)
}

impl<'a, C: Caller, W: World> Supervision<'a, C, W> {
    pub fn new(
        caller: &'a mut C,
        world: W,
        role: Role,
        timing: Timing,
        timeout: Option<f64>,
    ) -> Self {
        let deadline = timeout.map(|timeout| world.host().monotonic() + timeout);
        Supervision {
            deadline,
            last_bytes_at: world.host().monotonic(),
            caller,
            world,
            role,
            timing,
            stream: WorkerStream::new(),
            state: STARTING,
            turns_reported: 0,
            waiting_key: None,
            published: None,
            next_scan: 0.0,
            timed_out: false,
            ending_offset: Value::None,
            wakeup_overdue_declared_at: Value::None,
            lifecycle_overdue_declared_at: Value::None,
            lifecycle_overdue_command_uuid: Value::None,
            settled: Vec::new(),
            idle_task_free: None,
            idle_full: None,
            marks_task_free: None,
            marks_full: None,
            stall: Vec::new(),
            matched_at: Vec::new(),
            first_seen_wall: Vec::new(),
        }
    }

    /// Follow the worker to its end. `release` repeats the release of a session that was ended
    /// before. `None` only for a re-attached worker that is not classified.
    pub fn run(mut self, release: bool) -> Result<Option<Supervised>, Stop<C::Error>> {
        let done = catching(|| {
            if release {
                self.release_stdin()?;
            }
            self.follow()
        });
        if matches!(done, Err(Stop::Panic(_))) {
            // A second failure must not hide the panic.
            let _ = catching(|| {
                self.world.job_mut().scan();
                self.end_everything()
            });
        }
        done
    }

    // ---- the loop ----

    fn follow(&mut self) -> Result<Option<Supervised>, Stop<C::Error>> {
        loop {
            self.consume()?;
            self.world.collect(false);
            if self.world.worker_ended() {
                break;
            }
            if self.expired() {
                return self.interrupt(0.0);
            }
            let now = self.world.host().monotonic();
            self.decide(now)?;
            let seconds = self.until_deadline(self.poll_interval(now));
            self.wait_for_exit(Some(seconds))?;
        }
        self.wait_for_exit(None)?;
        self.consume()?;
        self.drain()
    }

    /// Until the next look: exactly at the end of a confirmation that is under way.
    fn poll_interval(&self, now: f64) -> f64 {
        let interval = if now - self.last_bytes_at < self.timing.active_stream_seconds {
            self.timing.active_poll_seconds
        } else {
            self.timing.supervise_poll_seconds
        };
        if is_none(&self.ending_offset) && self.stream.quiescent() {
            let left = self.last_bytes_at + self.confirm_seconds() - now;
            return interval.min(left.max(0.01));
        }
        interval
    }

    fn confirm_seconds(&self) -> f64 {
        if super::notification_may_be_queued(&self.stream) {
            self.timing.notification_confirm_seconds
        } else {
            self.timing.quiescence_confirm_seconds
        }
    }

    fn until_deadline(&self, seconds: f64) -> f64 {
        self.deadline.map_or(seconds, |deadline| {
            seconds
                .min(deadline - self.world.host().monotonic())
                .max(0.0)
        })
    }

    /// Without `seconds`, until it has ended.
    fn wait_for_exit(&mut self, seconds: Option<f64>) -> Result<(), Stop<C::Error>> {
        let caller = &mut *self.caller;
        let check = &mut || caller.check_interrupt().map_err(Stop::Caller);
        self.world.wait_worker(seconds, check)
    }

    fn sleep(&mut self, seconds: f64) -> Result<(), Stop<C::Error>> {
        let caller = &mut *self.caller;
        let check = &mut || caller.check_interrupt().map_err(Stop::Caller);
        self.world.host().sleep(seconds, check)
    }

    fn consume(&mut self) -> Result<(), Raised> {
        let chunk = self.world.job_mut().read_new()?;
        if !chunk.is_empty() {
            self.stream.feed(&chunk)?;
            self.last_bytes_at = self.world.host().monotonic();
        }
        Ok(())
    }

    fn expired(&self) -> bool {
        self.deadline
            .is_some_and(|deadline| self.world.host().monotonic() >= deadline)
    }

    fn decide(&mut self, now: f64) -> Result<(), Stop<C::Error>> {
        self.track(now);
        if !is_none(&self.ending_offset) {
            return Ok(());
        }
        let turns = self.stream.turns().len();
        if turns > self.turns_reported {
            // Also a turn that opened and closed between two reads.
            self.turns_reported = turns;
            self.transition(RUNNING)?;
        }
        if self.stream.turn_open() {
            return Ok(());
        }
        self.settle(now)?;
        if self.stream.quiescent() {
            if now - self.last_bytes_at >= self.confirm_seconds() {
                self.end_session()?;
            }
            return Ok(());
        }
        if self.breached(now)? {
            return self.end_session();
        }
        if self.stream.has_owned_work() {
            self.transition(WAITING)?;
            if now >= self.next_scan || self.waiting_key.as_ref() != Some(&self.waiting_key()) {
                self.scan_and_publish()?;
            }
        }
        Ok(())
    }

    // ---- timers ----

    /// Restart the idle times when a turn, a task or a bracket was seen since the last look, also
    /// one that is over already, and the time of each open bracket that made progress.
    fn track(&mut self, now: f64) {
        let stream = &self.stream;
        let tasks_open = !stream.open_tasks().is_empty();
        let listed = stream.tasks().iter().filter(|task| task.listed).count();
        let marks = (stream.turns().len(), listed);
        if stream.turn_open() || tasks_open {
            self.idle_task_free = None;
        } else if self.marks_task_free != Some(marks) || self.idle_task_free.is_none() {
            self.idle_task_free = Some((now, self.world.host().wall()));
        }
        self.marks_task_free = Some(marks);

        let open: Vec<_> = stream
            .brackets()
            .iter()
            .filter(|b| b.state == OPEN)
            .collect();
        let marks = (marks, stream.brackets().len(), open.len());
        if stream.turn_open() || tasks_open || !open.is_empty() {
            self.idle_full = None;
        } else if self.marks_full != Some(marks) || self.idle_full.is_none() {
            self.idle_full = Some(now);
        }
        self.marks_full = Some(marks);

        let mut stall: Vec<Stall> = Vec::new();
        for bracket in open {
            let turns = &bracket.turns_opened;
            let last = turns.last().map(|&turn| &stream.turns()[turn]);
            let last_closed = last.is_some_and(|turn| turn.close_offset.is_some());
            let before = self.stall.iter().find(|s| {
                s.command_uuid == bracket.command_uuid
                    && (s.turns, s.last_closed) == (turns.len(), last_closed)
            });
            let new = Stall {
                command_uuid: bracket.command_uuid.clone(),
                turns: turns.len(),
                last_closed,
                since: before.map_or(now, |before| before.since),
            };
            match stall
                .iter_mut()
                .find(|s| s.command_uuid == new.command_uuid)
            {
                Some(same) => *same = new,
                None => stall.push(new),
            }
        }
        self.stall = stall;

        let wall = self.world.host().wall();
        for wakeup in stream.wakeups() {
            set_default(&mut self.first_seen_wall, &wakeup.tool_use_id, wall);
            if wakeup.state == FIRE_MATCHED {
                set_default(&mut self.matched_at, &wakeup.tool_use_id, now);
            }
        }
    }

    /// What is left of a matched wakeup's time to settle; `None` while the worker is not idle.
    fn settle_left(&self, tool_use_id: &str, now: f64) -> Option<f64> {
        let idle = self.idle_full?;
        let matched = time_of(&self.matched_at, tool_use_id).unwrap_or(now);
        let left = self.timing.wakeup_settle_seconds - (now - matched.max(idle));
        Some(if left > 0.0 { left } else { 0.0 })
    }

    fn settle(&mut self, now: f64) -> Result<(), Raised> {
        let matched = self.stream.wakeups().iter();
        let matched = matched.filter(|wakeup| wakeup.state == FIRE_MATCHED);
        let over = matched.filter(|w| self.settle_left(&w.tool_use_id, now) == Some(0.0));
        let over: Vec<Value> = over.map(|w| text(&w.tool_use_id)).collect();
        for wakeup in over {
            self.stream.settle_wakeups(std::slice::from_ref(&wakeup))?;
            self.settled.push(wakeup);
        }
        Ok(())
    }

    /// Whether the harness broke its contract: a wakeup did not come, or a bracket stays open.
    fn breached(&mut self, now: f64) -> Result<bool, Raised> {
        if let Some((_, idle)) = self.idle_task_free {
            for wakeup in self.stream.wakeups().iter().filter(|w| w.state == PENDING) {
                let due = match &wakeup.due {
                    Some(due) => due.clone(),
                    // Without a stated time, the latest one that the harness could have chosen.
                    None => {
                        let seen = time_of(&self.first_seen_wall, &wakeup.tool_use_id);
                        let seen = seen.unwrap_or_else(|| self.world.host().wall());
                        Num::from(seen + WAKEUP_MAX_DELAY_SECONDS as f64)
                    }
                };
                let idle = Num::from(idle);
                let from = if idle.compare(&due).is_some_and(|order| order.is_gt()) {
                    idle
                } else {
                    due
                };
                if self.world.host().wall() - from.to_f64()? >= self.timing.wakeup_grace_seconds {
                    self.wakeup_overdue_declared_at = Value::Str(self.world.host().utc_now());
                    return Ok(true);
                }
            }
        }
        if !self.stream.turn_open() && self.stream.open_tasks().is_empty() {
            let limit = self.timing.command_lifecycle_grace_seconds;
            if let Some(stall) = self.stall.iter().find(|s| now - s.since >= limit) {
                self.lifecycle_overdue_declared_at = Value::Str(self.world.host().utc_now());
                self.lifecycle_overdue_command_uuid = text(&stall.command_uuid);
                return Ok(true);
            }
        }
        Ok(false)
    }

    // ---- publishing ----

    pub fn facts(&self) -> SupervisorFacts {
        SupervisorFacts {
            timed_out: Value::Bool(self.timed_out),
            ending_offset: self.ending_offset.clone(),
            wakeup_overdue_declared_at: self.wakeup_overdue_declared_at.clone(),
            command_lifecycle_overdue_declared_at: self.lifecycle_overdue_declared_at.clone(),
            settled_wakeups: Value::List(self.settled.clone()),
            command_lifecycle_overdue_command_uuid: self.lifecycle_overdue_command_uuid.clone(),
        }
    }

    fn waiting_on(&self, now: f64) -> Result<Value, Raised> {
        let stream = &self.stream;
        let open = stream.open_tasks().into_iter().map(|id| {
            let task = stream.tasks().iter().find(|task| task.task_id == id);
            let description = task.map_or(Value::None, |task| task.description.clone());
            dict([("task_id", text(id)), ("description", description)])
        });
        let mut wakeups = Vec::new();
        for wakeup in stream.wakeups() {
            let id = ("tool_use_id", text(&wakeup.tool_use_id));
            let state = ("state", text(wakeup.state));
            if wakeup.state == PENDING {
                let due_at = iso(wakeup.due.as_ref())?;
                wakeups.push(dict([id, state, ("due_at", due_at)]));
            } else if wakeup.state == FIRE_MATCHED {
                let by = wakeup.matched_by.as_deref().map_or(Value::None, text);
                let left = self.settle_left(&wakeup.tool_use_id, now);
                let left = left.map_or(Value::None, Value::Float);
                let left = ("settle_seconds_left", left);
                wakeups.push(dict([id, state, ("command_uuid", by), left]));
            }
        }
        let brackets = stream.brackets().iter().filter(|b| b.state == OPEN);
        let brackets = brackets.map(|bracket| {
            let uuid = &bracket.command_uuid;
            let stall = self.stall.iter().find(|s| s.command_uuid == *uuid);
            let stalled = match stall {
                Some(stall) if !stream.turn_open() => round_ndigits(now - stall.since, 3),
                _ => 0.0,
            };
            dict([
                ("command_uuid", text(uuid)),
                ("turn_seen", Value::Bool(stall.is_some_and(|s| s.turns > 0))),
                ("stalled_seconds", Value::Float(stalled)),
            ])
        });
        Ok(dict([
            ("tasks", Value::List(open.collect())),
            ("wakeups", Value::List(wakeups)),
            ("command_lifecycles", Value::List(brackets.collect())),
        ]))
    }

    pub fn details(&self) -> Result<Value, Raised> {
        let now = self.world.host().monotonic();
        let ownership = &self.world.job().ownership;
        let owned = ownership.entries();
        let excluded = ownership.excluded_entries();
        let scan = if ownership.verifiable() {
            "verified"
        } else {
            "unverifiable"
        };
        let mut details = vec![
            ("turns", count(self.stream.turns().len())),
            ("waiting_on", self.waiting_on(now)?),
            (
                "owned_processes",
                Value::List(owned.iter().map(OwnedProcess::to_dict).collect()),
            ),
            ("owned_processes_seen_count", ownership.seen_count()),
            (
                "excluded_processes",
                Value::List(excluded.iter().map(ExcludedDaemon::to_dict).collect()),
            ),
            ("scan", text(scan)),
        ];
        if !is_none(&self.ending_offset) {
            details.push(("ending_offset", self.ending_offset.clone()));
            details.push(("supervisor_facts", self.facts().to_dict()?));
        }
        let details = details.into_iter();
        Ok(Value::Dict(
            details
                .map(|(name, value)| (name.to_owned(), value))
                .collect(),
        ))
    }

    fn publish(&mut self) -> Result<(), Stop<C::Error>> {
        let details = self.details()?;
        let signature = signature(self.state, &details)?;
        if self.published.as_ref() == Some(&signature) {
            return Ok(());
        }
        self.published = Some(signature);
        match self.caller.on_state_change(self.state, details) {
            Err(e) if !C::is_interrupt(&e) => {
                // As in Python, a failure to end them takes the place of the first error.
                self.end_everything()?;
                Err(Stop::Caller(e))
            }
            published => published.map_err(Stop::Caller),
        }
    }

    fn waiting_key(&self) -> WaitingKey {
        let stream = &self.stream;
        let brackets = stream.brackets().iter().filter(|b| b.state == OPEN);
        WaitingKey {
            tasks: stream.open_tasks().into_iter().map(str::to_owned).collect(),
            wakeups: stream
                .wakeups()
                .iter()
                .map(|w| (w.tool_use_id.clone(), w.state))
                .collect(),
            brackets: brackets
                .map(|b| (b.command_uuid.clone(), b.turns_opened.len()))
                .collect(),
        }
    }

    fn scan(&mut self) {
        self.world.job_mut().scan();
        self.next_scan = self.world.host().monotonic() + self.timing.ownership_scan_seconds;
    }

    fn scan_and_publish(&mut self) -> Result<(), Stop<C::Error>> {
        self.scan();
        self.waiting_key = Some(self.waiting_key());
        self.publish()
    }

    fn transition(&mut self, state: &'static str) -> Result<(), Stop<C::Error>> {
        if state == self.state {
            return Ok(());
        }
        self.state = state;
        self.scan_and_publish()
    }

    // ---- the end ----

    /// The offset is recorded first: a Controller that dies in between leaves a session whose
    /// release a later one repeats.
    fn end_session(&mut self) -> Result<(), Stop<C::Error>> {
        self.ending_offset = count(self.stream.offset());
        self.transition(ENDING)?;
        self.release_stdin()
    }

    /// Ask the anchor to let go of the worker's stdin, once it can take the request.
    pub fn release_stdin(&mut self) -> Result<(), Stop<C::Error>> {
        let deadline = self.world.host().monotonic() + self.timing.anchor_ready_seconds;
        while !self.world.anchor_ended()
            && !self.world.anchor_is_ready()
            && self.world.host().monotonic() < deadline
        {
            self.sleep(0.01)?;
        }
        if !self.world.anchor_ended() {
            self.world.ask_anchor()?;
        }
        Ok(())
    }

    fn end_anchor(&mut self) -> Result<(), Stop<C::Error>> {
        let caller = &mut *self.caller;
        let check = &mut || caller.check_interrupt().map_err(Stop::Caller);
        self.world.end_anchor(check)
    }

    /// End the worker's group, every owned process outside it and the anchor, and reap them. `false`
    /// when a process may be left that cannot be signalled from here; then the anchor stays, too.
    fn end_everything(&mut self) -> Result<bool, Stop<C::Error>> {
        if self.role != Role::Launched {
            return Ok(true);
        }
        if self.world.worker_ended() {
            self.world.end_drained_group()?;
        } else {
            self.world.end_worker()?;
        }
        self.end_the_rest()
    }

    /// [`Supervision::end_everything`] once the worker's group was ended.
    fn end_the_rest(&mut self) -> Result<bool, Stop<C::Error>> {
        let all_ended = self.world.end_outside_group()?;
        if all_ended {
            self.end_anchor()?;
        }
        self.world.reap_killed();
        Ok(all_ended)
    }

    /// The caller's time is over, `drained` seconds after the worker's end.
    fn interrupt(&mut self, drained: f64) -> Result<Option<Supervised>, Stop<C::Error>> {
        self.timed_out = true;
        self.world.job_mut().scan();
        if !self.end_everything()? {
            // What is left keeps the job, as after a drain that took too long.
            self.state = DRAINING;
            return self.detach(Num::from(drained as i64));
        }
        self.world.collect(true);
        self.finish()
    }

    fn drain(&mut self) -> Result<Option<Supervised>, Stop<C::Error>> {
        // Daemons count here: a recognised one leaves the worker's group by itself.
        let (mut empty, members) = self.world.group_members()?;
        if !empty && self.role == Role::Launched {
            let pid = self.world.worker_pid();
            if let Err(e) = self.caller.on_group_drain(pid, &members) {
                self.world.end_drained_group()?;
                self.world.job_mut().scan();
                self.end_the_rest()?;
                return Err(Stop::Caller(e));
            }
        }
        self.scan();
        if empty && self.nothing_owned() {
            return self.finish();
        }
        self.state = DRAINING;
        self.publish()?;
        let started = self.world.host().monotonic();
        loop {
            let drained = self.world.host().monotonic() - started;
            if self.expired() {
                return self.interrupt(drained);
            }
            let limit = &self.timing.drain_detach_seconds;
            if Num::from(drained)
                .compare(limit)
                .is_some_and(|order| order.is_ge())
            {
                return self.detach(limit.clone());
            }
            self.sleep(self.until_deadline(self.timing.drain_poll_seconds))?;
            self.world.collect(false);
            empty = self.world.group_members()?.0;
            if empty || self.world.host().monotonic() >= self.next_scan {
                self.scan_and_publish()?;
            }
            if empty && self.nothing_owned() {
                return self.finish();
            }
        }
    }

    fn nothing_owned(&self) -> bool {
        let ownership = &self.world.job().ownership;
        ownership.outside_group().is_empty() && ownership.verifiable()
    }

    /// Stop to wait and end nothing: the anchor keeps the lifecycle lock.
    fn detach(&mut self, drain_detach_seconds: Num) -> Result<Option<Supervised>, Stop<C::Error>> {
        self.world.collect(true);
        self.world.job_mut().scan();
        Ok(Some(Supervised::Detached(Box::new(DrainDetached {
            drain_detached_at: self.world.host().utc_now(),
            remaining: self.world.job().ownership.entries(),
            returncode: self.world.returncode(),
            worker_state: self.details()?,
            supervisor_facts: self.facts().to_dict()?,
            drain_detach_seconds,
        }))))
    }

    fn finish(&mut self) -> Result<Option<Supervised>, Stop<C::Error>> {
        self.end_anchor()?;
        if self.role == (Role::Reattached { classify: false }) {
            return Ok(None);
        }
        self.world.collect(true);
        self.state = ENDED;
        self.publish()?;
        let stdout = self.world.job().read_stdout()?;
        let returncode = self.world.returncode();
        let status = returncode.map_or(Value::None, |status| Value::int(status.into()));
        let (outcome, terminal, diagnosis) =
            classify(&stdout, &text(STREAMING), Some(&self.facts()), &status)?;
        let ownership = &self.world.job().ownership;
        let sample = ownership.sample().iter().map(OwnedProcess::to_dict);
        Ok(Some(Supervised::Ended(Box::new(WorkerResult {
            outcome,
            returncode,
            fields: extract_fields(terminal.as_ref()),
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: self.world.job().read_stderr()?,
            raw_json: terminal,
            stream_diagnosis: Some(diagnosis),
            owned_processes_seen: Some(dict([
                ("count", ownership.seen_count()),
                ("sample", Value::List(sample.collect())),
            ])),
        }))))
    }
}

/// What of the details counts as a change: no time, no count, no description.
fn signature(state: &str, details: &Value) -> Result<String, Raised> {
    let get = |value: &Value, name: &str| value.get(name).cloned().unwrap_or(Value::None);
    let rows = |value: &Value, list: &str, names: &[&str]| {
        let Some(Value::List(items)) = value.get(list) else {
            return Value::None;
        };
        let row = |item| Value::List(names.iter().map(|name| get(item, name)).collect());
        Value::List(items.iter().map(row).collect())
    };
    let waiting_on = get(details, "waiting_on");
    let owned = ["pid", "start_ticks", "source", "cmdline"];
    let parts = vec![
        text(state),
        rows(details, "owned_processes", &owned),
        rows(details, "excluded_processes", &["pid"]),
        get(details, "scan"),
        rows(&waiting_on, "tasks", &["task_id"]),
        rows(&waiting_on, "wakeups", &["tool_use_id", "state"]),
        rows(
            &waiting_on,
            "command_lifecycles",
            &["command_uuid", "turn_seen"],
        ),
        get(details, "supervisor_facts"),
    ];
    Ok(dumps(&Value::List(parts))?)
}
