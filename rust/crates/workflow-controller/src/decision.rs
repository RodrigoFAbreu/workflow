//! Port of `controller/decision.py`: which action each Workflow state leads to.
//!
//! The state values are [`Value`]s, as `WORKFLOW_STATE.json` holds them: Python's equality, set
//! membership, truth and `str()` differ between types, and each of them is kept. A value the Python
//! cannot hash raises there, and is [`DecisionError::Raised`] here.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{py_is_dir, py_path_sort_key, read_text, ReadTextFail};
use workflow_core::pyfmt::{
    py_path_join, py_path_str, py_repr_str, py_split_ws, py_strip, splitlines,
};

use crate::errors::{ControllerError, ErrorKind};
use crate::value::Value;

/// Why no decision came out.
#[derive(Clone, Debug)]
pub enum DecisionError {
    /// A named refusal of the Controller.
    Refused(ControllerError),
    /// Any other Python exception, from a value of a type the Python does not handle.
    Raised(WorkflowError),
}

impl From<ControllerError> for DecisionError {
    fn from(error: ControllerError) -> Self {
        DecisionError::Refused(error)
    }
}

impl From<WorkflowError> for DecisionError {
    fn from(error: WorkflowError) -> Self {
        DecisionError::Raised(error)
    }
}

impl fmt::Display for DecisionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecisionError::Refused(error) => error.fmt(f),
            DecisionError::Raised(error) => f.write_str(error.message()),
        }
    }
}

impl std::error::Error for DecisionError {}

fn refused(kind: ErrorKind, message: String, evidence: &[(&str, Value)]) -> DecisionError {
    let evidence = evidence
        .iter()
        .map(|(key, value)| ((*key).to_owned(), value.clone()))
        .collect();
    DecisionError::Refused(ControllerError::new(kind, message).with_evidence(evidence))
}

fn text(s: &str) -> Value {
    Value::Str(s.to_owned())
}

/// `str(value)`, as `{value}` shows it.
fn py_str(value: &Value) -> Result<String, DecisionError> {
    Ok(value.py_str()?)
}

/// The type name of a value Python cannot hash.
fn unhashable(value: &Value) -> Option<&'static str> {
    matches!(value, Value::List(_) | Value::Dict(_)).then(|| value.type_name())
}

fn unhashable_error(container: &str, inner: &str) -> DecisionError {
    DecisionError::Raised(WorkflowError::builtin(
        "TypeError",
        format!("cannot use '{container}' as a set element (unhashable type: '{inner}')"),
    ))
}

/// `value in a_set_of_strings`.
fn in_set(value: &Value, set: &[&str]) -> Result<bool, DecisionError> {
    if let Some(name) = unhashable(value) {
        return Err(unhashable_error(name, name));
    }
    Ok(matches!(value, Value::Str(s) if set.contains(&s.as_str())))
}

/// A phase, or `NO_PHASE`: there is no phase.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Phase {
    /// `NO_PHASE`
    NoPhase,
    /// A phase by its name.
    Named(Cow<'static, str>),
}

impl Phase {
    /// A phase of the given name.
    pub fn named(name: impl Into<String>) -> Self {
        Phase::Named(Cow::Owned(name.into()))
    }
}

/// As `str()` shows it: `NO_PHASE` for [`Phase::NoPhase`].
impl fmt::Display for Phase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Phase::NoPhase => f.write_str("NO_PHASE"),
            Phase::Named(name) => f.write_str(name),
        }
    }
}

/// The one durable form of `NO_PHASE`.
pub const NO_PHASE_WIRE: &str = "__NO_PHASE__";

/// Every phase a Workflow release persists.
pub const KNOWN_PHASES: &[&str] = &[
    "PLANNING",
    "SELF_REVIEWING_PLAN",
    "AWAITING_EXTERNAL_PLAN_REVIEW",
    "REVISING_PLAN",
    "IMPLEMENTING",
    "SELF_REVIEWING_IMPLEMENTATION",
    "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW",
    "APPLYING_REVIEW_FEEDBACK",
    "AWAITING_FUNCTIONAL_REVIEW",
    "FIXING_FUNCTIONAL_FINDINGS",
    "AWAITING_USER_ACCEPTANCE",
    "MILESTONE_COMPLETE",
    "AWAITING_LOCAL_PLAN_REVIEW",
    "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW",
    "AWAITING_PLAN_APPROVAL",
    "AWAITING_TECHNICAL_APPROVAL",
    "LEGACY_READY",
    "AMENDING_PLAN",
    "AWAITING_LOCAL_IMPLEMENTATION_REVIEW",
    "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW",
];

/// The phases that end a work item.
pub const TERMINAL_PHASES: &[&str] = &["MILESTONE_COMPLETE"];

/// `NO_PHASE_WIRE` for `NO_PHASE`, every other phase by its name.
pub fn phase_to_wire(phase: &Phase) -> &str {
    match phase {
        Phase::NoPhase => NO_PHASE_WIRE,
        Phase::Named(name) => name,
    }
}

