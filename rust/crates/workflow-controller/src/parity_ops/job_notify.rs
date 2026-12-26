//! The operation of the notifications of `job`: `jobnotify.call`. Its first argument names the
//! function and its second one is an object with all that the function gets.
//! `rust/parity/components/controller/adapters/job_notify_wrappers.py` is the Python side and
//! describes them.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use workflow_core::clock::FixedClock;
use workflow_platform::process::Interrupts;

use super::contract::dict;
use super::job_record::{identity, opened, Given, Stepping};
use super::{text, Args, BadRequest, Op, Outcome};
use crate::errors::{self, ControllerError};
use crate::job::{self, BranchGateFacts, DerivedEvent, JobError};
use crate::milestone_branch::{gate_codes, Gate};
use crate::notify::{self, Attempt, Credentials, Notifier, NotifierConfig, Outgoing};
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[("jobnotify.call", call)];

type Bad<T> = Result<T, BadRequest>;

/// The repository that the shown keys are of.
const REPOSITORY: &str = "repo";

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn call(args: &Args) -> Result<Outcome, BadRequest> {
    let name = text(args.required(0, "name")?)?;
    let given = &Given(args.required(1, "given")?);
    let shown = match name {
        "derive" => {
            let new = given.maybe("new")?;
            let events = |record: &Value| {
                let events = job::derive_job_event(record, new)?;
                Ok(Value::List(events.iter().map(event).collect()))
            };
            each(given.items("records")?, events)
        }
        "merged" => each(given.items("records")?, |r| {
            Ok(one(job::derive_pr_merged(r)?))
        }),
        "notes" => each(given.items("blocks")?, |b| {
            job::review_subagent_note(b).map(string)
        }),
        "pending" => {
            let now = given.maybe("now")?;
            let mut out = Vec::new();
            for log in given.items("logs")? {
                let Value::List(log) = log else {
                    return Err(BadRequest("a log is a list".to_owned()));
                };
                out.push(job::pending_seconds(log, now).map_or(Value::None, Value::int));
            }
            Value::List(out)
        }
        "gates" => gates(given)?,
        "bindings" => {
            let (runtime, key) = (given.path("runtime_root")?, given.text("key")?);
            each(given.items("records")?, |record| {
                Ok(Value::List(job::binding_events(runtime, key, record)?))
            })
        }
        "scene" => scene(given)?,
        other => return Err(BadRequest(format!("no function {other}"))),
    };
    Ok(Outcome::Value(shown))
}

/// What each item gives: a value, or the class of the exception.
fn each(items: &[Value], mut call: impl FnMut(&Value) -> job::Result<Value>) -> Value {
    let one = |item| {
        call(item).unwrap_or_else(|error| {
            let class = match &error {
                JobError::Refused(error) => error.kind.class_name(),
                JobError::Raised(error) => error.class(),
                JobError::Interrupted => "KeyboardInterrupt",
            };
            dict(vec![("raised", string(class))])
        })
    };
    Value::List(items.iter().map(one).collect())
}

fn event(event: &DerivedEvent) -> Value {
    dict(vec![
        ("type", string(event.event_type)),
        ("ident", string(&event.ident)),
        ("title", string(&event.title)),
        ("work_item", event.work_item.clone()),
        ("message", string(&event.message)),
        ("link", event.link.clone()),
        ("supersedes", event.supersedes.map_or(Value::None, string)),
        ("key", string(event.key(REPOSITORY))),
    ])
}

fn one(found: Option<DerivedEvent>) -> Value {
    found.as_ref().map_or(Value::None, event)
}

fn gate(stated: &Given) -> Bad<Gate> {
    let code = stated.text("code")?;
    Ok(Gate {
        code: gate_codes()
            .find(|known| *known == code)
            .unwrap_or("something_new"),
        work_item_id: stated.owned("work_item_id")?,
        branch: None,
        message: stated.text("message")?.to_owned(),
        exits: stated.list("exits")?,
        merge_method: "merge",
        waitable: stated.is("waitable"),
    })
}

