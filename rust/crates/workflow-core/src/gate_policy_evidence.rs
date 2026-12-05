//! The pure gate and evidence helpers of `workflow_gate_policy.py` (port slice GP-1): `verify`'s
//! unreferenced runs, `gate_mode`, the reviewer families, the ledger digest, the review gate's
//! requirements, and the evidence helpers that read only the state they are given (the shape of
//! `gate_evidence`, the cause table's keys, the shared reopen predicate, the query trigger).
//! The evidence functions that recompute an identity at a commit (`identity_at`,
//! `position_of`, the ingests, the acceptance evaluation) run git and are slice GP-3.
//!
//! Every argument an agent can write is a decoded JSON value, and a wrong type raises CPython
//! 3.14's own exception (D-011).

use serde_json::{json, Map, Value};

use crate::errors::WorkflowError;
use crate::gate_policy::{always_human, canonical_bytes, sha256_re_matches};
use crate::gate_policy_constants as c;
use crate::json::compact_bytes;
use crate::pyfmt::conv::{py_getitem, PyInt};
use crate::pyfmt::digest::sha256_hex;
use crate::pyfmt::ops::{
    py_contains, py_get, py_gt, py_items, py_iter, py_key, py_lt, py_sorted, py_subscript, Hashing,
    PyKey,
};
use crate::pyfmt::setorder::frozenset_of;
use crate::pyfmt::{
    py_eq, py_int, py_lower, py_repr_list, py_repr_str, py_repr_value, py_str_value, py_strip,
    py_truthy, py_type_name,
};

type R<T> = Result<T, WorkflowError>;

fn builtin(class: &'static str, message: impl Into<String>) -> WorkflowError {
    WorkflowError::builtin(class, message)
}

fn is_str(v: &Value, s: &str) -> bool {
    v.as_str() == Some(s)
}

/// `x or {}` of a decoded JSON value.
fn or_empty(v: Option<&Value>) -> Value {
    match v {
        Some(v) if py_truthy(v) => v.clone(),
        _ => Value::Object(Map::new()),
    }
}

/// `x.get(key)`, `None` as JSON `null`.
fn get_or_null(x: &Value, key: &str) -> R<Value> {
    Ok(py_get(x, key)?.cloned().unwrap_or(Value::Null))
}

// ---------------------------------------------------------------------------------------------
// verify, gates, reviewer families
// ---------------------------------------------------------------------------------------------

const LEDGER_KEYS: [&str; 2] = ["plan_review_stages", "implementation_review_stages"];

/// `unreferenced_runs(state)` (line 1087): `<work item>/<stage>` of every review-stage ledger
/// entry that carries `verdict_sha256` but a null `run_ref`.
pub fn unreferenced_runs(state: &Value) -> R<Vec<String>> {
    let state = or_empty(Some(state));
    let work_items = or_empty(py_get(&state, "work_items")?);
    let mut items = py_items(&work_items)?;
    items.sort_by(|a, b| a.0.cmp(b.0));
    let mut found = Vec::new();
    for (work_item_id, work_item) in items {
        let Value::Object(work_item) = work_item else {
            continue;
        };
        for key in LEDGER_KEYS {
            let Some(Value::Object(ledger)) = work_item.get(key) else {
                continue;
            };
            let mut stages: Vec<(&String, &Value)> = ledger.iter().collect();
            stages.sort_by(|a, b| a.0.cmp(b.0));
            for (stage, entry) in stages {
                if let Value::Object(e) = entry {
                    if e.contains_key("verdict_sha256")
                        && e.get("run_ref").is_none_or(Value::is_null)
                    {
                        found.push(format!("{work_item_id}/{stage}"));
                    }
                }
            }
        }
    }
    Ok(found)
}

