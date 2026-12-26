//! The operation of the jobs in which the Controller itself acts at an external gate:
//! `jobexternal.call`. Its first argument names the function and its second one is an object with all
//! that the function gets. `rust/parity/components/controller/adapters/job_external_wrappers.py` is the
//! Python side and describes the object.

use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use workflow_core::clock::Clock;
use workflow_core::errors::WorkflowError;
use workflow_core::git::{GitError, GitOutput};
use workflow_core::sys_access::{self, Signal as ProcessSignal};
use workflow_platform::process::Interrupts;

use super::contract::{dict, entries};
use super::job_record::{identity, opened, pre_state, string, Given, Stepping};
use super::managed::outcome;
use super::review_run::environment;
use super::{text, Args, BadRequest, Op, Outcome};
use crate::decision::Decision;
use crate::forge::{Forge, GhForge};
use crate::job::{
    self, JobError, ReportError, ReportStep, ReviewStep, Reviewed, Reviewer, UsageHold, Writer,
};
use crate::managed_repo::{ManagedRepository, ManagerRun, TargetProtocol};
use crate::milestone_branch::{keyboard_interrupt, Context, WaitSeams};
use crate::protocol;
use crate::protocol_decision::{from_answer, Item, Repo};
use crate::review_mode::{Signal, Stage};
use crate::route_select::Admission;
use crate::runtime;
use crate::target_state::WorkItemView;
use crate::usage;
use crate::value::{loads, Value};

pub(super) const OPS: &[(&str, Op)] = &[("jobexternal.call", call)];

pub(super) const TOKEN: &str = "0123456789abcdef";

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
    match name {
        "review" => review(given, &repo, &decision),
        "report" => {
            let item = item.ok_or_else(|| BadRequest("no item".to_owned()))?;
            report(given, &repo, &item, &decision)
        }
        "forecast" => {
            let root = given.path("runtime_root")?;
            let found = job::pr_report_forecast(root, &repo, item.as_ref(), &decision);
            Ok(outcome(found.map(|found| found.unwrap_or(Value::None))))
        }
        "row" => {
            let row = job::pr_report_row(&decision);
            Ok(Outcome::Value(row.map_or(Value::None, string)))
        }
        "last_reported" => {
            let (root, target) = (given.path("runtime_root")?, given.text("target_repo")?);
            let sha = job::last_reported_sha(root, target, given.text("work_item_id")?);
            Ok(Outcome::Value(sha.map_or(Value::None, string)))
        }
        name => Err(BadRequest(format!("no function {name}"))),
    }
}

pub(super) fn repository(given: &Given) -> Result<ManagedRepository, BadRequest> {
    let nothing = || ManagerRun {
        returncode: 0,
        stdout: String::new(),
        stderr: String::new(),
    };
    let digests = given.field("digests").map(entries).transpose()?;
    Ok(ManagedRepository {
        root: given.path("root")?.to_owned(),
        manifest: Value::None,
        workflow_version: given.text("workflow_version")?.to_owned(),
        profile: String::new(),
        verify: nothing(),
        status: nothing(),
        target_protocol: Some(TargetProtocol {
            version: "1.0".to_owned(),
            release: "2.12.0".to_owned(),
        }),
        script_digests: digests.map(|digests| digests.into_iter().collect()),
        protocol_action_ids: None,
        drift: None,
    })
}

/// The work item, with only the fields that the case states.
pub(super) fn view(given: &Given) -> Result<Option<WorkItemView>, BadRequest> {
    let Some(item) = given.inner("item") else {
        return Ok(None);
    };
    let value = |key| item.value(key).clone();
    Ok(Some(WorkItemView {
        work_item_id: item.text("work_item_id")?.to_owned(),
        work_item_type: Value::None,
        work_item_kind: Value::None,
        governing_workflow_version: Value::None,
        phase: item.text("phase")?.to_owned(),
        plan_revision: Value::None,
        implementation_revision: Value::None,
        functional_review_round: Value::None,
        base_commit: Value::None,
        reviewed_implementation_head: value("reviewed_implementation_head"),
        current_checkpoint_id: Value::None,
        last_completed_checkpoint_id: Value::None,
        checkpoints: value("checkpoints"),
        current_bundle_id: Value::None,
        plan_approval: Value::None,
        technical_approval: value("technical_approval"),
        functional_acceptance_status: Value::None,
        plan_review_stages: Value::None,
        parent_work_item_id: Value::None,
        incomplete_children: Vec::new(),
        registry_complete: None,
        state_revision: Value::None,
        implementation_review_stages: Value::None,
        technical_review_block_pins: Vec::new(),
    }))
}

