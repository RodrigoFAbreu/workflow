use std::{
    fs::{self, File, FileTimes},
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

use super::{text, Args, BadRequest, Op, Outcome};
use crate::{
    job::{self, JobError, Processes},
    observe::{self, Clock, STATUS_RECENT_JOBS},
    value::Value,
    worker::ProcessContext,
};
use workflow_core::{errors::WorkflowError, pyfmt::os::path_text};

pub(super) const OPS: &[(&str, Op)] = &[("observe.records", script)];

fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&Value::None)
}

fn list(value: &Value) -> Result<&[Value], BadRequest> {
    match value {
        Value::List(items) => Ok(items),
        _ => Err(BadRequest("expected list".into())),
    }
}

fn bad(error: impl std::fmt::Display) -> BadRequest {
    BadRequest(error.to_string())
}

fn integer(value: &Value) -> Result<i64, BadRequest> {
    match value {
        Value::Int(digits) => digits.parse().map_err(bad),
        _ => Err(BadRequest("expected integer".into())),
    }
}

fn string(s: impl Into<String>) -> Value {
    Value::Str(s.into())
}

fn optional<T>(value: Option<T>, encode: impl FnOnce(T) -> Value) -> Value {
    value.map_or(Value::None, encode)
}

pub(super) fn exception(error: JobError) -> Value {
    let class = match &error {
        JobError::Refused(error) => error.kind.class_name(),
        JobError::Raised(error) => error.class(),
        JobError::Interrupted => "KeyboardInterrupt",
    };
    Value::Dict(vec![
        ("exception".into(), string(class)),
        ("message".into(), string(error.to_string())),
    ])
}

fn path(step: &Value, key: &str) -> Result<PathBuf, BadRequest> {
    Ok(PathBuf::from(text(field(step, key))?))
}

struct Fixtures {
    self_links: Vec<PathBuf>,
}

impl Drop for Fixtures {
    fn drop(&mut self) {
        for path in &self.self_links {
            let _ = fs::remove_file(path);
        }
    }
}

impl Fixtures {
    fn prepare(config: &Value) -> Result<Self, BadRequest> {
        let mut fixtures = Self {
            self_links: Vec::new(),
        };
        if let Some(roots) = config.get("own_namespace") {
            for root in list(roots)? {
                let link = Path::new(text(root)?).join("self");
                symlink(std::process::id().to_string(), &link).map_err(bad)?;
                fixtures.self_links.push(link);
            }
        }
        if let Some(stamps) = config.get("mtime_ns") {
            for stamp in list(stamps)? {
                let nanos = integer(field(stamp, "nanos"))?;
                let delta = Duration::from_nanos(nanos.unsigned_abs());
                let at = if nanos < 0 {
                    UNIX_EPOCH - delta
                } else {
                    UNIX_EPOCH + delta
                };
                File::open(path(stamp, "path")?)
                    .and_then(|file| file.set_times(FileTimes::new().set_modified(at)))
                    .map_err(bad)?;
            }
        }
        Ok(fixtures)
    }
}

struct Step<'a> {
    op: &'a str,
    value: &'a Value,
    root: &'a Path,
    id: &'a str,
    repo: &'a str,
    now: &'a Value,
    limit: i64,
    present_only: bool,
}

impl<'a> Step<'a> {
    fn parse(step: &'a Value, now: &'a Value) -> Result<Self, BadRequest> {
        let maybe = |key, default| step.get(key).map_or(Ok(default), text);
        Ok(Self {
            op: text(field(step, "op"))?,
            value: field(step, "value"),
            root: Path::new(maybe("root", "runtime")?),
            id: maybe("id", "")?,
            repo: maybe("repo", "repo")?,
            now,
            limit: step.get("limit").map_or(Ok(STATUS_RECENT_JOBS), integer)?,
            present_only: field(step, "present_only").truthy(),
        })
    }

