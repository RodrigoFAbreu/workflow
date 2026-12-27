//! The operation of `target_state`: `target.call`, whose first argument names the function.
//! `rust/parity/components/controller/adapters/repo_wrappers.py` is the Python side.

use std::path::Path;

use super::contract::dict;
use super::managed::{outcome, raised};
use super::{text, Args, BadRequest, Op, Outcome};
use crate::target_state::{self, WorkItemView, WorkflowSnapshot};
use crate::value::Value;
use crate::workflow_contract::QueryError;

pub(super) const OPS: &[(&str, Op)] = &[("target.call", call)];

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn optional(value: Option<String>) -> Value {
    value.map_or(Value::None, Value::Str)
}

fn strings(values: Vec<String>) -> Value {
    Value::List(values.into_iter().map(Value::Str).collect())
}

fn view(found: WorkItemView) -> Value {
    dict(vec![
        ("work_item_id", string(found.work_item_id)),
        ("work_item_type", found.work_item_type),
        ("work_item_kind", found.work_item_kind),
        (
            "governing_workflow_version",
            found.governing_workflow_version,
        ),
        ("phase", string(found.phase)),
        ("plan_revision", found.plan_revision),
        ("implementation_revision", found.implementation_revision),
        ("functional_review_round", found.functional_review_round),
        ("base_commit", found.base_commit),
        (
            "reviewed_implementation_head",
            found.reviewed_implementation_head,
        ),
        ("current_checkpoint_id", found.current_checkpoint_id),
        (
            "last_completed_checkpoint_id",
            found.last_completed_checkpoint_id,
        ),
        ("checkpoints", found.checkpoints),
        ("current_bundle_id", found.current_bundle_id),
        ("plan_approval", found.plan_approval),
        ("technical_approval", found.technical_approval),
        (
            "functional_acceptance_status",
            found.functional_acceptance_status,
        ),
        ("plan_review_stages", found.plan_review_stages),
        ("parent_work_item_id", found.parent_work_item_id),
        ("incomplete_children", strings(found.incomplete_children)),
        (
            "registry_complete",
            found.registry_complete.map_or(Value::None, Value::Bool),
        ),
        ("state_revision", found.state_revision),
        (
            "implementation_review_stages",
            found.implementation_review_stages,
        ),
        (
            "technical_review_block_pins",
            Value::List(found.technical_review_block_pins),
        ),
    ])
}

fn snapshot(found: WorkflowSnapshot) -> Value {
    let items = found.work_items.into_iter();
    dict(vec![
        ("schema_version", found.schema_version),
        ("active_work_item_id", optional(found.active_work_item_id)),
        (
            "work_items",
            Value::Dict(items.map(|(id, item)| (id, view(item))).collect()),
        ),
        (
            "default_workflow_version",
            optional(found.default_workflow_version),
        ),
        (
            "supported_versions",
            found.supported_versions.map_or(Value::None, strings),
        ),
        ("raw_path", string(found.raw_path.to_string_lossy())),
    ])
}

fn call(args: &Args) -> Result<Outcome, BadRequest> {
    let name = text(args.required(0, "name")?)?;
    let root = Path::new(text(args.required(1, "root")?)?);
    let read = target_state::read(root).map_err(raised);
    let result = match name {
        "read" => read.map(snapshot),
        "select_work_item" => {
            let asked = match args.optional(2, "work_item_id") {
                None | Some(Value::None) => None,
                Some(value) => Some(text(value)?),
            };
            read.and_then(|found| {
                let item = target_state::select_work_item(&found, asked);
                let item = item.map_err(QueryError::Refused)?;
                Ok(string(item.map_or("NoWorkItemYet", |item| {
                    item.work_item_id.as_str()
                })))
            })
        }
        name => return Err(BadRequest(format!("no function {name}"))),
    };
    Ok(outcome(result))
}
