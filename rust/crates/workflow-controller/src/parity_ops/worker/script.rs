//! The supervision under a script. The Python side is
//! `rust/parity/components/controller/adapters/worker_script.py`; its docstring says what a
//! script holds. No signal is sent and no process is reaped.

use std::cell::{Cell, RefCell};
use std::io::{self, Write};
use std::rc::Rc;
use std::sync::Arc;

use workflow_core::clock::format_utc_stamp;
use workflow_core::sys_access::Signal;

use super::children::{noting, pid};
use super::*;
use crate::job::{self, JobError, Recorder};
use crate::pynum::Num;
use crate::worker::{
    catches_sigusr1, replay_stream, Caller, Check, DrainDetached, Host, Job, OwnedProcess,
    Ownership, ProcessContext, Reaper, Reattach, Role, Stop, Supervised, Supervision, Timing,
    WorkerProcess, WorkerResult, World,
};

pub(super) const CALLS: &[(&str, Call)] = &[
    ("supervise", supervise),
    ("reattach", reattach),
    ("scan_recorded", |a| {
        let mut tree = Tree::new()?;
        tree.add(arg(a, 0)?)?;
        let (reaper, _) = noting(&tree);
        let of = (tag(arg(a, 1)?)?, arg(a, 2)?, arg(a, 3)?, list(arg(a, 4)?)?);
        Ok(
            worker::scan_recorded_in(of, &reaper, &boot_of_the_scenes()).map(
                |(entries, verifiable)| {
                    let entries = entries.iter().map(OwnedProcess::to_dict).collect();
                    Value::List(vec![Value::List(entries), Value::Bool(verifiable)])
                },
            ),
        )
    }),
    ("replay", |a| {
        Ok(replay(&bytes(arg_text(a, 0)?)?, list(arg(a, 1)?)?))
    }),
    ("supervision_constants", |_| Ok(Ok(constants()))),
];

/// What the recorded processes of the scenes name.
fn boot_of_the_scenes() -> ProcessContext {
    ProcessContext {
        boot_id: Some("b".to_owned()),
        pid_namespace: Some("n".to_owned()),
        hostname: Some("h".to_owned()),
        machine_id: None,
    }
}

const START: f64 = 1000.0;
const WALL: f64 = 1_800_000_000.25;
const ENDLESS: usize = 40_000;

fn dict<const N: usize>(items: [(&str, Value); N]) -> Value {
    Value::Dict(items.map(|(name, value)| (name.to_owned(), value)).into())
}

fn count(n: usize) -> Value {
    Value::Int(n.to_string())
}

fn seconds(value: &Value) -> f64 {
    let number = Num::from_value(value).expect("a number of seconds");
    number.to_f64().expect("a small number")
}

fn tag(value: &Value) -> Result<Option<&str>, BadRequest> {
    match value {
        Value::None => Ok(None),
        tag => text(tag).map(Some),
    }
}

struct Event {
    at: f64,
    kind: String,
    data: Value,
}

struct State {
    settings: Value,
    tree: Tree,
    now: f64,
    jumped: f64,
    waits: usize,
    total: usize,
    queue: Vec<Event>,
    log: Vec<Value>,
    /// `(callback, calls left, the kind of its failure)`.
    failures: Vec<(String, usize, String)>,
    status: Option<i32>,
    anchor_ended: bool,
}

/// The script. A case that is no script panics: that fails the case.
#[derive(Clone)]
struct Script {
    state: Rc<RefCell<State>>,
    interrupted: Rc<Cell<bool>>,
}

impl Script {
    fn new(settings: &Value) -> Result<(Script, Arc<Reaper>), BadRequest> {
        let mut tree = Tree::new()?;
        for name in ["stdout", "stderr"] {
            let start = settings.get(name).map_or(Ok(""), text)?;
            fs::write(tree.root.join(name), start).map_err(failed)?;
        }
        if let Some(entries) = settings.get("tree") {
            tree.add(entries)?;
        }
        let mut failures = Vec::new();
        for failure in settings.get("fail").map_or(Ok(&[][..]), list)? {
            let [name, calls, kind] = list(failure)? else {
                return Err(BadRequest("expected [name, call, kind]".to_owned()));
            };
            let calls = usize::try_from(pid(calls)?).map_err(failed)?;
            failures.push((text(name)?.to_owned(), calls, text(kind)?.to_owned()));
        }
        let (reaper, _) = noting(&tree);
        let state = State {
            settings: settings.clone(),
            tree,
            now: START,
            jumped: 0.0,
            waits: 0,
            total: 0,
            queue: Vec::new(),
            log: Vec::new(),
            failures,
            status: None,
            anchor_ended: false,
        };
        let script = Script {
            state: Rc::new(RefCell::new(state)),
            interrupted: Rc::default(),
        };
        script.plan(settings.get("events"));
        Ok((script, reaper))
    }

