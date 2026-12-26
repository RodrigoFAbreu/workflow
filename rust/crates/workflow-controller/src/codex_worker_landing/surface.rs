//! What the commits of an implementer may change: no path of the execution surface, no link, no mode, and
//! of the state file only the named fields of its own work item.

use std::collections::BTreeMap;
use std::path::Path;

use workflow_core::pyfmt::decode_utf8_strict;

use super::{first_of, refused, Cause, Result, Steps};
use crate::gitrepo::{self, RawChange};
use crate::value::{self, Value};

/// The largest state file that is read at either end of a range.
pub const MAX_STATE_BYTES: usize = 4 * 1024 * 1024;

/// Where the Workflow keeps its state in a managed repository.
pub const STATE_PATH: &str = "docs/ai-workflow/WORKFLOW_STATE.json";

/// The folders whose content the Controller or its next worker runs or loads.
pub const SURFACE_DIRECTORIES: [&str; 4] = ["scripts", ".workflow-manager", ".claude", ".codex"];

/// The files that the next worker loads as its configuration.
pub const SURFACE_FILES: [&str; 1] = [".mcp.json"];

/// The fields of a work item that a landed commit may change.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StateProfile {
    pub name: &'static str,
    pub fields: &'static [&'static str],
}

/// What the start and the end of a checkpoint write.
pub const CHECKPOINT: StateProfile = StateProfile {
    name: "checkpoint",
    fields: &[
        "checkpoints",
        "current_checkpoint_id",
        "last_completed_checkpoint_id",
        "last_transition",
        "phase",
        "state_revision",
    ],
};

/// What the self-review after the last checkpoint writes.
pub const SELF_REVIEW: StateProfile = StateProfile {
    name: "self-review",
    fields: &[
        "implementation_revision",
        "last_transition",
        "phase",
        "reviewed_implementation_head",
        "state_revision",
    ],
};

/// What the content of an implementer's range is judged by. The other roles have none.
#[derive(Clone, Copy, Debug)]
pub struct Surface<'a> {
    /// The work item whose entry in the state file may change.
    pub work_item_id: &'a str,
    pub profile: StateProfile,
}

fn is_on_surface(path: &str) -> bool {
    let is_below = |folder: &str| {
        let rest = path.strip_prefix(folder);
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    SURFACE_FILES.contains(&path) || SURFACE_DIRECTORIES.into_iter().any(is_below)
}

/// Refuses the net change of `base..tip` when it touches what an implementer may not change. A new
/// executable file outside the surface passes.
pub(super) fn check_surface(
    steps: &Steps,
    repo: &Path,
    base: &str,
    tip: &str,
    surface: &Surface,
) -> Result<()> {
    let changes = steps.run(|runner| gitrepo::diff_raw(repo, base, tip, Some(runner)));
    let changes = changes.map_err(|stop| {
        stop.or_refused(|error| {
            let message = format!("the range's changes cannot be read: {error}");
            refused(Cause::SurfaceTouched, message)
        })
    })?;
    let is_touched = |(old_mode, new_mode, _, path): &&RawChange| {
        let modes = [old_mode.as_str(), new_mode.as_str()];
        let mode_changed = old_mode != new_mode && !modes.contains(&"000000");
        is_on_surface(path) || new_mode == "120000" || mode_changed
    };
    let touched = changes.iter().filter(is_touched);
    let touched: Vec<String> = touched
        .map(|(_, _, status, path)| format!("{status} {path}"))
        .collect();
    if !touched.is_empty() {
        let message = format!(
            "the range changes {} path(s) outside what a checkpoint may land: {}",
            touched.len(),
            first_of(&touched)
        );
        return Err(refused(Cause::SurfaceTouched, message));
    }
    if changes.iter().any(|(_, _, _, path)| path == STATE_PATH) {
        check_state(steps, repo, base, tip, surface)?;
    }
    Ok(())
}

type Items = [(String, Value)];

/// The items of a table; none for anything else.
fn items(value: Option<&Value>) -> &Items {
    match value {
        Some(Value::Dict(items)) => items,
        _ => &[],
    }
}

/// The state file of `rev`, which has a table of work items.
fn read_state(steps: &Steps, repo: &Path, rev: &str, label: &str) -> Result<Value> {
    let refused = |what: String| {
        let message = format!("the state file at the {label} {what}");
        refused(Cause::StateTouched, message)
    };
    let data = steps.run(|runner| gitrepo::show(repo, rev, STATE_PATH, Some(runner)));
    let unreadable = |error: &str| refused(format!("cannot be read: {error}"));
    let Some(data) = data.map_err(|stop| stop.or_refused(unreadable))? else {
        let message = format!("the state file is absent at the {label}");
        return Err(super::refused(Cause::StateTouched, message));
    };
    if data.len() > MAX_STATE_BYTES {
        return Err(refused(format!("is larger than {MAX_STATE_BYTES} bytes")));
    }
    let not_json = |error: String| refused(format!("is not valid JSON: {error}"));
    let text = decode_utf8_strict(&data).map_err(|error| not_json(error.to_string()))?;
    let state = value::loads(&text).map_err(|error| not_json(error.to_string()))?;
    match state.get("work_items") {
        Some(Value::Dict(_)) => Ok(state),
        _ => Err(refused("has no work_items table".to_owned())),
    }
}

/// The keys, sorted, that only one side has or whose values differ. Equal is what Python calls equal: `1`,
/// `1.0` and `true` are.
fn differing<'a>(before: &'a Items, after: &'a Items) -> impl Iterator<Item = &'a str> {
    let mut values: BTreeMap<&str, [Option<&Value>; 2]> = BTreeMap::new();
    for (side, items) in [before, after].into_iter().enumerate() {
        for (key, value) in items {
            values.entry(key).or_default()[side] = Some(value);
        }
    }
    let differing = values.into_iter().filter(|(_, [a, b])| a != b);
    differing.map(|(key, _)| key)
}

/// Refuses two versions of the state file that differ in anything but the fields of the profile in the
/// entry of this work item.
fn check_state(steps: &Steps, repo: &Path, base: &str, tip: &str, surface: &Surface) -> Result<()> {
    let before = read_state(steps, repo, base, "base")?;
    let after = read_state(steps, repo, tip, "tip")?;
    let own = surface.work_item_id;
    let keys = differing(items(Some(&before)), items(Some(&after)));
    let keys = keys.filter(|key| *key != "work_items");
    let mut changed: Vec<String> = keys.map(str::to_owned).collect();
    let (before, after) = (before.get("work_items"), after.get("work_items"));
    let entry = |table: Option<&'_ Value>| table.and_then(|table| table.get(own)).cloned();
    let entries = (entry(before), entry(after));
    if entries.0.is_none() || entries.1.is_none() {
        changed.push(format!("work_items.{own}"));
    }
    let others = differing(items(before), items(after)).filter(|key| *key != own);
    changed.extend(others.map(|key| format!("work_items.{key}")));
    match &entries {
        (Some(before @ Value::Dict(_)), Some(after @ Value::Dict(_))) => {
            let fields = differing(items(Some(before)), items(Some(after)));
            let fields = fields.filter(|field| !surface.profile.fields.contains(field));
            changed.extend(fields.map(|field| format!("work_items.{own}.{field}")));
        }
        (Some(_), Some(_)) => changed.push(format!("work_items.{own}")),
        _ => {}
    }
    if changed.is_empty() {
        return Ok(());
    }
    let message = format!(
        "the range changes the state file outside the fields the {} profile may write: {}",
        surface.profile.name,
        first_of(&changed)
    );
    Err(refused(Cause::StateTouched, message))
}
