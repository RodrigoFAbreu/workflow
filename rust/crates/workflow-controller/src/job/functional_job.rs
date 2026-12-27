//! The job of the functional test: at the Workflow's gate for the functional evidence a tester runs the
//! checklist on a copy of the head, and the Controller hands the result of each flow to the Workflow.
//!
//! [`functional_forecast`] and the first part of [`run_functional_job`] read the same: the head, its
//! checklist, and whether a stop comes before any run. `own_job` says when the record of a run is
//! written, and `functional_end` what the end of a run means.
//!
//! A Ctrl-C before the second write, or after the tester ended, writes no end: then `resume` looks after
//! the job.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::Duration;

use workflow_core::pyfmt::os::{path_text, py_join};
use workflow_platform::process::Interrupts;

use super::notices::notify_job_record;
use super::own_job::{
    fact, merged, own_action, planned_record, to_review, Ending, Gate, NewJobId, OwnJob, Planned,
    UsageGate,
};
use super::record::{human_gate_dict, now, optional, protocol_block, protocol_gate_block, set};
use super::{
    admitted_digests, codex_tester_telemetry, dict, git_read, no_launch_record, python_error,
    stored_job_records, string, strings, text, JobError, NoLaunch, PreState, RunRecord, UsageHold,
    UsageTicker, Writer, FUNCTIONAL_KIND, STATUS_FAILED, STATUS_GATE_BLOCKED, STATUS_INCOMPLETE,
};
use crate::codex_sandbox::{Launch, StandIns};
use crate::codex_tester::{self, CodexFunctionalPlan};
use crate::decision::{Decision, ProtocolInfo};
use crate::errors::ErrorKind;
use crate::functional_review::{
    self as fr, Candidate, Flow, Refusal, RefusalKind, Result, ReviewError, StopFacts,
    GATE_CHECKLIST_UNRECOGNISED, GATE_ROUNDS_EXHAUSTED, GATE_TESTER_UNAVAILABLE, GATE_UNCHANGED,
};
use crate::gitrepo::{self, Environment};
use crate::managed_repo::ManagedRepository;
use crate::protocol;
use crate::protocol_decision::{gate_for, Item, Repo};
use crate::review::{self, LaunchResult, Probe, ReviewHarness, Settlement};
use crate::review_rounds::{functional_rounds, last_functional_run};
use crate::route_select::{self, Admission};
use crate::routing::{ResolvedRoute, RoutingOptions, FUNCTIONAL_TESTER};
use crate::runtime::Raised;
use crate::target_state::WorkItemView;
use crate::telemetry;
use crate::usage;
use crate::value::Value;

// The codes in the evidence of a test that ended without recorded results.
pub const FUNCTIONAL_REFUSED_CODE: &str = "FunctionalLaunchRefused";
pub const FUNCTIONAL_LIMIT_CODE: &str = "FunctionalLimit";
pub const FUNCTIONAL_FAILED_CODE: &str = "FunctionalFailed";
pub const FUNCTIONAL_INTERRUPTED_CODE: &str = "FunctionalInterrupted";
pub const FUNCTIONAL_STATE_CHANGED_CODE: &str = "FunctionalStateIdentityChanged";

/// The program of a tester, and the operator's own home of it, which holds the credentials.
#[derive(Clone, Copy, Debug)]
pub struct TesterProgram<'a> {
    pub operator_home: &'a Path,
    pub binary: &'a str,
}

/// The tester, as the settings name it.
#[derive(Clone, Copy, Debug)]
pub struct Tester<'a> {
    pub claude: TesterProgram<'a>,
    pub codex: TesterProgram<'a>,
    pub timeout_seconds: u32,
    /// Whether a flow that failed for the sandbox alone runs again on the host.
    pub host_rerun: bool,
}

/// What a tester gets of this machine. The fields are those of [`review::FunctionalPlan`] and
/// [`CodexFunctionalPlan`].
#[derive(Clone, Copy)]
pub struct TesterHost<'a> {
    pub stand_ins: StandIns<'a>,
    pub tmp_roots: &'a [PathBuf],
    pub probe: Option<Probe<'a>>,
    pub claude_system_dir: Option<&'a Path>,
    pub codex_system_dir: &'a Path,
    pub codex_system_dirs: &'a [&'a str],
    pub real_home: Option<&'a Path>,
    pub inherited_env: &'a Environment,
}

