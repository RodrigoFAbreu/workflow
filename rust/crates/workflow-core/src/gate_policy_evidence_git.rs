//! The evidence half of `workflow_gate_policy.py` that recomputes an identity at a commit (port
//! slice GP-3): the anchor and a head's position against it, the functional-evidence and
//! pull-request-fact ingests, the cause table over a stored fact, the stale-evidence
//! classification, the acceptance evaluation and `evaluate_gate` (`docs/GIT_INVOCATION.md`,
//! "Gate policy (GP-3)").
//!
//! Git runs through GP-2's [`Gp`] context (`_git` exactly as the Python makes it, the caller's
//! caches for `effective_policy`); the identity is `workflow_state.approval_review_content_id`'s
//! implementation branch (slice 3c-4a), recomputed at a commit through the fingerprint functions.
//! `ingest_pr_facts` reads `origin` through the [`Forge`] seam. The two `workflow_state` gate
//! wrappers `evaluate_gate` reads go through [`ReviewGateStatusSeam`] (native since slice 5f). No clock is
//! read and no id is made: `now` is an argument everywhere.
//!
//! Every value read from the state, a record, a payload or a fact is a decoded JSON value, and a
//! wrong type raises CPython 3.14's exception at the Python's point (D-011).

use std::path::Path;

use serde_json::{Map, Value};

use crate::forge::{self, Forge};
use crate::gate_policy::{canonical_bytes, flow_id_matches, sha256_re_matches};
use crate::gate_policy_constants as c;
use crate::gate_policy_evidence as ev;
use crate::gate_policy_history::{self as history, git, head_commit, Gp};
use crate::pure_state::approval::{
    approval_is_current, artifacts_path_text, implementation_review_content_id,
};
use crate::pure_state::gate_policy_seam::GatePolicySeam;
use crate::pyfmt::digest::sha256_hex;
use crate::pyfmt::ops::{
    py_get, py_in, py_items, py_iter, py_key, py_sorted, py_subscript, Hashing, PyKey,
};
use crate::pyfmt::{py_eq, py_repr_list, py_repr_value, py_str_value, py_truthy, py_type_name};
use crate::wferr::Error;

type R<T> = Result<T, Error>;

fn builtin(class: &'static str, message: impl Into<String>) -> Error {
    Error::builtin(class, message)
}

fn refuse(code: &str, message: impl AsRef<str>) -> Error {
    Error::Workflow(crate::errors::WorkflowError::evidence_refused(
        code, message,
    ))
}

fn s(text: &str) -> Value {
    Value::String(text.to_owned())
}

/// `x.get(key)`, `None` as JSON `null`.
fn get(x: &Value, key: &str) -> R<Value> {
    Ok(py_get(x, key)?.cloned().unwrap_or(Value::Null))
}

/// `x or {}` of a decoded value.
fn or_empty(v: Value) -> Value {
    if py_truthy(&v) {
        v
    } else {
        Value::Object(Map::new())
    }
}

fn obj(pairs: Vec<(&str, Value)>) -> Value {
    Value::Object(pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

/// `x[key] = value` for a `str` key on a decoded value: a dict keeps an existing key's position,
/// any other type raises CPython's `TypeError`.
fn setitem(x: &mut Value, key: &str, value: Value) -> R<()> {
    match x {
        Value::Object(o) => {
            o.insert(key.to_owned(), value);
            Ok(())
        }
        Value::Array(_) => Err(builtin(
            "TypeError",
            "list indices must be integers or slices, not str",
        )),
        other => Err(builtin(
            "TypeError",
            format!(
                "'{}' object does not support item assignment",
                py_type_name(other)
            ),
        )),
    }
}

/// `_req(requirement_id, met, detail)` with Rust values.
fn req(id: &str, met: bool, detail: String) -> Value {
    obj(vec![
        ("id", s(id)),
        ("met", Value::Bool(met)),
        ("detail", Value::String(detail)),
    ])
}

// ---------------------------------------------------------------------------------------------
// the gate statuses `_review_gate_inputs` reads, behind a trait
// ---------------------------------------------------------------------------------------------

/// The two `workflow_state` functions `_review_gate_inputs` reads (a plan or technical gate in
/// `automatic` mode). The production implementation is
/// [`crate::git_transitions_5f_policy::NativeReviewGateStatus`] (slice 5f); the parity shim's
/// `CannedStatus` answers them from a case. Each returns `{reachable, cause, inputs}` as Python
/// does.
pub trait ReviewGateStatusSeam {
    /// `workflow_state.plan_approval_gate_status(repo_root, state, work_item_id)` (line 14185).
    fn plan_approval_gate_status(
        &self,
        repo_root: &Path,
        state: &Value,
        work_item_id: &Value,
    ) -> R<Value>;

    /// `workflow_state.technical_approval_gate_status(repo_root, state, work_item_id)` (line
    /// 14257).
    fn technical_approval_gate_status(
        &self,
        repo_root: &Path,
        state: &Value,
        work_item_id: &Value,
    ) -> R<Value>;
}

/// The native [`GatePolicySeam`] of slice 3c-4b's reopen helpers: [`reopen_candidate`] and
/// [`position_of`] over the caller's git and caches.
#[derive(Clone, Copy)]
pub struct NativeGatePolicy<'a> {
    pub cx: Gp<'a>,
}

impl GatePolicySeam for NativeGatePolicy<'_> {
    fn reopen_candidate(
        &self,
        repo_root: &Path,
        state: &Value,
        work_item_id: &Value,
        policy: &Value,
    ) -> R<Value> {
        Ok(
            reopen_candidate(self.cx, repo_root, state, work_item_id, policy)?
                .unwrap_or(Value::Null),
        )
    }
    fn position_of(
        &self,
        repo_root: &Path,
        work_item_id: &Value,
        work_item: &Value,
        head: &Value,
        identity_at_head: &Value,
    ) -> R<Value> {
        position_of(
            self.cx,
            repo_root,
            work_item_id,
            work_item,
            head,
            identity_at_head,
            &Value::Null,
        )
    }
}

// ---------------------------------------------------------------------------------------------
// identity, anchor and position
// ---------------------------------------------------------------------------------------------

/// `identity_at(repo_root, work_item_id, work_item, head)` (line 1475): the implementation-stage
/// `review_content_id` at `head`, recomputed (`approval_review_content_id`'s keyword arguments in
/// Python's order: `base_commit`, `work_item_type`, then the artifacts path).
pub fn identity_at(
    cx: Gp<'_>,
    repo_root: &Path,
    work_item_id: &Value,
    work_item: &Value,
    head: &Value,
) -> R<String> {
    let base_commit = py_subscript(work_item, "base_commit")?;
    let work_item_type = py_subscript(work_item, "work_item_type")?;
    let artifacts_path = artifacts_path_text(work_item_id)?;
    implementation_review_content_id(
        cx.git,
        repo_root,
        base_commit,
        work_item_type,
        work_item_id,
        head,
        &artifacts_path,
    )
}

