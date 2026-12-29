//! The operation of the job of a review by Codex: `jobcodexreview.run`, a list of `[NAME, ARG, ...]`.
//! `rust/parity/components/controller/adapters/job_codex_review_wrappers.py` is the Python side and
//! describes the calls.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use workflow_platform::process::Interrupts;

use super::codex_review_role::{interrupts_of, real, result_of, scripted, thrown};
use super::codex_worker_launch::limit;
use super::contract::dict;
use super::functional::{answered, field, items, optional_text, raw, string, Answer, Failure};
use super::functional_run::{path, shell};
use super::job_codex::{guidance, scan, Told};
use super::job_notify::{notifier, Server};
use super::job_record::{identity, opened, Given, Stepping};
use super::{codex_tester, text, Args, BadRequest, Op, Outcome};
use crate::codex_review_role::{self as role, Ending};
use crate::codex_worker_job::LaunchOptions;
use crate::codex_worker_sandbox::WorkerLayout;
use crate::functional_review::ReviewError as Raising;
use crate::job::{
    self, Accounts, CodexReview, EndReadings, JobError, JobProcesses, RuntimeRoots, Site,
    UsageTicker,
};
use crate::notify;
use crate::routing::ResolvedRoute;
use crate::runtime;
use crate::value::{dumps, Value};
use crate::worker::WorkerResult;

pub(super) const OPS: &[(&str, Op)] = &[("jobcodexreview.run", run)];

const CODES: [&str; 11] = [
    role::NOT_STARTED,
    role::WORKER_FAILED,
    role::REFUSED,
    role::STATE_IDENTITY_CHANGED,
    role::RELEASE_CHANGED,
    role::RECORD_REFUSED,
    role::RECORD_PENDING,
    role::RECORDED,
    role::NOT_RECORDED,
    role::RECORD_INTERRUPTED,
    role::OPERATOR_ABANDONED,
];

type At<'a> = &'a dyn Fn(&str);

fn route(value: &Value) -> Result<ResolvedRoute, BadRequest> {
    Ok(ResolvedRoute {
        role: text(field(value, "role"))?.to_owned(),
        model: optional_text(field(value, "model"))?,
        effort: optional_text(field(value, "effort"))?,
        single_agent: false,
        model_source: "role_default".to_owned(),
        effort_source: "role_default".to_owned(),
        harness: text(field(value, "harness"))?.to_owned(),
        harness_source: "explicit".to_owned(),
    })
}

/// For each `[ROLE, HARNESS]`, whether it is a review by Codex, and whether it is a step of the
/// implementer.
fn routes(pairs: &Value) -> Answer {
    let one = |pair: &Value| -> Answer {
        let [role, harness] = items(pair)? else {
            return Err(BadRequest("a route is [ROLE, HARNESS]".to_owned()).into());
        };
        let given = dict(vec![("role", role.clone()), ("harness", harness.clone())]);
        let route = route(&given)?;
        let tests = [job::is_codex_review_route, job::is_codex_implement_route];
        let found = tests.map(|test| match test(&route) {
            Ok(found) => Value::Bool(found),
            Err(JobError::Refused(error)) => string(error.kind.class_name()),
            Err(_) => string("raised"),
        });
        Ok(Value::List(found.to_vec()))
    };
    let found: Answer<Vec<Value>> = items(pairs)?.iter().map(one).collect();
    Ok(Value::List(found?))
}

fn on_disk(runtime_root: &Path) -> Result<Value, BadRequest> {
    let file = runtime_root.join("jobs/job1.json");
    job::read_job_record(&file).ok_or_else(|| BadRequest("no record".to_owned()))
}

/// The ending of a review as the case states it.
fn ending(value: &Value) -> Result<Ending, BadRequest> {
    let code = text(field(value, "code"))?;
    let code = CODES.into_iter().find(|known| *known == code);
    Ok(Ending {
        code: code.ok_or_else(|| BadRequest("no such ending".to_owned()))?,
        cause: field(value, "cause").clone(),
        worker: None,
        evidence: match field(value, "evidence") {
            Value::Dict(evidence) => evidence.clone(),
            _ => Vec::new(),
        },
    })
}

