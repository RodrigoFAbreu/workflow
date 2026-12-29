//! What the next step does at the target as it is, before it does any of it.
//!
//! [`plan_step`] begins after the preflight of the milestone branch and ends before an entry of the
//! route chain is chosen, because the choice reserves budget. It runs only Git commands that read and
//! the Workflow's reading commands, and writes nothing. `execute_step` carries
//! the plan out. [`StepPlan::to_value`] is its JSON form: two Controllers that plan the same step for
//! the same job give the same value.

use std::ffi::OsString;
use std::path::Path;

use workflow_core::pyfmt::os::path_text;
use workflow_platform::process::Interrupts;

use super::record::{optional, protocol_block, protocol_gate_block, set};
use super::{
    choose_review, decide_protocol_current, dict, external_review_cap_gate, functional_applies,
    human_gate_dict, launcher_error, pending_handoff, pr_report_forecast, pr_report_row,
    python_error, refuse_changed_release, selected_action_dict, sticky_review_stop,
    sticky_stop_message, string, strings, worker_route, worker_task, CurrentState, DecisionOptions,
    PreState, Result, ReviewOptions, Reviewer,
};
use crate::codex_worker_sandbox::{self as sandbox, Launch, WorkerLayout};
use crate::decision::{phase_to_wire, Decision};
use crate::errors::{ControllerError, ErrorKind};
use crate::gitrepo::{reaches_a_worker, Environment};
use crate::harness;
use crate::managed_repo::ManagedRepository;
use crate::milestone_branch::{Gate, Outcome};
use crate::protocol_decision::{gate_for, Item, Repo};
use crate::review_mode::{Choice, Kind, Signal, Stage, REVIEW_MODE_UNAVAILABLE};
use crate::review_rounds::RoundCaps;
use crate::routing::{worker_disallowed_tools, ResolvedRoute, RoutingOptions};
use crate::runtime;
use crate::target_state::{self, WorkItemView, WorkflowSnapshot};
use crate::value::Value;
use crate::worker::{worker_argv, OWNERSHIP_VAR};

/// The setting `review.mode`, and the reviewers that it can choose.
#[derive(Clone, Copy, Debug)]
pub struct ReviewSettings<'a> {
    pub mode: &'a str,
    /// Where the mode came from.
    pub mode_source: &'a str,
    /// `None` as long as the setting `reviewer.harness` names none.
    pub reviewer: Option<Reviewer<'a>>,
    /// The reviewer for a review by the author's own provider; without it the gate stays.
    pub same_provider: Option<Reviewer<'a>>,
}

/// The permission mode of a worker when the operator names none.
pub const DEFAULT_PERMISSION_MODE: &str = "auto";

/// What decides a step besides the target.
#[derive(Clone, Copy)]
pub struct Planning<'a> {
    pub runtime_root: &'a Path,
    pub repo: &'a ManagedRepository,
    /// The work item that the operator asked for.
    pub work_item_id: Option<&'a str>,
    pub routes: &'a RoutingOptions,
    pub caps: &'a RoundCaps,
    pub review: ReviewSettings<'a>,
    /// Whether the Controller runs the functional test itself.
    pub is_functional: bool,
    pub permission_mode: &'a str,
    /// `claude` when `None` or empty.
    pub claude_bin: Option<&'a str>,
    /// A path, or a name on `PATH`.
    pub codex_bin: &'a str,
    pub interrupts: &'a Interrupts,
}

/// The plan of a step.
#[derive(Clone, Debug)]
pub enum StepPlan {
    /// The preflight gave a gate.
    BranchGate(Gate),
    /// The preflight closed this binding out, after the wait for its release. Nothing else runs.
    ClosedOut(Value),
    /// The Workflow decided.
    Decided(Box<Decided>),
}