/// The functional test at one gate, for which [`functional_applies`] says yes.
#[derive(Clone, Copy)]
pub struct FunctionalStep<'a> {
    pub writer: Writer<'a>,
    pub work_item: &'a WorkItemView,
    /// The gate, with the Workflow's answer.
    pub decision: &'a Decision,
    pub pre_state: &'a PreState,
    pub tester: Tester<'a>,
    /// Which harness and model the tester has, and those to fall back to.
    pub routes: &'a RoutingOptions,
    /// What the step did to the branch before.
    pub preflight_events: &'a [String],
    pub controller_settings: Option<&'a Value>,
    /// The file of the lifecycle lock, which this process holds and the tester never gets.
    pub lifecycle_lock: &'a Path,
    /// Where the routing came from.
    pub config_source: &'a str,
    pub new_job_id: &'a NewJobId<'a>,
    /// The time of the usage budget, see [`usage_now`](super::usage_now).
    pub now: fn() -> f64,
    /// The time in nanoseconds since 1970.
    pub now_ns: fn() -> u64,
    pub host: TesterHost<'a>,
    pub interrupts: &'a Interrupts,
}

/// How a functional test ended.
#[derive(Debug)]
pub enum Tested {
    /// The last record of the job, or the one record of a stop before any run.
    Record(Value),
    /// The budget admits no test now: there is no job.
    Held(UsageHold),
}

impl From<JobError> for ReviewError {
    fn from(error: JobError) -> Self {
        to_review(error).into()
    }
}

/// Whether the tester acts at `decision`: the setting is on, and the Workflow's gate waits for the
/// functional evidence at an acceptance that needs no person.
pub fn functional_applies(decision: &Decision, is_automated: bool) -> bool {
    decision.protocol.as_ref().is_some_and(|info| {
        is_automated
            && info.disposition == "external_gate"
            && info.action_id.as_deref() == Some(fr::ACTION_ID)
            && info.row == fr::ROW
            && fr::step_applies(&info.document)
    })
}

/// A stop before any run.
struct Stop {
    code: &'static str,
    detail: String,
    /// Some flows of the checklist were recognised.
    is_partial: bool,
}

/// What the step does at the head as it is.
struct Plan {
    head: Option<String>,
    /// The candidate and its flows, when both can be read.
    subject: Option<(Candidate, Vec<Flow>)>,
    stop: Option<Stop>,
    /// How many tests of the work item ended with findings.
    rounds: u32,
    /// The record of the last test that was launched.
    previous: Option<Value>,
}

