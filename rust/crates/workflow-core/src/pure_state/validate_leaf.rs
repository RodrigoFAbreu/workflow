//! The leaf validators of `validate_state`'s closure (slice 3b): the work-item kind, the review
//! stage ledgers' key normalisation, the approval record and the ledger-entry audit.
//!
//! Every function takes the decoded JSON values Python takes (a hand-edited state, D-011) and
//! fails with the exception class and text CPython raises, wrong types included.

use serde_json::{Map, Value};

use super::raise;
use crate::constants as c;
use crate::errors::WorkflowError;
use crate::pyfmt::ops::{py_contains_str, py_get, py_items, py_iter, py_key, Hashing};
use crate::pyfmt::{
    py_eq, py_repr_list, py_repr_value, py_str_value, py_strip, py_truthy, py_type_name,
};

/// The value Python's `dict.get(key)` yields for a missing key.
pub(crate) static NULL: Value = Value::Null;

/// `x.get(key)` with `None` for a missing key (and the `AttributeError` of a non-dict `x`).
pub(crate) fn get<'a>(x: &'a Value, key: &str) -> Result<&'a Value, WorkflowError> {
    Ok(py_get(x, key)?.unwrap_or(&NULL))
}

/// `set(d) == {names}` for a dict `d` (the keys of a decoded object are distinct strings, as
/// are `names`).
pub(crate) fn keys_are(d: &Map<String, Value>, names: &[&str]) -> bool {
    d.len() == names.len() && names.iter().all(|n| d.contains_key(*n))
}

/// `isinstance(value, dict) and set(value) == {names}`.
pub(crate) fn is_dict_with_keys(value: &Value, names: &[&str]) -> bool {
    matches!(value, Value::Object(d) if keys_are(d, names))
}

