//! One step: at most one job against the target.
//!
//! [`execute_step`] holds the target's lifecycle lock for all of it. The order is:
//!
//! 1. the lock, and the refusal while another job of the target waits for `resume`;
//! 2. the state, and the charges that a lost Controller left;
//! 3. the preflight of the milestone branch;
//! 4. [`plan_step`], which decides;
//! 5. what the plan says. For a worker that is the choice of the route, which reserves budget, and
//!    then the job's record, first `PLANNED`; `launch` does the rest.
//!
//! A reservation belongs to the record as soon as there is one. Until then this module gives it back
//! when something fails.

use std::cell::RefCell;
use std::path::Path;
use std::time::Duration;

use workflow_core::clock::Clock;
use workflow_core::pyfmt::os::{path_text, py_join};

use super::events::of_branch;
use super::launch::{launch_job, JobLaunch};
use super::plan::{is_codex_harness, refuse_without_protocol, without_report};
use super::record::{now, set};
use super::{
    branch_binding_block, branch_gate_record, dict, identity_block, launcher_error, lock_lifecycle,
    no_launch_record, notify_branch_gate, notify_job_record, notify_merge_events,
    notify_release_published, persist, plan_step, pr_report_row, protocol_block, python_error,
    read_job_record, recover_merge_notices, refuse_pending_jobs, run_functional_job, run_pr_report,
    run_review_job, selected_action_dict, string, supervisor_lock, usage_start_block, Accounts,
    Decided, EndReadings, FunctionalStep, JobError, NewJobId, Next, NoLaunch, PlannedReview,
    Planning, ReportError, ReportStep, Resuming, ReviewStep, Reviewed, RunRecord, StepPlan,
    Supervising, Tested, Tester, TesterHost, UsageGate, UsageHold, Writer, STATUS_DECLINED,
    STATUS_GATE_BLOCKED, STATUS_HANDOFF_PENDING, STATUS_PLANNED, TERMINAL_STATUSES,
};
use crate::codex_carry::{CarryError, CarryStop};
use crate::codex_worker_tree::{scrubbed_runner, CodexTreeError, TreeError};
use crate::decision::{Decision, Phase};
use crate::forge::Forge;
use crate::functional_review;
use crate::gitrepo::subprocess::also_when_interrupted;
use crate::gitrepo::Runner;
use crate::identity::ControllerIdentity;
use crate::job::Processes;
use crate::lock::LifecycleLock;
use crate::milestone_branch::{
    self, keyboard_interrupt, waiting_preflight, Context, OnWait, WaitError, WaitInterrupted,
    WaitSeams, MILESTONE_COMPLETE,
};
use crate::pynum::Num;
use crate::review::Compose;
use crate::route_select::{self, Admission, Selection};
use crate::routing::{ResolvedRoute, CONFIG_SOURCE_NONE};
use crate::target_state::{self, WorkItemView};
use crate::usage;
use crate::value::Value;

/// `reason` of the step that closed a milestone branch out after its release.
pub const REASON_CLOSED_OUT_RELEASED: &str = "closed_out_released";

/// Everything that a step is given.
#[derive(Clone, Copy)]
pub struct Step<'a> {
    pub plan: Planning<'a>,
    pub identity: &'a ControllerIdentity,
    pub clock: &'a dyn Clock,
    /// The time of the usage budget, see [`usage_now`](super::usage_now).
    pub now: fn() -> f64,
    /// The time in nanoseconds since 1970.
    pub now_ns: fn() -> u64,
    pub new_job_id: &'a NewJobId<'a>,
    pub processes: &'a Processes<'a>,
    /// How long the worker may run, in seconds. `None` waits as long as it takes.
    pub timeout: Option<f64>,
    /// See [`Supervising::drain_detach_seconds`].
    pub drain_detach_seconds: Option<&'a Num>,
    /// The settings in force, for the record of a job that is started.
    pub controller_settings: Option<&'a Value>,
    /// The setting `merge.auto`.
    pub auto_merge: bool,
    /// How long a gate that clears by itself is waited for; 0 does not wait.
    pub wait_seconds: u64,
    pub poll_seconds: u64,
    /// Told once for each gate that is waited for: its code and the end of the wait.
    pub on_wait: Option<&'a OnWait<'a>>,
    /// Used when [`Planning::is_functional`] is on.
    pub tester: Tester<'a>,
    pub host: StepHost<'a>,
}

