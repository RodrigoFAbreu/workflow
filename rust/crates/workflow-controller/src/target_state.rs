//! Port of `controller/target_state.py`: the reader of a target's `WORKFLOW_STATE.json`,
//! `WORKFLOW_CONFIG.json` and checkpoint registries. It writes nothing.
//!
//! The phase vocabulary is `decision`'s.

use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{path_text, py_is_file, py_join, py_normalize, py_realpath};
use workflow_core::pyfmt::os::{read_text, ReadFail, ReadTextFail};
use workflow_core::pyfmt::py_repr_str;
use workflow_core::pyjson::LoadsError;

use crate::decision::{KNOWN_PHASES, TERMINAL_PHASES};
use crate::errors::{ControllerError, ErrorKind};
use crate::evidence::STATE_REL_PATH;
use crate::runtime::{evidence, Raised};
use crate::value::{loads, Value};

const CONFIG_REL_PATH: &str = "docs/ai-workflow/WORKFLOW_CONFIG.json";

type Result<T, E = Raised> = std::result::Result<T, E>;

/// One work item, as the state holds it. A field that the state leaves out is `None`; only `phase`
/// is checked.
#[derive(Clone, Debug)]
pub struct WorkItemView {
    pub work_item_id: String,
    pub work_item_type: Value,
    pub work_item_kind: Value,
    pub governing_workflow_version: Value,
    pub phase: String,
    pub plan_revision: Value,
    pub implementation_revision: Value,
    pub functional_review_round: Value,
    pub base_commit: Value,
    pub reviewed_implementation_head: Value,
    pub current_checkpoint_id: Value,
    pub last_completed_checkpoint_id: Value,
    /// An empty dict where the state holds nothing that is true.
    pub checkpoints: Value,
    pub current_bundle_id: Value,
    pub plan_approval: Value,
    pub technical_approval: Value,
    pub functional_acceptance_status: Value,
    pub plan_review_stages: Value,
    pub parent_work_item_id: Value,
    /// The items that name this one as their parent and are not in a terminal phase.
    pub incomplete_children: Vec<String>,
    /// `None` when the item declares no registry.
    pub registry_complete: Option<bool>,
    pub state_revision: Value,
    pub implementation_review_stages: Value,
    pub technical_review_block_pins: Vec<Value>,
}

#[derive(Clone, Debug)]
pub struct WorkflowSnapshot {
    /// Equal to 1: `1`, `1.0` or `True`.
    pub schema_version: Value,
    pub active_work_item_id: Option<String>,
    /// In the state's order.
    pub work_items: Vec<(String, WorkItemView)>,
    pub default_workflow_version: Option<String>,
    pub supported_versions: Option<Vec<String>>,
    pub raw_path: PathBuf,
}

impl WorkflowSnapshot {
    pub fn work_item(&self, work_item_id: &str) -> Option<&WorkItemView> {
        let found = self.work_items.iter().find(|(id, _)| id == work_item_id);
        found.map(|(_, view)| view)
    }

    fn ids(&self) -> impl Iterator<Item = &str> {
        self.work_items.iter().map(|(id, _)| id.as_str())
    }
}

fn text(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn sorted<'a>(items: impl IntoIterator<Item = &'a str>) -> Value {
    let mut items: Vec<&str> = items.into_iter().collect();
    items.sort_unstable();
    Value::List(items.into_iter().map(text).collect())
}

fn refusal(kind: ErrorKind, message: String, items: Vec<(&str, Value)>) -> Raised {
    Raised::Refusal(ControllerError::new(kind, message).with_evidence(evidence(items)))
}

fn repr(value: &Value) -> Result<String> {
    value.py_repr().map_err(Raised::Exception)
}

fn decode_error(e: impl ToString) -> Raised {
    let message = e.to_string();
    Raised::Exception(WorkflowError::builtin("UnicodeDecodeError", message))
}

fn loads_error(e: &LoadsError) -> Raised {
    Raised::Exception(WorkflowError::from_loads_error(e))
}

