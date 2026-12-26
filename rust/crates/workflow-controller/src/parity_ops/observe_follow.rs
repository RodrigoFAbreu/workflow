//! The follower and the activity of a job, while files change
//! (`adapters/observe_follow_wrappers.py` has the format).

use std::{
    cell::RefCell,
    fs::{self, File, FileTimes, OpenOptions},
    io::{self, Write},
    os::unix::fs::symlink,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, UNIX_EPOCH},
};

use workflow_platform::process::{Interrupted, Interrupts};

use super::{observe_records::exception, text, Args, BadRequest, Op, Outcome};
use crate::{
    job::{JobError, Processes},
    observe::{self, Activity, Clock, Follow, LineSink, Timing, HEARTBEAT_SECONDS, REPLAY_EVENTS},
    pynum::Num,
    value::{self, Value},
    worker::ProcessContext,
};

pub(super) const OPS: &[(&str, Op)] = &[("observe.follow", script)];

const MOST_PAUSES: i64 = 1000;
/// More characters of a line are not shown.
const LONG_LINE: usize = 400;

fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&Value::None)
}

fn list(value: &Value) -> &[Value] {
    match value {
        Value::List(items) => items,
        _ => &[],
    }
}

fn integer(value: &Value) -> Option<i64> {
    match value {
        Value::Int(digits) => digits.parse().ok(),
        _ => None,
    }
}

fn number(value: &Value) -> Option<f64> {
    Num::from_value(value)?.to_f64().ok()
}

fn bad(error: impl std::fmt::Display) -> BadRequest {
    BadRequest(error.to_string())
}

fn string(s: impl Into<String>) -> Value {
    Value::Str(s.into())
}

fn object(key: &str, value: Value) -> Value {
    Value::Dict(vec![(key.to_owned(), value)])
}

/// The clocks, the files and what the follower did.
struct World<'a> {
    epoch: i64,
    scene: &'a Value,
    stop: AtomicBool,
    state: RefCell<State>,
}

#[derive(Default)]
struct State {
    milliseconds: i64,
    pauses: i64,
    log: Vec<Value>,
    lines: i64,
    disabled: bool,
}

impl World<'_> {
    fn now(&self) -> i64 {
        self.epoch + self.state.borrow().milliseconds / 1000
    }

    fn act(&self, action: &Value) -> Result<(), BadRequest> {
        let action = list(action);
        let at = |index: usize| action.get(index).unwrap_or(&Value::None);
        let kind = text(at(0))?;
        if kind == "stop" {
            self.stop.store(true, Ordering::Release);
            return Ok(());
        }
        let path = Path::new(text(at(1))?);
        match kind {
            "mkdir" => return fs::create_dir_all(path).map_err(bad),
            "remove" if path.is_dir() => return fs::remove_dir_all(path).map_err(bad),
            "remove" => return fs::remove_file(path).map_err(bad),
            _ => {}
        }
        let data = match at(2) {
            Value::Str(hex) if kind == "append_hex" => (0..hex.len() / 2)
                .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).map_err(bad))
                .collect::<Result<Vec<_>, _>>()?,
            Value::Str(text) => {
                let times = integer(at(3)).unwrap_or(1);
                text.repeat(usize::try_from(times).map_err(bad)?)
                    .into_bytes()
            }
            json => (value::dumps(json).map_err(bad)? + "\n").into_bytes(),
        };
        fs::create_dir_all(path.parent().unwrap_or(path)).map_err(bad)?;
        let mut options = OpenOptions::new();
        match kind {
            "write" => options.write(true).truncate(true),
            _ => options.append(true),
        };
        let mut file = options.create(true).open(path).map_err(bad)?;
        file.write_all(&data).map_err(bad)?;
        let now = UNIX_EPOCH + Duration::from_secs(self.now().unsigned_abs());
        file.set_times(FileTimes::new().set_modified(now))
            .map_err(bad)
    }

    fn log(&self, entry: Value) {
        self.state.borrow_mut().log.push(entry);
    }
}

impl Timing for World<'_> {
    fn monotonic(&self) -> f64 {
        self.state.borrow().milliseconds as f64 / 1000.0
    }

    fn clock(&self) -> Clock {
        Clock::fixed(self.now())
    }

    fn pause(&self, time: Duration, _: &Interrupts) -> Result<(), Interrupted> {
        let seconds = Value::Float(time.as_secs_f64());
        let number = {
            let state = &mut *self.state.borrow_mut();
            state.pauses += 1;
            state.milliseconds += time.as_millis() as i64;
            let again = match state.log.last_mut() {
                Some(Value::List(last)) if last[0] == seconds => Some(&mut last[1]),
                _ => None,
            };
            match again {
                Some(count) => *count = Value::int(integer(count).unwrap_or(0) + 1),
                None => state.log.push(Value::List(vec![seconds, Value::int(1)])),
            }
            state.pauses
        };
        let actions = list(field(field(self.scene, "pauses"), &number.to_string()));
        for action in actions {
            if let Err(error) = self.act(action) {
                self.log(string(format!("the action failed: {}", error.0)));
            }
        }
        if !actions.is_empty() {
            self.log(string(format!("-- changed in pause {number}")));
        }
        match integer(field(self.scene, "interrupt")) == Some(number) || number >= MOST_PAUSES {
            true => Err(Interrupted),
            false => Ok(()),
        }
    }
}

