use std::{
    path::Path,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

use workflow_platform::process::{Interrupted, Interrupts};

use crate::{
    job::{self, Processes, Result},
    value::Value,
    worker,
};

use super::{
    as_str, controller_liveness, controller_owns_job, get, is_terminal, job_activity, job_live,
    read_job, read_run, worker_liveness, Clock, LineSink, ACTIVITY_PENDING, ACTIVITY_UNSUPERVISED,
};

use super::follower::{whole, Follower, POLL};

/// The clocks and the pauses of a follower.
pub trait Timing {
    /// Seconds on a clock that is never set back.
    fn monotonic(&self) -> f64;

    /// The clock for recorded times.
    fn clock(&self) -> Clock;

    /// Waits, or ends early with a Ctrl-C.
    fn pause(
        &self,
        time: Duration,
        interrupts: &Interrupts,
    ) -> std::result::Result<(), Interrupted>;
}

/// The real time.
pub struct SystemTiming {
    started: Instant,
}

impl SystemTiming {
    #[allow(clippy::new_without_default)] // it notes the time
    pub fn new() -> Self {
        Self {
            started: Instant::now(),
        }
    }
}

impl Timing for SystemTiming {
    fn monotonic(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    fn clock(&self) -> Clock {
        Clock::system()
    }

    fn pause(
        &self,
        time: Duration,
        interrupts: &Interrupts,
    ) -> std::result::Result<(), Interrupted> {
        interrupts.sleep(time)
    }
}

/// How a run or a job is followed. The display of `step --follow` and `run --follow` has a thread of
/// its own, and `follow` is a command.
///
/// Following only reads: it writes no file, takes no lock and sends no signal, so the followed
/// Controller does not notice it. An error is what Python raises: `BrokenPipeError` when the reader
/// of the sink is gone, and [`job::JobError::Interrupted`] for a Ctrl-C, which ends only the display.
pub struct Follow<'a> {
    pub runtime_root: &'a Path,
    pub processes: &'a Processes<'a>,
    pub timing: &'a dyn Timing,
    /// A thread beside the main one has [`Interrupts::never`].
    pub interrupts: &'a Interrupts,
    /// Set by another thread, it ends the follow after a last look at the logs.
    pub stop: Option<&'a AtomicBool>,
    /// Shows everything that was written so far, not only the last `replay_events`.
    pub from_start: bool,
    /// One JSON object in each line, for programs.
    pub json_output: bool,
    /// How long nothing new must come before a line says what the worker does.
    pub heartbeat_seconds: f64,
    pub replay_events: usize,
}

impl Follow<'_> {
    /// Follows a run: its events, and the events and streams of each of its jobs.
    ///
    /// It ends when the record says that the run has ended, or when its Controller is gone. The
    /// worker of an interrupted run may go on; then its job is followed.
    pub fn run(&self, run_id: &str, sink: &mut dyn LineSink) -> Result<()> {
        let follower = &mut Follower::new(self, sink);
        follower.add_run(run_id);
        let mut record = self.read_run(run_id).unwrap_or(Value::Dict(Vec::new()));
        follower.add_jobs(&record)?;
        follower.replay()?;
        loop {
            // A record that cannot be read now is the last one that could.
            record = self.read_run(run_id).unwrap_or(record);
            follower.add_jobs(&record)?;
            if follower.stopped() {
                return follower.drain(|_| true);
            }
            follower.show_new(false)?;
            let current = as_str(get(&record, "current_job_id"));
            let read_current = || current.and_then(|id| read_job(self.runtime_root, id));
            match as_str(get(&record, "state")) {
                Some(job::RUN_STATE_ENDED) => return follower.drain(|seen| seen.run_ended),
                Some(job::RUN_STATE_INTERRUPTED) => {
                    follower.drain(|seen| seen.run_interrupted)?;
                    if let (Some(job_id), Some(job)) = (current, read_current()) {
                        let clock = self.timing.clock();
                        if job_live(&job, self.runtime_root, self.processes, &clock)? {
                            follower.say(&format!(
                                "run {run_id} was interrupted; worker for job {job_id} is still \
                                 running; following the job"
                            ))?;
                            return follow_job(follower, job_id);
                        }
                    }
                    return follower.say(&format!("run {run_id} was interrupted"));
                }
                _ => {}
            }
            match controller_liveness(get(&record, "controller_process"), self.processes) {
                worker::INACTIVE => {
                    follower.drain(|_| true)?;
                    return follower.say("controller process is gone; run record was not closed");
                }
                worker::UNVERIFIABLE => follower.warn_once(
                    "controller",
                    &format!(
                        "the Controller of run {run_id} cannot be verified from here; following \
                         until its run record ends"
                    ),
                )?,
                _ => {}
            }
            follower.heartbeat(read_current().as_ref())?;
            follower.pause(POLL)?;
        }
    }

    /// Follows a job: its events and the streams of its worker.
    ///
    /// It ends when the record says that the job has ended, or when only `resume` can go on with it.
    pub fn job(&self, job_id: &str, sink: &mut dyn LineSink) -> Result<()> {
        let follower = &mut Follower::new(self, sink);
        follower.add_job(job_id);
        follower.replay()?;
        follow_job(follower, job_id)
    }

    /// The record, unless it is empty: such a one counts as unreadable.
    fn read_run(&self, run_id: &str) -> Option<Value> {
        read_run(self.runtime_root, run_id).filter(Value::truthy)
    }
}

