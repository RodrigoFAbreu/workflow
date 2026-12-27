//! The operation of the job records of `job`: `jobrecord.call`. Its first argument names the
//! function and its second one is an object with all that the function gets.
//! `rust/parity/components/controller/adapters/job_record_wrappers.py` is the Python side.

use std::cell::Cell;
use std::path::Path;

use workflow_core::clock::{Clock, FixedClock};
use workflow_core::pyfmt::conv::PyInt;
use workflow_core::pyfmt::os::path_text;
use workflow_platform::process::Interrupts;

use super::contract::{dict, entries, interrupts, list};
use super::managed::outcome;
use super::{text, Args, BadRequest, Op, Outcome};
use crate::decision::{Action, Decision, HumanGate, Phase, ProtocolInfo};
use crate::identity::ControllerIdentity;
use crate::job::{self, JobError, NoLaunch, PreState, RunRecord, RunStart, Writer};
use crate::managed_repo::{ManagedRepository, ManagerRun};
use crate::milestone_branch::{Gate, GATE_CHECKS_PENDING, GATE_DIRTY_TREE};
use crate::runtime;
use crate::target_state;
use crate::value::Value;
use crate::worker::{extract_fields, WorkerResult, SUCCESS};

pub(super) const OPS: &[(&str, Op)] = &[("jobrecord.call", call)];

/// Every reading is one second after the last one.
pub(super) struct Stepping(Cell<i64>);

impl Stepping {
    pub(super) fn new() -> Result<Self, BadRequest> {
        let start = FixedClock::from_stamp("2026-01-02T03:04:05Z");
        let start = start.ok_or_else(|| BadRequest("the clock's start".to_owned()))?;
        Ok(Stepping(Cell::new(start.0)))
    }
}

impl Clock for Stepping {
    fn now_unix_seconds(&self) -> i64 {
        self.0.replace(self.0.get() + 1)
    }
}

/// The object that a function gets.
pub(super) struct Given<'a>(pub(super) &'a Value);

impl<'a> Given<'a> {
    /// `None` for an absent field and for `null`.
    pub(super) fn field(&self, key: &str) -> Option<&'a Value> {
        self.0.get(key).filter(|v| !matches!(v, Value::None))
    }

    pub(super) fn value(&self, key: &str) -> &'a Value {
        self.0.get(key).unwrap_or(&Value::None)
    }

    pub(super) fn maybe(&self, key: &str) -> Result<Option<&'a str>, BadRequest> {
        self.field(key).map(text).transpose()
    }

    pub(super) fn text(&self, key: &str) -> Result<&'a str, BadRequest> {
        self.maybe(key)?
            .ok_or_else(|| BadRequest(format!("no {key}")))
    }

    pub(super) fn owned(&self, key: &str) -> Result<Option<String>, BadRequest> {
        Ok(self.maybe(key)?.map(str::to_owned))
    }

    pub(super) fn path(&self, key: &str) -> Result<&'a Path, BadRequest> {
        self.text(key).map(Path::new)
    }

    pub(super) fn items(&self, key: &str) -> Result<&'a [Value], BadRequest> {
        match self.field(key) {
            None => Ok(&[]),
            Some(Value::List(items)) => Ok(items),
            Some(_) => Err(BadRequest(format!("{key} is no list"))),
        }
    }

    pub(super) fn list(&self, key: &str) -> Result<Vec<String>, BadRequest> {
        self.field(key).map_or_else(|| Ok(Vec::new()), list)
    }

    pub(super) fn number(&self, key: &str) -> Result<Option<i64>, BadRequest> {
        self.field(key).map(number).transpose()
    }

    pub(super) fn is(&self, key: &str) -> bool {
        self.field(key) == Some(&Value::Bool(true))
    }

    pub(super) fn inner(&self, key: &str) -> Option<Given<'a>> {
        self.field(key).map(Given)
    }
}

pub(super) fn number(value: &Value) -> Result<i64, BadRequest> {
    let number = match value {
        Value::Int(digits) => digits.parse().ok(),
        _ => None,
    };
    number.ok_or_else(|| BadRequest("no small integer".to_owned()))
}