/// The decision that the Workflow's answer `answer` makes. `document` is then put in the place of the
/// answer.
pub(super) fn decision(
    given: &Given,
    repo: &ManagedRepository,
    item: Option<&WorkItemView>,
) -> job::Result<Decision> {
    let answer = protocol::parse_decision(given.value("answer"))?;
    let item = item.map(Item::from);
    let mut decision = from_answer(&Repo::from(repo), item, &answer, None, &[])?;
    if let (Some(document), Some(info)) = (given.field("document"), &mut decision.protocol) {
        info.document = document.clone();
    }
    Ok(decision)
}

pub(super) fn read(path: PathBuf) -> Value {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    loads(&text).unwrap_or(Value::None)
}

/// A text or a flag at `path` in `value`, `there` for another value and `-` for none.
pub(super) fn word_at(value: &Value, path: &[&str]) -> String {
    let found = path.iter().try_fold(value, |value, key| value.get(key));
    match found {
        Some(Value::Str(text)) => text.clone(),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::None) | None => "-".to_owned(),
        Some(_) => "there".to_owned(),
    }
}

/// Where the reservation of the case is in the shared record of the budget.
pub(super) fn place_of_token(runtime: &Path) -> &'static str {
    let shared = read(runtime.join("usage.json"));
    let place = ["reservations", "lapsed"]
        .into_iter()
        .find(|section| shared.get(section).and_then(|s| s.get(TOKEN)).is_some());
    place.unwrap_or("-")
}

pub(super) fn count_of_events(runtime: &Path, id: &str) -> usize {
    let events = std::fs::read_to_string(runtime.join(format!("jobs/{id}/events.jsonl")));
    events.unwrap_or_default().lines().count()
}

fn seen_of_review(runtime: &Path, id: &str) -> String {
    let record = read(runtime.join(format!("jobs/{id}.json")));
    let is_there = |path: String| runtime.join(path).exists();
    format!(
        "{} launched={} process={} outcome={} accounting={} reserved={} events={} verdict={} report={}",
        word_at(&record, &["status"]),
        word_at(&record, &["review", "launched"]),
        word_at(&record, &["worker_process"]),
        word_at(&record, &["review", "outcome"]),
        word_at(&record, &["usage", "accounting"]),
        place_of_token(runtime),
        count_of_events(runtime, id),
        is_there(format!("reviews/{id}-verdict.md")),
        is_there(format!("jobs/{id}/pr-review-result.json")),
    )
}

/// The clock of a case. With "watch", what a stop at each reading would leave is noted: readings lie
/// between any two writes.
pub(super) struct Watched<'a> {
    clock: Stepping,
    runtime: Option<&'a Path>,
    job_id: &'a str,
    /// What is told of the runtime root and the job.
    look: fn(&Path, &str) -> String,
    seen: RefCell<Vec<Value>>,
}

impl<'a> Watched<'a> {
    pub(super) fn new(
        given: &Given<'a>,
        look: fn(&Path, &str) -> String,
    ) -> Result<Self, BadRequest> {
        Ok(Watched {
            look,
            clock: Stepping::new()?,
            runtime: match given.is("watch") {
                true => Some(given.path("runtime_root")?),
                false => None,
            },
            job_id: given.text("job_id")?,
            seen: RefCell::default(),
        })
    }