/// The phase of a durable form; anything else is refused.
pub fn phase_from_wire(wire: &Value) -> Result<Phase, DecisionError> {
    if *wire == text(NO_PHASE_WIRE) {
        return Ok(Phase::NoPhase);
    }
    if let (true, Value::Str(name)) = (in_set(wire, KNOWN_PHASES)?, wire) {
        return Ok(Phase::named(name.clone()));
    }
    Err(refused(
        ErrorKind::UnknownPhaseError,
        format!(
            "{} is neither NO_PHASE_WIRE nor a member of the known-phase set",
            wire.py_repr()?
        ),
        &[("wire", wire.clone())],
    ))
}

/// Known phases that no writer of the Workflow persists, so nothing acts on them.
pub const VOCABULARY_PHASES: &[&str] = &[
    "SELF_REVIEWING_PLAN",
    "AWAITING_TECHNICAL_APPROVAL",
    "FIXING_FUNCTIONAL_FINDINGS",
    "AWAITING_USER_ACCEPTANCE",
];

const fn triple(
    phase: &'static str,
    version: &'static str,
    token: &'static str,
) -> (Phase, Option<&'static str>, &'static str) {
    (Phase::Named(Cow::Borrowed(phase)), Some(version), token)
}

/// Every `(phase, governing_workflow_version, command token)` a selected action may be launched at.
pub const AUTOMATIC_TRIPLES: &[(Phase, Option<&str>, &str)] = &[
    // The plan stage (rows 1-7).
    triple("PLANNING", "1", "/milestone-plan"),
    triple("PLANNING", "2.1", "/milestone-plan"),
    triple("PLANNING", "2.2", "/milestone-plan"),
    triple("AWAITING_LOCAL_PLAN_REVIEW", "2.1", "/review-plan"),
    triple("AWAITING_LOCAL_PLAN_REVIEW", "2.2", "/review-plan"),
    triple(
        "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW",
        "2.1",
        "/record-manual-plan-review",
    ),
    triple(
        "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW",
        "2.2",
        "/record-manual-plan-review",
    ),
    triple("AWAITING_EXTERNAL_PLAN_REVIEW", "1", "/apply-plan-review"),
    triple("REVISING_PLAN", "2.1", "/apply-plan-review"),
    triple("REVISING_PLAN", "2.2", "/apply-plan-review"),
    (Phase::NoPhase, None, "/milestone-plan"),
    // The implementation stage (rows 12-18).
    triple("IMPLEMENTING", "2.1", "/milestone-implement"),
    triple("IMPLEMENTING", "2.2", "/milestone-implement"),
    triple(
        "SELF_REVIEWING_IMPLEMENTATION",
        "2.1",
        "/milestone-implement",
    ),
    triple(
        "SELF_REVIEWING_IMPLEMENTATION",
        "2.2",
        "/milestone-implement",
    ),
    triple(
        "AWAITING_LOCAL_IMPLEMENTATION_REVIEW",
        "2.2",
        "/review-implementation",
    ),
    triple(
        "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW",
        "2.2",
        "/record-manual-implementation-review",
    ),
    triple(
        "APPLYING_REVIEW_FEEDBACK",
        "2.2",
        "/apply-implementation-review",
    ),
];

/// The command of an action without its arguments: `/milestone-plan` of `/milestone-plan wi-1`.
/// Python's `split()[0]` raises an `IndexError` for a blank command.
pub fn command_token(command: &str) -> Result<&str, WorkflowError> {
    let tokens = py_split_ws(command);
    let first = tokens.first().copied();
    first.ok_or_else(|| WorkflowError::builtin("IndexError", "list index out of range"))
}

fn triple_text(phase: &Phase, version: &Value, token: &str) -> Result<String, DecisionError> {
    let version_text = match version {
        Value::None => "None".to_owned(),
        other => format!("\"{}\"", py_str(other)?),
    };
    Ok(format!(
        "({}, {version_text}, {token})",
        phase_to_wire(phase)
    ))
}

/// The reason of every action the dispatch rule declines.
pub fn uniform_decline_reason(
    phase: &Phase,
    version: &Value,
    command: &str,
) -> Result<String, DecisionError> {
    let triple = triple_text(phase, version, command_token(command)?)?;
    Ok(format!(
        "{} selects {command}, which is model-invocable, but no verifiable ExpectedOutcome is \
         declared for {triple}, so this Controller reports it instead of launching it",
        phase_to_wire(phase)
    ))
}

/// Whether a selected action may be launched, and if not, why.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActionClassification {
    /// The action may be launched.
    pub automatic: bool,
    /// Why it is declined.
    pub decline_reason: Option<String>,
}

/// The dispatch rule: automatic if and only if [`AUTOMATIC_TRIPLES`] holds the triple.
pub fn classify_selected_action(
    phase: &Phase,
    version: &Value,
    command: &str,
) -> Result<ActionClassification, DecisionError> {
    let token = command_token(command)?;
    // The Python hashes the whole tuple.
    if let Some(name) = unhashable(version) {
        return Err(unhashable_error("tuple", name));
    }
    let listed = AUTOMATIC_TRIPLES.iter().any(|(p, v, t)| {
        p == phase
            && *t == token
            && match v {
                None => matches!(version, Value::None),
                Some(v) => matches!(version, Value::Str(s) if s == v),
            }
    });
    if listed {
        return Ok(ActionClassification {
            automatic: true,
            decline_reason: None,
        });
    }
    Ok(ActionClassification {
        automatic: false,
        decline_reason: Some(uniform_decline_reason(phase, version, command)?),
    })
}

