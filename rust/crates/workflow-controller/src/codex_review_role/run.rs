//! The run of a review: the recorder's check, the inputs, the clone, Codex, the checks, the record.

use std::path::Path;

use workflow_core::clock::Clock;
use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::read_bytes;
use workflow_core::pyfmt::py_repr_str;
use workflow_platform::process::Interrupts;

use super::streams::emptied;
use super::verdict::field;
use super::{
    after_check, collect_inputs, compose_verdict, copy_inputs, has_private_key, input_paths,
    parse_verdict, remove_clone, string, Cause, Ending, Input, InputError, Paths, NOT_STARTED,
    PREPARING, RECORDED, RECORDED_STAGE, RECORDING, RECORD_PENDING, RECORD_REFUSED, REFUSED,
    RELEASE_CHANGED, STATE_IDENTITY_CHANGED, WORKER_FAILED,
};
use crate::codex_worker_job::LaunchOptions;
use crate::codex_worker_sandbox::WorkerLayout;
use crate::codex_worker_tree::{prepare, Options as TreeOptions, Prepared, TreeError};
use crate::errors::{ControllerError, ErrorKind};
use crate::protocol::Digests;
use crate::review::{self, build_local_prompt, OnSpawn, PromptFacts, ReviewError};
use crate::review_recorder::{self as recorder, RecorderResult, Stage};
use crate::routing::ResolvedRoute;
use crate::runtime::{self, Raised};
use crate::value::Value;
use crate::worker::{WorkerResult, SUCCESS};
use crate::workflow_contract::QueryError;

/// The longest final message that is read as a verdict.
pub const MAX_VERDICT_BYTES: usize = 1 << 20;

/// What a review is of, and how it runs.
#[derive(Clone, Copy)]
pub struct ReviewJob<'a> {
    pub root: &'a Path,
    pub runtime_root: &'a Path,
    pub job_id: &'a str,
    /// The operator's Codex home, for the credential.
    pub operator_home: &'a Path,
    pub stage: Stage,
    pub work_item_id: &'a str,
    /// The commit that the clone starts from.
    pub base: &'a str,
    /// The model and the effort.
    pub route: &'a ResolvedRoute,
    /// The state that the decision was made on: another one is not recorded.
    pub state_identity: &'a str,
    /// In seconds; `None` waits as long as it takes.
    pub timeout: Option<f64>,
    pub brief: Option<&'a str>,
    pub clock: &'a dyn Clock,
    pub interrupts: &'a Interrupts,
}

/// Gets the `codex_review` block of the job's record at each stage, before the step that it names.
pub type OnProgress<'a> = &'a mut dyn FnMut(Value) -> review::Result<()>;

/// Starts the worker with a task and the prompt that stands in for its command file:
/// [`crate::codex_worker::launch_codex_worker`] with the caller's plan.
pub type Launch<'a> = &'a mut dyn FnMut(&str, &str, LaunchOptions) -> review::Result<WorkerResult>;

/// Runs the local reviewer of the job's stage in a clone and has its verdict recorded. The clone is removed
/// however the run ends, also with an error.
pub fn run_review(
    job: &ReviewJob,
    on_progress: OnProgress,
    on_spawn: OnSpawn,
    launch: Launch,
) -> review::Result<Ending> {
    let mut message_error = None;
    let ending = steps(job, on_progress, on_spawn, launch, &mut message_error);
    let clone_error = remove_clone(job.runtime_root, job.job_id);
    let mut ending = ending?;
    let mut note = |name: &str, error: Option<String>| {
        ending
            .evidence
            .extend(error.map(|error| (name.to_owned(), string(error))));
    };
    note("last_message_removal_error", message_error);
    note("clone_removal_error", clone_error);
    Ok(ending)
}

/// The ending of a review whose worker was not started.
fn not_started(cause: Value, message: Value, more: Vec<(String, Value)>) -> Ending {
    let mut evidence = runtime::evidence(vec![("message", message)]);
    evidence.extend(more);
    Ending {
        code: NOT_STARTED,
        cause,
        worker: None,
        evidence,
    }
}

/// The ending for a query or a protocol error; every other error goes on.
fn check_ending(error: ReviewError) -> review::Result<Ending> {
    let error = protocol_error(error)?;
    let more = runtime::evidence(vec![
        ("reason", of_evidence(&error, "reason")),
        ("error", string(error.kind.class_name())),
    ]);
    Ok(not_started(string("check"), string(error.message), more))
}

/// [`check_ending`] after the recorder's check, when a changed release has an ending of its own.
fn input_ending(error: ReviewError) -> review::Result<Ending> {
    let release = ErrorKind::WorkflowReleaseChangedError;
    match error {
        ReviewError::Raised(Raised::Refusal(error)) if error.kind.is_a(release) => {
            let class = string(error.kind.class_name());
            let more = runtime::evidence(vec![("error", class)]);
            Ok(not_started(
                string(RELEASE_CHANGED),
                string(error.message),
                more,
            ))
        }
        other => check_ending(other),
    }
}