/// `anchor_of(repo_root, work_item_id, work_item)` (line 1487): `{commit, identity}` of the
/// technical approval, else of `reviewed_implementation_head` with the identity computed there,
/// else `None`.
pub fn anchor_of(
    cx: Gp<'_>,
    repo_root: &Path,
    work_item_id: &Value,
    work_item: &Value,
) -> R<Option<Value>> {
    let approval = get(work_item, "technical_approval")?;
    if approval.is_object()
        && py_truthy(&get(&approval, "reviewed_content_commit")?)
        && py_truthy(&get(&approval, "approved_review_content_id")?)
    {
        return Ok(Some(obj(vec![
            ("commit", approval["reviewed_content_commit"].clone()),
            ("identity", approval["approved_review_content_id"].clone()),
        ])));
    }
    let commit = get(work_item, "reviewed_implementation_head")?;
    if py_truthy(&commit) {
        let identity = identity_at(cx, repo_root, work_item_id, work_item, &commit)?;
        return Ok(Some(obj(vec![
            ("commit", commit),
            ("identity", Value::String(identity)),
        ])));
    }
    Ok(None)
}

/// The text `subprocess` makes of one argv item: a `str` without NUL. Anything else is CPython's
/// `TypeError` (`os.fsencode`), a NUL its `ValueError`; items are converted in argv order.
pub(crate) fn argv_item(value: &Value) -> R<&str> {
    match value {
        Value::String(t) if t.contains('\0') => Err(builtin("ValueError", "embedded null byte")),
        Value::String(t) => Ok(t),
        other => Err(builtin(
            "TypeError",
            format!(
                "expected str, bytes or os.PathLike object, not {}",
                py_type_name(other)
            ),
        )),
    }
}

/// `is_ancestor(repo_root, ancestor, descendant)` (line 1502): `git merge-base --is-ancestor
/// <ancestor> <descendant>`, unchecked, status 0. The two values go into the argv as they are,
/// unvalidated, as in the Python.
pub fn is_ancestor(cx: Gp<'_>, repo_root: &Path, ancestor: &Value, descendant: &Value) -> R<bool> {
    let a = argv_item(ancestor)?;
    let d = argv_item(descendant)?;
    Ok(git(
        cx,
        repo_root,
        &["merge-base", "--is-ancestor", a, d],
        None,
        false,
    )?
    .returncode
        == 0)
}

/// `position_of(repo_root, work_item_id, work_item, head, *, identity_at_head=None,
/// anchor=None)` (line 1506): `equal`, `behind`, `ahead`, or `None` without an anchor. A falsy
/// `anchor` (JSON `null`) is computed; a falsy `identity_at_head` is recomputed at `head`.
pub fn position_of(
    cx: Gp<'_>,
    repo_root: &Path,
    work_item_id: &Value,
    work_item: &Value,
    head: &Value,
    identity_at_head: &Value,
    anchor: &Value,
) -> R<Value> {
    let anchor = if py_truthy(anchor) {
        anchor.clone()
    } else {
        match anchor_of(cx, repo_root, work_item_id, work_item)? {
            Some(a) => a,
            None => return Ok(Value::Null),
        }
    };
    let identity = if py_truthy(identity_at_head) {
        identity_at_head.clone()
    } else {
        Value::String(identity_at(cx, repo_root, work_item_id, work_item, head)?)
    };
    if py_eq(&identity, py_subscript(&anchor, "identity")?) {
        return Ok(s("equal"));
    }
    let commit = py_subscript(&anchor, "commit")?;
    Ok(s(if is_ancestor(cx, repo_root, head, commit)? {
        "behind"
    } else {
        "ahead"
    }))
}

/// `current_at_anchor(repo_root, work_item_id, work_item, head, *, identity_at_head=None,
/// anchor=None)` (line 1520).
pub fn current_at_anchor(
    cx: Gp<'_>,
    repo_root: &Path,
    work_item_id: &Value,
    work_item: &Value,
    head: &Value,
    identity_at_head: &Value,
    anchor: &Value,
) -> R<bool> {
    let position = position_of(
        cx,
        repo_root,
        work_item_id,
        work_item,
        head,
        identity_at_head,
        anchor,
    )?;
    Ok(position.as_str() == Some("equal"))
}

