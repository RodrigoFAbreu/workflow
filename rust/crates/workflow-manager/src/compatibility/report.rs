//! The findings, their next steps, the recovery steps, the report and its text.
//!
//! `install` is ported later, so its answers are arguments: the paths of the update plan and
//! why it was refused.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::{os, splitlines};
use workflow_platform::process::{Interrupted, Interrupts};
use workflow_pyvalue::value::{dumps_with, DumpOptions, Value};

use super::releases::{at_most, newest, older, shown};
use super::{
    artifacts_relpath, below, classify_implementation_stage, classify_plan_stage,
    coverage_findings, gate_modes, git_command, is_comparable, is_work_item_id, lexists,
    manager_command, new_work_only, owned, read_repository, recorded_release, rerun_phrase,
    slash_command, Command, Family, ReleaseMetadata, RepositoryFacts, WorkItemFacts, CONFIG_PATH,
    GATE_POLICY_PATH, NOT_MANAGED_PROBLEM, PROTECTED, RELEASE_COVERAGE_TITLES,
    RETIRED_DEFAULT_FROM, RETIRED_DEFAULT_NEXT_STEP, STATE_PATH, UNCLASSIFIED,
};
use crate::advice::{
    coverage_step, data_page, data_step, forbidden_step, force_cannot_help, not_a_directory_tail,
    page, update_manager_page,
};
use crate::install::{Drift, InstallError};
use crate::pyops::truthy;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Blocked,
    Warning,
    Note,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Blocked => "blocked",
            Severity::Warning => "warning",
            Severity::Note => "note",
        }
    }
}

pub const RECORD_UNREADABLE_TITLE: &str = "the installation record could not be read";
/// The id of a finding about an inspection that could not be completed.
pub const INCOMPLETE: &str = "incomplete-inspection";
const UNCOMPLETED_TITLE: &str = "the inspection could not be completed";
const DECLARATIONS_TITLE: &str = "declarations could not be fully read";
const NOT_CLEAN: &str = "This report is not a clean bill of health.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub severity: Severity,
    pub id: String,
    pub title: String,
    pub detail: String,
    pub commands: Vec<Command>,
}

impl Finding {
    pub(crate) fn new(
        severity: Severity,
        id: &str,
        title: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        Finding {
            severity,
            id: id.to_owned(),
            title: title.into(),
            detail: detail.into(),
            commands: Vec::new(),
        }
    }
}

/// A Workflow data file a printed step is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataFile {
    pub path: String,
    /// `missing`, `unreadable` or `malformed`.
    pub state: &'static str,
    /// The first free `PATH.bak` name, for a malformed file.
    pub backup: Option<String>,
}

/// Why `update` would be refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    Drift(String),
    Collision {
        message: String,
        collisions: Vec<Drift>,
    },
    /// Any other `InstallError`.
    Install(String),
}

impl Refusal {
    /// The refusal that `error` is, or `None` for what is no `InstallError` in Python.
    pub fn of(error: &InstallError) -> Option<Self> {
        Some(match error {
            InstallError::Drift { message, .. } => Refusal::Drift(message.clone()),
            InstallError::Collision {
                message,
                collisions,
            } => Refusal::Collision {
                message: message.clone(),
                collisions: collisions.clone(),
            },
            InstallError::Install(message)
            | InstallError::AlreadyManaged(message)
            | InstallError::NotManaged(message)
            | InstallError::TargetNotFound(message)
            | InstallError::NotAGitRepository(message)
            | InstallError::UnknownProfile(message) => Refusal::Install(message.clone()),
            InstallError::Installation(_)
            | InstallError::Release(_)
            | InstallError::Python(_)
            | InstallError::Interrupted => return None,
        })
    }
}

/// Whether the Manager may not print a command that writes Workflow data.
pub fn writes_withheld<S: AsRef<str>>(
    findings: &[Finding],
    missing_templates: &[S],
    holds_data: bool,
) -> bool {
    if !holds_data {
        return false;
    }
    if !missing_templates.is_empty() {
        return true;
    }
    findings.iter().any(|finding| {
        let title = finding.title.as_str();
        if finding.id != INCOMPLETE
            || title == RECORD_UNREADABLE_TITLE
            || title == NOT_MANAGED_PROBLEM
            || RELEASE_COVERAGE_TITLES.contains(&title)
        {
            return false;
        }
        let mut lines = splitlines(&finding.detail, false).into_iter();
        let named =
            lines.any(|line| !line.is_empty() && line != NOT_MANAGED_PROBLEM && line != NOT_CLEAN);
        title != UNCOMPLETED_TITLE || named
    })
}

/// The full findings for a target that holds Workflow data. A failure to compute them is
/// itself an incomplete-inspection finding.
pub fn data_findings(target: &Path, interrupts: &Interrupts) -> Result<Vec<Finding>, Interrupted> {
    let found = read_repository(target, interrupts)
        .and_then(|facts| build_findings(&facts, &FindingInputs::default(), false));
    if found.as_ref().is_err_and(|e| e.is_a("KeyboardInterrupt")) {
        return Err(Interrupted);
    }
    Ok(found.unwrap_or_else(|error| {
        let detail = format!("the findings could not be computed ({})", error.message());
        vec![Finding::new(
            Severity::Warning,
            INCOMPLETE,
            UNCOMPLETED_TITLE,
            detail,
        )]
    }))
}

const DATA_PATHS: [&str; 3] = [
    "docs/ai-workflow/WORKFLOW_STATE.json",
    "docs/ai-workflow/WORKFLOW_CONFIG.json",
    "docs/ACTIVE_MILESTONE.md",
];
const DATA_FOLDERS: [&str; 2] = [
    "docs/ai-workflow/registry/",
    "docs/ai-workflow/requirements/",
];

/// The length of the data path that `text` starts with.
fn data_path(text: &str) -> Option<usize> {
    if let Some(path) = DATA_PATHS.iter().find(|p| text.starts_with(**p)) {
        return Some(path.len());
    }
    let folder = DATA_FOLDERS.iter().find(|f| text.starts_with(**f))?;
    let name = &text[folder.len()..];
    let end = name
        .find(|c: char| !(c.is_ascii_alphanumeric() || "_.-".contains(c)))
        .unwrap_or(name.len());
    let suffix = name[..end].rfind(".json").filter(|at| *at > 0)?;
    Some(folder.len() + suffix + ".json".len())
}