/// `gate_mode(effective, gate_id, governing_version)` (line 1184): `human` or `automatic`.
pub fn gate_mode(effective: &Value, gate_id: &Value, governing_version: &Value) -> R<String> {
    let gate = match gate_id {
        Value::String(g) if c::GATE_IDS.contains(&g.as_str()) => g.as_str(),
        _ => {
            let ids: Vec<String> = c::GATE_IDS.iter().map(|s| (*s).to_owned()).collect();
            return Err(WorkflowError::new(
                "GatePolicyError",
                format!(
                    "unknown gate {}; expected one of {}",
                    py_repr_value(gate_id),
                    py_repr_list(&ids)
                ),
            ));
        }
    };
    let key = py_key(governing_version, Hashing::SetElement)?;
    if always_human(gate)
        .iter()
        .any(|v| key == PyKey::Str((*v).to_owned()))
    {
        return Ok("human".to_owned());
    }
    let human = py_subscript(
        py_subscript(py_subscript(effective, "policy")?, gate)?,
        "human",
    )?;
    Ok(if py_truthy(human) {
        "human"
    } else {
        "automatic"
    }
    .to_owned())
}

/// `reviewer_family(value)` (line 1198): the value stripped and lowercased, up to the first
/// `/`, `:` or space; `None` for a non-str or an empty result.
pub fn reviewer_family(value: &Value) -> Option<String> {
    let Value::String(s) = value else {
        return None;
    };
    let normalized = py_lower(py_strip(s));
    if normalized.is_empty() {
        return None;
    }
    let first = normalized
        .split(['/', ':', ' '])
        .next()
        .expect("split yields one piece");
    (!first.is_empty()).then(|| first.to_owned())
}

/// `distinct_reviewer_models(local_entry, manual_entry)` (line 1212): `(met, detail)`.
pub fn distinct_reviewer_models(local_entry: &Value, manual_entry: &Value) -> R<(bool, String)> {
    let local = reviewer_family(&get_or_null(
        &or_empty(Some(local_entry)),
        "reviewer_model",
    )?);
    let manual = reviewer_family(&get_or_null(
        &or_empty(Some(manual_entry)),
        "reviewer_model",
    )?);
    match (local, manual) {
        (Some(l), Some(m)) if l == m => Ok((
            false,
            format!(
                "both stages declare the family {}; they must differ",
                py_repr_str(&l)
            ),
        )),
        (Some(l), Some(m)) => Ok((
            true,
            format!(
                "families {} and {} differ",
                py_repr_str(&l),
                py_repr_str(&m)
            ),
        )),
        (l, m) => {
            let missing: Vec<&str> = [("local", l.is_none()), ("manual", m.is_none())]
                .into_iter()
                .filter(|(_, absent)| *absent)
                .map(|(name, _)| name)
                .collect();
            Ok((
                false,
                format!(
                    "the {} stage records no reviewer_model; both stages must declare a \
                     `Reviewer model:` of a different family",
                    missing.join(" and ")
                ),
            ))
        }
    }
}

/// `ledger_entry_sha256(entry)` (line 1227): the sha256 of the canonical bytes, `None` for
/// `None`.
pub fn ledger_entry_sha256(entry: &Value) -> R<Option<String>> {
    if entry.is_null() {
        return Ok(None);
    }
    Ok(Some(sha256_hex(&canonical_bytes(entry)?)))
}

fn requirement(id: &str, met: bool, detail: String) -> Value {
    json!({"id": id, "met": met, "detail": detail})
}

