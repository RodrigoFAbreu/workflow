//! The exception model of `workflow_state.py` (port slice 3a, D-005).
//!
//! Python raises 211 named exception classes. Rust has one error type,
//! [`WorkflowError`], that carries the Python class name (exact), the message
//! (`str(exc)`) and the structured attributes the custom classes define.
//! [`is_a`] reproduces the inheritance tree so a later port of
//! `except FooError:` catches exactly the same subclasses.
//!
//! The 13 classes with their own `__init__` (and `BacklogScriptUnavailableError`'s
//! class attribute) have constructor functions that reproduce the message and
//! attribute construction; no class defines `__str__`. The other classes are
//! bare: a name and a parent, their message built at the raise site.

use std::fmt;

use serde_json::{Map, Value};

use crate::exception_table::EXCEPTION_CLASSES;

/// A structured attribute of a custom exception class.
#[derive(Debug, Clone, PartialEq)]
pub enum Attr {
    Str(String),
    OptStr(Option<String>),
    /// A dict such as `.evidence`, key order preserved.
    Json(Value),
    StrList(Vec<String>),
}

/// A Python exception raised by `workflow_state.py` (or, for the few raw
/// builtins the reader can surface, a builtin class name; see [`WorkflowError::builtin`]).
#[derive(Debug, Clone, PartialEq)]
pub struct WorkflowError {
    class: &'static str,
    message: String,
    attrs: Vec<(&'static str, Attr)>,
}

/// The parent of a workflow exception class, `None` for an unknown class.
/// A root class has the parent `"Exception"`.
pub fn parent_of(class: &str) -> Option<&'static str> {
    EXCEPTION_CLASSES
        .iter()
        .find(|(n, _)| *n == class)
        .map(|(_, p)| *p)
}

/// True when `class` is one of the 211 workflow exception classes.
pub fn is_workflow_class(class: &str) -> bool {
    parent_of(class).is_some()
}

/// The class and its ancestors up to and including `"Exception"`, nearest
/// first. A class that is not a workflow class yields just itself.
pub fn ancestry(class: &str) -> Vec<&str> {
    let mut chain = vec![class];
    let mut cur = class;
    while let Some(p) = parent_of(cur) {
        chain.push(p);
        cur = p;
    }
    chain
}

/// `issubclass(class, ancestor)` over the workflow tree plus `Exception`.
pub fn is_a(class: &str, ancestor: &str) -> bool {
    ancestry(class).contains(&ancestor)
}

impl WorkflowError {
    /// A bare class: `class(message)`. Panics when `class` is not a workflow
    /// exception class (a programming error caught by tests).
    pub fn new(class: &str, message: impl Into<String>) -> Self {
        Self::build(class, message.into(), Vec::new())
    }

    /// A Python builtin exception (`IsADirectoryError`, `ValueError`, ...) as
    /// the reader can surface it. Not part of the workflow tree.
    pub fn builtin(class: &'static str, message: impl Into<String>) -> Self {
        WorkflowError {
            class,
            message: message.into(),
            attrs: Vec::new(),
        }
    }

