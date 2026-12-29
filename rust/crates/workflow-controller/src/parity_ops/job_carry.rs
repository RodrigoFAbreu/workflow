//! The operation of how the changes of a Codex worker are carried back and how such a job ends:
//! `jobcarry.run`, a list of `[NAME, ARG, ...]`.
//! `rust/parity/components/controller/adapters/job_carry_wrappers.py` is the Python side and describes the
//! calls.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use workflow_platform::process::Interrupts;

use super::codex_landing::Watched;
use super::contract::dict;
use super::functional::{answered, field, items, optional, string, Failure};
use super::functional_run::{path, shell};
use super::job_codex::{guidance, scan, subcommand, Told};
use super::job_record::Stepping;
use super::{text, Args, BadRequest, Op, Outcome};
use crate::checkpoint_claims::{ClaimsError, ManagedStateRefused};
use crate::codex_carry::{self as carry, CarryStop};
use crate::codex_worker_sandbox::WorkerLayout;
use crate::codex_worker_tree::{scrubbed_runner, CodexTreeError, TreeError};
use crate::gitrepo::Runner;
use crate::job::{self, CarryFailure, CarryRefusal, JobProcesses, Judged, Judgement, RuntimeRoots};
use crate::job::{SelfReviewRefused, Site};
use crate::review::ReviewError;
use crate::routing::ResolvedRoute;
use crate::runtime::{self, Raised};
use crate::value::{dumps, loads, Value};

pub(super) const OPS: &[(&str, Op)] = &[("jobcarry.run", run)];

const JOB: &str = "job1";

/// Why a call has no value: what is shown of an exception, or an error of the case.
enum Stop {
    Shown(&'static str, Value),
    Failure(Failure),
}

impl<E: Into<Failure>> From<E> for Stop {
    fn from(error: E) -> Self {
        Stop::Failure(error.into())
    }
}

type Reply = Result<Value, Stop>;

/// A refusal of a class that is not one of the Controller's kinds.
fn refused(class: &str, message: String, evidence: Vec<(String, Value)>) -> Stop {
    let shown = vec![
        ("class", string(class)),
        ("code", string(class)),
        ("message", string(message)),
        ("evidence", Value::Dict(evidence)),
    ];
    Stop::Shown("refused", dict(shown))
}

fn carry_stop(stop: CarryStop) -> Stop {
    match stop {
        CarryStop::Refused(it) => refused(carry::CarryError::CODE, it.message, it.evidence),
        CarryStop::NoClone(it) => refused(CodexTreeError::CODE, it.message, it.evidence),
        CarryStop::Raised(error) => ReviewError::Raised(error).into(),
        CarryStop::Interrupted => ReviewError::Interrupted.into(),
    }
}

fn carry_failure(failure: CarryFailure) -> Stop {
    match failure {
        CarryFailure::Refused(CarryRefusal::Carry(it)) => carry_stop(CarryStop::Refused(it)),
        CarryFailure::Refused(CarryRefusal::Landing(_)) => {
            panic!("a landing is refused only by a call that shows it")
        }
        CarryFailure::Job(error) => error.into(),
    }
}

fn wrong<T>(what: &str) -> Result<T, BadRequest> {
    Err(BadRequest(what.to_owned()))
}

fn place(value: &Value) -> Result<(PathBuf, PathBuf), BadRequest> {
    let folder = path(value)?;
    Ok((folder.join("m"), folder.join("rt")))
}

fn on_disk(runtime: &Path) -> Result<Value, BadRequest> {
    let file = runtime.join(format!("jobs/{JOB}.json"));
    job::read_job_record(&file).ok_or_else(|| BadRequest(format!("no record {file:?}")))
}

/// The value with each `$HEAD` in a text replaced.
fn with_head(value: &Value, head: &str) -> Value {
    match value {
        Value::Str(text) => string(text.replace("$HEAD", head)),
        Value::List(items) => Value::List(items.iter().map(|it| with_head(it, head)).collect()),
        Value::Dict(fields) => {
            let fields = fields.iter();
            Value::Dict(
                fields
                    .map(|(key, it)| (key.clone(), with_head(it, head)))
                    .collect(),
            )
        }
        other => other.clone(),
    }
}

fn put(record: &mut Value, key: &str, value: Value) {
    if let Value::Dict(fields) = record {
        crate::workflow_contract::set(fields, key, value);
    }
}

fn start(place_of: &Value, role: &str, record: &Value) -> Reply {
    let (root, runtime) = place(place_of)?;
    let head = shell(&format!("git -C '{}' rev-parse HEAD", root.display()))?;
    let head = text(&head)?.trim().to_owned();
    let work_item = text(field(record, "work_item_id"))?;
    let made = || {
        let sources = carry::verified_sources(&root)?;
        let set = carry::compute(&root, work_item, role, sources.as_ref())?;
        let mut block = carry::start_block(&set, &head, &head);
        let layout = WorkerLayout::new(&runtime, JOB);
        let never = Interrupts::never();
        let made = carry::carry_in(&root, &layout, &set, &mut block, &mut |_| Ok(()), &never)?;
        carry::mark_worker_ran(&mut block, &mut |_| Ok(()))?;
        Ok((made, block))
    };
    let (made, block) = made().map_err(carry_stop)?;
    let mut record = with_head(record, &head);
    let mut worker = field(&record, "codex_worker").clone();
    put(&mut worker, "clone", made.to_value());
    put(&mut record, "codex_carry", block);
    put(&mut record, "codex_worker", worker);
    runtime::write_json(&runtime, format!("jobs/{JOB}.json"), &record)
        .map_err(ReviewError::from)?;
    Ok(Value::None)
}

/// The scrubbed Git with the older form of `git worktree list -z`, which needs Git 2.36: the lines end as
/// `-z` ends them.
pub(super) fn older_worktrees(ceiling: &Path) -> Box<Runner<'static>> {
    let git = scrubbed_runner(ceiling);
    Box::new(move |argv| {
        if !argv.iter().any(|word| word == "worktree") {
            return git(argv);
        }
        let mut done = git(&argv[..argv.len() - 1])?;
        for byte in done.stdout.iter_mut().filter(|byte| **byte == b'\n') {
            *byte = 0;
        }
        Ok(done)
    })
}