/// A decision of the Workflow, and what the step does with it.
#[derive(Clone, Debug)]
pub struct Decided {
    /// `None` when the repository has no work item yet.
    pub item: Option<WorkItemView>,
    pub pre_state: PreState,
    pub decision: Decision,
    /// The governing record of the milestone branch.
    pub binding: Option<Value>,
    pub next: Next,
}

/// What a step does with a decision.
#[derive(Clone, Debug)]
pub enum Next {
    /// Nothing, and nothing is recorded.
    NoAction,
    /// It stops at this gate: the Workflow's own, or one that the Controller made of it.
    Gate(Box<Decision>),
    /// The action is not one that this Controller runs.
    Declined,
    /// A newer Controller is to take over.
    Handoff,
    /// It reports the pull request, as [`pr_report_forecast`] says.
    Report(Value),
    /// It runs the functional test.
    Functional,
    /// It runs an external review.
    Review(PlannedReview),
    /// It starts a worker on the first of these routes that can start and that the budget admits.
    Launch(Vec<ResolvedRoute>),
}

/// The review of an external gate.
#[derive(Clone, Debug)]
pub struct PlannedReview {
    pub stage: Stage,
    /// The kind of the verdict.
    pub kind: &'static str,
    /// The policy signal under which the reviewer may be of the author's provider; only a review that
    /// needs it has it.
    pub lowered: Option<Signal>,
}

/// Refuses a target that does not speak the orchestration protocol. Only one whose installation has
/// drifted gets this far, and then the refusal is that of the drift.
pub(super) fn refuse_without_protocol(repo: &ManagedRepository) -> Result<()> {
    if repo.target_protocol.is_some() {
        return Ok(());
    }
    if let Some(drift) = &repo.drift {
        return Err(drift.clone().into());
    }
    let root = path_text(&repo.root);
    let message = format!(
        "{root} runs Workflow {} without the orchestration protocol; this Controller does not \
         decide for it",
        repo.workflow_version
    );
    let evidence = vec![
        ("root", string(root)),
        (
            "observed_workflow_version",
            string(repo.workflow_version.as_str()),
        ),
        ("reason", string("no_protocol")),
    ];
    let error = ControllerError::new(ErrorKind::UnsupportedWorkflowVersionError, message);
    Err(error.with_evidence(runtime::evidence(evidence)).into())
}

/// Plans the step after its preflight. `snapshot` is the state from before it, which is read again
/// where the preflight can have changed it; `preflight_events` are the names of what it did.
pub fn plan_step(
    on: &Planning<'_>,
    snapshot: WorkflowSnapshot,
    preflight: Outcome,
    preflight_events: &[String],
) -> Result<StepPlan> {
    let (repo, interrupts) = (on.repo, on.interrupts);
    refuse_without_protocol(repo)?;
    refuse_changed_release(repo, &preflight, preflight_events, interrupts)?;
    let proceed = match preflight {
        Outcome::Gate(gate) => return Ok(StepPlan::BranchGate(gate)),
        Outcome::Proceed(proceed) if proceed.stop => {
            return Ok(StepPlan::ClosedOut(
                proceed.binding.unwrap_or_else(|| dict(vec![])),
            ));
        }
        Outcome::Proceed(proceed) => proceed,
    };
    let binding = proceed.binding;
    let snapshot = match binding.is_some() || proceed.action != "none" {
        true => target_state::read(&repo.root)?,
        false => snapshot,
    };
    let instead = proceed.work_item_override;
    let work_item_id = instead.as_deref().or(on.work_item_id);
    let item = target_state::select_work_item(&snapshot, work_item_id)?;
    let state = CurrentState {
        pre_state: PreState::capture(&repo.root, &snapshot, item, interrupts)?,
        item: item.cloned(),
    };
    let options = DecisionOptions {
        runtime_root: on.runtime_root,
        work_item_id,
        base: proceed.base.as_deref(),
        caps: on.caps,
        interrupts,
    };
    let (decision, CurrentState { item, pre_state }) =
        decide_protocol_current(&Repo::from(repo), state, options)?;
    let mut decided = Decided {
        item,
        pre_state,
        decision,
        binding,
        next: Next::NoAction,
    };
    decided.next = next(on, &decided)?;
    Ok(StepPlan::Decided(Box::new(decided)))
}