/// `_review_gate_requirements(inputs, require)` (line 1269): the requirements of a plan or
/// technical gate in `automatic` mode, from the inputs `_review_gate_inputs` gathered.
pub fn review_gate_requirements(inputs: &Value, require: &Value) -> R<Vec<Value>> {
    let status = py_subscript(inputs, "status")?;
    let fields = py_subscript(inputs, "fields")?;
    let reachable = py_truthy(py_subscript(status, "reachable")?);
    let detail = if reachable {
        "the approval gate is reachable".to_owned()
    } else {
        format!(
            "the approval gate is not reachable: {}",
            py_str_value(py_subscript(status, "cause")?)
        )
    };
    let mut requirements = vec![requirement("gate_reachable", reachable, detail)];
    let verdict = get_or_null(fields, "status")?;
    let bound = if is_str(&verdict, "APPROVE") {
        let bundle_id = py_subscript(inputs, "bundle_id")?;
        !bundle_id.is_null() && py_eq(&get_or_null(fields, "reviewed_bundle_id")?, bundle_id)
    } else {
        false
    };
    let detail = if bound {
        "the latest verdict is APPROVE and names the current bundle".to_owned()
    } else {
        let reviewed = get_or_null(fields, "reviewed_bundle_id")?;
        format!(
            "the latest verdict is {} naming bundle {}; APPROVE naming the current bundle {} is \
             required",
            py_repr_value(&verdict),
            py_repr_value(&reviewed),
            py_repr_value(py_subscript(inputs, "bundle_id")?)
        )
    };
    requirements.push(requirement("verdict_approve_bound", bound, detail));
    for name in py_iter(require)? {
        if is_str(&name, "distinct_reviewer_models") {
            let (met, detail) = distinct_reviewer_models(
                py_subscript(inputs, "local")?,
                py_subscript(inputs, "manual")?,
            )?;
            requirements.push(requirement("distinct_reviewer_models", met, detail));
        }
    }
    let entries = [
        ("local", py_subscript(inputs, "local")?),
        ("manual", py_subscript(inputs, "manual")?),
    ];
    let mut unaudited = Vec::new();
    for (label, entry) in entries {
        if entry.is_null() || !py_truthy(&get_or_null(entry, "verdict_sha256")?) {
            unaudited.push(label);
        }
    }
    let detail = if unaudited.is_empty() {
        "both stages carry the audit keys".to_owned()
    } else {
        format!(
            "the {} stage was recorded without verdict_sha256 (while its gate was human); turn \
             that gate human with \"human_approval\": true, or withdraw and re-review",
            unaudited.join(" and ")
        )
    };
    requirements.push(requirement(
        "review_evidence_audited",
        unaudited.is_empty(),
        detail,
    ));
    Ok(requirements)
}

/// `_req(requirement_id, met, detail)` (line 1849).
pub fn req(requirement_id: &Value, met: &Value, detail: &Value) -> Value {
    let mut m = Map::new();
    m.insert("id".to_owned(), requirement_id.clone());
    m.insert("met".to_owned(), Value::Bool(py_truthy(met)));
    m.insert("detail".to_owned(), detail.clone());
    Value::Object(m)
}

/// `requires_pr_approved(effective)` (line 2031).
pub fn requires_pr_approved(effective: &Value) -> R<bool> {
    Ok(py_truthy(py_subscript(
        py_subscript(py_subscript(effective, "policy")?, "acceptance")?,
        "requires_pr_approved",
    )?))
}

// ---------------------------------------------------------------------------------------------
// gate evidence
// ---------------------------------------------------------------------------------------------

/// `is_retired_legacy_item(work_item)` (line 1364).
pub fn is_retired_legacy_item(work_item: &Value) -> bool {
    let Value::Object(w) = work_item else {
        return false;
    };
    let approval = w.get("technical_approval");
    w.get("phase")
        .is_some_and(|v| is_str(v, "MILESTONE_COMPLETE"))
        && w.get("governing_workflow_version")
            .is_some_and(|v| is_str(v, "1"))
        && matches!(approval, Some(Value::Object(a)) if a.get("basis").is_some_and(|b| is_str(b, "LEGACY_V1")))
}

/// `empty_gate_evidence()` (line 1394).
pub fn empty_gate_evidence() -> Value {
    json!({"functional": {}, "pr": null, "pr_reported": null,
           "pr_keys": {"reopened_for": [], "applied": [], "ingest_seq": 0}})
}

/// `gate_evidence_of(work_item)` (line 1399): a copy of the item's `gate_evidence`, every key
/// present. The keys taken are `GATE_EVIDENCE_KEYS & set(stored)`; they all exist in the result
/// already, so the set's order does not show.
pub fn gate_evidence_of(work_item: &Value) -> R<Value> {
    let stored = or_empty(py_get(work_item, c::GATE_EVIDENCE_KEY)?);
    let mut evidence = empty_gate_evidence();
    let present = frozenset_of(&stored)?;
    for key in c::GATE_EVIDENCE_KEYS {
        if present.contains(&Value::String((*key).to_owned())) {
            evidence[*key] = py_subscript(&stored, key)?.clone();
        }
    }
    Ok(evidence)
}

fn is_int(v: &Value) -> bool {
    matches!(v, Value::Number(_))
}

/// `int >= 1` / `int >= 0` of an `int` value.
fn int_at_least(v: &Value, one: bool) -> bool {
    py_int(v).is_some_and(|(neg, d)| !neg && (!one || d != "0"))
}