fn check_tree(place_of: &Value, work_item: &str) -> Reply {
    let (root, runtime) = place(place_of)?;
    let base = std::fs::read_to_string(runtime.with_file_name("base")).expect("the base");
    let base = base.trim();
    let never = Interrupts::never();
    let layout = WorkerLayout::new(&runtime, JOB);
    let runner = older_worktrees(&layout.base());
    let checked = job::check_self_review_tree(&root, &layout, base, work_item, &runner, &never);
    Err(match checked {
        Ok(()) => return Ok(Value::None),
        Err(SelfReviewRefused::Claims(ClaimsError::Refused(it))) => {
            refused(ManagedStateRefused::CODE, it.message, it.evidence)
        }
        Err(SelfReviewRefused::Claims(ClaimsError::Raised(error))) => {
            ReviewError::Raised(crate::review::snapshot::raised(error)).into()
        }
        Err(SelfReviewRefused::Tree(TreeError::Refused(it))) => {
            refused(CodexTreeError::CODE, it.message, it.evidence)
        }
        Err(SelfReviewRefused::Tree(TreeError::Raised(error))) => ReviewError::Raised(error).into(),
        Err(SelfReviewRefused::Tree(TreeError::Interrupted)) => ReviewError::Interrupted.into(),
    })
}

fn fields(value: job::Fields) -> Value {
    Value::Dict(value)
}

fn of<'a>(record: &'a Value, keys: &[&str]) -> &'a Value {
    keys.iter().fold(record, |value, key| field(value, key))
}

