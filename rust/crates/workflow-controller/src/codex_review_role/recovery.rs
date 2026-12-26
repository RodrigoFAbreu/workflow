//! The ending of a review whose job was interrupted, abandoned or overtaken by another release.

use std::path::Path;

use workflow_core::errors::WorkflowError;

use super::{
    remove_clone, string, Ending, NOT_RECORDED, OPERATOR_ABANDONED, PREPARING, RECORDED,
    RECORDED_STAGE, RECORDING, RECORD_INTERRUPTED, RECORD_PENDING, RECORD_REFUSED, RELEASE_CHANGED,
    STATE_IDENTITY_CHANGED,
};
use crate::runtime::evidence;
use crate::value::Value;

/// Who asks for the recovery.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecoveryPath {
    Resume,
    Abandon,
    /// The Workflow's release changed under the job.
    Drift,
}

impl RecoveryPath {
    pub const ALL: [RecoveryPath; 3] = [
        RecoveryPath::Resume,
        RecoveryPath::Abandon,
        RecoveryPath::Drift,
    ];

    pub fn name(self) -> &'static str {
        match self {
            RecoveryPath::Resume => "resume",
            RecoveryPath::Abandon => "abandon",
            RecoveryPath::Drift => "drift",
        }
    }
}

/// The recorded block has no stage or no ending that this Controller knows.
#[derive(Clone, Debug)]
pub struct CodexReviewRecoveryError {
    pub message: String,
    pub evidence: Vec<(String, Value)>,
}

impl CodexReviewRecoveryError {
    /// Both the Python class and its `code`.
    pub const CODE: &'static str = "CodexReviewRecoveryError";
}

/// What [`recover`] raises.
#[derive(Clone, Debug)]
pub enum RecoverError {
    Refused(CodexReviewRecoveryError),
    /// Any other Python exception.
    Raised(WorkflowError),
}

impl From<WorkflowError> for RecoverError {
    fn from(error: WorkflowError) -> Self {
        RecoverError::Raised(error)
    }
}

/// The codes that a recorded ending can have.
const RECORDED_CODES: [&str; 5] = [
    RECORDED,
    STATE_IDENTITY_CHANGED,
    RELEASE_CHANGED,
    RECORD_REFUSED,
    RECORD_PENDING,
];

/// The ending of a job whose record has the `codex_review` block `block`. The clone is removed first,
/// whatever the block holds. Nothing is recorded again.
pub fn recover(
    runtime_root: &Path,
    job_id: &str,
    block: &Value,
    path: RecoveryPath,
) -> Result<Ending, RecoverError> {
    let removal_error = remove_clone(runtime_root, job_id);
    let of_block = |key: &str| block.get(key).cloned().unwrap_or(Value::None);
    let stage = of_block("stage");
    let refuse = |message: String| {
        let named = vec![("stage", stage.clone()), ("path", string(path.name()))];
        let evidence = evidence(named);
        RecoverError::Refused(CodexReviewRecoveryError { message, evidence })
    };
    let known = match &stage {
        Value::Str(name) => super::STAGES_IN_ORDER
            .into_iter()
            .find(|known| known == name),
        _ => None,
    };
    let Some(known) = known else {
        let stage = stage.py_repr()?;
        return Err(refuse(format!("unknown codex_review stage {stage}")));
    };
    let mut facts = vec![("stage", stage.clone())];
    if known == RECORDED_STAGE {
        facts.extend(block.get("result").map(|result| ("result", result.clone())));
    }
    facts.extend(removal_error.map(|error| ("clone_removal_error", string(error))));
    let ending = |code, cause, message: Option<&str>| {
        let mut facts = facts.clone();
        facts.extend(message.map(|message| ("message", string(message))));
        Ok(Ending {
            code,
            cause,
            worker: None,
            evidence: evidence(facts),
        })
    };
    match (path, known) {
        (RecoveryPath::Abandon, _) => return ending(OPERATOR_ABANDONED, Value::None, None),
        (RecoveryPath::Drift, _) => return ending(RELEASE_CHANGED, string(RELEASE_CHANGED), None),
        (RecoveryPath::Resume, PREPARING) => {
            let message = "the worker may have run; nothing was recorded, and the next decision \
                           reviews again";
            return ending(NOT_RECORDED, Value::None, Some(message));
        }
        (RecoveryPath::Resume, RECORDING) => {
            let message = "the Workflow's state is the truth, whatever the record did";
            return ending(RECORD_INTERRUPTED, Value::None, Some(message));
        }
        (RecoveryPath::Resume, _) => {}
    }
    let result = of_block("result");
    if result.truthy() && !matches!(result, Value::Dict(_)) {
        let message = format!("'{}' object has no attribute 'get'", result.type_name());
        return Err(WorkflowError::builtin("AttributeError", message).into());
    }
    let of_result = |key: &str| result.get(key).cloned().unwrap_or(Value::None);
    let code = of_result("code");
    let known = match &code {
        Value::Str(name) => RECORDED_CODES.into_iter().find(|known| known == name),
        _ => None,
    };
    let Some(known) = known else {
        let code = code.py_repr()?;
        let message = format!("a recorded codex_review block names no ending ({code})");
        return Err(refuse(message));
    };
    ending(known, of_result("cause"), None)
}
