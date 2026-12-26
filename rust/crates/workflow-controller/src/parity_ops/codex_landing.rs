//! The operations of the landing and of the record of a Codex worker: `codex_worker_landing.run` and
//! `codex_worker_job.run`, each a list of `[NAME, ARG, ...]`.
//! `rust/parity/components/controller/adapters/codex_landing_wrappers.py` is the Python side and
//! describes the values.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::git::{GitError, GitOutput, SpawnError};
use workflow_core::pyfmt::splitlines;
use workflow_platform::process::Interrupts;

use super::contract::dict;
use super::functional::{answered, field, items, number, optional, string, strings, Answer};
use super::functional_run::{path, shell, shown};
use super::{text, Args, BadRequest, Op, Outcome};
use crate::codex_worker_job as job;
use crate::codex_worker_landing as landing;
use crate::codex_worker_sandbox::WorkerLayout;
use crate::codex_worker_tree::{self as tree, Prepared, TreeError};
use crate::gitrepo::Runner;
use crate::review::ReviewError;
use crate::routing::ResolvedRoute;
use crate::value::Value;
use crate::worker::WorkerResult;

pub(super) const OPS: &[(&str, Op)] = &[
    ("codex_worker_landing.run", landing_calls),
    ("codex_worker_job.run", job_calls),
];

fn no_call<T>(name: &str) -> Result<T, BadRequest> {
    Err(BadRequest(format!("no call {name}")))
}

/// The commands that a call ran, and the faults of the case.
pub(super) struct Watched<'a> {
    faults: Vec<(&'a Value, Cell<i64>)>,
    asked: RefCell<Vec<Value>>,
}

impl<'a> Watched<'a> {
    pub(super) fn new(options: &'a Value) -> Result<Self, BadRequest> {
        let faults = match field(options, "faults") {
            Value::None => &[],
            faults => items(faults)?,
        };
        Ok(Watched {
            faults: faults.iter().map(|fault| (fault, Cell::new(0))).collect(),
            asked: RefCell::default(),
        })
    }

    /// The fault for this command, if it is the one.
    fn fault(&self, command: &str) -> &'a Value {
        let mut found = &Value::None;
        for (fault, seen) in &self.faults {
            let matches =
                matches!(field(fault, "when"), Value::Str(part) if command.contains(part));
            seen.set(seen.get() + i64::from(matches));
            let nth = number(field(fault, "nth")).unwrap_or(1);
            if matches && seen.get() == nth {
                found = fault;
            }
        }
        found
    }

    fn run(&self, real: &Runner, argv: &[OsString]) -> Result<GitOutput, GitError> {
        let command: Vec<_> = argv.iter().map(|arg| arg.to_string_lossy()).collect();
        let fault = self.fault(&command.join(" "));
        let script = |key: &str| match field(fault, key) {
            Value::Str(script) if shell(script).is_err() => panic!("the script failed: {script}"),
            _ => {}
        };
        script("before");
        if field(fault, "missing").truthy() {
            return Err(GitError::Spawn(SpawnError {
                errno: SpawnError::ENOENT,
                filename_repr: "'git'".to_owned(),
            }));
        }
        let output = |key: &str| match field(fault, key) {
            Value::Str(text) => text.clone().into_bytes(),
            _ => Vec::new(),
        };
        let Ok(status) = number(field(fault, "exit")) else {
            return real(argv);
        };
        if field(fault, "after").truthy() {
            real(argv)?;
            script("after");
        }
        Ok(GitOutput {
            status: status as i32,
            stdout: output("stdout"),
            stderr: output("stderr"),
        })
    }

    pub(super) fn runner<'b>(&'b self, ceiling: &Path, fetch: bool) -> Box<Runner<'b>> {
        let real = landing::runner(ceiling, fetch);
        let kind = shown(ceiling);
        Box::new(move |argv| {
            let words = argv.iter().map(shown);
            let words = [kind.clone(), Value::Bool(fetch)].into_iter().chain(words);
            self.asked.borrow_mut().push(Value::List(words.collect()));
            self.run(&*real, argv)
        })
    }

    /// The answer, with the commands when the case wants them.
    pub(super) fn answer(&self, options: &Value, mut answer: Vec<(&str, Value)>) -> Value {
        if field(options, "commands").truthy() {
            answer.push(("commands", Value::List(self.asked.take())));
        }
        dict(answer)
    }
}