/// The calls that run Git or write.
fn act(
    clock: &Stepping,
    name: &str,
    place_of: &Value,
    options: &Value,
    at: &dyn Fn(&str),
) -> Reply {
    let (root, runtime) = place(place_of)?;
    let mut record = on_disk(&runtime)?;
    let watched = Watched::new(options)?;
    let runners = |ceiling: &Path, fetch: bool| -> Box<Runner<'_>> {
        let run = watched.runner(ceiling, fetch);
        Box::new(move |argv| {
            at(&subcommand(argv));
            run(argv)
        })
    };
    let clock = Told {
        clock,
        at,
        scripts: RefCell::new(match field(options, "clock") {
            Value::None => [].iter(),
            scripts => items(scripts)?.iter(),
        }),
    };
    let never = Interrupts::never();
    let site = Site {
        managed_root: &root,
        runtime_root: &runtime,
        clock: &clock,
        interrupts: &never,
        runners: &runners,
    };
    let random = |bytes: usize| Ok("ab".repeat(bytes));
    let outcome = field(options, "outcome");
    let answer = match name {
        "judge" => {
            let roots = RuntimeRoots {
                read: &runtime,
                write: &runtime,
            };
            let when = Judged::CarriedBack;
            match job::judge_carry(&record, &root, roots, outcome, when, &never)? {
                Judgement::Ending(ending) => fields(ending),
                Judgement::Regenerate(ending) => dict(vec![("regenerate", fields(ending))]),
            }
        }
        "resolution" => fields(job::carry_resolution(&site, &record, outcome, &random)?),
        "complete" => {
            let digests = match of(&record, &["protocol", "script_sha256"]) {
                Value::Dict(digests) => digests.clone(),
                _ => Vec::new(),
            };
            let digests = digests
                .into_iter()
                .filter_map(|(key, digest)| match digest {
                    Value::Str(digest) => Some((key, digest)),
                    _ => None,
                })
                .collect();
            let set = job::carry_set_of(&record, &root).map_err(carry_failure)?;
            let done = job::complete_carry(&site, &mut record, &set, &digests);
            let first = match done {
                Ok(()) => ("landing", of(&record, &["codex_worker", "landing"]).clone()),
                Err(CarryFailure::Refused(refusal)) => {
                    let ending = job::carry_failure_fields(&record, &site, &refusal)?;
                    ("refused", fields(ending))
                }
                Err(failure) => return Err(carry_failure(failure)),
            };
            dict(vec![
                first,
                ("event_seq", field(&record, "event_seq").clone()),
                ("stage", of(&record, &["codex_carry", "stage"]).clone()),
            ])
        }
        "reconcile" => {
            let quiet = dict(vec![(
                "scan",
                Value::List(vec![Value::List(vec![]), Value::Bool(true)]),
            )]);
            let stated = match options.get("scan") {
                Some(_) => options,
                None => &quiet,
            };
            let scan = |record: &Value| scan(stated, record);
            let processes = JobProcesses {
                on: &job::Processes::system(),
                scan: &scan,
                guidance: &guidance,
            };
            let done = job::reconcile_codex_carry(&site, record, &processes, &random)?;
            let keys = [
                "status",
                "transition_verified",
                "observed_phase_after",
                "reconciliation_evidence",
                "event_seq",
            ];
            dict(keys.map(|key| (key, field(&done, key).clone())).to_vec())
        }
        "end_without" => {
            let found = job::end_without_carry_out(&site, &mut record)?;
            let found = found.map_or(Value::None, |found| {
                Value::List(vec![Value::Bool(found.is_refused), optional(found.clone)])
            });
            let landing = of(&record, &["codex_worker", "landing"]).clone();
            dict(vec![("found", found), ("landing", landing)])
        }
        other => wrong(other)?,
    };
    let is_plain = !field(options, "commands").truthy();
    Ok(if is_plain {
        answer
    } else {
        watched.answer(options, vec![("answer", answer)])
    })
}

fn facts(record: &Value) -> String {
    let facts: [&[&str]; 6] = [
        &["status"],
        &["codex_carry", "stage"],
        &["codex_worker", "landing", "outcome"],
        &["regeneration", "stage"],
        &["reconciliation_evidence", "code"],
        &["reconciliation_evidence", "reason"],
    ];
    let facts = facts.map(|keys| of(record, keys).clone());
    dumps(&Value::List(facts.to_vec())).expect("plain values")
}

fn shown(reply: Reply) -> Result<(&'static str, Value), BadRequest> {
    match reply {
        Ok(value) => Ok(("ok", value)),
        Err(Stop::Shown(kind, value)) => Ok((kind, value)),
        Err(Stop::Failure(failure)) => answered(Err(failure)),
    }
}