/// Where a repository keeps the Workflow's command files.
pub const COMMANDS_REL_DIR: &str = ".claude/commands";

const FRONT_MATTER_DELIMITER: &str = "---";
const DISABLE_MODEL_INVOCATION_LINE: &str = "disable-model-invocation: true";

/// Whether the text matches `workflow_state\.validate_[A-Za-z_]+confirmation` somewhere.
pub fn carries_user_confirmation_guard(content: &str) -> bool {
    const PREFIX: &str = "workflow_state.validate_";
    const SUFFIX: &str = "confirmation";
    content.match_indices(PREFIX).any(|(at, _)| {
        let rest = &content[at + PREFIX.len()..];
        let end = rest
            .find(|c: char| !(c.is_ascii_alphabetic() || c == '_'))
            .unwrap_or(rest.len());
        // `+` takes at least one character before the suffix.
        rest[..end]
            .get(1..)
            .is_some_and(|tail| tail.contains(SUFFIX))
    })
}

/// The lines between a file's first two `---` lines, if the file opens with one.
fn front_matter_block(content: &str) -> Option<String> {
    let lines = splitlines(content, false);
    if py_strip(lines.first()?) != FRONT_MATTER_DELIMITER {
        return None;
    }
    for (index, line) in lines.iter().enumerate().skip(1) {
        if py_strip(line) == FRONT_MATTER_DELIMITER {
            return Some(lines[1..index].join("\n"));
        }
    }
    None
}

/// Whether the front matter, never the body, declares `disable-model-invocation: true`.
pub fn carries_disable_model_invocation_flag(content: &str) -> bool {
    front_matter_block(content).is_some_and(|block| {
        splitlines(&block, false)
            .iter()
            .any(|line| py_strip(line) == DISABLE_MODEL_INVOCATION_LINE)
    })
}

/// The command files a selected action may be launched for.
pub const SELECTED_COMMANDS: &[&str] = &[
    "milestone-plan",
    "review-plan",
    "record-manual-plan-review",
    "apply-plan-review",
    "milestone-implement",
    "review-implementation",
    "apply-implementation-review",
    "record-manual-implementation-review",
];

/// The model-invocable command files that are never launched, each with the reason.
pub const DELIBERATELY_NOT_SELECTED_COMMANDS: &[(&str, &str)] = &[
    (
        "review-functional",
        "an advisory, report-only review that writes no Workflow state, so no ExpectedOutcome \
         row declares it and the dispatch rule never launches it",
    ),
    (
        "apply-functional-review",
        "AWAITING_FUNCTIONAL_REVIEW selects it when findings are unconsumed, but no \
         ExpectedOutcome row declares it, so the dispatch rule declines it",
    ),
    (
        "prepare-functional-review",
        "named only as a functional-review gate's safe_resume_command; no ExpectedOutcome row \
         declares it, so the dispatch rule never launches it",
    ),
    (
        "bootstrap-workflow-v2",
        "outside the milestone lifecycle entirely; no ExpectedOutcome row declares it",
    ),
    (
        "prepare-review",
        "outside the milestone lifecycle entirely; no ExpectedOutcome row declares it",
    ),
];

/// The category of a command file the Controller selects.
pub const CATEGORY_SELECTED: &str = "selected";
/// The category of a command file the Controller leaves alone.
pub const CATEGORY_DELIBERATELY_NOT_SELECTED: &str = "deliberately_not_selected";
/// The category of a command file only a person may run.
pub const CATEGORY_USER_ONLY: &str = "user_only";

/// The `*.md` entries directly under the directory, as `(name, path)` in `sorted()` order.
fn iter_command_files(
    commands_dir: &Path,
) -> Result<Vec<(std::ffi::OsString, String)>, DecisionError> {
    let dir = py_path_str(&commands_dir.to_string_lossy());
    if !py_is_dir(commands_dir) {
        return Err(refused(
            ErrorKind::MissingCommandsDirectoryError,
            format!("commands directory not found: {dir}"),
            &[("commands_dir", text(&dir))],
        ));
    }
    Ok(command_file_names(commands_dir)
        .into_iter()
        .map(|name| {
            let path = py_path_join(&dir, &name.to_string_lossy());
            (name, path)
        })
        .collect())
}

/// The names of the `*.md` entries directly under the directory, in `sorted()` order; none for a
/// directory that cannot be listed.
pub(crate) fn command_file_names(commands_dir: &Path) -> Vec<std::ffi::OsString> {
    // The path itself, not its text, which is lossy for a name that is not UTF-8.
    let listing = match commands_dir.as_os_str().is_empty() {
        true => Path::new("."),
        false => commands_dir,
    };
    let listed: std::io::Result<Vec<_>> = std::fs::read_dir(listing)
        .and_then(|entries| entries.map(|e| e.map(|e| e.file_name())).collect());
    let mut names = listed.unwrap_or_default();
    names.retain(|name| name.as_bytes().ends_with(b".md"));
    names.sort_by_key(|name| py_path_sort_key(Path::new(name)));
    names
}

/// `PurePath.stem` of a name that ends in `.md`.
pub(crate) fn stem(name: &str) -> &str {
    match name.strip_suffix(".md") {
        Some(stem) if !stem.trim_start_matches('.').is_empty() => stem,
        _ => name,
    }
}

