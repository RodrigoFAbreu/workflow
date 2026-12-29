use std::{
    collections::{HashMap, HashSet},
    io,
    path::Path,
    sync::atomic::Ordering,
    time::Duration,
};

use workflow_core::pyfmt::{
    conv::{refuse_nul_path, PyInt},
    os::{oserror, py_join},
    py_strip,
};

use crate::{
    job::{self, JobError, Result},
    runtime::plain_name,
    value::{dict_from_pairs, Value},
    worker,
};

use super::{
    as_str, get, is_terminal, items, job_activity, join_text, minutes, normalise, notice, read_job,
    render_json, render_text, FdSink, Follow, Tail, Tools,
};

/// How often a follower looks at its files.
pub(super) const POLL: Duration = Duration::from_millis(200);
const DRAIN_POLL: Duration = Duration::from_millis(50);
/// How long a job must be silent before a line says what its worker does, and before the next one.
/// The default of the setting `follow.heartbeat_seconds`.
pub const HEARTBEAT_SECONDS: f64 = 30.0;
/// How many old events are shown first. The default of the setting `follow.replay_events`.
pub const REPLAY_EVENTS: usize = 20;
/// How long the last event is waited for once the record says that all is over. The record is
/// written before its event, and the event may never come.
pub const FINAL_EVENT_GRACE_SECONDS: f64 = 2.0;

/// Where a follower writes its lines.
pub trait LineSink {
    /// Writes one text and a line end. An error ends the follow.
    fn write_line(&mut self, text: &str) -> io::Result<()>;

    /// Whether the sink takes no more lines, which ends the follow too.
    fn is_disabled(&self) -> bool {
        false
    }
}

impl LineSink for FdSink {
    fn write_line(&mut self, text: &str) -> io::Result<()> {
        FdSink::write_line(self, text)
    }

    fn is_disabled(&self) -> bool {
        FdSink::is_disabled(self)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Source {
    Run,
    Job,
    Worker,
    Stderr,
}

impl Source {
    fn name(self) -> &'static str {
        match self {
            Source::Run => "run",
            Source::Job => "job",
            Source::Worker => "worker",
            Source::Stderr => "stderr",
        }
    }
}

struct Log {
    source: Source,
    job_id: Option<String>,
    /// The error of Python's `open` for a name that no file can have.
    refused: Option<workflow_core::errors::WorkflowError>,
    tail: Tail,
}

impl Log {
    fn new(source: Source, job_id: Option<&str>, folder: &Path, name: &str) -> Self {
        let path = py_join(folder, Path::new(name));
        Self {
            source,
            job_id: job_id.map(str::to_owned),
            refused: refuse_nul_path(&path, None).err(),
            tail: Tail::new(path),
        }
    }
}

/// The logs of a run and its jobs, read together, and the lines about them.
pub(super) struct Follower<'a> {
    pub(super) follow: &'a Follow<'a>,
    sink: &'a mut dyn LineSink,
    logs: Vec<Log>,
    tools: Tools,
    warned: HashSet<&'static str>,
    last_event: f64,
    last_heartbeat: f64,
    last_seq: HashMap<String, PyInt>,
    pub(super) run_ended: bool,
    pub(super) run_interrupted: bool,
}

impl<'a> Follower<'a> {
    pub(super) fn new(follow: &'a Follow<'a>, sink: &'a mut dyn LineSink) -> Self {
        Self {
            follow,
            sink,
            logs: Vec::new(),
            tools: Tools::new(),
            warned: HashSet::new(),
            last_event: follow.timing.monotonic(),
            last_heartbeat: 0.0,
            last_seq: HashMap::new(),
            run_ended: false,
            run_interrupted: false,
        }
    }

    fn folder(&self, kind: &str, id: &str) -> std::path::PathBuf {
        py_join(
            &py_join(self.follow.runtime_root, Path::new(kind)),
            Path::new(id),
        )
    }

    /// Follows a run, unless its ID is a path.
    pub(super) fn add_run(&mut self, run_id: &str) {
        if !plain_name(run_id) {
            return;
        }
        let folder = self.folder("runs", run_id);
        self.logs
            .push(Log::new(Source::Run, None, &folder, "events.jsonl"));
    }

    /// Follows a job too, unless it is followed already or its ID is a path.
    pub(super) fn add_job(&mut self, job_id: &str) {
        if !plain_name(job_id) {
            return;
        }
        if self
            .logs
            .iter()
            .any(|log| log.job_id.as_deref() == Some(job_id))
        {
            return;
        }
        let folder = self.folder("jobs", job_id);
        for (source, name) in [
            (Source::Job, "events.jsonl"),
            (Source::Worker, "worker.stdout"),
            (Source::Stderr, "worker.stderr"),
        ] {
            self.logs
                .push(Log::new(source, Some(job_id), &folder, name));
        }
    }

