//! Record local reviews through the target Workflow's own writers.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::git::Timeout;
use workflow_core::pyfmt::{
    decode_utf8_strict,
    os::{path_text, py_normalize},
    py_repr_str,
};
use workflow_platform::process::Interrupts;

use crate::errors::{ControllerError, ErrorKind};
use crate::protocol::{self, Digests, ScriptSet, SCRIPT_KEY};
use crate::runtime::evidence;
use crate::value::{dumps, loads, Value};
use crate::workflow_contract::{self, Context, PrivateRun, QueryError};

/// A local review stage.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stage {
    Plan,
    Implementation,
}

impl Stage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::Implementation => "implementation",
        }
    }
}

/// The causes of a recorder refusal.
pub const CAUSES: [&str; 10] = [
    "recorder_branch_unsupported",
    "recorder_feedback_foreign",
    "recorder_index_dirty",
    "recorder_identity_mismatch",
    "recorder_interface_changed",
    "state_identity_changed",
    "workflow_release_changed",
    "recorder_commit_pending",
    "workflow_refused",
    "carry_managed_changed",
];

/// The driver path within the private script set.
pub const DRIVER_KEY: &str = "scripts/controller_review_recorder_driver.py";

/// The driver body.
pub const DRIVER_SOURCE: &str = include_str!("review_recorder_driver.py");

// The interface document in the driver's probe order.
const INTERFACE_JSON: &str = concat!(
    "{",
    r#""workflow_fingerprint": {"#,
    r#""assert_bundle_not_rejected": ["repo_root", "work_item_id"], "#,
    r#""assert_feedback_not_owned_by_other_work_item": ["existing_content", "work_item_id", "state"], "#,
    r#""assert_local_generation_matches": ["repo_root", "manifest_path", "require_metadata"], "#,
    r#""assert_verdict_well_formed": ["content"], "#,
    r#""compute_bundle_id": ["bundle_dir", "manifest_content_override"], "#,
    r#""compute_review_content_id_plan_stage_for_work_item": ["repo_root", "work_item_id", "base"], "#,
    r#""ensure_feedback_dir": ["repo_root", "work_item_id"], "#,
    r#""read_plan_stage_manifest_fields": ["manifest_path"], "#,
    r#""resolve_bundle_dir": ["repo_root", "work_item_id", "stage"], "#,
    r#""resolve_feedback_dir": ["repo_root", "work_item_id"]"#,
    "}, ",
    r#""workflow_state": {"#,
    r#""_write_review_feedback_atomically": ["path", "text"], "#,
    r#""commit_pending_applying_review_feedback_entry": ["repo_root", "work_item_id", "attribution"], "#,
    r#""local_review_audit": ["repo_root", "state", "work_item_id", "stage", "feedback_text", "feedback_path"], "#,
    r#""record_local_implementation_review": ["state", "work_item_id", "verdict", "bundle_id", "review_content_id", "round", "now", "audit", "verdict_text"], "#,
    r#""record_local_plan_review": ["state", "work_item_id", "verdict", "bundle_id", "review_content_id", "round", "now", "audit", "verdict_text"], "#,
    r#""review_stage_gate_context": ["repo_root", "state", "work_item_id", "stage"], "#,
    r#""state_transaction": ["repo_root", "mutator", "path", "before_publish", "on_failure"], "#,
    r#""validate_local_implementation_review_preconditions": ["work_item"], "#,
    r#""validate_local_plan_review_preconditions": ["work_item"], "#,
    r#""validate_local_plan_review_preconditions_bound": ["repo_root", "work_item"], "#,
    r#""verify_implementation_review_bundle": ["repo_root", "work_item_id", "state"]"#,
    "}",
    "}",
);

/// The Python program the recorder runs.
pub fn driver_source() -> String {
    let literal = dumps(&string(INTERFACE_JSON)).expect("the interface is a string");
    format!("INTERFACE_JSON = {literal}\n{DRIVER_SOURCE}")
}