/// The Workflow data paths named in `text`.
fn data_paths(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let length = data_path(rest);
        if let Some(length) = length {
            found.push(&rest[..length]);
        }
        let first = rest.chars().next().map_or(1, char::len_utf8);
        rest = &rest[length.unwrap_or(first)..];
    }
    found
}

fn title_and_detail(finding: &Finding) -> String {
    format!("{}\n{}", finding.title, finding.detail)
}

/// The data files the findings name, with what is wrong with each.
pub fn data_files<S: AsRef<str>>(
    target: &Path,
    missing: &[S],
    findings: &[Finding],
) -> Vec<DataFile> {
    let target = os::py_normalize(target);
    let mut named: Vec<String> = missing.iter().map(|p| p.as_ref().to_owned()).collect();
    for finding in findings.iter().filter(|f| f.id == INCOMPLETE) {
        for path in data_paths(&title_and_detail(finding)) {
            if !named.iter().any(|n| n == path) {
                named.push(path.to_owned());
            }
        }
    }
    let file = |relative: String| {
        let path = below(&target, &relative);
        let (state, backup) = if !os::py_exists(&path) {
            ("missing", None)
        } else if fs::read(&path).is_err() {
            ("unreadable", None)
        } else {
            let mut backup = format!("{relative}.bak");
            let mut number = 0;
            while lexists(&below(&target, &backup)) {
                number += 1;
                backup = format!("{relative}.bak.{number}");
            }
            ("malformed", Some(backup))
        };
        DataFile {
            path: relative,
            state,
            backup,
        }
    };
    named.into_iter().map(file).collect()
}

/// The paths of `wanted` class.
fn hits<'a>(
    paths: &'a [String],
    classify: impl Fn(&str) -> &'static str,
    wanted: &str,
) -> Vec<&'a str> {
    let paths = paths.iter().map(String::as_str);
    paths.filter(|p| classify(p) == wanted).collect()
}

fn first_five(paths: &[&str]) -> String {
    let shown = paths[..paths.len().min(5)].join(", ");
    match paths.len().checked_sub(5) {
        Some(more) if more > 0 => format!("{shown} and {more} more"),
        _ => shown,
    }
}

fn item_findings(
    facts: &RepositoryFacts,
    paths: &[String],
    target: Option<&str>,
) -> Result<Vec<Finding>, WorkflowError> {
    let mut findings = Vec::new();
    let mut extra = Vec::new();
    for item in facts.items.iter().filter(|i| i.active()) {
        let (id, phase) = (&item.id, &item.phase);
        let declarations = item.declarations.as_ref();
        let plan_stage = declarations.and_then(|d| d.plan_stage.as_ref());
        let implementation = declarations.and_then(|d| d.implementation_stage.as_ref());
        if declarations.is_none() {
            let file = artifacts_relpath(id).unwrap_or_else(|_| "its artifacts file".to_owned());
            extra.push(format!(
                "{id}: {file} is missing or unreadable, so the paths the update rewrites could \
                 not be classified"
            ));
        } else {
            if plan_stage.is_none() {
                extra.push(format!("{id}: its artifacts file declares no plan_stage"));
            }
            if item.implementing_or_later() && implementation.is_none() {
                extra.push(format!(
                    "{id}: its artifacts file declares no implementation_stage"
                ));
            }
        }

        let (mut protected_plan, mut unclassified_plan) = (Vec::new(), Vec::new());
        if let Some(stage) = plan_stage {
            let classify = |p: &str| classify_plan_stage(p, stage);
            protected_plan = hits(paths, classify, PROTECTED);
            unclassified_plan = hits(paths, classify, UNCLASSIFIED);
        }

        let (mut protected_impl, mut unclassified_impl) = (Vec::new(), Vec::new());
        let mut fell_back = false;
        let process = item.work_item_type.as_deref() == Some("process");
        if item.implementing_or_later() {
            if let Some(stage) = implementation {
                let classify = |p: &str| classify_implementation_stage(p, stage);
                if process {
                    protected_impl = hits(paths, classify, PROTECTED);
                }
                unclassified_impl = hits(paths, classify, UNCLASSIFIED);
            } else if process {
                fell_back = true;
                let held =
                    |p: &&str| p.starts_with("scripts/") || p.starts_with(".claude/commands/");
                protected_impl = paths.iter().map(String::as_str).filter(held).collect();
            }
        }

        if !protected_impl.is_empty() || !protected_plan.is_empty() {
            let mut parts = Vec::new();
            if !protected_impl.is_empty() {
                let how = if fell_back {
                    "by the heuristic scripts/ and .claude/commands/ rule, because its \
                     declarations file is missing or lacks the stage"
                } else {
                    "by its declarations"
                };
                parts.push(format!(
                    "implementation stage, {} path(s) protected {how}: {}. They enter the item's \
                     implementation diff and review content, and from AWAITING_TECHNICAL_APPROVAL \
                     on its technical approval goes stale.",
                    protected_impl.len(),
                    first_five(&protected_impl)
                ));
            }
            if !protected_plan.is_empty() {
                parts.push(format!(
                    "plan stage, {} path(s) protected: {}. The plan-stage review_content_id \
                     changes: a bound plan bundle drifts (ReviewedContentDriftError) and an \
                     implementing item's plan approval goes stale.",
                    protected_plan.len(),
                    first_five(&protected_plan)
                ));
            }
            findings.push(Finding::new(
                Severity::Warning,
                "v2.4.0-001",
                format!("{id} ({phase}): the update rewrites paths the item protects"),
                parts.join("\n") + "\nFinish or park the item first, or update before it starts.",
            ));
        }
        if !unclassified_plan.is_empty() || !unclassified_impl.is_empty() {
            let mut parts = Vec::new();
            if !unclassified_plan.is_empty() {
                parts.push(format!("plan stage: {}", first_five(&unclassified_plan)));
            }
            if !unclassified_impl.is_empty() {
                let listed = first_five(&unclassified_impl);
                parts.push(format!("implementation stage: {listed}"));
            }
            findings.push(Finding::new(
                Severity::Warning,
                "unclassified-paths",
                format!(
                    "{id} ({phase}): the update writes paths its declarations leave unclassified"
                ),
                parts.join("; ")
                    + ". The Workflow would refuse with UnclassifiedPathError at that stage \
                       (plan-bundle generation, implementing_entry_reachable, or implementation \
                       review); the item's declarations need review or amendment.",
            ));
        }

        if let Some(target) = target.filter(|t| !t.is_empty()) {
            if older(target, "2.6.0")? && process && item.implementing_or_later() {
                findings.push(Finding::new(
                    Severity::Warning,
                    "v2.4.0-001-old",
                    format!("{id} ({phase}): a target before 2.6.0 does not repair v2.4.0-001"),
                    "Committing .workflow-manager/installation.json then makes \
                     implementing_entry_reachable raise for declarations that predate the 2.4.0 \
                     fix. The repair reaches earlier items only through a release of 2.6.0 or \
                     later.",
                ));
            }
        }
    }
    if !extra.is_empty() {
        findings.push(Finding::new(
            Severity::Warning,
            INCOMPLETE,
            DECLARATIONS_TITLE,
            extra.join("\n"),
        ));
    }
    Ok(findings)
}