/// Reads all that decides whether a test runs. This writes nothing.
fn plan(
    runtime_root: &Path,
    repo: &ManagedRepository,
    work_item_id: &str,
    decision: &Decision,
    interrupts: &Interrupts,
) -> Result<Plan> {
    let root = repo.root.as_path();
    let state = git_read(interrupts, || gitrepo::head_state(root, None, false))??;
    let records = stored_job_records(runtime_root);
    let (target, item) = (string(path_text(root)), string(work_item_id));
    let rounds = functional_rounds(&records, &target, &item);
    let previous = last_functional_run(&records, &target, &item)?.cloned();
    let mut plan = Plan {
        head: state.commit,
        subject: None,
        stop: None,
        rounds: u32::try_from(rounds).unwrap_or(u32::MAX),
        previous,
    };
    let head = plan.head.as_deref().ok_or_else(|| {
        let message = "expected str, bytes or os.PathLike object, not NoneType";
        python_error("TypeError", message)
    })?;
    let captured = fr::capture_candidate(root, head, state.branch.as_deref(), interrupts);
    let captured = captured.and_then(|candidate| {
        let flows = fr::candidate_flows(&candidate, interrupts)?;
        Ok((candidate, flows))
    });
    let stop = |code, detail| Stop {
        code,
        detail,
        is_partial: false,
    };
    let (candidate, flows) = match captured {
        Ok(captured) => captured,
        Err(ReviewError::Refused(refusal)) if refusal.kind != RefusalKind::ResultsInvalid => {
            let is_partial = refusal.fact("recognised").is_some_and(Value::truthy);
            plan.stop = Some(match refusal.kind {
                RefusalKind::TesterUnavailable => stop(GATE_TESTER_UNAVAILABLE, refusal.message),
                _ => Stop {
                    is_partial,
                    ..stop(GATE_CHECKLIST_UNRECOGNISED, refusal.message)
                },
            });
            return Ok(plan);
        }
        Err(error) => return Err(error),
    };
    let block = plan
        .previous
        .as_ref()
        .and_then(|last| last.get("functional"));
    let of = |key| block.and_then(|block| block.get(key));
    let is = |key, wanted: &str| matches!(of(key), Some(Value::Str(text)) if text == wanted);
    if is("head", head)
        && is("checklist_blob", &candidate.checklist_blob)
        && matches!(of("all_recorded"), Some(Value::Bool(true)))
    {
        let info = decision.protocol.as_ref();
        let reason = info.and_then(|info| info.document.get("reason"));
        let said = reason.and_then(|reason| reason.get("text"));
        let detail = match said.filter(|said| said.truthy()) {
            Some(said) => text(said)?,
            None => decision.reason.clone(),
        };
        plan.stop = Some(stop(GATE_UNCHANGED, detail));
    } else if plan.rounds >= fr::ROUND_BOUND {
        plan.stop = Some(stop(GATE_ROUNDS_EXHAUSTED, String::new()));
    }
    plan.subject = Some((candidate, flows));
    Ok(plan)
}

/// What the next step does at the gate `decision`: the head and its checklist, the last test, the
/// sandboxes that a breach left, and in `next` the stop before any run, or `run`. `None` when the tester
/// does not act there. This only reads.
pub fn functional_forecast(
    runtime_root: &Path,
    repo: &ManagedRepository,
    work_item: Option<&WorkItemView>,
    decision: &Decision,
    is_automated: bool,
    interrupts: &Interrupts,
) -> Result<Option<Value>> {
    let Some(item) = work_item.filter(|_| functional_applies(decision, is_automated)) else {
        return Ok(None);
    };
    let id = item.work_item_id.as_str();
    let plan = plan(runtime_root, repo, id, decision, interrupts)?;
    let previous = plan.previous.as_ref().map(|last| {
        let block = last.get("functional").unwrap_or(&Value::None);
        let of = |from: &Value, key| from.get(key).cloned().unwrap_or(Value::None);
        dict(vec![
            ("job_id", of(last, "job_id")),
            ("outcome", of(block, "outcome")),
            ("head", of(block, "head")),
        ])
    });
    let (mut refused, mut flows, mut blob) = (Vec::new(), Vec::new(), Value::None);
    if let Some((candidate, read)) = &plan.subject {
        let paths: Vec<_> = candidate.manifest.keys().collect();
        (_, refused) = fr::derive_writable_locations(&candidate.root_gitignore, &paths);
        flows = read.iter().map(|flow| flow.flow_id.as_str()).collect();
        blob = string(&candidate.checklist_blob);
    }
    let refused = refused.iter().map(|item| {
        dict(vec![
            ("pattern", string(&item.pattern)),
            ("reason", string(&item.reason)),
        ])
    });
    let kept = fr::kept_sandboxes(runtime_root, id)?;
    let kept = kept.iter().map(|name| path_text(Path::new(name)));
    let stop = plan.stop.as_ref();
    let detail = stop.map(|stop| stop.detail.as_str());
    Ok(Some(dict(vec![
        ("row", string(fr::ROW)),
        ("head", optional(plan.head.as_deref())),
        ("refused", Value::List(refused.collect())),
        ("checklist_blob", blob),
        ("flows", strings(flows)),
        ("next", string(stop.map_or("run", |stop| stop.code))),
        (
            "detail",
            optional(detail.filter(|detail| !detail.is_empty())),
        ),
        ("rounds", Value::int(plan.rounds.into())),
        ("previous", previous.unwrap_or(Value::None)),
        ("kept_sandboxes", Value::List(kept.map(string).collect())),
    ])))
}