/// `_fact_errors(label, fact, source)` (line 1408).
pub fn fact_errors(label: &str, fact: &Value, source: &str) -> Vec<String> {
    let f = match fact {
        Value::Null => return Vec::new(),
        Value::Object(f) => f,
        _ => return vec![format!("{label} must be an object or null")],
    };
    let mut expected: Vec<&str> = c::_FACT_FIELDS.to_vec();
    expected.extend([
        "identity_at_head",
        "observed_at",
        "fact_id",
        "ingest_seq",
        "provenance",
        "repository",
        "queried_commit",
    ]);
    let mut keys: Vec<String> = f
        .keys()
        .filter(|k| !expected.contains(&k.as_str()))
        .cloned()
        .collect();
    keys.extend(
        expected
            .iter()
            .filter(|e| !f.contains_key(**e))
            .map(|e| (*e).to_owned()),
    );
    keys.sort();
    let mut errors: Vec<String> = keys
        .into_iter()
        .map(|k| format!("{label} key {} is unexpected or missing", py_repr_str(&k)))
        .collect();
    if !errors.is_empty() {
        return errors;
    }
    let state = &f["state"];
    if !["open", "closed", "merged", "none"]
        .iter()
        .any(|s| is_str(state, s))
    {
        errors.push(format!("{label}.state is {}", py_repr_value(state)));
    }
    let seq = &f["ingest_seq"];
    if !is_int(seq) || !int_at_least(seq, true) {
        errors.push(format!("{label}.ingest_seq must be a positive integer"));
    }
    match &f["provenance"] {
        Value::Object(p) if p.get("source").is_some_and(|s| is_str(s, source)) => {
            if source == c::SOURCE_WORKFLOW_GH {
                for key in ["gh_path", "gh_sha256"] {
                    if !p.get(key).is_some_and(py_truthy) {
                        errors.push(format!(
                            "{label}.provenance.{key} is required for a workflow_gh fact"
                        ));
                    }
                }
                if let Some(gh) = p.get("gh_sha256").filter(|v| py_truthy(v)) {
                    if !sha256_re_matches(&py_str_value(gh)) {
                        errors.push(format!("{label}.provenance.gh_sha256 must be 64 hex"));
                    }
                }
            }
        }
        _ => errors.push(format!(
            "{label}.provenance.source must be {}",
            py_repr_str(source)
        )),
    }
    errors
}

