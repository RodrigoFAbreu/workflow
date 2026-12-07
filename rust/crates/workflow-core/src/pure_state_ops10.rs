//! The parity-harness operations of slice 5l (the legacy work items and the stage-key migration of
//! `workflow_state.py`): the `pure_state.<function>` ops of `workflow-core-parity-shim`, dispatched
//! from `pure_state_ops9`; any other name is handed on to `pure_state_ops11`. Arguments and frames
//! follow the earlier slices; the Python wrappers are the `ps10_*` functions of
//! `rust/parity/adapters/parity_wrappers.py`.
//!
//! A returned state is answered as `json.dumps(state, indent=2)`, so a case sees the key order
//! Python built. Every argument the functions only store arrives as the JSON value it is.

use serde_json::Value;

use crate::fingerprint_ops::Frame;
use crate::pure_state::legacy_items as legacy;
use crate::pure_state_ops::{str_frame, BadArgs, Call};
use crate::pure_state_ops4::error_outcome;
use crate::pyfmt::dumps::dumps_indent2;
use crate::wferr::Error;

fn dumped(state: &Value) -> Result<String, Error> {
    Ok(dumps_indent2(state)?)
}

/// Run the op `pure_state.<name>` of this slice, or hand it on to `pure_state_ops11`.
pub(crate) fn call(name: &str, c: &Call) -> Result<Option<Frame>, BadArgs> {
    let frame = match name {
        "import_legacy_work_item" => {
            let args = legacy::LegacyImport {
                work_item_id: c.value(None, "work_item_id")?,
                plan_path: c.value(None, "plan_path")?,
                registry_path: c.value(None, "registry_path")?,
                base_commit: c.value(None, "base_commit")?,
                reviewed_content_commit: c.value(None, "reviewed_content_commit")?,
                approved_review_content_id: c.value(None, "approved_review_content_id")?,
                legacy_evidence: c.value(None, "legacy_evidence")?,
                user_confirmation: c.value(None, "user_confirmation")?,
                now: c.value(None, "now")?,
            };
            let result = legacy::import_legacy_work_item(c.value(Some(0), "state")?, &args);
            error_outcome(result.and_then(|s| dumped(&s)), |t| str_frame(&t))
        }
        "retire_legacy_work_item" => {
            let result = legacy::retire_legacy_work_item(
                c.value(Some(0), "state")?,
                c.value(Some(1), "work_item_id")?,
                c.value(Some(2), "now")?,
                c.value(Some(3), "user_confirmation")?,
            );
            error_outcome(result.and_then(|s| dumped(&s)), |t| str_frame(&t))
        }
        "migrate_plan_review_stage_keys" => {
            let result = legacy::migrate_plan_review_stage_keys(c.value(Some(0), "state")?);
            error_outcome(result.and_then(|s| dumped(&s)), |t| str_frame(&t))
        }
        // `name` is as the dispatcher got it (ops9 passes it on unstripped)
        _ => return crate::pure_state_ops11::call(name, c),
    };
    Ok(Some(frame))
}
