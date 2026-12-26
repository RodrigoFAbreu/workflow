//! The operation of the job that runs the functional tester: `jobfunctional.call`. Its first argument
//! names the function and its second one is an object with all that the function gets.
//! `rust/parity/components/controller/adapters/job_functional_wrappers.py` is the Python side and
//! describes the object.

use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;

use super::contract::dict;
use super::functional::field;
use super::functional_run::tmp_roots;
use super::job_external::{
    count_of_events, decision, hold, interrupts, one_id, place_of_token, raised, read, repository,
    shown_hold, view, word_at, Watched, TOKEN,
};
use super::job_record::{identity, opened, pre_state, string, Given};
use super::review_run::environment;
use super::{text, Args, BadRequest, Op, Outcome};
use crate::codex_build::{is_verified, record_verified};
use crate::codex_sandbox::StandIns;
use crate::functional_review::{self as fr, Interpreter, ReviewError};
use crate::job::{
    self, FunctionalStep, JobError, Tested, Tester, TesterHost, TesterProgram, Writer,
};
use crate::review::SYSTEM_PATH;
use crate::route_select::Admission;
use crate::routing::{
    validate_routing_mapping, ResolvedRoute, RouteOverrides, RoutingOptions, UnknownKeys,
};
use crate::runtime::{self, Raised};
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[("jobfunctional.call", call)];

fn call(args: &Args) -> Result<Outcome, BadRequest> {
    runtime::fix_token(TOKEN);
    let name = text(args.required(0, "name")?)?;
    let given = &Given(args.required(1, "given")?);
    let repo = repository(given)?;
    let item = view(given)?;
    let decision = match decision(given, &repo, item.as_ref()) {
        Ok(decision) => decision,
        Err(error) => return Ok(error.into()),
    };
    let is_automated = given.is("automated");
    let interrupts = interrupts(given)?;
    match name {
        "applies" => {
            let applies = job::functional_applies(&decision, is_automated);
            return Ok(Outcome::Value(Value::Bool(applies)));
        }
        "forecast" => {
            let root = given.path("runtime_root")?;
            let item = item.as_ref();
            let found =
                job::functional_forecast(root, &repo, item, &decision, is_automated, &interrupts);
            return Ok(Outcome::Value(match found {
                Ok(found) => found.unwrap_or(Value::None),
                Err(error) => refused(error),
            }));
        }
        "run" => {}
        name => return Err(BadRequest(format!("no function {name}"))),
    }

    let clock = Watched::new(given, seen_of_test)?;
    let identity = identity(given)?;
    let pre_state = pre_state(given)?;
    let mut run = opened(given, &identity, &clock)?;
    let runtime_root = given.path("runtime_root")?;
    if let Some(binary) = given.maybe("admit")? {
        let found = is_verified(runtime_root, Path::new(binary), SYSTEM_PATH);
        let found = found.map_err(|error| BadRequest(error.to_string()))?;
        let digest = found
            .digest
            .ok_or_else(|| BadRequest("no digest".to_owned()))?;
        record_verified(runtime_root, &digest, Vec::new())
            .map_err(|error| BadRequest(error.to_string()))?;
    }
    let of = |key: &str| {
        let told = given.inner("tester").and_then(|tester| tester.inner(key));
        told.ok_or_else(|| BadRequest(format!("no tester {key}")))
    };
    let (claude, codex) = (of("claude")?, of("codex")?);
    let seconds = given.number("timeout_seconds")?;
    let seconds = seconds.and_then(|seconds| u32::try_from(seconds).ok());
    let tester = Tester {
        claude: TesterProgram {
            operator_home: claude.path("operator_home")?,
            binary: claude.text("binary")?,
        },
        codex: TesterProgram {
            operator_home: codex.path("operator_home")?,
            binary: codex.text("binary")?,
        },
        timeout_seconds: seconds.ok_or_else(|| BadRequest("no timeout_seconds".to_owned()))?,
        host_rerun: given.is("host_rerun"),
    };
    let routes = routes(given.field("routes"))?;
    let new_job_id = one_id(given.text("job_id")?);
    let inherited_env = environment(given.value("inherited_env"))?;
    let tmp_roots = tmp_roots(given.value("tmp_roots"))?;
    let prefixes = given.list("prefixes")?;
    let prefixes: Vec<&Path> = prefixes.iter().map(Path::new).collect();
    let system_dirs = given.list("system_dirs")?;
    let system_dirs: Vec<&str> = system_dirs.iter().map(String::as_str).collect();
    let probed = given.value("probe");
    let probe = |_: &Path| probe(probed);
    let step = FunctionalStep {
        writer: Writer {
            runtime_root,
            repo: &repo,
            identity: &identity,
            clock: &clock,
        },
        work_item: item
            .as_ref()
            .ok_or_else(|| BadRequest("no item".to_owned()))?,
        decision: &decision,
        pre_state: &pre_state,
        tester,
        routes: &routes,
        preflight_events: &given.list("preflight_events")?,
        controller_settings: given.field("controller_settings"),
        lifecycle_lock: given.path("lock")?,
        config_source: given.text("config_source")?,
        new_job_id: &new_job_id,
        now: || 1_767_323_045.0,
        now_ns: || 1_767_323_045_123_456_789,
        host: TesterHost {
            stand_ins: StandIns {
                interpreter: Interpreter {
                    python: given.text("python")?.as_ref(),
                    package_parent: given.path("package_parent")?,
                },
                prefixes: &prefixes,
            },
            tmp_roots: &tmp_roots,
            probe: Some(&probe),
            claude_system_dir: Some(given.path("system_dir")?),
            codex_system_dir: given.path("system_dir")?,
            codex_system_dirs: &system_dirs,
            real_home: Some(given.path("real_home")?),
            inherited_env: &inherited_env,
        },
        interrupts: &interrupts,
    };
    let mut asked = Vec::new();
    let answers = given.field("gate");
    let mut gate = |route: &ResolvedRoute, provider: &'static str| {
        asked.push(Value::List(vec![route.to_record(), string(provider)]));
        let answers = answers.unwrap_or(&Value::None);
        let answer = Given(answers.get(provider).unwrap_or(answers));
        admitted(&answer)
    };
    let gate = answers
        .is_some()
        .then_some(&mut gate as &mut job::UsageGate<'_>);
    let done = match job::run_functional_job(&step, gate, run.as_mut()) {
        Ok(Tested::Record(record)) => dict(vec![("record", record)]),
        Ok(Tested::Held(hold)) => dict(vec![("held", shown_hold(hold))]),
        Err(error) => refused(error),
    };
    let told = vec![("ended", done), ("asked", Value::List(asked))];
    Ok(Outcome::Value(clock.told(told, given)?))
}