    fn root(&self) -> PathBuf {
        self.state.borrow().tree.root.clone()
    }

    fn plan(&self, events: Option<&Value>) {
        let mut state = self.state.borrow_mut();
        for event in events.map_or(&[][..], |events| list(events).expect("events")) {
            let [after, kind, data] = list(event).expect("an event") else {
                panic!("expected [seconds, kind, data]");
            };
            let at = state.now + seconds(after);
            state.queue.push(Event {
                at,
                kind: text(kind).expect("a kind").to_owned(),
                data: data.clone(),
            });
        }
        state.queue.sort_by(|a, b| a.at.total_cmp(&b.at));
    }

    /// Whether a Ctrl-C ended it early.
    fn advance(&self, to: f64, stop: impl Fn(&State) -> bool) -> bool {
        let mut state = self.state.borrow_mut();
        while state.queue.first().is_some_and(|event| event.at <= to) {
            let event = state.queue.remove(0);
            state.now = state.now.max(event.at);
            if event.kind == "interrupt" {
                self.interrupted.set(true);
                return true;
            }
            state.apply(&event);
            if stop(&state) {
                return false;
            }
        }
        state.now = state.now.max(to);
        false
    }

    fn wait(&self) {
        let mut state = self.state.borrow_mut();
        state.waits += 1;
        state.total += 1;
        assert!(state.total <= ENDLESS, "an endless script");
    }

    fn note(&self, what: Vec<Value>) {
        let mut state = self.state.borrow_mut();
        if state.waits > 0 {
            let waits = vec![string("waits"), count(state.waits), Value::Float(state.now)];
            state.log.push(Value::List(waits));
            state.waits = 0;
        }
        state.log.push(Value::List(what));
    }

    fn effect(&self, name: &str, what: Vec<Value>) {
        self.note([vec![string(name)], what].concat());
        let on = self.state.borrow().settings.get("on").cloned();
        self.plan(on.as_ref().and_then(|on| on.get(name)));
        let now = self.monotonic();
        self.advance(now, |_| false);
    }

    fn called(&self, name: &str, what: Vec<Value>) -> Result<(), Failure> {
        self.note([vec![string(name)], what].concat());
        let mut state = self.state.borrow_mut();
        for (_, calls, kind) in state.failures.iter_mut().filter(|(on, ..)| on == name) {
            *calls = calls.wrapping_sub(1);
            if *calls == 0 {
                return Err(if kind == "interrupt" {
                    Failure::Interrupt
                } else {
                    let e = WorkflowError::builtin("RuntimeError", "scripted");
                    Failure::Raised(e.into())
                });
            }
        }
        Ok(())
    }

    fn end(self, end: Result<Value, Failure>) -> Value {
        let root = self.root();
        let end = end.unwrap_or_else(|failure| match failure {
            Failure::Interrupt => dict([("exception", string("KeyboardInterrupt"))]),
            Failure::Raised(Raised::Exception(e)) => raised(shown(e, &root)),
            Failure::Raised(e) => match raised(e) {
                // As Python's side does: the class and the words.
                Value::Dict(mut told) => {
                    told.retain(|(name, _)| name != "evidence");
                    Value::Dict(told)
                }
                told => told,
            },
        });
        if self.state.borrow().waits > 0 {
            self.note(vec![string("end")]);
        }
        let log = std::mem::take(&mut self.state.borrow_mut().log);
        dict([("log", Value::List(log)), ("end", end)])
    }
}

impl State {
    fn append(&self, name: &str, data: &[u8]) {
        let file = fs::OpenOptions::new()
            .append(true)
            .open(self.tree.root.join(name));
        file.unwrap().write_all(data).unwrap();
    }