/// `_COMMIT_RE.match(head)` (`^[0-9a-f]{40}$`; `$` also accepts one trailing newline).
fn commit_re_matches(text: &str) -> bool {
    let hex40 = |t: &str| {
        t.len() == 40
            && t.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    hex40(text) || text.strip_suffix('\n').is_some_and(hex40)
}

/// `_require_head(repo_root, head, prefix)` (line 1526): `head` is a full commit id that
/// resolves to itself and is contained in the local `HEAD`, else `EvidenceRefusedError`
/// (`<prefix>_head_unknown`, `<prefix>_head_not_in_branch`).
pub fn require_head(cx: Gp<'_>, repo_root: &Path, head: &Value, prefix: &str) -> R<String> {
    let resolves = match head {
        Value::String(t) if commit_re_matches(t) => {
            head_commit(cx, repo_root, head)?.as_deref() == Some(t.as_str())
        }
        _ => false,
    };
    if !resolves {
        return Err(refuse(
            &format!("{prefix}_head_unknown"),
            format!(
                "head {} does not resolve in this repository",
                py_repr_value(head)
            ),
        ));
    }
    if !is_ancestor(cx, repo_root, head, &s("HEAD"))? {
        return Err(refuse(
            &format!("{prefix}_head_not_in_branch"),
            format!(
                "head {} is not contained in the local HEAD; fetch and merge it first",
                py_str_value(head)
            ),
        ));
    }
    Ok(head.as_str().expect("checked above").to_owned())
}

// ---------------------------------------------------------------------------------------------
// functional evidence
// ---------------------------------------------------------------------------------------------

fn malformed(message: impl AsRef<str>) -> Error {
    refuse("evidence_malformed", message)
}

fn has_exactly(record: &Map<String, Value>, fields: &[&str]) -> bool {
    record.len() == fields.len() && fields.iter().all(|f| record.contains_key(*f))
}

/// `ingest_functional_evidence(repo_root, state, work_item_id, record, *, now)` (line 1556):
/// `(new_state, {flow_id, identity, stored})`; refuses with `EvidenceRefusedError`.
pub fn ingest_functional_evidence(
    cx: Gp<'_>,
    repo_root: &Path,
    state: &Value,
    work_item_id: &Value,
    record: &Value,
    now: &Value,
) -> R<(Value, Value)> {
    let work_item = ev::work_item(state, work_item_id)?;
    let fields: Vec<String> = c::_FUNCTIONAL_FIELDS
        .iter()
        .map(|f| (*f).to_owned())
        .collect();
    let record = match record {
        Value::Object(r) if has_exactly(r, c::_FUNCTIONAL_FIELDS) => r,
        _ => {
            return Err(malformed(format!(
                "a functional record has exactly {}",
                py_repr_list(&fields)
            )))
        }
    };
    let flow_id = match &record["flow_id"] {
        Value::String(f) if flow_id_matches(f) => f.clone(),
        other => {
            return Err(malformed(format!(
                "flow_id {} is not a valid flow id",
                py_repr_value(other)
            )))
        }
    };
    if !c::_FUNCTIONAL_STATUSES
        .iter()
        .any(|v| py_eq(&record["status"], &s(v)))
    {
        let statuses: Vec<String> = c::_FUNCTIONAL_STATUSES
            .iter()
            .map(|f| (*f).to_owned())
            .collect();
        return Err(malformed(format!(
            "status must be one of {}",
            py_repr_list(&statuses)
        )));
    }
    if !matches!(&record["log_digest"], Value::String(d) if sha256_re_matches(d)) {
        return Err(malformed("log_digest must be 64 hex"));
    }
    if !record["summary"].is_object() || !record["reporter"].is_string() {
        return Err(malformed("summary must be an object and reporter a string"));
    }
    let head = require_head(cx, repo_root, &record["head"], "evidence")?;
    let mut stored = Map::new();
    for key in c::_FUNCTIONAL_FIELDS {
        stored.insert((*key).to_owned(), record[*key].clone());
    }
    let identity = identity_at(cx, repo_root, work_item_id, &work_item, &s(&head))?;
    stored.insert("identity".into(), Value::String(identity.clone()));
    stored.insert("recorded_at".into(), now.clone());
    let stored = Value::Object(stored);
    let mut evidence = ev::gate_evidence_of(&work_item)?;
    setitem(&mut evidence["functional"], &flow_id, stored.clone())?;
    let new_state = ev::with_evidence(state, work_item_id, &evidence)?;
    Ok((
        new_state,
        obj(vec![
            ("flow_id", Value::String(flow_id)),
            ("identity", Value::String(identity)),
            ("stored", stored),
        ]),
    ))
}

/// `functional_record_current(repo_root, work_item_id, work_item, record, *, anchor=None)`
/// (line 1582): the record passed and its stored `identity` is the anchor's.
pub fn functional_record_current(
    cx: Gp<'_>,
    repo_root: &Path,
    work_item_id: &Value,
    work_item: &Value,
    record: &Value,
    anchor: &Value,
) -> R<bool> {
    let anchor = if py_truthy(anchor) {
        Some(anchor.clone())
    } else {
        anchor_of(cx, repo_root, work_item_id, work_item)?
    };
    if get(record, "status")?.as_str() != Some("passed") {
        return Ok(false);
    }
    let Some(anchor) = anchor else {
        return Ok(false);
    };
    Ok(py_eq(
        &get(record, "identity")?,
        py_subscript(&anchor, "identity")?,
    ))
}

// ---------------------------------------------------------------------------------------------
// pull-request facts
// ---------------------------------------------------------------------------------------------

/// The keyword arguments of `_build_fact` after `derived`.
pub struct FactSource<'v> {
    pub provenance: Value,
    pub repository: &'v Value,
    pub queried_commit: &'v Value,
    pub now: &'v Value,
    pub seq: Value,
}

/// `_build_fact(repo_root, work_item_id, work_item, derived, *, source, provenance, repository,
/// queried_commit, now, seq)` (line 1591): a copy of `derived` with `identity_at_head`,
/// `observed_at`, `ingest_seq`, `repository`, `queried_commit`, `provenance` and `fact_id` (the
/// sha256 of the canonical fact without `observed_at` and `ingest_seq`). `source` is unused, as in
/// the Python.
pub fn build_fact(
    cx: Gp<'_>,
    repo_root: &Path,
    work_item_id: &Value,
    work_item: &Value,
    derived: &Value,
    k: FactSource<'_>,
) -> R<Value> {
    let mut fact = derived.clone();
    let head = py_subscript(&fact, "head")?.clone();
    let identity = if py_truthy(&head) {
        Value::String(identity_at(cx, repo_root, work_item_id, work_item, &head)?)
    } else {
        Value::Null
    };
    setitem(&mut fact, "identity_at_head", identity)?;
    for (key, value) in [
        ("observed_at", k.now.clone()),
        ("ingest_seq", k.seq),
        ("repository", k.repository.clone()),
        ("queried_commit", k.queried_commit.clone()),
        ("provenance", k.provenance),
    ] {
        setitem(&mut fact, key, value)?;
    }
    let digest_input: Map<String, Value> = fact
        .as_object()
        .expect("setitem succeeded on a dict")
        .iter()
        .filter(|(key, _)| *key != "observed_at" && *key != "ingest_seq")
        .map(|(key, v)| (key.clone(), v.clone()))
        .collect();
    let digest = sha256_hex(&canonical_bytes(&Value::Object(digest_input))?);
    setitem(&mut fact, "fact_id", Value::String(digest))?;
    Ok(fact)
}

/// `_check_fact_head(repo_root, derived)` (line 1603).
pub fn check_fact_head(cx: Gp<'_>, repo_root: &Path, derived: &Value) -> R<()> {
    let head = py_subscript(derived, "head")?;
    if !head.is_null() {
        require_head(cx, repo_root, head, "pr")?;
    }
    Ok(())
}

/// `ingest_pr_facts(repo_root, state, work_item_id, payload, *, now, repository=None)` (line
/// 1608): `(new_state, {slot: "pr_reported", fact})`; refuses with a `forge` error or
/// `EvidenceRefusedError`. A falsy `repository` is `origin`'s, read through `f`.
// the arguments of the Python function plus the git, caches and forge context
#[allow(clippy::too_many_arguments)]
pub fn ingest_pr_facts(
    cx: Gp<'_>,
    f: &Forge<'_>,
    repo_root: &Path,
    state: &Value,
    work_item_id: &Value,
    payload: &Value,
    now: &Value,
    repository: &Value,
) -> R<(Value, Value)> {
    let work_item = ev::work_item(state, work_item_id)?;
    let block = match payload {
        Value::Object(p) => p.get("forge").cloned().unwrap_or(Value::Null),
        _ => Value::Null,
    };
    let provenance_ok = match &block {
        Value::Object(b) => {
            c::_FORGE_BLOCK_FIELDS.iter().all(|k| b.contains_key(*k))
                && b.get("source")
                    .is_some_and(|v| v.as_str() == Some("github"))
        }
        _ => false,
    };
    if !provenance_ok {
        return Err(Error::workflow(
            "ForgeProvenanceRequiredError",
            "a pr_review_result is accepted only with the forge provenance block of the fixed \
             query",
        ));
    }
    let raw = &block["raw"];
    let digest_ok = match raw {
        Value::String(text) => py_eq(
            &Value::String(sha256_hex(text.as_bytes())),
            &block["raw_sha256"],
        ),
        _ => false,
    };
    if !digest_ok {
        return Err(Error::workflow(
            "ForgeDigestMismatchError",
            "sha256(raw) does not equal raw_sha256",
        ));
    }
    let repository = if py_truthy(repository) {
        repository.clone()
    } else {
        Value::String(forge::origin_repository(f, repo_root)?)
    };
    if !py_eq(&block["repository"], &repository) {
        return Err(Error::workflow(
            "ForgeRepositoryMismatchError",
            format!(
                "the fact names {}, this repository is {}",
                py_repr_value(&block["repository"]),
                py_repr_value(&repository)
            ),
        ));
    }
    // An orchestrator's fact carries no owner type: only the owner's reviews count in it.
    let derived = forge::parse_forge_raw(raw, &repository, &block["queried_commit"], &Value::Null)?;
    check_fact_head(cx, repo_root, &derived)?;
    let mut evidence = ev::gate_evidence_of(&work_item)?;
    let provenance = obj(vec![
        ("source", s(c::SOURCE_ORCHESTRATOR_FORGE)),
        ("fetched_by", block["fetched_by"].clone()),
        ("fetched_at", block["fetched_at"].clone()),
        ("raw_sha256", block["raw_sha256"].clone()),
        ("run_ref", get(payload, "run_ref")?),
    ]);
    let seq = ev::next_seq(&mut evidence)?;
    let fact = build_fact(
        cx,
        repo_root,
        work_item_id,
        &work_item,
        &derived,
        FactSource {
            provenance,
            repository: &repository,
            queried_commit: &block["queried_commit"],
            now,
            seq,
        },
    )?;
    evidence["pr_reported"] = fact.clone();
    let new_state = ev::with_evidence(state, work_item_id, &evidence)?;
    Ok((
        new_state,
        obj(vec![("slot", s("pr_reported")), ("fact", fact)]),
    ))
}

