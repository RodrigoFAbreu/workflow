//! The parity-harness operations of slice 5n (the local plan-review recording and the plan-review
//! bundle binding of `workflow_state.py`): the `pure_state.<function>` ops of
//! `workflow-core-parity-shim`, dispatched from `pure_state_ops11`; any other name is handed on to
//! `pure_state_ops13`. Arguments and frames follow the earlier slices; the Python wrappers are the
//! `ps12_*` functions of `rust/parity/adapters/parity_wrappers.py`.
//!
//! A returned state is answered as `json.dumps(state, indent=2)`, so a case sees the key order
//! Python built. `record_local_plan_review`, `ensure_plan_review_binding_marker` and
//! `bind_plan_review_bundle` answer `{same, state}` (`same`: the input itself came back, Python's
//! `result is state`). The state, the work item, the record, the binding, the bundle id, the round,
//! the audit, the reviewed id and revision of `_assert_not_consumed` and the `now` of the retired
//! writer are any decoded value; the other ids, the verdict, the command, the time and the text are
//! `str`, `explicit_id` a `bool`. `validate_local_plan_review_preconditions_bound` and
//! `assert_plan_review_withdrawal_allowed` read the case's tree (`repo_root`); the first takes
//! the canned plan-stage content id of slice 3c-3 (`seam`).

use std::borrow::Cow;

use serde_json::{json, Value};

use crate::fingerprint_ops::Frame;
use crate::pure_state::plan_review_binding as prb;
use crate::pure_state::review_bundles::ReviewIo;
use crate::pure_state_ops::{json_frame, null_frame, outcome, str_frame, BadArgs, Call};
use crate::pure_state_ops4::{
    error_frame, error_outcome, opt_str_frame, opt_string, optional, root_of, CannedContent,
};
use crate::pyfmt::dumps::dumps_indent2;
use crate::temp::SystemTempRoot;
use crate::wferr::Error;

fn dumped(state: &Value) -> Result<String, Error> {
    Ok(dumps_indent2(state)?)
}