pub(super) fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn maybe(value: Option<impl Into<String>>) -> Value {
    value.map_or(Value::None, string)
}

/// What one of many calls gave: its value, or the exception as `{"raised": ...}`.
pub(super) fn each<T>(
    items: &[Value],
    mut call: impl FnMut(&Value) -> job::Result<T>,
    shown: impl Fn(T) -> Value,
) -> Value {
    let one = |item| match call(item) {
        Ok(value) => shown(value),
        Err(error) => raised(&error),
    };
    Value::List(items.iter().map(one).collect())
}

pub(super) fn raised(error: &JobError) -> Value {
    let class = match error {
        JobError::Refused(error) => error.kind.class_name(),
        JobError::Raised(error) => error.class(),
        JobError::Interrupted => "KeyboardInterrupt",
    };
    dict(vec![("raised", string(format!("{class}: {error}")))])
}

fn validity(found: Option<job::Invalid>) -> Value {
    let Some(fault) = found else {
        return string("valid");
    };
    dict(vec![
        ("terminal", Value::Bool(fault.terminal)),
        ("case", Value::int(fault.case.into())),
        ("reason", string(fault.reason)),
        ("message", string(fault.message)),
        ("evidence", Value::Dict(fault.evidence)),
    ])
}

fn call(args: &Args) -> Result<Outcome, BadRequest> {
    runtime::fix_token("0123456789abcdef");
    let name = text(args.required(0, "name")?)?;
    let given = &Given(args.required(1, "given")?);
    let clock = &Stepping::new()?;
    let result = match name {
        "validate" => {
            let (root, generation) = (given.path("root")?, given.field("generation"));
            let check = |record: &Value| job::validate_record(record, root, generation);
            Ok(each(given.items("records")?, check, validity))
        }
        "kinds" => Ok(each(given.items("records")?, |r| Ok(kinds(r)), |v| v)),
        "commands" => Ok(commands(given)?),
        "scan" => {
            let paths = job::job_file_paths(given.path("runtime_root")?);
            Ok(Value::List(
                paths.iter().map(|path| scanned(path)).collect(),
            ))
        }
        "rewrite" => rewrite(given, clock)?,
        "persist" => persist(given, clock)?,
        "event_facts" => Ok(each(given.items("records")?, |r| Ok(event_facts(r)), |v| v)),
        "worker_state" => worker_state(given, clock)?,
        "blocks" => blocks(given)?,
        "worker" => worker(given),
        "no_launch" => no_launch(given, clock)?,
        "branch_gate" => branch_gate(given, clock, &interrupts(args)?)?,
        "run" => run(given, clock)?,
        "streams" => job::create_worker_streams(given.path("runtime_root")?, given.text("job_id")?),
        "handoff" => job::pending_handoff(given.path("runtime_root")?)
            .map(|found| dict(vec![("pending", found.unwrap_or(Value::None))])),
        "announce" => {
            let pids: Result<Vec<PyInt>, _> = given.items("pids")?.iter().map(pid).collect();
            let worker = number(given.value("pid"))?;
            let worker = i32::try_from(worker).map_err(|e| BadRequest(e.to_string()))?;
            job::announce_group_drain(worker, &pids?);
            Ok(Value::None)
        }
        name => return Err(BadRequest(format!("no function {name}"))),
    };
    Ok(outcome(result))
}

fn pid(value: &Value) -> Result<PyInt, BadRequest> {
    let number = u64::try_from(number(value)?).map_err(|e| BadRequest(e.to_string()))?;
    Ok(PyInt::from_u64(number))
}

fn kinds(record: &Value) -> Value {
    let label = |found: job::Result<String>| found.map_or_else(|e| raised(&e), string);
    dict(vec![
        ("review", Value::Bool(job::is_review_record(record))),
        ("functional", Value::Bool(job::is_functional_record(record))),
        ("worker", Value::Bool(job::is_codex_worker_record(record))),
        ("owned", Value::Bool(job::is_codex_owned_record(record))),
        ("carry", Value::Bool(job::is_codex_carry_record(record))),
        (
            "codex_review",
            Value::Bool(job::is_codex_review_record(record)),
        ),
        (
            "display",
            label(job::review_display(record).map(str::to_owned)),
        ),
        ("label", label(job::group_label(record))),
    ])
}