/// What a step gets of this machine.
#[derive(Clone, Copy)]
pub struct StepHost<'a> {
    /// The sandbox of Codex and our own environment are for every worker; `CODEX_HOME` of that
    /// environment names the operator's Codex home.
    pub tester: TesterHost<'a>,
    pub compose: Option<Compose<'a>>,
    pub review_system_dir: Option<&'a Path>,
    /// Makes the forge of a repository; `None` is GitHub's own program.
    pub forge: Option<MakeForge<'a>>,
    /// Makes what runs Git when a Codex job looks for claims in the managed repository; `None` is the
    /// scrubbed Git of every other command.
    pub claims_git: Option<MakeRunner<'a>>,
}

impl StepHost<'_> {
    /// What runs the Git commands of the look for claims. `ceiling` is the folder above which no
    /// repository is looked for.
    pub(super) fn claims_runner(&self, ceiling: &Path) -> Box<Runner<'static>> {
        match self.claims_git {
            Some(make) => make(ceiling),
            None => Box::new(scrubbed_runner(ceiling)),
        }
    }
}

/// Makes a runner of Git from the folder above which no repository is looked for.
pub type MakeRunner<'a> = &'a dyn Fn(&Path) -> Box<Runner<'static>>;

/// Makes a forge from the `OWNER/NAME` of its repository.
pub type MakeForge<'a> = &'a dyn Fn(&str) -> Box<dyn Forge>;

/// How a step ended.
#[derive(Debug)]
pub enum Stepped {
    /// The last record of the step's job.
    Record(Value),
    /// There was nothing to do, and nothing was recorded.
    NoAction(Box<Decision>),
    /// The usage budget admits no job now. Nothing was recorded.
    Held(UsageHold),
}

/// A refusal whose Python class has no [`ErrorKind`](crate::errors::ErrorKind).
#[derive(Clone, Debug)]
pub struct OtherRefusal {
    /// The Python class.
    pub class: &'static str,
    pub message: String,
    pub evidence: Vec<(String, Value)>,
}

/// Why a step gave no result.
#[derive(Clone, Debug)]
pub enum StepError {
    Job(JobError),
    Refused(OtherRefusal),
    /// Ctrl-C while the step waited at a gate.
    WaitInterrupted(WaitInterrupted),
}

pub(super) type Result<T, E = StepError> = std::result::Result<T, E>;

impl StepError {
    pub(super) fn other(
        class: &'static str,
        message: String,
        evidence: Vec<(String, Value)>,
    ) -> Self {
        StepError::Refused(OtherRefusal {
            class,
            message,
            evidence,
        })
    }

    pub(super) const INTERRUPTED: Self = StepError::Job(JobError::Interrupted);

    pub fn is_interrupt(&self) -> bool {
        match self {
            StepError::Job(JobError::Interrupted) | StepError::WaitInterrupted(_) => true,
            // A wait for a lock knows a Ctrl-C only as Python's exception.
            StepError::Job(JobError::Raised(error)) => error.class() == "KeyboardInterrupt",
            _ => false,
        }
    }

    /// The Python class.
    pub(super) fn class(&self) -> &str {
        match self {
            StepError::Job(JobError::Refused(error)) => error.kind.class_name(),
            StepError::Job(JobError::Raised(error)) => error.class(),
            StepError::Refused(error) => error.class,
            _ => "KeyboardInterrupt",
        }
    }