/// `gate_evidence_errors(evidence)` (line 1436): the shape errors of an item's
/// `gate_evidence`; an unknown key is rejected.
pub fn gate_evidence_errors(evidence: &Value) -> Vec<String> {
    let Value::Object(e) = evidence else {
        return vec!["gate_evidence must be an object".to_owned()];
    };
    let mut unknown: Vec<&String> = e
        .keys()
        .filter(|k| !c::GATE_EVIDENCE_KEYS.contains(&k.as_str()))
        .collect();
    unknown.sort();
    let mut errors: Vec<String> = unknown
        .into_iter()
        .map(|k| format!("gate_evidence key {} is unknown", py_repr_str(k)))
        .collect();
    let empty = Value::Object(Map::new());
    match e.get("functional").unwrap_or(&empty) {
        Value::Object(functional) => {
            let mut flows: Vec<(&String, &Value)> = functional.iter().collect();
            flows.sort_by(|a, b| a.0.cmp(b.0));
            for (flow_id, record) in flows {
                let ok = match record {
                    Value::Object(r) => {
                        r.get("flow_id").is_some_and(|v| is_str(v, flow_id))
                            && c::_FUNCTIONAL_FIELDS.iter().all(|k| r.contains_key(*k))
                            && r.get("status").is_some_and(|s| {
                                c::_FUNCTIONAL_STATUSES.iter().any(|t| is_str(s, t))
                            })
                    }
                    _ => false,
                };
                if !ok {
                    errors.push(format!(
                        "gate_evidence.functional[{}] is malformed",
                        py_repr_str(flow_id)
                    ));
                }
            }
        }
        _ => errors.push("gate_evidence.functional must be an object".to_owned()),
    }
    let pr = e.get("pr").unwrap_or(&Value::Null);
    let reported = e.get("pr_reported").unwrap_or(&Value::Null);
    errors.extend(fact_errors("gate_evidence.pr", pr, c::SOURCE_WORKFLOW_GH));
    errors.extend(fact_errors(
        "gate_evidence.pr_reported",
        reported,
        c::SOURCE_ORCHESTRATOR_FORGE,
    ));
    let default_keys = empty_gate_evidence()["pr_keys"].clone();
    let keys = e.get("pr_keys").unwrap_or(&default_keys);
    let exact = match keys {
        Value::Object(k) => {
            k.len() == c::PR_KEYS_FIELDS.len()
                && c::PR_KEYS_FIELDS.iter().all(|f| k.contains_key(*f))
        }
        _ => false,
    };
    if !exact {
        let mut names: Vec<String> = c::PR_KEYS_FIELDS.iter().map(|s| (*s).to_owned()).collect();
        names.sort();
        errors.push(format!(
            "gate_evidence.pr_keys must have exactly {}",
            py_repr_list(&names)
        ));
        return errors;
    }
    for name in ["reopened_for", "applied"] {
        let ok = match &keys[name] {
            Value::Array(items) => items.iter().all(Value::is_string),
            _ => false,
        };
        if !ok {
            errors.push(format!(
                "gate_evidence.pr_keys.{name} must be a list of strings"
            ));
        }
    }
    let seq = &keys["ingest_seq"];
    if !is_int(seq) || !int_at_least(seq, false) {
        errors.push("gate_evidence.pr_keys.ingest_seq must be a non-negative integer".to_owned());
    } else {
        let seqs: Vec<&Value> = [pr, reported]
            .into_iter()
            .filter_map(|f| f.as_object().and_then(|o| o.get("ingest_seq")))
            .filter(|s| s.is_number() || s.is_boolean())
            .collect();
        if let Some(first) = seqs.first() {
            let mut max = *first;
            for s in &seqs[1..] {
                if py_gt(s, max).expect("ints order") {
                    max = s;
                }
            }
            if py_lt(seq, max).expect("ints order") {
                errors.push(
                    "gate_evidence.pr_keys.ingest_seq is behind a stored fact's ingest_seq"
                        .to_owned(),
                );
            }
        }
    }
    errors
}

/// `key_string(*parts)` (line 1468): `json.dumps(list(parts), separators=(",", ":"),
/// ensure_ascii=False)` (keys in insertion order). Nesting past the writer's limit is refused
/// (DIV-NESTING).
pub fn key_string(parts: &[Value]) -> R<String> {
    let bytes = compact_bytes(&Value::Array(parts.to_vec()))
        .map_err(|e| builtin("ValueError", e.to_string()))?;
    Ok(String::from_utf8(bytes).expect("the writer emits UTF-8"))
}

/// `_work_item(state, work_item_id)` (line 1536): the item, or `GatePolicyError` when it is not
/// a dict.
pub fn work_item(state: &Value, work_item_id: &Value) -> R<Value> {
    let work_items = or_empty(py_get(state, "work_items")?);
    let Value::Object(items) = &work_items else {
        return Err(builtin(
            "AttributeError",
            format!(
                "'{}' object has no attribute 'get'",
                py_type_name(&work_items)
            ),
        ));
    };
    let item = match py_key(work_item_id, Hashing::DictKey)? {
        PyKey::Str(s) => items.get(&s),
        _ => None,
    };
    match item {
        Some(item @ Value::Object(_)) => Ok(item.clone()),
        _ => Err(WorkflowError::new(
            "GatePolicyError",
            format!("{} names no work item", py_repr_value(work_item_id)),
        )),
    }
}

/// The position `x[key]` reads in a list (`py_getitem` validated it first).
fn list_index(len: usize, key: &Value) -> usize {
    let n = PyInt::from_value(key)
        .and_then(|i| i.to_i64())
        .expect("py_getitem accepted the index");
    let len = i64::try_from(len).expect("a list length fits i64");
    usize::try_from(if n < 0 { n + len } else { n }).expect("in range")
}