/// `store_workflow_pr_fact(repo_root, state, work_item_id, query, *, now, run_ref=None)` (line
/// 1641): the Workflow's own query result stored as `gate_evidence.pr` (provenance
/// `workflow_gh`); `(new_state, {slot: "pr", fact})`.
pub fn store_workflow_pr_fact(
    cx: Gp<'_>,
    repo_root: &Path,
    state: &Value,
    work_item_id: &Value,
    query: &Value,
    now: &Value,
    run_ref: &Value,
) -> R<(Value, Value)> {
    let work_item = ev::work_item(state, work_item_id)?;
    let derived = py_subscript(query, "facts")?;
    check_fact_head(cx, repo_root, derived)?;
    let mut evidence = ev::gate_evidence_of(&work_item)?;
    let provenance = obj(vec![
        ("source", s(c::SOURCE_WORKFLOW_GH)),
        (
            "fetched_by",
            obj(vec![
                ("name", s("workflow-gh")),
                ("version", s(forge::FORGE_QUERY_NAME)),
            ]),
        ),
        ("fetched_at", now.clone()),
        ("raw_sha256", py_subscript(query, "raw_sha256")?.clone()),
        ("run_ref", run_ref.clone()),
        ("gh_path", py_subscript(query, "gh_path")?.clone()),
        ("gh_sha256", py_subscript(query, "gh_sha256")?.clone()),
        ("owner_argv", get(query, "owner_argv")?),
        ("owner_type", get(query, "owner_type")?),
        ("owner_raw_sha256", get(query, "owner_raw_sha256")?),
    ]);
    let repository = py_subscript(query, "repository")?;
    let queried_commit = py_subscript(query, "queried_commit")?;
    let seq = ev::next_seq(&mut evidence)?;
    let fact = build_fact(
        cx,
        repo_root,
        work_item_id,
        &work_item,
        derived,
        FactSource {
            provenance,
            repository,
            queried_commit,
            now,
            seq,
        },
    )?;
    evidence["pr"] = fact.clone();
    let new_state = ev::with_evidence(state, work_item_id, &evidence)?;
    Ok((new_state, obj(vec![("slot", s("pr")), ("fact", fact)])))
}

// ---------------------------------------------------------------------------------------------
// the cause table over the stored fact
// ---------------------------------------------------------------------------------------------

/// `actionable_pr_keys(repo_root, state, work_item_id, policy)` (line 1714): `[{cause, key}]` of
/// the stored `workflow_gh` fact that are evidentially and policy-actionable and not applied.
pub fn actionable_pr_keys(
    cx: Gp<'_>,
    repo_root: &Path,
    state: &Value,
    work_item_id: &Value,
    policy: &Value,
) -> R<Vec<Value>> {
    let work_item = ev::work_item(state, work_item_id)?;
    let evidence = ev::gate_evidence_of(&work_item)?;
    let fact = &evidence["pr"];
    if fact.is_null() || get(fact, "state")?.as_str() != Some("open") {
        return Ok(Vec::new());
    }
    let position = position_of(
        cx,
        repo_root,
        work_item_id,
        &work_item,
        py_subscript(fact, "head")?,
        py_subscript(fact, "identity_at_head")?,
        &Value::Null,
    )?;
    let mut result = Vec::new();
    for cause in ev::evidential_causes(&position, fact)? {
        let cause = Value::String(cause);
        let Some(key) = ev::cause_key(&cause, fact)? else {
            continue;
        };
        let key = Value::String(key);
        let applied = py_subscript(&evidence["pr_keys"], "applied")?;
        if !py_in(&key, applied)? && ev::pr_key_actionable(policy, fact, &cause)? {
            result.push(obj(vec![("cause", cause), ("key", key)]));
        }
    }
    Ok(result)
}

/// `reopen_candidate(repo_root, state, work_item_id, policy)` (line 1732): the first actionable,
/// unapplied `{cause, key}` not yet in `reopened_for`, or `None`.
pub fn reopen_candidate(
    cx: Gp<'_>,
    repo_root: &Path,
    state: &Value,
    work_item_id: &Value,
    policy: &Value,
) -> R<Option<Value>> {
    let evidence = ev::gate_evidence_of(&ev::work_item(state, work_item_id)?)?;
    let reopened = py_subscript(py_subscript(&evidence, "pr_keys")?, "reopened_for")?;
    for candidate in actionable_pr_keys(cx, repo_root, state, work_item_id, policy)? {
        if !py_in(&candidate["key"], reopened)? {
            return Ok(Some(candidate));
        }
    }
    Ok(None)
}