    /// Follows every job that the record of the run names.
    pub(super) fn add_jobs(&mut self, run: &Value) -> Result<()> {
        for job_id in items(get(run, "job_ids"))? {
            if let Value::Str(job_id) = job_id.as_ref() {
                self.add_job(job_id);
            }
        }
        Ok(())
    }

    pub(super) fn stopped(&self) -> bool {
        let stop = self.follow.stop;
        stop.is_some_and(|stop| stop.load(Ordering::Acquire)) || self.sink.is_disabled()
    }

    /// Whether an event of the job with this number, or a later one, was read.
    pub(super) fn has_seen(&self, job_id: &str, seq: &PyInt) -> bool {
        self.last_seq.get(job_id).unwrap_or(&PyInt::from_u64(0)) >= seq
    }

    /// What was added to one log. A new job in a log of the run is followed from now on.
    fn read(&mut self, index: usize, last: bool) -> Result<Vec<Value>> {
        let log = &mut self.logs[index];
        if let Some(error) = &log.refused {
            return Err(error.clone().into());
        }
        let mut lines = log.tail.read_lines();
        if last {
            lines.extend(log.tail.flush());
        }
        let (source, job_id) = (log.source, log.job_id.clone());
        let mut events = Vec::new();
        for line in lines.iter().filter(|line| !py_strip(line).is_empty()) {
            for mut event in normalise(source.name(), line, &mut self.tools) {
                if let (Some(job_id), Value::Dict(fields)) = (&job_id, &mut event) {
                    if !fields.iter().any(|(key, _)| key == "job_id") {
                        fields.push(("job_id".to_owned(), Value::Str(job_id.clone())));
                    }
                }
                events.push(self.enrich(event));
            }
        }
        Ok(events)
    }

    /// Notes what an event tells the follower, and adds what the job's record knows about it.
    fn enrich(&mut self, event: Value) -> Value {
        let name = as_str(get(&event, "event"));
        let job_id = as_str(get(&event, "job_id"));
        match as_str(get(&event, "kind")) {
            Some("run_event") => {
                self.run_ended |= name == Some("run_ended");
                self.run_interrupted |= name == Some("run_interrupted");
                if let (Some("job_started"), Some(job_id)) = (name, job_id) {
                    self.add_job(job_id);
                }
                return event;
            }
            Some("job_event") => {}
            _ => return event,
        }
        let Some(job_id) = job_id else {
            return event;
        };
        if let Some(seq) = whole(get(&event, "seq")) {
            if !self.has_seen(job_id, &seq) {
                self.last_seq.insert(job_id.to_owned(), seq);
            }
        }
        let detached = match name {
            Some("worker_drain_detached") => true,
            Some("launched" | "finished" | "failed" | "incomplete") => false,
            _ => return event,
        };
        let Some(record) = read_job(self.follow.runtime_root, job_id) else {
            return event;
        };
        let field = |name: &str, value: &Value| (name.to_owned(), value.clone());
        let mut fields = if detached {
            vec![field("target_repo", get(&record, "target_repo"))]
        } else {
            let route = get(&record, "worker_route");
            let action = get(&record, "selected_action");
            vec![
                field("command", get(action, "command")),
                field("role", get(route, "role")),
                field("model", get(route, "model")),
                field("effort", get(route, "effort")),
                field("observed_phase", get(&record, "observed_phase_before")),
            ]
        };
        if let Value::Dict(own) = event {
            fields.extend(own);
        }
        dict_from_pairs(fields)
    }

    /// What was added to the logs of one job, or of every job.
    fn read_jobs(&mut self, job_id: Option<&Value>, last: bool) -> Result<Vec<Value>> {
        let mut events = Vec::new();
        for index in 0..self.logs.len() {
            let log = &self.logs[index];
            let wanted = match (job_id, &log.job_id) {
                (_, None) => false,
                (None, Some(_)) => true,
                (Some(wanted), Some(job_id)) => as_str(wanted) == Some(job_id),
            };
            if wanted {
                events.extend(self.read(index, last)?);
            }
        }
        Ok(events)
    }

    /// Every whole line since the last look. Before an event that ends a job, or the run, comes
    /// what the logs of the job, or of every job, hold by then, so that old logs read in order.
    /// `last` also takes what stands after the last line end.
    pub(super) fn poll(&mut self, last: bool) -> Result<Vec<Value>> {
        let mut events = Vec::new();
        for index in 0..self.logs.len() {
            if self.logs[index].source != Source::Run {
                continue;
            }
            for event in self.read(index, last)? {
                match as_str(get(&event, "event")) {
                    Some("job_ended") => {
                        let job_id = Some(get(&event, "job_id"));
                        let job_id = job_id.filter(|job_id| !matches!(job_id, Value::None));
                        events.extend(self.read_jobs(job_id, last)?);
                    }
                    Some("run_ended" | "run_interrupted") => {
                        events.extend(self.read_jobs(None, last)?);
                    }
                    _ => {}
                }
                events.push(event);
            }
        }
        events.extend(self.read_jobs(None, last)?);
        Ok(events)
    }

