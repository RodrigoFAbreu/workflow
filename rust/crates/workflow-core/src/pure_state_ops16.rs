//! The parity-harness operations of step 6's slice P5b-1 (the apply-review-feedback binding of
//! `workflow_state.py`, `crate::pure_state::apply_binding`): the `pure_state.<function>` ops of
//! `workflow-core-parity-shim`, dispatched from `pure_state_ops17`, which hands on to this module,
//! the end of the chain, any name it does not know, with the unstripped name. The Python wrappers
//! are the `p5b1_*` functions of `rust/parity/adapters/parity_wrappers.py`.
//!
//! `repo_root`, the work item id and the feedback text are `str`; the work item,
//! `publication_status` and `stage` any decoded value. `_apply_review_bundle_dir` answers the
//! path's text. `assert_apply_review_feedback_binding` answers its result, or for a refusal
//! `{raised, binding, bundle_id}`: the exception's `"Class: message"` and its two attributes,
//! `"@unset"` for an attribute the exception does not carry, so an attribute that is missing, or
//! set where Python sets none, is seen by the case.

use std::path::Path;

use serde_json::{json, Value};

use crate::errors::{Attr, WorkflowError};
use crate::fingerprint_ops::Frame;
use crate::pure_state::apply_binding as ab;
use crate::pure_state_ops::{json_frame, outcome, str_frame, BadArgs, Call};
use crate::pyfmt::os::path_text;

/// `getattr(exc, name, "@unset")` of an attribute the binding sets.
fn attr_value(e: &WorkflowError, name: &str) -> Value {
    match e.attr(name) {
        None => Value::from("@unset"),
        Some(Attr::Str(s)) => Value::from(s.as_str()),
        Some(Attr::OptStr(s)) => s.as_deref().map_or(Value::Null, Value::from),
        Some(Attr::Json(v)) => v.clone(),
        Some(Attr::StrList(v)) => json!(v),
    }
}

/// Run the op `pure_state.<name>` of this slice; `Ok(None)` when `name` is not one of them. The
/// name arrives unstripped: an `ordered_` prefix is not an alias of these ops.
pub(crate) fn call(name: &str, c: &Call) -> Result<Option<Frame>, BadArgs> {
    let (a0, a1, a2) = (Some(0), Some(1), Some(2));
    let frame = match name {
        "assert_apply_plan_review_feedback" => outcome(
            ab::assert_apply_plan_review_feedback(
                c.value(a0, "work_item")?,
                c.string(a1, "work_item_id")?,
                c.string(None, "feedback_content")?,
                c.value(None, "publication_status")?,
            ),
            str_frame,
        ),
        "_apply_review_bundle_dir" => outcome(
            ab::apply_review_bundle_dir(
                Path::new(c.string(a0, "repo_root")?),
                c.string(a1, "work_item_id")?,
                c.value(a2, "stage")?,
            ),
            |p| str_frame(path_text(&p)),
        ),
        "apply_review_feedback_binding_selection" => outcome(
            ab::apply_review_feedback_binding_selection(
                Path::new(c.string(a0, "repo_root")?),
                c.value(a1, "work_item")?,
                c.string(a2, "work_item_id")?,
                c.value(None, "stage")?,
                c.string(None, "feedback_content")?,
            ),
            str_frame,
        ),
        "assert_apply_review_feedback_binding" => {
            match ab::assert_apply_review_feedback_binding(
                Path::new(c.string(a0, "repo_root")?),
                c.value(a1, "work_item")?,
                c.string(a2, "work_item_id")?,
                c.value(None, "stage")?,
                c.string(None, "feedback_content")?,
            ) {
                Ok(v) => json_frame(&v),
                Err(e) => json_frame(&json!({
                    "raised": e.frame_text(),
                    "binding": attr_value(&e, "binding"),
                    "bundle_id": attr_value(&e, "bundle_id"),
                })),
            }
        }
        "_content_bound_apply_review_feedback" => outcome(
            ab::content_bound_apply_review_feedback(
                Path::new(c.string(a0, "repo_root")?),
                c.value(a1, "work_item")?,
                c.string(a2, "work_item_id")?,
                c.value(None, "stage")?,
                c.string(None, "feedback_content")?,
            ),
            |v| json_frame(&v),
        ),
        _ => return Ok(None),
    };
    Ok(Some(frame))
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Map};

    use crate::pure_state_ops::call;

    /// The ops of slice P5b-1 are reached through ops8 to ops15 and ops17 with the name unstripped, so they
    /// do not answer to `pure_state.ordered_<op>`: the dispatcher refuses those as it refuses any
    /// unknown op.
    #[test]
    fn ordered_prefix_is_not_an_alias_of_a_slice_p5b1_op() {
        let mut kwargs = Map::new();
        kwargs.insert("feedback_content".into(), json!("Status: APPROVE\n"));
        kwargs.insert("publication_status".into(), json!("BOUND"));
        let item = json!({"governing_workflow_version": "1"});
        let ok = call(
            "pure_state.assert_apply_plan_review_feedback",
            &[item.clone(), json!("w")],
            &kwargs,
        );
        assert!(matches!(ok, Ok(Some(_))));
        for op in [
            "ordered_assert_apply_plan_review_feedback",
            "ordered_assert_apply_review_feedback_binding",
            "ordered__apply_review_bundle_dir",
            "no_such_op",
        ] {
            let full = format!("pure_state.{op}");
            let err = call(&full, &[item.clone(), json!("w")], &kwargs).err();
            assert_eq!(err, Some(format!("unknown op {full}")), "{op}");
        }
    }

    /// An error raised inside the `try` carries both attributes; one raised before it neither.
    #[test]
    fn the_binding_attributes_are_set_only_inside_the_try() {
        use crate::errors::Attr;
        use crate::pure_state::apply_binding as ab;
        use std::path::Path;
        let root = Path::new("/nonexistent-p5b1-root");
        let item = json!({"governing_workflow_version": "1", "base_commit": "b"});
        let e = ab::assert_apply_review_feedback_binding(root, &item, "w", &json!("x"), "")
            .unwrap_err();
        assert_eq!(e.class(), "ValueError");
        assert!(e.attr("binding").is_none() && e.attr("bundle_id").is_none());
        let e = ab::assert_apply_review_feedback_binding(root, &item, "w", &json!("plan"), "")
            .unwrap_err();
        assert_eq!(e.class(), "MissingRequiredBundleFileError");
        assert_eq!(e.attr("binding"), Some(&Attr::Str("bundle".into())));
        assert_eq!(e.attr("bundle_id"), Some(&Attr::OptStr(None)));
    }
}
