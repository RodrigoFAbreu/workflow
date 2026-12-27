//! The operation of the launch of a review and of the functional tester: `review_launch.run`, a list of
//! `[NAME, ARG, ...]`. `rust/parity/components/controller/adapters/review_launch_wrappers.py` is the
//! Python side and describes the values.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_platform::process::Interrupts;

use super::contract::dict;
use super::functional::{
    answered, field, items, number, optional, optional_text, string, strings, Answer, Failure,
};
use super::functional_run::{all_shown, optional_path, path, shell, shown, tmp_roots};
use super::review_run::{environment, layout, seconds};
use super::{text, Args, BadRequest, Op, Outcome};
use crate::functional_review as fr;
use crate::pynum::Num;
use crate::review::{self, LaunchResult, PromptFacts, ReviewError};
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[("review_launch.run", calls)];

/// The results that later calls go on with.
#[derive(Default)]
struct Kept {
    last: LaunchResult,
}

/// `{"error": TEXT}`, `{"interrupt": true}` or any other value, which is an answer.
fn scripted(value: &Value) -> Result<(), ReviewError> {
    if field(value, "interrupt").truthy() {
        return Err(ReviewError::Interrupted);
    }
    if let Value::Str(problem) = field(value, "error") {
        return Err(WorkflowError::builtin("ValueError", problem).into());
    }
    Ok(())
}

/// What the scene does when a run was started.
pub(super) fn started(given: &Value) -> Result<(), ReviewError> {
    let what = field(given, "on_spawn");
    if let Value::Str(script) = field(what, "sh") {
        let done = shell(script);
        done.map_err(|_| WorkflowError::builtin("RuntimeError", "the script failed"))?;
    }
    scripted(what)
}

fn shown_result(result: &LaunchResult) -> Value {
    let facts = result.facts().iter();
    let facts = facts.map(|(name, value)| Value::List(vec![string(name), value.clone()]));
    Value::List(facts.collect())
}

/// How a launch ended, how often it called back, and what it left.
pub(super) fn ended(done: fr::Result<()>, spawned: i64, result: &LaunchResult) -> Answer {
    let (kind, value) = answered(done.map(|()| Value::None).map_err(Failure::from))?;
    Ok(dict(vec![
        ("ended", dict(vec![(kind, value)])),
        ("spawned", Value::int(spawned)),
        ("out", shown_result(result)),
    ]))
}

fn launch_review(given: &Value, kept: &mut Kept) -> Answer {
    let of = |key: &str| field(given, key);
    let manifest = match of("manifest") {
        Value::Dict(items) => items
            .iter()
            .map(|(key, value)| Ok((key.clone(), text(value)?.to_owned())))
            .collect::<Result<Vec<_>, BadRequest>>()?,
        other => return Err(BadRequest(format!("no manifest: {other:?}")).into()),
    };
    let identities = match of("identities") {
        Value::None => None,
        value => Some(RefCell::new(items(value)?.iter())),
    };
    let identity = || {
        let next = identities.as_ref().and_then(|all| all.borrow_mut().next());
        let next = next.unwrap_or(&Value::None);
        scripted(next)?;
        Ok(match next {
            Value::Str(identity) => Some(identity.clone()),
            _ => None,
        })
    };
    let composed = |_: &_| Ok(of("composed").clone());
    let has_composed = !matches!(of("composed"), Value::None);
    let (feedback, system) = (optional_path(of("feedback_dir"))?, path(of("system_dir"))?);
    let (brief, changes) = (
        optional_text(of("brief"))?,
        optional_text(of("changes_path"))?,
    );
    let interrupts = Interrupts::never();
    let mut spawned = 0;
    let mut on_spawn = |pid: i32, pgid: i32| {
        spawned += i64::from(pid == pgid);
        started(given)
    };
    kept.last = LaunchResult::default();
    let done = review::harness(text(of("harness"))?).and_then(|harness| {
        let round = number(of("round")).ok();
        let not_given = |_| ReviewError::from(WorkflowError::builtin("KeyError", "not given"));
        let get = |key| text(of(key)).map_err(not_given);
        let get_path = |key| path(of(key)).map_err(not_given);
        let plan = review::ReviewPlan {
            harness,
            binary: get("binary")?,
            model: get("model")?,
            effort: get("effort")?,
            timeout: seconds(of("timeout")).map_err(not_given)?,
            worktree: &get_path("worktree")?,
            runtime_root: &get_path("runtime_root")?,
            job_id: get("job_id")?,
            operator_home: &get_path("operator_home")?,
            stage: review::stage(get("stage")?)?,
            manifest: &manifest,
            prompt: PromptFacts {
                bundle_dir: get("bundle_dir")?,
                brief: brief.as_deref(),
                changes_path: changes.as_deref(),
                round,
            },
            feedback_dir: feedback.as_deref(),
            state_identity: identities.is_some().then_some(&identity),
            compose: has_composed.then_some(&composed),
            system_dir: Some(&system),
            inherited_env: &environment(of("inherited_env")).map_err(not_given)?,
            interrupts: &interrupts,
        };
        review::launch_review(&plan, Some(&mut on_spawn), &mut kept.last)
    });
    ended(done.map_err(fr::ReviewError::from), spawned, &kept.last)
}