/// `error.evidence.get(key)`
fn of_evidence(error: &ControllerError, key: &str) -> Value {
    let found = error.evidence.iter().find(|(name, _)| name == key);
    found.map_or(Value::None, |(_, value)| value.clone())
}

/// `except (WorkflowQueryError, WorkflowProtocolFailedError)`
fn protocol_error(error: ReviewError) -> review::Result<ControllerError> {
    match error {
        ReviewError::Raised(Raised::Refusal(error))
            if error.kind.is_a(ErrorKind::WorkflowQueryError)
                || error.kind.is_a(ErrorKind::WorkflowProtocolFailedError) =>
        {
            Ok(error)
        }
        other => Err(other),
    }
}

fn of_query(error: QueryError) -> ReviewError {
    match error {
        QueryError::Refused(error) => error.into(),
        QueryError::Raised(error) => error.into(),
        QueryError::Interrupted => ReviewError::Interrupted,
    }
}

/// `value or default`
fn or(value: Value, default: Value) -> Value {
    if value.truthy() {
        value
    } else {
        default
    }
}

/// The block for the job's record.
fn block(stage: &str, more: Vec<(&str, Value)>) -> Value {
    let mut block = vec![("read_only", Value::Bool(true)), ("stage", string(stage))];
    block.extend(more);
    Value::Dict(runtime::evidence(block))
}

/// The digests of the Workflow's scripts that the check saw.
fn digests_of(values: &Value) -> Result<Digests, WorkflowError> {
    let digest = |(key, digest): &(String, Value)| match digest {
        Value::Str(digest) => Ok((key.clone(), digest.clone())),
        other => Err(not_a("str", other)),
    };
    match field(values, "digests")? {
        Value::Dict(digests) => digests.iter().map(digest).collect(),
        other => Err(not_a("dict", other)),
    }
}

fn not_a(wanted: &str, value: &Value) -> WorkflowError {
    let message = format!("expected {wanted}, not {}", value.type_name());
    WorkflowError::builtin("TypeError", message)
}

fn round_of(values: &Value) -> Result<i64, WorkflowError> {
    match field(values, "round")? {
        Value::Int(round) => round.parse().map_err(|_| {
            let message = format!("the round {} is too large", py_repr_str(round));
            WorkflowError::builtin("OverflowError", message)
        }),
        other => Err(not_a("int", other)),
    }
}

/// The paths, the copies in memory and the clone.
type Ready = (Paths, Vec<Input>, Prepared);

/// What a run needs, or the ending when one of them is refused.
fn inputs_and_clone(
    job: &ReviewJob,
    layout: &WorkerLayout,
    stage: &review::Stage,
    digests: &Digests,
) -> review::Result<Result<Ready, Ending>> {
    let read = || {
        let paths = input_paths(job.root, job.work_item_id, stage, digests, job.interrupts)?;
        let inputs = collect_inputs(job.root, job.runtime_root, &paths.all)?;
        Ok((paths, inputs))
    };
    let (paths, inputs) = match read() {
        Ok(read) => read,
        Err(InputError::Refused(refusal)) => {
            let mut more = refusal.evidence;
            more.retain(|(key, _)| key != "cause");
            let cause = string(refusal.cause.name());
            return Ok(Err(not_started(cause, string(refusal.message), more)));
        }
        Err(InputError::Other(error)) => return input_ending(error).map(Err),
    };
    let options = TreeOptions {
        read_only: true,
        ..TreeOptions::default()
    };
    match prepare(job.root, layout, job.base, &options, job.interrupts) {
        Ok(prepared) => Ok(Ok((paths, inputs, prepared))),
        Err(TreeError::Refused(error)) => {
            let cause = string(error.cause.name());
            Ok(Err(not_started(cause, string(error.message), Vec::new())))
        }
        Err(TreeError::Raised(error)) => input_ending(ReviewError::Raised(error)).map(Err),
        Err(TreeError::Interrupted) => Err(ReviewError::Interrupted),
    }
}