    /// `str(exc)`
    pub(super) fn message(&self) -> &str {
        match self {
            StepError::Job(JobError::Refused(error)) => &error.message,
            StepError::Job(JobError::Raised(error)) => error.message(),
            StepError::Refused(error) => &error.message,
            _ => "",
        }
    }

    /// The evidence of a refusal by the Controller; `None` for every other error.
    pub(super) fn evidence(&self) -> Option<Value> {
        match self {
            StepError::Job(JobError::Refused(error)) => Some(Value::Dict(error.evidence.clone())),
            StepError::Refused(error) => Some(Value::Dict(error.evidence.clone())),
            _ => None,
        }
    }
}

impl<E: Into<JobError>> From<E> for StepError {
    fn from(error: E) -> Self {
        StepError::Job(error.into())
    }
}

impl From<ReportError> for StepError {
    fn from(error: ReportError) -> Self {
        match error {
            ReportError::Job(error) => error.into(),
            ReportError::WaitInterrupted(wait) => StepError::WaitInterrupted(wait),
        }
    }
}

impl From<WaitError> for StepError {
    fn from(error: WaitError) -> Self {
        match error {
            WaitError::Interrupted(wait) => StepError::WaitInterrupted(wait),
            WaitError::Raised(error) => of_branch(error).into(),
        }
    }
}

impl From<functional_review::ReviewError> for StepError {
    fn from(error: functional_review::ReviewError) -> Self {
        match error {
            functional_review::ReviewError::Refused(error) => {
                StepError::other(error.kind.class_name(), error.message, error.evidence)
            }
            functional_review::ReviewError::Raised(error) => error.into(),
            functional_review::ReviewError::Interrupted => StepError::INTERRUPTED,
        }
    }
}

impl From<TreeError> for StepError {
    fn from(error: TreeError) -> Self {
        match error {
            TreeError::Refused(error) => {
                StepError::other(CodexTreeError::CODE, error.message, error.evidence)
            }
            TreeError::Raised(error) => error.into(),
            TreeError::Interrupted => StepError::INTERRUPTED,
        }
    }
}

impl From<CarryStop> for StepError {
    fn from(error: CarryStop) -> Self {
        match error {
            CarryStop::Refused(error) => {
                StepError::other(CarryError::CODE, error.message, error.evidence)
            }
            CarryStop::NoClone(error) => TreeError::Refused(error).into(),
            CarryStop::Raised(error) => error.into(),
            CarryStop::Interrupted => StepError::INTERRUPTED,
        }
    }
}

/// The outcome of a step that closed `binding` out after the wait for its release: there is nothing to
/// do, and the evidence names the release.
pub fn closed_out_decision(binding: &Value) -> super::Result<Decision> {
    let release = binding.get("release");
    let release = release.ok_or_else(|| python_error("KeyError", "'release'"))?;
    Ok(Decision {
        observed_phase: Phase::named(MILESTONE_COMPLETE),
        evidence: vec![milestone_branch::release_text(release).map_err(of_branch)?],
        action: None,
        automatic: false,
        gate: None,
        declined: false,
        reason: REASON_CLOSED_OUT_RELEASED.to_owned(),
        protocol: None,
        gate_code: None,
    })
}

/// Records what the operator does with a pull request that was closed without a merge, and returns the
/// binding's record. `on` is the target, whose lifecycle lock this holds meanwhile.
pub fn acknowledge_milestone_binding(
    on: &Supervising<'_>,
    work_item_id: &str,
    disposition: &str,
) -> super::Result<Value> {
    refuse_unnameable_roots(on)?;
    let _lock = lock_lifecycle(on.runtime_root, on.root, on.processes)?;
    let mut ctx = Context::new(on.root, on.runtime_root);
    ctx.clock = Box::new(|| on.clock.utc_now_stamp());
    let written = milestone_branch::acknowledge(&ctx, work_item_id, disposition);
    // A Ctrl-C reaches Git too, and then it is why the command failed.
    if written.is_err() {
        on.interrupts.check()?;
    }
    written.map_err(of_branch)
}