/// What the budget of the case answers.
pub(super) fn admitted(answer: &Given) -> job::Result<Admission<job::UsageHold>> {
    let error = |message: String| JobError::Raised(WorkflowError::builtin("ValueError", message));
    let wrong = |found: BadRequest| error(found.0);
    if let Some(Value::Str(message)) = answer.field("error") {
        return Err(error(message.clone()));
    }
    Ok(match answer.inner("hold") {
        Some(held) => Admission::Hold(hold(&held).map_err(wrong)?),
        None => Admission::Token(answer.owned("token").map_err(wrong)?),
    })
}

/// The routes under a routing file with this content.
pub(super) fn routes(config: Option<&Value>) -> Result<RoutingOptions, BadRequest> {
    let config = config.map(|config| {
        validate_routing_mapping(config, "routes", "", true, UnknownKeys::Refuse)
            .map(|(config, _)| config)
            .map_err(|error| BadRequest(error.to_string()))
    });
    Ok(RoutingOptions {
        overrides: RouteOverrides {
            config: config.transpose()?,
            ..RouteOverrides::default()
        },
        ..RoutingOptions::default()
    })
}

fn refused(error: ReviewError) -> Value {
    raised(match error {
        ReviewError::Refused(refusal) => {
            let shown = dict(vec![
                ("class", string(refusal.kind.class_name())),
                ("message", string(&refusal.message)),
                ("evidence", Value::Dict(refusal.evidence)),
            ]);
            return dict(vec![("refused", shown)]);
        }
        ReviewError::Raised(Raised::Refusal(error)) => JobError::Refused(error),
        ReviewError::Raised(Raised::Exception(error)) => JobError::Raised(error),
        ReviewError::Interrupted => JobError::Interrupted,
    })
}

/// A host that is fit, or not.
pub(super) fn probe(told: &Value) -> fr::Result<()> {
    match (field(told, "refused"), field(told, "error")) {
        (Value::Str(message), _) => Err(fr::Refusal {
            kind: fr::RefusalKind::TesterUnavailable,
            message: message.clone(),
            evidence: Vec::new(),
        }
        .into()),
        (_, Value::Str(message)) => {
            Err(WorkflowError::builtin("ValueError", message.clone()).into())
        }
        _ => Ok(()),
    }
}

/// What a stop now would leave.
fn seen_of_test(runtime: &Path, id: &str) -> String {
    let record = read(runtime.join(format!("jobs/{id}.json")));
    let names = |folder: PathBuf| {
        let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
        entries.map(|entry| entry.file_name().to_string_lossy().into_owned())
    };
    let given = names(runtime.join(format!("jobs/{id}")))
        .filter(|name| name.starts_with("functional-evidence-"))
        .count();
    format!(
        "{} launched={} process={} outcome={} accounting={} reserved={} events={} given={given} sandboxes={}",
        word_at(&record, &["status"]),
        word_at(&record, &["functional", "launched"]),
        word_at(&record, &["worker_process"]),
        word_at(&record, &["functional", "outcome"]),
        word_at(&record, &["usage", "accounting"]),
        place_of_token(runtime),
        count_of_events(runtime, id),
        names(runtime.join("functional")).count(),
    )
}
