//! The operation of whole steps: `jobstep.run`. Its argument is an object with the Controller's facts and
//! with `calls`, which are made one after the other in this process.
//! `rust/parity/components/controller/adapters/job_step_wrappers.py` is the Python side and describes the
//! object.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use workflow_core::clock::Clock;
use workflow_core::errors::WorkflowError;

use super::codex_worker_launch::limit;
use super::contract::dict;
use super::functional::strings;
use super::functional_run::{shell, tmp_roots};
use super::job_carry::older_worktrees;
use super::job_external::{interrupts, raised, read, repository, shown_hold, word_at, TOKEN};
use super::job_functional::{admitted, probe, routes};
use super::job_notify::{notifier, Server};
use super::job_plan::{caps, planning};
use super::job_record::{identity, opened, string, Given, Stepping};
use super::job_resume::os_text;
use super::{text, Args, BadRequest, Op, Outcome};
use crate::codex_build::{is_verified, record_verified};
use crate::codex_sandbox::StandIns;
use crate::decision::{phase_to_wire, Decision};
use crate::forge::{Forge, GhForge};
use crate::functional_review::Interpreter;
use crate::job::{
    self, MakeForge, Processes, Resuming, Step, StepError, StepHost, Stepped, Supervising, Tester,
    TesterHost, TesterProgram,
};
use crate::notify;
use crate::pynum::Num;
use crate::review::SYSTEM_PATH;
use crate::routing::{ResolvedRoute, RoutingOptions};
use crate::runtime;
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[("jobstep.run", run)];

/// The status of a side whose Controller was lost where the case says.
const STOPPED: i32 = 97;

fn now() -> f64 {
    1_767_323_045.0
}

fn now_ns() -> u64 {
    1_767_323_045_123_456_789
}

/// The clock of a case, at one of whose readings the Controller can be lost.
struct Losing<'a> {
    clock: Stepping,
    readings: Cell<i64>,
    /// The number of the reading.
    stop_at: Option<i64>,
    /// What the record of the first job then says: see the adapter.
    lost: Option<Given<'a>>,
    record: PathBuf,
}

impl Losing<'_> {
    fn is_lost(&self) -> bool {
        if Some(self.readings.get()) == self.stop_at {
            return true;
        }
        let Some(lost) = &self.lost else { return false };
        let record = read(self.record.clone());
        let Value::Dict(words) = lost.0 else {
            return false;
        };
        words.iter().all(|(place, word)| {
            let place: Vec<&str> = place.split('.').collect();
            *word == string(word_at(&record, &place))
        })
    }
}

impl Clock for Losing<'_> {
    fn now_unix_seconds(&self) -> i64 {
        self.readings.set(self.readings.get() + 1);
        if self.is_lost() {
            std::process::exit(STOPPED);
        }
        self.clock.now_unix_seconds()
    }
}

fn tester<'a>(given: &Given<'a>, key: &str) -> Result<TesterProgram<'a>, BadRequest> {
    let told = given.inner("tester").and_then(|tester| tester.inner(key));
    let told = told.ok_or_else(|| BadRequest(format!("no tester {key}")))?;
    Ok(TesterProgram {
        operator_home: told.path("operator_home")?,
        binary: told.text("binary")?,
    })
}

/// Puts the build of a case into the record of the verified ones.
fn admit(runtime_root: &Path, binary: &str) -> Result<(), BadRequest> {
    let wrong = |error: String| BadRequest(error);
    let found = is_verified(runtime_root, Path::new(binary), SYSTEM_PATH);
    let digest = found.map_err(|error| wrong(error.to_string()))?.digest;
    let digest = digest.ok_or_else(|| wrong("no digest".to_owned()))?;
    let written = record_verified(runtime_root, &digest, Vec::new());
    written.map_err(|error| wrong(error.to_string()))?;
    Ok(())
}

/// The object with both roots as text. The real paths are used beside it.
fn with_named_roots(given: &Value, root: &Path, runtime_root: &Path) -> Value {
    let mut named = given.clone();
    if let Value::Dict(fields) = &mut named {
        for (key, value) in fields {
            let path = match key.as_str() {
                "root" => root,
                "runtime_root" => runtime_root,
                _ => continue,
            };
            *value = string(path.to_string_lossy());
        }
    }
    named
}