/// `_with_evidence(state, work_item_id, evidence)` (line 1543): a copy of `state` with the
/// item's `gate_evidence` set.
pub fn with_evidence(state: &Value, work_item_id: &Value, evidence: &Value) -> R<Value> {
    let mut new_state = state.clone();
    let work_items = py_subscript(&new_state, "work_items")?;
    let item = py_getitem(work_items, work_item_id)?;
    if !item.is_object() {
        return Err(builtin(
            "TypeError",
            match item {
                Value::Array(_) => "list indices must be integers or slices, not str".to_owned(),
                other => format!(
                    "'{}' object does not support item assignment",
                    py_type_name(&other)
                ),
            },
        ));
    }
    let slot = match &mut new_state["work_items"] {
        Value::Object(o) => o
            .get_mut(work_item_id.as_str().expect("a dict key is a str"))
            .expect("read above"),
        Value::Array(a) => {
            let at = list_index(a.len(), work_item_id);
            &mut a[at]
        }
        _ => unreachable!("only a dict or a list holds a dict item"),
    };
    slot[c::GATE_EVIDENCE_KEY] = evidence.clone();
    Ok(new_state)
}

/// `x += 1` of a decoded JSON value.
fn py_iadd_one(v: &Value) -> R<Value> {
    if let Some(n) = PyInt::from_value(v) {
        return Ok(n.plus_one().to_value());
    }
    Err(builtin(
        "TypeError",
        match v {
            Value::String(_) => "can only concatenate str (not \"int\") to str".to_owned(),
            Value::Array(_) => "'int' object is not iterable".to_owned(),
            other => format!(
                "unsupported operand type(s) for +=: '{}' and 'int'",
                py_type_name(other)
            ),
        },
    ))
}

/// `_next_seq(evidence)` (line 1549): `evidence["pr_keys"]["ingest_seq"] += 1`, in place;
/// answers the new value.
pub fn next_seq(evidence: &mut Value) -> R<Value> {
    let keys = py_subscript(evidence, "pr_keys")?;
    let next = py_iadd_one(py_subscript(keys, "ingest_seq")?)?;
    evidence["pr_keys"]["ingest_seq"] = next.clone();
    Ok(next)
}

// ---------------------------------------------------------------------------------------------
// the cause table and the query trigger
// ---------------------------------------------------------------------------------------------

fn pr_number(fact: &Value) -> R<Value> {
    get_or_null(&or_empty(py_get(fact, "pr")?), "number")
}

/// `cause_key(cause, fact)` (line 1664): the semantic key of `cause` for `fact`, `None` without a
/// pull-request number.
pub fn cause_key(cause: &Value, fact: &Value) -> R<Option<String>> {
    let number = pr_number(fact)?;
    if number.is_null() {
        return Ok(None);
    }
    let parts = if is_str(cause, "content_changed") {
        vec![
            number,
            cause.clone(),
            py_subscript(fact, "head")?.clone(),
            get_or_null(fact, "identity_at_head")?,
        ]
    } else if is_str(cause, "changes_requested") {
        vec![
            number,
            cause.clone(),
            py_subscript(fact, "head")?.clone(),
            py_subscript(fact, "reviewed_head")?.clone(),
            py_subscript(fact, "review_id")?.clone(),
        ]
    } else if is_str(cause, "checks_failed") {
        let head = py_subscript(fact, "head")?.clone();
        let failing = py_subscript(py_subscript(fact, "checks")?, "failing")?;
        vec![
            number,
            cause.clone(),
            head,
            Value::Array(py_sorted(&py_iter(failing)?)?),
        ]
    } else {
        return Err(WorkflowError::new(
            "GatePolicyError",
            format!("unknown cause {}", py_repr_value(cause)),
        ));
    };
    key_string(&parts).map(Some)
}

/// `evidential_causes(position, fact)` (line 1679): the causes a fact evidences at `position`.
pub fn evidential_causes(position: &Value, fact: &Value) -> R<Vec<String>> {
    if position.is_null() || is_str(&get_or_null(fact, "state")?, "none") {
        return Ok(Vec::new());
    }
    if is_str(position, "ahead") {
        return Ok(vec!["content_changed".to_owned()]);
    }
    if !is_str(position, "equal") {
        return Ok(Vec::new());
    }
    let mut causes = Vec::new();
    if is_str(py_subscript(fact, "review_decision")?, "CHANGES_REQUESTED")
        && py_eq(
            py_subscript(fact, "reviewed_head")?,
            py_subscript(fact, "head")?,
        )
    {
        causes.push("changes_requested".to_owned());
    }
    if is_str(
        py_subscript(py_subscript(fact, "checks")?, "state")?,
        "failure",
    ) {
        causes.push("checks_failed".to_owned());
    }
    Ok(causes)
}