    fn build(class: &str, message: String, attrs: Vec<(&'static str, Attr)>) -> Self {
        let class = EXCEPTION_CLASSES
            .iter()
            .find(|(n, _)| *n == class)
            .map(|(n, _)| *n)
            .unwrap_or_else(|| panic!("{class} is not a workflow_state.py exception class"));
        WorkflowError {
            class,
            message,
            attrs,
        }
    }

    fn build_under(
        class: &str,
        root: &str,
        message: String,
        attrs: Vec<(&'static str, Attr)>,
    ) -> Self {
        assert!(is_a(class, root), "{class} is not a {root}");
        Self::build(class, message, attrs)
    }

    /// The Python class name.
    pub fn class(&self) -> &'static str {
        self.class
    }

    /// `str(exc)`.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// `isinstance(exc, ancestor)`.
    pub fn is_a(&self, ancestor: &str) -> bool {
        is_a(self.class, ancestor)
    }

    /// A structured attribute by name.
    pub fn attr(&self, name: &str) -> Option<&Attr> {
        self.attrs.iter().find(|(n, _)| *n == name).map(|(_, a)| a)
    }

    /// The text of the parity exception frame: `Class: message`.
    pub fn frame_text(&self) -> String {
        format!("{}: {}", self.class, self.message)
    }

    /// `NoCheckpointReadyError(message, checkpoint_id)`.
    pub fn no_checkpoint_ready(
        message: impl Into<String>,
        checkpoint_id: impl Into<String>,
    ) -> Self {
        Self::build(
            "NoCheckpointReadyError",
            message.into(),
            vec![("checkpoint_id", Attr::Str(checkpoint_id.into()))],
        )
    }

    /// `IncompleteCheckpointsForSelfReviewError(message, outstanding_checkpoint_id=None)`.
    pub fn incomplete_checkpoints_for_self_review(
        message: impl Into<String>,
        outstanding_checkpoint_id: Option<String>,
    ) -> Self {
        Self::build(
            "IncompleteCheckpointsForSelfReviewError",
            message.into(),
            vec![(
                "outstanding_checkpoint_id",
                Attr::OptStr(outstanding_checkpoint_id),
            )],
        )
    }

    /// `CheckpointOriginationUnprovableError(message, evidence=...)`.
    pub fn checkpoint_origination_unprovable(message: impl Into<String>, evidence: Value) -> Self {
        Self::build(
            "CheckpointOriginationUnprovableError",
            message.into(),
            vec![("evidence", Attr::Json(evidence))],
        )
    }

    /// `IdentityReferenceUndecidableError(message, evidence=...)`.
    pub fn identity_reference_undecidable(message: impl Into<String>, evidence: Value) -> Self {
        Self::build(
            "IdentityReferenceUndecidableError",
            message.into(),
            vec![("evidence", Attr::Json(evidence))],
        )
    }

    /// `LifecycleRefusalError` or any of its 12 subclasses:
    /// `Class(message, evidence=None)`; `evidence or {}`, so `None` and an
    /// empty dict both give `{}`.
    pub fn lifecycle_refusal(
        class: &str,
        message: impl Into<String>,
        evidence: Option<Value>,
    ) -> Self {
        let evidence = match evidence {
            Some(Value::Object(m)) if !m.is_empty() => Value::Object(m),
            _ => Value::Object(Map::new()),
        };
        Self::build_under(
            class,
            "LifecycleRefusalError",
            message.into(),
            vec![("evidence", Attr::Json(evidence))],
        )
    }

    /// `BacklogScriptUnavailableError(message)`; its class attribute
    /// `code = "declaration_invalid"` is carried as the attribute `code`.
    pub fn backlog_script_unavailable(message: impl Into<String>) -> Self {
        Self::build(
            "BacklogScriptUnavailableError",
            message.into(),
            vec![("code", Attr::Str("declaration_invalid".to_string()))],
        )
    }

    /// `CompletionPhaseNotReachableError(code, detail)`: message is `detail`.
    pub fn completion_phase_not_reachable(
        code: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        Self::coded(
            "CompletionPhaseNotReachableError",
            code.into(),
            detail.into(),
        )
    }

    /// `AcceptancePreflightError(code, detail)`.
    pub fn acceptance_preflight(code: impl Into<String>, detail: impl Into<String>) -> Self {
        Self::coded("AcceptancePreflightError", code.into(), detail.into())
    }

    /// `FindingsRecordPreflightError(code, detail)`.
    pub fn findings_record_preflight(code: impl Into<String>, detail: impl Into<String>) -> Self {
        Self::coded("FindingsRecordPreflightError", code.into(), detail.into())
    }

    /// `FloorCommitPreflightError(code, detail)`.
    pub fn floor_commit_preflight(code: impl Into<String>, detail: impl Into<String>) -> Self {
        Self::coded("FloorCommitPreflightError", code.into(), detail.into())
    }

    /// `FloorRecoveryRefusedError(code, detail)`.
    pub fn floor_recovery_refused(code: impl Into<String>, detail: impl Into<String>) -> Self {
        Self::coded("FloorRecoveryRefusedError", code.into(), detail.into())
    }

    fn coded(class: &str, code: String, detail: String) -> Self {
        Self::build(class, detail, vec![("code", Attr::Str(code))])
    }

    /// `_AcceptanceCliRefusal(name, message)`: the attribute `name` is the class name to print.
    pub fn acceptance_cli_refusal(name: impl Into<String>, message: impl Into<String>) -> Self {
        Self::build(
            "_AcceptanceCliRefusal",
            message.into(),
            vec![("name", Attr::Str(name.into()))],
        )
    }

    /// `GatePolicyFileInvalidError(message, errors)` or its subclass
    /// `GatePolicyFileUncommittedError`; `errors` is copied (`list(errors)`).
    pub fn gate_policy_file_invalid(
        class: &str,
        message: impl Into<String>,
        errors: Vec<String>,
    ) -> Self {
        Self::build_under(
            class,
            "GatePolicyFileInvalidError",
            message.into(),
            vec![("errors", Attr::StrList(errors))],
        )
    }
}

impl fmt::Display for WorkflowError {
    /// `str(exc)`: the message alone.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for WorkflowError {}