fn stops(clock: &Stepping, call: &[Value], options: &Value) -> Reply {
    let [name, place_of, call_options] = call else {
        return wrong("stops takes a call")?;
    };
    let (_, runtime) = place(place_of)?;
    let top = path(place_of)?.with_file_name("");
    let top_shown = top.display();
    let point = |label: &str| {
        let script = format!("cd '{top_shown}' && . ./lib.sh && point '{label}'");
        assert!(shell(&script).is_ok(), "the copy failed");
    };
    match shown(act(clock, text(name)?, place_of, call_options, &point))? {
        ("ok", _) => {}
        ("refused", refusal) => point(text(field(&refusal, "class"))?),
        (_, raised) => point(text(&raised)?.split(':').next().unwrap_or_default()),
    }
    point("the end");
    let points = std::fs::read_to_string(top.join("points")).expect("the points");
    std::fs::write(top.join("ended"), "").expect("a file of the scene");
    let empty = dict(vec![]);
    let after = options.get("after").unwrap_or(&empty);
    let mut lines = Vec::new();
    for (number, label) in points.lines().enumerate() {
        shell(&format!(
            "cd '{top_shown}' && rm -rf live && mv copies/{number} live"
        ))?;
        let before = on_disk(&runtime)?;
        let is_open = matches!(field(&before, "status"), Value::Str(it)
            if job::NON_TERMINAL_STATUSES.contains(&it.as_str()));
        if is_open {
            match shown(act(clock, "reconcile", place_of, after, &|_| ()))? {
                ("ok", _) => {}
                ("refused", refusal) => lines.push(format!(
                    "{}: {}",
                    text(field(&refusal, "class"))?,
                    text(field(&refusal, "message"))?
                )),
                (_, raised) => lines.push(text(&raised)?.to_owned()),
            }
        }
        let looked = shell(text(field(options, "look"))?)?;
        lines.push(format!(
            "{label} {} -> {} {}",
            facts(&before),
            facts(&on_disk(&runtime)?),
            text(&looked)?
        ));
    }
    Ok(string(lines.join("\n")))
}

fn call(clock: &Stepping, name: &str, args: &[Value]) -> Reply {
    Ok(match (name, args) {
        ("sh", [script]) => shell(text(script)?)?,
        ("start", [place_of, role, record]) => start(place_of, text(role)?, record)?,
        ("show", [place_of]) => {
            let (_, runtime) = place(place_of)?;
            let log = runtime.join(format!("jobs/{JOB}/events.jsonl"));
            let log = std::fs::read_to_string(log).unwrap_or_default();
            let events = log.lines().map(|line| loads(line).expect("an event"));
            let events = Value::List(events.collect());
            dict(vec![("record", on_disk(&runtime)?), ("events", events)])
        }
        ("worker_ran", [record]) => Value::Bool(job::carry_worker_ran(record)?),
        ("progress", [place_of]) => {
            let (root, runtime) = place(place_of)?;
            job::carry_progress(field(&on_disk(&runtime)?, "codex_carry"), &root)
        }
        ("route", [role, harness]) => {
            let route = ResolvedRoute {
                role: text(role)?.to_owned(),
                model: None,
                effort: None,
                single_agent: false,
                model_source: String::new(),
                effort_source: String::new(),
                harness: text(harness)?.to_owned(),
                harness_source: String::new(),
            };
            let is_carried = job::is_codex_apply_route(&route);
            Value::Bool(is_carried.map_err(|error| ReviewError::Raised(Raised::Refusal(error)))?)
        }
        ("lands", [role]) => Value::Bool(job::lands_commits(text(role)?)),
        ("check_tree", [place_of, work_item]) => check_tree(place_of, text(work_item)?)?,
        ("stops", [call, options]) => stops(clock, items(call)?, options)?,
        (name, [place_of, options]) => act(clock, name, place_of, options, &|_| ())?,
        _ => wrong(name)?,
    })
}

fn run(args: &Args) -> Result<Outcome, BadRequest> {
    let clock = Stepping::new()?;
    let mut answers = Vec::new();
    for request in items(args.required(0, "requests")?)? {
        let [name, args @ ..] = items(request)? else {
            return wrong("a call has a name");
        };
        let (kind, value) = shown(call(&clock, text(name)?, args))?;
        answers.push(dict(vec![(kind, value)]));
    }
    Ok(Outcome::Value(Value::List(answers)))
}