fn next(on: &Planning<'_>, decided: &Decided) -> Result<Next> {
    let (item, decision) = (decided.item.as_ref(), &decided.decision);
    if decision.gate.is_some() {
        if pr_report_row(decision).is_some() {
            let found = pr_report_forecast(on.runtime_root, on.repo, item, decision)?;
            if let Some(report) = found {
                return Ok(Next::Report(report));
            }
        }
        return without_report(on, decided);
    }
    if decision.declined {
        return Ok(Next::Declined);
    }
    if !decision.automatic {
        return Ok(Next::NoAction);
    }
    if pending_handoff(on.runtime_root)?.is_some() {
        return Ok(Next::Handoff);
    }
    if decision.action.is_none() {
        let message = "execute_step reached the launch guard with a non-automatic decision";
        let phase = string(phase_to_wire(&decision.observed_phase));
        let error = ControllerError::new(ErrorKind::HumanGateError, message);
        let evidence = runtime::evidence(vec![("observed_phase", phase)]);
        return Err(error.with_evidence(evidence).into());
    }
    let route = worker_route(
        decision,
        item.and_then(|item| item.registry_complete),
        on.routes,
    )?;
    let chain = on.routes.chain(&route.role);
    let chain = chain.map_err(|message| python_error("ValueError", message))?;
    Ok(Next::Launch(chain))
}

/// Whether Codex works on this route.
pub(super) fn is_codex_harness(route: &ResolvedRoute) -> Result<bool> {
    Ok(harness::get(&route.harness)?.name == harness::CODEX.name)
}

/// What the step does at a gate where it has no pull request to report.
pub(super) fn without_report(on: &Planning<'_>, decided: &Decided) -> Result<Next> {
    let decision = &decided.decision;
    if functional_applies(decision, on.is_functional) {
        return Ok(Next::Functional);
    }
    let (repo, item) = (Repo::from(on.repo), decided.item.as_ref().map(Item::from));
    let ordinary = || Ok(Next::Gate(Box::new(decision.clone())));
    let unavailable = |reason: &str| {
        let code = REVIEW_MODE_UNAVAILABLE;
        let gate = gate_for(&repo, item, decision, code, reason, &[])?;
        Ok(Next::Gate(Box::new(gate)))
    };
    let options = ReviewOptions {
        mode: on.review.mode,
        source: on.review.mode_source,
        reviewer: on.review.reviewer.map(|reviewer| reviewer.harness),
        routes: on.routes,
    };
    let chosen = choose_review(&repo, decision, &options, on.interrupts)?;
    let Some(((stage, kind), choice)) = chosen else {
        return ordinary();
    };
    let Choice {
        kind: chosen,
        lowered: is_lowered,
        reason,
        signal,
        ..
    } = choice;
    match chosen {
        Kind::Refused => return unavailable(&reason),
        Kind::Review if !is_lowered || on.review.same_provider.is_some() => {}
        _ => return ordinary(),
    }
    let lowered = signal.filter(|_| is_lowered);
    if let Some(signal) = &lowered {
        let info = decision.protocol.as_ref();
        if sticky_review_stop(
            on.runtime_root,
            &on.repo.root,
            item.map(|item| item.work_item_id),
            stage,
            info.and_then(|info| info.state_identity.as_deref()),
            signal.key(stage),
        ) {
            return unavailable(&sticky_stop_message(on.review.mode, stage));
        }
    }
    if let Some(gate) = external_review_cap_gate(&repo, item, decision, on.caps, &[])? {
        return Ok(Next::Gate(Box::new(gate)));
    }
    Ok(Next::Review(PlannedReview {
        stage,
        kind,
        lowered,
    }))
}

