//! The literals a person must produce to authorize a takeover, an abandoned-guard recovery or
//! a checkpoint-start release, and the check of the release sentence.

use serde_json::Value;

use super::raise;
use crate::errors::WorkflowError;
use crate::pyfmt::ops::py_get;
use crate::pyfmt::relit::prefix_token_search;
use crate::pyfmt::{py_repr_value, py_split_ws, py_str_value, py_truthy};

/// `x.get(key)`, `None` as `Value::Null` (the value Python prints as `None`).
fn get_or_none(x: &Value, key: &str) -> Result<Value, WorkflowError> {
    Ok(py_get(x, key)?.cloned().unwrap_or(Value::Null))
}

/// `x.get(key) or {}`: a falsy value is the empty dict.
fn get_or_empty(x: &Value, key: &str) -> Result<Value, WorkflowError> {
    let v = get_or_none(x, key)?;
    Ok(if py_truthy(&v) {
        v
    } else {
        Value::Object(Default::default())
    })
}

/// `_identity_repair_clause(evidence)` (line 7278): ` repairing identity <id>` when this
/// worktree's own identity document is undecidable, `""` otherwise.
pub fn identity_repair_clause(evidence: &Value) -> Result<String, WorkflowError> {
    let identity = get_or_empty(evidence, "local_identity")?;
    if get_or_none(&identity, "state")? != "undecidable" {
        return Ok(String::new());
    }
    Ok(format!(
        " repairing identity {}",
        py_str_value(&get_or_none(&identity, "identity_observation_id")?)
    ))
}

/// `takeover_authorization_literal(work_item_id, evidence, checkpoint_id)` (line 7353).
pub fn takeover_authorization_literal(
    work_item_id: &Value,
    evidence: &Value,
    checkpoint_id: &Value,
) -> Result<String, WorkflowError> {
    let displaced = get_or_none(evidence, "observed_checkpoint_id")?;
    let displaced = if py_truthy(&displaced) {
        py_str_value(&displaced)
    } else {
        "none".to_string()
    };
    let literal = format!(
        "take over {} claim {} holding {displaced} as {}",
        py_str_value(work_item_id),
        py_str_value(&get_or_none(evidence, "claim_observation_id")?),
        py_str_value(checkpoint_id)
    );
    Ok(literal + &identity_repair_clause(evidence)?)
}

/// `abandoned_guard_recovery_authorization_literal(work_item_id, evidence)` (line 7498).
pub fn abandoned_guard_recovery_authorization_literal(
    work_item_id: &Value,
    evidence: &Value,
) -> Result<String, WorkflowError> {
    let guard = get_or_empty(evidence, "guard")?;
    let literal = format!(
        "recover abandoned destructive guard {} step {} guard {} claim {}",
        py_str_value(work_item_id),
        py_str_value(&get_or_none(&guard, "step")?),
        py_str_value(&get_or_none(evidence, "guard_observation_id")?),
        py_str_value(&get_or_none(evidence, "claim_observation_id")?),
    );
    Ok(literal + &identity_repair_clause(evidence)?)
}

/// `checkpoint_start_release_confirmation(work_item_id, checkpoint_id, claim_ref)` (line 6586):
/// the one sentence `/release-checkpoint-start` asks a person for.
pub fn checkpoint_start_release_confirmation(
    work_item_id: &Value,
    checkpoint_id: &Value,
    claim_ref: &Value,
) -> String {
    format!(
        "Release checkpoint start {} of {} held under claim {}; its owner session is stopped \
         and stays stopped until this release has completed.",
        py_str_value(checkpoint_id),
        py_str_value(work_item_id),
        py_str_value(claim_ref)
    )
}

/// `validate_checkpoint_start_release_confirmation(text, *, work_item_id, checkpoint_id,
/// claim_ref)` (line 6597): whitespace-normalised and case-insensitive, the sentence must occur
/// in `text` with an id-alphabet boundary before it; `UserConfirmationRejectedError` (naming the
/// sentence expected) otherwise, also for a `text` that is not a `str`.
pub fn validate_checkpoint_start_release_confirmation(
    text: &Value,
    work_item_id: &Value,
    checkpoint_id: &Value,
    claim_ref: &Value,
) -> Result<(), WorkflowError> {
    let sentence = checkpoint_start_release_confirmation(work_item_id, checkpoint_id, claim_ref);
    if let Value::String(t) = text {
        if prefix_token_search(&py_split_ws(t).join(" "), &sentence) {
            return Ok(());
        }
    }
    Err(raise(
        "UserConfirmationRejectedError",
        format!(
            "user_confirmation is not the release sentence for {} of {} under claim {}. \
             Expected, in full: {sentence}",
            py_repr_value(checkpoint_id),
            py_repr_value(work_item_id),
            py_repr_value(claim_ref)
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn takeover_literal_and_repair_clause() {
        let ev = json!({"claim_observation_id": "c1", "observed_checkpoint_id": "cp2",
            "local_identity": {"state": "undecidable", "identity_observation_id": "i9"}});
        assert_eq!(
            takeover_authorization_literal(&json!("w"), &ev, &json!("cp3")).unwrap(),
            "take over w claim c1 holding cp2 as cp3 repairing identity i9"
        );
        assert_eq!(
            takeover_authorization_literal(&json!("w"), &json!({}), &json!("cp3")).unwrap(),
            "take over w claim None holding none as cp3"
        );
        assert_eq!(
            identity_repair_clause(&json!({"local_identity": [1]}))
                .unwrap_err()
                .frame_text(),
            "AttributeError: 'list' object has no attribute 'get'"
        );
    }

    #[test]
    fn abandoned_guard_literal() {
        let ev =
            json!({"guard": {"step": 4}, "guard_observation_id": "g", "claim_observation_id": "c"});
        assert_eq!(
            abandoned_guard_recovery_authorization_literal(&json!("w"), &ev).unwrap(),
            "recover abandoned destructive guard w step 4 guard g claim c"
        );
    }

    #[test]
    fn release_sentence() {
        let sentence =
            checkpoint_start_release_confirmation(&json!("w"), &json!("cp1"), &json!("ab"));
        let ok = |t: Value| {
            validate_checkpoint_start_release_confirmation(
                &t,
                &json!("w"),
                &json!("cp1"),
                &json!("ab"),
            )
        };
        assert!(ok(json!(format!(
            "  I confirm:\n{}  ",
            sentence.to_uppercase()
        )))
        .is_ok());
        assert!(ok(json!(format!("x{sentence}"))).is_err());
        assert!(ok(json!(5)).is_err());
        assert_eq!(
            ok(json!("no")).unwrap_err().frame_text(),
            format!(
                "UserConfirmationRejectedError: user_confirmation is not the release sentence for \
                 'cp1' of 'w' under claim 'ab'. Expected, in full: {sentence}"
            )
        );
    }
}