fn gates(given: &Given) -> Bad<Value> {
    let mut out = Vec::new();
    for stated in given.items("gates")? {
        let stated = &Given(stated);
        let gate = gate(stated)?;
        let facts = BranchGateFacts {
            wait_spent: stated.is("waited") && stated.is("spent"),
            events: stated.items("events")?,
            state_revision: stated.value("state_revision"),
            pending_seconds: stated.number("pending_seconds")?,
        };
        let found = each(std::slice::from_ref(stated.value("record")), |record| {
            let record = Some(record).filter(|record| !matches!(record, Value::None));
            Ok(one(job::derive_branch_gate_event(&gate, record, &facts)?))
        });
        out.extend(match found {
            Value::List(found) => found,
            other => vec![other],
        });
    }
    Ok(Value::List(out))
}

// ---------------------------------------------------------------------------
// The scene.
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Line {
    script: VecDeque<Value>,
    requests: Vec<Value>,
    /// Whether the sender may go on. While it may not, the lines of the caller come first.
    open: bool,
    held: bool,
}

/// The scripted server.
#[derive(Default)]
pub(super) struct Server {
    line: Mutex<Line>,
    changed: Condvar,
}

impl Server {
    fn answer(&self, outgoing: &Outgoing) -> Attempt {
        let line = self.line.lock().unwrap();
        let mut line = self.changed.wait_while(line, |line| !line.open).unwrap();
        line.requests.push(dict(vec![
            ("key", string(&outgoing.idempotency_key)),
            ("body", string(String::from_utf8_lossy(&outgoing.body))),
        ]));
        match line.script.pop_front() {
            Some(Value::Str(_)) => {
                line.held = true;
                self.changed.notify_all();
                let _never = self.changed.wait_while(line, |_| true);
                unreachable!()
            }
            Some(Value::Int(status)) => Attempt::Answered(status.parse().unwrap()),
            _ => Attempt::Answered(200),
        }
    }

    pub(super) fn open(&self, open: bool) {
        self.line.lock().unwrap().open = open;
        self.changed.notify_all();
    }

    fn wait_held(&self) {
        let line = self.line.lock().unwrap();
        drop(self.changed.wait_while(line, |line| !line.held).unwrap());
    }

    pub(super) fn take(&self) -> Vec<Value> {
        std::mem::take(&mut self.line.lock().unwrap().requests)
    }
}

pub(super) fn notifier(given: &Given, server: &Arc<Server>) -> Bad<Notifier> {
    let config = NotifierConfig {
        enabled: !given.is("off"),
        attempts: 1,
        events: given.field("events").cloned(),
        ..NotifierConfig::default()
    };
    let credentials = Credentials {
        url: Some("http://hub.invalid:1".to_owned()),
        url_source: Some("made up".to_owned()),
        key: (!given.is("keyless")).then(|| "made-up-key".to_owned()),
        key_source: Some("made up".to_owned()),
        disabled: false,
        disabled_path: None,
        tried: Vec::new(),
        warnings: Vec::new(),
    };
    let server = Arc::clone(server);
    let seams = notify::Seams {
        transport: Box::new(move |outgoing| server.answer(outgoing)),
        sleep: Box::new(|_| ()),
        monotonic: Box::new(|| 1000.0),
        clock: Box::new(|| "2026-10-12T00:00:00Z".to_owned()),
    };
    let root = given.path("runtime_root")?;
    Ok(Notifier::new(config, root, credentials, seams))
}

