//! The parity-harness operations of slice 5o (the implementation-review recording and the
//! provenance recovery of `workflow_state.py`): the `pure_state.<function>` ops of
//! `workflow-core-parity-shim`, dispatched from `pure_state_ops12`; any other name is handed on to
//! `pure_state_ops15`. Arguments and frames follow the earlier slices; the Python wrappers are the
//! `ps13_*` functions of `rust/parity/adapters/parity_wrappers.py`.
//!
//! The two checks answer `null`. A returned state is answered as `json.dumps(state, indent=2)`,
//! so a case sees the key order Python built; `record_local_implementation_review` answers
//! `{same, state}` (`same`: the input itself came back, Python's `result is state`). The state,
//! the work item, the bundle-generation stage, head and outcome (`outcome` defaults to
//! `"ordinary"`), the verdict, the bundle id, the round, the audit and the three arguments of the
//! confirmation check are any decoded value; the other ids, the verdict text and the time are
//! `str` (the audit and the verdict text default to `None`, as does a `null` one).

use std::borrow::Cow;

use serde_json::{json, Value};

use crate::fingerprint_ops::Frame;
use crate::pure_state::impl_review_recording as irr;
use crate::pure_state_ops::{json_frame, null_frame, str_frame, BadArgs, Call};
use crate::pure_state_ops4::{error_frame, error_outcome, opt_string, optional};
use crate::pyfmt::dumps::dumps_indent2;
use crate::wferr::Error;

fn dumped(state: &Value) -> Result<String, Error> {
    Ok(dumps_indent2(state)?)
}

/// Run the op `pure_state.<name>` of this slice, or hand it on to `pure_state_ops15`. The
/// name arrives unstripped: an `ordered_` prefix is not an alias of these ops.
pub(crate) fn call(name: &str, c: &Call) -> Result<Option<Frame>, BadArgs> {
    let (a0, a1, a2) = (Some(0), Some(1), Some(2));
    let frame = match name {
        "record_bundle_generation" => {
            let ordinary = Value::from("ordinary");
            error_outcome(
                irr::record_bundle_generation(
                    c.value(a0, "state")?,
                    c.string(a1, "work_item_id")?,
                    c.value(None, "stage")?,
                    c.value(None, "head")?,
                    c.string(None, "now")?,
                    c.get(None, "outcome").unwrap_or(&ordinary),
                )
                .and_then(|s| dumped(&s)),
                str_frame,
            )
        }
        "enter_applying_review_feedback" => error_outcome(
            irr::enter_applying_review_feedback(
                c.value(a0, "state")?,
                c.string(a1, "work_item_id")?,
                c.string(a2, "now")?,
            )
            .and_then(|s| dumped(&s)),
            str_frame,
        ),
        "validate_implementation_provenance_recovery_confirmation" => null_frame(
            irr::validate_implementation_provenance_recovery_confirmation(
                c.value(a0, "text")?,
                c.value(None, "work_item_id")?,
                c.value(None, "superseded_commit")?,
            ),
        ),
        "apply_implementation_provenance_recovery" => error_outcome(
            irr::apply_implementation_provenance_recovery(
                c.value(a0, "state")?,
                c.string(a1, "work_item_id")?,
                c.string(a2, "now")?,
            )
            .and_then(|s| dumped(&s)),
            str_frame,
        ),
        "validate_local_implementation_review_preconditions" => null_frame(
            irr::validate_local_implementation_review_preconditions(c.value(a0, "work_item")?),
        ),
        "record_local_implementation_review" => {
            let state = c.value(a0, "state")?;
            let review = irr::LocalReview {
                verdict: c.value(None, "verdict")?,
                bundle_id: c.value(None, "bundle_id")?,
                review_content_id: c.string(None, "review_content_id")?,
                round: c.value(None, "round")?,
                now: c.string(None, "now")?,
                audit: optional(c, None, "audit"),
                verdict_text: opt_string(c, None, "verdict_text")?,
            };
            match irr::record_local_implementation_review(
                state,
                c.string(a1, "work_item_id")?,
                &review,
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
        _ => return crate::pure_state_ops15::call(name, c),
    };
    Ok(Some(frame))
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Map};

    use crate::pure_state_ops::call;

    /// The ops of slice 5o are reached through ops8 to ops12 with the name unstripped, so they do
    /// not answer to `pure_state.ordered_<op>`: the dispatcher refuses those as it refuses any
    /// unknown op.
    #[test]
    fn ordered_prefix_is_not_an_alias_of_a_slice_5o_op() {
        let mut kwargs = Map::new();
        kwargs.insert("work_item_id".into(), json!("w"));
        kwargs.insert("superseded_commit".into(), json!("abc"));
        let args = [json!("w abc")];
        assert!(matches!(
            call(
                "pure_state.validate_implementation_provenance_recovery_confirmation",
                &args,
                &kwargs
            ),
            Ok(Some(_))
        ));
        for op in [
            "ordered_record_bundle_generation",
            "ordered_enter_applying_review_feedback",
            "ordered_validate_implementation_provenance_recovery_confirmation",
            "ordered_apply_implementation_provenance_recovery",
            "ordered_validate_local_implementation_review_preconditions",
            "ordered_record_local_implementation_review",
            "no_such_op",
        ] {
            let full = format!("pure_state.{op}");
            let err = call(&full, &args, &kwargs).err();
            assert_eq!(err, Some(format!("unknown op {full}")), "{op}");
        }
    }
}