/// The `/retire-legacy-work-item` offer, or why it is not offered.
fn retirement_advice(
    facts: &RepositoryFacts,
    item: &WorkItemFacts,
    target: Option<&str>,
) -> Result<(Option<Command>, String), WorkflowError> {
    let refused = |why: String| Ok((None, format!("not offered: {why}")));
    if item.phase != "LEGACY_READY" {
        return refused(format!("it is in phase {}, not LEGACY_READY", item.phase));
    }
    if facts.active_work_item_id.as_ref() == Some(&item.id) {
        return refused(
            "it is the active work item, and a dormant item is never active".to_owned(),
        );
    }
    let children = facts.items.iter();
    let mut children: Vec<&str> = children
        .filter(|i| i.parent.as_ref() == Some(&item.id) && i.active())
        .map(|i| i.id.as_str())
        .collect();
    children.sort_unstable();
    if !children.is_empty() {
        let children = children.join(", ");
        return refused(format!("it has unfinished children ({children})"));
    }
    let offered = match target {
        Some(target) => !older(target, "2.9.0")?,
        None => false,
    };
    if !offered {
        return refused(
            "/retire-legacy-work-item exists from 2.9.0, and the target is older".to_owned(),
        );
    }
    let command = slash_command("retire-legacy-work-item", std::slice::from_ref(&item.id));
    let advice = "after the update, if it was finished long ago".to_owned();
    Ok((Some(command), advice))
}

/// What the findings are computed from besides the repository.
#[derive(Clone, Copy, Debug)]
pub struct FindingInputs<'a> {
    /// `update_paths` of the plan; empty without one.
    pub paths: &'a [String],
    pub target: Option<&'a str>,
    pub installed_resolved: bool,
    pub refusal: Option<&'a Refusal>,
    /// The repository as the operator wrote it.
    pub target_arg: Option<&'a str>,
    /// The `--release-version` the printed commands carry.
    pub release_version: Option<&'a str>,
    pub latest: Option<&'a str>,
    pub metadata: Option<&'a ReleaseMetadata>,
}

impl Default for FindingInputs<'_> {
    fn default() -> Self {
        FindingInputs {
            paths: &[],
            target: None,
            installed_resolved: true,
            refusal: None,
            target_arg: None,
            release_version: None,
            latest: None,
            metadata: None,
        }
    }
}

/// Every path the update writes or removes.
pub fn update_paths(writes: &[String], removals: &[String]) -> Vec<String> {
    let paths: BTreeSet<&String> = writes.iter().chain(removals).collect();
    paths.into_iter().cloned().collect()
}

/// The report's findings. With `steps` each carries the next step the operator can take.
pub fn build_findings(
    facts: &RepositoryFacts,
    inputs: &FindingInputs<'_>,
    steps: bool,
) -> Result<Vec<Finding>, WorkflowError> {
    let findings = base_findings(facts, inputs)?;
    if steps {
        return with_steps(facts, findings, inputs);
    }
    Ok(findings)
}

/// An error that `except ValueError: pass` catches.
fn unless_value_error(
    found: Result<Vec<Finding>, WorkflowError>,
) -> Result<Vec<Finding>, WorkflowError> {
    match found {
        Err(error) if error.is_a("ValueError") => Ok(Vec::new()),
        other => other,
    }
}

