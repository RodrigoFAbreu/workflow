//! The state of the target before a step, and the phase that a job's work item is at afterwards.

use std::collections::BTreeSet;
use std::path::Path;

use workflow_platform::process::Interrupts;

use super::{current_head, dict, get, git_read, python_error, string, strings, Result};
use crate::decision::{phase_to_wire, unhashable, unhashable_error, Phase};
use crate::gitrepo;
use crate::target_state::{self, WorkItemView, WorkflowSnapshot};
use crate::value::Value;

/// What a job's record keeps of the time before its step. Without a work item its fields are empty
/// and the phase is [`Phase::NoPhase`].
///
/// The record also has seven fields that describe the files of a review. Python fills them only for
/// a release without the protocol, so [`PreState::to_record`] writes them empty.
#[derive(Clone, Debug)]
pub struct PreState {
    pub phase: Phase,
    pub governing_workflow_version: Value,
    pub target_head: Option<String>,
    pub state_revision: Value,
    pub plan_revision: Value,
    pub implementation_revision: Value,
    pub last_completed_checkpoint_id: Value,
    pub checkpoints: Value,
    pub bundle_id: Value,
    /// Sorted.
    pub child_work_item_ids: Vec<String>,
    /// Every work item of the state, sorted.
    pub pre_work_item_keys: Vec<String>,
    /// [`tracked_changes_baseline`]
    pub tracked_changes: Option<Value>,
}

impl PreState {
    /// Reads Git for `HEAD` and the changed files; the rest comes from `snapshot`.
    pub fn capture(
        root: &Path,
        snapshot: &WorkflowSnapshot,
        work_item: Option<&WorkItemView>,
        interrupts: &Interrupts,
    ) -> Result<PreState> {
        let target_head = current_head(root, interrupts)?;
        let tracked_changes = tracked_changes_baseline(root, interrupts)?;
        let sorted_ids = |wanted: &dyn Fn(&WorkItemView) -> bool| {
            let items = snapshot.work_items.iter();
            let mut ids: Vec<String> = items
                .filter(|(_, view)| wanted(view))
                .map(|(id, _)| id.clone())
                .collect();
            ids.sort();
            ids
        };
        let pre_work_item_keys = sorted_ids(&|_| true);
        let Some(item) = work_item else {
            return Ok(PreState {
                phase: Phase::NoPhase,
                governing_workflow_version: Value::None,
                target_head,
                state_revision: Value::None,
                plan_revision: Value::None,
                implementation_revision: Value::None,
                last_completed_checkpoint_id: Value::None,
                checkpoints: Value::Dict(Vec::new()),
                bundle_id: Value::None,
                child_work_item_ids: Vec::new(),
                pre_work_item_keys,
                tracked_changes,
            });
        };
        let parent = string(&item.work_item_id);
        Ok(PreState {
            phase: Phase::named(item.phase.clone()),
            governing_workflow_version: item.governing_workflow_version.clone(),
            target_head,
            state_revision: item.state_revision.clone(),
            plan_revision: item.plan_revision.clone(),
            implementation_revision: item.implementation_revision.clone(),
            last_completed_checkpoint_id: item.last_completed_checkpoint_id.clone(),
            checkpoints: item.checkpoints.clone(),
            bundle_id: item.current_bundle_id.clone(),
            child_work_item_ids: sorted_ids(&|view| view.parent_work_item_id == parent),
            pre_work_item_keys,
            tracked_changes,
        })
    }

    /// The dict that a job's record holds, in Python's order (`_durable_pre_state`).
    pub fn to_record(&self) -> Value {
        let ids = |ids: &[String]| strings(ids.iter().map(String::as_str));
        dict(vec![
            ("phase", string(phase_to_wire(&self.phase))),
            (
                "governing_workflow_version",
                self.governing_workflow_version.clone(),
            ),
            (
                "target_head",
                self.target_head.as_ref().map_or(Value::None, string),
            ),
            ("state_revision", self.state_revision.clone()),
            ("plan_revision", self.plan_revision.clone()),
            (
                "implementation_revision",
                self.implementation_revision.clone(),
            ),
            (
                "last_completed_checkpoint_id",
                self.last_completed_checkpoint_id.clone(),
            ),
            ("checkpoints", self.checkpoints.clone()),
            ("bundle_id", self.bundle_id.clone()),
            ("bundle_manifest_readable", Value::Bool(false)),
            ("bundle_manifest_bundle_id", Value::None),
            ("bundle_manifest_generation_head", Value::None),
            ("bundle_generated_digest", Value::None),
            ("rejected_marker_present", Value::Bool(false)),
            ("child_work_item_ids", ids(&self.child_work_item_ids)),
            ("functional_review_consumed_blob", Value::None),
            ("functional_checklist_evidence", Value::None),
            ("pre_work_item_keys", ids(&self.pre_work_item_keys)),
            (
                "tracked_changes",
                self.tracked_changes.clone().unwrap_or(Value::None),
            ),
        ])
    }
}

/// The content of every changed tracked file ([`gitrepo::tracked_change_digests`]), or `None` when
/// Git cannot answer. A record without it is never equal to a later state.
pub fn tracked_changes_baseline(root: &Path, interrupts: &Interrupts) -> Result<Option<Value>> {
    let read = git_read(interrupts, || gitrepo::tracked_change_digests(root, None))?;
    Ok(read.ok())
}

/// The phase that the work item is at now. Without an id it is the phase of the one work item that
/// `pre_state`, as the record holds it, does not list; [`Phase::NoPhase`] when there is not exactly
/// one.
pub fn observe_post_phase(
    root: &Path,
    work_item_id: Option<&str>,
    pre_state: &Value,
) -> Result<Phase> {
    let snapshot = target_state::read(root)?;
    let view = if work_item_id.is_some() {
        target_state::select_work_item(&snapshot, work_item_id)?
    } else {
        let known = texts_of(get(pre_state, "pre_work_item_keys")?)?;
        let mut new = snapshot
            .work_items
            .iter()
            .filter(|(id, _)| !known.contains(id));
        match (new.next(), new.next()) {
            (Some((_, view)), None) => Some(view),
            _ => None,
        }
    };
    Ok(view.map_or(Phase::NoPhase, |view| Phase::named(view.phase.clone())))
}

/// The texts in `frozenset(value or ())`. The other elements equal no work item's id.
fn texts_of(value: &Value) -> Result<BTreeSet<String>> {
    match value {
        value if !value.truthy() => Ok(BTreeSet::new()),
        Value::Str(text) => Ok(text.chars().map(String::from).collect()),
        Value::Dict(items) => Ok(items.iter().map(|(key, _)| key.clone()).collect()),
        Value::List(items) => {
            let mut texts = BTreeSet::new();
            for item in items {
                match item {
                    Value::Str(text) => {
                        texts.insert(text.clone());
                    }
                    other => {
                        if let Some(kind) = unhashable(other) {
                            return Err(unhashable_error(kind, kind).into());
                        }
                    }
                }
            }
            Ok(texts)
        }
        other => {
            let message = format!("'{}' object is not iterable", other.type_name());
            Err(python_error("TypeError", message))
        }
    }
}
