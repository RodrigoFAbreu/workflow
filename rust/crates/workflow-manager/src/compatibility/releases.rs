//! What the report knows about releases: the built-in tables, the detectors of downgrade
//! hazards, a release's `manager` block, and which releases a move crosses.

use std::collections::{BTreeMap, BTreeSet};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::is_decimal;
use workflow_pyvalue::value::Value;

use super::{
    get, le, lt, version_key, Finding, RepositoryFacts, Severity, WorkItemFacts,
    ALWAYS_HUMAN_GATES, CONFIG_PATH, INCOMPLETE,
};
use crate::pyops::{text, truthy};
use crate::release::{BoundarySpec, DetectorSpec, ManagerBlock, Natural};

/// `value not in (None, [], {}, "")`.
fn present(value: &Value) -> bool {
    match value {
        Value::None => false,
        Value::Str(_) | Value::List(_) | Value::Dict(_) => truthy(value),
        _ => true,
    }
}

/// `str()` of a value that a document held, which cannot fail.
pub(super) fn shown(value: &Value) -> String {
    text(value).unwrap_or_default()
}

fn walk(
    value: &Value,
    prefix: &str,
    matched: &dyn Fn(&str, &Value) -> bool,
    found: &mut Vec<String>,
) {
    match value {
        Value::Dict(items) => {
            for (key, value) in items {
                let here = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}/{key}")
                };
                if matched(key, value) {
                    found.push(here.clone());
                }
                walk(value, &here, matched, found);
            }
        }
        Value::List(items) => {
            for (index, value) in items.iter().enumerate() {
                walk(value, &format!("{prefix}[{index}]"), matched, found);
            }
        }
        _ => {}
    }
}

/// Where in a JSON value a non-empty `name` key occurs.
pub fn keys_anywhere(value: &Value, name: &str) -> Vec<String> {
    let mut found = Vec::new();
    walk(value, "", &|k, v| k == name && present(v), &mut found);
    found
}

/// `type(a) is type(b) and a == b`.
fn same(a: &Value, b: &Value) -> bool {
    a.type_name() == b.type_name() && a == b
}

/// Where a `key` equal to `value` occurs.
pub fn values_anywhere(object: &Value, key: &str, value: &Value) -> Vec<String> {
    let mut found = Vec::new();
    walk(object, "", &|k, v| k == key && same(v, value), &mut found);
    found
}

/// Something to look for in a repository.
#[derive(Clone, Debug, PartialEq)]
pub enum Detector {
    /// Each of these keys, anywhere in the state.
    StateKeys(Vec<String>),
    StateValue(String, Value),
    Governing(String),
    Phases(Vec<String>),
    ItemField(String, Value),
    Amended,
    SuffixedAmendment,
    Activation,
    PlanInputs,
    Witnesses,
    Retirement,
}

fn amended(item: &WorkItemFacts) -> bool {
    item.phase == "AMENDING_PLAN" || present(get(&item.entry, "amendment_history"))
}

/// The checkpoint ids `CP\d+[A-Z]`.
fn letter_suffixed(item: &WorkItemFacts) -> Vec<&str> {
    let suffixed = |id: &&str| {
        let digits = id
            .strip_prefix("CP")
            .and_then(|rest| rest.strip_suffix(|c: char| c.is_ascii_uppercase()));
        digits.is_some_and(|d| !d.is_empty() && d.chars().all(is_decimal))
    };
    let ids = item.registry_ids.iter().map(String::as_str);
    ids.filter(suffixed).collect()
}