    fn apply(&mut self, event: &Event) {
        let data = &event.data;
        let words = || text(data).expect("a text");
        match &*event.kind {
            "write" => self.append("stdout", words().as_bytes()),
            "hex" => self.append("stdout", &bytes(words()).expect("bytes")),
            "stderr" => self.append("stderr", words().as_bytes()),
            "truncate" => {
                let file = File::options()
                    .write(true)
                    .open(self.tree.root.join("stdout"));
                file.unwrap().set_len(seconds(data) as u64).unwrap();
            }
            "tree" => self.tree.add(data).expect("entries of the tree"),
            "exit" => self.status = self.status.or(Some(pid(data).expect("a status"))),
            "anchor_exit" => self.anchor_ended = true,
            "wall" => self.jumped += seconds(data),
            other => panic!("unknown event {other}"),
        }
    }
}

impl Host for Script {
    fn monotonic(&self) -> f64 {
        self.state.borrow().now
    }

    fn wall(&self) -> f64 {
        let state = self.state.borrow();
        WALL + state.jumped + (state.now - START)
    }

    fn utc_now(&self) -> String {
        format_utc_stamp(self.wall() as i64)
    }

    fn sleep<E>(&self, seconds: f64, check: Check<E>) -> Result<(), Stop<E>> {
        self.wait();
        self.advance(self.monotonic() + seconds, |_| false);
        check()
    }

    fn signal(&self, _proc_root: &Path, pid: i32, signal: Signal) -> io::Result<bool> {
        let name = match signal {
            Signal::User1 => "release",
            _ => "end_anchor",
        };
        let what = [signal as i32, pid].map(|n| Value::int(n.into()));
        self.effect(name, what.into());
        Ok(true)
    }
}

enum Failure {
    Raised(Raised),
    Interrupt,
}

impl From<Raised> for Failure {
    fn from(e: Raised) -> Self {
        Failure::Raised(e)
    }
}

impl Caller for Script {
    type Error = Failure;

    fn is_interrupt(error: &Failure) -> bool {
        matches!(error, Failure::Interrupt)
    }

    fn check_interrupt(&mut self) -> Result<(), Failure> {
        if self.interrupted.replace(false) {
            return Err(Failure::Interrupt);
        }
        Ok(())
    }

    fn on_group_drain(&mut self, pid: i32, remaining: &[PyInt]) -> Result<(), Failure> {
        let remaining = Value::List(remaining.iter().map(int_value).collect());
        self.called("group_drain", vec![Value::int(pid.into()), remaining])
    }

    fn on_state_change(&mut self, state: &'static str, details: Value) -> Result<(), Failure> {
        self.called("state", vec![string(state), details])
    }
}

/// The world of the Controller that started the worker, with scripted processes.
struct Launched {
    script: Script,
    job: Job,
    anchor: i32,
}

impl World for Launched {
    type Host = Script;

    fn host(&self) -> &Script {
        &self.script
    }
    fn job(&self) -> &Job {
        &self.job
    }
    fn job_mut(&mut self) -> &mut Job {
        &mut self.job
    }

    fn worker_ended(&mut self) -> bool {
        self.returncode().is_some()
    }

    fn returncode(&self) -> Option<i32> {
        self.script.state.borrow().status
    }

    fn wait_worker<E>(&mut self, seconds: Option<f64>, check: Check<E>) -> Result<(), Stop<E>> {
        if self.worker_ended() {
            return Ok(());
        }
        self.script.wait();
        let end = self.script.monotonic() + seconds.unwrap_or(1e9);
        self.script.advance(end, |state| state.status.is_some());
        check()
    }

    fn anchor_ended(&mut self) -> bool {
        self.script.state.borrow().anchor_ended
    }

    fn anchor_is_ready(&self) -> bool {
        catches_sigusr1(self.job.reaper.proc_root(), self.anchor)
    }

    fn ask_anchor(&mut self) -> Result<(), Raised> {
        let number = Value::int((Signal::User1 as i32).into());
        self.script.effect("release", vec![number]);
        Ok(())
    }

    fn end_anchor<E>(&mut self, _check: Check<E>) -> Result<(), Stop<E>> {
        self.script.state.borrow_mut().anchor_ended = true;
        self.script.effect("end_anchor", Vec::new());
        Ok(())
    }

    fn collect(&mut self, force_full: bool) {
        if force_full {
            self.script.note(vec![string("collect")]);
        }
    }

