//! Port of `controller/protocol_decision.py`: a decision from the Workflow's own `next-action`.
//!
//! The Workflow decides, and the Controller never overrides it. A worker is launched only for a
//! known disposition, action id and worker role, and for the command that the Controller renders
//! itself. Every other answer is a gate. The one lifecycle fact that is read here is
//! [`crate::evidence::uncommitted_implementation_state`].

use std::collections::BTreeSet;
use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::git::Timeout;
use workflow_core::pyfmt::os::{path_text, py_join, py_normalize};
use workflow_core::pyfmt::py_repr_str;
use workflow_platform::process::Interrupts;

use crate::decision::{
    explain_gate_command, Action, Decision, DecisionError, HumanGate, Phase, ProtocolInfo,
};
use crate::errors::{ControllerError, ErrorKind};
use crate::evidence::{self, STATE_REL_PATH};
use crate::functional_review;
use crate::managed_repo::ManagedRepository;
use crate::protocol::{self, Digests, KNOWN_ACTION_IDS};
use crate::runtime::evidence as record;
use crate::target_state::WorkItemView;
use crate::value::Value;
use crate::workflow_contract::QueryError;

/// The dispositions that this release knows.
pub const DISPOSITIONS: [&str; 6] = [
    "automatic",
    "blocked",
    "complete",
    "external_gate",
    "human_gate",
    "validation",
];

/// The worker roles that an `automatic` action may carry.
pub const AUTOMATIC_WORKER_ROLES: [&str; 5] = [
    "applier",
    "implementer",
    "independent_reviewer",
    "planner",
    "self_reviewer",
];

/// The one worker role that a `validation` action may carry.
pub const VALIDATOR_WORKER_ROLE: &str = "validator";

/// The phases at which the committed-state gate applies.
pub const COMMITTED_STATE_PHASES: &[&str] = evidence::MILESTONE_IMPLEMENT_PHASES;

pub const UNKNOWN_DISPOSITION: &str = "workflow_unknown_disposition";
pub const UNKNOWN_ACTION: &str = "workflow_unknown_action";
pub const UNKNOWN_WORKER_ROLE: &str = "workflow_unknown_worker_role";
pub const USER_ONLY_ACTION: &str = "workflow_user_only_action";
pub const INVOCATION_MISMATCH: &str = "workflow_invocation_mismatch";
pub const UNCOMMITTED_STATE: &str = "uncommitted_implementation_state";
pub const WORKFLOW_UNHEALTHY: &str = "workflow_unhealthy";

/// One launchable action id.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProtocolAction {
    /// The command it runs, `/<command>`.
    pub command: &'static str,
    /// The routing role of its worker.
    pub route: &'static str,
    /// The fixed arguments before the work item.
    pub leading: &'static [&'static str],
    /// The disposition under which the Workflow gives it.
    pub disposition: &'static str,
}

const fn automatic(command: &'static str, route: &'static str) -> ProtocolAction {
    ProtocolAction {
        command,
        route,
        leading: &[],
        disposition: "automatic",
    }
}