impl PlannedReview {
    /// The reviewer of the settings that this review is for.
    pub fn reviewer<'a>(&self, settings: &ReviewSettings<'a>) -> Option<Reviewer<'a>> {
        match self.lowered {
            Some(_) => settings.same_provider,
            None => settings.reviewer,
        }
    }

    fn to_value(&self, settings: &ReviewSettings<'_>) -> Value {
        let reviewer = self.reviewer(settings);
        let of = |field: fn(&Reviewer<'_>) -> String| {
            reviewer
                .as_ref()
                .map_or(Value::None, |it| string(field(it)))
        };
        dict(vec![
            ("stage", string(self.stage.name())),
            ("kind", string(self.kind)),
            ("harness", of(|it| it.harness.to_owned())),
            ("model", of(|it| it.model.to_owned())),
            ("effort", of(|it| it.effort.to_owned())),
            ("mode", string(settings.mode)),
            ("mode_source", string(settings.mode_source)),
            ("lowered", Value::Bool(self.lowered.is_some())),
        ])
    }
}

/// The tools that a worker of Claude does not get.
pub(super) fn disallowed_tools(route: &ResolvedRoute, binding: Option<&Value>) -> Vec<String> {
    let tools = worker_disallowed_tools(route, binding.is_some());
    tools.into_iter().map(str::to_owned).collect()
}

/// The names of the variables, sorted. A value can be a secret and is never shown.
fn names<'a>(environment: impl Iterator<Item = &'a OsString>) -> Value {
    let mut names: Vec<String> = environment.map(|name| path_text(Path::new(name))).collect();
    names.sort_unstable();
    names.dedup();
    strings(names.iter().map(String::as_str))
}

/// Whether a worker of Claude gets this variable of the Controller.
fn is_kept(name: &OsString) -> bool {
    let bytes = name.as_encoded_bytes();
    name != "PYTHONPATH" && !bytes.contains(&b'=') && reaches_a_worker(bytes)
}

impl StepPlan {
    /// The plan as JSON, for the job that `job_id` would name and a Controller with the environment
    /// `own_env`.
    pub fn to_value(
        &self,
        on: &Planning<'_>,
        job_id: &str,
        own_env: &Environment,
    ) -> Result<Value> {
        match self {
            StepPlan::BranchGate(gate) => Ok(dict(vec![
                ("plan", string("gate")),
                ("work_item_id", optional(gate.work_item_id.as_deref())),
                ("code", string(gate.code)),
                ("branch", optional(gate.branch.as_deref())),
                ("message", string(&gate.message)),
                ("exits", strings(gate.exits.iter().map(String::as_str))),
                ("waitable", Value::Bool(gate.waitable)),
            ])),
            StepPlan::ClosedOut(binding) => {
                let of = |key| binding.get(key).cloned().unwrap_or(Value::None);
                Ok(dict(vec![
                    ("plan", string("no_action")),
                    ("work_item_id", of("work_item_id")),
                    ("closed_out", of("release")),
                ]))
            }
            StepPlan::Decided(decided) => decided.to_value(on, job_id, own_env),
        }
    }
}