/// `{same, state}` of a function that may answer its input itself.
fn same_frame(result: Result<Cow<'_, Value>, Error>) -> Frame {
    match result {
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

/// Run the op `pure_state.<name>` of this slice, or hand it on to `pure_state_ops13`. The
/// name arrives unstripped: an `ordered_` prefix is not an alias of these ops.
pub(crate) fn call(name: &str, c: &Call) -> Result<Option<Frame>, BadArgs> {
    let (a0, a1, a2, a3, a4) = (Some(0), Some(1), Some(2), Some(3), Some(4));
    let frame = match name {
        "validate_local_plan_review_preconditions" => null_frame(
            prb::validate_local_plan_review_preconditions(c.value(a0, "work_item")?),
        ),
        "record_local_plan_review" => {
            let review = prb::LocalReview {
                verdict: c.string(None, "verdict")?,
                bundle_id: c.value(None, "bundle_id")?,
                review_content_id: c.string(None, "review_content_id")?,
                round: c.value(None, "round")?,
                now: c.string(None, "now")?,
                audit: optional(c, None, "audit"),
                verdict_text: opt_string(c, None, "verdict_text")?,
            };
            let state = c.value(a0, "state")?;
            same_frame(
                prb::record_local_plan_review(state, c.string(a1, "work_item_id")?, &review)
                    .map_err(Error::from),
            )
        }
        "transition_to_awaiting_local_plan_review" => outcome(
            prb::transition_to_awaiting_local_plan_review(
                c.value(a0, "state")?,
                c.string(a1, "work_item_id")?,
                c.value(a2, "now")?,
            ),
            |v| json_frame(&v),
        ),
        "_plan_review_remedy_rerun" => str_frame(prb::plan_review_remedy_rerun(
            c.string(a0, "command")?,
            c.string(a1, "work_item_id")?,
        )),
        "assert_plan_review_entry_phase" => null_frame(prb::assert_plan_review_entry_phase(
            c.value(a0, "work_item")?,
            c.string(a1, "work_item_id")?,
            c.string(None, "command")?,
        )),
        "_plan_review_binding_for_write" => outcome(
            prb::plan_review_binding_for_write(
                c.value(a0, "work_item")?,
                c.string(a1, "work_item_id")?,
            ),
            |v| json_frame(&v),
        ),
        "_assert_not_consumed" => null_frame(prb::assert_not_consumed(
            c.value(a0, "work_item")?,
            c.value(a1, "record")?,
            c.string(a2, "work_item_id")?,
            c.value(a3, "review_content_id")?,
            c.value(a4, "plan_revision")?,
        )),
        "_plan_amendment_is_open" => outcome(
            prb::plan_amendment_is_open(c.value(a0, "work_item")?),
            |b| json_frame(&Value::Bool(b)),
        ),
        "ensure_plan_review_binding_marker" => {
            let state = c.value(a0, "state")?;
            same_frame(
                prb::ensure_plan_review_binding_marker(
                    state,
                    c.string(a1, "work_item_id")?,
                    c.string(a2, "now")?,
                )
                .map_err(Error::from),
            )
        }
        "bind_plan_review_bundle" => {
            let state = c.value(a0, "state")?;
            same_frame(
                prb::bind_plan_review_bundle(
                    state,
                    c.string(a1, "work_item_id")?,
                    c.value(None, "binding")?,
                    c.string(None, "now")?,
                )
                .map_err(Error::from),
            )
        }
        "withdraw_plan_review" => error_outcome(
            prb::withdraw_plan_review(
                c.value(a0, "state")?,
                c.string(a1, "work_item_id")?,
                c.string(a2, "now")?,
            )
            .map_err(Error::from)
            .and_then(|s| dumped(&s)),
            str_frame,
        ),
        "assert_plan_review_withdrawal_allowed" => {
            let explicit_id = match c.value(None, "explicit_id")? {
                Value::Bool(b) => *b,
                _ => return Err("argument explicit_id must be a boolean".to_owned()),
            };
            null_frame(prb::assert_plan_review_withdrawal_allowed(
                root_of(c.string(a0, "repo_root")?),
                c.string(a1, "work_item_id")?,
                explicit_id,
            ))
        }
        "validate_local_plan_review_preconditions_bound" => {
            let content = CannedContent::of(c.get(a2, "seam"))?;
            let temp = SystemTempRoot;
            let io = ReviewIo {
                content: &content,
                temp: &temp,
            };
            error_outcome(
                prb::validate_local_plan_review_preconditions_bound(
                    root_of(c.string(a0, "repo_root")?),
                    c.value(a1, "work_item")?,
                    &io,
                ),
                opt_str_frame,
            )
        }
        _ => return crate::pure_state_ops13::call(name, c),
    };
    Ok(Some(frame))
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Map};

    use crate::pure_state_ops::call;

    /// The ops of slice 5n are reached through ops8 to ops11 with the name unstripped, so they do
    /// not answer to `pure_state.ordered_<op>`: the dispatcher refuses those as it refuses any
    /// unknown op.
    #[test]
    fn ordered_prefix_is_not_an_alias_of_a_slice_5n_op() {
        let kwargs = Map::new();
        let args = [json!("/milestone-plan"), json!("w")];
        assert!(matches!(
            call("pure_state._plan_review_remedy_rerun", &args, &kwargs),
            Ok(Some(_))
        ));
        for op in [
            "ordered_validate_local_plan_review_preconditions",
            "ordered_record_local_plan_review",
            "ordered_transition_to_awaiting_local_plan_review",
            "ordered__plan_review_remedy_rerun",
            "ordered_assert_plan_review_entry_phase",
            "ordered__plan_review_binding_for_write",
            "ordered__assert_not_consumed",
            "ordered__plan_amendment_is_open",
            "ordered_ensure_plan_review_binding_marker",
            "ordered_bind_plan_review_bundle",
            "ordered_withdraw_plan_review",
            "ordered_assert_plan_review_withdrawal_allowed",
            "ordered_validate_local_plan_review_preconditions_bound",
            "no_such_op",
        ] {
            let full = format!("pure_state.{op}");
            let err = call(&full, &args, &kwargs).err();
            assert_eq!(err, Some(format!("unknown op {full}")), "{op}");
        }
    }
}
