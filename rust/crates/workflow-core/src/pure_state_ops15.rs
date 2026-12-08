//! The parity-harness operations of slice 5q (the plan-revision publication of
//! `workflow_state.py`): the `pure_state.<function>` ops of `workflow-core-parity-shim`,
//! dispatched from `pure_state_ops14`, which hands on to this module any name it does not know, with
//! the unstripped name; this module hands its own unknown names on to `pure_state_ops16`. The Python wrappers are the `ps15_*` functions of `rust/parity/adapters/parity_wrappers.py`.
//!
//! Both ops answer `{same, state}`: `same` is Python's `result is state` (an idempotent
//! publication returns the input itself), `state` the returned state as `json.dumps(state,
//! indent=2)`, so a case sees the key order Python built. The state, `plan_revision` and
//! `review_content_id` are any decoded value (`review_content_id` defaults to `None` for
//! `publish_plan_revision`, as does a `null` one; `_publish_plan_revision_two_stage` requires it);
//! the work item id and the time are `str`.

use std::borrow::Cow;

use serde_json::{json, Value};

use crate::fingerprint_ops::Frame;
use crate::pure_state::plan_publication as pp;
use crate::pure_state_ops::{json_frame, BadArgs, Call};
use crate::pure_state_ops4::error_frame;
use crate::pyfmt::dumps::dumps_indent2;
use crate::wferr::Error;

/// `{same, state}` of a publication's result.
fn same_frame(r: Result<Cow<'_, Value>, Error>) -> Frame {
    match r {
        Ok(out) => {
            let same = matches!(out, Cow::Borrowed(_));
            match dumps_indent2(&out) {
                Ok(text) => json_frame(&json!({"same": same, "state": text})),
                Err(e) => error_frame(&e.into()),
            }
        }
        Err(e) => error_frame(&e),
    }
}

/// Run the op `pure_state.<name>` of this slice; `Ok(None)` when `name` is not one of them. The
/// name arrives unstripped: an `ordered_` prefix is not an alias of these ops.
pub(crate) fn call(name: &str, c: &Call) -> Result<Option<Frame>, BadArgs> {
    let (a0, a1, a2, a3) = (Some(0), Some(1), Some(2), Some(3));
    let frame = match name {
        "publish_plan_revision" => {
            let null = Value::Null;
            same_frame(pp::publish_plan_revision(
                c.value(a0, "state")?,
                c.string(a1, "work_item_id")?,
                c.value(a2, "plan_revision")?,
                c.string(a3, "now")?,
                c.get(None, "review_content_id").unwrap_or(&null),
            ))
        }
        "_publish_plan_revision_two_stage" => same_frame(pp::publish_plan_revision_two_stage(
            c.value(a0, "state")?,
            c.string(a1, "work_item_id")?,
            c.value(a2, "plan_revision")?,
            c.string(a3, "now")?,
            c.value(None, "review_content_id")?,
        )),
        _ => return crate::pure_state_ops16::call(name, c),
    };
    Ok(Some(frame))
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Map};

    use crate::pure_state_ops::call;

    /// The ops of slice 5q are reached through ops8 to ops14 with the name unstripped, so they do
    /// not answer to `pure_state.ordered_<op>`: the dispatcher refuses those as it refuses any
    /// unknown op.
    #[test]
    fn ordered_prefix_is_not_an_alias_of_a_slice_5q_op() {
        let mut kwargs = Map::new();
        kwargs.insert("review_content_id".into(), json!("c".repeat(64)));
        let state = json!({"work_items": {"w": {"phase": "PLANNING",
            "governing_workflow_version": "2.2"}}});
        let args = [state, json!("w"), json!(1), json!("t")];
        for op in ["publish_plan_revision", "_publish_plan_revision_two_stage"] {
            assert!(
                matches!(
                    call(&format!("pure_state.{op}"), &args, &kwargs),
                    Ok(Some(_))
                ),
                "{op}"
            );
        }
        for op in [
            "ordered_publish_plan_revision",
            "ordered__publish_plan_revision_two_stage",
            "no_such_op",
        ] {
            let full = format!("pure_state.{op}");
            let err = call(&full, &args, &kwargs).err();
            assert_eq!(err, Some(format!("unknown op {full}")), "{op}");
        }
    }
}