fn base_findings(
    facts: &RepositoryFacts,
    inputs: &FindingInputs<'_>,
) -> Result<Vec<Finding>, WorkflowError> {
    let unknown = ReleaseMetadata::default();
    let metadata = inputs.metadata.unwrap_or(&unknown);
    let target = inputs.target;
    let installed = recorded_release(facts.installation.as_ref());
    let installed = installed.as_deref();
    let ends = installed.zip(target.filter(|t| !t.is_empty()));
    let mut findings = Vec::new();
    if let Some(refusal) = inputs.refusal {
        let (id, title, detail) = match refusal {
            Refusal::Drift(message) => (
                "refused-drift",
                "the update would be refused: release files were edited locally",
                format!(
                    "{message}\nSave the edits, then run the update with --force to discard them."
                ),
            ),
            Refusal::Collision { message, .. } => (
                "refused-collision",
                "the update would be refused: paths are in use",
                message.clone(),
            ),
            Refusal::Install(message) => (
                "refused-install",
                "the update would be refused",
                message.clone(),
            ),
        };
        findings.push(Finding::new(Severity::Blocked, id, title, detail));
    }
    let mut warn = |title: &str, detail: String| {
        findings.push(Finding::new(Severity::Warning, INCOMPLETE, title, detail));
    };
    if let Some(error) = facts.installation_error.as_ref().filter(|e| !e.is_empty()) {
        warn(RECORD_UNREADABLE_TITLE, error.clone());
    }
    if !facts.problems.is_empty() {
        let detail = facts.problems.join("\n") + "\n" + NOT_CLEAN;
        warn(UNCOMPLETED_TITLE, detail);
    }

    findings.extend(item_findings(facts, inputs.paths, target)?);

    for item in facts.items.iter().filter(|i| i.active() && i.legacy()) {
        let (command, advice) = retirement_advice(facts, item, target)?;
        let mut finding = Finding::new(
            Severity::Warning,
            "legacy-active",
            format!("{} is an active legacy work item ({})", item.id, item.phase),
            format!("The update does not retire or migrate it. /retire-legacy-work-item {advice}."),
        );
        finding.commands.extend(command);
        findings.push(finding);
    }

    let mut warn = |id: &str, title: String, detail: String| {
        findings.push(Finding::new(Severity::Warning, id, title, detail));
    };

    if facts.config_default.as_deref() == Some("2.1") {
        let refused_now = match installed {
            Some(installed) => !older(installed, RETIRED_DEFAULT_FROM)?,
            None => false,
        };
        let refused_after = match target {
            Some(target) => at_most(RETIRED_DEFAULT_FROM, target)?,
            None => false,
        };
        if refused_now || refused_after {
            let when = if refused_now {
                "The installed Workflow refuses to create a new work item while this is the \
                 default"
                    .to_owned()
            } else {
                format!(
                    "Workflow {RETIRED_DEFAULT_FROM} refuses to create a new work item while this \
                     is the default, so new work items will be refused after the update"
                )
            };
            warn(
                "default-2.1-retired",
                format!("{CONFIG_PATH} defaults new work items to \"2.1\", which is retired"),
                format!(
                    "{when}. The Manager does not edit the configuration.\nWhat to do: \
                     {RETIRED_DEFAULT_NEXT_STEP}"
                ),
            );
        }
    }

    let mut gate_change = None;
    for version in metadata.all_versions()? {
        let change = metadata.data(version).0.gate_change;
        if let Some((installed, target)) = ends.filter(|_| !change.is_empty()) {
            if older(installed, version)? && at_most(version, target)? {
                gate_change = Some((version, change));
            }
        }
    }
    if let Some((version, change)) = gate_change.filter(|_| !facts.gate_policy_present) {
        let mut lines = String::new();
        for item in facts.items.iter().filter(|i| i.active()) {
            let after = gate_modes(&item.governing, false);
            let in_mode = |mode: &str| {
                let gates = after.iter().filter(|(_, m)| *m == mode);
                let gates: Vec<&str> = gates.map(|(g, _)| *g).collect();
                if gates.is_empty() {
                    "none".to_owned()
                } else {
                    gates.join(", ")
                }
            };
            lines += &format!(
                "{} (governing {}): becomes automatic: {}; stays human: {}\n",
                item.id,
                item.governing,
                in_mode("automatic"),
                in_mode("human")
            );
        }
        let mut letters = change.chars();
        let first = letters.next().map(|c| c.to_uppercase().to_string());
        let policy = Value::Dict(vec![
            ("schema_version".to_owned(), Value::int(1)),
            ("human_approval".to_owned(), Value::Bool(true)),
        ]);
        let policy = dumps_with(&policy, &DumpOptions::default())?;
        warn(
            "gates-change",
            format!("gates become automatic by default ({version})"),
            format!(
                "{}{}. With no GATE_POLICY.json the gates are satisfied by their evidence, for \
                 existing work items as well as new ones.\n{lines}To keep human gates, commit \
                 {GATE_POLICY_PATH} with {policy} before the update; decide the policy first.",
                first.unwrap_or_default(),
                letters.as_str()
            ),
        );
    }

    if let Some((installed, target)) = ends {
        if older(target, installed)? {
            let mut lines = Vec::new();
            for version in metadata.all_versions()?.into_iter().rev() {
                let boundary = metadata.data(version).0.boundary;
                if boundary.posture.is_empty()
                    || !older(target, version)?
                    || !at_most(version, installed)?
                {
                    continue;
                }
                lines.push(format!("Crossing {version}: {}", boundary.posture));
                let found: Vec<String> = boundary
                    .signals
                    .iter()
                    .filter_map(|signal| {
                        let evidence = signal.detect.detect(facts);
                        let line = format!("{}: {}", signal.description, evidence.join("; "));
                        (!evidence.is_empty()).then_some(line)
                    })
                    .collect();
                let found = if found.is_empty() {
                    "no signal".to_owned()
                } else {
                    found.join(" | ")
                };
                lines.push(format!("  Found in the current state: {found}"));
                if let Some(hazard) = boundary.undetectable.filter(|u| !u.is_empty()) {
                    lines.push(format!(
                        "  This boundary has a hazard the report cannot detect: {hazard}."
                    ));
                }
            }
            warn(
                "downgrade",
                format!("target {target} is older than the installed release {installed}"),
                format!(
                    "A downgrade is unsupported.\n{}\nOnly the current state, the retirement and \
                     activation trailer searches of HEAD's history, the amendment witnesses and \
                     plan-inputs directories were searched; the rest of Git history was not. This \
                     is not a statement that the downgrade is safe.",
                    lines.join("\n")
                ),
            );
        }
    }

    if let Some(count) = facts.worktree_count.filter(|count| *count > 1) {
        if let Some((installed, target)) = ends {
            if older(installed, "2.6.0")? && at_most("2.6.0", target)? {
                warn(
                    "worktrees",
                    format!("{count} Git worktrees, updating across 2.6.0"),
                    "Merge the update into every linked worktree's branch before driving \
                     checkpoints or amendments from more than one of them."
                        .to_owned(),
                );
            }
        }
    }

    if facts.dirty == Some(true) {
        warn(
            "dirty-tree",
            "the working tree has uncommitted changes".to_owned(),
            "Commit or set aside your edits first, so the update is the only diff.".to_owned(),
        );
    }

    if let Some((installed, target)) = ends {
        findings.extend(unless_value_error(
            new_work_only(installed, target, metadata).map(|notes| {
                let note = |(version, text): (String, String)| {
                    let title = format!("{version}: {text}");
                    Finding::new(Severity::Note, "new-work-only", title, "")
                };
                notes.into_iter().map(note).collect()
            }),
        )?);
    }
    findings.extend(unless_value_error(coverage_findings(
        installed, target, metadata,
    ))?);

    if !inputs.installed_resolved {
        findings.push(Finding::new(
            Severity::Note,
            "not-verified",
            "the installed release could not be resolved",
            "Local edits to release files are still detected from the install record. This \
             Manager cannot compare the installation with the installed release's published \
             package (offline, the release is not pinned, or its package failed verification), \
             the comparison `workflow-manager verify` makes.",
        ));
    }
    Ok(findings)
}

const GIT_REASONS: [&str; 6] = [
    "not a Git repository",
    "`git ",
    "partial-clone detection",
    "this is a partial clone",
    "a configured Git",
    "the amendment witnesses cannot be listed",
];

/// What the steps of one report share.
struct Steps<'a> {
    facts: &'a RepositoryFacts,
    inputs: &'a FindingInputs<'a>,
    /// The repository as the commands name it.
    repo: String,
    by_path: BTreeMap<String, DataFile>,
    files: Vec<DataFile>,
    withheld: bool,
}