fn commands(given: &Given) -> Result<Value, BadRequest> {
    let (root, runtime) = (given.path("root")?, given.path("runtime_root")?);
    let (id, file) = (given.text("job_id")?, given.path("file")?);
    let running = given.field("generation");
    let clearing = |record: &Value| {
        let newer = job::newer_generation(record, running).cloned();
        let clears = newer.clone().map(|generation| {
            job::newer_generation_clearing(&generation, root).map_or_else(|e| raised(&e), string)
        });
        let sentence = job::validate_record(record, root, running)?
            .map(|fault| job::invalid_record_clearing(record, &fault, id, root))
            .transpose()?;
        Ok(Value::List(vec![
            newer.unwrap_or(Value::None),
            clears.unwrap_or(Value::None),
            maybe(sentence),
        ]))
    };
    Ok(dict(vec![
        ("resume", string(job::resume_command(root, None))),
        (
            "resume_runtime",
            string(job::resume_command(root, Some(runtime))),
        ),
        ("follow", string(job::follow_command(runtime, root))),
        ("abandon", string(job::abandon_command(id, root, false))),
        ("acknowledge", string(job::abandon_command(id, root, true))),
        ("remove", string(job::manual_removal(file))),
        ("unreadable", string(job::unreadable_clearing(file))),
        (
            "clearing",
            each(given.items("records")?, clearing, |shown| shown),
        ),
    ]))
}

fn scanned(path: &Path) -> Value {
    let kind = match job::job_entry(path) {
        job::JobEntry::Regular => "regular",
        job::JobEntry::Vanished => "vanished",
        job::JobEntry::Other => "other",
    };
    let record = job::read_job_record(path).unwrap_or(Value::None);
    Value::List(vec![string(path_text(path)), string(kind), record])
}

/// Every record of the runtime root, read, checked, and written again with one more event.
fn rewrite(given: &Given, clock: &dyn Clock) -> Result<job::Result<Value>, BadRequest> {
    let (runtime, root) = (given.path("runtime_root")?, given.path("root")?);
    let generation = given.field("generation");
    let mut shown = Vec::new();
    for path in job::job_file_paths(runtime) {
        let id = path.file_stem().unwrap_or_default().to_string_lossy();
        let Some(mut record) = job::read_job_record(&path) else {
            shown.push(Value::List(vec![string(id), Value::None]));
            continue;
        };
        let found = job::validate_record(&record, root, generation);
        let found = found.map_or_else(|e| raised(&e), validity);
        let details = job::reconciled_details(&record);
        let written = job::persist(runtime, &id, &mut record, "reconciled", &details, clock);
        if let Err(error) = written {
            return Ok(Err(error));
        }
        shown.push(Value::List(vec![string(id), found, kinds(&record)]));
    }
    Ok(Ok(Value::List(shown)))
}

/// Several events of one record. It shows the record after each, or the error and the record that
/// the caller still has.
fn persist(given: &Given, clock: &dyn Clock) -> Result<job::Result<Value>, BadRequest> {
    let (runtime, id) = (given.path("runtime_root")?, given.text("job_id")?);
    let mut record = given.value("record").clone();
    let mut shown = Vec::new();
    for event in given.items("events")? {
        let event = Given(event);
        let details = event.value("details");
        let name = event.text("event")?;
        let written = job::persist(runtime, id, &mut record, name, details, clock);
        shown.push(written.map_or_else(|e| raised(&e), |()| Value::None));
        shown.push(record.clone());
    }
    Ok(Ok(Value::List(shown)))
}

fn event_facts(record: &Value) -> Value {
    let status = match record.get("status") {
        Some(Value::Str(status)) => string(job::final_event(status)),
        _ => Value::None,
    };
    dict(vec![
        (
            "seq",
            job::event_seq(record).map_or(Value::None, Value::from),
        ),
        ("reconciled", job::reconciled_details(record)),
        ("final", status),
    ])
}