/// `apply_invalidation(repo_root, state, work_item_id, fact, *, previous=None)` (line 1792):
/// `{rule, stays, stale, effect, causes, position}` of the stale-evidence table (tuples as
/// lists).
pub fn apply_invalidation(
    cx: Gp<'_>,
    repo_root: &Path,
    state: &Value,
    work_item_id: &Value,
    fact: &Value,
    previous: &Value,
) -> R<Value> {
    let work_item = ev::work_item(state, work_item_id)?;
    if fact.is_null() || get(fact, "state")?.as_str() == Some("none") {
        return Ok(obj(vec![
            ("rule", Value::Null),
            ("stays", Value::Array(Vec::new())),
            ("stale", Value::Array(Vec::new())),
            ("effect", s("no pull request")),
            ("causes", Value::Array(Vec::new())),
            ("position", Value::Null),
        ]));
    }
    let position = position_of(
        cx,
        repo_root,
        work_item_id,
        &work_item,
        py_subscript(fact, "head")?,
        py_subscript(fact, "identity_at_head")?,
        &Value::Null,
    )?;
    let causes = ev::evidential_causes(&position, fact)?;
    let state_of = py_subscript(fact, "state")?;
    let rule = if state_of.as_str() == Some("merged") {
        "merged"
    } else if state_of.as_str() == Some("closed") {
        "closed"
    } else if position.as_str() == Some("ahead") {
        "ahead"
    } else if position.as_str() == Some("behind") {
        "behind"
    } else if causes.iter().any(|c| c == "changes_requested") {
        "changes_requested"
    } else if causes.iter().any(|c| c == "checks_failed") {
        "checks_failed"
    } else if py_subscript(fact, "review_decision")?.as_str() == Some("APPROVED")
        && py_eq(
            py_subscript(fact, "reviewed_head")?,
            py_subscript(fact, "head")?,
        )
        && {
            let checks = py_subscript(py_subscript(fact, "checks")?, "state")?;
            py_eq(checks, &s("pending")) || py_eq(checks, &s("success"))
        }
    {
        "approved"
    } else {
        "head_changed_same_identity"
    };
    let rules = c::INVALIDATION_RULES.to_value();
    let row = rules
        .as_array()
        .expect("a tuple")
        .iter()
        .find(|r| r["id"].as_str() == Some(rule))
        .expect("every rule has a row")
        .clone();
    let reopened_pr = py_truthy(previous)
        && get(previous, "state")?.as_str() == Some("closed")
        && py_subscript(fact, "state")?.as_str() == Some("open");
    let mut effect = row["effect"].as_str().expect("a str").to_owned();
    if reopened_pr {
        effect.push_str("; a reopened PR is a new fact");
    }
    Ok(obj(vec![
        ("rule", s(rule)),
        ("stays", row["stays"].clone()),
        ("stale", row["stale"].clone()),
        ("effect", Value::String(effect)),
        (
            "causes",
            Value::Array(causes.into_iter().map(Value::String).collect()),
        ),
        ("position", position),
    ]))
}

// ---------------------------------------------------------------------------------------------
// the acceptance evaluation
// ---------------------------------------------------------------------------------------------

/// `str(exc)` of a caught exception.
fn exc_text(e: &Error) -> String {
    e.message()
}

/// `_acceptance_registry_requirement(repo_root, work_item)` (line 1856): any exception of the
/// registry resolution is an unmet requirement naming it; a refusal of the port's JSON domain
/// ([`Error::is_parity_domain_refusal`]) is raised instead.
fn acceptance_registry_requirement(cx: Gp<'_>, repo_root: &Path, work_item: &Value) -> R<Value> {
    let resolved = crate::pure_state::completion::resolve_own_registry_completion_status(
        cx.git, repo_root, work_item,
    );
    Ok(match resolved {
        // a refusal of the port's JSON domain is no Python exception: it fails closed
        Err(e) if e.is_parity_domain_refusal() => return Err(e),
        Err(e) => req(
            "checkpoints_complete",
            false,
            format!(
                "the item's own registry cannot be resolved: {}",
                exc_text(&e)
            ),
        ),
        Ok((true, _)) => req(
            "checkpoints_complete",
            true,
            "every checkpoint of the item's own registry is COMPLETE".to_owned(),
        ),
        Ok((false, outstanding)) => req(
            "checkpoints_complete",
            false,
            format!("checkpoint {} is not COMPLETE", py_repr_value(&outstanding)),
        ),
    })
}

fn strings_repr(items: &[String]) -> String {
    py_repr_list(items)
}

/// `_acceptance_functional(repo_root, work_item_id, work_item, anchor, required_flows)` (line
/// 1868): `(requirement, obtainable, inputs)`; a record counts only when the identity
/// recomputed at its `head` is the anchor's.
fn acceptance_functional(
    cx: Gp<'_>,
    repo_root: &Path,
    work_item_id: &Value,
    work_item: &Value,
    anchor: Option<&Value>,
    required_flows: &Value,
) -> R<(Value, bool, Value)> {
    const ID: &str = "functional_flows_passed";
    let records = ev::gate_evidence_of(work_item)?["functional"].clone();
    let Some(anchor) = anchor else {
        return Ok((
            req(
                ID,
                false,
                "there is no anchor commit (no technical approval)".to_owned(),
            ),
            false,
            Value::Object(Map::new()),
        ));
    };
    let mut items: Vec<(String, Value)> = py_items(&records)?
        .into_iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    items.sort_by(|a, b| a.0.cmp(&b.0));
    let mut current: Vec<(String, Value)> = Vec::new();
    let mut stale: Vec<String> = Vec::new();
    for (flow_id, record) in &items {
        // `except Exception: identity = None`; a refusal of the port's JSON domain fails closed
        let identity = match py_subscript(record, "head")
            .map_err(Error::from)
            .and_then(|head| identity_at(cx, repo_root, work_item_id, work_item, head))
        {
            Ok(identity) => Some(identity),
            // `approval_is_current` reads the declarations of the item's `work_item_id` field,
            // `identity_at` those of the state key: when the two differ, a refusal in the key's
            // declarations is first read here (Python: the approval current, the flow stale), and
            // the site must not turn it into a stale flow.
            Err(e) if e.is_parity_domain_refusal() => return Err(e),
            Err(_) => None,
        };
        let identity = identity.map_or(Value::Null, Value::String);
        if py_eq(&identity, &anchor["identity"]) {
            current.push((flow_id.clone(), record.clone()));
        } else {
            stale.push(flow_id.clone());
        }
    }
    let mut failed = Vec::new();
    for (flow_id, record) in &current {
        if !py_eq(py_subscript(record, "status")?, &s("passed")) {
            failed.push(flow_id.clone());
        }
    }
    failed.sort();
    // `sorted(set(required_flows) - set(current))`
    let mut wanted: Vec<Value> = Vec::new();
    let mut seen: Vec<PyKey> = Vec::new();
    for flow in py_iter(required_flows)? {
        let key = py_key(&flow, Hashing::SetElement)?;
        if !seen.contains(&key) {
            seen.push(key.clone());
            let in_current = matches!(&key, PyKey::Str(k) if current.iter().any(|(f, _)| f == k));
            if !in_current {
                wanted.push(flow);
            }
        }
    }
    let missing = py_sorted(&wanted)?;
    let mut inputs = Map::new();
    for (flow_id, record) in &current {
        if py_eq(py_subscript(record, "status")?, &s("passed")) {
            let evidence_id = sha256_hex(&canonical_bytes(record)?);
            let entry = obj(vec![
                ("evidence_id", Value::String(evidence_id)),
                ("log_digest", py_subscript(record, "log_digest")?.clone()),
                ("run_ref", py_subscript(record, "run_ref")?.clone()),
            ]);
            inputs.insert(flow_id.clone(), entry);
        }
    }
    let inputs = Value::Object(inputs);
    if !failed.is_empty() {
        return Ok((
            req(
                ID,
                false,
                format!(
                    "flow(s) {} did not pass at the approved content",
                    strings_repr(&failed)
                ),
            ),
            false,
            inputs,
        ));
    }
    if current.is_empty() {
        let detail = if py_truthy(&records) {
            format!(
                "every recorded flow {} is stale (recorded at other protected content)",
                strings_repr(&stale)
            )
        } else {
            "no functional flow is recorded".to_owned()
        };
        return Ok((req(ID, false, detail), true, inputs));
    }
    if !missing.is_empty() {
        return Ok((
            req(
                ID,
                false,
                format!(
                    "required flow(s) {} have no current passing record",
                    py_repr_value(&Value::Array(missing))
                ),
            ),
            true,
            inputs,
        ));
    }
    let names: Vec<String> = current.iter().map(|(f, _)| f.clone()).collect();
    Ok((
        req(
            ID,
            true,
            format!(
                "flows {} passed at the approved content",
                strings_repr(&names)
            ),
        ),
        false,
        inputs,
    ))
}