fn probe(given: &Value) -> fr::Result<()> {
    let facts = match field(given, "facts") {
        Value::Dict(facts) => facts.clone(),
        _ => Vec::new(),
    };
    if let Value::Str(message) = field(given, "refused") {
        return Err(fr::Refusal {
            kind: fr::RefusalKind::TesterUnavailable,
            message: message.clone(),
            evidence: facts,
        }
        .into());
    }
    Ok(scripted(given)?)
}

fn launch_functional(given: &Value, kept: &mut Kept) -> Answer {
    let of = |key: &str| field(given, key);
    let interrupts = Interrupts::never();
    let head = text(of("head"))?;
    let candidate = fr::capture_candidate(&path(of("repo"))?, head, Some("main"), &interrupts)?;
    let flows = fr::candidate_flows(&candidate, &interrupts)?;
    let (package, roots) = (PathBuf::from("/opt/pkg"), tmp_roots(of("tmp_roots"))?);
    let probe = |_: &Path| probe(of("probe"));
    let is_real = matches!(of("probe"), Value::Str(_));
    let mut spawned = 0;
    let mut on_spawn = |pid: i32, pgid: i32| {
        spawned += i64::from(pid == pgid);
        started(given)
    };
    let plan = review::FunctionalPlan {
        candidate: &candidate,
        flows: &flows,
        runtime_root: &path(of("runtime_root"))?,
        job_id: text(of("job_id"))?,
        work_item_id: text(of("work_item_id"))?,
        operator_home: &path(of("operator_home"))?,
        binary: text(of("binary"))?,
        model: text(of("model"))?,
        effort: Some(text(of("effort"))?),
        timeout: seconds(of("timeout"))?,
        interpreter: fr::Interpreter {
            python: "python3".as_ref(),
            package_parent: &package,
        },
        tmp_roots: &roots,
        probe: (!is_real).then_some(&probe),
        system_dir: Some(&path(of("system_dir"))?),
        inherited_env: &environment(of("inherited_env"))?,
        interrupts: &interrupts,
    };
    kept.last = LaunchResult::default();
    let done = review::launch_functional(&plan, Some(&mut on_spawn), &mut kept.last);
    let answer = ended(done, spawned, &kept.last)?;
    let place = |path: &Option<PathBuf>| path.as_ref().map_or(Value::None, shown);
    // The typed places are those of the facts.
    let of_result = |name: &str| kept.last.get(name).cloned().unwrap_or(Value::None);
    if place(&kept.last.sandbox) != of_result("sandbox")
        || place(&kept.last.output_dir) != of_result("output_dir")
    {
        return Err(BadRequest("two places of the sandbox".to_owned()).into());
    }
    Ok(answer)
}

