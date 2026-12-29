//! The operation of the open jobs of `job`, of what holds them, and of the supervision that goes on
//! with them: `jobscan.call`. Its first argument names the function and its second one is an object
//! with all that the function gets.
//! `rust/parity/components/controller/adapters/job_scan_wrappers.py` is the Python side.

use std::fs::File;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use workflow_core::pyfmt::os::path_text;

use super::contract::{dict, interrupts};
use super::job_record::{each, raised, string, Given, Stepping};
use super::worker::script::Scripted;
use super::{text, Args, BadRequest, Op, Outcome};
use crate::job::{self, JobError, Processes, Purpose, Ran, Supervising};
use crate::pynum::Num;
use crate::review::{LaunchResult, CLAUDE, CODEX};
use crate::runtime;
use crate::value::Value;
use crate::worker::ProcessContext;

const STREAM_WRITTEN_AT: Duration = Duration::from_secs(1_767_323_100);

pub(super) const OPS: &[(&str, Op)] = &[("jobscan.call", call)];

fn budget_time() -> f64 {
    1_760_000_000.0
}

fn call(args: &Args) -> Result<Outcome, BadRequest> {
    runtime::fix_token("0123456789abcdef");
    let name = text(args.required(0, "name")?)?;
    let given = &Given(args.required(1, "given")?);
    let none = &dict(vec![]);
    let scripted = Scripted::new(given.field("script").unwrap_or(none))?;
    let tree = scripted.root();
    let context = Given(given.field("context").unwrap_or(none));
    let processes = &Processes::new(
        &tree,
        ProcessContext {
            boot_id: context.owned("boot_id")?,
            pid_namespace: context.owned("pid_namespace")?,
            hostname: context.owned("hostname")?,
            machine_id: context.owned("machine_id")?,
        },
    )
    .by_its_self_link();
    let records = given.items("records")?;
    let generation = given.field("generation");
    let shown = match name {
        "pending" => {
            let (runtime, root) = (given.path("runtime_root")?, given.path("root")?);
            let found = job::pending_jobs(runtime, root, generation, processes);
            let found = found.map(|found| Value::List(found.iter().map(pending).collect()));
            let refused = job::refuse_pending_jobs(runtime, root, generation, processes);
            Value::List(vec![answer(found), answer(refused.map(|()| Value::None))])
        }
        "lock" => {
            let (runtime, root) = (given.path("runtime_root")?, given.path("root")?);
            let locked = job::lock_lifecycle(runtime, root, processes);
            answer(locked.map(|lock| string(path_text(lock.path()))))
        }
        "holds" => {
            let root = given.path("root")?;
            each(records, |record| holds(record, root, processes), |v| v)
        }
        "guidance" => {
            let (root, then) = (given.path("root")?, given.maybe("then")?);
            let guidance = |record: &Value| {
                let field = |key| record.get(key).unwrap_or(&Value::None);
                let assessed = processes.assess(field("worker_process"));
                let assessed = &assessed.map_err(JobError::Raised)?;
                let (owned, _) = job::owned_work(record, processes)?;
                Ok(vec![
                    job::active_guidance("job-1", assessed, root, then, false)?,
                    job::unverifiable_guidance("job-1", assessed, root)?,
                    job::owned_guidance("job-1", &owned, root, then, false, true)?,
                    job::owned_guidance("job-1", &owned, root, then, true, true)?,
                ])
            };
            let show = |texts: Vec<String>| Value::List(texts.into_iter().map(string).collect());
            each(records, guidance, show)
        }
        "candidates" => {
            let root = given.path("root")?;
            let paths = job::job_file_paths(given.path("runtime_root")?);
            let one = |path: &Path, purpose| {
                let found = job::candidate(path, root, generation, purpose);
                found.map_or_else(|e| raised(&e), |found| Value::Bool(found.is_some()))
            };
            let shown = paths.iter().map(|path| {
                let (resume, abandon) = (Purpose::Resume, Purpose::Abandon);
                let answers = vec![one(path, resume), one(path, abandon)];
                Value::List([vec![string(path_text(path))], answers].concat())
            });
            Value::List(shown.collect())
        }
        "supervise" => {
            let runtime = given.path("runtime_root")?;
            let on = Supervising {
                runtime_root: runtime,
                root: given.path("root")?,
                generation,
                processes,
                drain_detach_seconds: given
                    .field("drain_detach_seconds")
                    .and_then(Num::from_value),
                clock: &Stepping::new()?,
                now: budget_time,
                interrupts: &interrupts(args)?,
            };
            let locks = std::cell::RefCell::new(Vec::new());
            let stream = scripted.root().join("stdout");
            let look = |when: &str| {
                // The time of a reading is that of the last write to the stream.
                if let Ok(stream) = File::options().append(true).open(&stream) {
                    let _ = stream.set_modified(UNIX_EPOCH + STREAM_WRITTEN_AT);
                }
                locks.borrow_mut().push(string(locked(runtime, when)));
            };
            let ended = on.supervise_jobs_with(&|record, recorder| {
                look("before");
                let ended = scripted.follow(record, recorder, &processes.context());
                look("after");
                ended
            });
            look("end");
            return Ok(Outcome::Value(dict(vec![
                ("log", scripted.log()),
                ("locks", Value::List(locks.into_inner())),
                ("end", answer(ended.map(|()| Value::None))),
            ])));
        }
        "figures" => {
            let streams = given.value("streams");
            let completed_at = given.value("completed_at");
            let spawned_at = given.value("spawned_at");
            let stdout = Path::new(given.text("stdout_path")?);
            let block = |record: &Value| {
                let here = Ran::Here { spawned_at };
                let blocks = vec![
                    job::telemetry_block(record, streams, completed_at, here),
                    job::telemetry_block(record, streams, completed_at, Ran::Before),
                    job::codex_tester_telemetry(record, given.value("seconds")),
                ];
                Ok(Value::List(blocks))
            };
            let blocks = each(records, block, |v| v);
            Value::List(vec![blocks, field(job::worker_usage_field(stdout))])
        }
        "review_usage" => {
            let harness = match given.text("harness")? {
                "codex" => &CODEX,
                _ => &CLAUDE,
            };
            let facts = given.items("facts")?.iter().map(|facts| {
                let mut launched = LaunchResult::default();
                if let Value::Dict(facts) = facts {
                    for (name, value) in facts {
                        launched.set(name, value.clone());
                    }
                }
                let (model, wall_ms) = (given.text("model")?, given.value("wall_ms"));
                Ok(field(job::review_usage_field(
                    harness, &launched, model, wall_ms,
                )))
            });
            Value::List(facts.collect::<Result<_, BadRequest>>()?)
        }
        "drain_bound" => each(records, |r| Ok(job::applied_drain_bound(r)), |v| v),
        name => return Err(BadRequest(format!("no function {name}"))),
    };
    Ok(Outcome::Value(shown))
}

