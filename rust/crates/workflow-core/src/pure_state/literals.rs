//! Authorization literals and digests, the claim reference and the trailer recovery hint.

use serde_json::{json, Map, Value};

use crate::errors::WorkflowError;
use crate::pyfmt::dumps::dumps_compact_sorted;
use crate::pyfmt::ops::{py_get, py_iter, py_sort_by_key, py_subscript};
use crate::pyfmt::{py_str_value, py_truthy};
use crate::state_io::sha256_hex;

/// `_ambiguous_trailer_recovery_hint(trailer_key)` (line 2122): the recovery text per trailer
/// family; only the generation-record family honours `Workflow-Supersedes`.
pub fn ambiguous_trailer_recovery_hint(trailer_key: &Value) -> &'static str {
    if trailer_key.as_str() == Some("Workflow-Bundle-Generation-Record") {
        "needs a Workflow-Supersedes trailer (the only recovery mechanism this trailer family \
         honors -- see _bundle_generation_record_chain_tip / /recover-implementation-provenance)"
    } else {
        "has no automated recovery mechanism for this trailer family -- resolve manually with a \
         corrective forward commit that produces exactly one verified survivor (history \
         rewriting is not available; OPUS-R129-001's own remediation is a worked example)"
    }
}

/// `str(value)` of `evidence.get(key)`, `None` when the key is absent.
fn shown(evidence: &Value, key: &str) -> Result<String, WorkflowError> {
    Ok(py_str_value(py_get(evidence, key)?.unwrap_or(&Value::Null)))
}

/// `guard_clearance_authorization_literal(evidence)` (line 7021).
pub fn guard_clearance_authorization_literal(evidence: &Value) -> Result<String, WorkflowError> {
    Ok(format!(
        "clear malformed checkpoint guard {} observation {}",
        shown(evidence, "work_item_id")?,
        shown(evidence, "guard_observation_id")?
    ))
}

/// `guard_release_authorization_literal(guard)` (line 7367).
pub fn guard_release_authorization_literal(guard: &Value) -> Result<String, WorkflowError> {
    Ok(format!(
        "release checkpoint guard {} step {} class {}",
        shown(guard, "lease_id")?,
        shown(guard, "step")?,
        shown(guard, "step_class")?
    ))
}

/// `claim_reference(claim)` (line 6579): the first `CLAIM_REF_LENGTH` (12) characters of
/// `str(claim["owner_token"])`.
pub fn claim_reference(claim: &Value) -> Result<String, WorkflowError> {
    let token = py_str_value(py_subscript(claim, "owner_token")?);
    Ok(token
        .chars()
        .take(crate::constants::CLAIM_REF_LENGTH as usize)
        .collect())
}

/// `gap_observation_id(evidence)` (line 9771): the SHA-256 of the compact sorted JSON of the
/// authorized identity, the unresolvable flag and the undecidable commits sorted by commit, each
/// as `{commit, failure_class}`.
pub fn gap_observation_id(evidence: &Value) -> Result<String, WorkflowError> {
    let empty = Value::Array(Vec::new());
    let entries = py_iter(py_get(evidence, "undecidable_commits")?.unwrap_or(&empty))?;
    let mut keyed = Vec::new();
    for entry in &entries {
        let commit = py_subscript(entry, "commit")?.clone();
        let failure_class = py_subscript(entry, "failure_class")?.clone();
        keyed.push((
            commit.clone(),
            json!({"commit": commit, "failure_class": failure_class}),
        ));
    }
    let commits: Vec<Value> = py_sort_by_key(keyed)?.into_iter().map(|(_, v)| v).collect();
    let get = |key: &str| -> Result<Value, WorkflowError> {
        Ok(py_get(evidence, key)?.cloned().unwrap_or(Value::Null))
    };
    let mut payload = Map::new();
    payload.insert("work_item_id".into(), get("work_item_id")?);
    payload.insert("checkpoint_id".into(), get("checkpoint_id")?);
    payload.insert(
        "reference_unresolvable".into(),
        Value::Bool(py_truthy(&get("reference_unresolvable")?)),
    );
    payload.insert("undecidable_commits".into(), Value::Array(commits));
    let blob = dumps_compact_sorted(&Value::Object(payload))?;
    Ok(sha256_hex(blob.as_bytes()))
}

/// `identity_reference_gap_authorization_literal(work_item_id, checkpoint_id, evidence)`
/// (line 9796): `authorize identity reference gap <id> [checkpoint <id>] gap <digest>`.
pub fn identity_reference_gap_authorization_literal(
    work_item_id: &Value,
    checkpoint_id: Option<&Value>,
    evidence: &Value,
) -> Result<String, WorkflowError> {
    let oid = gap_observation_id(evidence)?;
    let work_item_id = py_str_value(work_item_id);
    Ok(match checkpoint_id {
        Some(c) => format!(
            "authorize identity reference gap {work_item_id} checkpoint {} gap {oid}",
            py_str_value(c)
        ),
        None => format!("authorize identity reference gap {work_item_id} gap {oid}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals() {
        assert_eq!(
            guard_release_authorization_literal(
                &json!({"lease_id": "L", "step": 3, "step_class": null})
            )
            .unwrap(),
            "release checkpoint guard L step 3 class None"
        );
        assert_eq!(
            claim_reference(&json!({"owner_token": "0123456789abcdef"})).unwrap(),
            "0123456789ab"
        );
        assert_eq!(
            claim_reference(&json!({})).unwrap_err().frame_text(),
            "KeyError: 'owner_token'"
        );
    }

    #[test]
    fn gap_id_is_a_digest_of_the_sorted_commits() {
        let a = json!({"work_item_id": "w", "undecidable_commits": [
            {"commit": "b", "failure_class": "x"}, {"commit": "a", "failure_class": "y"}]});
        let b = json!({"work_item_id": "w", "undecidable_commits": [
            {"commit": "a", "failure_class": "y"}, {"commit": "b", "failure_class": "x"}]});
        assert_eq!(
            gap_observation_id(&a).unwrap(),
            gap_observation_id(&b).unwrap()
        );
        assert_eq!(gap_observation_id(&a).unwrap().len(), 64);
    }
}