/// One driver answer. A refusal keeps the fields as the driver sent them.
#[derive(Clone, Debug)]
pub struct RecorderResult {
    pub ok: bool,
    pub cause: Value,
    pub workflow_class: Value,
    pub message: Value,
    pub values: Vec<(String, Value)>,
}

/// The timeout and interruption settings for the private driver.
#[derive(Clone, Copy)]
pub struct Options<'a> {
    pub timeout: Option<Timeout>,
    pub interrupts: &'a Interrupts,
}

type Result<T> = std::result::Result<T, QueryError>;

/// Read the header, gate and script digests before launching a local review.
pub fn check(
    root: &Path,
    stage: Stage,
    work_item_id: &str,
    options: Options<'_>,
) -> Result<RecorderResult> {
    let scripts = scripts(root)?;
    let digests = Value::Dict(
        scripts
            .digests
            .iter()
            .map(|(key, digest)| (key.clone(), string(digest)))
            .collect(),
    );
    let args = [stage.as_str().into(), work_item_id.into()];
    run(root, scripts, "check", work_item_id, &args, options)
        .map(|answer| answer.result(evidence(vec![("digests", digests)])))
}

/// Record the verdict after rechecking the decision and the script set.
pub fn record(
    root: &Path,
    stage: Stage,
    work_item_id: &str,
    verdict_path: &Path,
    state_identity: &str,
    digests: &Digests,
    options: Options<'_>,
) -> Result<RecorderResult> {
    let protocol_options = protocol::Options {
        expected_digests: Some(digests),
        ..protocol::Options::new(options.interrupts)
    };
    if let Err(error) = protocol::next_action(
        root,
        Some(work_item_id),
        Some(state_identity),
        protocol_options,
    ) {
        return record_refusal(error);
    }
    let scripts = scripts(root)?;
    if let Some(refusal) = digest_refusal(Some(digests), &scripts.digests, "check") {
        return Ok(refusal);
    }
    let args = [
        stage.as_str().into(),
        work_item_id.into(),
        py_normalize(verdict_path).into_os_string(),
    ];
    run(root, scripts, "record", work_item_id, &args, options)
        .map(|answer| answer.result(Vec::new()))
}

/// Commit the pending review feedback entry, if any.
pub fn commit_pending(
    root: &Path,
    work_item_id: &str,
    digests: Option<&Digests>,
    options: Options<'_>,
) -> Result<RecorderResult> {
    let scripts = scripts(root)?;
    if let Some(refusal) = digest_refusal(digests, &scripts.digests, "the decision") {
        return Ok(refusal);
    }
    let args = ["-".into(), work_item_id.into()];
    run(
        root,
        scripts,
        "commit_pending",
        work_item_id,
        &args,
        options,
    )
    .map(|answer| answer.result(Vec::new()))
}

/// Replace the carried work item's state entry if it still matches.
pub fn carry_state(
    root: &Path,
    work_item_id: &str,
    payload_path: &Path,
    digests: Option<&Digests>,
    options: Options<'_>,
) -> Result<RecorderResult> {
    let scripts = scripts(root)?;
    if let Some(refusal) = digest_refusal(digests, &scripts.digests, "the decision") {
        return Ok(refusal);
    }
    let args = [
        "-".into(),
        work_item_id.into(),
        py_normalize(payload_path).into_os_string(),
    ];
    run(root, scripts, "carry_state", work_item_id, &args, options)
        .map(|answer| answer.result(Vec::new()))
}

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn refusal(
    cause: &str,
    workflow_class: Option<&str>,
    message: String,
    values: Vec<(String, Value)>,
) -> RecorderResult {
    RecorderResult {
        ok: false,
        cause: string(cause),
        workflow_class: workflow_class.map_or(Value::None, string),
        message: string(message),
        values,
    }
}