/// The harness that runs the tester on `route`, and its program.
fn program<'a>(
    tester: &Tester<'a>,
    route: &ResolvedRoute,
) -> (&'static ReviewHarness, TesterProgram<'a>) {
    match route.harness == "codex" {
        true => (&review::CODEX, tester.codex),
        false => (&review::CLAUDE, tester.claude),
    }
}

/// Why the tester of `route` cannot run on this machine, as far as that shows before a start.
fn unavailable(step: &FunctionalStep<'_>, route: &ResolvedRoute) -> Result<Option<Refusal>> {
    let runtime_root = step.writer.runtime_root;
    let (harness, program) = program(&step.tester, route);
    let binary = program.binary;
    match harness.keeps_sessions {
        true => codex_tester::selection_error(program.operator_home, binary, runtime_root),
        false => {
            let probe = step.host.probe;
            review::claude_selection_error(binary, runtime_root, probe, step.interrupts)
        }
    }
}

type Selection = route_select::Selection<Refusal, UsageHold>;

/// Goes once through the routes: the first one whose tester can run here and that the budget admits.
fn select(
    step: &FunctionalStep<'_>,
    chain: &[ResolvedRoute],
    mut usage_gate: Option<&mut UsageGate<'_>>,
) -> Result<Selection> {
    // An error ends the walk: no route after it is looked at or asked about.
    let failed = RefCell::new(None);
    let has_failed = || failed.borrow().is_some();
    let probe = |route: &ResolvedRoute| {
        if has_failed() {
            return None;
        }
        unavailable(step, route).unwrap_or_else(|error| {
            *failed.borrow_mut() = Some(error);
            None
        })
    };
    let admit = |route: &ResolvedRoute, provider: &str| {
        let provider = match provider == usage::PROVIDER_CODEX {
            true => usage::PROVIDER_CODEX,
            false => usage::PROVIDER_CLAUDE,
        };
        let gate = usage_gate.as_mut().filter(|_| !has_failed());
        let admitted = gate.map_or(Ok(Admission::Token(None)), |gate| gate(route, provider));
        admitted.unwrap_or_else(|error| {
            *failed.borrow_mut() = Some(error.into());
            Admission::Token(None)
        })
    };
    let selected = route_select::select(chain, probe, admit)?;
    match failed.into_inner() {
        Some(error) => Err(error),
        None => Ok(selected),
    }
}

/// The gate that the Controller makes of the step's own one, with its own code and words.
fn stop_gate(step: &FunctionalStep<'_>, code: &str, facts: &StopFacts) -> Result<Decision> {
    let words = fr::gate_text(code, facts)?;
    let (repo, item) = (Repo::from(step.writer.repo), Item::from(step.work_item));
    Ok(gate_for(
        &repo,
        Some(item),
        step.decision,
        code,
        &words,
        &[],
    )?)
}

/// The one record of a stop before any run. `block` is its `functional` block.
fn stop_before_run(
    step: &FunctionalStep<'_>,
    gate: &Decision,
    block: Vec<(&str, Value)>,
    mut run: Option<&mut RunRecord<'_>>,
) -> Result<Tested> {
    let job_id = (step.new_job_id)()?;
    let ended = NoLaunch {
        work_item_id: Some(&step.work_item.work_item_id),
        observed_phase: &step.decision.observed_phase,
        pre_state: step.pre_state,
        decision: gate,
        status: STATUS_GATE_BLOCKED,
        extra: vec![("functional".to_owned(), dict(block))],
    };
    let record = no_launch_record(&step.writer, &job_id, ended, run.as_deref_mut())?;
    notify_job_record(&record, run.as_deref().map(RunRecord::run_id));
    Ok(Tested::Record(record))
}

fn skipped(selected: &Selection) -> Value {
    let skipped = selected.skipped.iter().map(|(position, harness, cause)| {
        dict(vec![
            ("position", Value::int(*position as i64)),
            ("harness", string(harness)),
            ("cause", string(*cause)),
        ])
    });
    Value::List(skipped.collect())
}

