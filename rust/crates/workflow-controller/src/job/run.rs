//! The record of one `step` or `run`, and the records of a step that starts no worker.

use std::cell::Cell;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use workflow_core::clock::Clock;
use workflow_core::pyfmt::os::{path_text, py_join, py_parent};
use workflow_platform::process::Interrupts;

use super::record::{
    event_line, final_event, human_gate_dict, identity_block, now, persist, protocol_gate_block,
    selected_action_dict, set,
};
use super::{dict, string, JobError, PreState, Result};
use super::{STATUS_GATE_BLOCKED, STATUS_HANDOFF_PENDING};
use crate::console::Stderr;
use crate::decision::{branch_human_gate, BranchGate, Decision, Phase, BRANCH_GATE_PHASE};
use crate::errors::{ControllerError, ErrorKind};
use crate::identity::{runtime_record, ControllerIdentity};
use crate::managed_repo::ManagedRepository;
use crate::milestone_branch::Gate;
use crate::notify;
use crate::runtime;
use crate::target_state::WorkflowSnapshot;
use crate::value::Value;
use crate::worker::{capture_worker_process, int_text, PROC};
use workflow_core::pyfmt::conv::PyInt;

/// The `state` of a run.
pub const RUN_STATE_RUNNING: &str = "running";
pub const RUN_STATE_ENDED: &str = "ended";
pub const RUN_STATE_INTERRUPTED: &str = "interrupted";
const RUN_SCHEMA_VERSION: i64 = 1;

/// The record of a run, `runs/<run_id>.json`, and its log, `runs/<run_id>/events.jsonl`. Only this
/// value writes them. Every write is best-effort: a run never fails over its record.
///
/// The file is replaced as a whole, so a reader always finds a complete record. A run that is
/// dropped without [`close`](Self::close) or [`interrupt`](Self::interrupt), or whose process
/// ends, stays `running`; `controller_process` tells a reader whether that is still true.
pub struct RunRecord<'a> {
    log: RunLog<'a>,
    record: Value,
}

/// The log of a run that is open. Its copies number their lines together, so that what happens during
/// a job is told while the job has the [`RunRecord`].
#[derive(Clone)]
pub struct RunLog<'a> {
    runtime_root: PathBuf,
    run_id: String,
    clock: &'a dyn Clock,
    seq: Rc<Cell<i64>>,
}

impl RunLog<'_> {
    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    /// Writes a line. `details` is a dict, or `None` without any.
    pub fn event(&self, event: &str, details: &Value) {
        self.seq.set(self.seq.get() + 1);
        let id = ("run_id", self.run_id.as_str());
        let line = event_line(Value::int(self.seq.get()), id, event, details, self.clock);
        let log = format!("runs/{}/events.jsonl", self.run_id);
        runtime::append_jsonl_best_effort(&self.runtime_root, log, &line);
    }
}

/// What a run is started with.
#[derive(Clone, Copy, Debug)]
pub struct RunStart<'a> {
    /// `step` or `run`.
    pub command: &'a str,
    pub target_repo: &'a str,
    /// `None` of a `step`.
    pub max_steps: &'a Value,
    pub identity: &'a ControllerIdentity,
}

impl<'a> RunRecord<'a> {
    pub fn open(
        runtime_root: &Path,
        run_id: String,
        start: &RunStart<'_>,
        clock: &'a dyn Clock,
    ) -> Self {
        let started_at = now(clock);
        let process = capture_worker_process(Path::new(PROC), std::process::id() as i32);
        let record = dict(vec![
            ("schema_version", Value::int(RUN_SCHEMA_VERSION)),
            ("run_id", string(&run_id)),
            ("command", string(start.command)),
            ("target_repo", string(start.target_repo)),
            ("max_steps", start.max_steps.clone()),
            ("controller_process", process.to_dict()),
            ("controller_runtime", runtime_record(start.identity)),
            ("state", string(RUN_STATE_RUNNING)),
            ("exit_code", Value::None),
            ("job_ids", Value::List(Vec::new())),
            ("current_job_id", Value::None),
            ("started_at", started_at),
            ("updated_at", Value::None),
            ("ended_at", Value::None),
        ]);
        let log = RunLog {
            runtime_root: runtime_root.to_owned(),
            run_id,
            clock,
            seq: Rc::default(),
        };
        let mut run = RunRecord { log, record };
        run.flush();
        run.event("run_started", &Value::None);
        notify::note_run_opened(run.run_id());
        run
    }

    pub fn run_id(&self) -> &str {
        self.log.run_id()
    }