impl Steps<'_> {
    fn options_for(&self, release: Option<&str>) -> Vec<(String, String)> {
        (self.facts.options_for.0)(release)
    }

    /// A `workflow-manager` command on the repository that only reads it.
    fn read_command(&self, verb: &str, release: Option<&str>, options_for: Option<&str>) -> String {
        let options = self.options_for(options_for);
        let repo = Some(self.repo.as_str());
        let command = manager_command(&owned(&[verb]), release, false, repo, &options);
        command.map_or_else(String::new, |c| c.render())
    }

    fn data_step(&self, files: &[DataFile]) -> String {
        data_step(&self.repo, files)
    }

    fn data_step_for(&self, path: &str) -> String {
        let file = self.by_path.get(path).cloned();
        self.data_step(&Vec::from_iter(file))
    }

    /// The step for one `facts.problems` line, by the first matching rule.
    fn problem_step(&self, line: &str) -> Option<String> {
        if line == NOT_MANAGED_PROBLEM {
            return None;
        }
        if line.contains("schema_version") && line.contains(STATE_PATH) {
            let page = update_manager_page();
            return Some(format!("upgrade the Manager: {page}"));
        }
        let mut named = data_paths(line).into_iter();
        if let Some(path) = named.find(|p| self.by_path.contains_key(*p)) {
            return Some(self.data_step_for(path));
        }
        if GIT_REASONS.iter().any(|reason| line.starts_with(reason)) {
            let args = owned(&["rev-parse", "--git-dir"]);
            let check = git_command(Path::new(&self.repo), &args, true).render();
            return Some(format!(
                "make sure `{check}` works here, or review the named parts by hand"
            ));
        }
        let release = self.inputs.release_version;
        let doctor = self.read_command("doctor", release, release);
        Some(format!("fix what is named and run `{doctor}` again"))
    }

    /// The step for one line about the declarations.
    fn declarations_step(&self, line: &str) -> Result<String, WorkflowError> {
        let id = line.split(':').next().unwrap_or_default();
        let item = self.facts.items.iter().find(|i| i.id == id);
        if let Some(item) = item.filter(|i| i.legacy()) {
            let (command, _) = retirement_advice(self.facts, item, self.inputs.target)?;
            let retire = command.map_or_else(String::new, |c| {
                let command = c.render();
                format!(", or retire it (`{command}`, a Workflow command, not a Manager one)")
            });
            return Ok(format!(
                "a legacy item has no declarations: finish it{retire}"
            ));
        }
        if is_work_item_id(id) {
            return Ok(self.data_step_for(&artifacts_relpath(id)?));
        }
        Ok(self.data_step(&[]))
    }

    fn not_verified_step(&self, detail: String) -> String {
        let Some(installed) = recorded_release(self.facts.installation.as_ref()) else {
            return "Local edits to release files are still detected from the install record. \
                    This Manager cannot compare the installation with the installed release's \
                    published package, the comparison `workflow-manager verify` makes, because \
                    the installation record names no usable release (it is null, or not one \
                    X.Y.Z); the update with an explicit --release-version records one."
                .to_owned();
        };
        let verify = self.read_command("verify", None, Some(&installed));
        format!("{detail} `{verify}` makes that comparison, or prints why it cannot.")
    }

    /// `finding` with its next step in its detail.
    fn step(&self, mut finding: Finding) -> Result<Finding, WorkflowError> {
        let incomplete = finding.id == INCOMPLETE;
        match finding.id.as_str() {
            "refused-drift" if self.withheld => {
                if let Some(Refusal::Drift(message)) = self.inputs.refusal {
                    finding.detail = format!("{message}\n{}", self.data_step(&self.files));
                }
            }
            "refused-collision" => {
                if let Some(Refusal::Collision {
                    message,
                    collisions,
                }) = self.inputs.refusal
                {
                    self.collision_step(&mut finding, message, collisions);
                }
            }
            _ if incomplete && finding.title == UNCOMPLETED_TITLE => {
                let mut lines = Vec::new();
                for line in &self.facts.problems {
                    lines.push(line.clone());
                    if let Some(step) = self.problem_step(line) {
                        lines.push(format!("  What to do: {step}"));
                    }
                }
                finding.detail = lines.join("\n") + "\n" + NOT_CLEAN;
            }
            _ if incomplete && finding.title == DECLARATIONS_TITLE => {
                let mut lines = Vec::new();
                for line in splitlines(&finding.detail, false) {
                    lines.push(line.to_owned());
                    let step = self.declarations_step(line)?;
                    lines.push(format!("  What to do: {step}"));
                }
                finding.detail = lines.join("\n");
            }
            "v2.4.0-001" => {
                let later = if self.withheld {
                    ""
                } else {
                    ", or run the update before the item starts implementing"
                };
                let page = page("update.md", Some("check-before-you-update"));
                finding.detail = finding.detail.replace(
                    "Finish or park the item first, or update before it starts.",
                    &format!(
                        "What to do: finish the item (it reaches its final phase){later}; {page}"
                    ),
                );
            }
            "unclassified-paths" => {
                finding.detail += " What to do: see the installed \
                                   docs/ai-workflow/REVIEW_PROTOCOL.md, \"Repairing an artifact \
                                   declaration after an approval\".";
            }
            "v2.4.0-001-old" => {
                let check = self.read_command("doctor", Some("2.6.0"), Some("2.6.0"));
                finding.detail +=
                    &format!("\nWhat to do: check a target of 2.6.0 or later: `{check}`");
            }
            "downgrade" => {
                let check = self.read_command("doctor", None, self.inputs.latest);
                finding.detail += &format!(
                    "\nWhat to do: to check the update to the newest release instead, leave \
                     --release-version out: `{check}`"
                );
            }
            _ if incomplete && RELEASE_COVERAGE_TITLES.contains(&finding.title.as_str()) => {
                let step = coverage_step(&finding.title)?;
                finding.detail += &format!("\nWhat to do: {step}");
            }
            "not-verified" => {
                finding.detail = self.not_verified_step(finding.detail);
            }
            _ => {}
        }
        Ok(finding)
    }

    /// The step for a refused collision, and the `--force` command when `--force` can help.
    fn collision_step(&self, finding: &mut Finding, message: &str, collisions: &[Drift]) {
        finding.commands.clear();
        finding.detail = if self.withheld {
            let step = self.data_step(&self.files);
            let again = rerun_phrase(true, true, &data_page(), "");
            format!("{message}\n{step}\n{again}")
        } else if force_cannot_help(collisions) {
            let step = forbidden_step(collisions, &self.repo);
            format!("{message}\nWhat to do: {step}")
        } else if not_a_directory_tail(collisions) {
            format!(
                "{message}\nWhat to do: move or remove that directory, or that file where a \
                 directory goes (--force cannot replace either), then run the update again"
            )
        } else {
            let release = self.inputs.release_version;
            let options = self.options_for(release);
            let repo = Some(self.repo.as_str());
            let args = owned(&["update", "--force"]);
            let force = manager_command(&args, release, false, repo, &options);
            finding.commands.extend(force);
            format!(
                "{message}\nWhat to do: move your own files away and run the update again, or \
                 add --force to replace them with the release's:"
            )
        };
    }
}

