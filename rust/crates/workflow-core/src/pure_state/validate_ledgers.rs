//! The shape validators of three state records `validate_state` checks per work item
//! (slice 3b): `acceptance_satisfaction` (line 21647), `optional_findings` (line 16613) and
//! `reopenings` (line 21821). Each returns the list of problems, empty when the value is valid.
//!
//! `acceptance_satisfaction_errors` is called directly by `apply_acceptance_satisfaction`
//! (step 5g): its argument is the record Python passes.

use serde_json::Value;

use super::validate_leaf::{
    get, in_frozenset, in_tuple, is_dict_with_keys, is_plain_int, repr_list, repr_sorted,
};
use crate::constants as c;
use crate::errors::WorkflowError;
use crate::fingerprint_constants::OPTIONAL_FINDING_TEXT_LIMIT;
use crate::fingerprint_manifest::is_hex_lower;
use crate::gate_policy_constants::{CAUSES, REOPENABLE_PHASES, SOURCE_WORKFLOW_GH};
use crate::pyfmt::ops::{py_iter, PySet};
use crate::pyfmt::{py_repr_str, py_strip, py_truthy, py_type_name};

// ---------------------------------------------------------------------------------------------
// acceptance_satisfaction_errors

/// `_ACCEPTANCE_INPUT_FIELDS`.
const ACCEPTANCE_INPUT_FIELDS: &[&str] = &[
    "anchor_commit",
    "anchor_identity",
    "technical_approval",
    "functional",
    "pr",
];

/// `acceptance_satisfaction_errors(record)`.
pub fn acceptance_satisfaction_errors(record: &Value) -> Vec<String> {
    let Value::Object(rec) = record else {
        return vec!["acceptance_satisfaction must be an object".to_string()];
    };
    let fields = c::_ACCEPTANCE_SATISFACTION_FIELDS;
    // `sorted(set(record) ^ fields)`
    let mut diff: Vec<&str> = rec
        .keys()
        .map(String::as_str)
        .filter(|k| !fields.contains(k))
        .chain(fields.iter().copied().filter(|f| !rec.contains_key(*f)))
        .collect();
    diff.sort_unstable();
    if !diff.is_empty() {
        return diff
            .into_iter()
            .map(|key| {
                format!(
                    "acceptance_satisfaction key {} is unexpected or missing",
                    py_repr_str(key)
                )
            })
            .collect();
    }
    let mut errors = Vec::new();
    let digest_ok = rec["policy_digest"]
        .as_str()
        .is_some_and(|d| is_hex_lower(d, 64));
    if !digest_ok {
        errors.push("acceptance_satisfaction.policy_digest must be 64 hex".to_string());
    }
    let requirements_ok = match &rec["requirements"] {
        Value::Array(items) if !items.is_empty() => items.iter().all(|r| {
            is_dict_with_keys(r, &["id", "met", "detail"]) && r["met"] == Value::Bool(true)
        }),
        _ => false,
    };
    if !requirements_ok {
        errors.push(
            "acceptance_satisfaction.requirements must be a non-empty list of met {id, met, detail}"
                .to_string(),
        );
    }
    let inputs = &rec["inputs"];
    if !is_dict_with_keys(inputs, ACCEPTANCE_INPUT_FIELDS) {
        errors.push(format!(
            "acceptance_satisfaction.inputs must have exactly {}",
            repr_sorted(ACCEPTANCE_INPUT_FIELDS)
        ));
    } else {
        let pr = &inputs["pr"];
        let pr_ok = matches!(pr, Value::Object(_))
            && get(pr, "provenance").is_ok_and(|p| p.as_str() == Some(SOURCE_WORKFLOW_GH))
            && get(pr, "raw_sha256").is_ok_and(py_truthy);
        if !pr_ok {
            errors.push(
                "acceptance_satisfaction.inputs.pr must name a workflow_gh fact and its raw_sha256"
                    .to_string(),
            );
        }
        let functional_ok = match &inputs["functional"] {
            Value::Object(f) if !f.is_empty() => f.values().all(|v| {
                matches!(v, Value::Object(_)) && get(v, "log_digest").is_ok_and(py_truthy)
            }),
            _ => false,
        };
        if !functional_ok {
            errors.push(
                "acceptance_satisfaction.inputs.functional must name each flow's log_digest"
                    .to_string(),
            );
        }
    }
    if !rec["trust"].is_object() {
        errors.push("acceptance_satisfaction.trust must be an object".to_string());
    }
    errors
}