fn scene(given: &Given) -> Bad<Value> {
    let server = Arc::new(Server::default());
    server.line.lock().unwrap().script = given.items("script")?.to_vec().into();
    if let Some(folder) = given.maybe("cwd")? {
        std::env::set_current_dir(folder).map_err(|e| BadRequest(e.to_string()))?;
    }
    if !given.is("without") {
        notify::install(notifier(given, &server)?);
    }
    let mut out = Vec::new();
    for step in given.items("steps")? {
        let step = &Given(step);
        let name = step.text("do")?;
        if name == "end" {
            // The process ends here, with a request on its way when the script holds one.
            server.open(step.is("sending"));
            if step.is("sending") {
                server.wait_held();
            }
        } else {
            act(given, step, name, &server)?;
        }
        if name != "end" && !step.is("interrupted") && !step.is("later") {
            server.open(true);
            notify::flush(None, false, &Interrupts::never());
            server.open(false);
        }
        let mut shown = vec![string(name)];
        shown.extend(server.take());
        out.push(Value::List(shown));
        if name == "end" {
            break;
        }
    }
    Ok(Value::List(out))
}

/// `YYYY-MM-DDTHH:MM:SS.ffffff` in UTC.
fn moment(stamp: &str) -> Bad<SystemTime> {
    let wrong = || BadRequest(format!("not a time: {stamp}"));
    let (whole, micros) = stamp.split_once('.').ok_or_else(wrong)?;
    let clock = FixedClock::from_stamp(&format!("{whole}Z")).ok_or_else(wrong)?;
    let seconds = u64::try_from(clock.0).map_err(|_| wrong())?;
    let micros = micros.parse().map_err(|_| wrong())?;
    Ok(UNIX_EPOCH + Duration::from_secs(seconds) + Duration::from_micros(micros))
}

fn refusal(step: &Given) -> Bad<ControllerError> {
    let class = step.text("class")?;
    let kind = errors::ALL.iter().find(|kind| kind.class_name() == class);
    let kind = *kind.ok_or_else(|| BadRequest(format!("no error {class}")))?;
    let evidence = match step.value("evidence") {
        Value::Dict(items) => items.clone(),
        _ => Vec::new(),
    };
    Ok(ControllerError::new(kind, step.text("message")?).with_evidence(evidence))
}

fn act(given: &Given, step: &Given, name: &str, server: &Server) -> Bad<()> {
    let (root, runtime) = (given.path("root")?, given.path("runtime_root")?);
    let run_id = step.maybe("run_id")?;
    match name {
        "note_run" => {
            notify::note_run_opened(step.text("run_id")?);
        }
        "job_record" => job::notify_job_record(step.value("record"), run_id),
        "branch_gate" => {
            let stated = step.inner("gate");
            let stated = stated.ok_or_else(|| BadRequest("no gate".to_owned()))?;
            let wait = step.number("wait_seconds")?.unwrap_or(0) as u64;
            job::notify_branch_gate(
                root,
                runtime,
                &gate(&stated)?,
                wait,
                run_id,
                step.maybe("now")?,
            );
        }
        "merge_events" => job::notify_merge_events(
            root,
            runtime,
            step.text("since")?,
            &step.list("events")?,
            run_id,
        ),
        "recover_merges" => job::recover_merge_notices(root, runtime, run_id),
        "release_published" => {
            job::notify_release_published(root, step.value("binding"), run_id);
        }
        "refusal" => job::notify_refusal(step.path("repo")?, &refusal(step)?),
        "recover_jobs" => {
            let now = moment(step.text("now")?)?;
            job::recover_job_notices(step.items("records")?, runtime, root, now);
        }
        "run_finished" => {
            let clock = Stepping::new()?;
            let run = opened(step, &identity(step)?, &clock)?;
            let mut run = run.ok_or_else(|| BadRequest("no run".to_owned()))?;
            let Some(code) = step.number("exit_code")? else {
                run.interrupt();
                return Ok(());
            };
            let code = code as i32;
            run.close(code);
            let interrupts = if step.is("interrupted") {
                Interrupts::at_checks(&[1])
            } else {
                Interrupts::never()
            };
            server.open(!step.is("interrupted"));
            job::notify_run_finished(&mut run, code, &interrupts);
        }
        other => return Err(BadRequest(format!("no step {other}"))),
    }
    Ok(())
}