const fn satisfy(route: &'static str, leading: &'static [&'static str]) -> ProtocolAction {
    ProtocolAction {
        command: "satisfy-gate",
        route,
        leading,
        disposition: "validation",
    }
}

/// The launchable action ids.
pub const PROTOCOL_ACTIONS: [(&str, ProtocolAction); 16] = [
    ("plan.start", automatic("milestone-plan", "milestone-plan")),
    ("plan.author", automatic("milestone-plan", "milestone-plan")),
    (
        "plan.apply_review",
        automatic("apply-plan-review", "apply-plan-review"),
    ),
    ("plan.review.local", automatic("review-plan", "review-plan")),
    (
        "plan.record_external",
        automatic("record-manual-plan-review", "record-manual-plan-review"),
    ),
    (
        "implementation.checkpoint",
        automatic("milestone-implement", "milestone-implement"),
    ),
    (
        "implementation.self_review",
        automatic("milestone-implement", "milestone-implement-self-review"),
    ),
    (
        "implementation.review.local",
        automatic("review-implementation", "review-implementation"),
    ),
    (
        "implementation.record_external",
        automatic(
            "record-manual-implementation-review",
            "record-manual-implementation-review",
        ),
    ),
    (
        "implementation.apply_review",
        automatic("apply-implementation-review", "apply-implementation-review"),
    ),
    (
        "functional.prepare",
        automatic("prepare-functional-review", "prepare-functional-review"),
    ),
    (
        "functional.apply_findings",
        automatic("apply-functional-review", "apply-functional-review"),
    ),
    (
        "pr.apply_review",
        automatic("apply-pr-review", "apply-pr-review"),
    ),
    ("plan.satisfy", satisfy("satisfy-gate", &["plan"])),
    (
        "implementation.satisfy",
        satisfy("satisfy-gate", &["implementation"]),
    ),
    (
        "acceptance.satisfy",
        satisfy("satisfy-gate-acceptance", &["acceptance"]),
    ),
];

/// The worker role that an action must name, where the Workflow pins one.
pub const REQUIRED_WORKER_ROLES: [(&str, &str); 1] = [("pr.apply_review", "applier")];

/// The one action that has no work item.
pub const PLAN_START: &str = "plan.start";

/// The automatic action ids of the catalogue that have no entry in [`PROTOCOL_ACTIONS`].
pub const UNLAUNCHED_AUTOMATIC_ACTION_IDS: [&str; 0] = [];

pub const DECISION_UNSTABLE: &str = "decision_unstable";
pub const NO_PROGRESS_REPEATED: &str = "no_progress_repeated";
pub const REVIEW_ROUND_CAP_REACHED: &str = "review_round_cap_reached";
/// How many decisions one step may discard as stale before it stops.
pub const MAX_DECISIONS_PER_STEP: u32 = 3;
/// The code of the record that a decision found stale just before the spawn leaves.
pub const DECISION_STALE_AT_LAUNCH: &str = "decision_stale_at_launch";

type Res<T> = Result<T, QueryError>;

/// What this module reads of the managed repository.
#[derive(Clone, Copy, Debug)]
pub struct Repo<'a> {
    pub root: &'a Path,
    /// The Workflow release and protocol version that the target was admitted under.
    pub release: Option<&'a str>,
    pub protocol_version: Option<&'a str>,
    /// The digests of the managed scripts that the target was admitted under.
    pub script_digests: Option<&'a Digests>,
}

impl<'a> From<&'a ManagedRepository> for Repo<'a> {
    fn from(found: &'a ManagedRepository) -> Self {
        let protocol = found.target_protocol.as_ref();
        Repo {
            root: &found.root,
            release: protocol.map(|p| p.release.as_str()),
            protocol_version: protocol.map(|p| p.version.as_str()),
            script_digests: found.script_digests.as_ref(),
        }
    }
}

/// What this module reads of a work item. Where a function takes an `Option` of it, `None` is
/// Python's `NoWorkItemYet`: the repository has none.
#[derive(Clone, Copy, Debug)]
pub struct Item<'a> {
    pub work_item_id: &'a str,
    pub phase: &'a str,
    /// The working tree's checkpoints, as the state holds them.
    pub checkpoints: &'a Value,
}

impl<'a> From<&'a WorkItemView> for Item<'a> {
    fn from(view: &'a WorkItemView) -> Self {
        Item {
            work_item_id: &view.work_item_id,
            phase: &view.phase,
            checkpoints: &view.checkpoints,
        }
    }
}

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn raised(class: &'static str, message: impl Into<String>) -> QueryError {
    QueryError::Raised(WorkflowError::builtin(class, message.into()))
}

fn protocol_action(action_id: &str) -> Option<&'static ProtocolAction> {
    let found = PROTOCOL_ACTIONS.iter().find(|(id, _)| *id == action_id);
    found.map(|(_, entry)| entry)
}

/// The action ids of `listed` that this release can neither launch nor knows as a gate. An
/// advisory, never a refusal.
pub fn unknown_action_ids(listed: Option<&[Value]>) -> Res<Vec<String>> {
    let mut unknown = BTreeSet::new();
    for action_id in listed.unwrap_or_default() {
        let action_id = match action_id {
            Value::Str(text) => text.clone(),
            other => other.py_repr().map_err(QueryError::Raised)?,
        };
        let known = KNOWN_ACTION_IDS.contains(&action_id)
            && !UNLAUNCHED_AUTOMATIC_ACTION_IDS.contains(&action_id.as_str());
        if !known && protocol_action(&action_id).is_none() {
            unknown.insert(action_id);
        }
    }
    Ok(unknown.into_iter().collect())
}