// ---------------------------------------------------------------------------------------------
// optional_findings_errors

/// `optional_findings_errors(ledger)`.
pub fn optional_findings_errors(ledger: &Value) -> Vec<String> {
    let Value::Object(entries) = ledger else {
        return vec![format!(
            "optional_findings must be an object, not {}",
            py_type_name(ledger)
        )];
    };
    let mut problems: Vec<String> = Vec::new();
    for (key, entry) in entries {
        let key_repr = py_repr_str(key);
        // `^F-[0-9a-f]{12}$`, `$` accepting one trailing newline
        let key_ok = key
            .strip_suffix('\n')
            .unwrap_or(key)
            .strip_prefix("F-")
            .is_some_and(|rest| is_hex_lower(rest, 12));
        if !key_ok {
            problems.push(format!(
                "optional_findings key {key_repr} is not F- and 12 lowercase hex characters"
            ));
            continue;
        }
        if !is_dict_with_keys(entry, &["digest", "text", "raised"]) {
            problems.push(format!(
                "optional_findings[{key_repr}] must hold exactly digest, text and raised"
            ));
            continue;
        }
        let (digest, text, raised) = (&entry["digest"], &entry["text"], &entry["raised"]);
        let digest_ok = digest
            .as_str()
            .is_some_and(|d| is_hex_lower(d, 64) && *key == format!("F-{}", &d[..12]));
        if !digest_ok {
            problems.push(format!(
                "optional_findings[{key_repr}].digest must be 64 hex characters matching the key"
            ));
        }
        let text_ok = text.as_str().is_some_and(|t| {
            !py_strip(t).is_empty() && (t.chars().count() as i64) <= OPTIONAL_FINDING_TEXT_LIMIT
        });
        if !text_ok {
            problems.push(format!(
                "optional_findings[{key_repr}].text must be a non-empty string of at most \
                 {OPTIONAL_FINDING_TEXT_LIMIT} characters"
            ));
        }
        let refs = match raised {
            Value::Array(r) if !r.is_empty() => r,
            _ => {
                problems.push(format!(
                    "optional_findings[{key_repr}].raised must be a non-empty list"
                ));
                continue;
            }
        };
        for (index, reference) in refs.iter().enumerate() {
            let place = format!("optional_findings[{key_repr}].raised[{index}]");
            if !is_dict_with_keys(reference, c::_OPTIONAL_FINDING_REF_FIELDS) {
                problems.push(format!(
                    "{place} must hold exactly {}",
                    repr_sorted(c::_OPTIONAL_FINDING_REF_FIELDS)
                ));
                continue;
            }
            if !in_tuple(&reference["stage"], c::OPTIONAL_FINDING_STAGES) {
                problems.push(format!(
                    "{place}.stage must be one of {}",
                    repr_list(c::OPTIONAL_FINDING_STAGES)
                ));
            }
            if !in_tuple(&reference["verdict"], c::OPTIONAL_FINDING_VERDICTS) {
                problems.push(format!(
                    "{place}.verdict must be one of {}",
                    repr_list(c::OPTIONAL_FINDING_VERDICTS)
                ));
            }
            for name in ["role", "review_content_id", "at"] {
                if !reference[name].as_str().is_some_and(|s| !s.is_empty()) {
                    problems.push(format!("{place}.{name} must be a non-empty string"));
                }
            }
            let round = &reference["round"];
            if !round.is_null() && !is_plain_int(round) {
                problems.push(format!("{place}.round must be an integer or null"));
            }
        }
    }
    problems
}

// ---------------------------------------------------------------------------------------------
// reopenings_errors