    pub fn log(&self) -> RunLog<'a> {
        self.log.clone()
    }

    /// The record as it was last written.
    pub fn record(&self) -> &Value {
        &self.record
    }

    fn flush(&mut self) {
        set(&mut self.record, "updated_at", now(self.log.clock));
        let file = format!("runs/{}.json", self.run_id());
        runtime::write_json_best_effort(&self.log.runtime_root, file, &self.record);
    }

    /// [`RunLog::event`]
    pub fn event(&mut self, event: &str, details: &Value) {
        self.log.event(event, details);
    }

    /// Before the first write of the job's own record.
    pub fn job_started(&mut self, job_id: &str) {
        let mut ids = match self.record.get("job_ids") {
            Some(Value::List(ids)) => ids.clone(),
            _ => Vec::new(),
        };
        ids.push(string(job_id));
        set(&mut self.record, "job_ids", Value::List(ids));
        set(&mut self.record, "current_job_id", string(job_id));
        self.flush();
        self.event("job_started", &dict(vec![("job_id", string(job_id))]));
    }

    /// After the last write of the job's own record. Whoever calls it then tells the notifier about
    /// that record, with or without a run.
    pub fn job_ended(&mut self, job_id: &str, status: &str) {
        set(&mut self.record, "current_job_id", Value::None);
        self.flush();
        let details = dict(vec![("job_id", string(job_id)), ("status", string(status))]);
        self.event("job_ended", &details);
    }

    /// The end of the run. The caller then sends the notification of it, and writes how many were
    /// sent as one more [`event`](Self::event).
    pub fn close(&mut self, exit_code: i32) {
        let exit_code = Value::int(exit_code.into());
        self.end(RUN_STATE_ENDED, exit_code.clone());
        self.event("run_ended", &dict(vec![("exit_code", exit_code)]));
    }

    /// The end by a Ctrl-C. `current_job_id` stays: the job's worker may still run.
    pub fn interrupt(&mut self) {
        self.end(RUN_STATE_INTERRUPTED, Value::None);
        self.event("run_interrupted", &Value::None);
    }

    fn end(&mut self, state: &str, exit_code: Value) {
        set(&mut self.record, "state", string(state));
        set(&mut self.record, "exit_code", exit_code);
        set(&mut self.record, "ended_at", now(self.log.clock));
        self.flush();
    }
}

/// The handoff to a newer Controller that waits below the runtime root.
pub fn pending_handoff(runtime_root: &Path) -> Result<Option<Value>> {
    let found = runtime::read_json(&py_join(runtime_root, Path::new("handoff.json")))?;
    Ok(found.filter(|found| !matches!(found, Value::None)))
}

/// Creates the empty files of the worker's streams and returns the record's `worker_streams`
/// block. A follower finds the files before the worker writes anything. When the second one fails,
/// the first one stays.
pub fn create_worker_streams(runtime_root: &Path, job_id: &str) -> Result<Value> {
    let create = |name: &str| {
        let rel = format!("jobs/{job_id}/{name}");
        runtime::create_log_file(runtime_root, &rel).map_err(|error| {
            if !error.is_a("OSError") {
                return JobError::from(error);
            }
            let root = path_text(runtime_root);
            let evidence = runtime::evidence(vec![
                ("runtime_root", string(&root)),
                ("path", string(&rel)),
                ("os_error", string(error.to_string())),
            ]);
            let message =
                format!("could not create the worker's stream file {rel} under {root}: {error}");
            let refusal = ControllerError::new(ErrorKind::WorkerLaunchError, message);
            JobError::Refused(refusal.with_evidence(evidence))
        })
    };
    let stdout = create("worker.stdout")?;
    let stderr = create("worker.stderr")?;
    let events = py_join(&py_parent(&stdout), Path::new("events.jsonl"));
    Ok(dict(vec![
        ("format", string("stream-json")),
        ("stdout_path", string(path_text(&stdout))),
        ("stderr_path", string(path_text(&stderr))),
        ("events_path", string(path_text(&events))),
    ]))
}

/// Tells the user on stderr that the worker has ended and members of its group have not. Nothing
/// stops over a stderr that is closed.
pub fn announce_group_drain(pid: i32, remaining: &[PyInt]) {
    let waiting = match remaining {
        [] => "an unknown number of processes still in its process group".to_owned(),
        known => {
            let pids: Vec<String> = known.iter().map(int_text).collect();
            let count = pids.len();
            let pids = pids.join(" ");
            format!("{count} process(es) still in its process group: {pids}")
        }
    };
    let line = format!("worker pid {pid} exited; waiting for {waiting}\n");
    let _ = Stderr.write_all(line.as_bytes());
}

/// Where a record is written, by whom and for which target.
#[derive(Clone, Copy)]
pub struct Writer<'a> {
    pub runtime_root: &'a Path,
    pub repo: &'a ManagedRepository,
    pub identity: &'a ControllerIdentity,
    pub clock: &'a dyn Clock,
}