/// The value, or the exception with its evidence.
fn answer(result: job::Result<Value>) -> Value {
    match result {
        Ok(value) => value,
        Err(JobError::Refused(error)) => dict(vec![
            ("raised", string(error.kind.class_name())),
            ("message", string(&error.message)),
            ("evidence", Value::Dict(error.evidence)),
        ]),
        Err(error) => raised(&error),
    }
}

fn pending(job: &job::PendingJob) -> Value {
    let reason = string(&job.reason);
    Value::List(vec![job.to_dict(), reason])
}

fn holds(record: &Value, root: &Path, processes: &Processes) -> job::Result<Value> {
    let held = job::owned_work_hold(record, root, processes)?;
    let mark = |held: job::Hold| held.marked(record).get("resume_marked").cloned();
    let (owned, verifiable) = job::owned_work(record, processes)?;
    let owned = owned.iter().map(|process| process.to_dict()).collect();
    Ok(Value::List(vec![
        held.and_then(mark).unwrap_or(Value::None),
        Value::List(owned),
        Value::Bool(verifiable),
    ]))
}

fn field((key, value): (&str, Value)) -> Value {
    dict(vec![(key, value)])
}

/// Whether the supervisor lock of each job is held.
fn locked(runtime_root: &Path, when: &str) -> String {
    let mut shown = when.to_owned();
    for path in job::job_file_paths(runtime_root) {
        let lock = path.with_extension("").join("supervisor.lock");
        let Some(file) = File::open(&lock).ok().filter(|_| lock.is_file()) else {
            continue;
        };
        let state = match file.try_lock() {
            Ok(()) => "free",
            Err(_) => "held",
        };
        let id = path.file_stem().unwrap_or_default().to_string_lossy();
        shown.push_str(&format!(" {id}={state}"));
    }
    shown
}