/// Before the first command and the first write.
fn refuse_unnameable_roots(on: &Supervising<'_>) -> super::Result<()> {
    let on = Supervising {
        drain_detach_seconds: None,
        ..*on
    };
    Resuming { on, drift: None }.refuse_unnameable_roots()
}

/// Runs at most one job. `usage_gate` admits it to the usage budget; `None` is a budget that is off. A
/// job is told to `run`, the open run.
///
/// After a Ctrl-C the record of a worker that runs stays `LAUNCHED`, for `resume`.
pub fn execute_step(
    step: &Step<'_>,
    usage_gate: Option<&mut UsageGate<'_>>,
    run: Option<&mut RunRecord<'_>>,
) -> Result<Stepped> {
    step.carry_out(usage_gate, run)
        .map_err(|error| match error {
            error @ StepError::WaitInterrupted(_) => error,
            error if error.is_interrupt() => StepError::INTERRUPTED,
            error => error,
        })
}

impl<'a> Step<'a> {
    pub(super) fn writer(&self) -> Writer<'a> {
        Writer {
            runtime_root: self.plan.runtime_root,
            repo: self.plan.repo,
            identity: self.identity,
            clock: self.clock,
        }
    }

    fn make_job_id(&self) -> super::Result<String> {
        (self.new_job_id)().map_err(JobError::Raised)
    }

    /// Where the routing came from.
    fn config_source(&self) -> &'a str {
        let source = self.plan.routes.config_source.as_deref();
        source.unwrap_or(CONFIG_SOURCE_NONE)
    }

    fn accounts(&self) -> Accounts<'_> {
        Accounts {
            runtime_root: self.plan.runtime_root,
            now: &self.now,
            clock: self.clock,
        }
    }

    fn supervising(&self) -> Supervising<'a> {
        Supervising {
            runtime_root: self.plan.runtime_root,
            root: &self.plan.repo.root,
            generation: self.identity.generation.as_ref(),
            processes: self.processes,
            drain_detach_seconds: None,
            clock: self.clock,
            now: self.now,
            interrupts: self.plan.interrupts,
        }
    }

    fn carry_out(
        &self,
        usage_gate: Option<&mut UsageGate<'_>>,
        run: Option<&mut RunRecord<'_>>,
    ) -> Result<Stepped> {
        let on = self.supervising();
        refuse_unnameable_roots(&on)?;
        refuse_without_protocol(self.plan.repo)?;
        let lifecycle = lock_lifecycle(on.runtime_root, on.root, on.processes)?;
        refuse_pending_jobs(on.runtime_root, on.root, on.generation, on.processes)?;
        on.interrupts.check()?;
        self.locked(&lifecycle, usage_gate, run)
    }

    fn locked(
        &self,
        lifecycle: &LifecycleLock,
        usage_gate: Option<&mut UsageGate<'_>>,
        mut run: Option<&mut RunRecord<'_>>,
    ) -> Result<Stepped> {
        let (root, runtime_root) = (self.plan.repo.root.as_path(), self.plan.runtime_root);
        let interrupts = self.plan.interrupts;
        let run_id = run.as_deref().map(|run| run.run_id().to_owned());
        let run_id = run_id.as_deref();
        let snapshot = target_state::read(root)?;
        if usage_gate.is_some() {
            self.accounts().settle(false)?;
        }
        let events = RefCell::new(Vec::new());
        let mut ctx = Context::new(root, runtime_root);
        ctx.clock = Box::new(|| self.clock.utc_now_stamp());
        ctx.events = Some(&events);
        ctx.auto_merge = self.auto_merge;
        ctx.wait_seconds = self.wait_seconds;
        ctx.poll_seconds = self.poll_seconds;
        if let Some(forge) = self.host.forge {
            ctx.forge_factory = Some(Box::new(|name| forge(name)));
        }
        let started = (ctx.clock)();
        // A merge that an earlier step saw is told before the preflight moves its binding on.
        recover_merge_notices(root, runtime_root, run_id);
        interrupts.check()?;
        let sleep = |seconds| {
            let slept = interrupts.sleep(Duration::from_secs_f64(seconds));
            slept.map_err(|_| keyboard_interrupt())
        };
        let seams = WaitSeams {
            on_wait: self.on_wait,
            sleep: Some(&sleep),
            monotonic: None,
        };
        let preflight = waiting_preflight(&ctx, self.plan.work_item_id, &seams);
        // However the preflight ended, also by a Ctrl-C: a merge that it saw has happened.
        let events_so_far = events.borrow().clone();
        also_when_interrupted(|| {
            notify_merge_events(root, runtime_root, &started, &events_so_far, run_id);
        });
        if let Err(WaitError::Interrupted(wait)) = preflight {
            return Err(StepError::WaitInterrupted(wait));
        }
        // A Ctrl-C reaches Git and the forge's program too: what they said then is no outcome.
        interrupts.check()?;
        let decided = match plan_step(&self.plan, snapshot, preflight?, &events_so_far)? {
            StepPlan::BranchGate(gate) => {
                let now = (ctx.clock)();
                let wait = self.wait_seconds;
                notify_branch_gate(root, runtime_root, &gate, wait, run_id, Some(&now));
                interrupts.check()?;
                let snapshot = target_state::read(root)?;
                let job_id = self.make_job_id()?;
                let (writer, run) = (&self.writer(), run.as_deref_mut());
                let record =
                    branch_gate_record(writer, &job_id, &snapshot, &gate, run, interrupts)?;
                notify_job_record(&record, run_id);
                return Ok(Stepped::Record(record));
            }
            StepPlan::ClosedOut(binding) => {
                notify_release_published(root, &binding, run_id);
                interrupts.check()?;
                return Ok(Stepped::NoAction(Box::new(closed_out_decision(&binding)?)));
            }
            StepPlan::Decided(decided) => *decided,
        };
        let mut next = decided.next.clone();
        if let Next::Report(_) = next {
            let report = ReportStep {
                writer: self.writer(),
                work_item: item_of(&decided)?,
                decision: &decided.decision,
                row: pr_report_row(&decided.decision).unwrap_or_default(),
                pre_state: &decided.pre_state,
                ctx: &ctx,
                seams: &seams,
                new_job_id: self.new_job_id,
                now_ns: self.now_ns,
                interrupts,
            };
            if let Some(record) = run_pr_report(&report, run.as_deref_mut())? {
                return Ok(Stepped::Record(record));
            }
            next = without_report(&self.plan, &decided)?;
        }
        let at = At {
            step: self,
            decided: &decided,
            lifecycle,
            events: &events_so_far,
        };
        let decision = &decided.decision;
        match next {
            Next::NoAction => Ok(Stepped::NoAction(Box::new(decided.decision))),
            Next::Gate(gate) => at.stop(&gate, STATUS_GATE_BLOCKED, run),
            Next::Declined => at.stop(decision, STATUS_DECLINED, run),
            Next::Handoff => at.stop(decision, STATUS_HANDOFF_PENDING, run),
            Next::Functional => at.functional(usage_gate, run),
            Next::Review(review) => at.review(&review, usage_gate, run),
            Next::Launch(chain) => at.launch(&chain, usage_gate, run),
            Next::Report(_) => unreachable!("a step without a report has another plan"),
        }
    }
}