fn worker_state(given: &Given, clock: &dyn Clock) -> Result<job::Result<Value>, BadRequest> {
    let mut record = given.value("record").clone();
    let mut shown = Vec::new();
    for change in given.items("changes")? {
        let change = Given(change);
        let (state, details) = (change.text("state")?, change.value("details"));
        job::set_worker_state(&mut record, state, details, clock);
        let changed = change.is("changed");
        shown.push(dict(vec![
            ("record", record.clone()),
            ("event", string(job::worker_state_event(state))),
            (
                "details",
                job::worker_state_event_details(&record, details, changed),
            ),
        ]));
    }
    Ok(Ok(Value::List(shown)))
}

/// Null is no phase.
fn phase(given: &Given, key: &str) -> Result<Phase, BadRequest> {
    Ok(given.maybe(key)?.map_or(Phase::NoPhase, Phase::named))
}

fn decision(given: &Given) -> Result<Decision, BadRequest> {
    let action = given.inner("action").map(|action| {
        Ok::<_, BadRequest>(Action {
            command: action.text("command")?.to_owned(),
            task_addendum: action.owned("task_addendum")?,
        })
    });
    let gate = given.inner("gate").map(|gate| {
        Ok::<_, BadRequest>(HumanGate {
            repository: gate.text("repository")?.to_owned(),
            work_item_id: gate.value("work_item_id").clone(),
            phase: gate.text("phase")?.to_owned(),
            what_is_required: gate.text("what_is_required")?.to_owned(),
            artifact_path: gate.owned("artifact_path")?,
            safe_resume_command: gate.text("safe_resume_command")?.to_owned(),
        })
    });
    let protocol = given.inner("protocol").map(|info| {
        Ok::<_, BadRequest>(ProtocolInfo {
            document: info.value("document").clone(),
            row: info.text("row")?.to_owned(),
            disposition: info.text("disposition")?.to_owned(),
            action_id: info.owned("action_id")?,
            arguments: Vec::new(),
            state_identity: info.owned("state_identity")?,
            phase: None,
            route: None,
            alternatives: Vec::new(),
            release: info.owned("release")?,
            protocol_version: info.owned("protocol_version")?,
            script_digests: info.field("script_digests").map(entries).transpose()?,
        })
    });
    Ok(Decision {
        observed_phase: phase(given, "observed_phase")?,
        evidence: given.list("evidence")?,
        action: action.transpose()?,
        automatic: given.is("automatic"),
        gate: gate.transpose()?,
        declined: given.is("declined"),
        reason: given.text("reason")?.to_owned(),
        protocol: protocol.transpose()?,
        gate_code: given.owned("gate_code")?,
    })
}

pub(super) fn identity(given: &Given) -> Result<ControllerIdentity, BadRequest> {
    let given = given.inner("identity");
    let given = given.ok_or_else(|| BadRequest("no identity".to_owned()))?;
    Ok(ControllerIdentity {
        generation: given.field("generation").cloned(),
        source_root: "/source".into(),
        origin_source_root: None,
        source_kind: "snapshot".to_owned(),
        source_commit: given.owned("source_commit")?,
        tree_digest: given.owned("tree_digest")?,
        generation_source: None,
        pinned_at: "2026-01-01T00:00:00Z".to_owned(),
        runtime_kind: given.text("runtime_kind")?.to_owned(),
        version: given.text("version")?.to_owned(),
        build: None,
        runtime_reason: None,
    })
}

fn repository(given: &Given) -> Result<ManagedRepository, BadRequest> {
    let nothing = || ManagerRun {
        returncode: 0,
        stdout: String::new(),
        stderr: String::new(),
    };
    Ok(ManagedRepository {
        root: given.path("root")?.to_owned(),
        manifest: Value::None,
        workflow_version: given.text("workflow_version")?.to_owned(),
        profile: String::new(),
        verify: nothing(),
        status: nothing(),
        target_protocol: None,
        script_digests: None,
        protocol_action_ids: None,
        drift: None,
    })
}