impl Detector {
    /// The evidence found, one line per hit.
    pub fn detect(&self, facts: &RepositoryFacts) -> Vec<String> {
        let state = facts.state.as_ref().unwrap_or(&Value::None);
        let items = |wanted: &dyn Fn(&WorkItemFacts) -> bool,
                     line: &dyn Fn(&WorkItemFacts) -> String| {
            let wanted = facts.items.iter().filter(|i| wanted(i));
            wanted.map(line).collect()
        };
        match self {
            Detector::StateKeys(names) => names
                .iter()
                .flat_map(|name| {
                    let found = keys_anywhere(state, name);
                    found.into_iter().map(move |at| format!("{name} at {at}"))
                })
                .collect(),
            Detector::StateValue(key, value) => values_anywhere(state, key, value)
                .into_iter()
                .map(|at| format!("{key}: {} at {at}", shown(value)))
                .collect(),
            Detector::Governing(version) => items(&|i| i.governing == *version, &|i| {
                format!("{}: governing_workflow_version {version}", i.id)
            }),
            Detector::Phases(phases) => items(&|i| phases.contains(&i.phase), &|i| {
                format!("{}: phase {}", i.id, i.phase)
            }),
            Detector::ItemField(key, value) => items(
                &|i| i.entry.get(key).is_some_and(|found| same(found, value)),
                &|i| format!("{}: {key} {}", i.id, shown(value)),
            ),
            Detector::Amended => items(&amended, &|i| {
                let history = present(get(&i.entry, "amendment_history"));
                let history = if history {
                    ", amendment_history present"
                } else {
                    ""
                };
                format!("{}: phase {}{history}", i.id, i.phase)
            }),
            Detector::SuffixedAmendment => {
                items(&|i| amended(i) && !letter_suffixed(i).is_empty(), &|i| {
                    let ids = letter_suffixed(i).join(", ");
                    format!("{}: amended, with letter-suffixed checkpoint {ids}", i.id)
                })
            }
            Detector::Activation => {
                let mut found = Vec::new();
                if facts.config_default.as_deref() == Some("2.2") {
                    found.push(format!("{CONFIG_PATH} default_workflow_version is 2.2"));
                }
                if facts.activation_trailer == Some(true) {
                    let line = "a Workflow-Activation: 2.2 trailer-shaped line in HEAD's history";
                    found.push(line.to_owned());
                }
                found
            }
            Detector::PlanInputs => {
                let dirs = facts.plan_inputs_dirs.iter();
                dirs.map(|d| format!("{d}/ exists")).collect()
            }
            Detector::Witnesses => {
                let names = facts.amendment_witnesses.iter().flatten();
                names.map(|n| format!("amendment witness {n}")).collect()
            }
            Detector::Retirement => {
                if facts.retirement_trailer != Some(true) {
                    return Vec::new();
                }
                let line = "a Workflow-Legacy-Retirement trailer-shaped line in HEAD's history";
                vec![line.to_owned()]
            }
        }
    }
}

/// Something in the repository that an older release could not read right.
#[derive(Clone, Debug, PartialEq)]
pub struct Signal {
    pub name: String,
    pub description: String,
    pub detect: Detector,
}

/// A release that introduced downgrade-relevant vocabulary.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Boundary {
    pub posture: String,
    pub signals: Vec<Signal>,
    /// A hazard the report cannot detect, said instead of omitted.
    pub undetectable: Option<String>,
}

fn signal(name: &str, description: &str, detect: Detector) -> Signal {
    Signal {
        name: name.to_owned(),
        description: description.to_owned(),
        detect,
    }
}

fn keys(names: &[&str]) -> Detector {
    Detector::StateKeys(names.iter().map(|n| (*n).to_owned()).collect())
}

fn status(value: &str) -> Detector {
    Detector::StateValue("status".to_owned(), Value::Str(value.to_owned()))
}

/// The releases whose data is built in, oldest first.
pub const BUILTIN_VERSIONS: [&str; 13] = [
    "2.3.1", "2.4.0", "2.5.0", "2.5.1", "2.6.0", "2.7.0", "2.8.0", "2.9.0", "2.9.1", "2.9.2",
    "2.10.0", "2.11.0", "2.12.0",
];
/// The newest release the tables cover; a later one carries its own data, or has none.
pub const BUILTIN_THROUGH: &str = BUILTIN_VERSIONS[BUILTIN_VERSIONS.len() - 1];

pub fn has_builtin_data(version: &str) -> bool {
    BUILTIN_VERSIONS.contains(&version)
}