    /// The answer of a function, with what follows from its record and with what was seen.
    pub(super) fn told(
        &self,
        mut items: Vec<(&str, Value)>,
        given: &Given,
    ) -> Result<Value, BadRequest> {
        let wrong = |error: JobError| BadRequest(error.to_string());
        let record = items[0].1.get("record").cloned();
        if let Some(record) = record.filter(|record| !matches!(record, Value::None)) {
            let running = given.inner("identity");
            let running = running.and_then(|identity| identity.field("generation"));
            let found = job::validate_record(&record, given.path("root")?, running);
            let events = job::derive_job_event(&record, None).map_err(wrong)?;
            let shown = |event: &job::DerivedEvent| {
                let supersedes = event.supersedes.map_or(Value::None, string);
                Value::List(vec![string(event.event_type), supersedes])
            };
            let fault = found.map_err(wrong)?.map(|fault| fault.message);
            items.push(("valid", fault.map_or(Value::Bool(true), string)));
            let events = events.iter().map(shown).collect();
            items.push(("notices", Value::List(events)));
        }
        if self.runtime.is_some() {
            items.push(("seen", Value::List(self.seen.take())));
        }
        Ok(dict(items))
    }
}

impl Clock for Watched<'_> {
    fn now_unix_seconds(&self) -> i64 {
        if let Some(runtime) = self.runtime {
            let now = string((self.look)(runtime, self.job_id));
            let mut seen = self.seen.borrow_mut();
            if seen.last() != Some(&now) {
                seen.push(now);
            }
        }
        self.clock.now_unix_seconds()
    }
}

/// Looks for a true Ctrl-C with "ctrl_c".
/// Either a real Ctrl-C, or for a Rust test one at the check with the number `ctrl_c_at`.
pub(super) fn interrupts(given: &Given) -> Result<Interrupts, BadRequest> {
    if let Some(number) = given.number("ctrl_c_at")? {
        let number = u32::try_from(number).map_err(|error| BadRequest(error.to_string()))?;
        return Ok(Interrupts::at_checks(&[number]));
    }
    match given.is("ctrl_c") {
        true => Interrupts::install().map_err(|error| BadRequest(error.to_string())),
        false => Ok(Interrupts::never()),
    }
}

pub(super) fn hold(given: &Given) -> Result<UsageHold, BadRequest> {
    let hold = usage::Hold {
        provider: given.text("provider")?.to_owned(),
        window: usage::FIVE_HOUR,
        percent: given.value("percent").clone(),
        forecast: given.value("forecast").clone(),
        resume_at: given.value("resume_at").clone(),
        reason: given.text("reason")?.to_owned(),
        waitable: given.is("waitable"),
        resets_at: given.value("resets_at").clone(),
        outstanding: given.is("outstanding"),
    };
    Ok(UsageHold::new(hold, vec!["of the gate".to_owned()]))
}

pub(super) fn shown_hold(hold: UsageHold) -> Value {
    let events = hold.preflight_events.into_iter().map(string).collect();
    dict(vec![
        ("provider", string(hold.provider)),
        ("window", string(hold.window)),
        ("percent", hold.percent),
        ("forecast", hold.forecast),
        ("resume_at", hold.resume_at),
        ("reason", string(hold.reason)),
        ("waitable", Value::Bool(hold.waitable)),
        ("resets_at", hold.resets_at),
        ("outstanding", Value::Bool(hold.outstanding)),
        ("preflight_events", Value::List(events)),
    ])
}

/// An exception as a value, so that what was seen before it is told too.
pub(super) fn raised(error: JobError) -> Value {
    match error {
        JobError::Refused(error) => {
            let shown = dict(vec![
                ("class", string(error.kind.class_name())),
                ("message", string(&error.message)),
                ("evidence", Value::Dict(error.evidence)),
            ]);
            dict(vec![("refused", shown)])
        }
        JobError::Interrupted => dict(vec![("raised", string("KeyboardInterrupt: "))]),
        error => super::job_record::raised(&error),
    }
}

/// The ids of new jobs: only the one of the case.
pub(super) fn one_id<'a>(id: &'a str) -> impl Fn() -> Result<String, WorkflowError> + 'a {
    let left = Cell::new(Some(id));
    move || {
        let id = left.take().map(str::to_owned);
        id.ok_or_else(|| WorkflowError::builtin("StopIteration", ""))
    }
}

