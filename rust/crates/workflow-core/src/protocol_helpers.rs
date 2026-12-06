//! Slice P2 of the protocol port: the pure helpers and the exception domain of
//! `workflow_protocol.py` (Workflow 2.29.19).
//!
//! `ProtocolError` and the three functions that classify an exception (`is_workflow_exception`,
//! `code_for_workflow_exception`, `native_of`); the state helpers `work_item_of`,
//! `state_identity` and `basis` with `head_commit` (the one function here that runs git, through
//! the [`GitRunner`] seam, unhardened as the Python is); the snapshot's review-round fields
//! (`_plan_review_round`, `_current_review_stage`, `_role_round`, `_review_round`); and the small
//! request helpers `_is_hex`, `_invalid_request`, `_check_result_kind`, `_evidence_input` and
//! `_utc_now` (the [`Clock`] seam).
//!
//! Arguments are decoded JSON values, because they come from a hand-edited state or input file
//! (D-011): a value of the wrong type is CPython 3.14's own exception, through `pyfmt::ops`.

use std::path::Path;

use serde_json::{Map, Value};

use crate::clock::Clock;
use crate::constants as c;
use crate::errors::{is_workflow_class, WorkflowError};
use crate::fingerprint_manifest::is_hex_lower;
use crate::git::{subprocess_run, Captured, CwdRepr, GitEnv, GitError, GitRunner, SubprocessCall};
use crate::protocol_catalogue::EXTERNAL_RESULT_KINDS;
use crate::protocol_constants as k;
use crate::pure_state::amendment::canonical_json_bytes;
use crate::pure_state::review_counts::review_round_counts_errors;
use crate::pure_state::validate_leaf::is_plain_int;
use crate::pyconst::Lit;
use crate::pyfmt::digest::sha256_hex;
use crate::pyfmt::ops::{py_get, py_in, py_items, py_lt, PySet};
use crate::pyfmt::{
    conv::py_getitem, py_eq, py_repr_list, py_repr_value, py_strip, py_truthy, py_type_name,
};
use crate::pyjson;
use crate::wferr::Error;

/// `ProtocolError(code, message, native=None)`: a refusal with a stable code. `str(exc)` is the
/// message; `native` is the Workflow exception behind it, or `None`.
#[derive(Debug, Clone, PartialEq)]
pub struct ProtocolError {
    pub code: String,
    pub message: String,
    pub native: Option<Box<Error>>,
}

impl ProtocolError {
    /// `ProtocolError(code, message, native)`.
    pub fn new(code: impl Into<String>, message: impl Into<String>, native: Option<Error>) -> Self {
        ProtocolError {
            code: code.into(),
            message: message.into(),
            native: native.map(Box::new),
        }
    }

    /// `type(exc).__name__`.
    pub fn class_name(&self) -> &'static str {
        "ProtocolError"
    }
}

impl std::fmt::Display for ProtocolError {
    /// `str(exc)`: the message (the one argument of `Exception.__init__`).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ProtocolError {}

/// What a protocol function raises: a [`ProtocolError`] or any other exception (a Workflow
/// exception, a builtin, the git seam's).
#[derive(Debug, Clone, PartialEq)]
pub enum Raised {
    Protocol(ProtocolError),
    Native(Error),
}

impl Raised {
    /// `type(exc).__name__`.
    pub fn class_name(&self) -> &str {
        match self {
            Raised::Protocol(p) => p.class_name(),
            Raised::Native(e) => e.class_name(),
        }
    }