fn steps(
    job: &ReviewJob,
    on_progress: OnProgress,
    on_spawn: OnSpawn,
    launch: Launch,
    message_error: &mut Option<String>,
) -> review::Result<Ending> {
    let interrupted = || job.interrupts.check().map_err(|_| ReviewError::Interrupted);
    let stage = review::stage(job.stage.as_str())?;
    let layout = WorkerLayout::new(job.runtime_root, job.job_id);
    let options = recorder::Options {
        timeout: None,
        interrupts: job.interrupts,
    };
    interrupted()?;
    on_progress(block(PREPARING, Vec::new()))?;
    let checked = match recorder::check(job.root, job.stage, job.work_item_id, options) {
        Ok(checked) => checked,
        Err(error) => return check_ending(of_query(error)),
    };
    if !checked.ok {
        let more = runtime::evidence(vec![("workflow_class", checked.workflow_class)]);
        let cause = or(checked.cause, string("workflow_refused"));
        return Ok(not_started(cause, or(checked.message, string("")), more));
    }
    let values = Value::Dict(checked.values);
    let digests = digests_of(&values)?;
    let (paths, inputs, prepared) = match inputs_and_clone(job, &layout, stage, &digests)? {
        Ok(ready) => ready,
        Err(ending) => return Ok(ending),
    };
    let dirty = prepared.dirty.as_ref();
    let dirty =
        dirty.filter(|dirty| !dirty.tracked_changes.is_empty() || !dirty.untracked.is_empty());
    let dirty = dirty.map(|dirty| ("managed_dirty".to_owned(), dirty.to_value()));
    interrupted()?;
    let manifest = copy_inputs(job.runtime_root, &layout.rel(&["tree"]), &inputs)?;
    drop(inputs);
    let facts = PromptFacts {
        bundle_dir: &paths.bundle,
        brief: job.brief,
        changes_path: paths.changes.as_deref(),
        round: Some(round_of(&values)?),
    };
    let prompt = build_local_prompt(stage, &facts);

    let mut has_spawned = false;
    let mut spawned = |pid: i32, pgid: i32| {
        has_spawned = true;
        on_spawn(pid, pgid)
    };
    let launched = launch(
        match job.stage {
            Stage::Plan => "/review-plan",
            Stage::Implementation => "/review-implementation",
        },
        &prompt,
        LaunchOptions {
            runtime_root: job.runtime_root,
            job_id: job.job_id,
            operator_home: job.operator_home,
            cwd: &prepared.path,
            timeout: job.timeout,
            on_spawn: &mut spawned,
            route: job.route,
            workflow_metadata: false,
        },
    );
    let result = match launched {
        Err(ReviewError::Raised(Raised::Refusal(error))) if !has_spawned => {
            let cause = or(of_evidence(&error, "check"), string(error.kind.code()));
            let dirty = dirty.into_iter().collect();
            return Ok(not_started(cause, string(error.message), dirty));
        }
        launched => launched?,
    };

    let raw = read_bytes(&layout.last_message()).unwrap_or_default();
    // The message is the verdict. From here on the verdict file is its only copy.
    match runtime::remove_tree(job.runtime_root, layout.rel(&["last-message.md"]), &[]) {
        Err(Raised::Exception(error)) if !error.is_a("OSError") => return Err(error.into()),
        Err(error) => *message_error = Some(format!("{}: {error}", error.class_name())),
        Ok(()) => {}
    }
    let refused = |cause: Cause, worker: WorkerResult, more: Vec<(&str, Value)>| {
        let mut evidence = runtime::evidence(more);
        evidence.extend(dirty.clone());
        Ending {
            code: REFUSED,
            cause: string(cause.name()),
            worker: Some(worker),
            evidence,
        }
    };
    // Before everything else, whatever the outcome is: no text of this result may be kept.
    if holds_armour(&raw, &result) {
        let message = "the role's output holds a private-key armour line; nothing was recorded";
        let evidence = vec![
            ("message", string(message)),
            ("message_sha256", string(sha256_hex(&raw))),
            ("message_length", Value::Int(raw.len().to_string())),
            ("worker_outcome", string(result.outcome)),
            ("worker_subtype", result.field("subtype").clone()),
        ];
        return Ok(refused(
            Cause::CredentialInVerdict,
            emptied(&result),
            evidence,
        ));
    }
    if result.outcome != SUCCESS {
        let message = ("message", string("the worker did not succeed"));
        let mut evidence = runtime::evidence(vec![message]);
        evidence.extend(dirty);
        return Ok(Ending {
            code: WORKER_FAILED,
            cause: result.field("subtype").clone(),
            worker: Some(result),
            evidence,
        });
    }
    let problems = after_check(&prepared, &layout, &manifest, job.interrupts)?;
    if !problems.is_empty() {
        let message = "the clone is not as the read-only run left it; the verdict was discarded";
        let problems = Value::List(problems.into_iter().map(string).collect());
        let evidence = vec![("message", string(message)), ("problems", problems)];
        return Ok(refused(Cause::ReadOnlyViolated, result, evidence));
    }
    if raw.len() > MAX_VERDICT_BYTES {
        let length = raw.len();
        let message = format!("the final message is {length} bytes, over {MAX_VERDICT_BYTES}");
        let length = Value::Int(length.to_string());
        let evidence = vec![("message", string(message)), ("length", length)];
        return Ok(refused(Cause::VerdictOverBound, result, evidence));
    }
    let verdict = match parse_verdict(&raw) {
        Ok(verdict) => verdict,
        Err(message) => {
            let digest = string(sha256_hex(&raw));
            let evidence = vec![("message", string(message)), ("message_sha256", digest)];
            return Ok(refused(Cause::VerdictUnparsed, result, evidence));
        }
    };

    interrupted()?;
    let model = job.route.model.as_deref();
    let composed = compose_verdict(&values, &verdict, model, &job.clock.utc_now_stamp())?;
    let digest = string(sha256_hex(composed.as_bytes()));
    let rel = format!("reviews/{}-verdict.md", job.job_id);
    let path = runtime::write_bytes(job.runtime_root, rel, composed.as_bytes())?;
    on_progress(block(RECORDING, vec![("verdict_sha256", digest.clone())]))?;
    let mut evidence = runtime::evidence(vec![
        ("verdict", string(composed)),
        ("verdict_sha256", digest),
    ]);
    evidence.extend(dirty);
    let advisory = values.get("advisory").filter(|advisory| advisory.truthy());
    evidence.extend(advisory.map(|advisory| ("advisory".to_owned(), advisory.clone())));
    // From here on the Workflow's state may be written. There is one call, and what it says is stored
    // without another look at a Ctrl-C.
    let recorded = recorder::record(
        job.root,
        job.stage,
        job.work_item_id,
        &path,
        job.state_identity,
        &digests,
        options,
    );
    let (ending, summary) = match recorded {
        Ok(recorded) => judged(recorded, result, evidence),
        Err(error) => unrecorded(protocol_error(of_query(error))?, result, evidence),
    };
    on_progress(block(RECORDED_STAGE, vec![("result", summary)]))?;
    Ok(ending)
}