/// `pr_key_actionable(policy, fact, cause)` (line 1697): the one shared reopen predicate.
pub fn pr_key_actionable(policy: &Value, fact: &Value, cause: &Value) -> R<bool> {
    if !fact.is_object() {
        return Ok(false);
    }
    let source = get_or_null(&or_empty(py_get(fact, "provenance")?), "source")?;
    if !is_str(&source, c::SOURCE_WORKFLOW_GH) {
        return Ok(false);
    }
    let section = py_subscript(policy, "pr_review")?;
    if !py_truthy(py_subscript(section, "enabled")?)
        || !is_str(&get_or_null(fact, "state")?, "open")
    {
        return Ok(false);
    }
    if is_str(cause, "content_changed") {
        return Ok(true);
    }
    if !py_contains(cause, py_subscript(section, "reopen_on")?)? {
        return Ok(false);
    }
    Ok(match py_key(cause, Hashing::SetElement)? {
        PyKey::Str(s) => c::REOPEN_CAUSES.contains(&s.as_str()),
        _ => false,
    })
}

/// `_fact_signature(fact)` (line 1742), the tuple as a list.
pub fn fact_signature(fact: &Value) -> R<Value> {
    let number = pr_number(fact)?;
    let state = py_subscript(fact, "state")?.clone();
    let head = py_subscript(fact, "head")?.clone();
    let decision = py_subscript(fact, "review_decision")?.clone();
    let reviewed = py_subscript(fact, "reviewed_head")?.clone();
    let checks_state = py_subscript(py_subscript(fact, "checks")?, "state")?.clone();
    let failing = py_iter(py_subscript(py_subscript(fact, "checks")?, "failing")?)?;
    let review_id = py_subscript(fact, "review_id")?.clone();
    Ok(Value::Array(vec![
        number,
        state,
        head,
        decision,
        reviewed,
        checks_state,
        Value::Array(failing),
        review_id,
    ]))
}

/// `pr_query_trigger(state, work_item_id, policy)` (line 1747): whether the Workflow's own query
/// must run first.
pub fn pr_query_trigger(state: &Value, work_item_id: &Value, policy: &Value) -> R<bool> {
    if !py_truthy(py_subscript(py_subscript(policy, "pr_review")?, "enabled")?) {
        return Ok(false);
    }
    let evidence = gate_evidence_of(&work_item(state, work_item_id)?)?;
    let (reported, stored) = (&evidence["pr_reported"], &evidence["pr"]);
    if reported.is_null() {
        return Ok(false);
    }
    if stored.is_null() {
        return Ok(true);
    }
    let newer = py_gt(
        py_subscript(reported, "ingest_seq")?,
        py_subscript(stored, "ingest_seq")?,
    )?;
    Ok(newer && !py_eq(&fact_signature(reported)?, &fact_signature(stored)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_seq_adds_one_in_place() {
        let mut e = empty_gate_evidence();
        assert_eq!(next_seq(&mut e).unwrap(), json!(1));
        assert_eq!(e["pr_keys"]["ingest_seq"], json!(1));
        let mut e = json!({"pr_keys": {"ingest_seq": true}});
        assert_eq!(next_seq(&mut e).unwrap(), json!(2));
    }

    #[test]
    fn key_string_keeps_insertion_order() {
        let parts = vec![json!(1), json!({"b": 1, "a": "é\n"})];
        assert_eq!(key_string(&parts).unwrap(), "[1,{\"b\":1,\"a\":\"é\\n\"}]");
    }

    #[test]
    fn reviewer_family_splits_on_the_first_separator() {
        assert_eq!(
            reviewer_family(&json!("  Anthropic/claude ")),
            Some("anthropic".into())
        );
        assert_eq!(reviewer_family(&json!("/x")), None);
        assert_eq!(reviewer_family(&json!(" \t ")), None);
        assert_eq!(reviewer_family(&json!(1)), None);
    }
}
