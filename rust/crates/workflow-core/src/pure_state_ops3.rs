//! The parity-harness operations of slice 3b (`validate_state` and its closure): the
//! `pure_state.<function>` ops of `workflow-core-parity-shim`, dispatched from
//! `pure_state_ops2`. Arguments and frames follow slices 3c-1 and 3c-2; the Python wrapper of
//! `validate_state` (`ps_validate_state` in `rust/parity/adapters/parity_wrappers.py`) turns its
//! `repo_root` string into a `Path`.
//!
//! The gate-policy checks `validate_state` can call are the native [`GatePolicy`] (slice GP-1).

use std::path::Path;

use serde_json::Value;

use crate::fingerprint_ops::Frame;
use crate::gate_policy::GatePolicy;
use crate::git::SystemGit;
use crate::pure_state::validate_item as item;
use crate::pure_state::validate_leaf as leaf;
use crate::pure_state::validate_ledgers as ledgers;
use crate::pure_state::validate_state::validate_state;
use crate::pure_state_ops::{
    json_frame, null_frame, outcome, str_frame, strings_json, BadArgs, Call,
};

/// A key and value of a decoded document argument that Python passes as `None`.
fn optional(v: Option<&Value>) -> Option<&Value> {
    v.filter(|v| !v.is_null())
}

/// The result of a key normaliser: a `str` frame for a string key, else the value as JSON.
fn key_frame(key: Value) -> Frame {
    match key {
        Value::String(s) => str_frame(s),
        other => json_frame(&other),
    }
}

/// Run the op `pure_state.<name>` of this slice; `Ok(None)` when `name` is not one of them.
pub(crate) fn call(name: &str, c: &Call) -> Result<Option<Frame>, BadArgs> {
    let (a0, a1) = (Some(0), Some(1));
    let system = crate::git::SystemGit::default();
    let gate = GatePolicy::new(&system);
    let frame = match name {
        "validate_work_item_kind" => null_frame(leaf::validate_work_item_kind(
            c.value(a0, "work_item_kind")?,
        )),
        "_normalize_plan_review_stage_key" => {
            key_frame(leaf::normalize_plan_review_stage_key(c.value(a0, "key")?))
        }
        "_normalize_implementation_review_stage_key" => key_frame(
            leaf::normalize_implementation_review_stage_key(c.value(a0, "key")?),
        ),
        "normalize_plan_review_stages" => outcome(
            leaf::normalize_plan_review_stages(c.value(a0, "stages")?),
            |v| json_frame(&v),
        ),
        "normalize_implementation_review_stages" => outcome(
            leaf::normalize_implementation_review_stages(c.value(a0, "stages")?),
            |v| json_frame(&v),
        ),
        "validate_policy_satisfied_confirmation" => {
            null_frame(leaf::validate_policy_satisfied_confirmation(
                c.value(a0, "value")?,
                c.value(a1, "policy_digest")?,
            ))
        }
        "_describe_malformed_review_content_manifest_shape" => {
            match leaf::describe_malformed_review_content_manifest_shape(c.value(a0, "manifest")?) {
                Some(text) => str_frame(text),
                None => json_frame(&Value::Null),
            }
        }
        "validate_approval_record" => null_frame(leaf::validate_approval_record(
            c.value(a0, "record")?,
            c.value(None, "stage")?,
        )),
        "_validate_ledger_entry_audit" => null_frame(leaf::validate_ledger_entry_audit(
            c.value(a0, "label")?,
            c.value(a1, "entry")?,
        )),
        "_validate_plan_review_stages" => {
            null_frame(item::validate_plan_review_stages(c.value(a0, "work_item")?))
        }
        "_validate_implementation_review_stages" => null_frame(
            item::validate_implementation_review_stages(c.value(a0, "work_item")?),
        ),
        "_validate_technical_review_block_pins" => null_frame(
            item::validate_technical_review_block_pins(c.value(a0, "work_item")?),
        ),
        "_validate_plan_review_binding" => null_frame(item::validate_plan_review_binding(
            c.value(a0, "work_item_id")?,
            c.value(a1, "work_item")?,
        )),
        "_validate_consumed_plan_review_content_ids" => {
            null_frame(item::validate_consumed_plan_review_content_ids(
                c.value(a0, "work_item_id")?,
                c.value(a1, "work_item")?,
            ))
        }
        "_validate_gate_policy_state_fields" => null_frame(
            item::validate_gate_policy_state_fields(c.value(a0, "state")?, &gate),
        ),
        "_validate_work_item" => null_frame(item::validate_work_item(
            c.value(a0, "work_item_id")?,
            c.value(a1, "work_item")?,
            &gate,
        )),
        "acceptance_satisfaction_errors" => json_frame(&strings_json(
            ledgers::acceptance_satisfaction_errors(c.value(a0, "record")?),
        )),
        "optional_findings_errors" => json_frame(&strings_json(ledgers::optional_findings_errors(
            c.value(a0, "ledger")?,
        ))),
        "reopenings_errors" => outcome(
            ledgers::reopenings_errors(
                c.value(a0, "reopenings")?,
                optional(c.get(a1, "evidence")).unwrap_or(&Value::Null),
            ),
            |e| json_frame(&strings_json(e)),
        ),
        "validate_state" => {
            let repo_root = match optional(c.get(Some(2), "repo_root")) {
                None => None,
                Some(Value::String(s)) => Some(Path::new(s.as_str())),
                Some(_) => return Err("argument repo_root must be a string or null".to_string()),
            };
            let git = SystemGit::default();
            match validate_state(
                c.value(a0, "state")?,
                optional(c.get(a1, "registry")),
                repo_root,
                &git,
                &gate,
            ) {
                Ok(()) => json_frame(&Value::Null),
                Err(e) => Frame {
                    tag: "exception",
                    payload: format!("{}: {}", e.class_name(), e.message()).into_bytes(),
                },
            }
        }
        _ => return crate::pure_state_ops7::call(name, c),
    };
    Ok(Some(frame))
}
