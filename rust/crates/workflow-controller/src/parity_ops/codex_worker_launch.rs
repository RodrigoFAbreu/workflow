//! The operation of the run of a Codex worker and of the rendering of its command:
//! `codex_worker_launch.run`, a list of `[NAME, ARG, ...]`.
//! `rust/parity/components/controller/adapters/codex_worker_launch_wrappers.py` is the Python side and
//! describes the values.

use workflow_platform::process::Interrupts;

use super::codex_sandbox::with_plan;
use super::contract::dict;
use super::functional::{answered, field, items, optional, optional_text, string, Answer};
use super::functional_run::path;
use super::review::optional_path;
use super::review_launch::{ended, started};
use super::{codex_tester, text, Args, BadRequest, Op, Outcome};
use crate::codex_worker::{self as cw, CodexWorkerPlan};
use crate::codex_worker_job::LaunchOptions;
use crate::codex_worker_sandbox::WorkerLayout;
use crate::command_files::render_command;
use crate::pynum::Num;
use crate::review::{LaunchResult, DEFAULT_EFFORT, DEFAULT_MODEL};
use crate::routing::ResolvedRoute;
use crate::value::Value;
use crate::worker::WorkerResult;

pub(super) const OPS: &[(&str, Op)] = &[("codex_worker_launch.run", calls)];

/// The model or the effort of a route: the default one when the call does not name it.
fn routed(launch: &Value, name: &str, default: &str) -> Result<Option<String>, BadRequest> {
    let default = Ok(Some(default.to_owned()));
    launch.get(name).map_or(default, optional_text)
}

pub(super) fn route(launch: &Value) -> Result<ResolvedRoute, BadRequest> {
    Ok(ResolvedRoute {
        role: String::new(),
        model: routed(launch, "model", DEFAULT_MODEL)?,
        effort: routed(launch, "effort", DEFAULT_EFFORT)?,
        single_agent: false,
        model_source: String::new(),
        effort_source: String::new(),
        harness: "codex".to_owned(),
        harness_source: String::new(),
    })
}

pub(super) fn limit(value: &Value) -> Result<Option<f64>, BadRequest> {
    if let Value::None = value {
        return Ok(None);
    }
    let number = Num::from_value(value).and_then(|number| number.to_f64().ok());
    let bad = || BadRequest(format!("expected seconds, not {value:?}"));
    number.map(Some).ok_or_else(bad)
}

/// The fields of a result, then those of its diagnosis.
fn shown(result: WorkerResult) -> LaunchResult {
    let mut out = LaunchResult::default();
    let code = |code: i32| Value::int(code.into());
    out.set("outcome", string(result.outcome));
    out.set("returncode", result.returncode.map_or(Value::None, code));
    for (name, value) in result.fields {
        out.set(name, value);
    }
    out.set("stdout", string(result.stdout));
    out.set("stderr", string(result.stderr));
    out.set("raw_json", result.raw_json.unwrap_or(Value::None));
    let seen = result.owned_processes_seen.unwrap_or(Value::None);
    out.set("owned_processes_seen", seen);
    if let Some(Value::Dict(diagnosis)) = result.stream_diagnosis {
        for (name, value) in diagnosis {
            out.set(&format!("diagnosis.{name}"), value);
        }
    }
    out
}

fn launch(given: &Value, interrupts: &Interrupts) -> Answer {
    let mut spawned = 0;
    let mut on_spawn = |pid: i32, pgid: i32| {
        spawned += i64::from(pid == pgid);
        started(given)
    };
    let route = route(field(given, "launch"))?;
    let timeout = limit(field(given, "timeout"))?;
    let cwd = optional_path(field(given, "cwd"))?;
    let prompt = optional_text(field(given, "prompt"))?;
    let mut out = LaunchResult::default();
    let mut done = Ok(());
    with_plan(given, |build| {
        let job_id = text(field(given, "job"))?;
        let own = WorkerLayout::new(build.runtime_root, job_id).worktree();
        let plan = CodexWorkerPlan {
            task: text(field(given, "task"))?,
            prompt: prompt.as_deref(),
            binary: text(field(given, "binary"))?,
            stand_ins: build.stand_ins,
            inherited_env: build.inherited,
            real_home: build.real_home,
            system_dirs: build.system_dirs,
            system_dir: build.system_dir,
            interrupts,
        };
        let options = LaunchOptions {
            runtime_root: build.runtime_root,
            job_id,
            operator_home: build.operator_home,
            cwd: cwd.as_deref().unwrap_or(&own),
            timeout,
            on_spawn: &mut on_spawn,
            route: &route,
            workflow_metadata: field(given, "workflow_metadata").truthy(),
        };
        match cw::launch_codex_worker(&plan, options) {
            Ok(result) => out = shown(result),
            Err(error) => done = Err(error.into()),
        }
        Ok(Value::None)
    })?;
    ended(done, spawned, &out)
}

fn classify(args: &[Value]) -> Answer {
    let any = |index: usize| args.get(index).unwrap_or(&Value::None);
    let (ran, scan) = (codex_tester::ran(any(0))?, codex_tester::scan(any(1))?);
    let timeout = limit(any(3))?.unwrap_or(f64::INFINITY);
    let (outcome, subtype, detail) = cw::classify(&ran, &scan, text(any(2))?, timeout);
    Ok(Value::List(vec![
        string(outcome),
        string(subtype),
        string(detail),
    ]))
}

fn render(args: &[Value]) -> Answer {
    let any = |index: usize| args.get(index).unwrap_or(&Value::None);
    let found = render_command(text(any(0))?, text(any(1))?, &path(any(2))?)?;
    Ok(dict(vec![
        ("name", string(found.name)),
        ("prompt", string(found.prompt)),
        ("description", string(found.description)),
        ("argument_hint", string(found.argument_hint)),
        ("state_writer", Value::Bool(found.state_writer)),
        ("review_subject", optional(found.review_subject)),
    ]))
}

fn constants() -> Value {
    dict(vec![
        ("SUBTYPE_SUCCESS", string(cw::SUBTYPE_SUCCESS)),
        ("SUBTYPE_TIMEOUT", string(cw::SUBTYPE_TIMEOUT)),
        ("SUBTYPE_SIGNAL", string(cw::SUBTYPE_SIGNAL)),
        ("SUBTYPE_LIMIT", string(cw::SUBTYPE_LIMIT)),
        ("SUBTYPE_EXIT", string(cw::SUBTYPE_EXIT)),
        ("SUBTYPE_NO_MESSAGE", string(cw::SUBTYPE_NO_MESSAGE)),
        ("SUBTYPE_BREACH", string(cw::SUBTYPE_BREACH)),
    ])
}

fn calls(args: &Args) -> Result<Outcome, BadRequest> {
    let mut last = Default::default();
    let interrupts = Interrupts::never();
    let mut answers = Vec::new();
    for request in items(args.required(0, "requests")?)? {
        let [name, args @ ..] = items(request)? else {
            return Err(BadRequest("a call has a name".to_owned()));
        };
        let any = |index: usize| args.get(index).unwrap_or(&Value::None);
        let answer = match text(name)? {
            "launch" => launch(any(0), &interrupts),
            "classify" => classify(args),
            "render" => render(args),
            "constants" => Ok(constants()),
            name => codex_tester::call(name, args, &mut last, &interrupts),
        };
        answers.push(dict(vec![answered(answer)?]));
    }
    Ok(Outcome::Value(Value::List(answers)))
}
