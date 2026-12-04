//! `validate_user_only_confirmation` (line 14381): the confirmation text of the user-only
//! actions that are not approvals (`/retire-legacy-work-item`, `/resume-implementation`).

use serde_json::Value;

use super::raise;
use crate::constants::USER_ONLY_ACTION_STAGES;
use crate::errors::WorkflowError;
use crate::pyfmt::ops::{py_key, Hashing};
use crate::pyfmt::relit::{token_search, token_sub_space};
use crate::pyfmt::{py_lower, py_repr_value, py_strip, py_type_name};

/// The id must appear as an exact token (not adjacent to a character of the id alphabet,
/// case-insensitively) and the stage word as a whole word outside every occurrence of the id.
/// `UserConfirmationRejectedError` for a text that fails, `InvalidApprovalRecordError` for a
/// stage that is not a user-only action stage. Arguments are decoded JSON values: a non-string
/// `text` is rejected as empty; a non-string `work_item_id` fails in `re.escape` as Python does.
pub fn validate_user_only_confirmation(
    text: &Value,
    work_item_id: &Value,
    stage: &Value,
) -> Result<(), WorkflowError> {
    // `stage not in USER_ONLY_ACTION_STAGES` (a frozenset: an unhashable stage raises)
    py_key(stage, Hashing::SetElement)?;
    let stage_word = match stage {
        Value::String(s) if USER_ONLY_ACTION_STAGES.contains(&s.as_str()) => s.as_str(),
        _ => {
            return Err(raise(
                "InvalidApprovalRecordError",
                format!("unknown user-only action stage: {}", py_repr_value(stage)),
            ))
        }
    };
    let text_str = match text {
        Value::String(t) if !py_strip(t).is_empty() => t.as_str(),
        _ => {
            return Err(raise(
                "UserConfirmationRejectedError",
                format!(
                    "user_confirmation is empty -- must name work_item_id {} and the word {}",
                    py_repr_value(work_item_id),
                    py_repr_value(stage)
                ),
            ))
        }
    };
    // `re.escape(work_item_id)`
    let id = match work_item_id {
        Value::String(s) => s.as_str(),
        other => {
            return Err(WorkflowError::builtin(
                "TypeError",
                format!(
                    "decoding to str: need a bytes-like object, {} found",
                    py_type_name(other)
                ),
            ))
        }
    };
    if !token_search(text_str, id) {
        return Err(raise(
            "UserConfirmationRejectedError",
            format!(
                "user_confirmation does not name work_item_id {} as an exact token: {}",
                py_repr_value(work_item_id),
                py_repr_value(text)
            ),
        ));
    }
    // The stage word must stand outside every occurrence of the item id. An id that is itself
    // the stage word is masked only at its first occurrence.
    let count = usize::from(py_lower(id) == py_lower(stage_word));
    let outside_id = token_sub_space(text_str, id, count);
    if !token_search(&outside_id, stage_word) {
        return Err(raise(
            "UserConfirmationRejectedError",
            format!(
                "user_confirmation does not name {} as a whole word: {}",
                py_repr_value(stage),
                py_repr_value(text)
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn check(text: &str, id: &str, stage: &str) -> Result<(), String> {
        validate_user_only_confirmation(&json!(text), &json!(id), &json!(stage))
            .map_err(|e| e.frame_text())
    }

    #[test]
    fn accepts_an_exact_token_and_a_separate_stage_word() {
        assert!(check(
            "retire milestone-8 retirement.",
            "milestone-8",
            "retirement"
        )
        .is_ok());
        assert!(check("Resumption of MILESTONE-8", "milestone-8", "resumption").is_ok());
    }

    #[test]
    fn refuses_prefix_ids_and_compound_stage_words() {
        assert!(
            check("retirement milestone-80", "milestone-8", "retirement")
                .unwrap_err()
                .contains("as an exact token")
        );
        assert!(check(
            "legacy-retirement of milestone-8",
            "milestone-8",
            "retirement"
        )
        .unwrap_err()
        .contains("as a whole word"));
        assert_eq!(
            check("x", "a", "approval").unwrap_err(),
            "InvalidApprovalRecordError: unknown user-only action stage: 'approval'"
        );
    }

    #[test]
    fn an_id_that_is_the_stage_word_is_masked_once() {
        assert!(check("retirement retirement", "retirement", "retirement").is_ok());
        assert!(check("retirement", "retirement", "retirement").is_err());
    }
}