/// `/<command>` with its fixed arguments and the work item.
pub fn bare_invocation(action_id: &str, work_item_id: Option<&str>) -> Res<String> {
    let entry =
        protocol_action(action_id).ok_or_else(|| raised("KeyError", py_repr_str(action_id)))?;
    let mut words = vec![format!("/{}", entry.command)];
    words.extend(entry.leading.iter().map(|word| (*word).to_owned()));
    words.extend(work_item_id.map(str::to_owned));
    Ok(words.join(" "))
}

/// The worker's task: [`bare_invocation`], and `base` for `plan.start`.
pub fn rendered_command(
    action_id: &str,
    work_item_id: Option<&str>,
    base: Option<&str>,
) -> Res<String> {
    let command = bare_invocation(action_id, work_item_id)?;
    Ok(match base {
        Some(base) if action_id == PLAN_START => format!("{command} {base}"),
        _ => command,
    })
}

fn options<'a>(
    repo: &Repo<'a>,
    timeout: Option<Timeout>,
    interrupts: &'a Interrupts,
) -> protocol::Options<'a> {
    protocol::Options {
        timeout,
        expected_digests: repo.script_digests,
        interrupts,
    }
}

/// The decision for `item` from the Workflow's `next-action`. `base` is the trunk tip that
/// `/milestone-plan` gets; `advisories` are the preflight's lines.
pub fn decide(
    repo: &Repo,
    item: Option<Item>,
    base: Option<&str>,
    timeout: Option<Timeout>,
    advisories: &[String],
    interrupts: &Interrupts,
) -> Res<Decision> {
    let work_item_id = item.map(|item| item.work_item_id);
    let options = options(repo, timeout, interrupts);
    let answer = protocol::next_action(repo.root, work_item_id, None, options)?;
    from_answer(repo, item, &answer, base, advisories)
}

/// The `verify` preflight of a step: the gate when the Workflow reports the repository unhealthy,
/// and the advisory lines.
pub fn preflight(
    repo: &Repo,
    item: Option<Item>,
    timeout: Option<Timeout>,
    interrupts: &Interrupts,
) -> Res<(Option<Decision>, Vec<String>)> {
    let health = protocol::verify(repo.root, options(repo, timeout, interrupts))?;
    let warned = health.advisories();
    let line = |check: &&protocol::Check| {
        format!("verify {}: {}: {}", check.id, check.status, check.detail)
    };
    let advisories: Vec<String> = warned.iter().map(line).collect();
    if health.healthy {
        return Ok((None, advisories));
    }
    let root = shown_root(repo);
    let work_item_id = item.map(|item| item.work_item_id);
    let phase = item.map_or(Phase::NoPhase, |item| Phase::named(item.phase));
    let phase_text = phase.to_string();
    let failing: Vec<&protocol::Check> = health
        .checks
        .iter()
        .filter(|c| c.status == "fail")
        .collect();
    // Failing checks first, then the advisory ones.
    let details = failing
        .iter()
        .map(|c| format!("{}: {}", c.id, c.detail))
        .chain(
            warned
                .iter()
                .map(|c| format!("{}: warn: {}", c.id, c.detail)),
        )
        .collect::<Vec<_>>()
        .join("; ");
    let details = if details.is_empty() {
        "no check names a cause".to_owned()
    } else {
        details
    };
    let gate_item = string(work_item_id.unwrap_or_default());
    let gate = HumanGate {
        repository: root.clone(),
        work_item_id: gate_item.clone(),
        phase: phase_text.clone(),
        what_is_required: format!(
            "{WORKFLOW_UNHEALTHY}: the Workflow's verify reports the repository unhealthy ({details}); \
             nothing is launched. A failing state_valid can be transient (a planning worker interrupted \
             after routing the item and before writing its registry); installation_release_matches is \
             expected to pass on a real target, whose scripts and installation record agree. Repair the \
             failing checks it names (the `warn` checks are advisory), then re-run"
        ),
        artifact_path: None,
        safe_resume_command: explain(&root, &gate_item)?,
    };
    let mut lines = vec![format!("protocol verify ({WORKFLOW_UNHEALTHY})")];
    lines.extend(failing.iter().map(line));
    lines.extend(advisories.iter().cloned());
    let decision = Decision {
        observed_phase: phase,
        evidence: lines,
        action: None,
        automatic: false,
        gate: Some(gate),
        declined: false,
        reason: format!("{phase_text}: {WORKFLOW_UNHEALTHY}: {details}"),
        protocol: None,
        gate_code: Some(WORKFLOW_UNHEALTHY.to_owned()),
    };
    Ok((Some(decision), advisories))
}