/// Whether the final message or a text of the result has a line of an armoured key.
fn holds_armour(raw: &[u8], result: &WorkerResult) -> bool {
    let message = match result.field("result") {
        Value::Str(message) => message.as_str(),
        _ => "",
    };
    let texts = [
        raw,
        message.as_bytes(),
        result.stdout.as_bytes(),
        result.stderr.as_bytes(),
    ];
    texts.into_iter().any(has_private_key)
}

type Evidence = Vec<(String, Value)>;

/// The ending and the block's `result` when the recorder itself failed.
fn unrecorded(
    error: ControllerError,
    worker: WorkerResult,
    mut evidence: Evidence,
) -> (Ending, Value) {
    let truth =
        "the runner can fail after the Workflow published its state; read the state before \
                 recording this verdict by hand, which its phase guard refuses once written";
    let cause = string(error.kind.class_name());
    let message = string(error.message);
    evidence.extend(runtime::evidence(vec![
        ("message", message.clone()),
        ("state_is_the_truth", string(truth)),
    ]));
    let summary = vec![
        ("code", string(RECORD_REFUSED)),
        ("cause", cause.clone()),
        ("message", message),
    ];
    let ending = Ending {
        code: RECORD_REFUSED,
        cause,
        worker: Some(worker),
        evidence,
    };
    (ending, Value::Dict(runtime::evidence(summary)))
}

/// The ending and the block's `result` for the recorder's answer.
fn judged(
    recorded: RecorderResult,
    worker: WorkerResult,
    mut evidence: Evidence,
) -> (Ending, Value) {
    let RecorderResult {
        ok,
        cause,
        workflow_class,
        message,
        values,
    } = recorded;
    let values = Value::Dict(values);
    let is = |name: &str| matches!(&cause, Value::Str(cause) if cause == name);
    let (code, reason, more) = if ok {
        (RECORDED, Value::None, vec![("recorded", values.clone())])
    } else {
        let mut more = vec![("message", message.clone())];
        if is("state_identity_changed") {
            (STATE_IDENTITY_CHANGED, cause, more)
        } else if is("workflow_release_changed") {
            (RELEASE_CHANGED, cause, more)
        } else if is("recorder_commit_pending") {
            // The feedback file has the text.
            evidence.retain(|(key, _)| key != "verdict");
            let next = "the feedback and the state are written; the next role, \
                        /apply-implementation-review, commits the pending entry";
            more.push(("next", string(next)));
            (RECORD_PENDING, or(workflow_class, cause), more)
        } else {
            more.push(("recorder_cause", cause.clone()));
            (RECORD_REFUSED, or(workflow_class, cause), more)
        }
    };
    evidence.extend(runtime::evidence(more));
    let summary = vec![
        ("code", string(code)),
        ("cause", reason.clone()),
        ("ok", Value::Bool(ok)),
        ("message", message),
        ("values", values),
    ];
    let ending = Ending {
        code,
        cause: reason,
        worker: Some(worker),
        evidence,
    };
    (ending, Value::Dict(runtime::evidence(summary)))
}