/// Puts every command file into one category, in path order; a file that fits none is refused.
pub fn classify_command_files(
    commands_dir: &Path,
) -> Result<Vec<(String, &'static str)>, DecisionError> {
    let mut result: Vec<(String, &'static str)> = Vec::new();
    for (name, path) in iter_command_files(commands_dir)? {
        let shown = name.to_string_lossy();
        let stem = stem(&shown);
        let content = read_text(&commands_dir.join(&name)).map_err(|fail| match fail {
            ReadTextFail::Os(error) => {
                let error = error.text(Path::new(&path));
                refused(
                    ErrorKind::NoSupportedActionError,
                    format!("{path} could not be read to classify it: {error}"),
                    &[("command_file", text(&path)), ("error", text(&error))],
                )
            }
            ReadTextFail::Decode(error) => DecisionError::Raised(WorkflowError::builtin(
                "UnicodeDecodeError",
                error.to_string(),
            )),
        })?;
        let category = if carries_user_confirmation_guard(&content)
            || carries_disable_model_invocation_flag(&content)
        {
            CATEGORY_USER_ONLY
        } else if SELECTED_COMMANDS.contains(&stem) {
            CATEGORY_SELECTED
        } else if DELIBERATELY_NOT_SELECTED_COMMANDS
            .iter()
            .any(|(known, _)| *known == stem)
        {
            CATEGORY_DELIBERATELY_NOT_SELECTED
        } else {
            return Err(refused(
                ErrorKind::NoSupportedActionError,
                format!(
                    "{path} is a command file this Controller generation does not recognise as \
                     selected, deliberately-not-selected or user-only -- a future Workflow release \
                     adding a command must be a Controller release too"
                ),
                &[("command_file", text(&path)), ("stem", text(stem))],
            ));
        };
        match result.iter_mut().find(|(known, _)| known == stem) {
            Some(entry) => entry.1 = category,
            None => result.push((stem.to_owned(), category)),
        }
    }
    Ok(result)
}

/// The user-only denylist of the installed command files.
pub fn derive_user_only_commands(commands_dir: &Path) -> Result<BTreeSet<String>, DecisionError> {
    Ok(classify_command_files(commands_dir)?
        .into_iter()
        .filter(|(_, category)| *category == CATEGORY_USER_ONLY)
        .map(|(stem, _)| stem)
        .collect())
}

/// The one Workflow command a decision names.
#[derive(Clone, Debug, PartialEq)]
pub struct Action {
    /// The invocation text.
    pub command: String,
    /// Text the worker's task gets after the command.
    pub task_addendum: Option<String>,
}

/// What a person needs to know to unblock a gated phase.
#[derive(Clone, Debug, PartialEq)]
pub struct HumanGate {
    /// The repository root.
    pub repository: String,
    /// The work item's id, as the state holds it.
    pub work_item_id: Value,
    /// The gated phase.
    pub phase: String,
    /// The human action, in plain language.
    pub what_is_required: String,
    /// The file the action is about, where it is known.
    pub artifact_path: Option<String>,
    /// The exact next command.
    pub safe_resume_command: String,
}

/// `shlex.quote(value)`.
fn shlex_quote(value: &Value) -> Result<String, DecisionError> {
    if !value.truthy() {
        return Ok("''".to_owned());
    }
    match value {
        Value::Str(s) => Ok(quote_str(s)),
        other => Err(DecisionError::Raised(WorkflowError::builtin(
            "TypeError",
            format!("expected string object, got '{}'", other.type_name()),
        ))),
    }
}

/// `shlex.quote(s)`
pub(crate) fn quote_str(s: &str) -> String {
    let safe = |b: u8| b.is_ascii_alphanumeric() || b"%+,-./:=@_".contains(&b);
    if s.is_empty() {
        "''".to_owned()
    } else if s.bytes().all(safe) {
        s.to_owned()
    } else {
        format!("'{}'", s.replace('\'', "'\"'\"'"))
    }
}

/// The `explain` call a gate without an automatic continuation names. It changes nothing.
pub fn explain_gate_command(root: &str, work_item_id: &Value) -> Result<String, DecisionError> {
    Ok(format!(
        "workflow-controller --work-item {} explain {}",
        shlex_quote(work_item_id)?,
        quote_str(root)
    ))
}

/// The phase a milestone-branch gate reports.
pub const BRANCH_GATE_PHASE: &str = "MILESTONE_BRANCH";

/// What the person has to do at each milestone-branch gate.
pub const BRANCH_GATE_TEXTS: &[(&str, &str)] = &[
    (
        "switch_to_trunk",
        "the milestone branch's binding is finished; switch to the trunk",
    ),
    (
        "bound_item_missing",
        "restore the bound work item's plan files, or abandon the binding",
    ),
    (
        "pr_closed_unmerged",
        "the milestone's pull request was closed without merge; reopen it, or run \
         milestone-binding --new-pr or --abandon",
    ),
    (
        "merged_before_acceptance",
        "the milestone branch was merged before acceptance; run milestone-binding with the \
         disposition the gate names",
    ),
    (
        "fast_forward_trunk",
        "fast-forward the trunk to its remote before a milestone starts",
    ),
    (
        "post_acceptance_commits",
        "commits follow the acceptance commit; merge anyway on GitHub, or leave the pull request \
         unready",
    ),
    (
        "integration_required",
        "the trunk moved past the milestone's base; mark the pull request ready and merge it on \
         GitHub with \"Create a merge commit\"",
    ),
    ("checks_pending", "wait for the pull request's checks to finish"),
    ("checks_failing", "fix the pull request's failing checks"),
    (
        "checks_cancelled",
        "re-run the pull request's cancelled checks on GitHub",
    ),
    (
        "pr_head_not_accepted",
        "wait until the pull request shows the acceptance commit",
    ),
    (
        "merge_pull_request",
        "merge the pull request on GitHub with \"Create a merge commit\"",
    ),
    (
        "merge_method_rewrote_history",
        "a squash or rebase merge rewrote the reviewed history; switch to the trunk by hand, and \
         disable squash and rebase merging",
    ),
    (
        "unmerged_commits",
        "move the unmerged commits off the milestone branch",
    ),
    ("dirty_tree", "commit, stash or discard the tracked changes"),
    (
        "pr_title_invalid",
        "the pull request's title is not a valid Conventional Commit; set a valid title on GitHub",
    ),
    (
        "release_notes_invalid",
        "the milestone's release notes cannot be carried by the squash commit; fix the notes section",
    ),
    (
        "merge_pending",
        "the Controller has not merged the ready pull request yet; wait, or merge it on GitHub with \
         \"Squash and merge\"",
    ),
    (
        "merge_held",
        "the ready pull request was converted back to a draft; mark it ready for review, or merge \
         it on GitHub with \"Squash and merge\"",
    ),
    (
        "release_pending",
        "the merged milestone's release is not published yet; wait for the publishing workflow, or \
         publish it by hand",
    ),
    (
        "release_failed",
        "the merged milestone's release did not publish (a publishing run failed, or one succeeded \
         without publishing); re-run a failed run on GitHub if there is one, or publish it by hand",
    ),
];

/// The texts a squash-mode gate uses instead.
pub const BRANCH_GATE_TEXTS_SQUASH: &[(&str, &str)] = &[
    (
        "post_acceptance_commits",
        "commits follow the acceptance commit; merge anyway on GitHub with \"Squash and merge\", or \
         leave the pull request unready",
    ),
    (
        "integration_required",
        "the trunk moved past the milestone's base; mark the pull request ready and merge it on \
         GitHub with \"Squash and merge\"",
    ),
    (
        "merge_pull_request",
        "merge the pull request on GitHub with \"Squash and merge\"",
    ),
];

/// What [`branch_human_gate`] reads of a milestone-branch preflight gate.
#[derive(Clone, Copy, Debug)]
pub struct BranchGate<'a> {
    /// The gate code.
    pub code: &'a str,
    /// The bound work item, if any.
    pub work_item_id: Option<&'a str>,
    /// The preflight's own message.
    pub message: &'a str,
    /// The actions that clear the gate.
    pub exits: &'a [String],
    /// The binding policy's merge method.
    pub merge_method: &'a str,
}