/// [`preflight`]'s gate alone.
pub fn health_gate(
    repo: &Repo,
    item: Option<Item>,
    timeout: Option<Timeout>,
    interrupts: &Interrupts,
) -> Res<Option<Decision>> {
    Ok(preflight(repo, item, timeout, interrupts)?.0)
}

/// The unhealthy gate when [`preflight`] gives one, else [`decide`]; and the advisory lines.
pub fn decide_after_preflight(
    repo: &Repo,
    item: Option<Item>,
    base: Option<&str>,
    interrupts: &Interrupts,
) -> Res<(Decision, Vec<String>)> {
    let (gate, advisories) = preflight(repo, item, None, interrupts)?;
    if let Some(gate) = gate {
        return Ok((gate, advisories));
    }
    let decision = decide(repo, item, base, None, &advisories, interrupts)?;
    Ok((decision, advisories))
}

/// [`decide`] for an answer already received.
pub fn from_answer(
    repo: &Repo,
    item: Option<Item>,
    answer: &protocol::Decision,
    base: Option<&str>,
    advisories: &[String],
) -> Res<Decision> {
    let work_item_id = item.map(|item| item.work_item_id);
    let answered = answer.basis.as_ref().map(|b| b.work_item_id.as_str());
    if let Some(asked) = work_item_id.filter(|asked| answered != Some(*asked)) {
        // An answer for another item: never acted on.
        let shown = answered.map_or_else(|| "None".to_owned(), py_repr_str);
        return Err(invalid_answer(
            format!(
                "next-action answered for {shown}, but {} was asked",
                py_repr_str(asked)
            ),
            vec![
                ("asked", string(asked)),
                ("answered", answered.map_or(Value::None, string)),
                ("row", string(&answer.row)),
            ],
        ));
    }
    let phase = answer
        .basis
        .as_ref()
        .map_or(Phase::NoPhase, |b| Phase::named(b.phase.clone()));
    let context = Context {
        repo,
        item,
        phase,
        answer,
        advisories,
    };
    match answer.disposition.as_str() {
        "automatic" | "validation" => context.automatic(base),
        label @ ("human_gate" | "external_gate") => {
            let resume = context.resume_invocation()?;
            context.gate(gate_text(answer), label, resume, &[], None, None)
        }
        "blocked" => {
            let resume = context.resume_invocation()?;
            context.gate(blocked_text(answer), "blocked", resume, &[], None, None)
        }
        "complete" => Ok(Decision {
            observed_phase: context.phase.clone(),
            evidence: context.evidence("complete", None),
            action: None,
            automatic: false,
            gate: None,
            declined: false,
            reason: answer.reason.text.clone(),
            protocol: Some(context.info(None)),
            gate_code: None,
        }),
        other => context.blocked(
            UNKNOWN_DISPOSITION,
            &format!(
                "the Workflow answered the disposition {}, which this Controller release does not know \
                 (row {}: {}: {}); nothing is launched",
                py_repr_str(other),
                answer.row,
                answer.reason.code,
                answer.reason.text
            ),
        ),
    }
}

fn invalid_answer(message: String, more: Vec<(&str, Value)>) -> QueryError {
    let mut items = vec![("reason", string("protocol_decision_invalid"))];
    items.extend(more);
    ControllerError::new(ErrorKind::WorkflowProtocolFailedError, message)
        .with_evidence(record(items))
        .into()
}

fn shown_root(repo: &Repo) -> String {
    path_text(&py_normalize(repo.root))
}

fn explain(root: &str, work_item_id: &Value) -> Res<String> {
    explain_gate_command(root, work_item_id).map_err(|error| match error {
        DecisionError::Refused(error) => QueryError::Refused(error),
        DecisionError::Raised(error) => QueryError::Raised(error),
    })
}

/// A text that Python takes as true: present and not empty.
fn given(text: &Option<String>) -> Option<&str> {
    text.as_deref().filter(|text| !text.is_empty())
}

