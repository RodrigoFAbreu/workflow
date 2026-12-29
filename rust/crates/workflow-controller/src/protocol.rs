//! Port of `controller/protocol.py`: the client of the Workflow Orchestration Protocol v1.
//!
//! The Workflow ships `scripts/workflow_protocol.py`, which answers one operation per run with
//! one JSON document. Every operation reads the script set of the target again
//! ([`script_set()`]) and runs a private copy of those bytes
//! ([`crate::workflow_contract::run_in_private_copy`]).
//!
//! The answer must match the vendored schema, the exit status must agree with `ok`, and the
//! operation and the protocol major must be the ones asked for. A value that the schema leaves
//! open is for the caller to refuse.

mod documents;
mod script_set;

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::Path;
use std::sync::LazyLock;

use workflow_core::errors::WorkflowError;
use workflow_core::git::Timeout;
use workflow_core::pyfmt::os::{path_text, py_normalize};
use workflow_core::pyfmt::{py_repr_str, py_strip};
use workflow_platform::process::Interrupts;

use crate::errors::{ControllerError, ErrorKind};
use crate::protocol_schema::{schema, ValidationError};
use crate::runtime::evidence;
use crate::value::{loads, Value};
use crate::workflow_contract::{
    self, last_line_of, tail_of, Completed, Context, PrivateRun, QueryError,
};

pub use crate::workflow_contract::NATIVE_EXECUTABLE_KEY;
pub use documents::{
    parse_decision, Action, Artifact, Basis, Check, Decision, Describe, Envelope, PhaseIdentity,
    Reason, Reconciliation, Refusal, Verify, Worker, KNOWN_CHECK_STATUSES,
};
pub use script_set::{
    managed_digests, managed_word, protocol_script_listed, qualifying_script_keys, read_managed,
    require_recorded, script_set, Digests, ScriptSet, INSTALLATION_RECORD,
};

/// What a function of this module raises.
pub type ProtocolError = QueryError;

type Res<T> = Result<T, ProtocolError>;

pub const PROTOCOL_MAJOR: u32 = 1;
pub const SCRIPT_KEY: &str = "scripts/workflow_protocol.py";

/// The exit status of a refusal.
const REFUSED_EXIT: i64 = 3;

/// The error codes that the vendored schema lists. Each has one exit status; a code that a later
/// release adds may use any but 0.
pub static KNOWN_ERROR_CODES: LazyLock<BTreeSet<String>> =
    LazyLock::new(|| names_at("#/$defs/error/properties/code"));
/// The action ids that the vendored schema lists.
pub static KNOWN_ACTION_IDS: LazyLock<BTreeSet<String>> =
    LazyLock::new(|| names_at("#/$defs/action/properties/id"));

/// The reason of a step that ends on a value that the vendored schema does not list.
pub const UNKNOWN_VALUE: &str = "workflow_unknown_value";

fn names_at(pointer: &str) -> BTreeSet<String> {
    let listed = schema().enum_at(pointer).expect("the vendored schema");
    let names = listed.into_iter().filter_map(|value| match value {
        Value::Str(name) => Some(name),
        _ => None,
    });
    names.collect()
}

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn failed(message: String, reason: &str, more: Vec<(&str, Value)>) -> ControllerError {
    let mut items = vec![("reason", string(reason))];
    items.extend(more);
    ControllerError::new(ErrorKind::WorkflowProtocolFailedError, message)
        .with_evidence(evidence(items))
}

// ---------------------------------------------------------------------------
// Running an operation.
// ---------------------------------------------------------------------------

/// How an operation is run.
#[derive(Clone, Copy)]
pub struct Options<'a> {
    /// `None` is the Workflow query timeout in force.
    pub timeout: Option<Timeout>,
    /// The digests that the caller was admitted under. The bytes that are about to run are
    /// compared with them, because an earlier look says nothing about a later run.
    pub expected_digests: Option<&'a Digests>,
    pub interrupts: &'a Interrupts,
}

