//! The operation of the review by a Codex worker: `codex_review_role.run`, a list of `[NAME, ARG, ...]`.
//! `rust/parity/components/controller/adapters/codex_review_role_wrappers.py` is the Python side and
//! describes the values.

use std::cell::RefCell;
use std::collections::HashMap;

use workflow_core::clock::Clock;
use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_platform::process::Interrupts;

use super::codex_sandbox::with_plan;
use super::codex_worker_launch::{limit, route};
use super::contract::{dict, list};
use super::functional::{
    answered, field, items, number, optional_text, raw, string, strings, Answer, Failure,
};
use super::functional_run::{path, shell, shown};
use super::host::{failed, raised};
use super::{codex_tester, text, Args, BadRequest, Op, Outcome};
use crate::codex_review_role::{self as role, InputError, InputManifest, RecoverError};
use crate::codex_worker::{launch_codex_worker, CodexWorkerPlan};
use crate::codex_worker_job::LaunchOptions;
use crate::codex_worker_sandbox::WorkerLayout;
use crate::codex_worker_tree::Prepared;
use crate::errors::{ControllerError, ErrorKind};
use crate::functional_review::ReviewError as Raising;
use crate::protocol;
use crate::review::{self, ReviewError};
use crate::review_recorder::Stage;
use crate::value::Value;
use crate::worker::{WorkerResult, FAILURE, SUCCESS};

pub(super) const OPS: &[(&str, Op)] = &[("codex_review_role.run", calls)];