/// What `_acceptance_pr` answers.
struct PrPart {
    requirements: Vec<Value>,
    pending_query: bool,
    obtainable: Vec<Value>,
    fact: Value,
}

/// `_acceptance_pr(repo_root, work_item_id, work_item, anchor, *, require_ci,
/// requires_pr_approved)` (line 1904).
fn acceptance_pr(
    cx: Gp<'_>,
    repo_root: &Path,
    work_item_id: &Value,
    work_item: &Value,
    anchor: Option<&Value>,
    require_ci: bool,
    requires_pr_approved: bool,
) -> R<PrPart> {
    let evidence = ev::gate_evidence_of(work_item)?;
    let (fact, reported) = (&evidence["pr"], &evidence["pr_reported"]);
    let pending = fact.is_null()
        || (!reported.is_null()
            && crate::pyfmt::ops::py_gt(
                py_subscript(reported, "ingest_seq")?,
                py_subscript(fact, "ingest_seq")?,
            )?);
    let mut wanted = vec!["pr_fact_current", "no_standing_pr_objection"];
    if require_ci {
        wanted.push("ci_green");
    }
    if requires_pr_approved {
        wanted.push("pr_approved");
    }
    let pr_obtainable = || vec![s(c::OBTAINABLE_PR)];
    if pending {
        let why = if fact.is_null() {
            "no workflow_gh pull-request fact is stored"
        } else {
            "a reported pull-request fact is newer than the stored workflow_gh fact"
        };
        let detail = format!("pending the query: {why}; the act queries GitHub itself");
        return Ok(PrPart {
            requirements: wanted
                .iter()
                .map(|n| req(n, false, detail.clone()))
                .collect(),
            pending_query: true,
            obtainable: if anchor.is_some() {
                pr_obtainable()
            } else {
                Vec::new()
            },
            fact: Value::Null,
        });
    }
    let state = py_subscript(fact, "state")?;
    if py_eq(state, &s("none")) {
        let detail =
            "no pull request was found for the approved implementation head; open one and push";
        return Ok(PrPart {
            requirements: wanted
                .iter()
                .map(|n| req(n, false, detail.to_owned()))
                .collect(),
            pending_query: false,
            obtainable: pr_obtainable(),
            fact: fact.clone(),
        });
    }
    let position = match anchor {
        Some(a) => position_of(
            cx,
            repo_root,
            work_item_id,
            work_item,
            py_subscript(fact, "head")?,
            &Value::Null,
            a,
        )?,
        None => Value::Null,
    };
    let descends = match anchor {
        Some(a) => {
            let head = py_subscript(fact, "head")?;
            !head.is_null() && is_ancestor(cx, repo_root, py_subscript(a, "commit")?, head)?
        }
        None => false,
    };
    let is_open = py_eq(py_subscript(fact, "state")?, &s("open"));
    let pos = position.as_str();
    let current = is_open && pos == Some("equal") && descends;
    let current_detail = if current {
        format!(
            "workflow_gh fact for PR #{} at {} is current",
            py_str_value(py_subscript(py_subscript(fact, "pr")?, "number")?),
            py_str_value(py_subscript(fact, "head")?)
        )
    } else if !is_open {
        format!(
            "the pull request is {}, not open",
            py_str_value(py_subscript(fact, "state")?)
        )
    } else if pos == Some("behind") {
        format!(
            "the fact is for an older head {}, behind the approved implementation; push the \
             approved head and re-run /satisfy-gate acceptance",
            py_str_value(py_subscript(fact, "head")?)
        )
    } else if pos == Some("ahead") {
        format!(
            "the fact is for head {}, whose protected content differs from the approved content",
            py_str_value(py_subscript(fact, "head")?)
        )
    } else {
        format!(
            "head {} does not descend from the anchor commit",
            py_str_value(py_subscript(fact, "head")?)
        )
    };
    let objection = py_eq(
        py_subscript(fact, "review_decision")?,
        &s("CHANGES_REQUESTED"),
    ) || py_eq(
        py_subscript(py_subscript(fact, "checks")?, "state")?,
        &s("failure"),
    );
    let objection_detail = if objection {
        format!(
            "standing objection: review_decision {}, checks {}",
            py_repr_value(py_subscript(fact, "review_decision")?),
            py_repr_value(py_subscript(py_subscript(fact, "checks")?, "state")?)
        )
    } else {
        "no CHANGES_REQUESTED decision and no failed check".to_owned()
    };
    let mut requirements = vec![
        req("pr_fact_current", current, current_detail),
        req("no_standing_pr_objection", !objection, objection_detail),
    ];
    if require_ci {
        let checks = py_subscript(py_subscript(fact, "checks")?, "state")?;
        requirements.push(req(
            "ci_green",
            py_eq(checks, &s("success")),
            format!("checks are {}", py_repr_value(checks)),
        ));
    }
    let decided = |fact: &Value| -> R<bool> {
        Ok(
            py_eq(py_subscript(fact, "review_decision")?, &s("APPROVED"))
                && py_eq(
                    py_subscript(fact, "reviewed_head")?,
                    py_subscript(fact, "head")?,
                ),
        )
    };
    if requires_pr_approved {
        let approved = decided(fact)?;
        let met = approved && py_eq(py_subscript(fact, "state")?, &s("open"));
        requirements.push(req(
            "pr_approved",
            met,
            format!(
                "review_decision is {} (reviewed head {}) on a {} pull request",
                py_repr_value(py_subscript(fact, "review_decision")?),
                py_str_value(py_subscript(fact, "reviewed_head")?),
                py_str_value(py_subscript(fact, "state")?)
            ),
        ));
    }
    let obtainable = if !py_eq(py_subscript(fact, "state")?, &s("open"))
        || pos == Some("ahead")
        || position.is_null()
        || (pos == Some("equal") && !descends)
    {
        Vec::new()
    } else if pos == Some("behind") {
        pr_obtainable()
    } else {
        let pending_checks = py_eq(
            py_subscript(py_subscript(fact, "checks")?, "state")?,
            &s("pending"),
        );
        let undecided = requires_pr_approved && !decided(fact)?;
        if !objection && (pending_checks || undecided) {
            pr_obtainable()
        } else {
            Vec::new()
        }
    };
    Ok(PrPart {
        requirements,
        pending_query: false,
        obtainable,
        fact: fact.clone(),
    })
}