fn builtin_boundary(version: &str) -> Boundary {
    let (posture, signals, undetectable) = match version {
        "2.4.0" => (
            "2.4.0 added the NEEDS_REVALIDATION checkpoint status and the SUPERSEDED \
             plan-approval status; an older release reads state that ever held one as \
             permanently undecidable, and checkpoint resume wedges with no in-band escape.",
            vec![
                signal(
                    "needs-revalidation",
                    "a checkpoint status NEEDS_REVALIDATION",
                    status("NEEDS_REVALIDATION"),
                ),
                signal(
                    "superseded",
                    "a plan approval status SUPERSEDED",
                    status("SUPERSEDED"),
                ),
                signal("amendment", "a plan amendment requested", Detector::Amended),
            ],
            None,
        ),
        "2.5.0" => (
            "2.5.0 added governing version 2.2, the two implementation-review phases, the \
             implementation_review_stages ledger and a version-aware activation trailer; an \
             older release reads such an item as unknown, and answers the activation question \
             wrongly, silently.",
            vec![
                signal(
                    "governing-2.2",
                    "a work item governed by 2.2",
                    Detector::Governing("2.2".to_owned()),
                ),
                signal(
                    "implementation-review-phase",
                    "an implementation-review phase 2.5.0 added",
                    Detector::Phases(vec![
                        "AWAITING_LOCAL_IMPLEMENTATION_REVIEW".to_owned(),
                        "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW".to_owned(),
                    ]),
                ),
                signal(
                    "implementation-review-stages",
                    "an implementation_review_stages ledger",
                    keys(&["implementation_review_stages"]),
                ),
                signal("activation", "2.2 activated", Detector::Activation),
            ],
            None,
        ),
        "2.5.1" => (
            "2.5.1 widened the amendment checkpoint-id grammar to letter-suffixed ids; an older \
             release wedges an amended item that carries one, with no in-band exit.",
            vec![signal(
                "suffixed-amendment",
                "an amended work item with a letter-suffixed checkpoint id",
                Detector::SuffixedAmendment,
            )],
            None,
        ),
        "2.6.0" => (
            "2.6.0 added persisted keys an older release ignores rather than rejects, so a \
             downgraded repository silently loses 2.6.0's guarantees.",
            vec![
                signal(
                    "feedback-layout",
                    "a work item stamped feedback_layout: \"scoped\"",
                    Detector::ItemField(
                        "feedback_layout".to_owned(),
                        Value::Str("scoped".to_owned()),
                    ),
                ),
                signal(
                    "plan-review-binding",
                    "a plan_review_binding record",
                    keys(&["plan_review_binding"]),
                ),
                signal(
                    "plan-inputs",
                    "a .ai-review/<id>/plan-inputs/ directory",
                    Detector::PlanInputs,
                ),
                signal(
                    "amendment-witness",
                    "an amendment witness in the common Git directory",
                    Detector::Witnesses,
                ),
                signal(
                    "resolved-review-content-id",
                    "a resolved amendment (resolved_review_content_id)",
                    keys(&["resolved_review_content_id"]),
                ),
            ],
            None,
        ),
        "2.7.0" => (
            "2.7.0 added consumed_plan_review_content_ids and the Orchestration Protocol; an \
             older release ignores the key, shrinking the never-re-bind guarantee silently.",
            vec![signal(
                "consumed-plan-review-content-ids",
                "consumed_plan_review_content_ids",
                keys(&["consumed_plan_review_content_ids"]),
            )],
            Some("a repository driven by an orchestrator through the Orchestration Protocol"),
        ),
        "2.8.0" => (
            "2.8.0 made gates automatic by default; an older release refuses the \
             POLICY_SATISFIED approval basis, and accepts the other keys 2.8.0 adds without \
             acting on them.",
            vec![
                signal(
                    "policy-satisfied",
                    "an approval satisfied by policy",
                    Detector::StateValue(
                        "basis".to_owned(),
                        Value::Str("POLICY_SATISFIED".to_owned()),
                    ),
                ),
                signal("gate-evidence", "gate_evidence", keys(&["gate_evidence"])),
                signal("reopenings", "reopenings", keys(&["reopenings"])),
                signal(
                    "acceptance-satisfaction",
                    "acceptance_satisfaction",
                    keys(&["acceptance_satisfaction"]),
                ),
                signal(
                    "ledger-audit",
                    "ledger audit keys (verdict_sha256, run_ref, reviewer_model)",
                    keys(&["verdict_sha256", "run_ref", "reviewer_model"]),
                ),
                signal(
                    "gate-policy-adoption",
                    "gate_policy_adoption",
                    keys(&["gate_policy_adoption"]),
                ),
                signal(
                    "gate-policy-floor",
                    "gate_policy_floor",
                    keys(&["gate_policy_floor"]),
                ),
            ],
            None,
        ),
        "2.9.0" => (
            "2.9.0 keeps a retired legacy work item closed; an older release has no \
             retired-item guard, so a red pull-request fact can reopen it, silently.",
            vec![signal(
                "legacy-retirement",
                "a retired legacy work item",
                Detector::Retirement,
            )],
            None,
        ),
        _ => ("", Vec::new(), None),
    };
    Boundary {
        posture: posture.to_owned(),
        signals,
        undetectable: undetectable.map(str::to_owned),
    }
}