    fn end_worker(&mut self) -> Result<(), Raised> {
        self.script.state.borrow_mut().status.get_or_insert(-9);
        let pid = Value::int(self.job.worker.pid.into());
        self.script.effect("kill_group", vec![pid]);
        Ok(())
    }

    fn end_drained_group(&mut self) -> Result<(), Raised> {
        let pid = Value::int(self.job.worker.pid.into());
        self.script.effect("end_group", vec![pid]);
        Ok(())
    }

    fn end_outside_group(&mut self) -> Result<bool, Raised> {
        let outside = ids(self.job.ownership.outside_group());
        self.script.effect("end_outside", vec![outside]);
        Ok(true)
    }

    fn reap_killed(&mut self) {
        let owned = &self.job.ownership;
        let baseline: Vec<i32> = owned.baseline().iter().copied().collect();
        let group = Value::int(owned.pgid().into());
        let others = ids(owned.outside_group());
        self.script
            .note(vec![string("reap_killed"), ids(&baseline), group, others]);
    }
}

fn ids(ids: &[i32]) -> Value {
    Value::List(ids.iter().map(|id| Value::int((*id).into())).collect())
}

fn timing(settings: &Value, detach: Option<&Value>) -> Result<Timing, BadRequest> {
    let mut timing = Timing::default();
    if let Some(limit) = detach.and_then(Num::from_value) {
        timing.drain_detach_seconds = limit;
    }
    if let Some(Value::Dict(patches)) = settings.get("timing") {
        for (name, value) in patches {
            let slot = match &**name {
                "_SUPERVISE_POLL_SECONDS" => &mut timing.supervise_poll_seconds,
                "_ACTIVE_POLL_SECONDS" => &mut timing.active_poll_seconds,
                "_ACTIVE_STREAM_SECONDS" => &mut timing.active_stream_seconds,
                "_OWNERSHIP_SCAN_SECONDS" => &mut timing.ownership_scan_seconds,
                "_QUIESCENCE_CONFIRM_SECONDS" => &mut timing.quiescence_confirm_seconds,
                "_NOTIFICATION_CONFIRM_SECONDS" => &mut timing.notification_confirm_seconds,
                "_ANCHOR_READY_SECONDS" => &mut timing.anchor_ready_seconds,
                "_DRAIN_POLL_SECONDS" => &mut timing.drain_poll_seconds,
                "WAKEUP_GRACE_SECONDS" => &mut timing.wakeup_grace_seconds,
                "COMMAND_LIFECYCLE_GRACE_SECONDS" => &mut timing.command_lifecycle_grace_seconds,
                "WAKEUP_SETTLE_SECONDS" => &mut timing.wakeup_settle_seconds,
                other => return Err(BadRequest(format!("unknown time {other}"))),
            };
            *slot = seconds(value);
        }
    }
    Ok(timing)
}

fn supervise(a: &Args) -> Result<Answer, BadRequest> {
    let settings = arg(a, 0)?;
    let get = |name: &str| settings.get(name).unwrap_or(&Value::None);
    let anchor = pid(get("anchor"))?;
    let process = WorkerProcess {
        pid: pid(get("pid"))?,
        pgid: Some(pid(get("pgid"))?),
        start_ticks: ticks(get("start_ticks"))?,
        context: ProcessContext::default(),
    };
    let ownership = Ownership::new(
        text(get("tag"))?,
        &process,
        Some(anchor),
        [anchor].into(),
        true,
    );
    let (script, reaper) = Script::new(settings)?;
    let root = script.root();
    let paths = (root.join("stdout"), root.join("stderr"));
    let job = Job::new(process, ownership, &reaper, &paths.0, &paths.1).map_err(failed)?;
    let world = Launched {
        script: script.clone(),
        job,
        anchor,
    };
    let timing = timing(settings, settings.get("drain_detach_seconds"))?;
    let timeout = settings.get("timeout").and_then(Num::from_value);
    let timeout = timeout.map(|timeout| timeout.to_f64().expect("a small number"));
    let mut caller = script.clone();
    let supervision = Supervision::new(&mut caller, world, Role::Launched, timing, timeout);
    let end = supervision.run(false).map_err(Stop::into_error);
    Ok(Ok(script.end(end.map(ended))))
}