fn record_refusal(error: QueryError) -> Result<RecorderResult> {
    let QueryError::Refused(error) = error else {
        return Err(error);
    };
    let (cause, class) = if error.kind.is_a(ErrorKind::WorkflowReleaseChangedError) {
        ("workflow_release_changed", Some(error.kind.class_name()))
    } else {
        match error.refusal().filter(|value| value.truthy()) {
            Some(value @ Value::Dict(_)) if matches!(value.get("code"), Some(Value::Str(code)) if code == "stale_decision") => {
                ("state_identity_changed", None)
            }
            Some(value) if !matches!(value, Value::Dict(_)) => {
                let message = format!("'{}' object has no attribute 'get'", value.type_name());
                return Err(QueryError::Raised(WorkflowError::builtin(
                    "AttributeError",
                    message,
                )));
            }
            _ => return Err(error.into()),
        }
    };
    Ok(refusal(
        cause,
        class,
        error.message,
        evidence(vec![("evidence", Value::Dict(error.evidence))]),
    ))
}

fn scripts(root: &Path) -> Result<ScriptSet> {
    let managed = protocol::read_managed(root)?;
    if !protocol::protocol_script_listed(&managed) {
        return Err(ControllerError::new(
            ErrorKind::WorkflowProtocolFailedError,
            format!(
                "{}'s installation record does not list {SCRIPT_KEY}: the Workflow does not ship \
                 the orchestration protocol",
                path_text(root)
            ),
        )
        .with_evidence(evidence(vec![
            ("reason", string("no_protocol")),
            ("operation", string("review recorder")),
        ]))
        .into());
    }
    // `run` holds them to the record.
    protocol::script_set(root, &managed, false)
}

fn digest_refusal(
    expected: Option<&Digests>,
    actual: &Digests,
    since: &str,
) -> Option<RecorderResult> {
    let expected = expected?;
    let keys: BTreeSet<_> = expected.keys().chain(actual.keys()).collect();
    let changed: Vec<_> = keys
        .into_iter()
        .filter(|key| expected.get(*key) != actual.get(*key))
        .map(String::as_str)
        .collect();
    if changed.is_empty() {
        return None;
    }
    let message = format!(
        "the Workflow scripts changed since {since} ({}); nothing was written",
        changed.join(", ")
    );
    Some(refusal(
        "workflow_release_changed",
        Some("WorkflowReleaseChangedError"),
        message,
        evidence(vec![(
            "changed_scripts",
            Value::List(changed.into_iter().map(string).collect()),
        )]),
    ))
}

struct Answer {
    ok: bool,
    values: Vec<(String, Value)>,
}

impl Answer {
    fn result(mut self, extra: Vec<(String, Value)>) -> RecorderResult {
        let mut result = RecorderResult {
            ok: self.ok,
            cause: Value::None,
            workflow_class: Value::None,
            message: Value::None,
            values: extra,
        };
        if self.ok {
            self.values.retain(|(key, _)| key != "ok");
            let mut values = self.values;
            for (key, value) in result.values {
                if let Some((_, existing)) = values.iter_mut().find(|(name, _)| *name == key) {
                    *existing = value;
                } else {
                    values.push((key, value));
                }
            }
            result.values = values;
        } else {
            let answer = Value::Dict(self.values);
            let field = |key| answer.get(key).cloned().unwrap_or(Value::None);
            result.cause = field("cause");
            result.workflow_class = field("class");
            result.message = field("message");
        }
        result
    }
}

fn parse_answer(stdout: &[u8]) -> std::result::Result<Answer, String> {
    let invalid = |problem| format!("stdout is not JSON ({problem})");
    let stdout = decode_utf8_strict(stdout).map_err(|error| invalid(error.to_string()))?;
    let document = loads(&stdout).map_err(|error| invalid(error.to_string()))?;
    if let Some(Value::Bool(ok)) = document.get("ok") {
        let ok = *ok;
        if let Value::Dict(values) = document {
            return Ok(Answer { ok, values });
        }
    }
    Err("stdout is not a JSON object with a boolean ok".to_owned())
}