fn harnesses() -> Value {
    let shown = |harness: &review::ReviewHarness| {
        dict(vec![
            ("name", string(harness.name)),
            ("verdict_family", string(harness.verdict_family)),
            ("display", string(harness.display)),
            ("home_name", string(harness.credentials.home_name)),
            ("credential_file", string(harness.credentials.file)),
            ("credential_lock", string(harness.credentials.lock)),
            ("strip_paths", strings(harness.strip_paths)),
            ("default_binary", string(harness.default_binary)),
            ("system_dir", string(harness.system_dir)),
            ("keeps_sessions", Value::Bool(harness.keeps_sessions)),
        ])
    };
    Value::List(review::HARNESSES.iter().map(shown).collect())
}

fn call(name: &str, args: &[Value], kept: &mut Kept) -> Answer {
    let any = |index: usize| args.get(index).unwrap_or(&Value::None);
    let arg = |index: usize| text(any(index));
    let interrupts = Interrupts::never();
    Ok(match name {
        "sh" => shell(arg(0)?)?,
        "harnesses" => harnesses(),
        "harness" => string(review::harness(arg(0)?)?.name),
        "launch_review" => launch_review(any(0), kept)?,
        "launch_functional" => launch_functional(any(0), kept)?,
        "settle_functional" => {
            review::settle_functional(&kept.last)?;
            string("settled")
        }
        "compose_config" => {
            let layout = layout(any(0))?;
            let env = environment(any(2))?;
            let model = (arg(3)?, arg(4)?);
            let limit = seconds(any(5))?;
            review::compose_config(&path(any(1))?, &layout, &env, model, limit, &interrupts)?
        }
        "retain_verdict" => {
            let (attempt, status) = (number(any(2))? as usize, optional_text(any(4))?);
            let root = path(any(0))?;
            let status = status.as_deref();
            review::retain_verdict(&root, arg(1)?, attempt, arg(3)?, status, arg(5)?)?
        }
        "retain_pending_verdict" => {
            let mut result = LaunchResult::default();
            for _ in 0..number(any(2))? {
                review::retain_pending_verdict(&mut result, &path(any(0))?, arg(1)?)?;
            }
            let nothing = Value::List(Vec::new());
            result.get("verdicts").cloned().unwrap_or(nothing)
        }
        "retry_changed_status" => {
            let (obtained, attempt) = (items(any(0))?, number(any(1))? as usize);
            let status = optional_text(any(2))?;
            Value::Bool(review::retry_changed_status(
                obtained,
                attempt,
                status.as_deref(),
            ))
        }
        "retained_codex_homes" => all_shown(&review::retained_codex_homes(&path(any(0))?)),
        "sweep_retained" => {
            let now = Num::from_value(any(1)).and_then(|now| now.to_f64().ok());
            let now = now.ok_or_else(|| BadRequest("no time".to_owned()))?;
            all_shown(&review::sweep_retained(&path(any(0))?, now)?)
        }
        "local_origin_refs" => optional(review::local_origin_refs(&path(any(0))?, &interrupts)?),
        "claude_selection_error" => {
            let found = review::claude_selection_error(arg(0)?, &path(any(1))?, None, &interrupts)?;
            match found {
                None => Value::None,
                Some(refusal) => return Err(fr::ReviewError::Refused(refusal).into()),
            }
        }
        other => return Err(BadRequest(format!("no call {other}")).into()),
    })
}

fn calls(args: &Args) -> Result<Outcome, BadRequest> {
    let mut kept = Kept::default();
    let mut answers = Vec::new();
    for request in items(args.required(0, "requests")?)? {
        let [name, args @ ..] = items(request)? else {
            return Err(BadRequest("a call has a name".to_owned()));
        };
        answers.push(dict(vec![answered(call(text(name)?, args, &mut kept))?]));
    }
    Ok(Outcome::Value(Value::List(answers)))
}