/// Fixes and defaults that reach only new work items or new installations.
fn builtin_new_work_only(version: &str) -> &'static [&'static str] {
    match version {
        "2.5.0" => &["Implementation review stages exist only for work items governed by 2.2."],
        "2.6.0" => &[
            "The feedback_layout: \"scoped\" stamp is written only on work items created under \
             2.6.0.",
            "The v2.4.0-001 repair reaches earlier work items through the release, not through \
             their declarations files.",
        ],
        "2.9.0" => &[
            "The 2.2 default (default_workflow_version) is for new installations; an update \
             never edits an existing WORKFLOW_CONFIG.json.",
            "The v2.6.0-003 fix covers new governing-1 implementation entries only.",
        ],
        "2.10.0" => &[
            "New work items are refused while default_workflow_version is \"2.1\"; existing \
             \"2.1\" work items, legacy adoption and a default of \"2.2\" or \"1\" are unchanged.",
        ],
        _ => &[],
    }
}

/// How a release changes the gate defaults for existing work too; "" when it does not.
fn builtin_gate_change(version: &str) -> &'static str {
    if version == "2.8.0" {
        "a repository with no GATE_POLICY.json moves from human gates to automatic ones"
    } else {
        ""
    }
}

pub fn boundary_from_block(spec: &BoundarySpec) -> Boundary {
    let detector = |spec: &DetectorSpec| {
        let key = spec.key.clone().unwrap_or_default();
        match spec.kind {
            "state-key" => Detector::StateKeys(vec![key]),
            "state-value" => Detector::StateValue(key, spec.value.clone()),
            "item-governing" => Detector::Governing(shown(&spec.value)),
            "item-phase" => Detector::Phases(spec.phases.clone()),
            // `parse_manager_block` refuses any other kind.
            _ => Detector::ItemField(key, spec.value.clone()),
        }
    };
    let signals = spec.signals.iter();
    Boundary {
        posture: spec.posture.clone(),
        signals: signals
            .map(|s| signal(&s.name, &s.label, detector(&s.detect)))
            .collect(),
        undetectable: spec.undetectable.clone(),
    }
}

/// One release's compatibility data, from the tables or its manifest.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReleaseData {
    pub boundary: Boundary,
    pub new_work_only: Vec<String>,
    pub gate_change: String,
}

/// What became of the listing of the release source.
pub const NOT_LISTED: &str = "not-listed";

/// What the report knows about releases above the built-in data, gathered by the caller.
#[derive(Clone, Debug, PartialEq)]
pub struct ReleaseMetadata {
    /// The non-built-in releases that may lie in the range.
    pub versions: Vec<String>,
    /// The block of each release whose manifest was read.
    pub blocks: BTreeMap<String, Option<ManagerBlock>>,
    /// Why a release's manifest could not be read.
    pub unreadable: BTreeMap<String, String>,
    pub catalog_incomplete: Option<String>,
    /// The strict versions the source's listing named.
    pub listed: Vec<String>,
    /// `not-listed`, `failed`, `no-listing`, `truncated` or `read`.
    pub listing: String,
}

impl Default for ReleaseMetadata {
    fn default() -> Self {
        ReleaseMetadata {
            versions: Vec::new(),
            blocks: BTreeMap::new(),
            unreadable: BTreeMap::new(),
            catalog_incomplete: None,
            listed: Vec::new(),
            listing: NOT_LISTED.to_owned(),
        }
    }
}