/// The configuration, when it is a JSON object. It is context only, so a file that cannot be read
/// or is no JSON gives `None`; text that is not UTF-8 is an error, as in Python.
fn read_config(root: &Path) -> Result<Option<Value>> {
    let raw = match read_text(&py_join(root, Path::new(CONFIG_REL_PATH))) {
        Ok(raw) => raw,
        Err(ReadTextFail::Os(_)) => return Ok(None),
        Err(ReadTextFail::Decode(e)) => return Err(decode_error(e)),
    };
    match loads(&raw) {
        Ok(data) => Ok(matches!(data, Value::Dict(_)).then_some(data)),
        Err(LoadsError::Decode(_)) => Ok(None),
        Err(e) => Err(loads_error(&e)),
    }
}

fn default_workflow_version(root: &Path) -> Result<Option<String>> {
    let config = read_config(root)?;
    Ok(
        match config
            .as_ref()
            .and_then(|c| c.get("default_workflow_version"))
        {
            Some(Value::Str(version)) => Some(version.clone()),
            _ => None,
        },
    )
}

fn supported_versions(root: &Path) -> Result<Option<Vec<String>>> {
    let config = read_config(root)?;
    let Some(Value::List(versions)) = config.as_ref().and_then(|c| c.get("supported_versions"))
    else {
        return Ok(None);
    };
    let texts = versions.iter().map(|version| match version {
        Value::Str(version) => Some(version.clone()),
        _ => None,
    });
    Ok(texts.collect())
}

/// Whether every checkpoint of the item's registry is `COMPLETE` in the item's own entry; `None`
/// when it declares no registry. A registry that cannot be trusted is refused.
pub fn resolve_registry_complete(
    root: &Path,
    work_item_id: &str,
    entry: &Value,
) -> Result<Option<bool>> {
    let registry_path = match entry.get("registry_path") {
        None | Some(Value::None) => return Ok(None),
        Some(value) => value,
    };
    let item = py_repr_str(work_item_id);
    let refused = |message: String, more: Vec<(&str, Value)>| {
        let mut items = vec![("work_item_id", text(work_item_id))];
        items.push(("registry_path", registry_path.clone()));
        items.extend(more);
        refusal(ErrorKind::MalformedTargetRegistryError, message, items)
    };
    let shown = repr(registry_path)?;
    let Value::Str(relative) = registry_path else {
        let message = format!("{item} declares a non-string or empty registry_path {shown}");
        return Err(refused(message, Vec::new()));
    };
    if relative.is_empty() {
        let message = format!("{item} declares a non-string or empty registry_path {shown}");
        return Err(refused(message, Vec::new()));
    }
    let root_resolved = py_realpath(root).map_err(Raised::Exception)?;
    let resolved = py_realpath(&py_join(root, Path::new(relative)))
        .ok()
        .filter(|resolved| !relative.contains('\0') && resolved.starts_with(&root_resolved));
    let Some(resolved) = resolved else {
        let message = format!(
            "{item}'s registry_path {shown} does not resolve to a path inside the repository at {}",
            path_text(&root_resolved)
        );
        return Err(refused(message, Vec::new()));
    };
    if !py_is_file(&resolved) {
        let message = format!(
            "{item}'s declared registry_path {shown} does not exist or is not a regular file"
        );
        return Err(refused(message, Vec::new()));
    }
    let of_registry = |problem: &str| format!("{item}'s registry at {shown} {problem}");
    let unreadable = |problem: String| {
        let message = of_registry(&format!("could not be read or parsed as JSON: {problem}"));
        refused(message, vec![("error", text(problem))])
    };
    let raw = read_text(&resolved).map_err(|fail| match fail {
        ReadTextFail::Os(fail) => unreadable(fail.text(&resolved)),
        ReadTextFail::Decode(e) => unreadable(e.to_string()),
    })?;
    let registry = match loads(&raw) {
        Ok(registry) => registry,
        Err(LoadsError::Decode(problem)) => return Err(unreadable(problem)),
        Err(e) => return Err(loads_error(&e)),
    };
    if !matches!(registry, Value::Dict(_)) {
        let message = of_registry("does not contain a JSON object");
        return Err(refused(message, Vec::new()));
    }
    let declared = registry.get("work_item_id").unwrap_or(&Value::None);
    if !matches!(declared, Value::Str(id) if id == work_item_id) {
        let message = of_registry(&format!(
            "declares work_item_id {}, which disagrees with {item}",
            repr(declared)?
        ));
        let more = vec![("declared_work_item_id", declared.clone())];
        return Err(refused(message, more));
    }
    let checkpoints = match registry.get("checkpoints") {
        Some(Value::List(checkpoints)) if !checkpoints.is_empty() => checkpoints,
        _ => {
            let message = of_registry("does not declare a non-empty checkpoints array");
            return Err(refused(message, Vec::new()));
        }
    };
    let mut checkpoint_ids = Vec::new();
    for checkpoint in checkpoints {
        match checkpoint.get("id") {
            Some(Value::Str(id)) if !id.is_empty() => checkpoint_ids.push(id),
            _ => {
                let message = of_registry("has a checkpoint entry with no string 'id'");
                return Err(refused(message, Vec::new()));
            }
        }
    }
    let Some(own @ Value::Dict(_)) = entry.get("checkpoints") else {
        let message = format!(
            "{item}'s own checkpoints field is not a JSON object, so registry completion cannot be \
             derived"
        );
        let items = vec![("work_item_id", text(work_item_id))];
        return Err(refusal(
            ErrorKind::MalformedTargetRegistryError,
            message,
            items,
        ));
    };
    // As Python's `all`: nothing after the first that is not complete is looked at.
    for id in checkpoint_ids {
        let status = match own.get(id) {
            None => None,
            Some(checkpoint @ Value::Dict(_)) => checkpoint.get("status"),
            Some(other) => {
                let message = format!("'{}' object has no attribute 'get'", other.type_name());
                let error = WorkflowError::builtin("AttributeError", message);
                return Err(Raised::Exception(error));
            }
        };
        if !matches!(status, Some(Value::Str(status)) if status == "COMPLETE") {
            return Ok(Some(false));
        }
    }
    Ok(Some(true))
}