/// Each block of a record that a decision alone gives.
fn blocks(given: &Given) -> Result<job::Result<Value>, BadRequest> {
    let decided = given.inner("decision");
    let decided = decision(&decided.ok_or_else(|| BadRequest("no decision".to_owned()))?)?;
    let (repo, identity) = (repository(given)?, identity(given)?);
    let item = given.maybe("work_item_id")?;
    let phase = &decided.observed_phase;
    let id = given.text("job_id")?;
    let protocol = decided.protocol.as_ref();
    let protocol = protocol.map(|info| job::protocol_block(info, 1_767_323_045_123_456_789));
    let protocol = match protocol.transpose() {
        Ok(protocol) => protocol,
        Err(error) => return Ok(Err(error)),
    };
    let task = decided.action.as_ref().map(job::worker_task);
    let binding = given.field("binding");
    let binding = binding
        .map(|binding| Ok(job::branch_binding_block(binding, given.maybe("tip")?)))
        .transpose()?;
    Ok(Ok(dict(vec![
        (
            "identity",
            job::identity_block(&repo, &identity, item, phase, id),
        ),
        ("selected_action", job::selected_action_dict(&decided)),
        (
            "gate",
            decided
                .gate
                .as_ref()
                .map_or(Value::None, job::human_gate_dict),
        ),
        (
            "protocol_gate",
            job::protocol_gate_block(&decided).unwrap_or(Value::None),
        ),
        ("protocol", protocol.unwrap_or(Value::None)),
        ("task", maybe(task)),
        ("branch_binding", binding.unwrap_or(Value::None)),
    ])))
}

/// The `worker` block of each result, `{"returncode", "event", "diagnosis", "owned"}`.
fn worker(given: &Given) -> job::Result<Value> {
    let block = |result: &Value| {
        let given = Given(result);
        let code = given.field("returncode").and_then(|code| number(code).ok());
        let result = WorkerResult {
            outcome: SUCCESS,
            returncode: code.and_then(|code| i32::try_from(code).ok()),
            fields: extract_fields(given.field("event")),
            stdout: String::new(),
            stderr: String::new(),
            raw_json: None,
            stream_diagnosis: given.field("diagnosis").cloned(),
            owned_processes_seen: given.field("owned").cloned(),
        };
        Ok(job::worker_dict(&result, "out.log", "err.log"))
    };
    let results = given.value("results");
    match results {
        Value::List(results) => Ok(each(results, block, |shown| shown)),
        _ => Ok(Value::None),
    }
}

/// The state before the step, from the record's own form of it.
pub(super) fn pre_state(given: &Given) -> Result<PreState, BadRequest> {
    let given = given.inner("pre_state");
    let given = given.ok_or_else(|| BadRequest("no pre_state".to_owned()))?;
    let value = |key| given.value(key).clone();
    Ok(PreState {
        phase: phase(&given, "phase")?,
        governing_workflow_version: value("governing_workflow_version"),
        target_head: given.owned("target_head")?,
        state_revision: value("state_revision"),
        plan_revision: value("plan_revision"),
        implementation_revision: value("implementation_revision"),
        last_completed_checkpoint_id: value("last_completed_checkpoint_id"),
        checkpoints: value("checkpoints"),
        bundle_id: value("bundle_id"),
        child_work_item_ids: given.list("child_work_item_ids")?,
        pre_work_item_keys: given.list("pre_work_item_keys")?,
        tracked_changes: given.field("tracked_changes").cloned(),
    })
}

pub(super) fn opened<'a>(
    given: &Given,
    identity: &ControllerIdentity,
    clock: &'a dyn Clock,
) -> Result<Option<RunRecord<'a>>, BadRequest> {
    let Some(run) = given.inner("run") else {
        return Ok(None);
    };
    let start = RunStart {
        command: run.text("command")?,
        target_repo: given.text("root")?,
        max_steps: run.value("max_steps"),
        identity,
    };
    let runtime = given.path("runtime_root")?;
    let id = run.text("run_id")?.to_owned();
    Ok(Some(RunRecord::open(runtime, id, &start, clock)))
}