fn key(version: &str) -> Result<Vec<Natural>, WorkflowError> {
    version_key(&Value::Str(version.to_owned()))
}

/// `sorted(versions, key=version_key)`.
fn oldest_first<'a>(
    versions: impl IntoIterator<Item = &'a str>,
) -> Result<Vec<&'a str>, WorkflowError> {
    let keyed = versions.into_iter().map(|v| Ok((key(v)?, v)));
    let mut keyed = keyed.collect::<Result<Vec<_>, WorkflowError>>()?;
    keyed.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(keyed.into_iter().map(|(_, v)| v).collect())
}

/// `max(versions, key=version_key)`: the first of equal ones; `None` for none.
pub(super) fn newest<'a>(
    versions: impl IntoIterator<Item = &'a str>,
) -> Result<Option<&'a str>, WorkflowError> {
    let mut found: Option<(Vec<Natural>, &str)> = None;
    for version in versions {
        let key = key(version)?;
        if found.as_ref().is_none_or(|(best, _)| key > *best) {
            found = Some((key, version));
        }
    }
    Ok(found.map(|(_, v)| v))
}

impl ReleaseMetadata {
    pub fn newest_listed(&self) -> Result<Option<&str>, WorkflowError> {
        newest(self.listed.iter().map(String::as_str))
    }

    /// The listed releases whose manifest this run read.
    pub fn read_listed(&self) -> Vec<&str> {
        let listed = self.listed.iter().map(String::as_str);
        listed.filter(|v| self.blocks.contains_key(*v)).collect()
    }

    pub fn newest_read(&self) -> Result<Option<&str>, WorkflowError> {
        newest(self.read_listed())
    }

    /// The data for `version` and the items it lacks.
    pub fn data(&self, version: &str) -> (ReleaseData, Vec<&'static str>) {
        if has_builtin_data(version) {
            let notes = builtin_new_work_only(version).iter();
            let data = ReleaseData {
                boundary: builtin_boundary(version),
                new_work_only: notes.map(|n| (*n).to_owned()).collect(),
                gate_change: builtin_gate_change(version).to_owned(),
            };
            return (data, Vec::new());
        }
        let Some(Some(block)) = self.blocks.get(version) else {
            return (ReleaseData::default(), ManagerBlock::ITEMS.to_vec());
        };
        let boundary = block.downgrade_boundary.as_ref().map(boundary_from_block);
        let data = ReleaseData {
            boundary: boundary.unwrap_or_default(),
            new_work_only: block.new_work_only.clone().unwrap_or_default(),
            gate_change: block.gate_default_change.clone().unwrap_or_default(),
        };
        (data, block.missing_items())
    }

    /// The built-in releases and `versions`, oldest first.
    pub fn all_versions(&self) -> Result<Vec<&str>, WorkflowError> {
        let mut all: BTreeSet<&str> = BUILTIN_VERSIONS.into_iter().collect();
        all.extend(self.versions.iter().map(String::as_str));
        oldest_first(all)
    }
}

/// A version the report can compare: a string other than `""`, or none.
fn given(version: Option<&str>) -> Option<&str> {
    version.filter(|v| !v.is_empty())
}

/// `a < b` of release versions.
pub(super) fn older(a: &str, b: &str) -> Result<bool, WorkflowError> {
    lt(&Value::Str(a.to_owned()), &Value::Str(b.to_owned()))
}

pub(super) fn at_most(a: &str, b: &str) -> Result<bool, WorkflowError> {
    le(&Value::Str(a.to_owned()), &Value::Str(b.to_owned()))
}

/// Whether `version` is crossed: (installed, target] up, (target, installed] down.
pub fn in_range(
    version: &str,
    installed: Option<&str>,
    target: Option<&str>,
) -> Result<bool, WorkflowError> {
    let (Some(installed), Some(target)) = (given(installed), given(target)) else {
        return Ok(false);
    };
    let (low, high) = if older(installed, target)? {
        (installed, target)
    } else {
        (target, installed)
    };
    Ok(older(low, version)? && at_most(version, high)?)
}