fn reattach(a: &Args) -> Result<Answer, BadRequest> {
    let settings = arg(a, 0)?;
    let record = settings.get("record").unwrap_or(&Value::None);
    let get = |name: &str| record.get(name).unwrap_or(&Value::None);
    let (script, reaper) = Script::new(settings)?;
    let root = script.root();
    let stdout = root.join(settings.get("stdout_name").map_or(Ok("stdout"), text)?);
    let stderr = root.join("stderr");
    let items = |name| record.get(name).map_or(Ok(&[][..]), list);
    let record = Reattach {
        ownership_tag: tag(get("ownership_tag"))?,
        state: get("state"),
        owned_processes: items("owned_processes")?,
        owned_processes_seen_count: get("owned_processes_seen_count"),
        ending_offset: get("ending_offset"),
        wakeup_overdue_declared_at: get("wakeup_overdue_declared_at"),
        command_lifecycle_overdue_declared_at: get("command_lifecycle_overdue_declared_at"),
        command_lifecycle_overdue_command_uuid: get("command_lifecycle_overdue_command_uuid"),
        settled_wakeups: items("settled_wakeups")?,
        classify: !matches!(get("classify"), Value::Bool(false)),
        timing: timing(settings, record.get("drain_detach_seconds"))?,
        ..Reattach::new(&stdout, &stderr, get("worker_process"), get("anchor"))
    };
    let mut caller = script.clone();
    let end = worker::reattach_in(
        &record,
        &boot_of_the_scenes(),
        &mut caller,
        &reaper,
        script.clone(),
    );
    let end = end.map_err(Stop::into_error).map(ended);
    Ok(Ok(script.end(end)))
}

/// A script for the operations of `job`, which follow the worker of a whole record. The record names
/// the files `stdout` and `stderr` of the tree.
pub(in crate::parity_ops) struct Scripted {
    script: Script,
    reaper: Arc<Reaper>,
}

impl Scripted {
    pub(in crate::parity_ops) fn new(settings: &Value) -> Result<Scripted, BadRequest> {
        let (script, reaper) = Script::new(settings)?;
        Ok(Scripted { script, reaper })
    }

    /// The `/proc` folder.
    pub(in crate::parity_ops) fn root(&self) -> PathBuf {
        self.script.root()
    }

    pub(in crate::parity_ops) fn follow(
        &self,
        record: &Reattach<'_>,
        recorder: &mut Recorder<'_>,
        context: &ProcessContext,
    ) -> job::Result<Option<Supervised>> {
        let settings = self.script.state.borrow().settings.clone();
        let limit = Value::from(record.timing.drain_detach_seconds.clone());
        let timing = timing(&settings, Some(&limit)).expect("the times of a script");
        let record = Reattach {
            timing,
            ..record.clone()
        };
        let mut caller = Recording {
            script: self.script.clone(),
            recorder,
        };
        let end = worker::reattach_in(
            &record,
            context,
            &mut caller,
            &self.reaper,
            self.script.clone(),
        );
        end.map_err(Stop::into_error)
    }

    /// What the script saw: its waits and the signals.
    pub(in crate::parity_ops) fn log(self) -> Value {
        let ended = self.script.end(Ok(Value::None));
        ended.get("log").cloned().unwrap_or(Value::None)
    }
}

/// The caller of `job`, with the Ctrl-C of the script.
struct Recording<'a, 'b> {
    script: Script,
    recorder: &'a mut Recorder<'b>,
}

impl Caller for Recording<'_, '_> {
    type Error = JobError;

    fn is_interrupt(error: &JobError) -> bool {
        Recorder::is_interrupt(error)
    }

    fn check_interrupt(&mut self) -> job::Result<()> {
        if self.script.interrupted.replace(false) {
            return Err(JobError::Interrupted);
        }
        self.recorder.check_interrupt()
    }

    fn on_state_change(&mut self, state: &'static str, details: Value) -> job::Result<()> {
        self.recorder.on_state_change(state, details)
    }
}

fn ended(end: Option<Supervised>) -> Value {
    match end {
        None => Value::None,
        Some(Supervised::Ended(result)) => shown_result(*result),
        Some(Supervised::Detached(detached)) => shown_detached(*detached),
    }
}

fn status(returncode: Option<i32>) -> Value {
    returncode.map_or(Value::None, |status| Value::int(status.into()))
}