fn run(args: &Args) -> Result<Outcome, BadRequest> {
    runtime::fix_token(TOKEN);
    let stated = Given(args.required(0, "given")?);
    let root = PathBuf::from(os_text(stated.value("root"))?);
    let runtime_root = PathBuf::from(os_text(stated.value("runtime_root"))?);
    let named = with_named_roots(stated.0, &root, &runtime_root);
    let given = &Given(&named);
    let interrupts = &interrupts(given)?;
    let ids = given.list("job_ids")?;
    let clock = Losing {
        clock: Stepping::new()?,
        readings: Cell::new(0),
        stop_at: given.number("stop_at")?,
        lost: given.inner("lost"),
        record: runtime_root.join(format!("jobs/{}.json", ids[0])),
    };
    let left = RefCell::new(ids.into_iter());
    let new_job_id = || {
        let id = left.borrow_mut().next();
        id.ok_or_else(|| WorkflowError::builtin("StopIteration", ""))
    };
    let mut repo = repository(given)?;
    repo.root = root;
    if given.is("no_protocol") {
        repo.target_protocol = None;
    }
    if let (Some(protocol), Some(release)) =
        (&mut repo.target_protocol, given.owned("protocol_release")?)
    {
        protocol.release = release;
    }
    let mut routes = routes(given.field("routes"))?;
    routes.config_source = given.owned("config_source")?;
    let routes = RoutingOptions::new(routes).map_err(|error| BadRequest(format!("{error:?}")))?;
    let caps = caps(given)?;
    let mut plan = planning(given, &repo, &routes, &caps, interrupts)?;
    plan.runtime_root = &runtime_root;
    if let Some(binary) = given.maybe("admit")? {
        admit(&runtime_root, binary)?;
    }
    let server = match given.is("notifier") {
        true => {
            let server = Arc::new(Server::default());
            notify::install(notifier(given, &server)?);
            Some(server)
        }
        false => None,
    };
    let identity = &identity(given)?;
    let processes = &Processes::system();
    let environment = &std::env::vars_os().collect();
    let tmp_roots = tmp_roots(given.value("tmp_roots"))?;
    let prefixes = given.list("prefixes")?;
    let prefixes: Vec<&Path> = prefixes.iter().map(Path::new).collect();
    let system_dirs = given.list("system_dirs")?;
    let system_dirs: Vec<&str> = system_dirs.iter().map(String::as_str).collect();
    let probed = given.value("probe");
    let probe = |_: &Path| probe(probed);
    let detach = given
        .field("drain_detach_seconds")
        .and_then(Num::from_value);
    let waits = RefCell::new(Vec::new());
    let on_wait = |code: &str, deadline: &str| {
        waits.borrow_mut().push(strings(&[code, deadline]));
    };
    let seconds = |key: &str| {
        let number = given.number(key)?.unwrap_or(0);
        u64::try_from(number).map_err(|error| BadRequest(error.to_string()))
    };
    let system_dir = given.path("system_dir")?;
    let any_gh = |repository: &str| Box::new(GhForge::new(repository, None)) as Box<dyn Forge>;
    let step = Step {
        plan,
        identity,
        clock: &clock,
        now,
        now_ns,
        new_job_id: &new_job_id,
        processes,
        timeout: limit(given.value("timeout"))?,
        drain_detach_seconds: detach.as_ref(),
        controller_settings: given.field("controller_settings"),
        auto_merge: !matches!(given.field("auto_merge"), Some(Value::Bool(false))),
        wait_seconds: seconds("wait_seconds")?,
        poll_seconds: seconds("poll_seconds")?,
        on_wait: Some(&on_wait),
        tester: Tester {
            claude: tester(given, "claude")?,
            codex: tester(given, "codex")?,
            timeout_seconds: 60,
            host_rerun: false,
        },
        host: StepHost {
            tester: TesterHost {
                stand_ins: StandIns {
                    interpreter: Interpreter {
                        python: given.text("python")?.as_ref(),
                        package_parent: given.path("package_parent")?,
                    },
                    prefixes: &prefixes,
                },
                tmp_roots: &tmp_roots,
                probe: Some(&probe),
                claude_system_dir: Some(system_dir),
                codex_system_dir: system_dir,
                codex_system_dirs: &system_dirs,
                real_home: Some(given.path("real_home")?),
                inherited_env: environment,
            },
            compose: None,
            review_system_dir: Some(system_dir),
            forge: given.is("any_gh").then_some(&any_gh as MakeForge),
            claims_git: Some(&older_worktrees),
        },
    };
    let on = Supervising {
        runtime_root: &runtime_root,
        root: &repo.root,
        generation: identity.generation.as_ref(),
        processes,
        drain_detach_seconds: detach.clone(),
        clock: &clock,
        now,
        interrupts,
    };
    let mut run = opened(given, identity, &clock)?;
    let mut answers = Vec::new();
    for call in given.items("calls")? {
        let Value::List(call) = call else {
            return Err(BadRequest("a call is no list".to_owned()));
        };
        let asked = &RefCell::new(Vec::new());
        let (name, more) = call.split_first().unwrap_or((&Value::None, &[]));
        let answer = match (text(name)?, more) {
            ("step", []) => {
                let mut gate = |route: &ResolvedRoute, provider: &'static str| {
                    let told = Value::List(vec![route.to_record(), string(provider)]);
                    asked.borrow_mut().push(told);
                    let answers = given.value("gate");
                    admitted(&Given(answers.get(provider).unwrap_or(answers)))
                };
                let has_budget = given.field("gate").is_some();
                let gate = has_budget.then_some(&mut gate as &mut job::UsageGate<'_>);
                match job::execute_step(&step, gate, run.as_mut()) {
                    Ok(Stepped::Record(record)) => dict(vec![("ok", record)]),
                    Ok(Stepped::NoAction(decision)) => shown_decision(&decision),
                    Ok(Stepped::Held(hold)) => dict(vec![("held", shown_hold(hold))]),
                    Err(error) => shown_error(error),
                }
            }
            ("resume", []) => {
                let resuming = Resuming {
                    on: Supervising {
                        drain_detach_seconds: detach.clone(),
                        ..on
                    },
                    drift: None,
                };
                let done = resuming.resume().map(Value::List);
                done.map_or_else(raised, |records| dict(vec![("ok", records)]))
            }
            ("acknowledge", [Value::Str(item), Value::Str(disposition)]) => {
                let done = job::acknowledge_milestone_binding(&on, item, disposition);
                done.map_or_else(raised, |record| dict(vec![("binding", record)]))
            }
            ("closed_out", [binding]) => {
                let done = job::closed_out_decision(binding);
                done.map_or_else(raised, |decision| shown_decision(&decision))
            }
            ("sh", [Value::Str(script)]) => {
                let done = shell(script);
                done.map_err(|_| BadRequest(format!("{script}: failed")))?
            }
            _ => return Err(BadRequest(format!("no call {call:?}"))),
        };
        let mut shown = vec![
            ("answer", answer),
            ("asked", Value::List(asked.take())),
            ("waits", Value::List(waits.take())),
        ];
        if let Some(server) = &server {
            server.open(true);
            notify::flush(None, false, interrupts);
            server.open(false);
            shown.push(("notified", Value::List(server.take())));
        }
        answers.push(dict(shown));
    }
    Ok(Outcome::Value(Value::List(answers)))
}

fn shown_decision(decision: &Decision) -> Value {
    let evidence = decision.evidence.iter().map(String::as_str);
    let action = decision.action.as_ref().map(|action| &action.command);
    let fields = vec![
        (
            "observed_phase",
            string(phase_to_wire(&decision.observed_phase)),
        ),
        ("evidence", strings(&evidence.collect::<Vec<_>>())),
        ("action", action.map_or(Value::None, string)),
        ("automatic", Value::Bool(decision.automatic)),
        ("declined", Value::Bool(decision.declined)),
        ("reason", string(&decision.reason)),
    ];
    dict(vec![("decision", dict(fields))])
}

fn shown_error(error: StepError) -> Value {
    match error {
        StepError::Job(error) => raised(error),
        StepError::Refused(error) => {
            let facts = vec![
                ("class", string(error.class)),
                ("message", string(error.message)),
                ("evidence", Value::Dict(error.evidence)),
            ];
            dict(vec![("refused", dict(facts))])
        }
        StepError::WaitInterrupted(wait) => {
            let told = [wait.message(), wait.code, wait.deadline].map(string);
            dict(vec![("wait_interrupted", Value::List(told.into()))])
        }
    }
}