impl Decided {
    fn to_value(&self, on: &Planning<'_>, job_id: &str, own_env: &Environment) -> Result<Value> {
        let (name, shown) = match &self.next {
            Next::NoAction => ("no_action", vec![]),
            Next::Gate(gate) => ("gate", vec![("gate", gate_value(gate))]),
            Next::Declined => ("declined", vec![]),
            Next::Handoff => ("handoff", vec![]),
            Next::Report(report) => ("report", vec![("report", report.clone())]),
            Next::Functional => ("functional", vec![]),
            Next::Review(review) => ("review", vec![("review", review.to_value(&on.review))]),
            Next::Launch(chain) => {
                let entry = |route| self.entry(on, route, job_id, own_env);
                let chain = chain.iter().map(entry).collect::<Result<Vec<_>>>()?;
                let task = self.decision.action.as_ref().map(worker_task);
                let launch = vec![
                    ("job_id", string(job_id)),
                    ("task", optional(task.as_deref())),
                    ("chain", Value::List(chain)),
                ];
                ("launch", launch)
            }
        };
        let item = self.item.as_ref().map(|item| item.work_item_id.as_str());
        let phase = phase_to_wire(&self.decision.observed_phase);
        // When the Workflow was asked is no part of the plan, and `reconcile` is filled at the end.
        let protocol = match &self.decision.protocol {
            None => Value::None,
            Some(info) => match protocol_block(info, 0)? {
                Value::Dict(fields) => {
                    let is_later = |key: &str| ["decided_ns", "reconcile"].contains(&key);
                    let fields = fields.into_iter().filter(|(key, _)| !is_later(key));
                    Value::Dict(fields.collect())
                }
                other => other,
            },
        };
        let mut value = dict(vec![
            ("plan", string(name)),
            ("work_item_id", optional(item)),
            ("observed_phase", string(phase)),
            ("selected_action", selected_action_dict(&self.decision)),
            ("protocol", protocol),
            ("pre_state", self.pre_state.to_record()),
            ("binding", self.binding.clone().unwrap_or(Value::None)),
        ]);
        for (key, shown) in shown {
            set(&mut value, key, shown);
        }
        Ok(value)
    }

    /// One route: whether a worker can be started on it at all, its command line and its variables.
    /// The command line of Codex names the program as the settings do; it is `None` for a runtime root
    /// that the configuration of Codex cannot name.
    fn entry(
        &self,
        on: &Planning<'_>,
        route: &ResolvedRoute,
        job_id: &str,
        own_env: &Environment,
    ) -> Result<Value> {
        let error = launcher_error(route)?;
        let error = error.map_or(Value::None, |error| string(error.kind.class_name()));
        let (argv, environment) = if is_codex_harness(route)? {
            let layout = WorkerLayout::new(on.runtime_root, job_id);
            let binary = Path::new(on.codex_bin);
            // As the launch of the worker fills in what the route leaves out.
            let launch = Launch {
                model: route.model.as_deref().unwrap_or("None"),
                effort: route.effort.as_deref().unwrap_or("None"),
            };
            let argv = sandbox::argv(&layout, binary, &launch, None).ok();
            let argv = argv.map(|argv| {
                let words = argv.iter().map(|word| path_text(Path::new(word)));
                Value::List(words.map(string).collect())
            });
            let tag = OsString::from(job_id);
            let environment = sandbox::child_environment(&layout, binary, &tag, own_env);
            (argv.unwrap_or(Value::None), names(environment.keys()))
        } else {
            let bin = on.claude_bin.filter(|bin| !bin.is_empty());
            let argv = worker_argv(
                bin.unwrap_or("claude"),
                on.permission_mode,
                route.model.as_deref(),
                route.effort.as_deref(),
                &disallowed_tools(route, self.binding.as_ref()),
            );
            let tag = OsString::from(OWNERSHIP_VAR);
            let kept = own_env.keys().filter(|name| is_kept(name));
            let argv = strings(argv.iter().map(String::as_str));
            (argv, names(kept.chain([&tag])))
        };
        Ok(dict(vec![
            ("route", route.to_record()),
            ("launcher_error", error),
            ("argv", argv),
            ("environment", environment),
        ]))
    }
}

/// The gate as a record shows it.
fn gate_value(decision: &Decision) -> Value {
    dict(vec![
        ("reason", string(&decision.reason)),
        (
            "human_gate",
            decision.gate.as_ref().map_or(Value::None, human_gate_dict),
        ),
        (
            "protocol_gate",
            protocol_gate_block(decision).unwrap_or(Value::None),
        ),
    ])
}