fn alternatives_text(answer: &protocol::Decision) -> String {
    let shown: Vec<String> = answer
        .alternatives
        .iter()
        .map(|alt| match given(&alt.invocation) {
            Some(invocation) => format!("{} ({invocation})", alt.id),
            None => alt.id.clone(),
        })
        .collect();
    if shown.is_empty() {
        return String::new();
    }
    format!("; alternatives: {}", shown.join(", "))
}

fn remedy_text(answer: &protocol::Decision) -> String {
    given(&answer.reason.remedy).map_or_else(String::new, |remedy| format!("; remedy: {remedy}"))
}

fn gate_text(answer: &protocol::Decision) -> String {
    let action = answer.action.as_ref().map_or_else(String::new, |action| {
        let invocation = given(&action.invocation)
            .map_or_else(String::new, |invocation| format!(" ({invocation})"));
        format!("; action: {}{invocation}", action.id)
    });
    let satisfied =
        given(&answer.satisfied_by).map_or_else(String::new, |by| format!("; satisfied by: {by}"));
    format!(
        "{}{}{action}{satisfied}{}",
        answer.reason.text,
        remedy_text(answer),
        alternatives_text(answer)
    )
}

fn blocked_text(answer: &protocol::Decision) -> String {
    format!(
        "{}: {}{}{}",
        answer.reason.code,
        answer.reason.text,
        remedy_text(answer),
        alternatives_text(answer)
    )
}

/// One answer's context.
struct Context<'a> {
    repo: &'a Repo<'a>,
    item: Option<Item<'a>>,
    phase: Phase,
    answer: &'a protocol::Decision,
    advisories: &'a [String],
}