/// The [`HumanGate`] of a milestone-branch gate. An unknown code is a `ValueError`.
pub fn branch_human_gate(
    repository: &str,
    gate: &BranchGate<'_>,
    phase: &str,
) -> Result<HumanGate, DecisionError> {
    let lookup = |table: &[(&str, &'static str)]| {
        table
            .iter()
            .find(|(code, _)| *code == gate.code)
            .map(|(_, what)| *what)
    };
    let Some(default) = lookup(BRANCH_GATE_TEXTS) else {
        return Err(DecisionError::Raised(WorkflowError::builtin(
            "ValueError",
            format!("unknown milestone-branch gate {}", py_repr_str(gate.code)),
        )));
    };
    let squash = (gate.merge_method == "squash")
        .then(|| lookup(BRANCH_GATE_TEXTS_SQUASH))
        .flatten();
    Ok(HumanGate {
        repository: repository.to_owned(),
        work_item_id: text(gate.work_item_id.unwrap_or("")),
        phase: phase.to_owned(),
        what_is_required: format!(
            "{} ({}): {}",
            squash.unwrap_or(default),
            gate.code,
            gate.message
        ),
        artifact_path: None,
        safe_resume_command: match gate.exits.first() {
            Some(exit) => exit.clone(),
            None => format!("workflow-controller step {}", quote_str(repository)),
        },
    })
}

/// The Workflow's `next-action` answer a protocol decision was made from.
#[derive(Clone, Debug, PartialEq)]
pub struct ProtocolInfo {
    /// The result object exactly as received.
    pub document: Value,
    pub row: String,
    pub disposition: String,
    pub action_id: Option<String>,
    pub arguments: Vec<(String, String)>,
    pub state_identity: Option<String>,
    pub phase: Option<String>,
    /// The routing role of an automatic decision.
    pub route: Option<String>,
    pub alternatives: Vec<String>,
    pub release: Option<String>,
    pub protocol_version: Option<String>,
    pub script_digests: Option<Vec<(String, String)>>,
}

/// The whole, explained answer of [`decide`].
#[derive(Clone, Debug, PartialEq)]
pub struct Decision {
    pub observed_phase: Phase,
    pub evidence: Vec<String>,
    pub action: Option<Action>,
    pub automatic: bool,
    pub gate: Option<HumanGate>,
    pub declined: bool,
    pub reason: String,
    /// The answer of a protocol target; `None` for every decision made here.
    pub protocol: Option<ProtocolInfo>,
    /// The Controller's own code of a gate made over the Workflow's answer.
    pub gate_code: Option<String>,
}

/// Declines a selected action that [`AUTOMATIC_TRIPLES`] does not list; everything else passes.
pub fn apply_dispatch_rule(
    selected: Decision,
    governing_workflow_version: &Value,
) -> Result<Decision, DecisionError> {
    let command = match &selected.action {
        Some(action) if selected.automatic => &action.command,
        _ => return Ok(selected),
    };
    let classification = classify_selected_action(
        &selected.observed_phase,
        governing_workflow_version,
        command,
    )?;
    if classification.automatic {
        return Ok(selected);
    }
    // As in the Python, `protocol` and `gate_code` are not carried over.
    Ok(Decision {
        observed_phase: selected.observed_phase,
        evidence: selected.evidence,
        action: selected.action,
        automatic: false,
        gate: None,
        declined: true,
        reason: classification.decline_reason.unwrap_or_default(),
        protocol: None,
        gate_code: None,
    })
}

/// The attributes of a work item that [`decide`] reads, each as the state holds it.
#[derive(Clone, Copy, Debug)]
pub struct WorkItem<'a> {
    pub work_item_id: &'a Value,
    pub phase: &'a Value,
    pub governing_workflow_version: &'a Value,
    pub plan_approval: &'a Value,
}