impl<'a> Options<'a> {
    pub fn new(interrupts: &'a Interrupts) -> Options<'a> {
        Options {
            timeout: None,
            expected_digests: None,
            interrupts,
        }
    }
}

/// Run one protocol `operation` against the repository at `root`. A refusal is an answer; an error
/// means that nothing came back that may be acted on.
pub fn run(root: &Path, operation: &str, args: &[OsString], options: Options) -> Res<Envelope> {
    let root = &py_normalize(root);
    let timeout = options
        .timeout
        .unwrap_or_else(workflow_contract::query_timeout_seconds);
    let shown_root = path_text(root);
    let managed = read_managed(root)?;
    if !protocol_script_listed(&managed) {
        let message = format!(
            "{shown_root}'s installation record does not list {SCRIPT_KEY}: the Workflow does not \
             ship the orchestration protocol"
        );
        let more = vec![("operation", string(operation))];
        return Err(failed(message, "no_protocol", more).into());
    }
    let scripts = script_set(root, &managed, false)?;
    if let Some(expected) = options.expected_digests {
        let not_run = format!("protocol {operation} was not run");
        compare_digests(&shown_root, operation, expected, &scripts.digests, &not_run)?;
    }
    require_recorded(&managed, &scripts)?;
    let mut argv: Vec<OsString> = vec![
        "--protocol-major".into(),
        PROTOCOL_MAJOR.to_string().into(),
        "--repo-root".into(),
        root.into(),
        operation.into(),
    ];
    argv.extend(args.iter().cloned());
    let mut context = Context::new(vec![
        ("release", Value::None),
        ("query", string(format!("protocol {operation}"))),
        ("work_item_id", string("")),
        ("operation", string(operation)),
        ("cwd", string(shown_root)),
        ("argv", Value::None),
        ("returncode", Value::None),
        ("stdout_tail", string("")),
        ("stderr_tail", string("")),
    ]);
    let private_run = PrivateRun {
        real_index: false,
        executable_handoff: true,
    };
    let completed = workflow_contract::run_in_private_copy(
        root,
        &scripts.sources,
        SCRIPT_KEY,
        &argv,
        timeout,
        &mut context,
        private_run,
        options.interrupts,
    )
    .map_err(as_protocol_failure)?;
    envelope(operation, &completed, &context, scripts.digests)
}

/// The runner's refusal under this module's class, its `query_` reason renamed.
fn as_protocol_failure(error: QueryError) -> ProtocolError {
    let mut error = match error {
        QueryError::Refused(e) if e.kind.is_a(ErrorKind::WorkflowQueryError) => e,
        other => return other,
    };
    let reason = error.evidence.iter_mut().find(|(key, _)| key == "reason");
    if let Some((_, Value::Str(reason))) = reason {
        let kept = reason.strip_prefix("query_").unwrap_or(reason);
        *reason = format!("protocol_{kept}");
    }
    ControllerError::new(ErrorKind::WorkflowProtocolFailedError, error.message)
        .with_evidence(error.evidence)
        .into()
}

/// Refuse when a managed script of `root` is not the one of `expected` now, or is not there. No script
/// runs.
pub fn require_digests(root: &Path, expected: &Digests) -> Res<()> {
    let root = &py_normalize(root);
    let shown = path_text(root);
    let then = "the step does not go on";
    let scripts = match script_set(root, &read_managed(root)?, false) {
        Err(ProtocolError::Refused(error)) => {
            let path = error.evidence.iter().find(|(key, _)| key == "path");
            let Some((_, Value::Str(key))) = path else {
                return Err(error.into());
            };
            return Err(changed_error(&shown, "next-action", &[key.as_str()], then));
        }
        scripts => scripts?,
    };
    compare_digests(&shown, "next-action", expected, &scripts.digests, then)
}

fn compare_digests(
    root: &str,
    operation: &str,
    expected: &Digests,
    actual: &Digests,
    then: &str,
) -> Res<()> {
    let keys: BTreeSet<&String> = expected.keys().chain(actual.keys()).collect();
    let changed: Vec<&str> = keys
        .into_iter()
        .filter(|key| expected.get(*key) != actual.get(*key))
        .map(String::as_str)
        .collect();
    if changed.is_empty() {
        return Ok(());
    }
    Err(changed_error(root, operation, &changed, then))
}

/// The managed scripts `changed` are not those that the operation is bound to.
fn changed_error(root: &str, operation: &str, changed: &[&str], then: &str) -> ProtocolError {
    let message = format!(
        "{root}'s managed Workflow scripts are not the ones this operation is bound to ({}); \
         {then}",
        changed.join(", ")
    );
    let changed = changed.iter().copied().map(string).collect();
    let items = vec![
        ("reason", string("protocol_script_changed")),
        ("operation", string(operation)),
        ("changed_scripts", Value::List(changed)),
    ];
    ControllerError::new(ErrorKind::WorkflowReleaseChangedError, message)
        .with_evidence(evidence(items))
        .into()
}

fn envelope(
    operation: &str,
    completed: &Completed,
    context: &Context,
    digests: Digests,
) -> Res<Envelope> {
    let stdout = String::from_utf8_lossy(&completed.stdout);
    let stdout = py_strip(&stdout);
    if stdout.is_empty() {
        return Err(no_document(operation, completed, context, None).into());
    }
    let document = loads(stdout).map_err(|e| {
        let problem = format!("stdout is not exactly one JSON document ({})", e.message());
        no_document(operation, completed, context, Some(problem))
    })?;
    let invalid = |problem: String| -> ProtocolError {
        let message =
            format!("protocol {operation} gave an answer outside the protocol: {problem}");
        let mut more = vec![("problem", string(problem))];
        more.extend(run_evidence(context, completed));
        failed(message, "protocol_envelope_invalid", more).into()
    };
    let violation = |error: ValidationError| match error {
        ValidationError::Violation(e) => invalid(e.to_string()),
        ValidationError::Value(e) => ProtocolError::Raised(e),
        ValidationError::Schema(e) => {
            ProtocolError::Raised(WorkflowError::builtin("SchemaError", e.0))
        }
    };
    schema().validate_envelope(&document).map_err(violation)?;

    let version = documents::text(documents::field(&document, "protocol")?, "version")?;
    let error = document.get("error").unwrap_or(&Value::None);
    let code = error.get("code");
    let unsupported = matches!(code, Some(Value::Str(code)) if code == "unsupported_protocol");
    if version.split('.').next() != Some(&PROTOCOL_MAJOR.to_string()) || unsupported {
        let said = error.get("message").map(Value::py_repr).transpose();
        let said = said.map_err(ProtocolError::Raised)?;
        let message = format!(
            "protocol {operation}: the Workflow speaks protocol {version} and said {}; the \
             Controller speaks major {PROTOCOL_MAJOR}",
            said.as_deref().unwrap_or("'nothing'")
        );
        let mut answer = Context::new(vec![
            ("reason", string("protocol_unsupported")),
            ("operation", string(operation)),
            ("protocol_version", string(version)),
            ("error", error.clone()),
        ]);
        for (key, value) in run_evidence(context, completed) {
            answer.set(key, value);
        }
        return Err(
            ControllerError::new(ErrorKind::WorkflowProtocolUnsupportedError, message)
                .with_evidence(answer.into_items())
                .into(),
        );
    }

    let ok = documents::flag(&document, "ok")?;
    let returncode = completed.returncode;
    if (returncode == 0) != ok {
        let ok = if ok { "True" } else { "False" };
        return Err(invalid(format!(
            "exit status {returncode} disagrees with ok={ok}"
        )));
    }
    let answered = documents::field(&document, "operation")?;
    let right = match answered {
        Value::Str(name) => name == operation,
        Value::None => !ok,
        _ => false,
    };
    if !right {
        let answered = answered.py_repr().map_err(ProtocolError::Raised)?;
        return Err(invalid(format!(
            "the envelope answers {answered}, not {}",
            py_repr_str(operation)
        )));
    }
    let answer = if ok {
        let result = match document.get("result") {
            Some(result @ Value::Dict(_)) => result,
            _ => {
                return Err(invalid(
                    "ok is true but there is no result object".to_owned(),
                ))
            }
        };
        schema()
            .validate_result(operation, result)
            .map_err(violation)?;
        Ok(result.clone())
    } else {
        if !matches!(error, Value::Dict(_)) {
            return Err(invalid(
                "ok is false but there is no error object".to_owned(),
            ));
        }
        let refusal = documents::refusal(error)?;
        let fits = match refusal.code.as_str() {
            "invalid_request" => returncode == 2,
            "internal_error" => returncode == 1,
            code if KNOWN_ERROR_CODES.contains(code) => returncode == REFUSED_EXIT,
            _ => (1..=3).contains(&returncode),
        };
        if !fits {
            return Err(invalid(format!(
                "exit status {returncode} does not belong to error code {}",
                py_repr_str(&refusal.code)
            )));
        }
        Err(refusal)
    };
    Ok(Envelope {
        operation: operation.to_owned(),
        workflow_release: documents::text(&document, "workflow_release")?,
        protocol_version: version,
        document,
        answer,
        digests,
    })
}

fn run_evidence(context: &Context, completed: &Completed) -> Vec<(&'static str, Value)> {
    let keys = [
        "release",
        "operation",
        "cwd",
        "argv",
        "returncode",
        "stdout_tail",
        "stderr_tail",
    ];
    keys.map(|key| match key {
        "returncode" => (key, Value::int(completed.returncode)),
        _ => (key, context.get(key).cloned().unwrap_or(Value::None)),
    })
    .into()
}

/// The script printed no single document. It usually could not start, because a module that it
/// imports is not in the script set; only the traceback says so.
fn no_document(
    operation: &str,
    completed: &Completed,
    context: &Context,
    problem: Option<String>,
) -> ControllerError {
    let stderr = String::from_utf8_lossy(&completed.stderr);
    let last = last_line_of(&stderr);
    let mut more = run_evidence(context, completed);
    let message = if let Some(module) = missing_module(&last) {
        more.push(("missing_module", string(module)));
        format!(
            "protocol {operation} could not start: the Workflow's protocol script imports the \
             module {}, which is not in its managed script set ({last})",
            py_repr_str(module)
        )
    } else {
        let tail = py_strip(tail_of(&stderr));
        format!(
            "protocol {operation} exited {} and {}; stderr: {}",
            completed.returncode,
            problem.as_deref().unwrap_or("printed no JSON document"),
            if tail.is_empty() { "(empty)" } else { tail }
        )
    };
    failed(message, "protocol_no_document", more)
}

/// The first `No module named '([^']+)'` in `line`.
fn missing_module(line: &str) -> Option<&str> {
    line.match_indices("No module named '")
        .find_map(|(at, before)| {
            let name = &line[at + before.len()..];
            let end = name.find('\'').filter(|end| *end > 0)?;
            Some(&name[..end])
        })
}

// ---------------------------------------------------------------------------
// The typed operations.
// ---------------------------------------------------------------------------

/// [`run`], where a refusal is an error too. Returns the result and the script set's identity.
fn answer(
    root: &Path,
    operation: &str,
    args: &[OsString],
    options: Options,
) -> Res<(Value, Digests)> {
    let envelope = run(root, operation, args, options)?;
    match envelope.answer {
        Ok(result) => Ok((result, envelope.digests)),
        Err(refusal) => Err(refused(operation, refusal)),
    }
}

fn refused(operation: &str, error: Refusal) -> ProtocolError {
    let message = format!(
        "protocol {operation} was refused ({}): {}",
        error.code, error.message
    );
    let refusal = evidence(vec![
        ("code", string(error.code)),
        ("message", string(error.message)),
        ("retryable", Value::Bool(error.retryable)),
        ("native", error.native),
    ]);
    ControllerError::new(ErrorKind::WorkflowProtocolRefusedError, message)
        .with_evidence(evidence(vec![
            ("reason", string("protocol_refused")),
            ("operation", string(operation)),
            ("refusal", Value::Dict(refusal)),
        ]))
        .into()
}

pub fn describe(root: &Path, options: Options) -> Res<Describe> {
    documents::describe(&answer(root, "describe", &[], options)?.0)
}

/// What a target's Workflow is: the release that its protocol script reports, and the digests of
/// the scripts that reported it. `describe`, the answer itself, does not count in a comparison.
#[derive(Clone, Debug)]
pub struct Identity {
    pub release: String,
    pub digests: Digests,
    pub describe: Describe,
}

impl PartialEq for Identity {
    fn eq(&self, other: &Self) -> bool {
        self.release == other.release && self.digests == other.digests
    }
}

/// Derive `root`'s identity again, from one run of `describe`.
pub fn identity(root: &Path, options: Options) -> Res<Identity> {
    let (result, digests) = answer(root, "describe", &[], options)?;
    let describe = documents::describe(&result)?;
    Ok(Identity {
        release: describe.workflow_release.clone(),
        digests,
        describe,
    })
}

pub fn verify(root: &Path, options: Options) -> Res<Verify> {
    documents::verify(&answer(root, "verify", &[], options)?.0)
}

/// Where the Workflow keeps `kind` for `work_item`: to show it, never to read state from it.
pub fn resolve_artifact(
    root: &Path,
    work_item: &str,
    kind: &str,
    options: Options,
) -> Res<Artifact> {
    let args = ["--work-item", work_item, "--kind", kind].map(OsString::from);
    documents::artifact(&answer(root, "resolve-artifact", &args, options)?.0)
}

pub fn next_action(
    root: &Path,
    work_item: Option<&str>,
    expect_state_identity: Option<&str>,
    options: Options,
) -> Res<Decision> {
    let mut args = Vec::new();
    push_option(&mut args, "--work-item", work_item);
    push_option(&mut args, "--expect-state-identity", expect_state_identity);
    parse_decision(&answer(root, "next-action", &args, options)?.0)
}

fn push_option(args: &mut Vec<OsString>, name: &str, value: Option<&str>) {
    if let Some(value) = value {
        args.extend([name.into(), value.into()]);
    }
}

pub fn reconcile(
    root: &Path,
    decision_file: &Path,
    work_item: Option<&str>,
    options: Options,
) -> Res<Reconciliation> {
    let mut args = vec!["--decision".into(), py_normalize(decision_file).into()];
    push_option(&mut args, "--work-item", work_item);
    documents::reconciliation(&answer(root, "reconcile", &args, options)?.0)
}

/// The kinds whose input is the text of a review.
pub const VERDICT_KINDS: [&str; 2] = ["plan_review_verdict", "implementation_review_verdict"];
/// The kind of a pull request report. Its answer names a slot and a fact, not a verdict.
pub const PR_REVIEW_RESULT_KIND: &str = "pr_review_result";
pub const PR_REVIEW_STAGE: &str = "pr_review";
/// The kind of a functional tester's result for one flow.
pub const FUNCTIONAL_EVIDENCE_KIND: &str = "functional_evidence";
pub const FUNCTIONAL_EVIDENCE_STAGE: &str = "functional";
pub const RESULT_KINDS: [&str; 4] = [
    VERDICT_KINDS[0],
    VERDICT_KINDS[1],
    PR_REVIEW_RESULT_KIND,
    FUNCTIONAL_EVIDENCE_KIND,
];
pub const EXTERNAL_RESULT_OUTCOMES: [&str; 3] = ["recorded", "not_applicable", "refused"];

/// One `record-external-result` answer. Only a recorded one has the result fields, and which of
/// them depends on the kind.
#[derive(Clone, Debug)]
pub struct ExternalResult {
    /// One of [`EXTERNAL_RESULT_OUTCOMES`]: `recorded` also for a retry that changed nothing,
    /// `not_applicable` when no row takes the result now, `refused` for any other refusal.
    pub outcome: String,
    pub stage: Option<String>,
    pub verdict: Option<String>,
    pub review_content_id: Option<String>,
    /// An integer or `None`.
    pub round: Value,
    pub bundle_id: Option<String>,
    pub advisory: Option<String>,
    pub basis: Option<Basis>,
    pub refusal: Option<Refusal>,
    /// The whole answer as received.
    pub raw: Value,
    pub slot: Option<String>,
    pub fact_id: Option<String>,
    pub flow_id: Option<String>,
    pub identity: Option<String>,
}

/// Hand an external result in `input_file` to the Workflow. `not_applicable` and `refused` are
/// answers; any other refusal is an error, as in every operation.
pub fn record_external_result(
    root: &Path,
    work_item: &str,
    kind: &str,
    input_file: &Path,
    run_ref: Option<&str>,
    options: Options,
) -> Res<ExternalResult> {
    const OPERATION: &str = "record-external-result";
    if !RESULT_KINDS.contains(&kind) {
        let kinds = RESULT_KINDS.map(py_repr_str).join(", ");
        let message = format!(
            "record_external_result handles ({kinds}), not {}",
            py_repr_str(kind)
        );
        return Err(ProtocolError::Raised(WorkflowError::builtin(
            "ValueError",
            message,
        )));
    }
    let mut args = ["--work-item", work_item, "--kind", kind, "--input"]
        .map(OsString::from)
        .to_vec();
    args.push(py_normalize(input_file).into());
    push_option(&mut args, "--run-ref", run_ref);
    let envelope = run(root, OPERATION, &args, options)?;
    let mut external = ExternalResult {
        outcome: "recorded".to_owned(),
        stage: None,
        verdict: None,
        review_content_id: None,
        round: Value::None,
        bundle_id: None,
        advisory: None,
        basis: None,
        refusal: None,
        raw: envelope.document,
        slot: None,
        fact_id: None,
        flow_id: None,
        identity: None,
    };
    let result = match envelope.answer {
        Ok(result) => result,
        Err(refusal) if matches!(refusal.code.as_str(), "not_applicable" | "refused") => {
            external.outcome.clone_from(&refusal.code);
            external.refusal = Some(refusal);
            return Ok(external);
        }
        Err(refusal) => return Err(refused(OPERATION, refusal)),
    };
    let text = |key: &str| match result.get(key) {
        Some(Value::Str(text)) => Some(text.clone()),
        _ => None,
    };
    let stage = result.get("stage").unwrap_or(&Value::None);
    let outside = |problem: &str| -> ProtocolError {
        let shown = match stage.py_repr() {
            Ok(shown) => shown,
            Err(e) => return ProtocolError::Raised(e),
        };
        let message = format!(
            "protocol {OPERATION} answered a {kind} with a result outside it: stage {shown}"
        );
        let more = vec![
            ("field", string("record-external-result.stage")),
            ("value", stage.clone()),
            ("problem", string(problem)),
            ("operation", string(OPERATION)),
        ];
        failed(message, UNKNOWN_VALUE, more).into()
    };
    external.stage = text("stage");
    let stage = external.stage.as_deref();
    match kind {
        FUNCTIONAL_EVIDENCE_KIND => {
            external.flow_id = text("flow_id");
            if stage != Some(FUNCTIONAL_EVIDENCE_STAGE) || external.flow_id.is_none() {
                return Err(outside("not a functional result"));
            }
            external.identity = text("identity");
        }
        PR_REVIEW_RESULT_KIND => {
            external.slot = text("slot");
            external.fact_id = text("fact_id");
            let known = external.slot.is_some() && external.fact_id.is_some();
            if stage != Some(PR_REVIEW_STAGE) || !known {
                return Err(outside("not a pr_review result"));
            }
        }
        _ => {
            external.verdict = text("verdict");
            let known = external.verdict.is_some();
            if !matches!(stage, Some("plan" | "implementation")) || !known {
                return Err(outside("not a verdict result"));
            }
            external.review_content_id = text("review_content_id");
            external.round = result.get("round").cloned().unwrap_or(Value::None);
            external.bundle_id = text("bundle_id");
            external.advisory = text("advisory");
        }
    }
    external.basis = documents::basis(result.get("basis"))?;
    Ok(external)
}