fn review(
    given: &Given,
    repo: &ManagedRepository,
    decision: &Decision,
) -> Result<Outcome, BadRequest> {
    let missing = |what: &str| BadRequest(format!("no {what}"));
    let clock = Watched::new(given, seen_of_review)?;
    let identity = identity(given)?;
    let pre_state = pre_state(given)?;
    let interrupts = interrupts(given)?;
    let mut run = opened(given, &identity, &clock)?;
    let told = given.inner("reviewer").ok_or_else(|| missing("reviewer"))?;
    let seconds = told.number("timeout_seconds")?;
    let seconds = seconds.and_then(|seconds| u32::try_from(seconds).ok());
    let reviewer = Reviewer {
        harness: told.text("harness")?,
        model: told.text("model")?,
        effort: told.text("effort")?,
        timeout_seconds: seconds.ok_or_else(|| missing("timeout_seconds"))?,
        operator_home: told.path("operator_home")?,
        binary: told.text("binary")?,
        brief: told.maybe("brief")?,
    };
    let signal = given.inner("signal").map(|signal| {
        Ok::<_, BadRequest>(Signal {
            status: signal.text("status")?.to_owned(),
            lowered: signal.list("lowered")?,
            label_clause: signal.is("label_clause"),
            other: signal.is("other"),
        })
    });
    let signal = signal.transpose()?;
    let kind = given.text("kind")?;
    let kind = protocol::VERDICT_KINDS.into_iter().find(|k| *k == kind);
    let new_job_id = one_id(given.text("job_id")?);
    let inherited_env = environment(given.value("inherited_env"))?;
    let step = ReviewStep {
        writer: Writer {
            runtime_root: given.path("runtime_root")?,
            repo,
            identity: &identity,
            clock: &clock,
        },
        work_item_id: given.text("work_item_id")?,
        decision,
        pre_state: &pre_state,
        reviewer,
        stage: Stage::from_name(given.text("stage")?).ok_or_else(|| missing("stage"))?,
        kind: kind.ok_or_else(|| missing("kind"))?,
        mode: given.text("mode")?,
        mode_source: given.text("mode_source")?,
        lowered: signal.as_ref(),
        preflight_events: &given.list("preflight_events")?,
        controller_settings: given.field("controller_settings"),
        lifecycle_lock: given.path("lock")?,
        config_source: given.text("config_source")?,
        new_job_id: &new_job_id,
        now: || 1_767_323_045.0,
        compose: None,
        system_dir: Some(given.path("system_dir")?),
        inherited_env: &inherited_env,
        interrupts: &interrupts,
    };
    let answer = given.inner("gate");
    let held = answer.as_ref().and_then(|answer| answer.inner("hold"));
    let held = held.as_ref().map(hold).transpose()?;
    let token = answer.as_ref().map(|answer| answer.owned("token"));
    let token = token.transpose()?.flatten();
    let mut asked = Vec::new();
    let mut gate = |route: &crate::routing::ResolvedRoute, provider: &'static str| {
        asked.push(Value::List(vec![route.to_record(), string(provider)]));
        Ok(match &held {
            Some(hold) => Admission::Hold(hold.clone()),
            None => Admission::Token(token.clone()),
        })
    };
    let gate = answer
        .is_some()
        .then_some(&mut gate as &mut job::UsageGate<'_>);
    let done = job::run_review_job(&step, gate, run.as_mut());
    let done = match done {
        Ok(Reviewed::Record(record)) => dict(vec![("record", record)]),
        Ok(Reviewed::Held(hold)) => dict(vec![("held", shown_hold(hold))]),
        Err(error) => raised(error),
    };
    let told = vec![("ended", done), ("asked", Value::List(asked))];
    Ok(Outcome::Value(clock.told(told, given)?))
}

/// What the scripted `gh` of a case answers: a text, `{"exit": N, "err": TEXT}`, or either of them after
/// `"sh"`, a script that gets the process id of this side as `$1`. The last answer repeats.
fn scripted_gh<'a>(
    answers: &'a [Value],
    asked: &'a RefCell<Vec<Value>>,
) -> impl Fn(&[OsString]) -> Result<GitOutput, GitError> + 'a {
    move |argv| {
        let argv: Vec<Value> = argv
            .iter()
            .map(|arg| string(arg.to_string_lossy()))
            .collect();
        let at = asked.borrow().len().min(answers.len().saturating_sub(1));
        asked.borrow_mut().push(Value::List(argv));
        let answer = answers.get(at).unwrap_or(&Value::None);
        let given = Given(answer);
        if let Some(Value::Str(script)) = given.field("sh") {
            let own = std::process::id().to_string();
            let _ = Command::new("/bin/sh")
                .args(["-c", script, "sh", &own])
                .status();
        }
        if given.is("interrupt") {
            let _ = sys_access::signal_process(std::process::id() as i32, ProcessSignal::Interrupt);
        }
        let of = |key| match answer {
            Value::Str(text) if key == "out" => text.clone(),
            _ => given.owned(key).ok().flatten().unwrap_or_default(),
        };
        let code = given.number("exit").ok().flatten().unwrap_or(0);
        Ok(GitOutput {
            status: i32::try_from(code).unwrap_or(1),
            stdout: of("out").into_bytes(),
            stderr: of("err").into_bytes(),
        })
    }
}

