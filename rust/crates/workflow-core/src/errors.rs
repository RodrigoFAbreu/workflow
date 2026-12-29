//! The exception model of `workflow_state.py` (port slice 3a, D-005).
//!
//! The table holds 274 named exception classes: the 267 of the public namespace of
//! `workflow_state` (211 defined there, the rest imported from `workflow_fingerprint` and
//! `workflow_gate_policy`) and the 7 of `workflow_forge` (which `workflow_gate_policy`
//! imports and `workflow_state` imports inside functions), plus Python's builtin tree for the builtins the port raises. Rust has one error type,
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

use crate::exception_table::{BUILTIN_EXCEPTION_CLASSES, EXCEPTION_CLASSES};

/// A structured attribute of a custom exception class.
#[derive(Debug, Clone, PartialEq)]
pub enum Attr {
    Str(String),
    OptStr(Option<String>),
    /// A dict such as `.evidence`, key order preserved.
    Json(Value),
    StrList(Vec<String>),
}

/// The attribute that marks a refusal of the port's JSON domain ([`WorkflowError::domain_refusal`]):
/// a `ValueError` for what Python reads or writes (a lone surrogate, as an escape or as encoded
/// bytes, D-006; a float, D-007; more than 127 levels to write, D-008; more than 1,000 to read,
/// D-011). Its value is the decision id when the refusal names one. Python raised nothing there,
/// so an `except Exception` that turns Python's exceptions into a value must let it through.
pub const DOMAIN_REFUSAL: &str = "__parity_domain_refusal__";

/// The attribute [`WorkflowError::with_args_repr`] sets: the text between the parentheses of
/// `repr(exc)`.
pub const ARGS_REPR: &str = "__args_repr__";

/// A Python exception raised by `workflow_state.py` (or, for the few raw
/// builtins the reader can surface, a builtin class name; see [`WorkflowError::builtin`]).
#[derive(Debug, Clone, PartialEq)]
pub struct WorkflowError {
    class: &'static str,
    message: String,
    attrs: Vec<(&'static str, Attr)>,
}

/// The parent of a workflow or builtin exception class, `None` for an
/// unknown class and for `BaseException`. A workflow root class has the
/// parent `"Exception"`.
pub fn parent_of(class: &str) -> Option<&'static str> {
    EXCEPTION_CLASSES
        .iter()
        .chain(BUILTIN_EXCEPTION_CLASSES.iter())
        .find(|(n, _, _)| *n == class)
        .map(|(_, p, _)| *p)
        .filter(|p| !p.is_empty())
}

/// True when `class` is one of the 274 workflow exception classes.
pub fn is_workflow_class(class: &str) -> bool {
    EXCEPTION_CLASSES.iter().any(|(n, _, _)| *n == class)
}

/// True when `class` is a builtin exception class of the table (`OSError`, `ValueError`, ...).
pub fn is_builtin_class(class: &str) -> bool {
    BUILTIN_EXCEPTION_CLASSES
        .iter()
        .any(|(n, _, _)| *n == class)
}

/// The class and its ancestors up to and including `"BaseException"`, nearest
/// first. A class that is in neither table yields just itself.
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