/// A decision with no action and no gate; the callers fill in what theirs has.
fn outcome(phase: &str, reason: String) -> Decision {
    Decision {
        observed_phase: Phase::named(phase),
        evidence: Vec::new(),
        action: None,
        automatic: false,
        gate: None,
        declined: false,
        reason,
        protocol: None,
        gate_code: None,
    }
}

/// A handler's selection, before [`apply_dispatch_rule`].
fn selected(phase: &str, command: String, reason: String) -> Decision {
    Decision {
        action: Some(Action {
            command,
            task_addendum: None,
        }),
        automatic: true,
        ..outcome(phase, reason)
    }
}

/// A phase handler. `phase` is the item's phase, which [`decide`] has found to be a known name.
type Handler = fn(root: &str, phase: &str, item: &WorkItem<'_>) -> Result<Decision, DecisionError>;

fn decide_planning(_: &str, _: &str, item: &WorkItem<'_>) -> Result<Decision, DecisionError> {
    let wid = py_str(item.work_item_id)?;
    Ok(selected(
        "PLANNING",
        format!("/milestone-plan {wid}"),
        "PLANNING has one legal next step regardless of governing_workflow_version: publish a \
         plan revision"
            .to_owned(),
    ))
}

fn decide_revising_plan(_: &str, _: &str, item: &WorkItem<'_>) -> Result<Decision, DecisionError> {
    let wid = py_str(item.work_item_id)?;
    Ok(selected(
        "REVISING_PLAN",
        format!("/apply-plan-review {wid}"),
        "REVISING_PLAN has one legal next step: apply the recorded plan-review feedback".to_owned(),
    ))
}

/// The ordinary case of a phase whose other cases need evidence this module does not read.
fn ordinary_case_placeholder(phase: &str, command: String) -> Decision {
    let reason = format!(
        "{phase} ordinary-case default (CP4, no evidence read): {command} is the phase's own \
         automatic row. CP4B adds the real evidence-reading disambiguation (a current-round BLOCK \
         verdict, a withdrawn bundle, or an already-recorded plan approval each override this to a \
         human gate)"
    );
    selected(phase, command, reason)
}

fn decide_awaiting_local_plan_review(
    _: &str,
    _: &str,
    item: &WorkItem<'_>,
) -> Result<Decision, DecisionError> {
    let wid = py_str(item.work_item_id)?;
    Ok(ordinary_case_placeholder(
        "AWAITING_LOCAL_PLAN_REVIEW",
        format!("/review-plan {wid}"),
    ))
}

fn decide_awaiting_manual_external_plan_review(
    _: &str,
    _: &str,
    item: &WorkItem<'_>,
) -> Result<Decision, DecisionError> {
    let wid = py_str(item.work_item_id)?;
    Ok(ordinary_case_placeholder(
        "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW",
        format!("/record-manual-plan-review {wid}"),
    ))
}

fn decide_awaiting_external_plan_review(
    _: &str,
    _: &str,
    item: &WorkItem<'_>,
) -> Result<Decision, DecisionError> {
    let wid = py_str(item.work_item_id)?;
    Ok(ordinary_case_placeholder(
        "AWAITING_EXTERNAL_PLAN_REVIEW",
        format!("/apply-plan-review {wid}"),
    ))
}

fn decide_awaiting_plan_approval(
    root: &str,
    _: &str,
    item: &WorkItem<'_>,
) -> Result<Decision, DecisionError> {
    let wid = py_str(item.work_item_id)?;
    Ok(Decision {
        gate: Some(HumanGate {
            repository: root.to_owned(),
            work_item_id: item.work_item_id.clone(),
            phase: "AWAITING_PLAN_APPROVAL".to_owned(),
            what_is_required:
                "a human runs /approve-review plan to approve or reject the reviewed \
                               plan"
                    .to_owned(),
            artifact_path: None,
            safe_resume_command: format!("/approve-review plan {wid}"),
        }),
        ..outcome(
            "AWAITING_PLAN_APPROVAL",
            "AWAITING_PLAN_APPROVAL's only writer is /approve-review plan, which is user-only \
             (disable-model-invocation: true, and it carries the user-confirmation guard) -- the \
             Controller never selects it"
                .to_owned(),
        )
    })
}

/// The versions whose `/milestone-implement` checks the plan approval on every invocation.
pub const PLAN_APPROVAL_GATED_VERSIONS: &[&str] = &["2.1", "2.2"];

fn plan_approval_status(plan_approval: &Value) -> Result<String, DecisionError> {
    Ok(match plan_approval {
        Value::None => "absent".to_owned(),
        Value::Dict(_) => format!(
            "status {}",
            plan_approval
                .get("status")
                .unwrap_or(&Value::None)
                .py_repr()?
        ),
        other => format!("not an object ({})", other.type_name()),
    })
}

fn decide_implementing(
    root: &str,
    phase: &str,
    item: &WorkItem<'_>,
) -> Result<Decision, DecisionError> {
    let plan_approval = item.plan_approval;
    let current = plan_approval.get("status") == Some(&text("CURRENT"));
    if in_set(
        item.governing_workflow_version,
        PLAN_APPROVAL_GATED_VERSIONS,
    )? && !current
    {
        let status = plan_approval_status(plan_approval)?;
        return Ok(Decision {
            evidence: vec![format!("plan_approval: {status}")],
            gate: Some(HumanGate {
                repository: root.to_owned(),
                work_item_id: item.work_item_id.clone(),
                phase: phase.to_owned(),
                what_is_required: "/milestone-implement's entry validation (step 1a) refuses on a \
                                   missing or stale plan approval"
                    .to_owned(),
                artifact_path: None,
                safe_resume_command: explain_gate_command(root, item.work_item_id)?,
            }),
            ..outcome(
                phase,
                format!(
                    "{phase}: plan_approval is {status}, not CURRENT -- /milestone-implement would \
                     refuse at its own step 1a, so nothing is launched"
                ),
            )
        });
    }
    let wid = py_str(item.work_item_id)?;
    Ok(selected(
        phase,
        format!("/milestone-implement {wid}"),
        format!(
            "{phase}: /milestone-implement is the phase's one legal next step (one checkpoint per \
             invocation, then the final self-review and bundle generation)"
        ),
    ))
}

fn decide_amending_plan(_: &str, _: &str, item: &WorkItem<'_>) -> Result<Decision, DecisionError> {
    Ok(selected(
        "AMENDING_PLAN",
        format!("/milestone-plan {}", py_str(item.work_item_id)?),
        "AMENDING_PLAN's next step is /milestone-plan".to_owned(),
    ))
}

fn decide_awaiting_local_implementation_review(
    _: &str,
    _: &str,
    item: &WorkItem<'_>,
) -> Result<Decision, DecisionError> {
    Ok(selected(
        "AWAITING_LOCAL_IMPLEMENTATION_REVIEW",
        format!("/review-implementation {}", py_str(item.work_item_id)?),
        "AWAITING_LOCAL_IMPLEMENTATION_REVIEW's next step is the local /review-implementation stage"
            .to_owned(),
    ))
}

fn decide_legacy_ready(_: &str, _: &str, _: &WorkItem<'_>) -> Result<Decision, DecisionError> {
    Ok(outcome(
        "LEGACY_READY",
        "this repository holds a dormant D-Legacy adoption entry; there is no in-flight work item \
         to advance and no human artifact is pending"
            .to_owned(),
    ))
}

fn decide_milestone_complete(
    _: &str,
    _: &str,
    _: &WorkItem<'_>,
) -> Result<Decision, DecisionError> {
    Ok(outcome(
        "MILESTONE_COMPLETE",
        "MILESTONE_COMPLETE is terminal: there is nothing to do".to_owned(),
    ))
}

fn decide_vocabulary(phase: &str, item: &WorkItem<'_>) -> Result<Decision, DecisionError> {
    Err(refused(
        ErrorKind::NoSupportedActionError,
        format!(
            "{} is at {}, one of the four vocabulary phases no writer in the frozen Workflow \
             release ever persists -- recognising it as a known phase is not the same as being able \
             to act on it",
            item.work_item_id.py_repr()?,
            py_repr_str(phase)
        ),
        &[
            ("work_item_id", item.work_item_id.clone()),
            ("phase", text(phase)),
        ],
    ))
}

/// The gate each of these phases reports from this module:
/// `(phase, what is required, the resume command before the work item id)`.
pub const STATIC_GATES: &[(&str, &str, &str)] = &[
    (
        "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW",
        "an external implementation review must be uploaded and its verdict recorded (record it \
         with /apply-implementation-review, or approve it with the user-only /approve-review \
         implementation)",
        "/apply-implementation-review {wid}",
    ),
    (
        "APPLYING_REVIEW_FEEDBACK",
        "an implementation-review remediation is in progress or was interrupted; \
         /apply-implementation-review is legal from this phase (it skips its own entry \
         transition), so rerun it once the feedback on file is confirmed current",
        "/apply-implementation-review {wid}",
    ),
    (
        "AWAITING_FUNCTIONAL_REVIEW",
        "manual functional testing findings must be prepared, placed and consumed before this \
         milestone can be accepted (/prepare-functional-review, then /apply-functional-review, then \
         the user-only /accept-milestone)",
        "/prepare-functional-review {wid}",
    ),
    (
        "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW",
        "an implementation bundle is waiting on a manual external reviewer's verdict -- upload the \
         bundle and paste the verdict, or, once one is on file, record it with \
         /record-manual-implementation-review (a Status: BLOCK verdict requires explicit user \
         resolution first)",
        "/record-manual-implementation-review {wid}",
    ),
];

fn decide_static_gate(
    root: &str,
    phase: &str,
    item: &WorkItem<'_>,
) -> Result<Decision, DecisionError> {
    let Some((_, what_is_required, resume_template)) =
        STATIC_GATES.iter().find(|(name, ..)| *name == phase)
    else {
        return Err(DecisionError::Raised(WorkflowError::builtin(
            "KeyError",
            py_repr_str(phase),
        )));
    };
    let wid = py_str(item.work_item_id)?;
    Ok(Decision {
        gate: Some(HumanGate {
            repository: root.to_owned(),
            work_item_id: item.work_item_id.clone(),
            phase: phase.to_owned(),
            what_is_required: (*what_is_required).to_owned(),
            artifact_path: None,
            safe_resume_command: resume_template.replace("{wid}", &wid),
        }),
        ..outcome(
            phase,
            format!("{phase} is a report-only phase (revision 10's scope): {what_is_required}"),
        )
    })
}

const DISPATCH: &[(&str, Handler)] = &[
    ("PLANNING", decide_planning),
    ("REVISING_PLAN", decide_revising_plan),
    (
        "AWAITING_LOCAL_PLAN_REVIEW",
        decide_awaiting_local_plan_review,
    ),
    (
        "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW",
        decide_awaiting_manual_external_plan_review,
    ),
    (
        "AWAITING_EXTERNAL_PLAN_REVIEW",
        decide_awaiting_external_plan_review,
    ),
    ("AWAITING_PLAN_APPROVAL", decide_awaiting_plan_approval),
    ("AMENDING_PLAN", decide_amending_plan),
    ("IMPLEMENTING", decide_implementing),
    ("SELF_REVIEWING_IMPLEMENTATION", decide_implementing),
    (
        "AWAITING_LOCAL_IMPLEMENTATION_REVIEW",
        decide_awaiting_local_implementation_review,
    ),
    (
        "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW",
        decide_static_gate,
    ),
    ("APPLYING_REVIEW_FEEDBACK", decide_static_gate),
    ("AWAITING_FUNCTIONAL_REVIEW", decide_static_gate),
    (
        "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW",
        decide_static_gate,
    ),
    ("LEGACY_READY", decide_legacy_ready),
    ("MILESTONE_COMPLETE", decide_milestone_complete),
];

/// The phases with a handler, in the order of the dispatch table.
pub fn dispatched_phases() -> impl Iterator<Item = &'static str> {
    DISPATCH.iter().map(|(phase, _)| *phase)
}

