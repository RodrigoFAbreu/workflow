//! The parity-harness operations of slice 5m (the approval basis and the technical-approval
//! transitions of `workflow_state.py`): the `pure_state.<function>` ops of
//! `workflow-core-parity-shim`, dispatched from `pure_state_ops10`; any other name is handed on to
//! `pure_state_ops12`. Arguments and frames follow the earlier slices; the Python wrappers are the
//! `ps11_*` functions of `rust/parity/adapters/parity_wrappers.py`.
//!
//! `validate_user_confirmation` answers `null`; the two basis decisions answer the basis as a
//! `str`. A returned state is answered as `json.dumps(state, indent=2)`, so a case sees the key
//! order Python built; `record_technical_review_block_pin` answers `{same, state}` (`same`: the
//! input itself came back, Python's `result is state`). The text, the round status, the bundle
//! ids, the item id and the stage of the first two functions are any decoded value, as are the
//! state, the record and the evaluation; the other ids and the time are `str`.

use std::borrow::Cow;

use serde_json::{json, Value};

use crate::fingerprint_ops::Frame;
use crate::pure_state::approval_basis as ab;
use crate::pure_state_ops::{json_frame, null_frame, outcome, str_frame, BadArgs, Call};
use crate::pure_state_ops4::{error_frame, error_outcome};
use crate::pyfmt::dumps::dumps_indent2;
use crate::wferr::Error;

fn dumped(state: &Value) -> Result<String, Error> {
    Ok(dumps_indent2(state)?)
}

/// Run the op `pure_state.<name>` of this slice, or hand it on to `pure_state_ops12`. The name
/// arrives unstripped: an `ordered_` prefix is not an alias of these ops.
pub(crate) fn call(name: &str, c: &Call) -> Result<Option<Frame>, BadArgs> {
    let (a0, a1, a2, a3) = (Some(0), Some(1), Some(2), Some(3));
    let frame = match name {
        "validate_user_confirmation" => null_frame(ab::validate_user_confirmation(
            c.value(a0, "text")?,
            c.value(None, "work_item_id")?,
            c.value(None, "stage")?,
        )),
        "resolve_approval_basis" => {
            let not_pinned = Value::Bool(false);
            outcome(
                ab::resolve_approval_basis(&ab::ApprovalBasisInputs {
                    latest_round_status: c.value(None, "latest_round_status")?,
                    feedback_bundle_id: c.value(None, "feedback_bundle_id")?,
                    current_bundle_id: c.value(None, "current_bundle_id")?,
                    user_confirmation: c.value(None, "user_confirmation")?,
                    work_item_id: c.value(None, "work_item_id")?,
                    stage: c.value(None, "stage")?,
                    pinned_block: c.get(None, "pinned_block").unwrap_or(&not_pinned),
                }),
                str_frame,
            )
        }
        "resolve_policy_approval_basis" => outcome(
            ab::resolve_policy_approval_basis(
                c.value(a0, "state")?,
                c.string(a1, "work_item_id")?,
                c.value(a2, "stage")?,
                c.value(a3, "evaluation")?,
            ),
            str_frame,
        ),
        "record_technical_review_block_pin" => {
            let state = c.value(a0, "state")?;
            match ab::record_technical_review_block_pin(
                state,
                c.string(a1, "work_item_id")?,
                c.string(None, "bundle_id")?,
                c.string(None, "review_content_id")?,
                c.string(None, "now")?,
            ) {
                Ok(out) => {
                    let same = matches!(out, Cow::Borrowed(_));
                    match dumped(&out) {
                        Ok(text) => json_frame(&json!({"same": same, "state": text})),
                        Err(e) => error_frame(&e),
                    }
                }
                Err(e) => error_frame(&e),
            }
        }
        "apply_technical_approval" => error_outcome(
            ab::apply_technical_approval(
                c.value(a0, "state")?,
                c.string(a1, "work_item_id")?,
                c.value(a2, "record")?,
                c.string(a3, "now")?,
            )
            .and_then(|s| dumped(&s)),
            str_frame,
        ),
        "mark_technical_approval_stale" => error_outcome(
            ab::mark_technical_approval_stale(
                c.value(a0, "state")?,
                c.string(a1, "work_item_id")?,
                c.string(a2, "now")?,
            )
            .and_then(|s| dumped(&s)),
            str_frame,
        ),
        // `name` is as the dispatcher got it (ops10 passes it on unstripped)
        _ => return crate::pure_state_ops12::call(name, c),
    };
    Ok(Some(frame))
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Map};

    use crate::pure_state_ops::call;

    /// The ops of slice 5m are reached through ops8, ops9 and ops10 with the name unstripped, so
    /// they do not answer to `pure_state.ordered_<op>`: the dispatcher refuses those as it refuses
    /// any unknown op.
    #[test]
    fn ordered_prefix_is_not_an_alias_of_a_slice_5m_op() {
        let mut kwargs = Map::new();
        kwargs.insert("work_item_id".into(), json!("w"));
        kwargs.insert("stage".into(), json!("plan"));
        let args = [json!("w plan")];
        assert!(matches!(
            call("pure_state.validate_user_confirmation", &args, &kwargs),
            Ok(Some(_))
        ));
        for op in [
            "ordered_validate_user_confirmation",
            "ordered_resolve_approval_basis",
            "ordered_resolve_policy_approval_basis",
            "ordered_record_technical_review_block_pin",
            "ordered_apply_technical_approval",
            "ordered_mark_technical_approval_stale",
            "no_such_op",
        ] {
            let full = format!("pure_state.{op}");
            let err = call(&full, &args, &kwargs).err();
            assert_eq!(err, Some(format!("unknown op {full}")), "{op}");
        }
    }
}