/// `entry.get(key)`
fn get(entry: &Value, key: &str) -> Value {
    entry.get(key).cloned().unwrap_or(Value::None)
}

fn phase_of(entry: &Value) -> &str {
    match entry.get("phase") {
        Some(Value::Str(phase)) => phase,
        _ => "",
    }
}

/// `entries` are the state's work items, each already checked for its id and phase.
fn view(
    root: &Path,
    state_path: &str,
    work_item_id: &str,
    entry: &Value,
    entries: &[(String, Value)],
) -> Result<WorkItemView> {
    let parent_is_this = |other: &Value| matches!(other.get("parent_work_item_id"), Some(Value::Str(p)) if p == work_item_id);
    let incomplete_children = entries
        .iter()
        .filter(|(_, other)| parent_is_this(other) && !TERMINAL_PHASES.contains(&phase_of(other)))
        .map(|(id, _)| id.clone())
        .collect();
    let registry_complete = resolve_registry_complete(root, work_item_id, entry)?;
    // A value that is not a list of objects is never read as "no pins".
    let technical_review_block_pins = match entry.get("technical_review_block_pins") {
        None | Some(Value::None) => Vec::new(),
        Some(Value::List(pins)) if pins.iter().all(|p| matches!(p, Value::Dict(_))) => pins.clone(),
        Some(pins) => {
            let message = format!(
                "{state_path}'s work_items[{}].technical_review_block_pins is not a list of JSON \
                 objects",
                py_repr_str(work_item_id)
            );
            let items = vec![
                ("state_path", text(state_path)),
                ("work_item_id", text(work_item_id)),
                ("technical_review_block_pins", pins.clone()),
            ];
            let kind = ErrorKind::MalformedWorkflowStateError;
            return Err(refusal(kind, message, items));
        }
    };
    let checkpoints = match get(entry, "checkpoints") {
        Value::None | Value::Bool(false) => Value::Dict(Vec::new()),
        Value::Int(n) if n == "0" => Value::Dict(Vec::new()),
        Value::Float(0.0) => Value::Dict(Vec::new()),
        Value::Str(s) if s.is_empty() => Value::Dict(Vec::new()),
        Value::List(items) if items.is_empty() => Value::Dict(Vec::new()),
        other => other,
    };
    Ok(WorkItemView {
        work_item_id: work_item_id.to_owned(),
        work_item_type: get(entry, "work_item_type"),
        work_item_kind: get(entry, "work_item_kind"),
        governing_workflow_version: get(entry, "governing_workflow_version"),
        phase: phase_of(entry).to_owned(),
        plan_revision: get(entry, "plan_revision"),
        implementation_revision: get(entry, "implementation_revision"),
        functional_review_round: get(entry, "functional_review_round"),
        base_commit: get(entry, "base_commit"),
        reviewed_implementation_head: get(entry, "reviewed_implementation_head"),
        current_checkpoint_id: get(entry, "current_checkpoint_id"),
        last_completed_checkpoint_id: get(entry, "last_completed_checkpoint_id"),
        checkpoints,
        current_bundle_id: get(entry, "current_bundle_id"),
        plan_approval: get(entry, "plan_approval"),
        technical_approval: get(entry, "technical_approval"),
        functional_acceptance_status: get(entry, "functional_acceptance_status"),
        plan_review_stages: get(entry, "plan_review_stages"),
        parent_work_item_id: get(entry, "parent_work_item_id"),
        incomplete_children,
        registry_complete,
        state_revision: get(entry, "state_revision"),
        implementation_review_stages: get(entry, "implementation_review_stages"),
        technical_review_block_pins,
    })
}