impl Context<'_> {
    fn work_item_id(&self) -> Option<&str> {
        self.item.map(|item| item.work_item_id)
    }

    /// `work_item_id or ""`, as a gate holds it.
    fn gate_item(&self) -> Value {
        string(self.work_item_id().unwrap_or_default())
    }

    fn explain(&self) -> Res<String> {
        explain(&shown_root(self.repo), &self.gate_item())
    }

    /// The gate's next command: the action's own invocation, else the first alternative's, else
    /// `explain`. It is shown, never run.
    fn resume_invocation(&self) -> Res<String> {
        let actions = self.answer.action.iter().chain(&self.answer.alternatives);
        match actions.filter_map(|a| given(&a.invocation)).next() {
            Some(invocation) => Ok(invocation.to_owned()),
            None => self.explain(),
        }
    }

    fn evidence(&self, label: &str, action_id: Option<&str>) -> Vec<String> {
        let mut lines = vec![format!(
            "protocol row {}: {} ({label})",
            self.answer.row, self.answer.reason.code
        )];
        lines.extend(action_id.map(|id| format!("protocol action: {id}")));
        lines.extend_from_slice(self.advisories);
        lines
    }

    fn info(&self, route: Option<&str>) -> ProtocolInfo {
        let answer = self.answer;
        let action = answer.action.as_ref();
        let basis = answer.basis.as_ref();
        ProtocolInfo {
            document: answer.raw.clone(),
            row: answer.row.clone(),
            disposition: answer.disposition.clone(),
            action_id: action.map(|a| a.id.clone()),
            arguments: action.map_or_else(Vec::new, |a| a.arguments.clone()),
            state_identity: basis.map(|b| b.state_identity.clone()),
            phase: basis.map(|b| b.phase.clone()),
            route: route.map(str::to_owned),
            alternatives: answer
                .alternatives
                .iter()
                .filter_map(|alt| given(&alt.invocation).map(str::to_owned))
                .collect(),
            release: self.repo.release.map(str::to_owned),
            protocol_version: self.repo.protocol_version.map(str::to_owned),
            script_digests: self
                .repo
                .script_digests
                .map(|digests| digests.clone().into_iter().collect()),
        }
    }

    fn gate(
        &self,
        what: String,
        label: &str,
        resume: String,
        extra_evidence: &[String],
        artifact_path: Option<String>,
        gate_code: Option<&str>,
    ) -> Res<Decision> {
        let phase_text = self.phase.to_string();
        let mut lines = self.evidence(label, None);
        lines.extend_from_slice(extra_evidence);
        Ok(Decision {
            observed_phase: self.phase.clone(),
            evidence: lines,
            action: None,
            automatic: false,
            gate: Some(HumanGate {
                repository: shown_root(self.repo),
                work_item_id: self.gate_item(),
                phase: phase_text.clone(),
                what_is_required: what,
                artifact_path,
                safe_resume_command: resume,
            }),
            declined: false,
            reason: format!(
                "{phase_text}: {}: {}",
                self.answer.reason.code, self.answer.reason.text
            ),
            protocol: Some(self.info(None)),
            gate_code: gate_code.map(str::to_owned),
        })
    }

    fn blocked(&self, code: &str, text: &str) -> Res<Decision> {
        let resume = self.explain()?;
        let what = format!("{code}: {text}");
        self.gate(what, code, resume, &[], None, Some(code))
    }

    fn automatic(&self, base: Option<&str>) -> Res<Decision> {
        let answer = self.answer;
        let row = &answer.row;
        let Some(action) = &answer.action else {
            let text = format!("row {row} is automatic but names no action; nothing is launched");
            return self.blocked(UNKNOWN_ACTION, &text);
        };
        let id = action.id.as_str();
        let shown_id = py_repr_str(id);
        if action.worker.user_only {
            let text = format!(
                "row {row} is automatic but its action {shown_id} is user-only; the Controller never \
                 launches a user-only action"
            );
            return self.blocked(USER_ONLY_ACTION, &text);
        }
        let Some(entry) = protocol_action(id) else {
            let text = format!(
                "the Workflow's next action is {shown_id}, which this Controller release has no command for \
                 (row {row}); a later Workflow minor may add actions, and one that becomes next stops here"
            );
            return self.blocked(UNKNOWN_ACTION, &text);
        };
        if entry.disposition != answer.disposition {
            let text = format!(
                "the Workflow answered {shown_id} under the disposition {}, but this Controller release \
                 launches it only under {} (row {row}); nothing is launched",
                py_repr_str(&answer.disposition),
                py_repr_str(entry.disposition)
            );
            return self.blocked(UNKNOWN_ACTION, &text);
        }
        let role = action.worker.role.as_str();
        let required = REQUIRED_WORKER_ROLES.iter().find(|(known, _)| *known == id);
        let allowed = match required {
            Some((_, required)) => role == *required,
            None if entry.disposition == "validation" => role == VALIDATOR_WORKER_ROLE,
            None => AUTOMATIC_WORKER_ROLES.contains(&role),
        };
        if !allowed {
            let text = format!(
                "the action {shown_id} names the worker role {}, which this Controller release does not know \
                 how to launch (row {row}); nothing is launched",
                py_repr_str(role)
            );
            return self.blocked(UNKNOWN_WORKER_ROLE, &text);
        }
        // `plan.start` has no work item; every other action must name the one asked for.
        let expected = self.work_item_id().filter(|_| id != PLAN_START);
        let argument = action
            .arguments
            .iter()
            .find(|(key, _)| key == "work_item_id")
            .map(|(_, value)| value.as_str());
        if id != PLAN_START && (expected.is_none() || argument != expected) {
            let shown = |text: Option<&str>| text.map_or_else(|| "None".to_owned(), py_repr_str);
            let value = |text: Option<&str>| text.map_or(Value::None, string);
            return Err(invalid_answer(
                format!(
                    "the action {shown_id} names the work item {}, but {} was asked",
                    shown(argument),
                    shown(expected)
                ),
                vec![
                    ("action", string(id)),
                    ("argument", value(argument)),
                    ("asked", value(expected)),
                    ("row", string(row)),
                ],
            ));
        }
        let rendering = bare_invocation(id, expected)?;
        if action.invocation.as_deref() != Some(rendering.as_str()) {
            let invocation = action.invocation.as_deref();
            let text = format!(
                "the Workflow's invocation text {} for {shown_id} differs from the command this Controller \
                 renders, {}, under Workflow release {}; the Workflow's reconcile would refuse the decision, \
                 so no worker is launched. This is a Workflow release defect to report, not a command to run",
                invocation.map_or_else(|| "None".to_owned(), py_repr_str),
                py_repr_str(&rendering),
                self.repo.release.unwrap_or("None")
            );
            return self.blocked(INVOCATION_MISMATCH, &text);
        }
        if let Some(gate) = self.committed_state_gate()? {
            return Ok(gate);
        }
        let command = rendered_command(id, expected, base)?;
        // The checklist writer is told the tester's sandbox limits.
        let task_addendum =
            (id == "functional.prepare").then(functional_review::sandbox_limits_note);
        Ok(Decision {
            observed_phase: self.phase.clone(),
            evidence: self.evidence(entry.disposition, Some(id)),
            action: Some(Action {
                command,
                task_addendum,
            }),
            automatic: true,
            gate: None,
            declined: false,
            reason: answer.reason.text.clone(),
            protocol: Some(self.info(Some(entry.route))),
            gate_code: None,
        })
    }

    fn committed_state_gate(&self) -> Res<Option<Decision>> {
        match &self.phase {
            Phase::Named(name) if COMMITTED_STATE_PHASES.contains(&name.as_ref()) => {}
            _ => return Ok(None),
        }
        // As in Python, where the sentinel for "no work item" has no such attribute.
        let Some(item) = self.item else {
            return Err(raised(
                "AttributeError",
                "'_NoWorkItemYetType' object has no attribute 'work_item_id'",
            ));
        };
        let root = &py_normalize(self.repo.root);
        let facts = evidence::uncommitted_implementation_state(
            root,
            item.work_item_id,
            item.phase,
            item.checkpoints,
        )
        .map_err(QueryError::Raised)?;
        if facts.is_empty() {
            return Ok(None);
        }
        let what = format!(
            "the working tree's {STATE_REL_PATH} records state that HEAD does not durably record: {}. \
             /milestone-implement commits a checkpoint completion together with its checkpoint and the \
             SELF_REVIEWING_IMPLEMENTATION transition in a state-only commit, so this is an interrupted or \
             defective run, and no worker is launched on top of it. A human reconciles the working tree with \
             HEAD first",
            facts.join("; ")
        );
        let resume = self.explain()?;
        let artifact = path_text(&py_join(root, Path::new(STATE_REL_PATH)));
        self.gate(
            what,
            UNCOMMITTED_STATE,
            resume,
            &facts,
            Some(artifact),
            None,
        )
        .map(Some)
    }
}