/// The work item of a decision that needs one.
fn item_of(decided: &Decided) -> super::Result<&WorkItemView> {
    let missing = "type object 'NoWorkItemYet' has no attribute 'work_item_id'";
    let item = decided.item.as_ref();
    item.ok_or_else(|| python_error("AttributeError", missing))
}

/// The error to report when the budget was settled after `error`: only a Ctrl-C there comes before it.
fn first<T>(error: StepError, settled: std::result::Result<T, impl Into<JobError>>) -> StepError {
    let later = settled.err().map(|error| StepError::Job(error.into()));
    later.filter(StepError::is_interrupt).unwrap_or(error)
}

/// A decision that is carried out, under the lifecycle lock.
struct At<'a> {
    step: &'a Step<'a>,
    decided: &'a Decided,
    lifecycle: &'a LifecycleLock,
    /// What the preflight did.
    events: &'a [String],
}

/// The route that a job was admitted on.
struct Admitted {
    route: ResolvedRoute,
    token: Option<String>,
    /// How the route was chosen; `None` for a role with a single one.
    selection: Option<Value>,
}

enum Choice {
    Job(Box<Admitted>),
    Held(Box<UsageHold>),
}

impl At<'_> {
    /// The one record of a step that starts nothing.
    fn stop(
        &self,
        decision: &Decision,
        status: &'static str,
        mut run: Option<&mut RunRecord<'_>>,
    ) -> Result<Stepped> {
        let job_id = self.step.make_job_id()?;
        let item = self.decided.item.as_ref();
        let ended = NoLaunch {
            work_item_id: item.map(|item| item.work_item_id.as_str()),
            observed_phase: &self.decided.decision.observed_phase,
            pre_state: &self.decided.pre_state,
            decision,
            status,
            extra: Vec::new(),
        };
        let writer = &self.step.writer();
        let record = no_launch_record(writer, &job_id, ended, run.as_deref_mut())?;
        notify_job_record(&record, run.as_deref().map(RunRecord::run_id));
        Ok(Stepped::Record(record))
    }

    fn functional(
        &self,
        usage_gate: Option<&mut UsageGate<'_>>,
        run: Option<&mut RunRecord<'_>>,
    ) -> Result<Stepped> {
        let step = self.step;
        let test = FunctionalStep {
            writer: step.writer(),
            work_item: item_of(self.decided)?,
            decision: &self.decided.decision,
            pre_state: &self.decided.pre_state,
            tester: step.tester,
            routes: step.plan.routes,
            preflight_events: self.events,
            controller_settings: step.controller_settings,
            lifecycle_lock: self.lifecycle.path(),
            config_source: step.config_source(),
            new_job_id: step.new_job_id,
            now: step.now,
            now_ns: step.now_ns,
            host: step.host.tester,
            interrupts: step.plan.interrupts,
        };
        Ok(match run_functional_job(&test, usage_gate, run)? {
            Tested::Record(record) => Stepped::Record(record),
            Tested::Held(hold) => Stepped::Held(hold),
        })
    }

    fn review(
        &self,
        planned: &PlannedReview,
        usage_gate: Option<&mut UsageGate<'_>>,
        run: Option<&mut RunRecord<'_>>,
    ) -> Result<Stepped> {
        let (step, settings) = (self.step, &self.step.plan.review);
        let reviewer = planned.reviewer(settings);
        let review = ReviewStep {
            writer: step.writer(),
            work_item_id: &item_of(self.decided)?.work_item_id,
            decision: &self.decided.decision,
            pre_state: &self.decided.pre_state,
            reviewer: reviewer.expect("a review is planned for a reviewer of the settings"),
            stage: planned.stage,
            kind: planned.kind,
            mode: settings.mode,
            mode_source: settings.mode_source,
            lowered: planned.lowered.as_ref(),
            preflight_events: self.events,
            controller_settings: step.controller_settings,
            lifecycle_lock: self.lifecycle.path(),
            config_source: step.config_source(),
            new_job_id: step.new_job_id,
            now: step.now,
            compose: step.host.compose,
            system_dir: step.host.review_system_dir,
            inherited_env: step.host.tester.inherited_env,
            interrupts: step.plan.interrupts,
        };
        Ok(match run_review_job(&review, usage_gate, run)? {
            Reviewed::Record(record) => Stepped::Record(record),
            Reviewed::Held(hold) => Stepped::Held(hold),
        })
    }

    /// Goes once through the chain. Only the route that is taken has a reservation.
    fn admit(
        &self,
        chain: &[ResolvedRoute],
        mut usage_gate: Option<&mut UsageGate<'_>>,
    ) -> super::Result<Choice> {
        let held = |mut hold: UsageHold| {
            hold.preflight_events = self.events.to_vec();
            Ok(Choice::Held(Box::new(hold)))
        };
        if let [route] = chain {
            if let Some(error) = launcher_error(route)? {
                return Err(error.into());
            }
            let provider = match is_codex_harness(route)? {
                true => usage::PROVIDER_CODEX,
                false => usage::PROVIDER_CLAUDE,
            };
            let admitted =
                usage_gate.map_or(Ok(Admission::Token(None)), |gate| gate(route, provider));
            return match admitted? {
                Admission::Hold(hold) => held(hold),
                Admission::Token(token) => Ok(Choice::Job(Box::new(Admitted {
                    route: route.clone(),
                    token,
                    selection: None,
                }))),
            };
        }
        // An error ends the walk: no route after it is looked at or asked about.
        let failed = RefCell::new(None);
        let has_failed = || failed.borrow().is_some();
        let probe = |route: &ResolvedRoute| {
            if has_failed() {
                return None;
            }
            launcher_error(route).unwrap_or_else(|error| {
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
                *failed.borrow_mut() = Some(error);
                Admission::Token(None)
            })
        };
        let selected: Selection<_, UsageHold> = route_select::select(chain, probe, admit)?;
        if let Some(error) = failed.into_inner() {
            return Err(error);
        }
        if let Some(hold) = selected.hold {
            return held(hold);
        }
        if let Some(error) = selected.error.filter(|_| selected.route.is_none()) {
            return Err(error.into());
        }
        let skipped = selected.skipped.iter().map(|(position, harness, cause)| {
            dict(vec![
                ("position", Value::int(*position as i64)),
                ("harness", string(harness)),
                ("cause", string(*cause)),
            ])
        });
        let position = selected
            .position
            .map(|position| Value::int(position as i64));
        let selection = dict(vec![
            ("position", position.unwrap_or(Value::None)),
            ("length", Value::int(chain.len() as i64)),
            ("skipped", Value::List(skipped.collect())),
        ]);
        let route = selected
            .route
            .expect("a selection has a hold, an error or a route");
        Ok(Choice::Job(Box::new(Admitted {
            route,
            token: selected.token,
            selection: Some(selection),
        })))
    }

    fn launch(
        &self,
        chain: &[ResolvedRoute],
        usage_gate: Option<&mut UsageGate<'_>>,
        mut run: Option<&mut RunRecord<'_>>,
    ) -> Result<Stepped> {
        let Admitted {
            route,
            token,
            selection,
        } = match self.admit(chain, usage_gate)? {
            Choice::Held(hold) => return Ok(Stepped::Held(*hold)),
            Choice::Job(admitted) => *admitted,
        };
        let (step, runtime_root) = (self.step, self.step.plan.runtime_root);
        let job_id = &step.make_job_id()?;
        let record = self.planned_record(job_id, &route, selection, run.as_deref())?;
        let token = token.as_deref();
        let file = py_join(runtime_root, Path::new(&format!("jobs/{job_id}.json")));
        let record = match self.write_planned(job_id, record, token, run.as_deref_mut()) {
            Ok(record) => record,
            Err(error) => {
                // No record will ever account for the reservation.
                if let (Some(token), Err(_)) = (token, file.symlink_metadata()) {
                    let completion = usage::Completion {
                        end_readings: &Value::None,
                        outcome: usage::OUTCOME_NOT_STARTED,
                        now: &Value::Float((step.now)()),
                        usage_block: &Value::None,
                        stream_start: &Value::None,
                    };
                    let released = usage::complete(runtime_root, token, completion);
                    return Err(first(error.into(), released));
                }
                return Err(error.into());
            }
        };
        let accounts = step.accounts();
        let launched = (|| {
            let nothing_done = "nothing was launched";
            let interrupts = step.plan.interrupts;
            let supervisor =
                supervisor_lock(runtime_root, job_id, &Value::None, nothing_done, interrupts)?;
            let job = JobLaunch {
                step,
                decided: self.decided,
                route: &route,
                job_id,
                lifecycle: self.lifecycle,
                supervisor_lock: supervisor.path(),
            };
            launch_job(&job, record, run)
        })();
        let ended = match launched {
            Ok(ended) => ended,
            Err(error) => {
                // A record that is still LAUNCHED keeps its reservation: its worker may live.
                if let Some(record) = token.and_then(|_| read_job_record(&file)) {
                    let readings = EndReadings::OF_THE_RECORD;
                    let settled = accounts.account(record, readings, &TERMINAL_STATUSES);
                    return Err(first(error, settled));
                }
                return Err(error);
            }
        };
        if token.is_none() {
            return Ok(Stepped::Record(ended.record));
        }
        let readings = EndReadings {
            end: &ended.last,
            first: &ended.first,
        };
        let record = accounts.account(ended.record, readings, &TERMINAL_STATUSES)?;
        Ok(Stepped::Record(record))
    }

    fn planned_record(
        &self,
        job_id: &str,
        route: &ResolvedRoute,
        selection: Option<Value>,
        run: Option<&RunRecord<'_>>,
    ) -> super::Result<Value> {
        let (step, decided) = (self.step, self.decided);
        let created_at = now(step.clock);
        let item = decided.item.as_ref().map(|item| item.work_item_id.as_str());
        let phase = &decided.decision.observed_phase;
        let mut record = identity_block(step.plan.repo, step.identity, item, phase, job_id);
        let mut worker_route = route.to_record();
        set(
            &mut worker_route,
            "config_source",
            string(step.config_source()),
        );
        if let Some(selection) = selection {
            set(&mut worker_route, "selection", selection);
        }
        let lock = string(path_text(self.lifecycle.path()));
        for (key, value) in [
            ("pre_state", decided.pre_state.to_record()),
            ("selected_action", selected_action_dict(&decided.decision)),
            ("status", string(STATUS_PLANNED)),
            ("human_gate_pending", Value::None),
            ("handoff_pending", Value::Bool(false)),
            ("lifecycle_lock", dict(vec![("path", lock)])),
            ("worker_route", worker_route),
            ("created_at", created_at.clone()),
            ("updated_at", created_at),
        ] {
            set(&mut record, key, value);
        }
        if let Some(run) = run {
            set(&mut record, "run_id", string(run.run_id()));
        }
        if let Some(info) = &decided.decision.protocol {
            set(
                &mut record,
                "protocol",
                protocol_block(info, (step.now_ns)())?,
            );
        }
        if let Some(settings) = step.controller_settings {
            set(&mut record, "controller_settings", settings.clone());
        }
        if let Some(binding) = &decided.binding {
            let block = branch_binding_block(binding, decided.pre_state.target_head.as_deref());
            set(&mut record, "branch_binding", block);
        }
        Ok(record)
    }

    fn write_planned(
        &self,
        job_id: &str,
        mut record: Value,
        token: Option<&str>,
        run: Option<&mut RunRecord<'_>>,
    ) -> super::Result<Value> {
        let step = self.step;
        let runtime_root = step.plan.runtime_root;
        if let Some(token) = token {
            let now = Value::Float((step.now)());
            usage::bind_job(runtime_root, token, job_id, &now)?;
            set(
                &mut record,
                "usage",
                usage_start_block(runtime_root, token)?,
            );
        }
        if let Some(run) = run {
            run.job_started(job_id);
        }
        let action = self.decided.decision.action.as_ref();
        let command = action.map_or(Value::None, |action| string(&action.command));
        let details = dict(vec![("command", command)]);
        persist(
            runtime_root,
            job_id,
            &mut record,
            "planned",
            &details,
            step.clock,
        )?;
        Ok(record)
    }
}
