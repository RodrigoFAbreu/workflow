//! The gate-policy adoption helpers of slice 3c-4b: `gate_policy_adoption_lowering`,
//! `assert_gate_policy_fields_unchanged_or_tightened`, `record_gate_policy_adoption` and
//! `open_bundles_staled_by_adoption`.
//!
//! `gate_policy_adoption_lowering` and `record_gate_policy_adoption` call slice GP-1's native
//! `gate_policy` functions directly. `assert_gate_policy_fields_unchanged_or_tightened` reads the
//! repository's history and goes through [`GatePolicySeam`] until slice GP-2 (D-015).
//! `open_bundles_staled_by_adoption` makes no gate-policy call.

use std::path::Path;

use serde_json::{Map, Value};

use super::raise;
use super::validate_leaf::{get, in_frozenset};
use crate::constants as c;
use crate::errors::WorkflowError;
use crate::gate_policy;
use crate::gate_policy_history::{self as history, Gp};
use crate::pyfmt::ops::{py_get, py_items, py_iter, py_subscript};
use crate::pyfmt::py_truthy;
use crate::wferr::Error;

/// `gate_policy_adoption_lowering(adoption_before, floor_before, policy)` (line 20846).
pub fn gate_policy_adoption_lowering(
    adoption_before: &Value,
    floor_before: &Value,
    policy: &Value,
) -> Result<Vec<String>, WorkflowError> {
    gate_policy::adoption_lowering(adoption_before, floor_before, policy)
}

/// `assert_gate_policy_fields_unchanged_or_tightened(repo_root, commit)` (line 20820).
pub fn assert_gate_policy_fields_unchanged_or_tightened(
    cx: Gp<'_>,
    repo_root: &Path,
    commit: &Value,
) -> Result<(), Error> {
    history::assert_gate_policy_fields_unchanged_or_tightened(cx, repo_root, commit)
}

/// `record_gate_policy_adoption(state, *, policy, confirmation, now, lowered)` (line 20854):
/// the new state, `state` untouched.
pub fn record_gate_policy_adoption(
    state: &Value,
    policy: &Value,
    confirmation: &Value,
    now: &Value,
    lowered: &Value,
) -> Result<Value, WorkflowError> {
    if let Err(e) = gate_policy::validate_policy(policy) {
        if e.is_a("InvalidGatePolicyError") {
            return Err(raise(
                "InvalidGatePolicyAdoptionError",
                format!("the policy is invalid: {}", e.message()),
            ));
        }
        return Err(e);
    }
    let digest = Value::String(gate_policy::policy_digest(policy)?);
    gate_policy::validate_gate_policy_confirmation(confirmation, &digest)?;
    let previous = py_get(state, c::GATE_POLICY_ADOPTION_KEY)?;
    let mut history: Vec<Value> = Vec::new();
    if let Some(previous @ Value::Object(_)) = previous {
        let earlier = match py_get(previous, "history")? {
            Some(v) => py_iter(v)?,
            None => Vec::new(),
        };
        history = earlier;
        history.push(py_subscript(previous, "sha256")?.clone());
    }
    let mut record = Map::new();
    record.insert("sha256".into(), digest.clone());
    record.insert("adopted_at".into(), now.clone());
    record.insert("confirmation".into(), confirmation.clone());
    record.insert("policy".into(), policy.clone());
    record.insert("history".into(), Value::Array(history));
    record.insert("lowered".into(), Value::Array(py_iter(lowered)?));
    let record = Value::Object(record);
    let problems = gate_policy::adoption_record_errors(&record)?;
    if !problems.is_empty() {
        return Err(raise("InvalidGatePolicyAdoptionError", problems.join("; ")));
    }
    let resolved = gate_policy::resolve_policy(policy)?;
    let mut floor = Map::new();
    floor.insert("policy".into(), resolved.clone());
    floor.insert(
        "digest".into(),
        Value::String(gate_policy::policy_digest(&resolved)?),
    );
    floor.insert("recorded_at".into(), now.clone());
    floor.insert("observed".into(), Value::Array(vec![digest]));
    let mut new_state = state.clone();
    let Value::Object(map) = &mut new_state else {
        unreachable!("state.get succeeded, so state is a dict")
    };
    map.insert(c::GATE_POLICY_ADOPTION_KEY.into(), record);
    map.insert(c::GATE_POLICY_FLOOR_KEY.into(), Value::Object(floor));
    Ok(new_state)
}

fn open_bundle(id: &str, stage: &str, phase: &Value, way_out: String) -> Value {
    let mut m = Map::new();
    m.insert("work_item_id".into(), Value::String(id.into()));
    m.insert("stage".into(), Value::String(stage.into()));
    m.insert("phase".into(), phase.clone());
    m.insert("way_out".into(), Value::String(way_out));
    Value::Object(m)
}

/// `open_bundles_staled_by_adoption(state)` (line 21246): every open plan-stage and
/// implementation-stage bundle, work items in id order, each with the way out.
pub fn open_bundles_staled_by_adoption(state: &Value) -> Result<Vec<Value>, WorkflowError> {
    let items = get(state, "work_items")?;
    let empty = Value::Object(Map::new());
    let items = if py_truthy(items) { items } else { &empty };
    let mut entries = py_items(items)?;
    entries.sort_by(|a, b| a.0.cmp(b.0));
    let mut result = Vec::new();
    for (id, item) in entries {
        if !item.is_object() {
            continue;
        }
        let phase = get(item, "phase")?;
        if in_frozenset(phase, c::_PLAN_STAGE_OPEN_BUNDLE_PHASES)? {
            result.push(open_bundle(
                id,
                "plan",
                phase,
                format!(
                    "withdraw and regenerate it with /milestone-plan {id} (both review stages \
                     are then recorded again)"
                ),
            ));
        } else if in_frozenset(phase, c::_IMPLEMENTATION_STAGE_OPEN_BUNDLE_PHASES)? {
            result.push(open_bundle(
                id,
                "implementation",
                phase,
                format!(
                    "recover it with /recover-implementation-provenance {id} from the phases \
                     that command admits, otherwise regenerate it through the item's own \
                     remediation cycle"
                ),
            ));
        }
    }
    Ok(result)
}