struct Sink<'a>(&'a World<'a>);

impl LineSink for Sink<'_> {
    fn write_line(&mut self, text: &str) -> io::Result<()> {
        let plan = |key| integer(field(field(self.0.scene, "sink"), key));
        let state = &mut *self.0.state.borrow_mut();
        if plan("error_after") == Some(state.lines) {
            return Err(io::Error::from_raw_os_error(32));
        }
        if state.disabled {
            return Ok(());
        }
        state.lines += 1;
        let length = text.chars().count();
        state.log.push(if length <= LONG_LINE {
            string(text)
        } else {
            let first: String = text.chars().take(60).collect();
            let last: String = text.chars().skip(length - 60).collect();
            Value::Dict(vec![
                ("characters".into(), Value::int(length as i64)),
                (
                    "ends".into(),
                    Value::List(vec![string(first), string(last)]),
                ),
            ])
        });
        state.disabled = plan("off_after") == Some(state.lines);
        Ok(())
    }

    fn is_disabled(&self) -> bool {
        self.0.state.borrow().disabled
    }
}

fn follow(world: &World, processes: &Processes) -> Result<Value, BadRequest> {
    let scene = world.scene;
    let replay_events = match integer(field(scene, "replay_events")) {
        Some(count) => usize::try_from(count).map_err(bad)?,
        None => REPLAY_EVENTS,
    };
    let follow = Follow {
        runtime_root: Path::new("runtime"),
        processes,
        timing: world,
        interrupts: &Interrupts::never(),
        stop: Some(&world.stop),
        from_start: field(scene, "from_start").truthy(),
        json_output: field(scene, "json_output").truthy(),
        heartbeat_seconds: number(field(scene, "heartbeat_seconds")).unwrap_or(HEARTBEAT_SECONDS),
        replay_events,
    };
    let (id, sink) = (text(field(scene, "id"))?, &mut Sink(world));
    let end = match text(field(scene, "follow"))? {
        "run" => follow.run(id, sink),
        _ => follow.job(id, sink),
    };
    if world.state.borrow().pauses >= MOST_PAUSES {
        return Err(bad("the follow does not end: the scene is wrong"));
    }
    world.log(match end {
        Ok(()) => object("returned", Value::None),
        Err(JobError::Interrupted) => Value::Dict(vec![
            ("exception".into(), string("KeyboardInterrupt")),
            ("message".into(), string("")),
        ]),
        Err(error) => exception(error),
    });
    Ok(Value::List(std::mem::take(
        &mut world.state.borrow_mut().log,
    )))
}

fn activities(world: &World, processes: &Processes) -> Value {
    let age = number(field(world.scene, "last_event_seconds"));
    let shown = |record| {
        observe::job_activity(record, Path::new("runtime"), age, processes, &world.clock())
            .map_or_else(exception, |activity| {
                activity.as_ref().map_or(Value::None, Activity::to_dict)
            })
    };
    let records = list(field(world.scene, "activity"));
    Value::List(records.iter().map(shown).collect())
}

/// The folders of one scene, gone after it.
struct Folders;

impl Folders {
    fn new() -> io::Result<Self> {
        let id = std::process::id().to_string();
        let own = Path::new("proc").join(&id);
        fs::create_dir_all(own.join("fdinfo"))?;
        let folders = Self;
        for number in 0..64 {
            let mut file = File::create(own.join(format!("fdinfo/{number}")))?;
            file.write_all(b"pos:\t0\nflags:\t02\nmnt_id:\t5\nino:\t7\n")?;
        }
        fs::write(own.join("mountinfo"), "5 1 0:1 / / rw - tmpfs tmpfs rw\n")?;
        symlink(&id, "proc/self")?;
        Ok(folders)
    }
}

impl Drop for Folders {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all("runtime");
        let _ = fs::remove_dir_all("proc");
    }
}

fn script(args: &Args) -> Result<Outcome, BadRequest> {
    let config = args.required(0, "config")?;
    let epoch = integer(field(config, "epoch")).ok_or_else(|| bad("expected epoch"))?;
    std::env::set_var("TZ", "UTC0");
    let context = field(config, "context");
    let current = |key| match field(context, key) {
        Value::Str(text) => Some(text.clone()),
        _ => None,
    };
    let mut out = Vec::new();
    for scene in list(args.required(1, "scenes")?) {
        let processes = Processes::new(
            Path::new("proc"),
            ProcessContext {
                boot_id: current("boot_id"),
                pid_namespace: current("pid_namespace"),
                hostname: current("hostname"),
                machine_id: current("machine_id"),
            },
        );
        let world = &World {
            epoch,
            scene,
            stop: AtomicBool::new(false),
            state: RefCell::default(),
        };
        let _folders = Folders::new().map_err(bad)?;
        for actions in [field(config, "prepare"), field(scene, "prepare")] {
            for action in list(actions) {
                world.act(action)?;
            }
        }
        let shown = match scene.get("follow") {
            Some(_) => follow(world, &processes)?,
            None => activities(world, &processes),
        };
        out.push(object(text(field(scene, "note"))?, shown));
    }
    Ok(Outcome::Value(Value::List(out)))
}