fn prepare(args: &[Value], kept: &mut HashMap<String, Prepared>) -> Answer {
    let [name, root, runtime, job, base, workflow_metadata] = args else {
        return Err(BadRequest("prepare takes six arguments".to_owned()).into());
    };
    let layout = WorkerLayout::new(&path(runtime)?, path(job)?);
    let options = tree::Options {
        workflow_metadata: workflow_metadata.truthy(),
        ..tree::Options::default()
    };
    let interrupts = Interrupts::never();
    let prepared = tree::prepare(&path(root)?, &layout, text(base)?, &options, &interrupts);
    let prepared = prepared.map_err(|error| match error {
        TreeError::Raised(error) => ReviewError::Raised(error),
        other => panic!("the clone was not made: {other:?}"),
    })?;
    kept.insert(text(name)?.to_owned(), prepared);
    Ok(Value::None)
}

fn land(args: &[Value], kept: &HashMap<String, Prepared>) -> Answer {
    let [root, prepared, runtime, job, options] = args else {
        return Err(BadRequest("land takes five arguments".to_owned()).into());
    };
    let missing = || BadRequest(format!("nothing is kept as {prepared:?}"));
    let mut prepared = kept.get(text(prepared)?).cloned().ok_or_else(missing)?;
    if let Value::Str(branch) = field(options, "branch") {
        prepared.branch = branch.clone();
    }
    let surface = match field(options, "work_item") {
        Value::None => None,
        work_item_id => Some(landing::Surface {
            work_item_id: text(work_item_id)?,
            profile: match field(options, "self_review").truthy() {
                true => landing::SELF_REVIEW,
                false => landing::CHECKPOINT,
            },
        }),
    };
    let (root, runtime) = (path(root)?, path(runtime)?);
    let request = landing::Request {
        managed_root: &root,
        prepared: &prepared,
        runtime_root: &runtime,
        job_id: text(job)?,
        worker_breach: field(options, "breach").truthy(),
        surface,
    };
    let watched = Watched::new(options)?;
    let intents = RefCell::new(Vec::new());
    let mut on_intent = |tip: &str| {
        intents.borrow_mut().push(tip.to_owned());
        match field(options, "intent_fails") {
            Value::Str(text) => Err(WorkflowError::builtin("RuntimeError", text.as_str()).into()),
            _ => Ok(()),
        }
    };
    let landing = landing::land_with(
        &request,
        &mut on_intent,
        &|ceiling, fetch| watched.runner(ceiling, fetch),
        &Interrupts::never(),
    )?;
    let clone_kept = field(options, "clone_kept").truthy();
    let answer = vec![
        ("landing", landing.to_value(clone_kept)),
        ("intents", strings(&intents.take())),
    ];
    Ok(watched.answer(options, answer))
}

fn recover(args: &[Value]) -> Answer {
    let [root, record, options] = args else {
        return Err(BadRequest("recover takes three arguments".to_owned()).into());
    };
    let watched = Watched::new(options)?;
    let runners = |ceiling: &Path, fetch| watched.runner(ceiling, fetch);
    let found = landing::recover_with(&path(root)?, record, &runners, &Interrupts::never());
    let found = found.map_err(|_| ReviewError::Interrupted)?;
    let answer = vec![
        ("landing", found.landing),
        ("cause", optional(found.cause.map(landing::Cause::name))),
        ("refused", Value::Bool(found.cause.is_some())),
        ("delete_ref", Value::Bool(found.delete_ref)),
        ("remove_tree", Value::Bool(found.remove_tree)),
        ("clone", optional(found.clone)),
        ("message", string(found.message)),
    ];
    Ok(watched.answer(options, answer))
}

fn unfinished(args: &[Value]) -> Answer {
    let [clone, runtime, job, options] = args else {
        return Err(BadRequest("unfinished_work takes four arguments".to_owned()).into());
    };
    let watched = Watched::new(options)?;
    let runners = |ceiling: &Path, fetch| watched.runner(ceiling, fetch);
    let (clone, runtime) = (path(clone)?, path(runtime)?);
    let interrupts = Interrupts::never();
    let found = landing::unfinished_work_with(&clone, &runtime, text(job)?, &runners, &interrupts);
    let found = found.map_err(|_| ReviewError::Interrupted)?;
    let answer = vec![("found", found.unwrap_or(Value::None))];
    Ok(watched.answer(options, answer))
}