type Named = (&'static str, Value);

/// The clock of every case.
struct Noon;

impl Clock for Noon {
    fn now_unix_seconds(&self) -> i64 {
        1_794_052_800
    }
}

pub(super) fn refusal(code: &str, message: String, evidence: Vec<(String, Value)>) -> Named {
    let class = match code {
        "CodexReviewInputRefused" => "InputRefused",
        code => code,
    };
    let shown = vec![
        ("class", string(class)),
        ("code", string(code)),
        ("message", string(message)),
        ("evidence", Value::Dict(evidence)),
    ];
    ("refused", dict(shown))
}

fn shown_manifest(manifest: &InputManifest) -> Value {
    let entries = manifest.iter().map(|(rel, copied)| {
        let mode = format!("{:o}", copied.mode);
        Value::List(vec![shown(rel), string(mode), string(&copied.sha256)])
    });
    Value::List(entries.collect())
}

fn collect(args: &[Value], kept: &mut HashMap<String, InputManifest>) -> Result<Named, BadRequest> {
    let [root, runtime, paths, rest @ ..] = args else {
        return Err(BadRequest("collect: ROOT, RUNTIME, PATHS".to_owned()));
    };
    let runtime = path(runtime)?;
    let inputs = match role::collect_inputs(&path(root)?, &runtime, &list(paths)?) {
        Ok(inputs) => inputs,
        Err(InputError::Refused(error)) => {
            let code = role::InputRefused::CODE;
            return Ok(refusal(code, error.message, error.evidence));
        }
        Err(InputError::Other(error)) => return answered(Err(Raising::from(error).into())),
    };
    let entries = inputs.iter().map(|input| {
        let mode = format!("{:o}", input.mode);
        Value::List(vec![
            shown(&input.rel),
            string(mode),
            string(sha256_hex(&input.data)),
        ])
    });
    let mut answer = vec![("inputs", Value::List(entries.collect()))];
    if let [copy, name] = rest {
        match role::copy_inputs(&runtime, &path(copy)?, &inputs) {
            Err(error) => return answered(Err(error.into())),
            Ok(manifest) => {
                answer.push(("manifest", shown_manifest(&manifest)));
                kept.insert(text(name)?.to_owned(), manifest);
            }
        }
    }
    Ok(("ok", dict(answer)))
}

/// The commit that a case names itself or by a repository, that of `root` for null.
pub(super) fn commit(value: &Value, root: &Value) -> Answer<String> {
    let repository = match value {
        Value::None => root,
        value => value,
    };
    match text(repository)? {
        root if root.starts_with('/') => {
            let Value::Str(id) = shell(&format!("git -C '{root}' rev-parse HEAD"))? else {
                return Err(BadRequest("no commit".to_owned()).into());
            };
            Ok(id.trim().to_owned())
        }
        commit => Ok(commit.to_owned()),
    }
}

fn after_check(args: &[Value], kept: &HashMap<String, InputManifest>) -> Answer {
    let any = |index: usize| args.get(index).unwrap_or(&Value::None);
    let none = InputManifest::new();
    let manifest = match any(5) {
        Value::None => &none,
        name => super::functional_run::kept(kept, name)?,
    };
    let prepared = Prepared {
        path: path(any(0))?,
        branch: text(any(3))?.to_owned(),
        base: commit(any(4), any(0))?,
        guard: Value::None,
        dirty: None,
    };
    let layout = WorkerLayout::new(&path(any(1))?, path(any(2))?);
    let problems = role::after_check(&prepared, &layout, manifest, &Interrupts::never());
    Ok(strings(&problems.map_err(Raising::from)?))
}

pub(super) fn result_of(given: &Value) -> Result<WorkerResult, BadRequest> {
    let of = |key: &str, default: Value| given.get(key).cloned().unwrap_or(default);
    let stream = |key: &str| -> Result<String, BadRequest> {
        Ok(given.get(key).map_or(Ok(""), text)?.to_owned())
    };
    let returncode = match given.get("returncode") {
        None => Some(0),
        Some(Value::None) => None,
        Some(code) => i32::try_from(number(code)?).ok(),
    };
    Ok(WorkerResult {
        outcome: if field(given, "failed").truthy() {
            FAILURE
        } else {
            SUCCESS
        },
        returncode,
        fields: vec![
            ("session_id", Value::None),
            ("is_error", Value::Bool(false)),
            ("subtype", of("subtype", string("success"))),
            ("terminal_reason", Value::None),
            ("stop_reason", Value::None),
            ("result", of("result", string(""))),
            ("num_turns", Value::None),
            ("permission_denials", Value::None),
            ("total_cost_usd", Value::None),
            ("duration_ms", Value::int(1)),
        ],
        stdout: stream("stdout")?,
        stderr: stream("stderr")?,
        raw_json: None,
        stream_diagnosis: given
            .get("diagnosis")
            .filter(|d| **d != Value::None)
            .cloned(),
        owned_processes_seen: None,
    })
}

fn shown_result(result: &WorkerResult) -> Value {
    let code = |code: i32| Value::int(code.into());
    let mut out = vec![
        ("outcome", string(result.outcome)),
        ("returncode", result.returncode.map_or(Value::None, code)),
    ];
    let mask = |(name, value): &Named| match *name {
        "duration_ms" => (*name, string("<TIME>")),
        name => (name, value.clone()),
    };
    out.extend(result.fields.iter().map(mask));
    let or_none = |value: &Option<Value>| value.clone().unwrap_or(Value::None);
    out.extend([
        ("stdout", string(&result.stdout)),
        ("stderr", string(&result.stderr)),
        ("raw_json", or_none(&result.raw_json)),
        ("stream_diagnosis", or_none(&result.stream_diagnosis)),
        (
            "owned_processes_seen",
            or_none(&result.owned_processes_seen),
        ),
    ]);
    dict(out)
}

fn shown_ending(ending: &role::Ending) -> Value {
    let worker = ending.worker.as_ref();
    dict(vec![
        ("code", string(ending.code)),
        ("cause", ending.cause.clone()),
        ("worker", worker.map_or(Value::None, shown_result)),
        ("evidence", Value::Dict(ending.evidence.clone())),
    ])
}

fn recover(args: &[Value]) -> Result<Named, BadRequest> {
    let [runtime, job, block, asked] = args else {
        return Err(BadRequest("recover: RUNTIME, JOB, BLOCK, PATH".to_owned()));
    };
    let asked = text(asked)?;
    let known = role::RecoveryPath::ALL;
    let known = known.into_iter().find(|path| path.name() == asked);
    let known = known.ok_or_else(|| BadRequest(format!("no recovery path {asked}")))?;
    match role::recover(&path(runtime)?, text(job)?, block, known) {
        Ok(ending) => Ok(("ok", shown_ending(&ending))),
        Err(RecoverError::Refused(error)) => {
            let code = role::CodexReviewRecoveryError::CODE;
            Ok(refusal(code, error.message, error.evidence))
        }
        Err(RecoverError::Raised(error)) => answered(Err(error.into())),
    }
}

/// What a scripted step does: a script, then an error.
pub(super) fn scripted(given: &Value) -> Answer<()> {
    if let Value::Str(script) = field(given, "sh") {
        shell(script)?;
    }
    if let error @ Value::List(_) = field(given, "error") {
        return Err(raised(error)?.into());
    }
    match field(given, "refuse") {
        Value::None => Ok(()),
        refused => {
            let Value::Dict(evidence) = refused else {
                return Err(BadRequest("a refusal is its evidence".to_owned()).into());
            };
            let error = ControllerError::new(ErrorKind::ReviewLaunchRefusedError, "refused");
            Err(Raising::from(error.with_evidence(evidence.clone())).into())
        }
    }
}

/// An error of a scripted step for the module.
pub(super) fn thrown(failure: Failure) -> ReviewError {
    match failed(failure) {
        Raising::Raised(error) => ReviewError::Raised(error),
        Raising::Interrupted => ReviewError::Interrupted,
        Raising::Refused(error) => WorkflowError::stdlib("BadCase", format!("{error:?}")).into(),
    }
}

/// The launch of a case: a script in the clone, a final message and the result that the case names.
fn stand_in(given: &Value, options: LaunchOptions) -> Answer<WorkerResult> {
    if field(given, "spawned") != &Value::Bool(false) {
        let done = (options.on_spawn)(1, 1);
        done.map_err(Raising::from)?;
    }
    if let Some(message) = given.get("message") {
        let layout = WorkerLayout::new(options.runtime_root, options.job_id);
        let written = std::fs::write(layout.last_message(), raw(message)?);
        written.map_err(|error| BadRequest(error.to_string()))?;
    }
    scripted(given)?;
    Ok(result_of(field(given, "result"))?)
}

/// The real launch, with the programs of the case.
pub(super) fn real(
    given: &Value,
    task: &str,
    prompt: &str,
    options: LaunchOptions,
) -> Answer<WorkerResult> {
    let interrupts = Interrupts::never();
    let (mut result, mut options) = (None, Some(options));
    with_plan(given, |build| {
        let plan = CodexWorkerPlan {
            task,
            prompt: Some(prompt),
            binary: text(field(given, "binary"))?,
            stand_ins: build.stand_ins,
            inherited_env: build.inherited,
            real_home: build.real_home,
            system_dirs: build.system_dirs,
            system_dir: build.system_dir,
            interrupts: &interrupts,
        };
        if let Some(options) = options.take() {
            let done = launch_codex_worker(&plan, options);
            result = Some(done.map_err(Raising::from)?);
        }
        Ok(Value::None)
    })?;
    result.ok_or_else(|| BadRequest("no result".to_owned()).into())
}

/// Looks for a true Ctrl-C when one of the runs has "ctrl_c".
pub(super) fn interrupts_of(requests: &[Value]) -> Result<Interrupts, BadRequest> {
    let waits = |request: &Value| match request {
        Value::List(call) => call.iter().any(|arg| field(arg, "ctrl_c").truthy()),
        _ => false,
    };
    if !requests.iter().any(waits) {
        return Ok(Interrupts::never());
    }
    Interrupts::install().map_err(|error| BadRequest(error.to_string()))
}

fn run(given: &Value, interrupts: &Interrupts) -> Answer {
    let root = path(field(given, "root"))?;
    let runtime_root = path(field(given, "runtime"))?;
    let operator_home = path(field(given, "operator"))?;
    let work_item = text(field(given, "work_item"))?;
    let base = commit(field(given, "base"), field(given, "root"))?;
    let state_identity = match field(given, "state_identity") {
        Value::None => {
            let options = protocol::Options::new(interrupts);
            let decision = protocol::next_action(&root, Some(work_item), None, options);
            let decision = decision.map_err(|error| BadRequest(error.to_string()))?;
            decision
                .basis
                .map(|basis| basis.state_identity)
                .unwrap_or_default()
        }
        identity => text(identity)?.to_owned(),
    };
    let route = route(given)?;
    let brief = optional_text(field(given, "brief"))?;
    // The ownership tag of the launch's processes: the case gives one of this run alone.
    let job_id = match field(given, "job") {
        Value::None => "job1",
        given => text(given)?,
    };
    let job = role::ReviewJob {
        root: &root,
        runtime_root: &runtime_root,
        job_id,
        operator_home: &operator_home,
        stage: match text(field(given, "stage"))? {
            "plan" => Stage::Plan,
            _ => Stage::Implementation,
        },
        work_item_id: work_item,
        base: &base,
        route: &route,
        state_identity: &state_identity,
        timeout: limit(field(given, "timeout"))?,
        brief: brief.as_deref(),
        clock: &Noon,
        interrupts,
    };
    let (events, asked) = (RefCell::new(Vec::new()), RefCell::new(Vec::new()));
    let mut on_progress = |block: Value| {
        let stage = block.get("stage").cloned().unwrap_or(Value::None);
        events.borrow_mut().push(block);
        let step = field(given, "progress").get(text(&stage).unwrap_or_default());
        step.map_or(Ok(()), scripted).map_err(thrown)
    };
    let mut on_spawn = |pid: i32, pgid: i32| {
        events
            .borrow_mut()
            .push(string(format!("spawned {}", pid == pgid)));
        scripted(field(given, "on_spawn")).map_err(thrown)
    };
    let mut launch = |task: &str, prompt: &str, options: LaunchOptions| {
        asked.borrow_mut().push(dict(vec![
            ("task", string(task)),
            ("prompt", string(prompt)),
            ("cwd", shown(options.cwd)),
            ("timeout", options.timeout.map_or(Value::None, Value::Float)),
            (
                "model",
                options.route.model.clone().map_or(Value::None, Value::Str),
            ),
            (
                "effort",
                options.route.effort.clone().map_or(Value::None, Value::Str),
            ),
        ]));
        let done = match field(given, "real") {
            Value::None => stand_in(field(given, "launch"), options),
            programs => real(programs, task, prompt, options),
        };
        done.map_err(thrown)
    };
    let done = role::run_review(&job, &mut on_progress, &mut on_spawn, &mut launch);
    let done = done.map(|ending| shown_ending(&ending));
    let (kind, value) = answered(done.map_err(|error| Raising::from(error).into()))?;
    Ok(dict(vec![
        ("ended", dict(vec![(kind, value)])),
        ("events", Value::List(events.take())),
        ("launched", Value::List(asked.take())),
    ]))
}

fn verdict_call(name: &str, args: &[Value]) -> Answer {
    let any = |index: usize| args.get(index).unwrap_or(&Value::None);
    match name {
        "parse" => {
            let verdict = role::parse_verdict(&raw(any(0))?);
            let verdict = verdict.map_err(|text| WorkflowError::stdlib("ValueError", text))?;
            let scope = verdict.scope.map_or(Value::None, Value::Str);
            Ok(Value::List(vec![
                string(verdict.status),
                scope,
                string(verdict.body),
            ]))
        }
        "compose" => {
            let verdict = role::Verdict {
                status: text(any(1))?.to_owned(),
                scope: optional_text(any(2))?,
                body: text(any(3))?.to_owned(),
            };
            let model = optional_text(any(4))?;
            let composed =
                role::compose_verdict(any(0), &verdict, model.as_deref(), &Noon.utc_now_stamp());
            let composed = composed?;
            if let Value::Str(file) = any(5) {
                let written = std::fs::write(file, &composed);
                written.map_err(|error| BadRequest(error.to_string()))?;
            }
            Ok(string(composed))
        }
        "without_message" => {
            let result = result_of(any(0))?;
            let (stdout, stderr) = role::without_message_streams(&result);
            Ok(dict(vec![
                ("result", shown_result(&role::without_message(&result)?)),
                ("streams", strings(&[stdout, stderr])),
            ]))
        }
        other => Err(BadRequest(format!("no call {other}")).into()),
    }
}

fn constants() -> Value {
    let number = |n: u64| Value::Int(n.to_string());
    dict(vec![
        ("CAUSES", strings(&role::CAUSES.map(role::Cause::name))),
        ("MAX_INPUT_PATHS", number(role::MAX_INPUT_PATHS as u64)),
        ("MAX_INPUT_BYTES", number(role::MAX_INPUT_BYTES as u64)),
        (
            "MAX_INPUT_FILE_BYTES",
            number(role::MAX_INPUT_FILE_BYTES as u64),
        ),
        ("MAX_VERDICT_BYTES", number(role::MAX_VERDICT_BYTES as u64)),
        ("NOT_STARTED", string(role::NOT_STARTED)),
        ("WORKER_FAILED", string(role::WORKER_FAILED)),
        ("REFUSED", string(role::REFUSED)),
        (
            "STATE_IDENTITY_CHANGED",
            string(role::STATE_IDENTITY_CHANGED),
        ),
        ("RELEASE_CHANGED", string(role::RELEASE_CHANGED)),
        ("RECORD_REFUSED", string(role::RECORD_REFUSED)),
        ("RECORD_PENDING", string(role::RECORD_PENDING)),
        ("RECORDED", string(role::RECORDED)),
        ("NOT_RECORDED", string(role::NOT_RECORDED)),
        ("RECORD_INTERRUPTED", string(role::RECORD_INTERRUPTED)),
        ("OPERATOR_ABANDONED", string(role::OPERATOR_ABANDONED)),
        ("STAGES_IN_ORDER", strings(&role::STAGES_IN_ORDER)),
        (
            "RECOVERY_PATHS",
            strings(&role::RecoveryPath::ALL.map(role::RecoveryPath::name)),
        ),
        ("REVIEW_SCOPES", strings(&role::REVIEW_SCOPES)),
        ("STATUSES", strings(&review::STATUSES)),
    ])
}

fn each(value: &Value, is: impl Fn(&[u8]) -> bool) -> Answer {
    let answers = items(value)?
        .iter()
        .map(|item| Ok(Value::Bool(is(&raw(item)?))));
    Ok(Value::List(answers.collect::<Result<_, BadRequest>>()?))
}

fn calls(args: &Args) -> Result<Outcome, BadRequest> {
    let mut kept = HashMap::new();
    let mut answers = Vec::new();
    let requests = items(args.required(0, "requests")?)?;
    let interrupts = interrupts_of(requests)?;
    for request in requests {
        let [name, args @ ..] = items(request)? else {
            return Err(BadRequest("a call has a name".to_owned()));
        };
        let any = |index: usize| args.get(index).unwrap_or(&Value::None);
        let answer = match text(name)? {
            "collect" => collect(args, &mut kept)?,
            "recover" => recover(args)?,
            name => answered(match name {
                "sh" => shell(text(any(0))?),
                "admit" => {
                    codex_tester::call(name, args, &mut Default::default(), &Interrupts::never())
                }
                "constants" => Ok(constants()),
                "credential_names" => each(any(0), role::is_credential_name),
                "armour" => each(any(0), role::has_private_key),
                "after_check" => after_check(args, &kept),
                "run" => run(any(0), &interrupts),
                name => verdict_call(name, args),
            })?,
        };
        answers.push(dict(vec![answer]));
    }
    Ok(Outcome::Value(Value::List(answers)))
}
