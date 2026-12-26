//! The operation of the plan of a step: `jobplan.call`. Its one argument is an object with what decides
//! the step. `rust/parity/components/controller/adapters/job_plan_wrappers.py` is the Python side and
//! describes the object.

use workflow_platform::process::Interrupts;

use super::job_external::{raised, repository};
use super::job_functional::routes;
use super::job_record::Given;
use super::review_run::environment;
use super::{Args, BadRequest, Op, Outcome};
use crate::job::{plan_step, Planning, Result, ReviewSettings, Reviewer};
use crate::managed_repo::ManagedRepository;
use crate::milestone_branch::{gate_codes, Gate, Outcome as Preflight, Proceed};
use crate::repo_policy::MERGE_METHOD_MERGE;
use crate::review_rounds::{RoundCaps, DEFAULT_ROUND_CAPS};
use crate::routing::RoutingOptions;
use crate::target_state;
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[("jobplan.call", call)];

fn call(args: &Args) -> std::result::Result<Outcome, BadRequest> {
    let given = &Given(args.required(0, "given")?);
    let interrupts = Interrupts::never();
    let mut repo = repository(given)?;
    if given.is("no_protocol") {
        repo.target_protocol = None;
    }
    let routes = routes(given.field("routes"))?;
    let caps = caps(given)?;
    let on = planning(given, &repo, &routes, &caps, &interrupts)?;
    let preflight = preflight(given)?;
    let events = given.list("preflight_events")?;
    let own_env = environment(given.value("environment"))?;
    let job_id = given.text("job_id")?;
    let planned = || -> Result<Value> {
        let snapshot = target_state::read(&repo.root)?;
        plan_step(&on, snapshot, preflight, &events)?.to_value(&on, job_id, &own_env)
    };
    Ok(Outcome::Value(planned().unwrap_or_else(raised)))
}

pub(super) fn caps(given: &Given) -> std::result::Result<RoundCaps, BadRequest> {
    let Some(stated) = given.inner("caps") else {
        return Ok(DEFAULT_ROUND_CAPS);
    };
    let of = |key, usual| Ok::<_, BadRequest>(stated.number(key)?.unwrap_or(usual));
    Ok(RoundCaps {
        local: of("local", DEFAULT_ROUND_CAPS.local)?,
        external: of("external", DEFAULT_ROUND_CAPS.external)?,
    })
}

fn reviewer<'a>(
    given: &Given<'a>,
    key: &str,
) -> std::result::Result<Option<Reviewer<'a>>, BadRequest> {
    let Some(told) = given.inner(key) else {
        return Ok(None);
    };
    let seconds = told.number("timeout_seconds")?;
    let seconds = seconds.and_then(|seconds| u32::try_from(seconds).ok());
    Ok(Some(Reviewer {
        harness: told.text("harness")?,
        model: told.text("model")?,
        effort: told.text("effort")?,
        timeout_seconds: seconds.ok_or_else(|| BadRequest("no timeout_seconds".to_owned()))?,
        operator_home: told.path("operator_home")?,
        binary: told.text("binary")?,
        brief: told.maybe("brief")?,
    }))
}

pub(super) fn planning<'a>(
    given: &Given<'a>,
    repo: &'a ManagedRepository,
    routes: &'a RoutingOptions,
    caps: &'a RoundCaps,
    interrupts: &'a Interrupts,
) -> std::result::Result<Planning<'a>, BadRequest> {
    Ok(Planning {
        runtime_root: given.path("runtime_root")?,
        repo,
        work_item_id: given.maybe("work_item_id")?,
        routes,
        caps,
        review: ReviewSettings {
            mode: given.text("mode")?,
            mode_source: given.text("mode_source")?,
            reviewer: reviewer(given, "reviewer")?,
            same_provider: reviewer(given, "same_provider")?,
        },
        is_functional: given.is("automated"),
        permission_mode: given.text("permission_mode")?,
        claude_bin: given.maybe("claude_bin")?,
        codex_bin: given.text("codex_bin")?,
        interrupts,
    })
}

/// The outcome of the preflight: `{"gate": {...}}` or `{"proceed": {...}}`.
fn preflight(given: &Given) -> std::result::Result<Preflight, BadRequest> {
    let missing = |what: &str| BadRequest(format!("no {what}"));
    let told = given
        .inner("preflight")
        .ok_or_else(|| missing("preflight"))?;
    if let Some(gate) = told.inner("gate") {
        let code = gate.text("code")?;
        let code = gate_codes().find(|known| *known == code);
        return Ok(Preflight::Gate(Gate {
            code: code.ok_or_else(|| missing("such gate"))?,
            work_item_id: gate.owned("work_item_id")?,
            branch: gate.owned("branch")?,
            message: gate.text("message")?.to_owned(),
            exits: gate.list("exits")?,
            merge_method: MERGE_METHOD_MERGE,
            waitable: gate.is("waitable"),
        }));
    }
    let proceed = told.inner("proceed").ok_or_else(|| missing("proceed"))?;
    let actions = ["none", "bound", "trunk_start", "closed_out", "adopted"];
    let action = proceed.maybe("action")?.unwrap_or("none");
    let action = actions.into_iter().find(|known| *known == action);
    Ok(Preflight::Proceed(Proceed {
        work_item_override: proceed.owned("work_item_override")?,
        binding: proceed.field("binding").cloned(),
        action: action.ok_or_else(|| missing("such action"))?,
        base: proceed.owned("base")?,
        stop: proceed.is("stop"),
    }))
}