fn follow_job(follower: &mut Follower, job_id: &str) -> Result<()> {
    let Follow {
        runtime_root,
        processes,
        ..
    } = *follower.follow;
    follower.add_job(job_id);
    let mut record = Value::Dict(Vec::new());
    loop {
        record = read_job(runtime_root, job_id)
            .filter(Value::truthy)
            .unwrap_or(record);
        if follower.stopped() {
            return follower.drain(|_| true);
        }
        follower.show_new(false)?;
        if is_terminal(&record)? {
            let last = whole(get(&record, "event_seq"));
            return follower
                .drain(|seen| last.as_ref().is_none_or(|last| seen.has_seen(job_id, last)));
        }
        // Asked twice, as in Python: the run can end in between.
        let is_owned = || controller_owns_job(runtime_root, &record, processes);
        if record.get("worker_state").is_some() && !is_owned() {
            if follow_tracked(follower, job_id, &record)? {
                return Ok(());
            }
        } else if !is_owned() {
            let ended = match worker_liveness(&record, processes)? {
                None => {
                    format!("no worker is recorded for job {job_id}; job {job_id} awaits resume")
                }
                Some(worker::INACTIVE) => format!("worker exited; job {job_id} awaits resume"),
                Some(verdict) => {
                    if verdict == worker::UNVERIFIABLE {
                        follower.warn_once(
                            "worker",
                            &format!(
                                "the worker of job {job_id} cannot be verified from here; \
                                 following until its job record ends"
                            ),
                        )?;
                    }
                    String::new()
                }
            };
            if !ended.is_empty() {
                follower.drain(|_| true)?;
                return follower.say(&ended);
            }
        }
        follower.heartbeat(Some(&record))?;
        follower.pause(POLL)?;
    }
}

/// The rule for a job with a `worker_state` that no running Controller owns, and whether the follow
/// has ended. The end of the worker is no end here: work that it left is followed too, and `resume`
/// can take the job up again.
fn follow_tracked(follower: &mut Follower, job_id: &str, record: &Value) -> Result<bool> {
    let follow = follower.follow;
    let clock = follow.timing.clock();
    let activity = job_activity(record, follow.runtime_root, None, follow.processes, &clock)?;
    let Some(activity) = activity else {
        return Ok(false);
    };
    let supervisor = activity.supervisor.as_ref().map(|(state, _)| *state);
    if activity.label == ACTIVITY_PENDING {
        follower.drain(|_| true)?;
        follower.say(&format!("job {job_id}: {}", activity.text))?;
        return Ok(true);
    }
    if activity.label == ACTIVITY_UNSUPERVISED {
        let resume = &activity.resume_command;
        let message =
            format!("no Controller is attached to job {job_id} -- {resume} re-attaches; following");
        follower.warn_once("supervisor", &message)?;
    } else if supervisor == Some(job::SUPERVISOR_UNKNOWN) {
        let message = format!(
            "whether a Controller is attached to job {job_id} cannot be read from /proc/locks; \
             following until its job record ends"
        );
        follower.warn_once("supervisor", &message)?;
    }
    Ok(false)
}