/// Runs the tester at the gate and records its results, instead of recording the gate as blocked. What
/// stops the test before the budget is asked leaves one record, and an error there leaves nothing.
pub fn run_functional_job(
    step: &FunctionalStep<'_>,
    usage_gate: Option<&mut UsageGate<'_>>,
    mut run: Option<&mut RunRecord<'_>>,
) -> Result<Tested> {
    let (writer, decision) = (&step.writer, step.decision);
    let info = decision.protocol.as_ref().ok_or_else(|| {
        let message = "'NoneType' object has no attribute 'document'";
        python_error("AttributeError", message)
    })?;
    let runtime_root = writer.runtime_root;
    let item = step.work_item.work_item_id.as_str();
    let plan = plan(runtime_root, writer.repo, item, decision, step.interrupts)?;
    let head = || optional(plan.head.as_deref());
    if let Some(stop) = &plan.stop {
        let facts = StopFacts {
            detail: &stop.detail,
            partial: stop.is_partial,
            rounds: Some(plan.rounds),
            ..StopFacts::default()
        };
        let gate = stop_gate(step, stop.code, &facts)?;
        let block = vec![("gate", string(stop.code)), ("head", head())];
        return stop_before_run(step, &gate, block, run);
    }
    let Some((candidate, flows)) = &plan.subject else {
        return Err(python_error("AttributeError", "no candidate").into());
    };

    let chain = step.routes.chain(FUNCTIONAL_TESTER);
    let chain = chain.map_err(|message| python_error("ValueError", message))?;
    let mut selected = select(step, &chain, usage_gate)?;
    // Only a route with others to fall back to says how it was chosen.
    let passed_over = (chain.len() > 1).then(|| skipped(&selected));
    if let Some(mut hold) = selected.hold.take() {
        hold.preflight_events = step.preflight_events.to_vec();
        return Ok(Tested::Held(hold));
    }
    if let Some(refusal) = &selected.error {
        let facts = StopFacts {
            detail: &refusal.message,
            ..StopFacts::default()
        };
        let gate = stop_gate(step, GATE_TESTER_UNAVAILABLE, &facts)?;
        let cause = refusal.fact("cause").cloned().unwrap_or(Value::None);
        let mut block = vec![
            ("gate", string(GATE_TESTER_UNAVAILABLE)),
            ("head", head()),
            ("detail", string(&refusal.message)),
            ("cause", cause),
        ];
        block.extend(passed_over.map(|skipped| ("selection", skipped)));
        return stop_before_run(step, &gate, block, run);
    }
    let position = selected.position.unwrap_or_default();
    let route = &chain[position];
    let (harness, program) = program(&step.tester, route);

    let selection = passed_over.map(|skipped| {
        dict(vec![
            ("position", Value::int(position as i64)),
            ("length", Value::int(chain.len() as i64)),
            ("skipped", skipped),
        ])
    });
    let mut job = Job {
        step,
        info,
        candidate,
        flows,
        harness,
        program,
        // The rules of the routing give every route of the tester a model.
        model: route.model.as_deref().unwrap_or("None"),
        effort: route.effort.as_deref(),
        is_chosen: selection.is_some(),
        own: OwnJob {
            writer: *writer,
            now: step.now,
            job_id: &(step.new_job_id)()?,
            block: "functional",
            record: Value::None,
        },
    };
    job.own.record = job.first_record(route, selection)?;
    let token = selected.token.take();
    let (token_text, settings) = (token.as_deref(), step.controller_settings);
    job.own
        .plan(token_text, settings, fr::JOB_COMMAND, run.as_deref_mut())?;
    let nothing = &LaunchResult::default();
    match job.own.check_gate(decision, "tester", step.interrupts)? {
        Gate::Current => {}
        Gate::Stale(ending) => {
            let ended = job.finish(nothing, ending.into(), run);
            return ended.map(Tested::Record);
        }
        Gate::Unknown(ending, error) => {
            job.finish(nothing, ending.into(), run)?;
            return Err(error.into());
        }
    }
    job.own.write_launched()?;
    job.test(token, run).map(Tested::Record)
}

/// The end of a functional test, with the gate that it stops at.
pub(super) struct End {
    pub ending: Ending,
    gate: Option<Decision>,
}

impl From<Ending> for End {
    fn from(ending: Ending) -> Self {
        End { ending, gate: None }
    }
}