    fn write(&mut self, event: &Value) -> Result<()> {
        // A long replay must not keep a Ctrl-C waiting.
        self.follow.interrupts.check()?;
        let line = match self.follow.json_output {
            true => render_json(event)?,
            false => render_text(event, &self.follow.timing.clock())?,
        };
        self.sink
            .write_line(&line)
            .map_err(|error| JobError::Raised(oserror(&error, None, None)))
    }

    pub(super) fn emit(&mut self, events: &[Value]) -> Result<()> {
        for event in events {
            self.write(event)?;
        }
        if !events.is_empty() {
            self.last_event = self.follow.timing.monotonic();
        }
        Ok(())
    }

    /// Shows what was written before the follow began: all of it, or only the newest events.
    pub(super) fn replay(&mut self) -> Result<()> {
        let events = self.poll(false)?;
        let hidden = match self.follow.from_start {
            true => 0,
            false => events.len().saturating_sub(self.follow.replay_events),
        };
        self.emit(&events[hidden..])
    }

    /// A line of the follower itself. It is no event, so it does not put off the heartbeat.
    pub(super) fn say(&mut self, message: &str) -> Result<()> {
        self.write(&notice(message))
    }

    pub(super) fn warn_once(&mut self, key: &'static str, message: &str) -> Result<()> {
        match self.warned.insert(key) {
            true => self.say(message),
            false => Ok(()),
        }
    }

    /// Says what the worker of an open job does, when nothing new came for long enough.
    pub(super) fn heartbeat(&mut self, record: Option<&Value>) -> Result<()> {
        let Some(record) = record else {
            return Ok(());
        };
        let tracked = record.get("worker_state").is_some() && !is_terminal(record)?;
        if !tracked && as_str(get(record, "status")) != Some(job::STATUS_LAUNCHED) {
            return Ok(());
        }
        let now = self.follow.timing.monotonic();
        let silence = self.follow.heartbeat_seconds;
        if now - self.last_event < silence || now - self.last_heartbeat < silence {
            return Ok(());
        }
        self.last_heartbeat = now;
        let since_event = now - self.last_event;
        let clock = self.follow.timing.clock();
        if tracked {
            let (root, processes) = (self.follow.runtime_root, self.follow.processes);
            let activity = job_activity(record, root, Some(since_event), processes, &clock)?;
            return activity.map_or(Ok(()), |activity| self.say(&activity.text));
        }
        let elapsed = |at| minutes(clock.since(at).unwrap_or(0.0));
        let drain = get(record, "worker_group_drain");
        let text = if matches!(drain, Value::Dict(_)) {
            let pids = join_text(&items(get(drain, "remaining_pids"))?)?;
            format!(
                "worker exited; waiting on process group: {} process(es) at drain start ({}), \
                 elapsed {}",
                pids.len(),
                pids.join(" "),
                elapsed(get(drain, "direct_child_exited_at"))?
            )
        } else {
            format!(
                "worker running: pid {}, elapsed {}, last event {}s ago",
                get(get(record, "worker_process"), "pid").py_str()?,
                elapsed(get(record, "created_at"))?,
                since_event as i64
            )
        };
        self.say(&text)
    }

    /// Reads on for a short time until `seen` holds, that is until the last event was read, and
    /// then what is left.
    pub(super) fn drain(&mut self, seen: impl Fn(&Self) -> bool) -> Result<()> {
        let deadline = self.follow.timing.monotonic() + FINAL_EVENT_GRACE_SECONDS;
        self.show_new(false)?;
        while !seen(self) && self.follow.timing.monotonic() < deadline && !self.sink.is_disabled() {
            self.pause(DRAIN_POLL)?;
            self.show_new(false)?;
        }
        self.show_new(true)
    }

    pub(super) fn show_new(&mut self, last: bool) -> Result<()> {
        let events = self.poll(last)?;
        self.emit(&events)
    }

    pub(super) fn pause(&self, time: Duration) -> Result<()> {
        Ok(self.follow.timing.pause(time, self.follow.interrupts)?)
    }
}

/// An `int` of Python, which a `bool` is too.
pub(super) fn whole(value: &Value) -> Option<PyInt> {
    match value {
        Value::Bool(flag) => Some(PyInt::from_u64((*flag).into())),
        value => worker::int_of(value),
    }
}
