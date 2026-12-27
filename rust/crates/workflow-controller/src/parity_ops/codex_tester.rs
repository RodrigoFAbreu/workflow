//! The operation of the run of the functional tester as Codex and of the commands that verify a build:
//! `codex_tester.run`, a list of `[NAME, ARG, ...]`.
//! `rust/parity/components/controller/adapters/codex_tester_wrappers.py` is the Python side and
//! describes the values.

use workflow_platform::process::Interrupts;

use super::codex_sandbox::with_plan;
use super::contract::{dict, list};
use super::functional::{answered, field, items, number, optional_text, raw, string, Answer};
use super::functional_run::{self, path, Kept};
use super::review_launch::{ended, started};
use super::review_run::seconds;
use super::{text, verify_command, Args, BadRequest, Op, Outcome};
use crate::codex_bridge::{self, Bridge};
use crate::codex_build::{is_verified, record_verified};
use crate::codex_sandbox::BuildPlan;
use crate::codex_tester::{self as ct, CodexFunctionalPlan, TesterRun};
use crate::functional_review::{self as fr, Candidate, Flow};
use crate::review::{self, LaunchResult, RolloutScan, RunResult, SYSTEM_PATH};
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[("codex_tester.run", calls)];

fn candidate(given: &Value, interrupts: &Interrupts) -> Answer<(Candidate, Vec<Flow>)> {
    let repo = path(field(given, "repo"))?;
    let candidate = fr::capture_candidate(&repo, "HEAD", Some("main"), interrupts)?;
    let flows = fr::candidate_flows(&candidate, interrupts)?;
    Ok((candidate, flows))
}

fn launch(given: &Value, last: &mut LaunchResult, interrupts: &Interrupts) -> Answer {
    let (candidate, flows) = candidate(given, interrupts)?;
    let mut spawned = 0;
    let mut on_spawn = |pid: i32, pgid: i32| {
        spawned += i64::from(pid == pgid);
        started(given)
    };
    *last = LaunchResult::default();
    let mut done = Ok(());
    with_plan(given, |plan| {
        let plan = CodexFunctionalPlan {
            candidate: &candidate,
            flows: &flows,
            runtime_root: plan.runtime_root,
            job_id: text(field(given, "job"))?,
            work_item_id: text(field(given, "item"))?,
            operator_home: plan.operator_home,
            binary: text(field(given, "binary"))?,
            launch: plan.launch,
            timeout: seconds(field(given, "timeout"))?,
            stand_ins: plan.stand_ins,
            inherited_env: plan.inherited,
            real_home: plan.real_home,
            system_dirs: plan.system_dirs,
            system_dir: plan.system_dir,
            interrupts,
        };
        done = ct::launch_codex_functional(&plan, Some(&mut on_spawn), last);
        Ok(Value::None)
    })?;
    ended(done, spawned, last)
}

/// Changes the parts of a bridge that `change` names.
fn changed(bridge: &mut Bridge, change: &Value) -> Result<(), BadRequest> {
    let built = &mut bridge.built;
    let given = |name: &str| optional_text(field(change, name));
    if let Some(binary) = given("recorded")? {
        built.binary = binary.into();
    }
    if let Some(argument) = given("argument")? {
        built.argv.push(argument.into());
    }
    if let Some(model) = given("model")? {
        built.model = model.to_owned();
    }
    if let Some(effort) = given("effort")? {
        built.effort = effort.to_owned();
    }
    if let Some(config) = given("config")? {
        built.config_text = config.to_owned();
    }
    if let Some(roots) = change.get("roots") {
        built.roots = list(roots)?.into_iter().map(Into::into).collect();
    }
    Ok(())
}