fn constants() -> Value {
    let profile = |profile: landing::StateProfile| {
        let fields = strings(profile.fields);
        dict(vec![("name", string(profile.name)), ("fields", fields)])
    };
    dict(vec![
        (
            "CAUSES",
            strings(&landing::CAUSES.map(landing::Cause::name)),
        ),
        (
            "MAX_LANDED_COMMITS",
            Value::int(landing::MAX_LANDED_COMMITS as i64),
        ),
        (
            "MAX_STATE_BYTES",
            Value::int(landing::MAX_STATE_BYTES as i64),
        ),
        ("STATE_PATH", string(landing::STATE_PATH)),
        (
            "SURFACE_DIRECTORIES",
            strings(&landing::SURFACE_DIRECTORIES),
        ),
        ("SURFACE_FILES", strings(&landing::SURFACE_FILES)),
        ("CHECKPOINT", profile(landing::CHECKPOINT)),
        ("SELF_REVIEW", profile(landing::SELF_REVIEW)),
    ])
}

fn landing_call(name: &str, args: &[Value], kept: &mut HashMap<String, Prepared>) -> Answer {
    let any = |index: usize| args.get(index).unwrap_or(&Value::None);
    match name {
        "sh" => shell(text(any(0))?),
        "constants" => Ok(constants()),
        "environment" => {
            let runner = landing::runner(&path(any(0))?, any(1).truthy());
            let done = runner(&["/usr/bin/env".into()]);
            let done = done.map_err(|error| BadRequest(error.to_string()))?;
            let output = String::from_utf8_lossy(&done.stdout);
            let mut lines = splitlines(&output, false);
            lines.sort_unstable();
            Ok(strings(&lines))
        }
        "prepare" => prepare(args, kept),
        "land" => land(args, kept),
        "recover" => recover(args),
        "unfinished_work" => unfinished(args),
        other => Ok(no_call(other)?),
    }
}

/// Makes each call and lists the outcomes.
fn each(
    args: &Args,
    mut call: impl FnMut(&str, &[Value]) -> Answer,
) -> Result<Outcome, BadRequest> {
    let mut answers = Vec::new();
    for request in items(args.required(0, "requests")?)? {
        let [name, args @ ..] = items(request)? else {
            return Err(BadRequest("a call has a name".to_owned()));
        };
        answers.push(dict(vec![answered(call(text(name)?, args))?]));
    }
    Ok(Outcome::Value(Value::List(answers)))
}

fn landing_calls(args: &Args) -> Result<Outcome, BadRequest> {
    let mut kept = HashMap::new();
    each(args, |name, args| landing_call(name, args, &mut kept))
}

fn job_calls(args: &Args) -> Result<Outcome, BadRequest> {
    each(args, |name, args| {
        let given = args.first().unwrap_or(&Value::None);
        match name {
            "limit_fact" => Ok(job::limit_fact(items(given)?).unwrap_or(Value::None)),
            "stream_texts" | "usage" => {
                let output = |key: &str| text(field(given, key)).map(str::to_owned);
                let result = WorkerResult {
                    outcome: "success",
                    returncode: Some(0),
                    fields: vec![("duration_ms", field(given, "duration_ms").clone())],
                    stdout: output("stdout")?,
                    stderr: output("stderr")?,
                    raw_json: None,
                    stream_diagnosis: Some(field(given, "diagnosis").clone()),
                    owned_processes_seen: None,
                };
                if name == "stream_texts" {
                    let (stdout, stderr) = job::stream_texts(&result);
                    return Ok(strings(&[stdout, stderr]));
                }
                let model = match field(given, "model") {
                    Value::None => None,
                    model => Some(text(model)?.to_owned()),
                };
                let route = ResolvedRoute {
                    role: String::new(),
                    model,
                    effort: None,
                    single_agent: false,
                    model_source: String::new(),
                    effort_source: String::new(),
                    harness: "codex".to_owned(),
                    harness_source: String::new(),
                };
                let record = job::usage_record(&result, &route).map_err(ReviewError::from)?;
                Ok(record.to_dict())
            }
            other => Ok(no_call(other)?),
        }
    })
}
