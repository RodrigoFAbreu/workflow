//! The typed answers of the protocol, read from results that the schema has accepted.
//!
//! An integer and an open list stay a [`Value`]: a later release may put there what this one does
//! not know.

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::py_repr_str;

use super::{Digests, ProtocolError, Res};
use crate::value::Value;

#[derive(Clone, Debug)]
pub struct Refusal {
    pub code: String,
    pub message: String,
    pub retryable: bool,
    pub native: Value,
}

/// One validated answer.
#[derive(Clone, Debug)]
pub struct Envelope {
    /// The whole answer as received.
    pub document: Value,
    pub operation: String,
    pub workflow_release: String,
    pub protocol_version: String,
    /// The result object, or the refusal when `ok` is false.
    pub answer: Result<Value, Refusal>,
    /// The identity of the scripts that answered.
    pub digests: Digests,
}

#[derive(Clone, Debug)]
pub struct Worker {
    pub role: String,
    pub fresh_session: bool,
    pub independent_of: Vec<String>,
    pub user_only: bool,
}

#[derive(Clone, Debug)]
pub struct Action {
    pub id: String,
    pub arguments: Vec<(String, String)>,
    pub invocation: Option<String>,
    pub worker: Worker,
    pub allowed_results: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Basis {
    pub work_item_id: String,
    /// An integer or `None`.
    pub state_revision: Value,
    pub state_identity: String,
    pub phase: String,
    pub head: Option<String>,
    pub checkpoints: Vec<(String, String)>,
}

#[derive(Clone, Debug)]
pub struct Reason {
    pub code: String,
    pub text: String,
    pub remedy: Option<String>,
}

/// The `next-action` result.
#[derive(Clone, Debug)]
pub struct Decision {
    pub row: String,
    pub basis: Option<Basis>,
    pub snapshot: Value,
    pub disposition: String,
    pub action: Option<Action>,
    pub satisfied_by: Option<String>,
    pub alternatives: Vec<Action>,
    pub reason: Reason,
    /// The result as received: the document that `reconcile` later gets.
    pub raw: Value,
}

#[derive(Clone, Debug)]
pub struct Describe {
    pub workflow_release: String,
    pub protocol_version: String,
    pub supported_protocol_majors: Vec<Value>,
    pub supported_governing_versions: Vec<String>,
    pub capabilities: Vec<(String, Vec<Value>)>,
}

#[derive(Clone, Debug)]
pub struct Check {
    pub id: String,
    pub status: String,
    pub detail: String,
}

/// The check statuses that the vendored schema lists.
pub const KNOWN_CHECK_STATUSES: [&str; 4] = ["pass", "warn", "fail", "skip"];

#[derive(Clone, Debug)]
pub struct Verify {
    /// The Workflow's own answer; it is not computed again from the checks.
    pub healthy: bool,
    pub checks: Vec<Check>,
}

impl Verify {
    /// The checks that only warn: shown, never a reason to stop.
    pub fn warnings(&self) -> Vec<&Check> {
        self.checks.iter().filter(|c| c.status == "warn").collect()
    }

    /// The warnings and the checks with a status that is not in the vendored schema.
    pub fn advisories(&self) -> Vec<&Check> {
        let advisory = |check: &&Check| {
            check.status == "warn" || !KNOWN_CHECK_STATUSES.contains(&check.status.as_str())
        };
        self.checks.iter().filter(advisory).collect()
    }
}

#[derive(Clone, Debug)]
pub struct PhaseIdentity {
    pub phase: String,
    pub state_identity: String,
}

/// The `reconcile` result.
#[derive(Clone, Debug)]
pub struct Reconciliation {
    /// The schema's `class`.
    pub outcome: String,
    pub from: Option<PhaseIdentity>,
    pub to: Option<PhaseIdentity>,
    pub evidence: Value,
    /// Code and text.
    pub invalid_reasons: Vec<(String, String)>,
    pub basis: Option<Basis>,
    /// An object or `None`.
    pub next: Value,
    pub raw: Value,
}

/// The `resolve-artifact` result: `path` is relative to the repository root.
#[derive(Clone, Debug)]
pub struct Artifact {
    pub kind: String,
    pub path: Option<String>,
    pub exists: bool,
    pub basis: Option<Basis>,
}

// ---------------------------------------------------------------------------
// Reading. The schema has checked every required field, so the errors below are
// for a field that it leaves open.
// ---------------------------------------------------------------------------

fn type_error(message: String) -> ProtocolError {
    ProtocolError::Raised(WorkflowError::builtin("TypeError", message))
}

/// `raw[key]`
pub(super) fn field<'a>(raw: &'a Value, key: &str) -> Res<&'a Value> {
    raw.get(key)
        .ok_or_else(|| ProtocolError::Raised(WorkflowError::builtin("KeyError", py_repr_str(key))))
}

fn string(value: &Value) -> Res<String> {
    match value {
        Value::Str(text) => Ok(text.clone()),
        other => Err(type_error(format!(
            "expected str, not {}",
            other.type_name()
        ))),
    }
}

pub(super) fn text(raw: &Value, key: &str) -> Res<String> {
    string(field(raw, key)?)
}

pub(super) fn flag(raw: &Value, key: &str) -> Res<bool> {
    match field(raw, key)? {
        Value::Bool(flag) => Ok(*flag),
        other => Err(type_error(format!(
            "expected bool, not {}",
            other.type_name()
        ))),
    }
}

fn optional_text(raw: &Value, key: &str) -> Res<Option<String>> {
    match field(raw, key)? {
        Value::None => Ok(None),
        value => string(value).map(Some),
    }
}