/// The decision of one work item, from its phase alone. Reads no file.
///
/// `root` is the repository root as `str(Path)` writes it.
pub fn decide(root: &str, item: &WorkItem<'_>) -> Result<Decision, DecisionError> {
    let known = in_set(item.phase, KNOWN_PHASES)?;
    let phase = match item.phase {
        Value::Str(phase) if known => phase.as_str(),
        other => {
            let mut sorted = KNOWN_PHASES.to_vec();
            sorted.sort_unstable();
            return Err(refused(
                ErrorKind::NoSupportedActionError,
                format!(
                    "{} is not one of the Controller's known Workflow phases",
                    other.py_repr()?
                ),
                &[
                    ("phase", other.clone()),
                    (
                        "known_phases",
                        Value::List(sorted.into_iter().map(text).collect()),
                    ),
                ],
            ));
        }
    };

    if VOCABULARY_PHASES.contains(&phase) {
        return decide_vocabulary(phase, item);
    }

    let Some((_, handler)) = DISPATCH.iter().find(|(name, _)| *name == phase) else {
        return Err(refused(
            ErrorKind::NoSupportedActionError,
            format!(
                "{} is a known phase with no mapped decision in this Controller generation",
                py_repr_str(phase)
            ),
            &[("phase", text(phase))],
        ));
    };
    apply_dispatch_rule(handler(root, phase, item)?, item.governing_workflow_version)
}

/// The decision of a target with no work item yet: `/milestone-plan`, on the trunk tip `base` when
/// a trunk start proved one.
pub fn decide_no_work_item(base: Option<&str>) -> Result<Decision, DecisionError> {
    let mut command = "/milestone-plan".to_owned();
    let mut reason = "no non-terminal work item exists and none was explicitly named; frozen \
                      /milestone-plan derives and creates the first one from \
                      docs/ACTIVE_MILESTONE.md"
        .to_owned();
    if let Some(base) = base {
        command = format!("/milestone-plan {base}");
        reason.push_str(&format!(", based on the trunk tip {base}"));
    }
    let selection = Decision {
        observed_phase: Phase::NoPhase,
        evidence: Vec::new(),
        action: Some(Action {
            command,
            task_addendum: None,
        }),
        automatic: true,
        gate: None,
        declined: false,
        reason,
        protocol: None,
        gate_code: None,
    };
    apply_dispatch_rule(selection, &Value::None)
}