/// Read the state of the repository at `root`, refusing at the first fault: a missing file, one
/// that is no state of schema 1, an entry under another id, a phase that is not known, a current
/// item that is not there, then per item its registry and its block pins.
///
/// Which item to drive is [`select_work_item`]'s question.
pub fn read(root: &Path) -> Result<WorkflowSnapshot> {
    let root = &py_normalize(root);
    let path = py_join(root, Path::new(STATE_REL_PATH));
    let shown = path_text(&path);
    if !py_is_file(&path) {
        let shown_root = path_text(root);
        let message = format!("{shown_root} has no {STATE_REL_PATH}");
        let items = vec![("root", text(shown_root)), ("state_path", text(shown))];
        return Err(refusal(
            ErrorKind::MissingWorkflowStateError,
            message,
            items,
        ));
    }
    let malformed = |problem: String, more: Vec<(&str, Value)>| {
        let mut items = vec![("state_path", text(&shown))];
        items.extend(more);
        let message = format!("{shown}{problem}");
        refusal(ErrorKind::MalformedWorkflowStateError, message, items)
    };
    let unreadable = |fail: ReadFail| {
        let problem = fail.text(&path);
        let message = format!(" could not be read: {problem}");
        malformed(message, vec![("error", text(problem))])
    };
    let raw = read_text(&path).map_err(|fail| match fail {
        ReadTextFail::Os(fail) => unreadable(fail),
        ReadTextFail::Decode(e) => decode_error(e),
    })?;
    let data = loads(&raw).map_err(|e| match e {
        LoadsError::Decode(problem) => {
            let message = format!(" is not valid JSON: {problem}");
            malformed(message, vec![("error", text(problem))])
        }
        e => loads_error(&e),
    })?;
    if !matches!(data, Value::Dict(_)) {
        return Err(malformed(
            " does not contain a JSON object".into(),
            Vec::new(),
        ));
    }
    let schema_version = get(&data, "schema_version");
    if schema_version != Value::int(1) {
        let message = format!(
            " declares schema_version={}, expected 1",
            repr(&schema_version)?
        );
        return Err(malformed(message, vec![("schema_version", schema_version)]));
    }
    let entries: &[(String, Value)] = match data.get("work_items") {
        None => &[],
        Some(Value::Dict(entries)) => entries,
        Some(_) => {
            let message = "'s work_items is not a JSON object".to_owned();
            return Err(malformed(message, Vec::new()));
        }
    };
    for (work_item_id, entry) in entries {
        let item = py_repr_str(work_item_id);
        if !matches!(entry, Value::Dict(_)) {
            let message = format!("'s work_items[{item}] is not a JSON object");
            let more = vec![("work_item_id", text(work_item_id))];
            return Err(malformed(message, more));
        }
        let declared = get(entry, "work_item_id");
        if declared != text(work_item_id) {
            let message = format!(
                "'s work_items key {item} disagrees with its own work_item_id field {}",
                repr(&declared)?
            );
            let more = vec![
                ("key", text(work_item_id)),
                ("declared_work_item_id", declared),
            ];
            return Err(malformed(message, more));
        }
        let phase = get(entry, "phase");
        if let Value::List(_) | Value::Dict(_) = phase {
            let kind = phase.type_name();
            let message =
                format!("cannot use '{kind}' as a set element (unhashable type: '{kind}')");
            let error = WorkflowError::builtin("TypeError", message);
            return Err(Raised::Exception(error));
        }
        if !matches!(&phase, Value::Str(p) if KNOWN_PHASES.contains(&p.as_str())) {
            let message = format!(
                "{item} has phase {}, which is not in the Controller's known set of {} Workflow \
                 phases",
                repr(&phase)?,
                KNOWN_PHASES.len()
            );
            let items = vec![
                ("work_item_id", text(work_item_id)),
                ("phase", phase),
                ("known_phases", sorted(KNOWN_PHASES.iter().copied())),
            ];
            return Err(refusal(ErrorKind::UnknownPhaseError, message, items));
        }
    }
    let active = get(&data, "active_work_item_id");
    let active_work_item_id = match &active {
        Value::None => None,
        Value::Str(id) => Some(id.clone()),
        other => {
            let message = format!(
                "'s active_work_item_id {} is not a string or null",
                repr(other)?
            );
            let more = vec![("active_work_item_id", active.clone())];
            return Err(malformed(message, more));
        }
    };
    if let Some(id) = &active_work_item_id {
        if !entries.iter().any(|(known, _)| known == id) {
            let message = format!(
                "'s active_work_item_id {} names a work item absent from work_items",
                py_repr_str(id)
            );
            let known = sorted(entries.iter().map(|(known, _)| known.as_str()));
            let more = vec![
                ("active_work_item_id", text(id)),
                ("known_work_item_ids", known),
            ];
            return Err(malformed(message, more));
        }
    }
    let work_items = entries
        .iter()
        .map(|(id, entry)| Ok((id.clone(), view(root, &shown, id, entry, entries)?)))
        .collect::<Result<_>>()?;
    Ok(WorkflowSnapshot {
        schema_version,
        active_work_item_id,
        work_items,
        default_workflow_version: default_workflow_version(root)?,
        supported_versions: supported_versions(root)?,
        raw_path: path,
    })
}