/// The worker of a case: a process, a final message, a script and the result that the case names.
fn stand_in(given: &Value, options: LaunchOptions, at: At) -> Answer<WorkerResult> {
    let mut pid = None;
    if field(given, "spawned") != &Value::Bool(false) {
        let printed = shell(SPAWN)?;
        let printed = text(&printed)?.trim().to_owned();
        let number = printed.parse();
        let number = number.map_err(|_| BadRequest(format!("no process id: {printed}")))?;
        pid = Some(printed);
        (options.on_spawn)(number, number).map_err(Raising::from)?;
    }
    at("the worker runs");
    if let Some(message) = given.get("message") {
        let layout = WorkerLayout::new(options.runtime_root, options.job_id);
        let written = std::fs::write(layout.last_message(), raw(message)?);
        written.map_err(|error| BadRequest(error.to_string()))?;
    }
    let done = scripted(given);
    if let Some(pid) = pid.filter(|_| !field(given, "stays").truthy()) {
        shell(&format!("kill -9 -{pid}"))?;
    }
    done?;
    at("the worker has ended");
    Ok(result_of(field(given, "result"))?)
}

/// A group of its own that waits, and its id.
const SPAWN: &str = "setsid sleep 300 > /dev/null 2>&1 < /dev/null & p=$!; n=0; \
    while [ \"$(cat /proc/$p/comm)\" != sleep ] || [ \"$(cut -d' ' -f5 /proc/$p/stat)\" != $p ]; do \
    n=$((n+1)); [ $n -lt 500 ] || exit 1; sleep 0.01; done; echo $p";

struct Scene<'i> {
    clock: Stepping,
    interrupts: &'i Interrupts,
    server: Option<Arc<Server>>,
}

/// The folders of a call.
struct Folders {
    root: PathBuf,
    runtime_root: PathBuf,
}

impl Folders {
    fn of(given: &Value) -> Result<Self, BadRequest> {
        Ok(Folders {
            root: path(field(given, "root"))?,
            runtime_root: path(field(given, "runtime_root"))?,
        })
    }
}