fn no_launch(given: &Given, clock: &dyn Clock) -> Result<job::Result<Value>, BadRequest> {
    let decided = given.inner("decision");
    let decided = decision(&decided.ok_or_else(|| BadRequest("no decision".to_owned()))?)?;
    let (repo, identity) = (repository(given)?, identity(given)?);
    let known = job::TERMINAL_STATUSES.into_iter();
    let status = given.text("status")?;
    let status = known.into_iter().find(|known| *known == status);
    let ended = NoLaunch {
        work_item_id: given.maybe("work_item_id")?,
        observed_phase: &decided.observed_phase,
        pre_state: &pre_state(given)?,
        decision: &decided,
        status: status.ok_or_else(|| BadRequest("no such status".to_owned()))?,
        extra: match given.field("extra") {
            Some(Value::Dict(extra)) => extra.clone(),
            _ => Vec::new(),
        },
    };
    let writer = Writer {
        runtime_root: given.path("runtime_root")?,
        repo: &repo,
        identity: &identity,
        clock,
    };
    let mut run = opened(given, &identity, clock)?;
    let id = given.text("job_id")?;
    Ok(job::no_launch_record(&writer, id, ended, run.as_mut()))
}

fn branch_gate(
    given: &Given,
    clock: &dyn Clock,
    interrupts: &Interrupts,
) -> Result<job::Result<Value>, BadRequest> {
    let stated = given.inner("gate");
    let stated = stated.ok_or_else(|| BadRequest("no gate".to_owned()))?;
    let known = [GATE_CHECKS_PENDING, GATE_DIRTY_TREE];
    let code = stated.text("code")?;
    let code = known.into_iter().find(|known| *known == code);
    let gate = Gate {
        code: code.ok_or_else(|| BadRequest("not a gate of this operation".to_owned()))?,
        work_item_id: stated.owned("work_item_id")?,
        branch: stated.owned("branch")?,
        message: stated.text("message")?.to_owned(),
        exits: stated.list("exits")?,
        merge_method: match stated.maybe("merge_method")? {
            Some("squash") => "squash",
            _ => "merge",
        },
        waitable: false,
    };
    let (repo, identity) = (repository(given)?, identity(given)?);
    let writer = Writer {
        runtime_root: given.path("runtime_root")?,
        repo: &repo,
        identity: &identity,
        clock,
    };
    let mut run = opened(given, &identity, clock)?;
    let id = given.text("job_id")?;
    Ok(target_state::read(&repo.root)
        .map_err(JobError::from)
        .and_then(|snapshot| {
            let run = run.as_mut();
            job::branch_gate_record(&writer, id, &snapshot, &gate, run, interrupts)
        }))
}

/// A run, and what happens to it. `["block", PATH]` puts a folder at PATH, so that writes fail.
fn run(given: &Given, clock: &dyn Clock) -> Result<job::Result<Value>, BadRequest> {
    let identity = identity(given)?;
    let run = opened(given, &identity, clock)?;
    let mut run = run.ok_or_else(|| BadRequest("no run".to_owned()))?;
    for step in given.items("steps")? {
        let Value::List(step) = step else {
            return Err(BadRequest("a step is a list".to_owned()));
        };
        let word = |index: usize| step.get(index).map_or(Ok(""), text);
        match word(0)? {
            "job_started" => run.job_started(word(1)?),
            "job_ended" => run.job_ended(word(1)?, word(2)?),
            "event" => run.event(word(1)?, step.get(2).unwrap_or(&Value::None)),
            "close" => {
                let code = number(step.get(1).unwrap_or(&Value::None))?;
                run.close(i32::try_from(code).map_err(|e| BadRequest(e.to_string()))?);
            }
            "interrupt" => run.interrupt(),
            "block" => {
                let path = Path::new(word(1)?);
                let _ = std::fs::remove_file(path);
                std::fs::create_dir_all(path).map_err(|e| BadRequest(e.to_string()))?;
            }
            other => return Err(BadRequest(format!("no step {other}"))),
        }
    }
    Ok(Ok(string(run.run_id())))
}