/// `str(target_arg or facts.target)`.
fn repository(facts: &RepositoryFacts, target_arg: Option<&str>) -> String {
    let given = target_arg.filter(|t| !t.is_empty());
    given.map_or_else(|| os::path_text(&facts.target), str::to_owned)
}

/// `findings` with each one's next step in its detail.
fn with_steps(
    facts: &RepositoryFacts,
    findings: Vec<Finding>,
    inputs: &FindingInputs<'_>,
) -> Result<Vec<Finding>, WorkflowError> {
    let (missing, holds) = (&facts.missing_templates, facts.holds_data);
    let files = if holds {
        data_files(&facts.target, missing, &findings)
    } else {
        Vec::new()
    };
    let steps = Steps {
        facts,
        inputs,
        repo: repository(facts, inputs.target_arg),
        by_path: files.iter().map(|f| (f.path.clone(), f.clone())).collect(),
        withheld: writes_withheld(&findings, missing, holds),
        files,
    };
    let out = findings.into_iter().map(|finding| steps.step(finding));
    let mut out = out.collect::<Result<Vec<_>, _>>()?;
    let incomplete = out.iter().filter(|f| f.id == INCOMPLETE);
    let texts: Vec<String> = incomplete.map(title_and_detail).collect();
    let named: BTreeSet<&str> = texts.iter().flat_map(|t| data_paths(t)).collect();
    let mut lines = Vec::new();
    for relative in missing.iter().filter(|r| holds && !named.contains(**r)) {
        lines.push(format!("{relative} is missing"));
        let step = steps.data_step_for(relative);
        lines.push(format!("  What to do: {step}"));
    }
    if !lines.is_empty() {
        out.push(Finding::new(
            Severity::Warning,
            INCOMPLETE,
            "a Workflow data file is missing",
            lines.join("\n"),
        ));
    }
    Ok(out)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryStep {
    pub text: String,
    pub commands: Vec<Command>,
}

/// Static recovery text with the path filled in. `downgrade` withholds every update command.
pub fn recovery_steps(
    facts: &RepositoryFacts,
    findings: &[Finding],
    target_arg: Option<&str>,
    release_version: Option<&str>,
    downgrade: bool,
) -> Vec<RecoveryStep> {
    let repo = os::py_normalize(Path::new(&repository(facts, target_arg)));
    let shown = os::path_text(&repo);
    let withheld = writes_withheld(findings, &facts.missing_templates, facts.holds_data);
    let git = |args: &[&str]| git_command(&repo, &owned(args), false);
    let update = |args: &[&str]| {
        let options = (facts.options_for.0)(release_version);
        let args = owned(args);
        manager_command(&args, release_version, false, Some(&shown), &options)
    };
    let mut steps = Vec::new();
    let mut step = |text: &str, commands: Vec<Command>| {
        let text = text.to_owned();
        steps.push(RecoveryStep { text, commands });
    };
    if withheld {
        step(
            "Review the working tree by hand: this Manager offers no command for it while the \
             Workflow data named above is incomplete.",
            Vec::new(),
        );
    } else {
        step(
            "Before the update: make sure the tree is clean, or the edits are committed, and \
             update on a branch.",
            vec![git(&["status", "--short"])],
        );
    }
    if downgrade {
        step(
            "No update command is offered: the target is older than the installed release, and \
             a downgrade is unsupported.",
            Vec::new(),
        );
    } else if withheld {
        let page = data_page();
        step(
            &format!(
                "No command that writes the repository is offered: the Workflow data problem \
                 named above needs your decision first ({page})."
            ),
            Vec::new(),
        );
    } else {
        step(
            "An update that stopped half way is re-run with the same command; it needs no \
             --force.",
            Vec::from_iter(update(&["update"])),
        );
    }
    match facts.dirty {
        _ if withheld => {}
        Some(false) => step(
            "To undo an update that has not been committed: this is an undo only if the tree was \
             clean before the update; it discards ALL uncommitted changes, not only the \
             update's. Review untracked leftovers with the preview; a committed update is undone \
             by reverting its commit. Not `update --release-version <older>`: that is the \
             unsupported downgrade.",
            vec![
                git(&[
                    "restore",
                    "--source=HEAD",
                    "--staged",
                    "--worktree",
                    "--",
                    ".",
                ]),
                git(&["clean", "-n", "-d"]),
            ],
        ),
        Some(true) => step(
            "No undo command: the tree has uncommitted changes, so an undo would discard them \
             too.",
            Vec::new(),
        ),
        None => step(
            "No undo command: whether the tree has uncommitted changes could not be checked.",
            Vec::new(),
        ),
    }
    if !downgrade && !withheld && findings.iter().any(|f| f.id == "refused-drift") {
        step(
            "A locally modified release file: save your edit, then run the update with --force.",
            Vec::from_iter(update(&["update", "--force"])),
        );
    }
    for finding in findings {
        for command in &finding.commands {
            if command.family == Family::Slash {
                step(&format!("{}:", finding.title), vec![command.clone()]);
            }
        }
    }
    steps
}

/// Why `explicit_latest` leaves a release out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Dropped {
    /// Its cached `manager` block was written for a newer Manager.
    NewerBlock,
    MalformedBlock,
    /// It has no readable minimum; it is not named.
    Unreadable,
    /// The `min_manager_version` this Manager does not meet.
    Minimum(String),
}