fn lower_hex(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `re.fullmatch(r"[0-9a-f]{n}", s)`.
pub(crate) fn hex_fullmatch(s: &str, n: usize) -> bool {
    s.len() == n && lower_hex(s)
}

/// `re.match(r"^[0-9a-f]{n}$", s)`: `$` also accepts one trailing newline.
pub(crate) fn hex_match_dollar(s: &str, n: usize) -> bool {
    hex_fullmatch(s.strip_suffix('\n').unwrap_or(s), n)
}

/// `isinstance(value, int) and not isinstance(value, bool)`.
pub(crate) fn is_plain_int(value: &Value) -> bool {
    matches!(value, Value::Number(_))
}

/// `value in frozenset_of_strings`: an unhashable value is `TypeError`.
pub(crate) fn in_frozenset(value: &Value, members: &[&str]) -> Result<bool, WorkflowError> {
    py_key(value, Hashing::SetElement)?;
    Ok(value.as_str().is_some_and(|s| members.contains(&s)))
}

/// `value in tuple_of_strings` (equality only, nothing is hashed).
pub(crate) fn in_tuple(value: &Value, members: &[&str]) -> bool {
    value.as_str().is_some_and(|s| members.contains(&s))
}

fn sorted_strings(items: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = items.iter().map(|s| (*s).to_string()).collect();
    v.sort();
    v
}

/// `repr(sorted(items))` of a constant string set.
pub(crate) fn repr_sorted(items: &[&str]) -> String {
    py_repr_list(&sorted_strings(items))
}

/// `repr(list(items))` of a constant string tuple.
pub(crate) fn repr_list(items: &[&str]) -> String {
    py_repr_list(&items.iter().map(|s| (*s).to_string()).collect::<Vec<_>>())
}

// ---------------------------------------------------------------------------------------------
// validate_work_item_kind (line 227)

/// `validate_work_item_kind(work_item_kind)`: a controlled-vocabulary `str`, else
/// `InvalidWorkItemTypeError`.
pub fn validate_work_item_kind(work_item_kind: &Value) -> Result<(), WorkflowError> {
    match work_item_kind {
        Value::String(s) if c::WORK_ITEM_KINDS.contains(&s.as_str()) => Ok(()),
        other => Err(raise(
            "InvalidWorkItemTypeError",
            format!("unknown work_item_kind: {}", py_repr_value(other)),
        )),
    }
}

// ---------------------------------------------------------------------------------------------
// the review-stage ledgers' key normalisation (lines 13898-14020)

/// `_normalize_plan_review_stage_key(key)`: the two legacy lowercase tokens become their
/// canonical `SCREAMING_SNAKE_CASE` form, anything else passes through.
pub fn normalize_plan_review_stage_key(key: &Value) -> Value {
    match key.as_str() {
        Some("local_model_plan_review") => Value::String(c::LOCAL_MODEL_PLAN_REVIEW.to_string()),
        Some("manual_external_plan_review") => {
            Value::String(c::MANUAL_EXTERNAL_PLAN_REVIEW.to_string())
        }
        _ => key.clone(),
    }
}

/// `_normalize_implementation_review_stage_key(key)`: the identity.
pub fn normalize_implementation_review_stage_key(key: &Value) -> Value {
    key.clone()
}

fn normalize_stages(
    stages: &Value,
    label: &str,
    class: &str,
    canon: fn(&Value) -> Value,
) -> Result<Value, WorkflowError> {
    let mut normalized: Map<String, Value> = Map::new();
    let mut raw_key_by_canonical: Vec<(String, String)> = Vec::new();
    for (key, value) in py_items(stages)? {
        if key == "review_content_id" {
            normalized.insert(key.clone(), value.clone());
            continue;
        }
        let canonical = match canon(&Value::String(key.clone())) {
            Value::String(s) => s,
            _ => unreachable!("a str key normalises to a str"),
        };
        if let Some(existing) = normalized.get(&canonical) {
            if !py_eq(existing, value) {
                let raw = raw_key_by_canonical
                    .iter()
                    .find(|(c, _)| *c == canonical)
                    .map(|(_, r)| r.clone())
                    .ok_or_else(|| {
                        WorkflowError::builtin("KeyError", crate::pyfmt::py_repr_str(&canonical))
                    })?;
                return Err(raise(
                    class,
                    format!(
                        "{label}: raw keys {} and {} both normalize to {} but disagree: {} vs. {}",
                        crate::pyfmt::py_repr_str(&raw),
                        crate::pyfmt::py_repr_str(key),
                        crate::pyfmt::py_repr_str(&canonical),
                        py_repr_value(existing),
                        py_repr_value(value)
                    ),
                ));
            }
            continue;
        }
        normalized.insert(canonical.clone(), value.clone());
        raw_key_by_canonical.push((canonical, key.clone()));
    }
    Ok(Value::Object(normalized))
}

/// `normalize_plan_review_stages(stages)`: the dict keyed canonically; a byte-identical
/// duplicate collapses, a conflict is `AmbiguousPlanReviewStageKeyError`.
pub fn normalize_plan_review_stages(stages: &Value) -> Result<Value, WorkflowError> {
    normalize_stages(
        stages,
        "plan_review_stages",
        "AmbiguousPlanReviewStageKeyError",
        normalize_plan_review_stage_key,
    )
}

/// `normalize_implementation_review_stages(stages)`.
pub fn normalize_implementation_review_stages(stages: &Value) -> Result<Value, WorkflowError> {
    normalize_stages(
        stages,
        "implementation_review_stages",
        "AmbiguousImplementationReviewStageKeyError",
        normalize_implementation_review_stage_key,
    )
}

// ---------------------------------------------------------------------------------------------
// approval records (lines 14475-14660)

/// `validate_policy_satisfied_confirmation(value, policy_digest)`: exactly `policy:` plus the
/// record's own digest (`str()` of whatever the digest is).
pub fn validate_policy_satisfied_confirmation(
    value: &Value,
    policy_digest: &Value,
) -> Result<(), WorkflowError> {
    let expected = format!(
        "{}{}",
        c::POLICY_CONFIRMATION_PREFIX,
        py_str_value(policy_digest)
    );
    if value.as_str() != Some(expected.as_str()) {
        return Err(raise(
            "InvalidApprovalRecordError",
            format!(
                "a {} record's user_confirmation must be exactly {}, got {}",
                c::POLICY_SATISFIED,
                crate::pyfmt::py_repr_str(&expected),
                py_repr_value(value)
            ),
        ));
    }
    Ok(())
}

/// `_describe_malformed_review_content_manifest_shape(manifest)`: `None` for an absent manifest
/// or a flat list of `{"path": ...}` entries, else the diagnostic text.
pub fn describe_malformed_review_content_manifest_shape(manifest: &Value) -> Option<String> {
    match manifest {
        Value::Null => return None,
        Value::Array(entries)
            if entries
                .iter()
                .all(|e| matches!(e, Value::Object(o) if o.contains_key("path"))) =>
        {
            return None
        }
        _ => {}
    }
    let shape = match manifest {
        Value::Object(o) => {
            let mut keys: Vec<String> = o.keys().cloned().collect();
            keys.sort();
            format!("dict with keys {}", py_repr_list(&keys))
        }
        other => py_type_name(other).to_string(),
    };
    Some(format!(
        "review_content_manifest must be a flat list of {{'path': ...}} entries -- got a {shape}. \
         This is the exact shape workflow_fingerprint.compute_review_content_id_*'s own returned \
         projection['review_content_manifest'] holds -- pass that field's value, never the whole \
         projection object it lives inside of"
    ))
}

/// `validate_approval_record(record, *, stage)`: D2's shape check of a `plan_approval` or
/// `technical_approval` record.
pub fn validate_approval_record(record: &Value, stage: &Value) -> Result<(), WorkflowError> {
    let err = |m: String| raise("InvalidApprovalRecordError", m);
    if !in_frozenset(stage, c::APPROVAL_STAGES)? {
        return Err(err(format!(
            "unknown approval stage: {}",
            py_repr_value(stage)
        )));
    }
    let status = get(record, "status")?;
    if !in_frozenset(status, c::APPROVAL_STATUSES)? {
        return Err(err(format!(
            "unknown approval status: {}",
            py_repr_value(get(record, "status")?)
        )));
    }
    let basis = get(record, "basis")?;
    if !in_frozenset(basis, c::APPROVAL_BASES)? {
        return Err(err(format!(
            "unknown approval basis: {}",
            py_repr_value(basis)
        )));
    }
    // `basis` is now one of the known strings
    let basis_text = basis.as_str().expect("a known basis is a str");
    if stage.as_str() == Some("plan") && !get(record, "reviewed_content_commit")?.is_null() {
        return Err(err(
            "a plan-stage approval record must never set reviewed_content_commit \
             -- it stays permanently null (GPT-R9-006)"
                .to_string(),
        ));
    }
    if basis_text != "LEGACY_V1" {
        for field in [
            "reviewed_bundle_id",
            "approved_review_content_id",
            "review_content_manifest",
        ] {
            if get(record, field)?.is_null() {
                return Err(err(format!(
                    "a {basis_text} approval record must set {field} (only LEGACY_V1 may leave it null)"
                )));
            }
        }
    }
    if let Some(shape_error) =
        describe_malformed_review_content_manifest_shape(get(record, "review_content_manifest")?)
    {
        return Err(err(shape_error));
    }
    if !py_truthy(get(record, "user_confirmation")?) {
        return Err(err(
            "approval record must set a non-empty user_confirmation".to_string(),
        ));
    }
    if basis_text == c::POLICY_SATISFIED {
        let evidence = get(record, "policy_evidence")?;
        let digest_ok =
            matches!(evidence, Value::Object(_)) && py_truthy(get(evidence, "policy_digest")?);
        if !digest_ok {
            return Err(err(
                "a POLICY_SATISFIED approval record must set policy_evidence with a policy_digest"
                    .to_string(),
            ));
        }
        let Value::Object(e) = evidence else {
            unreachable!("checked above")
        };
        let missing: Vec<String> = c::POLICY_EVIDENCE_KEYS
            .iter()
            .filter(|k| !e.contains_key(**k))
            .map(|k| (*k).to_string())
            .collect();
        if !missing.is_empty() {
            return Err(err(format!(
                "policy_evidence is missing {} (D-GP-Satisfy)",
                py_repr_list(&missing)
            )));
        }
        validate_policy_satisfied_confirmation(
            get(record, "user_confirmation")?,
            get(evidence, "policy_digest")?,
        )?;
    } else {
        let has = py_contains_str(record, "policy_evidence")?;
        if has && !get(record, "policy_evidence")?.is_null() {
            return Err(err(format!(
                "policy_evidence belongs to a {} record only, not a {basis_text} one",
                c::POLICY_SATISFIED
            )));
        }
    }
    let waived = get(record, "waived_guarantees")?;
    if py_truthy(waived) {
        for guarantee in py_iter(waived)? {
            if !in_frozenset(&guarantee, c::WAIVED_GUARANTEES)? {
                return Err(err(format!(
                    "unknown waived_guarantees entry: {}",
                    py_repr_value(&guarantee)
                )));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// ledger entry audit (line 16484)

/// `_validate_ledger_entry_audit(label, entry)`: an entry with any of the audit keys needs a
/// sha256 `verdict_sha256`, a `str` or null `run_ref` and a non-blank `reviewer_model`.
pub fn validate_ledger_entry_audit(label: &Value, entry: &Value) -> Result<(), WorkflowError> {
    if entry.is_null() {
        return Ok(());
    }
    let mut any_audit_key = false;
    for key in c::LEDGER_AUDIT_KEYS {
        any_audit_key |= py_contains_str(entry, key)?;
    }
    if !any_audit_key {
        return Ok(());
    }
    let label = py_str_value(label);
    let err = |m: String| raise("InvalidLedgerAuditError", m);
    let digest = get(entry, "verdict_sha256")?;
    if !digest.as_str().is_some_and(|d| hex_match_dollar(d, 64)) {
        return Err(err(format!(
            "{label}.verdict_sha256 must be a sha256 hex digest, got {}",
            py_repr_value(digest)
        )));
    }
    let run_ref = get(entry, "run_ref")?;
    if !run_ref.is_null() && !run_ref.is_string() {
        return Err(err(format!("{label}.run_ref must be a string or null")));
    }
    if py_contains_str(entry, "reviewer_model")? {
        let model = get(entry, "reviewer_model")?;
        if !model.as_str().is_some_and(|m| !py_strip(m).is_empty()) {
            return Err(err(format!(
                "{label}.reviewer_model must be a non-empty string"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn text<T>(r: Result<T, WorkflowError>) -> String {
        match r {
            Ok(_) => "ok".to_string(),
            Err(e) => e.frame_text(),
        }
    }

    #[test]
    fn work_item_kind_is_a_known_string() {
        assert!(validate_work_item_kind(&json!("synthetic")).is_ok());
        assert_eq!(
            text(validate_work_item_kind(&json!(["x"]))),
            "InvalidWorkItemTypeError: unknown work_item_kind: ['x']"
        );
    }

    #[test]
    fn duplicate_stage_keys_collapse_or_conflict() {
        let same =
            json!({"local_model_plan_review": {"v": 1}, "LOCAL_MODEL_PLAN_REVIEW": {"v": true}});
        assert_eq!(
            normalize_plan_review_stages(&same).unwrap(),
            json!({"LOCAL_MODEL_PLAN_REVIEW": {"v": 1}})
        );
        let clash = json!({"local_model_plan_review": 1, "LOCAL_MODEL_PLAN_REVIEW": 2});
        assert_eq!(
            text(normalize_plan_review_stages(&clash)),
            "AmbiguousPlanReviewStageKeyError: plan_review_stages: raw keys \
             'local_model_plan_review' and 'LOCAL_MODEL_PLAN_REVIEW' both normalize to \
             'LOCAL_MODEL_PLAN_REVIEW' but disagree: 1 vs. 2"
        );
        assert_eq!(
            text(normalize_plan_review_stages(&json!([]))),
            "AttributeError: 'list' object has no attribute 'items'"
        );
    }

    #[test]
    fn manifest_shapes() {
        assert!(
            describe_malformed_review_content_manifest_shape(&json!([{"path": "a"}])).is_none()
        );
        let d = describe_malformed_review_content_manifest_shape(&json!({"b": 1, "a": 2})).unwrap();
        assert!(d.contains("got a dict with keys ['a', 'b']. This is"));
        let l = describe_malformed_review_content_manifest_shape(&json!([1])).unwrap();
        assert!(l.contains("got a list. This is"));
    }

    #[test]
    fn approval_record_checks_in_order() {
        let ok = json!({"status": "CURRENT", "basis": "LEGACY_V1", "user_confirmation": "c"});
        assert!(validate_approval_record(&ok, &json!("plan")).is_ok());
        assert_eq!(
            text(validate_approval_record(&ok, &json!([]))),
            "TypeError: cannot use 'list' as a set element (unhashable type: 'list')"
        );
        assert_eq!(
            text(validate_approval_record(&json!([]), &json!("plan"))),
            "AttributeError: 'list' object has no attribute 'get'"
        );
        let rec = json!({"status": "CURRENT", "basis": "USER_OVERRIDE", "user_confirmation": "c"});
        assert_eq!(
            text(validate_approval_record(&rec, &json!("plan"))),
            "InvalidApprovalRecordError: a USER_OVERRIDE approval record must set reviewed_bundle_id \
             (only LEGACY_V1 may leave it null)"
        );
    }

    #[test]
    fn audit_digest_accepts_one_trailing_newline() {
        let ok = format!("{}\n", "a".repeat(64));
        let entry = json!({"verdict_sha256": ok});
        assert!(validate_ledger_entry_audit(&json!("l"), &entry).is_ok());
        let bad = json!({"verdict_sha256": "a".repeat(64) + "\n\n"});
        assert!(validate_ledger_entry_audit(&json!("l"), &bad).is_err());
        assert_eq!(
            text(validate_ledger_entry_audit(&json!("l"), &json!(5))),
            "TypeError: argument of type 'int' is not a container or iterable"
        );
    }
}