/// `reopenings_errors(reopenings, evidence=None)`. `set(evidence["pr_keys"]["reopened_for"])`
/// and the `from_phase` membership test are the two places Python raises instead of reporting.
pub fn reopenings_errors(
    reopenings: &Value,
    evidence: &Value,
) -> Result<Vec<String>, WorkflowError> {
    let Value::Array(entries) = reopenings else {
        return Ok(vec!["reopenings must be a list".to_string()]);
    };
    let mut reopened = PySet::new();
    if let Value::Object(e) = evidence {
        if let Some(pr_keys @ Value::Object(_)) = e.get("pr_keys") {
            let raw = get(pr_keys, "reopened_for")?;
            if py_truthy(raw) {
                reopened = PySet::of(&py_iter(raw)?)?;
            }
        }
    }
    let reopenable = REOPENABLE_PHASES;
    let mut errors = Vec::new();
    for (index, entry) in (1_i64..).zip(entries) {
        let label = format!("reopenings[{}]", index - 1);
        if !is_dict_with_keys(entry, c::_REOPENING_FIELDS) {
            errors.push(format!(
                "{label} must have exactly {}",
                repr_sorted(c::_REOPENING_FIELDS)
            ));
            continue;
        }
        let n = &entry["n"];
        if !crate::pyfmt::py_eq(n, &Value::from(index)) || n.is_boolean() {
            errors.push(format!("{label}.n must be {index}"));
        }
        if !in_frozenset(&entry["from_phase"], reopenable)? {
            errors.push(format!(
                "{label}.from_phase must be one of {}",
                repr_sorted(reopenable)
            ));
        }
        if !in_tuple(&entry["cause"], CAUSES) {
            errors.push(format!(
                "{label}.cause must be one of {}",
                repr_list(CAUSES)
            ));
        }
        if !entry["at"].as_str().is_some_and(|s| !s.is_empty()) {
            errors.push(format!("{label}.at must be a time string"));
        }
        if !is_plain_int(&entry["pr_number"]) {
            errors.push(format!("{label}.pr_number must be an integer"));
        }
        if !entry["pr_head"]
            .as_str()
            .is_some_and(|s| is_hex_lower(s, 40))
        {
            errors.push(format!("{label}.pr_head must be 40 hex"));
        }
        if !entry["fact_id"]
            .as_str()
            .is_some_and(|s| is_hex_lower(s, 64))
        {
            errors.push(format!("{label}.fact_id must be 64 hex"));
        }
        let key_ok = match &entry["key"] {
            Value::String(_) => reopened.contains(&entry["key"])?,
            _ => false,
        };
        if !key_ok {
            errors.push(format!(
                "{label}.key must be in gate_evidence.pr_keys.reopened_for"
            ));
        }
    }
    Ok(errors)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn acceptance_record_reports_unexpected_and_missing_keys_sorted() {
        let e = acceptance_satisfaction_errors(&json!({"zz": 1}));
        assert_eq!(
            e[0],
            "acceptance_satisfaction key 'adopted_digest' is unexpected or missing"
        );
        assert_eq!(
            e.last().unwrap(),
            "acceptance_satisfaction key 'zz' is unexpected or missing"
        );
        assert_eq!(
            acceptance_satisfaction_errors(&json!([])),
            ["acceptance_satisfaction must be an object"]
        );
    }

    #[test]
    fn optional_findings_shapes() {
        assert_eq!(
            optional_findings_errors(&json!(5)),
            ["optional_findings must be an object, not int"]
        );
        let e = optional_findings_errors(&json!({"F-abc": 1, "F-0123456789ab": []}));
        assert_eq!(
            e[0],
            "optional_findings key 'F-abc' is not F- and 12 lowercase hex characters"
        );
        assert_eq!(
            e[1],
            "optional_findings['F-0123456789ab'] must hold exactly digest, text and raised"
        );
    }

    #[test]
    fn reopenings_membership_raises_on_an_unhashable_phase() {
        let entry = json!({"n": 1, "at": "t", "from_phase": [], "cause": "x", "pr_number": 1,
            "pr_head": "a", "fact_id": "b", "key": "k"});
        let r = reopenings_errors(&json!([entry]), &Value::Null);
        assert_eq!(
            r.unwrap_err().frame_text(),
            "TypeError: cannot use 'list' as a set element (unhashable type: 'list')"
        );
        assert_eq!(
            reopenings_errors(&json!("x"), &Value::Null).unwrap(),
            ["reopenings must be a list"]
        );
    }
}