/// A step that ends without a worker.
#[derive(Clone, Debug)]
pub struct NoLaunch<'a> {
    pub work_item_id: Option<&'a str>,
    pub observed_phase: &'a Phase,
    pub pre_state: &'a PreState,
    pub decision: &'a Decision,
    /// `GATE_BLOCKED`, `DECLINED` or `HANDOFF_PENDING`.
    pub status: &'static str,
    /// Further fields of the record; they replace those of the same name.
    pub extra: Vec<(String, Value)>,
}

/// Writes the one record of a step that ends without a worker, and returns it. The run shows it as
/// a job that began and ended at once. Whoever calls this then tells the notifier about the
/// record; nothing else follows it here.
///
/// The record is written as a whole, so a Ctrl-C leaves either no record or a true one.
pub fn no_launch_record(
    writer: &Writer<'_>,
    job_id: &str,
    ended: NoLaunch<'_>,
    mut run: Option<&mut RunRecord<'_>>,
) -> Result<Value> {
    let decision = ended.decision;
    let is_gate = ended.status == STATUS_GATE_BLOCKED;
    let gate = decision.gate.as_ref().filter(|_| is_gate);
    let created_at = now(writer.clock);
    let (item, phase) = (ended.work_item_id, ended.observed_phase);
    let mut record = identity_block(writer.repo, writer.identity, item, phase, job_id);
    let is_handoff = ended.status == STATUS_HANDOFF_PENDING;
    for (key, value) in [
        ("pre_state", ended.pre_state.to_record()),
        ("selected_action", selected_action_dict(decision)),
        ("status", string(ended.status)),
        (
            "human_gate_pending",
            gate.map_or(Value::None, human_gate_dict),
        ),
        ("handoff_pending", Value::Bool(is_handoff)),
        ("created_at", created_at.clone()),
        ("updated_at", created_at),
    ] {
        set(&mut record, key, value);
    }
    if let Some(run) = &run {
        set(&mut record, "run_id", string(run.run_id()));
    }
    if let Some(block) = protocol_gate_block(decision).filter(|_| is_gate) {
        set(&mut record, "protocol_gate", block);
    }
    for (key, value) in ended.extra {
        set(&mut record, &key, value);
    }
    let mut details = dict(vec![("reason", string(&decision.reason))]);
    if let Some(gate) = gate {
        let what = string(&gate.what_is_required);
        set(&mut details, "what_is_required", what);
    }
    if let Some(run) = &mut run {
        run.job_started(job_id);
    }
    let event = final_event(ended.status);
    let root = writer.runtime_root;
    persist(root, job_id, &mut record, &event, &details, writer.clock)?;
    if let Some(run) = &mut run {
        run.job_ended(job_id, ended.status);
    }
    Ok(record)
}

/// Writes the record of a gate that the preflight of the milestone branch gave. Its phase is the
/// one of the gate's work item, where the state has that item.
pub fn branch_gate_record(
    writer: &Writer<'_>,
    job_id: &str,
    snapshot: &WorkflowSnapshot,
    gate: &Gate,
    run: Option<&mut RunRecord<'_>>,
    interrupts: &Interrupts,
) -> Result<Value> {
    let work_item_id = gate.work_item_id.as_deref();
    let view = work_item_id.and_then(|id| snapshot.work_item(id));
    let phase = view.map_or(Phase::NoPhase, |view| Phase::named(&view.phase));
    let branch = gate.branch.as_deref().unwrap_or("None");
    let mut evidence = vec![format!("repository preflight: {} ({branch})", gate.code)];
    evidence.extend(gate.exits.iter().map(|exit| format!("exit: {exit}")));
    let root = &writer.repo.root;
    let shown = BranchGate {
        code: gate.code,
        work_item_id,
        message: &gate.message,
        exits: &gate.exits,
        merge_method: gate.merge_method,
    };
    let decision = Decision {
        observed_phase: phase.clone(),
        evidence,
        action: None,
        automatic: false,
        gate: Some(branch_human_gate(
            &path_text(root),
            &shown,
            BRANCH_GATE_PHASE,
        )?),
        declined: false,
        reason: gate.message.clone(),
        protocol: None,
        gate_code: None,
    };
    let pre_state = PreState::capture(root, snapshot, view, interrupts)?;
    let ended = NoLaunch {
        work_item_id,
        observed_phase: &phase,
        pre_state: &pre_state,
        decision: &decision,
        status: STATUS_GATE_BLOCKED,
        extra: Vec::new(),
    };
    no_launch_record(writer, job_id, ended, run)
}