    fn run(&self, processes: &Processes, clock: &Clock) -> job::Result<Value> {
        let record = |record: Option<Value>| {
            if self.present_only {
                Value::Bool(record.is_some())
            } else {
                record.unwrap_or(Value::None)
            }
        };
        Ok(match self.op {
            "run_record_path" => string(path_text(&observe::run_record_path(self.root, self.id))),
            "job_record_path" => string(path_text(&observe::job_record_path(self.root, self.id))),
            "read_record" => record(observe::read_record(self.root)),
            "records" => Value::List(observe::records(self.root)?),
            "read_run" => record(observe::read_run(self.root, self.id)),
            "read_job" => record(observe::read_job(self.root, self.id)),
            "list_runs" => Value::List(observe::list_runs(self.root)?),
            "list_jobs" => Value::List(observe::list_jobs(self.root)?),
            "controller_liveness" => string(observe::controller_liveness(self.value, processes)),
            "worker_liveness" => optional(observe::worker_liveness(self.value, processes)?, string),
            "is_terminal" => Value::Bool(observe::is_terminal(self.value)?),
            "controller_owns_job" => Value::Bool(observe::controller_owns_job(
                self.root, self.value, processes,
            )),
            "since" => optional(clock.since(self.value), Value::Float),
            "job_live" => Value::Bool(observe::job_live(self.value, self.root, processes, clock)?),
            "active_runs" => Value::List(
                observe::active_runs(self.root, processes)?
                    .into_iter()
                    .map(|(r, v)| Value::List(vec![r, string(v)]))
                    .collect(),
            ),
            "active_jobs" => Value::List(
                observe::active_jobs(self.root, processes)?
                    .into_iter()
                    .map(|(r, v)| Value::List(vec![r, optional(v, string)]))
                    .collect(),
            ),
            "select_active" => optional(
                observe::select_active(self.root, self.repo, processes, clock)?,
                |(kind, id)| Value::List(vec![string(kind), string(id)]),
            ),
            "last_run" => record(observe::last_run(self.root, self.repo)?),
            "job_command" => observe::job_command(self.value).clone(),
            "job_summary" => observe::job_summary(self.value, self.now)?,
            "recent_jobs" => {
                let records = match self.value {
                    Value::List(records) => records.clone(),
                    _ => observe::list_jobs(self.root)?,
                };
                Value::List(observe::recent_jobs(&records, self.now, self.limit)?)
            }
            "job_summary_text" => string(observe::job_summary_text(self.value)?),
            "summary_line" => string(observe::job_summary_text(&observe::job_summary(
                self.value, self.now,
            )?)?),
            "drain_text" => optional(observe::drain_text(self.value)?, string),
            "resume_command" => string(observe::resume_command(self.value, self.root)?),
            "stream_age" => optional(
                observe::stream_age(self.value, self.root, clock)?,
                Value::Float,
            ),
            "activity_fields" => observe::activity_fields(self.value)?,
            op => {
                return Err(WorkflowError::builtin(
                    "AttributeError",
                    format!("module 'controller.observe' has no attribute '{op}'"),
                )
                .into())
            }
        })
    }
}

fn script(args: &Args) -> Result<Outcome, BadRequest> {
    let config = args.required(0, "config")?;
    let steps = list(args.required(1, "steps")?)?;
    let _fixtures = Fixtures::prepare(config)?;
    let clock = Clock::fixed(integer(field(config, "epoch"))?);
    std::env::set_var("TZ", "UTC0");
    let context = field(config, "context");
    let current = |key| {
        context
            .get(key)
            .and_then(|v| text(v).ok())
            .map(str::to_owned)
    };
    let current = ProcessContext {
        boot_id: current("boot_id"),
        pid_namespace: current("pid_namespace"),
        hostname: current("hostname"),
        machine_id: current("machine_id"),
    };
    let mut out = Vec::new();
    for step in steps {
        let proc = step.get("proc").map_or(Ok("proc-fixture"), text)?;
        let processes = Processes::new(Path::new(proc), current.clone());
        let step = Step::parse(step, field(config, "now"))?;
        out.push(step.run(&processes, &clock).unwrap_or_else(exception));
    }
    Ok(Outcome::Value(Value::List(out)))
}