/// Whether a report must hold data for `version`: a crossed one, or the one both ends name.
pub fn is_inspected(
    version: &str,
    installed: Option<&str>,
    target: Option<&str>,
) -> Result<bool, WorkflowError> {
    if given(installed).is_some() && installed == target {
        return Ok(Some(version) == target);
    }
    in_range(version, installed, target)
}

pub fn is_comparable(version: &str) -> bool {
    let number = |part: &str| !part.is_empty() && part.chars().all(is_decimal);
    version.split('.').all(number)
}

pub const NO_DATA_TITLE: &str = "a release carries no compatibility data";
pub const UNREADABLE_DATA_TITLE: &str = "a release's compatibility data could not be read";
pub const CATALOG_TITLE: &str = "the releases in the range could not be enumerated";
/// Findings about a release's metadata: they never withhold a write.
pub const RELEASE_COVERAGE_TITLES: [&str; 3] =
    [NO_DATA_TITLE, UNREADABLE_DATA_TITLE, CATALOG_TITLE];

/// The findings for release data the report lacks.
pub fn coverage_findings(
    installed: Option<&str>,
    target: Option<&str>,
    metadata: &ReleaseMetadata,
) -> Result<Vec<Finding>, WorkflowError> {
    let (Some(installed), Some(target)) = (given(installed), given(target)) else {
        return Ok(Vec::new());
    };
    if !is_comparable(installed) || !is_comparable(target) {
        return Ok(Vec::new());
    }
    let mut findings = Vec::new();
    let mut add = |title: &str, detail: String| {
        findings.push(Finding::new(Severity::Warning, INCOMPLETE, title, detail));
    };
    for version in metadata.all_versions()? {
        if has_builtin_data(version) || !is_inspected(version, Some(installed), Some(target))? {
            continue;
        }
        if let Some(why) = metadata.unreadable.get(version) {
            let detail = format!(
                "Workflow {version}'s manifest could not be read: {why}. Its downgrade \
                 guarantees and notes cannot be assessed."
            );
            add(UNREADABLE_DATA_TITLE, detail);
            continue;
        }
        let block = metadata.blocks.get(version).and_then(Option::as_ref);
        let (_, missing) = metadata.data(version);
        if block.is_none() || !missing.is_empty() {
            let what = match block {
                None => "its manifest carries no `manager` block".to_owned(),
                Some(_) => format!("its `manager` block lacks {}", missing.join(", ")),
            };
            let detail = format!(
                "Workflow {version} was published after this Manager and {what}; its downgrade \
                 guarantees and notes are not assessed."
            );
            add(NO_DATA_TITLE, detail);
        }
    }
    let why = metadata.catalog_incomplete.as_deref();
    if let Some(why) = why.filter(|w| !w.is_empty() && installed != target) {
        let ends = oldest_first([installed, target])?;
        let top = newest([installed, target])?.unwrap_or(installed);
        if older(BUILTIN_THROUGH, top)? {
            let detail = format!(
                "The releases between {} and {} could not be enumerated ({why}); a release in \
                 between may carry a new-work-only restriction or a downgrade posture.",
                ends[0], ends[1]
            );
            add(CATALOG_TITLE, detail);
        }
    }
    Ok(findings)
}

/// `human` or `automatic` for each gate.
pub fn gate_modes(governing: &str, human_approval: bool) -> [(&'static str, &'static str); 3] {
    ALWAYS_HUMAN_GATES.map(|(gate, always)| {
        let human = human_approval || always.contains(&governing);
        (gate, if human { "human" } else { "automatic" })
    })
}

/// The new-work-only entries of the releases in (installed, target].
pub fn new_work_only(
    installed: &str,
    target: &str,
    metadata: &ReleaseMetadata,
) -> Result<Vec<(String, String)>, WorkflowError> {
    let mut out = Vec::new();
    for version in metadata.all_versions()? {
        if older(installed, version)? && at_most(version, target)? {
            let notes = metadata.data(version).0.new_work_only;
            out.extend(notes.into_iter().map(|n| (version.to_owned(), n)));
        }
    }
    Ok(out)
}