pub(super) struct Job<'a> {
    pub step: &'a FunctionalStep<'a>,
    pub info: &'a ProtocolInfo,
    pub candidate: &'a Candidate,
    pub flows: &'a [Flow],
    harness: &'static ReviewHarness,
    program: TesterProgram<'a>,
    model: &'a str,
    effort: Option<&'a str>,
    /// Whether the route was chosen among several.
    is_chosen: bool,
    pub own: OwnJob<'a>,
}

/// The Python class of an error, and its text.
fn named(error: &ReviewError) -> (&'static str, String) {
    let class = match error {
        ReviewError::Refused(refusal) => refusal.kind.class_name(),
        ReviewError::Raised(error) => error.class_name(),
        ReviewError::Interrupted => "KeyboardInterrupt",
    };
    (class, error.to_string())
}

/// `outcome` first, then `fields`.
pub(super) fn ended_with(outcome: &str, fields: Value) -> Value {
    merged(dict(vec![("outcome", string(outcome))]), fields)
}

impl Job<'_> {
    /// The first record of the job. It names the head, the checklist and the state that the results are
    /// for.
    fn first_record(&self, route: &ResolvedRoute, selection: Option<Value>) -> Result<Value> {
        let (step, info) = (self.step, self.info);
        let home = self.program.operator_home;
        let credentials = py_join(home, Path::new(self.harness.credentials.file));
        let created_at = now(step.writer.clock);
        let flows = self.flows.iter().map(|flow| flow.flow_id.as_str());
        let mut block = dict(vec![
            ("row", string(&info.row)),
            ("action_id", optional(info.action_id.as_deref())),
            ("state_identity", optional(info.state_identity.as_deref())),
            ("head", string(&self.candidate.head)),
            ("checklist_blob", string(&self.candidate.checklist_blob)),
            ("flows", strings(flows)),
            ("harness", string(self.harness.name)),
            ("launched", Value::Bool(false)),
            (
                "timeout_seconds",
                Value::int(step.tester.timeout_seconds.into()),
            ),
            ("operator_home", string(path_text(home))),
            (
                "captured_digest",
                review::sha256_file(&credentials).map_or(Value::None, Value::Str),
            ),
            ("outcome", Value::None),
            ("recorded", Value::List(Vec::new())),
            ("all_recorded", Value::Bool(false)),
        ]);
        let mut worker_route = route.to_record();
        let source = string(step.config_source);
        set(&mut worker_route, "config_source", source);
        if let Some(selection) = selection {
            let skipped = selection.get("skipped").cloned();
            set(&mut block, "selection", skipped.unwrap_or(Value::None));
            set(&mut worker_route, "selection", selection);
        }
        let planned = Planned {
            kind: FUNCTIONAL_KIND,
            work_item_id: &step.work_item.work_item_id,
            decision: step.decision,
            pre_state: step.pre_state,
            selected_action: own_action(FUNCTIONAL_KIND, fr::JOB_COMMAND, step.decision),
            lifecycle_lock: step.lifecycle_lock,
            worker_route,
            blocks: vec![
                ("protocol", protocol_block(info, (step.now_ns)())?),
                ("functional", block),
            ],
        };
        let job_id = self.own.job_id;
        Ok(planned_record(&step.writer, job_id, planned, created_at))
    }

    /// The start of the tester up to the end of the job.
    fn test(&mut self, token: Option<String>, run: Option<&mut RunRecord<'_>>) -> Result<Value> {
        let digests = admitted_digests(&Repo::from(self.step.writer.repo));
        let ticker = self.own.ticker(token)?;
        let mut out = LaunchResult::default();
        let mut is_spawned = false;
        let launched = self.launch(ticker.as_ref(), &mut is_spawned, &mut out);
        // The renewals go on until the end of a failed launch is written.
        match launched {
            Ok(()) => drop(ticker),
            Err(error) => return self.end_failed_launch(error, is_spawned, &out, run),
        }
        let mut record = Value::None;
        let concluded = Settlement::<ReviewError>::after(|| {
            record = self.end_test(&out, digests.as_ref(), run)?;
            Ok(())
        });
        // The sandbox goes in every case, unless it is to be looked at; an error here is the one told.
        review::settle_functional(&out)?;
        concluded.finish()?;
        Ok(record)
    }

    fn launch(
        &mut self,
        ticker: Option<&UsageTicker>,
        is_spawned: &mut bool,
        out: &mut LaunchResult,
    ) -> Result<()> {
        let (step, program) = (self.step, self.program);
        let (host, interrupts) = (step.host, step.interrupts);
        let (candidate, flows) = (self.candidate, self.flows);
        let (runtime_root, job_id) = (step.writer.runtime_root, self.own.job_id);
        let work_item_id = step.work_item.work_item_id.as_str();
        let timeout = Duration::from_secs(step.tester.timeout_seconds.into());
        let (model, effort) = (self.model, self.effort);
        let is_codex = self.harness.keeps_sessions;
        let mut on_spawn = |pid: i32, pgid: i32| {
            *is_spawned = true;
            self.own.name_process(pid, pgid).map_err(to_review)?;
            ticker.map_or(Ok(()), UsageTicker::start).map_err(to_review)
        };
        if is_codex {
            let plan = CodexFunctionalPlan {
                candidate,
                flows,
                runtime_root,
                job_id,
                work_item_id,
                operator_home: program.operator_home,
                binary: program.binary,
                launch: Launch {
                    model,
                    // Python writes a missing effort like this too, and Codex refuses it.
                    effort: effort.unwrap_or("None"),
                },
                timeout,
                stand_ins: host.stand_ins,
                inherited_env: host.inherited_env,
                real_home: host.real_home,
                system_dirs: host.codex_system_dirs,
                system_dir: host.codex_system_dir,
                interrupts,
            };
            return codex_tester::launch_codex_functional(&plan, Some(&mut on_spawn), out);
        }
        let plan = review::FunctionalPlan {
            candidate,
            flows,
            runtime_root,
            job_id,
            work_item_id,
            operator_home: program.operator_home,
            binary: program.binary,
            model,
            effort,
            timeout,
            interpreter: host.stand_ins.interpreter,
            tmp_roots: host.tmp_roots,
            probe: host.probe,
            system_dir: host.claude_system_dir,
            inherited_env: host.inherited_env,
            interrupts,
        };
        review::launch_functional(&plan, Some(&mut on_spawn), out)
    }

    /// The end after a launch that failed. Nothing of the tester runs any more. One that never started
    /// gives its reservation back; one that did has used allowance and is charged.
    fn end_failed_launch(
        &mut self,
        error: ReviewError,
        is_spawned: bool,
        out: &LaunchResult,
        run: Option<&mut RunRecord<'_>>,
    ) -> Result<Value> {
        let not_started = || ("not_started", Value::Bool(!is_spawned));
        let credentials = ("credentials", fact(out, "credentials"));
        let refusal = match error {
            ReviewError::Refused(refusal) if refusal.kind == RefusalKind::TesterUnavailable => {
                let facts = StopFacts {
                    detail: &refusal.message,
                    ..StopFacts::default()
                };
                let fields = dict(vec![not_started(), credentials]);
                let outcome = fr::OUTCOME_UNAVAILABLE;
                let end = self.stop(GATE_TESTER_UNAVAILABLE, outcome, fields, &facts)?;
                return self.finish(out, end, run);
            }
            ReviewError::Interrupted => {
                let mut fields = vec![credentials];
                fields.extend((!is_spawned).then(not_started));
                let message =
                    "the functional tester was interrupted (Ctrl-C); its process group was killed";
                let evidence = vec![
                    ("code", string(FUNCTIONAL_INTERRUPTED_CODE)),
                    ("message", string(message)),
                ];
                let fields = ended_with(fr::OUTCOME_INTERRUPTED, dict(fields));
                let ending = Ending::new(STATUS_INCOMPLETE, fields, evidence);
                self.finish(out, ending.into(), run)?;
                return Err(ReviewError::Interrupted);
            }
            ReviewError::Raised(Raised::Refusal(refusal))
                if refusal.kind == ErrorKind::ReviewLaunchRefusedError =>
            {
                refusal
            }
            error => {
                let (class, message) = named(&error);
                let fields = vec![not_started(), ("detail", string(&message)), credentials];
                let evidence = vec![("code", string(class)), ("message", string(message))];
                let fields = ended_with(fr::OUTCOME_ERROR, dict(fields));
                let ending = Ending::new(STATUS_FAILED, fields, evidence);
                self.finish(out, ending.into(), run)?;
                return Err(error);
            }
        };
        let fields = vec![
            not_started(),
            ("detail", string(&refusal.message)),
            credentials,
        ];
        let evidence = vec![
            ("code", string(FUNCTIONAL_REFUSED_CODE)),
            ("message", string(&refusal.message)),
            ("evidence", Value::Dict(refusal.evidence)),
        ];
        let fields = ended_with(fr::OUTCOME_ERROR, dict(fields));
        let ending = Ending::new(STATUS_FAILED, fields, evidence);
        self.finish(out, ending.into(), run)
    }

    /// The end after a run. An error on the way, but no Ctrl-C, ends the job as failed, unless its end is
    /// already written.
    fn end_test(
        &mut self,
        out: &LaunchResult,
        digests: Option<&protocol::Digests>,
        mut run: Option<&mut RunRecord<'_>>,
    ) -> Result<Value> {
        let ended = self
            .conclude(out, digests)
            .and_then(|end| self.finish(out, end, run.as_deref_mut()));
        let error = match ended {
            Err(error) if !matches!(error, ReviewError::Interrupted) => error,
            ended => return ended,
        };
        if !self.own.has_ended() {
            let (class, message) = named(&error);
            let fields = dict(vec![
                ("detail", string(&message)),
                ("credentials", fact(out, "credentials")),
            ]);
            let evidence = vec![("code", string(class)), ("message", string(message))];
            let fields = ended_with(fr::OUTCOME_ERROR, fields);
            let ending = Ending::new(STATUS_FAILED, fields, evidence);
            self.finish(out, ending.into(), run)?;
        }
        Err(error)
    }

    /// The end at a gate of the Controller's own.
    pub fn stop(
        &self,
        code: &'static str,
        outcome: &str,
        mut fields: Value,
        facts: &StopFacts,
    ) -> Result<End> {
        let gate = stop_gate(self.step, code, facts)?;
        set(&mut fields, "gate", string(code));
        set(&mut fields, "detail", string(facts.detail));
        let mut ending = Ending::new(STATUS_GATE_BLOCKED, ended_with(outcome, fields), vec![]);
        ending.evidence = None;
        Ok(End {
            ending,
            gate: Some(gate),
        })
    }

    /// Ends the job with the gate that it stops at and, when the tester was started, what it used.
    fn finish(
        &mut self,
        out: &LaunchResult,
        end: End,
        run: Option<&mut RunRecord<'_>>,
    ) -> Result<Value> {
        let mut ended = self.own.ended(end.ending);
        if let Some(gate) = end
            .gate
            .as_ref()
            .and_then(|decision| decision.gate.as_ref())
        {
            set(
                &mut ended.record,
                "human_gate_pending",
                human_gate_dict(gate),
            );
        }
        if let Some(block) = end.gate.as_ref().and_then(protocol_gate_block) {
            set(&mut ended.record, "protocol_gate", block);
        }
        let mut streamed = out.get("telemetry").cloned();
        streamed = streamed.filter(|block| matches!(block, Value::Dict(_)));
        let has_stream = streamed.is_some();
        if let Some(mut block) = streamed {
            if self.is_chosen {
                let dimensions = telemetry::dimensions(&self.own.record)?;
                for key in ["chain_position", "chain_skipped"] {
                    let found = dimensions.get(key).cloned();
                    set(&mut block, key, found.unwrap_or(Value::None));
                }
            }
            set(&mut ended.record, "telemetry", block);
        }
        ended.add_usage(self.harness, out, self.model);
        if ended.is_started && self.harness.keeps_sessions && !has_stream {
            let seconds = ended.seconds.map_or(Value::None, Value::int);
            let block = codex_tester_telemetry(&self.own.record, &seconds);
            set(&mut ended.record, "telemetry", block);
        }
        let details = ["outcome", "gate", "detail"];
        Ok(self.own.end(ended, out, details, run)?)
    }
}