/// `_evaluate_acceptance(repo_root, state, work_item_id, work_item, effective)` (line 1971): the
/// keys `evaluate_gate` merges, in the Python's order.
fn evaluate_acceptance(
    cx: Gp<'_>,
    repo_root: &Path,
    work_item_id: &Value,
    work_item: &Value,
    effective: &Value,
) -> R<Vec<(&'static str, Value)>> {
    let section = py_subscript(py_subscript(effective, "policy")?, "acceptance")?;
    let anchor = anchor_of(cx, repo_root, work_item_id, work_item)?;
    let mut requirements = vec![acceptance_registry_requirement(cx, repo_root, work_item)?];
    // `except Exception: approval_current = False`; a refusal of the port's JSON domain is no
    // Python exception: it fails closed
    let approval_current = match py_subscript(work_item, "base_commit")
        .map_err(Error::from)
        .and_then(|base| {
            approval_is_current(
                cx.git,
                repo_root,
                work_item,
                &s("implementation"),
                base,
                "HEAD",
            )
        }) {
        Ok(current) => current,
        Err(e) if e.is_parity_domain_refusal() => return Err(e),
        Err(_) => false,
    };
    let approval = get(work_item, "technical_approval")?;
    requirements.push(req(
        "technical_approval_current",
        approval_current,
        if approval_current {
            "the technical approval is CURRENT for the content now"
        } else {
            "there is no CURRENT technical approval for the content now"
        }
        .to_owned(),
    ));
    let gated = if approval_current {
        anchor.as_ref()
    } else {
        None
    };
    let (functional_req, functional_obtainable, functional_inputs) = acceptance_functional(
        cx,
        repo_root,
        work_item_id,
        work_item,
        gated,
        py_subscript(section, "required_flows")?,
    )?;
    requirements.push(functional_req);
    let require_ci = py_truthy(py_subscript(section, "require_ci")?);
    let requires_pr_approved = py_truthy(py_subscript(section, "requires_pr_approved")?);
    let pr = acceptance_pr(
        cx,
        repo_root,
        work_item_id,
        work_item,
        gated,
        require_ci,
        requires_pr_approved,
    )?;
    requirements.extend(pr.requirements);
    let mut obtainable = if functional_obtainable {
        vec![s(c::OBTAINABLE_FUNCTIONAL)]
    } else {
        Vec::new()
    };
    obtainable.extend(pr.obtainable);
    let met = requirements.iter().all(|r| r["met"] == Value::Bool(true));
    let non_pr_met = requirements
        .iter()
        .filter(|r| {
            matches!(
                r["id"].as_str(),
                Some(
                    "checkpoints_complete"
                        | "technical_approval_current"
                        | "functional_flows_passed"
                )
            )
        })
        .all(|r| r["met"] == Value::Bool(true));
    let fact = pr.fact;
    let technical = if approval.is_object() {
        obj(vec![
            ("basis", get(&approval, "basis")?),
            (
                "approved_review_content_id",
                get(&approval, "approved_review_content_id")?,
            ),
            ("recorded_at", get(&approval, "recorded_at")?),
        ])
    } else {
        Value::Null
    };
    let pr_evidence = if fact.is_null() {
        Value::Null
    } else {
        let provenance = or_empty(get(&fact, "provenance")?);
        obj(vec![
            ("fact_id", py_subscript(&fact, "fact_id")?.clone()),
            ("head", py_subscript(&fact, "head")?.clone()),
            ("provenance", get(&provenance, "source")?),
            ("raw_sha256", get(&provenance, "raw_sha256")?),
        ])
    };
    let evidence = obj(vec![
        (
            "anchor_commit",
            anchor.as_ref().map_or(Value::Null, |a| a["commit"].clone()),
        ),
        (
            "anchor_identity",
            anchor
                .as_ref()
                .map_or(Value::Null, |a| a["identity"].clone()),
        ),
        ("technical_approval", technical),
        ("functional", functional_inputs),
        ("pr", pr_evidence),
    ]);
    Ok(vec![
        ("requirements", Value::Array(requirements)),
        ("satisfiable", Value::Bool(met)),
        (
            "satisfiable_after_query",
            Value::Bool(pr.pending_query && non_pr_met),
        ),
        ("pending_query", Value::Bool(pr.pending_query)),
        ("obtainable", Value::Array(obtainable)),
        ("evidence", evidence),
    ])
}

/// `_review_gate_inputs(repo_root, state, work_item_id, gate_id)` (line 1234): the wrapper's
/// status (through `status`), the latest verdict's binding fields, the bundle id and the two
/// ledger stages. `work_item_id` names a dict item of `state` (`evaluate_gate` checked it).
fn review_gate_inputs(
    status_seam: &dyn ReviewGateStatusSeam,
    repo_root: &Path,
    state: &Value,
    work_item_id: &Value,
    gate_id: &str,
) -> R<Value> {
    use crate::constants as k;
    let id = work_item_id.as_str().expect("a work item key is a str");
    let work_item = py_subscript(py_subscript(state, "work_items")?, id)?;
    let plan_stage = gate_id == "plan_approval";
    let status = if plan_stage {
        status_seam.plan_approval_gate_status(repo_root, state, work_item_id)?
    } else {
        status_seam.technical_approval_gate_status(repo_root, state, work_item_id)?
    };
    let feedback = crate::pure_state::review_bundles::read_review_feedback(repo_root, id)?;
    let fields = match &feedback {
        Some(text) => {
            let parsed = crate::feedback::parse_review_feedback_binding_fields(text);
            let opt = |v: Option<String>| v.map_or(Value::Null, Value::String);
            obj(vec![
                ("status", opt(parsed.status)),
                ("reviewed_bundle_id", opt(parsed.reviewed_bundle_id)),
                ("reviewed_base_commit", opt(parsed.reviewed_base_commit)),
                ("work_item", opt(parsed.work_item)),
            ])
        }
        None => Value::Object(Map::new()),
    };
    let mut bundle_id = get(py_subscript(&status, "inputs")?, "bundle_id")?;
    if bundle_id.is_null() && plan_stage {
        // `except Exception: bundle_id = None`
        bundle_id = crate::fingerprint_io::resolve_bundle_dir(repo_root, id, Some("plan"))
            .ok()
            .and_then(|rel| {
                crate::fingerprint_manifest::compute_bundle_id(
                    &crate::pyfmt::os::py_join(repo_root, &rel),
                    None,
                )
                .ok()
            })
            .map_or(Value::Null, |(digest, _)| Value::String(digest));
    }
    let (local, manual) = if plan_stage {
        let stages = crate::pure_state::validate_leaf::normalize_plan_review_stages(&or_empty(
            get(work_item, "plan_review_stages")?,
        ))?;
        (
            get(&stages, k::LOCAL_MODEL_PLAN_REVIEW)?,
            get(&stages, k::MANUAL_EXTERNAL_PLAN_REVIEW)?,
        )
    } else {
        let stages = crate::pure_state::validate_leaf::normalize_implementation_review_stages(
            &or_empty(get(work_item, "implementation_review_stages")?),
        )?;
        (
            get(&stages, k::LOCAL_MODEL_IMPLEMENTATION_REVIEW)?,
            get(&stages, k::MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW)?,
        )
    };
    let review_content_id = get(
        py_subscript(&status, "inputs")?,
        "current_review_content_id",
    )?;
    Ok(obj(vec![
        ("status", status),
        ("fields", fields),
        ("bundle_id", bundle_id),
        ("local", local),
        ("manual", manual),
        ("review_content_id", review_content_id),
    ]))
}