impl Scene<'_> {
    fn call(&mut self, name: &str, args: &[Value]) -> Answer {
        let given = args.first().unwrap_or(&Value::None);
        match name {
            "sh" => shell(text(given)?),
            "admit" => codex_tester::call(name, args, &mut Default::default(), self.interrupts),
            "routes" => routes(given),
            "notifier" => {
                let server = Arc::new(Server::default());
                notify::install(notifier(&Given(given), &server)?);
                self.server = Some(server);
                Ok(Value::None)
            }
            "fields" => self.fields(given),
            "stops" => self.stops(given),
            name => {
                let answer = self.act(name, given, &|_| ());
                let Some(server) = &self.server else {
                    return answer;
                };
                server.open(true);
                notify::flush(None, false, &Interrupts::never());
                server.open(false);
                let requests = Value::List(server.take());
                Ok(dict(vec![("answer", answer?), ("notified", requests)]))
            }
        }
    }

    fn fields(&self, given: &Value) -> Answer {
        let folders = Folders::of(given)?;
        let record = match field(given, "record") {
            Value::None => on_disk(&folders.runtime_root)?,
            record => record.clone(),
        };
        let roots = RuntimeRoots {
            read: &folders.runtime_root,
            write: &folders.runtime_root,
        };
        let ending = ending(field(given, "ending"))?;
        let root = &folders.root;
        let fields = job::codex_review_fields(&ending, &record, root, roots, self.interrupts)?;
        Ok(Value::Dict(fields))
    }

    /// Runs or reconciles the job whose record is on disk.
    fn act(&self, name: &str, given: &Value, at: At) -> Answer {
        let folders = Folders::of(given)?;
        let clock = Told {
            clock: &self.clock,
            at,
            scripts: RefCell::new(match field(given, "clock") {
                Value::None => [].iter(),
                scripts => items(scripts)?.iter(),
            }),
        };
        let runtime_root = &folders.runtime_root;
        let site = Site::new(&folders.root, runtime_root, &clock, self.interrupts);
        let record = match field(given, "record") {
            Value::None => on_disk(runtime_root)?,
            record => record.clone(),
        };
        match name {
            "run" => self.review(&site, record, given, at),
            "reconcile" => {
                let scan = |record: &Value| scan(given, record);
                let processes = JobProcesses {
                    on: &job::Processes::system(),
                    scan: &scan,
                    guidance: &guidance,
                };
                let done = job::reconcile_codex_review(&site, &record, &processes)?;
                Ok(field(&done, "status").clone())
            }
            other => Err(BadRequest(format!("no call {other}")).into()),
        }
    }

    fn review(&self, site: &Site, record: Value, given: &Value, at: At) -> Answer {
        let runtime_root = site.runtime_root;
        let stated = Given(given);
        let mut run = match given.get("run") {
            None => None,
            Some(_) => opened(&stated, &identity(&stated)?, site.clock)?,
        };
        if let Some(run) = &mut run {
            run.job_started("job1");
        }
        let operator_home = path(field(given, "operator"))?;
        let state_identity = match given.get("state_identity") {
            None => optional_text(field(field(&record, "protocol"), "state_identity"))?,
            Some(stated) => optional_text(stated)?,
        };
        let brief = optional_text(field(given, "brief"))?;
        let route = route(field(&record, "worker_route"))?;
        let review = CodexReview {
            site,
            route: &route,
            state_identity: state_identity.as_deref(),
            operator_home: &operator_home,
            timeout: limit(field(given, "timeout"))?,
            brief: brief.as_deref(),
        };
        let usage_now = limit(field(given, "usage_now"))?;
        let ticker = match usage_now {
            None => None,
            Some(now) => {
                let token = field(field(&record, "usage"), "token");
                let seconds = job::reservation_seconds(&record);
                Some(UsageTicker::new(
                    runtime_root,
                    token,
                    &seconds,
                    move || now,
                )?)
            }
        };
        let mut launch = |task: &str, prompt: &str, options: LaunchOptions| {
            let done = match field(given, "real") {
                Value::None => stand_in(field(given, "launch"), options, at),
                programs => real(programs, task, prompt, options),
            };
            done.map_err(thrown)
        };
        let done = job::run_codex_review(&review, run.as_mut(), record, ticker, &mut launch);
        let Some(now) = usage_now else {
            return Ok(field(&done?.record, "status").clone());
        };
        // As the step does it that the job belongs to.
        let next = Cell::new(now);
        let now = || next.replace(next.get() + 1.0);
        let accounts = Accounts {
            runtime_root,
            now: &now,
            clock: site.clock,
        };
        let statuses = job::TERMINAL_STATUSES;
        let none = EndReadings {
            end: &Value::None,
            first: &Value::None,
        };
        let ended = match done {
            Ok(ended) => ended,
            Err(error) => {
                if let Ok(record) = on_disk(runtime_root) {
                    let _ = accounts.account(record, none, &statuses);
                }
                return Err(error.into());
            }
        };
        let first = dict(vec![]);
        let readings = match &ended.readings {
            None => none,
            Some(end) => EndReadings { end, first: &first },
        };
        let record = accounts.account(ended.record, readings, &statuses)?;
        Ok(field(&record, "status").clone())
    }

    fn stops(&self, given: &Value) -> Answer {
        let folders = Folders::of(given)?;
        let points = RefCell::new(Vec::new());
        let at = |label: &str| {
            let number = points.borrow().len();
            let script = format!("mkdir -p copies/{number} && cp -a target rt copies/{number}");
            assert!(shell(&script).is_ok(), "the copy failed");
            points.borrow_mut().push(label.to_owned());
        };
        let failed = |failure: Failure| -> Result<Option<String>, BadRequest> {
            Ok(match answered(Err(failure))? {
                ("refused", refusal) => Some(text(field(&refusal, "class"))?.to_owned()),
                (_, raised) => Some(text(&raised)?.to_owned()),
            })
        };
        if let Err(failure) = self.act("run", given, &at) {
            at(&failed(failure)?.unwrap_or_default());
        }
        at("the end");
        let look = || shell(text(field(given, "look"))?);
        let mut lines = vec![text(&look()?)?.to_owned()];
        for (number, label) in points.take().iter().enumerate() {
            shell(&format!("rm -rf target rt && mv copies/{number}/* ."))?;
            let record = on_disk(&folders.runtime_root)?;
            let status = field(&record, "status").clone();
            let stage = field(field(&record, "codex_review"), "stage").clone();
            let before = dumps(&Value::List(vec![status.clone(), stage]));
            let mut line = format!("{label} {}", before.expect("plain values"));
            let open = [string(job::STATUS_LAUNCHED), string(job::STATUS_COMPLETED)];
            if open.contains(&status) {
                if let Err(failure) = self.act("reconcile", given, &|_| ()) {
                    line += &format!(" {}", failed(failure)?.unwrap_or_default());
                }
            }
            lines.push(format!("{line} -> {}", text(&look()?)?));
        }
        Ok(string(lines.join("\n")))
    }
}

fn run(args: &Args) -> Result<Outcome, BadRequest> {
    runtime::fix_token("0123456789abcdef");
    let requests = items(args.required(0, "requests")?)?;
    let interrupts = interrupts_of(requests)?;
    let mut scene = Scene {
        clock: Stepping::new()?,
        interrupts: &interrupts,
        server: None,
    };
    let mut answers = Vec::new();
    for request in requests {
        let [name, args @ ..] = items(request)? else {
            return Err(BadRequest("a call has a name".to_owned()));
        };
        answers.push(dict(vec![answered(scene.call(text(name)?, args))?]));
    }
    Ok(Outcome::Value(Value::List(answers)))
}