// ---------------------------------------------------------------------------
// The currency check.
// ---------------------------------------------------------------------------

/// The result of one currency check.
#[derive(Clone, Debug)]
pub struct Currency {
    /// The decision is still the Workflow's answer.
    pub current: bool,
    /// `stale_decision`, `answer_changed` or `work_items_changed`.
    pub reason: Option<&'static str>,
    /// The second answer, when one came back.
    pub answer: Option<protocol::Decision>,
}

impl Currency {
    pub fn evidence(&self) -> Value {
        let answer = self.answer.as_ref();
        let optional = |text: Option<&str>| text.map_or(Value::None, string);
        Value::Dict(record(vec![
            ("reason", optional(self.reason)),
            ("row", optional(answer.map(|a| a.row.as_str()))),
            (
                "action_id",
                optional(
                    answer
                        .and_then(|a| a.action.as_ref())
                        .map(|a| a.id.as_str()),
                ),
            ),
            (
                "state_identity",
                optional(
                    answer
                        .and_then(|a| a.basis.as_ref())
                        .map(|b| b.state_identity.as_str()),
                ),
            ),
        ]))
    }
}

/// Whether `answer` disagrees with the stored decision on row, disposition, action id or
/// arguments.
fn differs(info: &ProtocolInfo, answer: &protocol::Decision) -> bool {
    let action = answer.action.as_ref();
    if answer.row != info.row
        || answer.disposition != info.disposition
        || action.map(|a| a.id.as_str()) != info.action_id.as_deref()
    {
        return true;
    }
    // Two dicts: the order of the arguments does not count.
    let sorted = |arguments: &[(String, String)]| {
        let mut arguments = arguments.to_vec();
        arguments.sort();
        arguments
    };
    action.is_some_and(|a| sorted(&a.arguments) != sorted(&info.arguments))
}

/// `tuple(snapshot.get("work_item_ids") or ())`
pub(crate) fn snapshot_ids(snapshot: &Value) -> Res<Vec<Value>> {
    if !matches!(snapshot, Value::Dict(_)) {
        let message = format!("'{}' object has no attribute 'get'", snapshot.type_name());
        return Err(raised("AttributeError", message));
    }
    let ids = snapshot.get("work_item_ids").filter(|ids| ids.truthy());
    Ok(match ids {
        None => Vec::new(),
        Some(Value::List(items)) => items.clone(),
        Some(Value::Str(chars)) => chars.chars().map(|c| string(c.to_string())).collect(),
        Some(Value::Dict(items)) => items.iter().map(|(key, _)| string(key)).collect(),
        Some(other) => {
            let message = format!("'{}' object is not iterable", other.type_name());
            return Err(raised("TypeError", message));
        }
    })
}