fn run_tester(given: &Value, interrupts: &Interrupts) -> Answer {
    let (candidate, flows) = candidate(given, interrupts)?;
    let mut spawned = 0;
    let mut on_spawn = |pid: i32, pgid: i32| {
        spawned += i64::from(pid == pgid);
        started(given)
    };
    let mut out = LaunchResult::default();
    let mut done = Ok(());
    with_plan(given, |plan: &BuildPlan| {
        let item = text(field(given, "item"))?;
        let mut bridge = codex_bridge::build_bridge(&candidate, item, plan, interrupts)?;
        changed(&mut bridge, field(given, "change"))?;
        if let Value::Str(script) = field(given, "before") {
            functional_run::shell(script)?;
        }
        let run = TesterRun {
            binary: plan.binary,
            operator_home: plan.operator_home,
            timeout: seconds(field(given, "timeout"))?,
            system_dir: plan.system_dir,
            interrupts,
        };
        match ct::run_tester(&bridge, &flows, &run, Some(&mut on_spawn)) {
            Ok(result) => out = result,
            Err(error) => done = Err(error),
        }
        Ok(Value::None)
    })?;
    ended(done, spawned, &out)
}

/// The end of a run, as a call of `classify` gives it.
pub(super) fn ran(given: &Value) -> Result<RunResult, BadRequest> {
    let output = |name: &str| given.get(name).map_or(Ok(Vec::new()), raw);
    Ok(RunResult {
        exit_code: Some(number(field(given, "exit"))? as i32),
        timed_out: field(given, "timed_out").truthy(),
        stdout: output("out")?,
        stderr: output("err")?,
        pid: 1,
        pgid: 1,
    })
}

pub(super) fn scan(given: &Value) -> Result<RolloutScan, BadRequest> {
    Ok(RolloutScan {
        limit: field(given, "limit").truthy(),
        limit_error: field(given, "limit_error").truthy(),
        limit_detail: optional_text(field(given, "limit_detail"))?,
        ..RolloutScan::default()
    })
}

fn classify(given: &Value, found: &Value, message: &str, timeout: &Value) -> Answer {
    let (ran, scan) = (ran(given)?, scan(found)?);
    let (outcome, detail) = ct::classify(&ran, &scan, message, seconds(timeout)?);
    Ok(Value::List(vec![string(outcome), string(detail)]))
}

/// What the calls of a scene keep: for the functions of the sandbox, and the last launch.
pub(super) type Last = (Kept, LaunchResult);

pub(super) fn call(
    name: &str,
    args: &[Value],
    (keep, last): &mut Last,
    interrupts: &Interrupts,
) -> Answer {
    let any = |index: usize| args.get(index).unwrap_or(&Value::None);
    Ok(match name {
        "launch" => launch(any(0), last, interrupts)?,
        "settle" => {
            review::settle_functional(last)?;
            string("settled")
        }
        "run_tester" => run_tester(any(0), interrupts)?,
        "classify" => classify(any(0), any(1), text(any(2))?, any(3))?,
        "selection_error" => {
            let (home, root) = (path(any(0))?, path(any(2))?);
            match ct::selection_error(&home, text(any(1))?, &root)? {
                None => Value::None,
                Some(refusal) => return Err(fr::ReviewError::Refused(refusal).into()),
            }
        }
        "admit" => {
            let (root, binary) = (path(any(0))?, path(any(1))?);
            let digest = is_verified(&root, &binary, SYSTEM_PATH)?.digest;
            let digest = digest.ok_or_else(|| BadRequest("no digest".to_owned()))?;
            record_verified(&root, &digest, Vec::new())?;
            string("admitted")
        }
        "verify_claude" => verify_command::verify_claude(any(0), interrupts)?,
        "verify_codex" => verify_command::verify_codex(any(0), interrupts)?,
        "homes" => verify_command::homes()?,
        _ => functional_run::call(name, args, keep, interrupts)?,
    })
}

fn calls(args: &Args) -> Result<Outcome, BadRequest> {
    let mut last = Last::default();
    let interrupts = Interrupts::never();
    let mut answers = Vec::new();
    for request in items(args.required(0, "requests")?)? {
        let [name, args @ ..] = items(request)? else {
            return Err(BadRequest("a call has a name".to_owned()));
        };
        let answer = call(text(name)?, args, &mut last, &interrupts);
        answers.push(dict(vec![answered(answer)?]));
    }
    Ok(Outcome::Value(Value::List(answers)))
}