fn run(
    root: &Path,
    mut scripts: ScriptSet,
    operation: &str,
    work_item_id: &str,
    args: &[OsString],
    options: Options<'_>,
) -> Result<Answer> {
    let query = format!("review recorder {operation}");
    let mut context = Context::new(vec![
        ("release", Value::None),
        ("query", string(&query)),
        ("work_item_id", string(work_item_id)),
        ("operation", string(operation)),
        ("cwd", string(path_text(root))),
        ("argv", Value::None),
        ("returncode", Value::None),
        ("stdout_tail", string("")),
        ("stderr_tail", string("")),
    ]);
    protocol::require_recorded(&protocol::read_managed(root)?, &scripts)?;
    let driver = driver_source().into_bytes();
    if let Some((_, source)) = scripts
        .sources
        .iter_mut()
        .find(|(key, _)| key == DRIVER_KEY)
    {
        *source = driver;
    } else {
        scripts.sources.push((DRIVER_KEY.to_owned(), driver));
    }
    let argv: Vec<_> = std::iter::once(operation.into())
        .chain(args.iter().cloned())
        .collect();
    let completed = workflow_contract::run_in_private_copy(
        root,
        &scripts.sources,
        DRIVER_KEY,
        &argv,
        options
            .timeout
            .unwrap_or_else(workflow_contract::query_timeout_seconds),
        &mut context,
        PrivateRun {
            real_index: matches!(operation, "record" | "commit_pending"),
            ..PrivateRun::default()
        },
        options.interrupts,
    )?;
    let (reason, problem) = if completed.returncode != 0 {
        (
            "query_failed",
            format!("the driver exited {}", completed.returncode),
        )
    } else {
        match parse_answer(&completed.stdout) {
            Ok(answer) => return Ok(answer),
            Err(problem) => ("query_output_invalid", problem),
        }
    };
    let message = format!(
        "{query} for {} gave no answer the Controller may use: {problem}",
        py_repr_str(work_item_id)
    );
    Err(context
        .error(message, reason, vec![("problem", string(problem))])
        .into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn driver_causes_are_named_and_unique() {
        let causes: BTreeSet<_> = CAUSES.into_iter().collect();
        assert_eq!(causes.len(), CAUSES.len());
        for word in DRIVER_SOURCE.split('"') {
            if word.starts_with("recorder_") || word == "workflow_refused" {
                assert!(causes.contains(word), "{word}");
            }
        }
    }

    #[test]
    fn non_stale_refusals_keep_the_error_and_evidence_order() {
        for value in [
            None,
            Some(Value::None),
            Some(Value::Bool(false)),
            Some(Value::int(0)),
            Some(string("")),
            Some(Value::List(vec![])),
            Some(Value::Dict(vec![])),
            Some(Value::Dict(evidence(vec![(
                "code",
                string("unknown_work_item"),
            )]))),
        ] {
            let mut fields = evidence(vec![("z", string("first"))]);
            if let Some(value) = value {
                fields.push(("refusal".to_owned(), value));
            }
            fields.push(("a".to_owned(), string("last")));
            let kind = ErrorKind::WorkflowQueryError;
            let error = ControllerError::new(kind, "boom").with_evidence(fields.clone());
            let Err(QueryError::Refused(error)) = record_refusal(error.into()) else {
                panic!("expected the original refusal");
            };
            assert_eq!(error.kind, kind);
            assert_eq!(error.message, "boom");
            assert_eq!(error.evidence, fields);
        }
    }

    #[test]
    fn truthy_non_dict_refusal_raises_the_attribute_error() {
        let value = Value::List(vec![string("stale_decision")]);
        let error = ControllerError::new(ErrorKind::WorkflowQueryError, "boom")
            .with_evidence(evidence(vec![("refusal", value)]));
        let Err(QueryError::Raised(error)) = record_refusal(error.into()) else {
            panic!("expected an attribute error");
        };
        assert_eq!(error.class(), "AttributeError");
        assert_eq!(error.message(), "'list' object has no attribute 'get'");
    }
}