/// The one work item to drive: the one asked for, else the current one, else the only one that is
/// not in a terminal phase. `None` is Python's `NoWorkItemYet`: nothing was asked for and every
/// item, if any, is in a terminal phase.
pub fn select_work_item<'a>(
    snapshot: &'a WorkflowSnapshot,
    work_item_id: Option<&str>,
) -> std::result::Result<Option<&'a WorkItemView>, ControllerError> {
    let ambiguous = |message: String, requested: Value, candidates: Value| {
        let items = vec![("requested", requested), ("candidates", candidates)];
        ControllerError::new(ErrorKind::AmbiguousWorkItemError, message)
            .with_evidence(evidence(items))
    };
    if let Some(id) = work_item_id {
        return snapshot.work_item(id).map(Some).ok_or_else(|| {
            let message = format!(
                "requested work item {} is not present in the target repository's Workflow state",
                py_repr_str(id)
            );
            ambiguous(message, text(id), sorted(snapshot.ids()))
        });
    }
    if let Some(id) = &snapshot.active_work_item_id {
        return Ok(snapshot.work_item(id));
    }
    let open: Vec<&(String, WorkItemView)> = snapshot
        .work_items
        .iter()
        .filter(|(_, view)| !TERMINAL_PHASES.contains(&view.phase.as_str()))
        .collect();
    match open.as_slice() {
        [] => Ok(None),
        [(_, view)] => Ok(Some(view)),
        several => {
            let message = format!(
                "no active_work_item_id is set and the target repository's Workflow state does not \
                 resolve to exactly one non-terminal work item ({} found)",
                several.len()
            );
            let ids = sorted(several.iter().map(|(id, _)| id.as_str()));
            Err(ambiguous(message, Value::None, ids))
        }
    }
}
