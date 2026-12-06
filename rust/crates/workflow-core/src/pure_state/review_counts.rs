//! The review-round counters and the ledger entry of the review-stage writers (slice 3c-3):
//! `initial_review_round_counts`, the shape checks of a `review_round_counts` value, the in-place
//! `_count_review_round` and `_ledger_entry`; and `validate_review_round_counts`, whose only
//! caller is the protocol's `verify` (ported with step 6, slice P3).
//!
//! Every function takes the decoded JSON values Python takes (a hand-edited state, D-011), so a
//! wrong type is CPython's own exception.

use serde_json::{Map, Value};

use super::validate_leaf::{in_frozenset, is_plain_int, keys_are};
use crate::constants as c;
use crate::errors::WorkflowError;
use crate::pyfmt::conv::PyInt;
use crate::pyfmt::ops::{py_get, py_items, py_subscript};
use crate::pyfmt::{py_int, py_repr_str, py_truthy, py_type_name};

fn zero_pair() -> Value {
    let mut pair = Map::new();
    pair.insert("local".to_owned(), Value::from(0));
    pair.insert("external".to_owned(), Value::from(0));
    Value::Object(pair)
}

/// `initial_review_round_counts(governing_workflow_version)` (line 16537): a stage records
/// per-role rounds only where the version has that stage's two-stage protocol.
pub fn initial_review_round_counts(
    governing_workflow_version: &Value,
) -> Result<Value, WorkflowError> {
    let plan = if in_frozenset(
        governing_workflow_version,
        c::TWO_STAGE_PLAN_REVIEW_VERSIONS,
    )? {
        zero_pair()
    } else {
        Value::Null
    };
    let implementation = if governing_workflow_version.as_str() == Some("2.2") {
        zero_pair()
    } else {
        Value::Null
    };
    let mut out = Map::new();
    out.insert("plan".to_owned(), plan);
    out.insert("implementation".to_owned(), implementation);
    Ok(Value::Object(out))
}

/// `_is_count(value)` (line 16554): an `int`, not a `bool`, and not negative.
pub fn is_count(value: &Value) -> bool {
    is_plain_int(value) && !py_int(value).is_some_and(|(neg, _)| neg)
}

/// `_stage_counts_well_formed(value)` (line 16558): an object with exactly `local` and
/// `external`, both counts.
pub fn stage_counts_well_formed(value: &Value) -> bool {
    match value {
        Value::Object(d) => {
            keys_are(d, c::_REVIEW_ROUND_COUNTS_ROLES)
                && c::_REVIEW_ROUND_COUNTS_ROLES
                    .iter()
                    .all(|role| is_count(&d[*role]))
        }
        _ => false,
    }
}

/// `review_round_counts_errors(value)` (line 16565): every shape problem of a
/// `review_round_counts` value, empty when it is valid.
pub fn review_round_counts_errors(value: &Value) -> Vec<String> {
    let Value::Object(d) = value else {
        return vec![format!(
            "review_round_counts must be an object, not {}",
            py_type_name(value)
        )];
    };
    let mut problems = Vec::new();
    if !keys_are(d, c::_REVIEW_ROUND_COUNTS_STAGES) {
        problems.push("review_round_counts must hold exactly plan and implementation".to_owned());
    }
    for stage in c::_REVIEW_ROUND_COUNTS_STAGES {
        if let Some(v) = d.get(*stage) {
            if !v.is_null() && !stage_counts_well_formed(v) {
                problems.push(format!(
                    "review_round_counts[{}] must be null or hold exactly local and external \
                     as non-negative integers",
                    py_repr_str(stage)
                ));
            }
        }
    }
    problems
}

/// `validate_review_round_counts(state)` (line 16583): `review_round_counts_errors` of every work
/// item (an object) that carries the key; the first item with a problem is
/// `InvalidReviewRoundCountsError` naming it and every problem. `state.get("work_items") or {}`:
/// every falsy value is no work item, any other non-object the `.items()` `AttributeError`.
/// Not part of `validate_state`: only `verify` reports a malformed counter.
pub fn validate_review_round_counts(state: &Value) -> Result<(), WorkflowError> {
    let empty = Value::Object(Map::new());
    let work_items = match py_get(state, "work_items")? {
        Some(v) if py_truthy(v) => v,
        _ => &empty,
    };
    for (work_item_id, work_item) in py_items(work_items)? {
        let Some(counts) = work_item
            .as_object()
            .and_then(|o| o.get(c::REVIEW_ROUND_COUNTS_KEY))
        else {
            continue;
        };
        let problems = review_round_counts_errors(counts);
        if !problems.is_empty() {
            return Err(WorkflowError::new(
                "InvalidReviewRoundCountsError",
                format!(
                    "work_items[{}]: {}",
                    py_repr_str(work_item_id),
                    problems.join("; ")
                ),
            ));
        }
    }
    Ok(())
}