fn dropped_note(version: &str, why: &Dropped, upgrade_page: &str) -> String {
    let upgrade = format!("upgrade the Manager ({upgrade_page})");
    match why {
        Dropped::NewerBlock => format!("{version} needs a newer workflow-manager: {upgrade}"),
        Dropped::MalformedBlock => format!(
            "{version} has a malformed manager block: use a newer Workflow release that corrects \
             it"
        ),
        Dropped::Minimum(minimum) => {
            format!("{version} needs workflow-manager {minimum} or newer: {upgrade}")
        }
        // Never named.
        Dropped::Unreadable => String::new(),
    }
}

/// Why a release is not usable; `None` keeps it.
pub type Needs<'a> = dyn Fn(&str) -> Option<Dropped> + 'a;

/// `(latest, note)` for an explicit run: the newest usable release, and the words saying what
/// that leaves out. `known` are the pins and the locally known releases.
pub fn explicit_latest(
    known: &[String],
    metadata: &ReleaseMetadata,
    needs: Option<&Needs<'_>>,
    upgrade_page: &str,
) -> Result<(Option<String>, String), WorkflowError> {
    let mut candidates: BTreeSet<&str> = known.iter().map(String::as_str).collect();
    candidates.retain(|v| is_comparable(v));
    candidates.extend(metadata.read_listed());
    let mut dropped = BTreeMap::new();
    if let Some(needs) = needs {
        for version in &candidates {
            if let Some(why) = needs(version) {
                dropped.insert(*version, why);
            }
        }
    }
    let kept = candidates.into_iter().filter(|v| !dropped.contains_key(v));
    let latest = newest(kept)?;
    let past_latest = |version: &str| match latest {
        Some(latest) => older(latest, version),
        None => Ok(true),
    };
    let mut parts = Vec::new();
    let mut named = Vec::new();
    for (version, why) in &dropped {
        if *why != Dropped::Unreadable && past_latest(version)? {
            named.push(*version);
        }
    }
    if let Some(version) = newest(named)? {
        parts.push(dropped_note(version, &dropped[version], upgrade_page));
    }
    if let Some(version) = metadata.newest_listed()? {
        if !dropped.contains_key(version) && past_latest(version)? {
            parts.push(if metadata.unreadable.contains_key(version) {
                format!("{version} is listed but its manifest could not be read")
            } else {
                format!("{version} is listed but was not assessed")
            });
        }
    }
    let listing = match metadata.listing.as_str() {
        "not-listed" => Some("the release source was not listed"),
        "failed" => Some("the release source could not be listed"),
        "truncated" => Some("the release source listing may be truncated"),
        "no-listing" => Some("the release source has no listing"),
        _ => None,
    };
    parts.extend(listing.map(str::to_owned));
    Ok((latest.map(str::to_owned), parts.join("; ")))
}

#[derive(Clone, Debug)]
pub struct Report {
    pub repository: String,
    pub installed: Option<String>,
    /// The record's values as they are: `None` without a record.
    pub profile: Value,
    pub installed_at: Value,
    pub updated_at: Value,
    pub source: Option<String>,
    pub latest: Option<String>,
    pub target: Option<String>,
    pub pinned: Vec<String>,
    pub config_default: Option<String>,
    pub items: Vec<WorkItemFacts>,
    pub active_work_item_id: Option<String>,
    pub findings: Vec<Finding>,
    pub new_work_only: Vec<(String, String)>,
    pub recovery: Vec<RecoveryStep>,
    pub inspection_complete: bool,
    /// The parenthesis after "Latest available" on an explicit run, or "".
    pub latest_note: String,
}

/// A note that is listed under Findings (the new-work-only ones have their own section).
fn is_listed_note(finding: &Finding) -> bool {
    finding.severity == Severity::Note && finding.id != "new-work-only"
}

impl Report {
    pub fn headline(&self) -> &'static str {
        let has = |severity| self.findings.iter().any(|f| f.severity == severity);
        if !self.inspection_complete {
            "inspection incomplete"
        } else if has(Severity::Blocked) {
            "the update would be refused"
        } else if has(Severity::Warning) {
            "warnings found"
        } else if self.findings.iter().any(is_listed_note) {
            "notes only"
        } else {
            "nothing found"
        }
    }

    pub fn has(&self, finding_id: &str) -> bool {
        self.findings.iter().any(|f| f.id == finding_id)
    }

    pub fn ids(&self, severity: Option<Severity>) -> Vec<&str> {
        let wanted = self.findings.iter();
        let wanted = wanted.filter(|f| severity.is_none_or(|s| f.severity == s));
        wanted.map(|f| f.id.as_str()).collect()
    }

    /// 0 without a `blocked` or `warning` finding, else 1.
    pub fn doctor_exit_code(&self) -> u8 {
        u8::from(self.findings.iter().any(|f| f.severity != Severity::Note))
    }
}

/// What a report is built from besides the repository.
#[derive(Clone, Copy, Debug, Default)]
pub struct ReportInputs<'a> {
    /// `update_paths` of the plan; empty without one.
    pub paths: &'a [String],
    pub target_version: Option<&'a str>,
    pub latest_version: Option<&'a str>,
    pub pinned_versions: &'a [String],
    pub refusal: Option<&'a Refusal>,
    /// The installed release could not be resolved.
    pub installed_unresolved: bool,
    pub target_arg: Option<&'a str>,
    pub metadata: Option<&'a ReleaseMetadata>,
    pub latest_note: &'a str,
}

fn source_text(source: &Value) -> String {
    let get = |key: &str| source.get(key).unwrap_or(&Value::None);
    match get("kind") {
        Value::Str(kind) if kind == "package" => {
            let mut text = format!("package {}", shown(get("archive")));
            if *get("trust") == Value::Str("discovered".to_owned()) {
                text += &format!(" (discovered from {}; no pin)", shown(get("from")));
            }
            text
        }
        Value::Str(kind) if kind == "local" => "local, unpublished".to_owned(),
        _ => "not recorded".to_owned(),
    }
}