impl From<crate::programs::Unresolved> for WorkflowError {
    fn from(error: crate::programs::Unresolved) -> Self {
        let error = crate::git::GitError::from(error);
        WorkflowError::builtin(error.class_name(), error.to_string())
    }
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
        debug_assert!(
            is_builtin_class(class),
            "{class} is not in the builtin exception table"
        );
        WorkflowError {
            class,
            message: message.into(),
            attrs: Vec::new(),
        }
    }

    /// The `ValueError` the port raises for what Python reads or writes: the reader's or the
    /// canonical writer's refusal of its JSON domain, marked by [`DOMAIN_REFUSAL`].
    pub fn domain_refusal(decision: &str, message: impl Into<String>) -> Self {
        let mut e = Self::builtin("ValueError", message);
        e.set_attr(DOMAIN_REFUSAL, Attr::Str(decision.to_owned()));
        e
    }

    /// A refusal of the port's JSON domain ([`WorkflowError::domain_refusal`]).
    pub fn is_domain_refusal(&self) -> bool {
        self.attr(DOMAIN_REFUSAL).is_some()
    }

    /// A [`crate::json::JsonError`] as the `ValueError` its callers raise: a refusal of the
    /// domain is marked, any other error (a syntax error, the integer digit limit) is not.
    pub fn from_json_error(e: &crate::json::JsonError) -> Self {
        match e.domain_refusal() {
            Some(decision) => Self::domain_refusal(decision, e.to_string()),
            None => Self::builtin("ValueError", e.to_string()),
        }
    }

    /// A [`crate::pyjson::LoadsError`] as the exception `json.loads` raises: `JSONDecodeError`,
    /// `ValueError`, or the marked `ValueError` of a refusal of the domain.
    pub fn from_loads_error(e: &crate::pyjson::LoadsError) -> Self {
        use crate::pyjson::LoadsError;
        match e {
            LoadsError::Decode(m) => Self::builtin("JSONDecodeError", m.clone()),
            LoadsError::Value(m) => Self::builtin("ValueError", m.clone()),
            LoadsError::OutOfDomain(m) => Self::domain_refusal("", m.clone()),
        }
    }

    /// An exception class of the standard library that is neither a builtin nor a
    /// Workflow class (`shutil.Error` is `Error`, `shutil.SpecialFileError` ...): only
    /// the name and the text matter to the callers.
    pub fn stdlib(class: &'static str, message: impl Into<String>) -> Self {
        WorkflowError {
            class,
            message: message.into(),
            attrs: Vec::new(),
        }
    }

    fn build(class: &str, message: String, mut attrs: Vec<(&'static str, Attr)>) -> Self {
        let class = EXCEPTION_CLASSES
            .iter()
            .find(|(n, _, _)| *n == class)
            .map(|(n, _, _)| *n)
            .unwrap_or_else(|| panic!("{class} is not a workflow_state.py exception class"));
        // `LifecycleRefusalError.__init__` always sets `self.evidence = evidence or {}`.
        if is_a(class, "LifecycleRefusalError") && !attrs.iter().any(|(n, _)| *n == "evidence") {
            attrs.push(("evidence", Attr::Json(Value::Object(Map::new()))));
        }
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
    /// The exception with `repr(exc)`'s argument list given (the `args` Python raised it with,
    /// when they are not just the message: `InvalidWorkItemIdError(5)`, a decode error's five
    /// arguments); [`crate::wferr::Error::py_repr`] reads it.
    pub fn with_args_repr(mut self, args: String) -> Self {
        self.set_attr(ARGS_REPR, Attr::Str(args));
        self
    }

    pub fn attr(&self, name: &str) -> Option<&Attr> {
        self.attrs.iter().find(|(n, _)| *n == name).map(|(_, a)| a)
    }

    /// `exc.<name> = value`: replaces the attribute or adds it (a Python exception takes any
    /// attribute; step 5b's `_attach_ownership_evidence` sets `ownership_evidence`).
    pub fn set_attr(&mut self, name: &'static str, attr: Attr) {
        match self.attrs.iter_mut().find(|(n, _)| *n == name) {
            Some(slot) => slot.1 = attr,
            None => self.attrs.push((name, attr)),
        }
    }

    /// A structured attribute by name, for in-place edits (`exc.ownership_evidence[k] = v`).
    pub fn attr_mut(&mut self, name: &str) -> Option<&mut Attr> {
        self.attrs
            .iter_mut()
            .find(|(n, _)| *n == name)
            .map(|(_, a)| a)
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

    /// `NoCheckpointReadyError(message, checkpoint_id=<any registry id>)`: the structured attribute
    /// keeps the id as the registry wrote it (an `int` stays an `int`).
    pub fn no_checkpoint_ready_with_id(message: impl Into<String>, checkpoint_id: Value) -> Self {
        Self::build(
            "NoCheckpointReadyError",
            message.into(),
            vec![("checkpoint_id", Attr::Json(checkpoint_id))],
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

    /// `IncompleteCheckpointsForSelfReviewError(message, outstanding_checkpoint_id=<any registry
    /// id>)`: the attribute keeps the id as the registry wrote it (an `int` stays an `int`).
    pub fn incomplete_checkpoints_for_self_review_with_id(
        message: impl Into<String>,
        outstanding_checkpoint_id: Value,
    ) -> Self {
        Self::build(
            "IncompleteCheckpointsForSelfReviewError",
            message.into(),
            vec![(
                "outstanding_checkpoint_id",
                Attr::Json(outstanding_checkpoint_id),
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

    /// `UnclassifiedPathError(message, path=None, stage=None)` of `workflow_fingerprint`.
    pub fn unclassified_path(
        message: impl Into<String>,
        path: Option<String>,
        stage: Option<String>,
    ) -> Self {
        Self::build(
            "UnclassifiedPathError",
            message.into(),
            vec![("path", Attr::OptStr(path)), ("stage", Attr::OptStr(stage))],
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

    /// `workflow_gate_policy.EvidenceRefusedError(code, message)`: the text is
    /// `f"{code}: {message}"` and `code` is an attribute.
    pub fn evidence_refused(code: impl Into<String>, message: impl AsRef<str>) -> Self {
        let code = code.into();
        let text = format!("{code}: {}", message.as_ref());
        Self::build(
            "EvidenceRefusedError",
            text,
            vec![("code", Attr::Str(code))],
        )
    }

    /// An `EvidenceRefusedError` whose `str()` is exactly `text` and whose `code` is `code`
    /// (the parity shim's canned refusal, built without `__init__`).
    pub fn evidence_refused_text(code: impl Into<String>, text: impl Into<String>) -> Self {
        Self::build(
            "EvidenceRefusedError",
            text.into(),
            vec![("code", Attr::Str(code.into()))],
        )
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

impl WorkflowError {
    /// `workflow_gate_policy.InvalidGatePolicyError(errors)`: `errors` copied, the message their
    /// `"; "` join.
    pub fn invalid_gate_policy(errors: Vec<String>) -> Self {
        Self::build(
            "InvalidGatePolicyError",
            errors.join("; "),
            vec![("errors", Attr::StrList(errors))],
        )
    }

    /// `workflow_gate_policy.GatePolicyFieldsChangedError(failures)`: each failure is
    /// `(field, commit, reason)`; the message joins `"{field} at {commit}: {reason}"` with
    /// `"; "`, and `failures` keeps the dicts.
    pub fn gate_policy_fields_changed(failures: &[(String, String, String)]) -> Self {
        let message = failures
            .iter()
            .map(|(field, commit, reason)| format!("{field} at {commit}: {reason}"))
            .collect::<Vec<_>>()
            .join("; ");
        let dicts = failures
            .iter()
            .map(|(field, commit, reason)| {
                serde_json::json!({"field": field, "commit": commit, "reason": reason})
            })
            .collect();
        Self::build(
            "GatePolicyFieldsChangedError",
            message,
            vec![("failures", Attr::Json(Value::Array(dicts)))],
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