/// `tuple(value)`
fn tuple(value: &Value) -> Res<Vec<Value>> {
    let text = |text: &str| Value::Str(text.to_owned());
    match value {
        Value::List(items) => Ok(items.clone()),
        Value::Str(chars) => Ok(chars.chars().map(|c| text(&c.to_string())).collect()),
        Value::Dict(items) => Ok(items.iter().map(|(key, _)| text(key)).collect()),
        other => Err(type_error(format!(
            "'{}' object is not iterable",
            other.type_name()
        ))),
    }
}

fn items(raw: &Value, key: &str) -> Res<Vec<Value>> {
    tuple(field(raw, key)?)
}

fn strings(raw: &Value, key: &str) -> Res<Vec<String>> {
    items(raw, key)?.iter().map(string).collect()
}

fn pairs(value: &Value) -> Res<Vec<(String, String)>> {
    match value {
        Value::Dict(items) => items
            .iter()
            .map(|(key, value)| Ok((key.clone(), string(value)?)))
            .collect(),
        other => Err(type_error(format!(
            "expected dict, not {}",
            other.type_name()
        ))),
    }
}

/// `None if raw is None else read(raw)`
fn unless_none<T>(raw: Option<&Value>, read: impl Fn(&Value) -> Res<T>) -> Res<Option<T>> {
    raw.filter(|raw| !matches!(raw, Value::None))
        .map(read)
        .transpose()
}

pub(super) fn refusal(error: &Value) -> Res<Refusal> {
    Ok(Refusal {
        code: text(error, "code")?,
        message: text(error, "message")?,
        retryable: flag(error, "retryable")?,
        native: field(error, "native")?.clone(),
    })
}

fn worker(raw: &Value) -> Res<Worker> {
    Ok(Worker {
        role: text(raw, "role")?,
        fresh_session: flag(raw, "fresh_session")?,
        independent_of: strings(raw, "independent_of")?,
        user_only: flag(raw, "user_only")?,
    })
}

fn action(raw: &Value) -> Res<Action> {
    Ok(Action {
        id: text(raw, "id")?,
        arguments: pairs(field(raw, "arguments")?)?,
        invocation: optional_text(raw, "invocation")?,
        worker: worker(field(raw, "worker")?)?,
        allowed_results: strings(raw, "allowed_results")?,
    })
}

pub(super) fn basis(raw: Option<&Value>) -> Res<Option<Basis>> {
    unless_none(raw, |raw| {
        Ok(Basis {
            work_item_id: text(raw, "work_item_id")?,
            state_revision: field(raw, "state_revision")?.clone(),
            state_identity: text(raw, "state_identity")?,
            phase: text(raw, "phase")?,
            head: optional_text(raw, "head")?,
            checkpoints: pairs(field(raw, "checkpoints")?)?,
        })
    })
}

/// The typed `next-action` result of a validated result object.
pub fn parse_decision(result: &Value) -> Res<Decision> {
    let reason = field(result, "reason")?;
    Ok(Decision {
        row: text(result, "row")?,
        basis: basis(result.get("basis"))?,
        snapshot: field(result, "snapshot")?.clone(),
        disposition: text(result, "disposition")?,
        action: unless_none(Some(field(result, "action")?), action)?,
        satisfied_by: optional_text(result, "satisfied_by")?,
        alternatives: items(result, "alternatives")?
            .iter()
            .map(action)
            .collect::<Res<_>>()?,
        reason: Reason {
            code: text(reason, "code")?,
            text: text(reason, "text")?,
            remedy: optional_text(reason, "remedy")?,
        },
        raw: result.clone(),
    })
}

pub(super) fn describe(result: &Value) -> Res<Describe> {
    let Value::Dict(capabilities) = field(result, "capabilities")? else {
        return Err(type_error("expected dict".to_owned()));
    };
    Ok(Describe {
        workflow_release: text(result, "workflow_release")?,
        protocol_version: text(result, "protocol_version")?,
        supported_protocol_majors: items(result, "supported_protocol_majors")?,
        supported_governing_versions: strings(result, "supported_governing_versions")?,
        capabilities: capabilities
            .iter()
            .map(|(name, values)| Ok((name.clone(), tuple(values)?)))
            .collect::<Res<_>>()?,
    })
}

pub(super) fn verify(result: &Value) -> Res<Verify> {
    let check = |raw: &Value| {
        Ok(Check {
            id: text(raw, "id")?,
            status: text(raw, "status")?,
            detail: text(raw, "detail")?,
        })
    };
    Ok(Verify {
        healthy: flag(result, "healthy")?,
        checks: items(result, "checks")?
            .iter()
            .map(check)
            .collect::<Res<_>>()?,
    })
}

pub(super) fn artifact(result: &Value) -> Res<Artifact> {
    Ok(Artifact {
        kind: text(result, "kind")?,
        path: optional_text(result, "path")?,
        exists: flag(result, "exists")?,
        basis: basis(Some(field(result, "basis")?))?,
    })
}

pub(super) fn reconciliation(result: &Value) -> Res<Reconciliation> {
    let phase = |key: &str| {
        unless_none(Some(field(result, key)?), |raw| {
            Ok(PhaseIdentity {
                phase: text(raw, "phase")?,
                state_identity: text(raw, "state_identity")?,
            })
        })
    };
    Ok(Reconciliation {
        outcome: text(result, "class")?,
        from: phase("from")?,
        to: phase("to")?,
        evidence: field(result, "evidence")?.clone(),
        invalid_reasons: items(result, "invalid_reasons")?
            .iter()
            .map(|raw| Ok((text(raw, "code")?, text(raw, "text")?)))
            .collect::<Res<_>>()?,
        basis: basis(Some(field(result, "basis")?))?,
        next: field(result, "next")?.clone(),
        raw: result.clone(),
    })
}