pub fn build_report(
    facts: &RepositoryFacts,
    inputs: &ReportInputs<'_>,
) -> Result<Report, WorkflowError> {
    let installation = facts.installation.as_ref();
    let installed = recorded_release(installation);
    let target = inputs.target_version.filter(|t| !t.is_empty());
    let mut explicit = target.filter(|t| Some(*t) != inputs.latest_version);
    if installation.is_some() && installed.is_none() && target.is_some() {
        // A bare `update` refuses a null or damaged record: every printed command keeps the
        // release option, even when it names the latest release.
        explicit = target;
    }
    let findings = build_findings(
        facts,
        &FindingInputs {
            paths: inputs.paths,
            target: inputs.target_version,
            installed_resolved: !inputs.installed_unresolved,
            refusal: inputs.refusal,
            target_arg: inputs.target_arg,
            release_version: explicit,
            latest: inputs.latest_version,
            metadata: inputs.metadata,
        },
        true,
    )?;
    let ends = installed.as_deref().zip(target);
    let unknown = ReleaseMetadata::default();
    let notes = match ends {
        Some((installed, target)) => {
            new_work_only(installed, target, inputs.metadata.unwrap_or(&unknown))?
        }
        None => Vec::new(),
    };
    let downgrade = match ends {
        Some((installed, target)) => older(target, installed)?,
        None => false,
    };
    let recovery = recovery_steps(facts, &findings, inputs.target_arg, explicit, downgrade);
    let record = |value: fn(&crate::installation::Installation) -> &Value| {
        installation.map_or(Value::None, |i| value(i).clone())
    };
    Ok(Report {
        repository: repository(facts, inputs.target_arg),
        profile: record(|i| &i.profile),
        installed_at: record(|i| &i.installed_at),
        updated_at: record(|i| &i.updated_at),
        source: installation.map(|i| source_text(&i.source)),
        installed,
        latest: inputs.latest_version.map(str::to_owned),
        target: inputs.target_version.map(str::to_owned),
        pinned: inputs.pinned_versions.to_vec(),
        config_default: facts.config_default.clone(),
        items: facts.items.clone(),
        active_work_item_id: facts.active_work_item_id.clone(),
        inspection_complete: !findings.iter().any(|f| f.id == INCOMPLETE),
        findings,
        new_work_only: notes,
        recovery,
        latest_note: inputs.latest_note.to_owned(),
    })
}

fn indented(text: &str, prefix: &str) -> Vec<String> {
    let line = |line: &str| {
        if line.is_empty() {
            String::new()
        } else {
            format!("{prefix}{line}")
        }
    };
    splitlines(text, false).into_iter().map(line).collect()
}

/// The report as text. The three version labels never share a line.
pub fn render_report(report: &Report) -> String {
    let mut lines = vec![format!("Repository          {}", report.repository)];
    let filled = |text: &Option<String>| text.clone().filter(|t| !t.is_empty());
    if let Some(installed) = filled(&report.installed) {
        let mut extra = vec![format!("profile {}", shown(&report.profile))];
        if truthy(&report.installed_at) {
            extra.push(format!("installed {}", shown(&report.installed_at)));
        }
        if truthy(&report.updated_at) && report.updated_at != report.installed_at {
            extra.push(format!("updated {}", shown(&report.updated_at)));
        }
        if let Some(source) = filled(&report.source) {
            extra.push(format!("source {source}"));
        }
        let extra = extra.join(", ");
        lines.push(format!("Installed release   {installed}  ({extra})"));
    } else {
        lines.push("Installed release   unknown".to_owned());
    }
    if let Some(latest) = filled(&report.latest) {
        let pins = match (report.pinned.first(), report.pinned.last()) {
            (Some(first), Some(last)) => format!("  (this Manager pins {first} ... {last})"),
            _ => String::new(),
        };
        let kind = if report.pinned.is_empty() {
            ""
        } else if report.pinned.contains(&latest) {
            "  [pinned]"
        } else {
            "  [discovered, not pinned]"
        };
        let note = if report.latest_note.is_empty() {
            String::new()
        } else {
            format!("  ({})", report.latest_note)
        };
        lines.push(format!("Latest available    {latest}{kind}{pins}{note}"));
    }
    if let Some(target) = filled(&report.target) {
        lines.push(format!(
            "Target of this check {target}  (--release-version, else latest)"
        ));
    }
    lines.push(String::new());
    lines.push("Work items (governing version is a protocol version, not a release)".to_owned());
    if report.items.is_empty() {
        lines.push("  none".to_owned());
    } else {
        let widest = |f: fn(&WorkItemFacts) -> &str| {
            let widths = report.items.iter().map(|i| f(i).chars().count());
            widths.max().unwrap_or(0)
        };
        let (width, phase_width) = (widest(|i| &i.id), widest(|i| &i.phase));
        let (id, phase, kind) = ("ID", "PHASE", "TYPE");
        lines.push(format!(
            "  {id:<width$}  {phase:<phase_width$}  {kind:<8}  GOVERNING"
        ));
        for item in &report.items {
            let active = report.active_work_item_id.as_ref() == Some(&item.id);
            let mark = if active { "  (active)" } else { "" };
            let kind = item.work_item_type.as_deref().filter(|t| !t.is_empty());
            let kind = kind.unwrap_or("-");
            let (id, phase, governing) = (&item.id, &item.phase, &item.governing);
            lines.push(format!(
                "  {id:<width$}  {phase:<phase_width$}  {kind:<8}  {governing}{mark}"
            ));
        }
    }
    let default = filled(&report.config_default);
    let default = default.as_deref().unwrap_or("not set");
    lines.push(format!("Config default for new work items: {default}"));
    lines.push(String::new());
    lines.push(format!("Findings -- {}", report.headline()));
    let warnings = report.findings.iter();
    let warnings = warnings.filter(|f| f.severity != Severity::Note);
    let listed: Vec<&Finding> = warnings
        .chain(report.findings.iter().filter(|f| is_listed_note(f)))
        .collect();
    for finding in &listed {
        let Finding {
            severity,
            id,
            title,
            ..
        } = finding;
        let severity = severity.as_str();
        lines.push(format!("  [{severity}] {id}: {title}"));
        lines.extend(indented(&finding.detail, "      "));
        for command in &finding.commands {
            lines.push(format!("      {}", command.render()));
        }
    }
    if listed.is_empty() {
        lines.push("  none".to_owned());
    }
    lines.push(String::new());
    lines.push("Fixes that apply only to new work".to_owned());
    let notes = report.findings.iter();
    let notes: Vec<String> = notes
        .filter(|f| f.severity == Severity::Note && f.id == "new-work-only")
        .map(|f| format!("  {}", f.title))
        .collect();
    if notes.is_empty() {
        lines.push("  none".to_owned());
    }
    lines.extend(notes);
    lines.push(String::new());
    lines.push("Recovery".to_owned());
    for (index, step) in report.recovery.iter().enumerate() {
        lines.push(format!("  {}. {}", index + 1, step.text));
        for command in &step.commands {
            lines.push(format!("       {}", command.render()));
        }
    }
    lines.join("\n") + "\n"
}