fn report(
    given: &Given,
    repo: &ManagedRepository,
    item: &WorkItemView,
    decision: &Decision,
) -> Result<Outcome, BadRequest> {
    let clock = Watched::new(given, seen_of_review)?;
    let identity = identity(given)?;
    let pre_state = pre_state(given)?;
    let interrupts = interrupts(given)?;
    let mut run = opened(given, &identity, &clock)?;
    let runtime_root = given.path("runtime_root")?;
    let count = |key| {
        let number = given.number(key)?.unwrap_or(0);
        u64::try_from(number).map_err(|e| BadRequest(e.to_string()))
    };
    let asked = &RefCell::new(Vec::new());
    let answers = given.items("gh")?;
    let forge_factory = |repository: &str| {
        let gh = GhForge::new(repository, Some(Box::new(scripted_gh(answers, asked))));
        Box::new(gh) as Box<dyn Forge>
    };
    let ctx = Context {
        forge_factory: match given.is("real_gh") {
            true => None,
            false => Some(Box::new(forge_factory)),
        },
        clock: Box::new(|| clock.utc_now_stamp()),
        wait_seconds: count("wait_seconds")?,
        poll_seconds: count("poll_seconds")?,
        ..Context::new(&repo.root, runtime_root)
    };
    let waits = RefCell::new(Vec::new());
    let on_wait = |code: &str, deadline: &str| {
        let wait = Value::List(vec![string(code), string(deadline)]);
        waits.borrow_mut().push(wait);
    };
    let (sleeps, slept) = (RefCell::new(Vec::new()), Cell::new(0.0));
    let interrupted = given.number("interrupted_sleep")?;
    let sleep = |seconds: f64| {
        sleeps.borrow_mut().push(Value::Float(seconds));
        slept.set(slept.get() + seconds);
        let number = sleeps.borrow().len() as i64;
        match interrupted == Some(number) {
            true => Err(keyboard_interrupt()),
            false => Ok(()),
        }
    };
    let monotonic = || slept.get();
    let seams = match given.is("real_time") {
        true => WaitSeams {
            on_wait: Some(&on_wait),
            ..WaitSeams::default()
        },
        false => WaitSeams {
            on_wait: Some(&on_wait),
            sleep: Some(&sleep),
            monotonic: Some(&monotonic),
        },
    };
    let new_job_id = one_id(given.text("job_id")?);
    let step = ReportStep {
        writer: Writer {
            runtime_root,
            repo,
            identity: &identity,
            clock: &clock,
        },
        work_item: item,
        decision,
        row: given.text("row")?,
        pre_state: &pre_state,
        ctx: &ctx,
        seams: &seams,
        new_job_id: &new_job_id,
        now_ns: || 1_767_323_045_123_456_789,
        interrupts: &interrupts,
    };
    let done = match job::run_pr_report(&step, run.as_mut()) {
        Ok(record) => dict(vec![("record", record.unwrap_or(Value::None))]),
        Err(ReportError::WaitInterrupted(wait)) => {
            let shown = [wait.message(), wait.code, wait.deadline].map(string);
            dict(vec![("wait_interrupted", Value::List(shown.into()))])
        }
        Err(ReportError::Job(error)) => raised(error),
    };
    let told = vec![
        ("ended", done),
        ("asked", Value::List(asked.take())),
        ("waits", Value::List(waits.take())),
        ("sleeps", Value::List(sleeps.take())),
    ];
    Ok(Outcome::Value(clock.told(told, given)?))
}