fn shown_result(result: WorkerResult) -> Value {
    let mut items = vec![
        ("outcome".to_owned(), string(result.outcome)),
        ("returncode".to_owned(), status(result.returncode)),
    ];
    let fields = result.fields.into_iter();
    items.extend(fields.map(|(name, value)| (name.to_owned(), value)));
    let none = |value: Option<Value>| value.unwrap_or(Value::None);
    let rest = [
        ("stdout", Value::Str(result.stdout)),
        ("stderr", Value::Str(result.stderr)),
        ("raw_json", none(result.raw_json)),
        ("stream_diagnosis", none(result.stream_diagnosis)),
        ("owned_processes_seen", none(result.owned_processes_seen)),
    ];
    items.extend(rest.map(|(name, value)| (name.to_owned(), value)));
    Value::Dict(items)
}

fn shown_detached(end: DrainDetached) -> Value {
    let remaining = end.remaining.iter().map(OwnedProcess::to_dict);
    dict([
        ("drain_detached_at", Value::Str(end.drain_detached_at)),
        ("remaining", Value::List(remaining.collect())),
        ("returncode", status(end.returncode)),
        ("worker_state", end.worker_state),
        ("supervisor_facts", end.supervisor_facts),
        ("drain_detach_seconds", end.drain_detach_seconds.into()),
    ])
}

/// What a supervision uses of the replayed stream, and the same after the rest of a cut line.
fn replay(data: &[u8], settled: &[Value]) -> Answer {
    let mut stream = replay_stream(data, settled)?;
    let mut out = Vec::new();
    for rest in [&b""[..], b"\n"] {
        stream.feed(rest)?;
        let words = |words: Vec<&str>| Value::List(words.into_iter().map(string).collect());
        let optional = |word: Option<&str>| word.map_or(Value::None, string);
        let wakeups = stream.wakeups().iter().map(|w| {
            let (by, matched) = (optional(w.settled_by), optional(w.matched_by.as_deref()));
            Value::List(vec![string(&w.tool_use_id), string(w.state), by, matched])
        });
        let brackets = stream.brackets().iter().map(|b| {
            let turns = Value::List(b.turns_opened.iter().map(|turn| count(*turn)).collect());
            Value::List(vec![string(&b.command_uuid), string(b.state), turns])
        });
        out.push(dict([
            ("turns", count(stream.turns().len())),
            ("turn_open", Value::Bool(stream.turn_open())),
            ("offset", count(stream.offset())),
            ("quiescent", Value::Bool(stream.quiescent())),
            ("has_owned_work", Value::Bool(stream.has_owned_work())),
            ("open_tasks", words(stream.open_tasks())),
            ("wakeups", Value::List(wakeups.collect())),
            ("brackets", Value::List(brackets.collect())),
        ]));
    }
    Ok(Value::List(out))
}

fn constants() -> Value {
    let timing = Timing::default();
    let states = worker::WORKER_STATES.map(string);
    // Python writes the whole numbers without a fraction.
    let whole = |seconds: f64| Value::int(seconds as i64);
    dict([
        ("WORKER_STATES", Value::List(states.into())),
        (
            "_SUPERVISE_POLL_SECONDS",
            Value::Float(timing.supervise_poll_seconds),
        ),
        (
            "_ACTIVE_POLL_SECONDS",
            Value::Float(timing.active_poll_seconds),
        ),
        (
            "_ACTIVE_STREAM_SECONDS",
            Value::Float(timing.active_stream_seconds),
        ),
        (
            "_OWNERSHIP_SCAN_SECONDS",
            Value::Float(timing.ownership_scan_seconds),
        ),
        (
            "_ANCHOR_READY_SECONDS",
            Value::Float(timing.anchor_ready_seconds),
        ),
        (
            "_DRAIN_POLL_SECONDS",
            Value::Float(timing.drain_poll_seconds),
        ),
        ("WAKEUP_GRACE_SECONDS", whole(timing.wakeup_grace_seconds)),
        (
            "COMMAND_LIFECYCLE_GRACE_SECONDS",
            whole(timing.command_lifecycle_grace_seconds),
        ),
        ("WAKEUP_SETTLE_SECONDS", whole(timing.wakeup_settle_seconds)),
        ("DRAIN_DETACH_SECONDS", timing.drain_detach_seconds.into()),
        ("OWNED_PROCESS_SAMPLE", count(worker::OWNED_PROCESS_SAMPLE)),
    ])
}