/// `evaluate_gate(repo_root, state, work_item_id, gate_id)` (line 1301): `{gate, mode, source,
/// policy_digest, satisfiable, obtainable, digests, requirements, ...}`; writes nothing.
pub fn evaluate_gate(
    cx: Gp<'_>,
    status_seam: &dyn ReviewGateStatusSeam,
    repo_root: &Path,
    state: &Value,
    work_item_id: &Value,
    gate_id: &Value,
) -> R<Value> {
    let work_item = ev::work_item(state, work_item_id)?;
    let effective = history::effective_policy(cx, repo_root, state, false)?;
    let mode = ev::gate_mode(
        &effective,
        gate_id,
        &get(&work_item, "governing_workflow_version")?,
    )?;
    let mut result = Map::new();
    result.insert("gate".into(), gate_id.clone());
    result.insert("mode".into(), Value::String(mode.clone()));
    result.insert("source".into(), py_subscript(&effective, "source")?.clone());
    result.insert(
        "policy_digest".into(),
        py_subscript(&effective, "digest")?.clone(),
    );
    result.insert("satisfiable".into(), Value::Bool(false));
    result.insert("obtainable".into(), Value::Array(Vec::new()));
    result.insert(
        "digests".into(),
        obj(vec![
            (
                "file",
                py_subscript(py_subscript(&effective, "file")?, "sha256")?.clone(),
            ),
            (
                "adopted",
                py_subscript(py_subscript(&effective, "base")?, "sha256")?.clone(),
            ),
            (
                "floor",
                py_subscript(py_subscript(&effective, "floor")?, "digest")?.clone(),
            ),
        ]),
    );
    let gate = gate_id.as_str().expect("gate_mode accepted it");
    if mode == "human" {
        result.insert(
            "requirements".into(),
            Value::Array(vec![req(
                "human_gate",
                false,
                format!("{gate} is a human gate; a person decides it"),
            )]),
        );
        return Ok(Value::Object(result));
    }
    if gate == "acceptance" {
        for (key, value) in
            evaluate_acceptance(cx, repo_root, work_item_id, &work_item, &effective)?
        {
            result.insert(key.into(), value);
        }
        return Ok(Value::Object(result));
    }
    let inputs = review_gate_inputs(status_seam, repo_root, state, work_item_id, gate)?;
    let require = py_subscript(
        py_subscript(py_subscript(&effective, "policy")?, gate)?,
        "require",
    )?;
    let requirements = ev::review_gate_requirements(&inputs, require)?;
    let satisfiable = requirements.iter().all(|r| py_truthy(&r["met"]));
    result.insert("requirements".into(), Value::Array(requirements));
    result.insert("satisfiable".into(), Value::Bool(satisfiable));
    result.insert("bundle_id".into(), inputs["bundle_id"].clone());
    let status = &inputs["status"];
    let digest_of = obj(vec![
        ("reachable", py_subscript(status, "reachable")?.clone()),
        ("cause", py_subscript(status, "cause")?.clone()),
    ]);
    let gate_status_digest = sha256_hex(&canonical_bytes(&digest_of)?);
    result.insert(
        "evidence".into(),
        obj(vec![
            ("review_content_id", inputs["review_content_id"].clone()),
            ("bundle_id", inputs["bundle_id"].clone()),
            ("gate_status_digest", Value::String(gate_status_digest)),
            (
                "ledger",
                obj(vec![
                    ("local", inputs["local"].clone()),
                    ("manual", inputs["manual"].clone()),
                ]),
            ),
        ]),
    );
    Ok(Value::Object(result))
}

/// `assert_acceptance_evidence_current(repo_root, state, work_item_id)` (line 2019): the
/// evaluation when the acceptance gate is `automatic` and `satisfiable`, else
/// `AcceptanceEvidenceNotCurrentError` naming every unmet requirement.
pub fn assert_acceptance_evidence_current(
    cx: Gp<'_>,
    status_seam: &dyn ReviewGateStatusSeam,
    repo_root: &Path,
    state: &Value,
    work_item_id: &Value,
) -> R<Value> {
    let evaluation = evaluate_gate(
        cx,
        status_seam,
        repo_root,
        state,
        work_item_id,
        &s("acceptance"),
    )?;
    let automatic = evaluation["mode"].as_str() == Some("automatic");
    if !automatic || !py_truthy(&evaluation["satisfiable"]) {
        let unmet: Vec<String> = evaluation["requirements"]
            .as_array()
            .expect("a list")
            .iter()
            .filter(|r| !py_truthy(&r["met"]))
            .map(|r| format!("{}: {}", py_str_value(&r["id"]), py_str_value(&r["detail"])))
            .collect();
        return Err(Error::workflow(
            "AcceptanceEvidenceNotCurrentError",
            format!(
                "{}: the acceptance gate is not satisfiable by policy (mode {}); unmet: {}",
                py_str_value(work_item_id),
                py_repr_value(&evaluation["mode"]),
                py_repr_list(&unmet)
            ),
        ));
    }
    Ok(evaluation)
}

/// `pr_approved_requirements(repo_root, state, work_item_id)` (line 2040): `pr_fact_current` and
/// `pr_approved` on the stored `workflow_gh` fact, unmet ones included.
pub fn pr_approved_requirements(
    cx: Gp<'_>,
    repo_root: &Path,
    state: &Value,
    work_item_id: &Value,
) -> R<Vec<Value>> {
    let work_item = ev::work_item(state, work_item_id)?;
    let anchor = anchor_of(cx, repo_root, work_item_id, &work_item)?;
    let pr = acceptance_pr(
        cx,
        repo_root,
        work_item_id,
        &work_item,
        anchor.as_ref(),
        false,
        true,
    )?;
    Ok(pr
        .requirements
        .into_iter()
        .filter(|r| matches!(r["id"].as_str(), Some("pr_fact_current" | "pr_approved")))
        .collect())
}