/// Whether the decision, as received, is still what the Workflow answers. With a state identity,
/// `next-action` must take it and answer the same; without one (`plan.start`), the answer and the
/// ids of the work items must be the same. Last, the scripts are read once more: the answer took time,
/// and a script that changed meanwhile is a `WorkflowReleaseChangedError`.
pub fn check_currency(
    repo: &Repo,
    decision: &Decision,
    timeout: Option<Timeout>,
    interrupts: &Interrupts,
) -> Res<Currency> {
    let Some(info) = &decision.protocol else {
        return Err(raised(
            "ValueError",
            "check_currency needs a protocol decision",
        ));
    };
    let checked = |current, reason, answer| Currency {
        current,
        reason,
        answer,
    };
    let basis = info
        .document
        .get("basis")
        .filter(|basis| matches!(basis, Value::Dict(_)));
    let (Some(identity), Some(basis)) = (&info.state_identity, basis) else {
        let options = options(repo, timeout, interrupts);
        let answer = protocol::next_action(repo.root, None, None, options)?;
        let answered = snapshot_ids(&answer.snapshot)?;
        let empty = Value::Dict(Vec::new());
        let stored = info.document.get("snapshot").filter(|s| s.truthy());
        if answered != snapshot_ids(stored.unwrap_or(&empty))? {
            return Ok(checked(false, Some("work_items_changed"), Some(answer)));
        }
        if differs(info, &answer) {
            return Ok(checked(false, Some("answer_changed"), Some(answer)));
        }
        require_admitted_scripts(repo)?;
        return Ok(checked(true, None, Some(answer)));
    };
    let work_item_id = match basis.get("work_item_id") {
        Some(Value::Str(id)) => Some(id.as_str()),
        Some(Value::None) => None,
        Some(other) => {
            let message = format!(
                "expected str, bytes or os.PathLike object, not {}",
                other.type_name()
            );
            return Err(raised("TypeError", message));
        }
        None => return Err(raised("KeyError", "'work_item_id'")),
    };
    let options = options(repo, timeout, interrupts);
    let answer = match protocol::next_action(repo.root, work_item_id, Some(identity), options) {
        Ok(answer) => answer,
        Err(QueryError::Refused(error)) if is_stale(&error) => {
            return Ok(checked(false, Some("stale_decision"), None));
        }
        Err(error) => return Err(error),
    };
    if differs(info, &answer) {
        return Ok(checked(false, Some("answer_changed"), Some(answer)));
    }
    require_admitted_scripts(repo)?;
    Ok(checked(true, None, Some(answer)))
}

fn require_admitted_scripts(repo: &Repo) -> Res<()> {
    match repo.script_digests {
        Some(admitted) => protocol::require_digests(repo.root, admitted),
        None => Ok(()),
    }
}

/// A protocol refusal with the code `stale_decision`.
pub(crate) fn is_stale(error: &ControllerError) -> bool {
    let refusal = error.evidence.iter().find(|(key, _)| key == "refusal");
    let code = refusal.and_then(|(_, refusal)| refusal.get("code"));
    error.kind.is_a(ErrorKind::WorkflowProtocolRefusedError)
        && matches!(code, Some(Value::Str(code)) if code == "stale_decision")
}

/// A blocked gate over `decision`'s own answer: `code` and `text` are the Controller's, the rest
/// is the Workflow's.
pub fn gate_for(
    repo: &Repo,
    item: Option<Item>,
    decision: &Decision,
    code: &str,
    text: &str,
    advisories: &[String],
) -> Res<Decision> {
    let Some(info) = &decision.protocol else {
        return Err(raised(
            "AttributeError",
            "'NoneType' object has no attribute 'document'",
        ));
    };
    let answer = protocol::parse_decision(&info.document)?;
    let context = Context {
        repo,
        item,
        phase: decision.observed_phase.clone(),
        answer: &answer,
        advisories,
    };
    context.blocked(code, text)
}