    /// `str(exc)`.
    pub fn message(&self) -> String {
        match self {
            Raised::Protocol(p) => p.message.clone(),
            Raised::Native(e) => e.message(),
        }
    }
}

impl std::fmt::Display for Raised {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for Raised {}

impl From<ProtocolError> for Raised {
    fn from(e: ProtocolError) -> Self {
        Raised::Protocol(e)
    }
}

impl From<Error> for Raised {
    fn from(e: Error) -> Self {
        Raised::Native(e)
    }
}

impl From<WorkflowError> for Raised {
    fn from(e: WorkflowError) -> Self {
        Raised::Native(Error::Workflow(e))
    }
}

impl From<GitError> for Raised {
    fn from(e: GitError) -> Self {
        Raised::Native(Error::Git(e))
    }
}

// ---------------------------------------------------------------------------------------------
// The Workflow exception domain
// ---------------------------------------------------------------------------------------------

/// `is_workflow_exception(exc)` for an exception that is not a `ProtocolError`: an instance of a
/// class whose `__module__` is `workflow_state`, `workflow_fingerprint`, `workflow_gate_policy` or
/// `workflow_forge`, which are exactly the classes of the exception table. A carried error is its
/// inner error's class; the git seam's errors (`subprocess`, `OSError`, ...) never are.
pub fn is_workflow_error(exc: &Error) -> bool {
    match exc {
        Error::Workflow(w) => is_workflow_class(w.class()),
        Error::Carried(inner, _) => is_workflow_error(inner),
        Error::Git(_) => false,
    }
}

/// `is_workflow_exception(exc)`: a `ProtocolError` is `workflow_protocol`'s own class, never one.
pub fn is_workflow_exception(exc: &Raised) -> bool {
    match exc {
        Raised::Protocol(_) => false,
        Raised::Native(e) => is_workflow_error(e),
    }
}

/// `code_for_workflow_exception(exc)`: `WORKFLOW_EXCEPTION_CODES.get(type(exc).__name__,
/// "refused")`.
pub fn code_for_workflow_exception(class_name: &str) -> &'static str {
    let Lit::Map(entries) = k::WORKFLOW_EXCEPTION_CODES else {
        unreachable!("WORKFLOW_EXCEPTION_CODES is a dict")
    };
    entries
        .iter()
        .find_map(|(key, code)| match (key, code) {
            (Lit::Str(name), Lit::Str(code)) if *name == class_name => Some(*code),
            _ => None,
        })
        .unwrap_or("refused")
}

/// `native_of(exc)` of an exception given by its class name and `str()`: `None` for `None`, else
/// `{"exception": type(exc).__name__, "message": str(exc)}`.
pub fn native_of(exc: Option<(&str, String)>) -> Value {
    match exc {
        None => Value::Null,
        Some((class, message)) => {
            let mut out = Map::new();
            out.insert("exception".to_owned(), Value::String(class.to_owned()));
            out.insert("message".to_owned(), Value::String(message));
            Value::Object(out)
        }
    }
}

/// `native_of(exc)` of a raised exception.
pub fn native_of_raised(exc: Option<&Raised>) -> Value {
    native_of(exc.map(|e| (e.class_name(), e.message())))
}

/// `native_of(exc)` of a non-protocol exception (a `ProtocolError`'s `native`).
pub fn native_of_error(exc: Option<&Error>) -> Value {
    native_of(exc.map(|e| (e.class_name(), e.message())))
}

// ---------------------------------------------------------------------------------------------
// The work item, its identity and the decision basis
// ---------------------------------------------------------------------------------------------

/// `work_item_of(state, work_item_id)`: `(state.get("work_items") or {})[work_item_id]`, a
/// `ProtocolError("unknown_work_item")` when the id is not in it.
pub fn work_item_of(state: &Value, work_item_id: &Value) -> Result<Value, Raised> {
    let empty = Value::Object(Map::new());
    let work_items = match py_get(state, "work_items")? {
        Some(v) if py_truthy(v) => v,
        _ => &empty,
    };
    if !py_in(work_item_id, work_items)? {
        return Err(ProtocolError::new(
            "unknown_work_item",
            format!("no work item {} in work_items", py_repr_value(work_item_id)),
            None,
        )
        .into());
    }
    Ok(py_getitem(work_items, work_item_id)?)
}

/// `state_identity(work_item_id, state)`: the SHA-256 of the canonical JSON of
/// `{schema_version, work_item_id, work_item}` (`_canonical_json_bytes`, sorted keys, compact).
pub fn state_identity(work_item_id: &Value, state: &Value) -> Result<String, Raised> {
    let schema_version = py_get(state, "schema_version")?
        .cloned()
        .unwrap_or(Value::Null);
    let work_items = py_getitem(state, &Value::String("work_items".to_owned()))?;
    let work_item = py_getitem(&work_items, work_item_id)?;
    let mut doc = Map::new();
    doc.insert("schema_version".to_owned(), schema_version);
    doc.insert("work_item_id".to_owned(), work_item_id.clone());
    doc.insert("work_item".to_owned(), work_item);
    Ok(sha256_hex(&canonical_json_bytes(&Value::Object(doc))?))
}

/// `head_commit(repo_root)`: `git rev-parse --verify --quiet HEAD^{commit}` in `repo_root`
/// (inherited environment, no hardening, text mode, no `check`); the stripped stdout when it
/// exits 0, else `None`.
pub fn head_commit(git: &dyn GitRunner, repo_root: &Path) -> Result<Option<String>, Error> {
    let call = SubprocessCall {
        argv: ["git", "rev-parse", "--verify", "--quiet", "HEAD^{commit}"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect(),
        cwd: Some((repo_root.to_path_buf(), CwdRepr::Path)),
        env: GitEnv::Inherit,
        input: None,
        text: true,
        check: false,
        timeout: None,
    };
    let done = subprocess_run(git, &call)?;
    if done.returncode != 0 {
        return Ok(None);
    }
    Ok(Some(match done.stdout {
        Captured::Text(s) => py_strip(&s).to_owned(),
        Captured::Bytes(_) => unreachable!("text mode"),
    }))
}

/// `basis(repo_root, state, work_item_id)`: the decision basis of a response about a work item.
/// Built in the dict display's order: the item, its `state_revision`, `state_identity`, its
/// `phase`, the head commit, then the checkpoints' statuses sorted by id.
pub fn basis(
    git: &dyn GitRunner,
    repo_root: &Path,
    state: &Value,
    work_item_id: &Value,
) -> Result<Value, Raised> {
    let work_items = py_getitem(state, &Value::String("work_items".to_owned()))?;
    let work_item = py_getitem(&work_items, work_item_id)?;
    let state_revision = py_get(&work_item, "state_revision")?
        .cloned()
        .unwrap_or(Value::Null);
    let identity = state_identity(work_item_id, state)?;
    let phase = py_get(&work_item, "phase")?.cloned().unwrap_or(Value::Null);
    let head = head_commit(git, repo_root)?;
    let empty = Value::Object(Map::new());
    let checkpoints = match py_get(&work_item, "checkpoints")? {
        Some(v) if py_truthy(v) => v,
        _ => &empty,
    };
    let mut items = py_items(checkpoints)?;
    // `sorted(d.items())`: the keys are distinct `str`s, so the entries are never compared.
    items.sort_by(|a, b| a.0.cmp(b.0));
    let mut statuses = Map::new();
    for (checkpoint_id, entry) in items {
        let status = py_get(entry, "status")?.cloned().unwrap_or(Value::Null);
        statuses.insert(checkpoint_id.clone(), status);
    }
    let mut out = Map::new();
    out.insert("work_item_id".to_owned(), work_item_id.clone());
    out.insert("state_revision".to_owned(), state_revision);
    out.insert("state_identity".to_owned(), Value::String(identity));
    out.insert("phase".to_owned(), phase);
    out.insert("head".to_owned(), head.map_or(Value::Null, Value::String));
    out.insert("checkpoints".to_owned(), Value::Object(statuses));
    Ok(Value::Object(out))
}

// ---------------------------------------------------------------------------------------------
// The snapshot's review rounds
// ---------------------------------------------------------------------------------------------

/// `_plan_review_round(work_item)`: `review_round.plan`, `C + B` when the consumed-content history
/// is complete (shown by shape) and `C + B >= 1`, else `None`.
pub fn plan_review_round(work_item: &Value) -> Result<Value, WorkflowError> {
    let record = py_get(work_item, "plan_review_binding")?.filter(|r| r.is_object());
    let consumed = match record {
        Some(r) => py_get(r, "consumed")?.cloned().unwrap_or(Value::Null),
        None => Value::Null,
    };
    let listed = py_get(work_item, c::CONSUMED_PLAN_REVIEW_CONTENT_IDS_KEY)?
        .cloned()
        .unwrap_or(Value::Null);
    let mut history = match &listed {
        Value::Array(items) => PySet::of(items)?,
        _ => PySet::new(),
    };
    let slot_id = match &consumed {
        Value::Object(_) => py_get(&consumed, "review_content_id")?
            .cloned()
            .unwrap_or(Value::Null),
        _ => Value::Null,
    };
    if slot_id.is_string() {
        history.add(&slot_id)?;
    }
    let complete = if consumed.is_null() && history.is_empty() {
        true
    } else if consumed.is_object() && listed.is_array() && slot_id.is_string() {
        let revision = py_get(&consumed, "plan_revision")?
            .cloned()
            .unwrap_or(Value::Null);
        py_in(&slot_id, &listed)?
            && is_plain_int(&revision)
            && !py_lt(&Value::from(history.len()), &revision)?
    } else {
        false
    };
    if !complete {
        return Ok(Value::Null);
    }
    let bound = match record {
        Some(r) => {
            let status = py_get(r, "status")?.cloned().unwrap_or(Value::Null);
            [
                c::PLAN_REVIEW_BINDING_PUBLISHED,
                c::PLAN_REVIEW_BINDING_BOUND,
            ]
            .iter()
            .any(|s| py_eq(&status, &Value::String((*s).to_owned())))
        }
        None => false,
    };
    let total = history.len() + usize::from(bound);
    Ok(if total >= 1 {
        Value::from(total)
    } else {
        Value::Null
    })
}

fn is_str(v: &Value, s: &str) -> bool {
    py_eq(v, &Value::String(s.to_owned()))
}

/// `_current_review_stage(phase, gv)`: `review_round.current`, the review stage the phase waits
/// for (`==` only, so a value of any type is simply not a phase).
pub fn current_review_stage(phase: &Value, gv: &Value) -> Option<&'static str> {
    if is_str(phase, "AWAITING_LOCAL_PLAN_REVIEW") {
        return Some("plan_local");
    }
    if is_str(phase, "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW")
        || (is_str(phase, "AWAITING_EXTERNAL_PLAN_REVIEW") && is_str(gv, "1"))
    {
        return Some("plan_external");
    }
    if is_str(phase, "AWAITING_LOCAL_IMPLEMENTATION_REVIEW") {
        return Some("implementation_local");
    }
    if is_str(phase, "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW")
        || (is_str(phase, "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW") && !is_str(gv, "2.2"))
    {
        return Some("implementation_external");
    }
    None
}

/// `_role_round(work_item, stage, role)`: one persisted per-role round count, `None` for an
/// absent key, a `null` stage or any malformed value. `work_item` must be a dict; a `stage` or
/// `role` outside a well-formed value's keys is `KeyError`.
pub fn role_round(work_item: &Value, stage: &Value, role: &Value) -> Result<Value, WorkflowError> {
    let counts = py_get(work_item, c::REVIEW_ROUND_COUNTS_KEY)?
        .cloned()
        .unwrap_or(Value::Null);
    if !review_round_counts_errors(&counts).is_empty() {
        return Ok(Value::Null);
    }
    let pair = py_getitem(&counts, stage)?;
    if pair.is_null() {
        return Ok(Value::Null);
    }
    py_getitem(&pair, role)
}

/// `_review_round(work_item, phase, gv)`: the snapshot's `review_round`, its seven fields in the
/// dict display's order.
pub fn review_round(work_item: &Value, phase: &Value, gv: &Value) -> Result<Value, WorkflowError> {
    let s = |text: &str| Value::String(text.to_owned());
    let mut out = Map::new();
    out.insert("plan".to_owned(), plan_review_round(work_item)?);
    out.insert(
        "implementation".to_owned(),
        py_get(work_item, "implementation_revision")?
            .cloned()
            .unwrap_or(Value::Null),
    );
    out.insert(
        "current".to_owned(),
        current_review_stage(phase, gv).map_or(Value::Null, s),
    );
    for (key, stage, role) in [
        ("plan_local", "plan", "local"),
        ("plan_external", "plan", "external"),
        ("implementation_local", "implementation", "local"),
        ("implementation_external", "implementation", "external"),
    ] {
        out.insert(key.to_owned(), role_round(work_item, &s(stage), &s(role))?);
    }
    Ok(Value::Object(out))
}

// ---------------------------------------------------------------------------------------------
// Request helpers
// ---------------------------------------------------------------------------------------------

/// `_is_hex(value, length)`: a `str` of exactly `length` characters from `0-9a-f` (`len(value)
/// == length`, so `True` is the length 1 and a length of another type is never equal).
pub fn is_hex(value: &Value, length: &Value) -> bool {
    let Value::String(s) = value else {
        return false;
    };
    let n = s.chars().count();
    py_eq(&Value::from(n), length) && is_hex_lower(s, n)
}

/// `_invalid_request(message)`: the `invalid_request` refusal of a decision file
/// (`f"...: {message}"`, the `str` of the message).
pub fn invalid_request(message: &str) -> ProtocolError {
    ProtocolError::new(
        "invalid_request",
        format!("the decision is not a well-formed automatic next-action result: {message}"),
        None,
    )
}

/// `_check_result_kind(kind)`: a reserved kind is `unsupported_result_kind` (`kind in
/// RESERVED_RESULT_KINDS`, a tuple: `==`, nothing hashed; empty in 2.29.19), a kind that is not a
/// key of `EXTERNAL_RESULT_KIND_STAGES` (the kind is hashed) `invalid_request`.
pub fn check_result_kind(kind: &Value) -> Result<(), Raised> {
    if k::RESERVED_RESULT_KINDS.iter().any(|r| is_str(kind, r)) {
        return Err(ProtocolError::new(
            "unsupported_result_kind",
            format!(
                "{} is reserved for a later protocol version",
                py_repr_value(kind)
            ),
            None,
        )
        .into());
    }
    if !py_in(kind, &k::EXTERNAL_RESULT_KIND_STAGES.to_value())? {
        let kinds: Vec<String> = EXTERNAL_RESULT_KINDS
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        return Err(ProtocolError::new(
            "invalid_request",
            format!(
                "unknown result kind {}; the v1 kinds are {}",
                py_repr_value(kind),
                py_repr_list(&kinds)
            ),
            None,
        )
        .into());
    }
    Ok(())
}

/// `_evidence_input(kind, text)`: the JSON object a `functional_evidence` or `pr_review_result`
/// input holds. `text` must be a `str` (`json.loads`'s `TypeError` otherwise); a `ValueError` of
/// the reader (a `JSONDecodeError`, an integer over 4300 digits, and the reader's refusal of a
/// float, `DIV-FLOAT`) is `invalid_request`, and so is a value that is not an object.
pub fn evidence_input(kind: &str, text: &Value) -> Result<Value, Raised> {
    let Value::String(text) = text else {
        return Err(Error::builtin(
            "TypeError",
            format!(
                "the JSON object must be str, bytes or bytearray, not {}",
                py_type_name(text)
            ),
        )
        .into());
    };
    let value = pyjson::loads(text).map_err(|e| {
        ProtocolError::new(
            "invalid_request",
            format!("a {kind} input is a JSON object: {}", e.message()),
            None,
        )
    })?;
    if !value.is_object() {
        return Err(ProtocolError::new(
            "invalid_request",
            format!(
                "a {kind} input is a JSON object, not {}",
                py_type_name(&value)
            ),
            None,
        )
        .into());
    }
    Ok(value)
}

/// `_utc_now()`: `YYYY-MM-DDTHH:MM:SSZ` of the clock.
pub fn utc_now(clock: &dyn Clock) -> String {
    clock.utc_now_stamp()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::FixedClock;
    use crate::git::{FakeGit, GitOutput, RunFailure, SpawnError};
    use serde_json::json;

    #[test]
    fn protocol_error_renders_its_message() {
        let e = ProtocolError::new(
            "refused",
            "no",
            Some(Error::workflow("CorruptJsonError", "x")),
        );
        assert_eq!(e.to_string(), "no");
        assert_eq!(e.class_name(), "ProtocolError");
        let r: Raised = e.into();
        assert_eq!(r.class_name(), "ProtocolError");
        assert!(!is_workflow_exception(&r));
        assert_eq!(
            native_of_raised(Some(&r)),
            json!({"exception": "ProtocolError", "message": "no"})
        );
        assert_eq!(native_of_raised(None), Value::Null);
    }

    #[test]
    fn the_exception_domain_is_the_exception_table() {
        for (class, _, module) in crate::exception_table::EXCEPTION_CLASSES {
            assert!(
                [
                    "workflow_state",
                    "workflow_fingerprint",
                    "workflow_gate_policy",
                    "workflow_forge"
                ]
                .contains(module),
                "{class} is defined in {module}"
            );
            assert!(is_workflow_error(&Error::workflow(class, "m")));
        }
        assert!(!is_workflow_error(&Error::builtin("ValueError", "m")));
        let git = Error::Git(GitError::Runtime("r".into()));
        assert!(!is_workflow_error(&git));
        let carried = crate::wferr::attach(git, "binding", crate::errors::Attr::Str("b".into()));
        assert!(!is_workflow_error(&carried));
        let carried_wf = Error::Carried(
            Box::new(Error::workflow("CorruptJsonError", "m")),
            Box::new(WorkflowError::builtin("Exception", "m")),
        );
        assert!(is_workflow_error(&carried_wf));
    }

    #[test]
    fn codes_follow_the_table() {
        assert_eq!(
            code_for_workflow_exception("InvalidWorkItemIdError"),
            "invalid_request"
        );
        assert_eq!(
            code_for_workflow_exception("FeedbackLayoutUndecidableError"),
            "state_unreadable"
        );
        assert_eq!(
            code_for_workflow_exception("UnknownFeedbackLayoutError"),
            "state_invalid"
        );
        assert_eq!(code_for_workflow_exception("CorruptJsonError"), "refused");
        assert_eq!(code_for_workflow_exception("ProtocolError"), "refused");
    }

    #[test]
    fn head_commit_runs_the_plain_rev_parse() {
        let git = FakeGit::new();
        git.push(Ok(GitOutput::ok(b"abc\n")));
        assert_eq!(
            head_commit(&git, Path::new("r")).unwrap(),
            Some("abc".into())
        );
        let call = &git.calls()[0];
        assert_eq!(
            call.argv(),
            ["git", "rev-parse", "--verify", "--quiet", "HEAD^{commit}"]
        );
        assert_eq!(
            call.cwd.as_ref().map(|p| p.as_os_str().to_owned()),
            Some("r".into())
        );
        assert!(call.env_set.is_empty() && call.env_remove.is_empty());
        assert!(call.stdin.is_none() && call.timeout.is_none());
        git.push(Ok(GitOutput::failed(1, b"")));
        assert_eq!(head_commit(&git, Path::new("r")).unwrap(), None);
        git.push(Err(RunFailure::Spawn(SpawnError {
            errno: 2,
            filename_repr: "PosixPath('r')".into(),
        })));
        let e = head_commit(&git, Path::new("r")).unwrap_err();
        assert_eq!(e.class_name(), "FileNotFoundError");
    }

    #[test]
    fn utc_now_reads_the_clock() {
        assert_eq!(utc_now(&FixedClock(0)), "1970-01-01T00:00:00Z");
    }

    #[test]
    fn is_hex_compares_the_length_with_python_equality() {
        assert!(is_hex(&json!("a"), &json!(true)));
        assert!(is_hex(&json!(""), &json!(0)));
        assert!(!is_hex(&json!("A"), &json!(1)));
        assert!(!is_hex(&json!("é"), &json!(1)));
        assert!(!is_hex(&json!(1), &json!(1)));
    }
}