/// `_count_review_round(work_item, stage, role)` (line 16595): counts one recorded verdict of
/// `role` at `stage` in place. Increments an existing, well-formed pair only; an absent key, a
/// `None` stage or any malformed value is left as it was. `work_item` must be an object, and a
/// `stage` or `role` outside the vocabulary of a well-formed value is `KeyError`.
pub fn count_review_round(
    work_item: &mut Value,
    stage: &str,
    role: &str,
) -> Result<(), WorkflowError> {
    let counts = py_get(work_item, c::REVIEW_ROUND_COUNTS_KEY)?
        .cloned()
        .unwrap_or(Value::Null);
    if !review_round_counts_errors(&counts).is_empty() {
        return Ok(());
    }
    let pair = py_subscript(&counts, stage)?;
    if pair.is_null() {
        return Ok(());
    }
    let current = py_subscript(pair, role)?;
    let next = PyInt::from_value(current)
        .expect("a well-formed pair holds counts")
        .plus_one();
    let slot = work_item
        .get_mut(c::REVIEW_ROUND_COUNTS_KEY)
        .and_then(|counts| counts.get_mut(stage))
        .and_then(|pair| pair.get_mut(role))
        .expect("the pair was read above");
    *slot = next.to_value();
    Ok(())
}

/// `_ledger_entry(bundle_id, round, now, audit)` (line 16469): one completed review-stage ledger
/// entry. `audit` is `None` while the stage's gate is human (then the entry is exactly 2.7.0's
/// bytes); otherwise it holds `verdict_sha256` and `run_ref`, plus `reviewer_model` only when one
/// was declared.
pub fn ledger_entry(
    bundle_id: &Value,
    round: &Value,
    now: &str,
    audit: Option<&Value>,
) -> Result<Value, WorkflowError> {
    let mut entry = Map::new();
    entry.insert("bundle_id".to_owned(), bundle_id.clone());
    entry.insert("verdict".to_owned(), Value::String("APPROVE".to_owned()));
    entry.insert("round".to_owned(), round.clone());
    entry.insert("completed_at".to_owned(), Value::String(now.to_owned()));
    if let Some(audit) = audit {
        entry.insert(
            "verdict_sha256".to_owned(),
            py_subscript(audit, "verdict_sha256")?.clone(),
        );
        entry.insert(
            "run_ref".to_owned(),
            py_get(audit, "run_ref")?.cloned().unwrap_or(Value::Null),
        );
        if let Some(model) = py_get(audit, "reviewer_model")? {
            if !model.is_null() {
                entry.insert("reviewer_model".to_owned(), model.clone());
            }
        }
    }
    Ok(Value::Object(entry))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn keys(v: &Value) -> Vec<&str> {
        v.as_object().unwrap().keys().map(String::as_str).collect()
    }

    #[test]
    fn ledger_entry_keeps_python_key_order() {
        let audit = json!({"reviewer_model": "m", "run_ref": "r", "verdict_sha256": "s"});
        let entry = ledger_entry(&json!("b"), &json!(1), "t", Some(&audit)).unwrap();
        assert_eq!(
            keys(&entry),
            [
                "bundle_id",
                "verdict",
                "round",
                "completed_at",
                "verdict_sha256",
                "run_ref",
                "reviewer_model"
            ]
        );
        let human = ledger_entry(&json!("b"), &json!(1), "t", None).unwrap();
        assert_eq!(
            keys(&human),
            ["bundle_id", "verdict", "round", "completed_at"]
        );
    }

    #[test]
    fn initial_counts_order_is_plan_then_implementation() {
        let v = initial_review_round_counts(&json!("2.2")).unwrap();
        assert_eq!(keys(&v), ["plan", "implementation"]);
        assert_eq!(keys(&v["plan"]), ["local", "external"]);
    }

    #[test]
    fn count_increments_in_place_and_keeps_the_other_keys() {
        let mut wi = json!({"a": 1, "review_round_counts": {"plan": {"local": 1, "external": 2},
            "implementation": null}, "z": 2});
        count_review_round(&mut wi, "plan", "external").unwrap();
        assert_eq!(
            wi["review_round_counts"]["plan"],
            json!({"local": 1, "external": 3})
        );
        assert_eq!(keys(&wi), ["a", "review_round_counts", "z"]);
        count_review_round(&mut wi, "implementation", "local").unwrap();
        assert_eq!(wi["review_round_counts"]["implementation"], Value::Null);
    }

    #[test]
    fn a_big_count_is_incremented_without_overflow() {
        let mut wi = json!({"review_round_counts": {"plan": {"local": 18446744073709551615u64,
            "external": 0}, "implementation": null}});
        count_review_round(&mut wi, "plan", "local").unwrap();
        assert_eq!(
            wi["review_round_counts"]["plan"]["local"].to_string(),
            "18446744073709551616"
        );
    }
}
