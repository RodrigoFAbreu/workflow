//! The gate of a job whose files came back but whose review bundle the Controller could not make again.

use std::path::Path;

use workflow_core::pyfmt::os::{path_text, py_normalize};
use workflow_core::pyfmt::py_repr_str;
use workflow_platform::process::Interrupts;

use super::record::{human_gate_dict, optional, protocol_gate_block};
use super::resolution::required;
use super::{current_head, dict, get, python_error, string, Fields, JobError, Result};
use super::{STATUS_FAILED, STATUS_GATE_BLOCKED};
use crate::codex_carry::{CarryError, CarryStop, ROLES};
use crate::codex_worker_tree::CodexTreeError;
use crate::decision::{explain_gate_command, Decision, Phase, ProtocolInfo};
use crate::generator_run::{Cause, GeneratorError, Stage};
use crate::protocol_decision::{gate_for, Repo};
use crate::review_recorder;
use crate::routing::{
    APPLY_IMPLEMENTATION_REVIEW, APPLY_PLAN_REVIEW, MILESTONE_IMPLEMENT_SELF_REVIEW,
};
use crate::target_state;
use crate::usage::index;
use crate::value::Value;
use crate::workflow_contract::set;

/// The `code` of a job that stopped at this gate. It is the Controller's own, not one of a refused carry.
pub const CARRY_BUNDLE_GATE_CODE: &str = "carry_bundle_regeneration_pending";

const LANDING_TOUCHED_EXPOSURE: &str =
    ". The generator is not the only thing that runs the landed `scripts/`: `explain` and every later Controller \
     step also run the Workflow's queries over them, checked only against the committed \
     `.workflow-manager/installation.json`, which the landing can edit together with a script. Restore or verify \
     `scripts/` and `.workflow-manager/` before running any Controller step, `explain` included";

/// Whether the worker of a role lands commits; the plan role only changes files.
pub fn lands_commits(role: &str) -> bool {
    let found = ROLES.iter().find(|(name, _)| *name == role);
    found.is_some_and(|(_, stage)| *stage == review_recorder::Stage::Implementation)
}

/// What the generator makes the bundle of a role for.
pub(super) fn generator_stage(role: &str) -> Result<Stage> {
    match role {
        APPLY_PLAN_REVIEW => Ok(Stage::Plan),
        APPLY_IMPLEMENTATION_REVIEW => Ok(Stage::PostFix),
        MILESTONE_IMPLEMENT_SELF_REVIEW => Ok(Stage::Implementation),
        other => Err(python_error("KeyError", py_repr_str(other))),
    }
}

/// `str(value[key])`
pub(super) fn text_of(value: &Value, key: &str) -> Result<String> {
    let found = index(value, key).map_err(JobError::Raised)?;
    found.py_str().map_err(JobError::Raised)
}

/// `{**value}`
pub(super) fn unpacked(value: &Value) -> Result<Vec<(String, Value)>> {
    match value {
        Value::Dict(items) => Ok(items.clone()),
        other => {
            let message = format!("'{}' object is not a mapping", other.type_name());
            Err(python_error("TypeError", message))
        }
    }
}

/// `(record.get(key) or {}).get(field)`
pub(super) fn below<'a>(record: &'a Value, key: &str, field: &str) -> Result<&'a Value> {
    let block = get(record, key)?;
    if block.truthy() {
        get(block, field)
    } else {
        Ok(&Value::None)
    }
}

pub(super) fn field<'a>(fields: &'a Fields, key: &str) -> &'a Value {
    let found = fields.iter().find(|(name, _)| name == key);
    found.map_or(&Value::None, |(_, value)| value)
}

/// Why no trusted bundle was made.
#[derive(Clone, Debug)]
pub(super) struct NotMade {
    pub cause: Cause,
    pub detail: String,
}

impl NotMade {
    pub fn items(&self) -> Vec<(&'static str, Value)> {
        vec![
            ("cause", string(self.cause.name())),
            ("detail", string(self.detail.as_str())),
        ]
    }
}

/// The commits that a gate names.
struct Range<'a> {
    base: &'a Value,
    head: Option<&'a str>,
}

/// What the person has to do in the managed repository, in order. The generator runs `scripts/`, so for a
/// role that lands commits the first step is to read them.
fn gate_text(
    role: &str,
    work_item_id: &str,
    base_commit: &Value,
    resume: &str,
    range: &Range,
    why: &NotMade,
) -> Result<String> {
    let base = match base_commit.truthy() {
        true => base_commit.py_str().map_err(JobError::Raised)?,
        false => "<the item's base_commit>".to_owned(),
    };
    let stage = generator_stage(role)?;
    let mut steps = vec![
        format!(
            "run `scripts/prepare-ai-review.sh {base} {} {work_item_id}`",
            stage.name()
        ),
        format!("take the next step: `{resume}`"),
    ];
    let lead = if stage == Stage::Plan {
        "the carried-out plan, registry and review inputs are in the managed repository"
    } else {
        let read = format!(
            "read the landed range first: `git log -p {}..{}`, because the generator executes `scripts/` and any \
             module the landing added to its import path",
            range.base.py_str().map_err(JobError::Raised)?,
            range.head.unwrap_or("None")
        );
        steps.insert(0, read);
        "the worker's commits landed and its review inputs are carried out"
    };
    let steps = steps.iter().enumerate();
    let steps: Vec<String> = steps
        .map(|(index, step)| format!("({}) {step}", index + 1))
        .collect();
    let exposure = match why.cause {
        Cause::LandingTouched => LANDING_TOUCHED_EXPOSURE,
        _ => "",
    };
    Ok(format!(
        "{lead}, but the Controller did not regenerate the bundle ({}: {}). In the managed repository, in order: \
         {}{exposure}",
        why.cause.name(),
        why.detail,
        steps.join("; ")
    ))
}

/// A decision with nothing but the Workflow's answer that the job was started from and the phase that the
/// gate is at: all that [`gate_for`] reads. `None` when the record has no answer.
fn decided(record: &Value, phase: &Value) -> Result<Option<Decision>> {
    let document = match record.get("protocol").and_then(|it| it.get("decision")) {
        Some(document @ Value::Dict(_)) => document.clone(),
        _ => return Ok(None),
    };
    Ok(Some(Decision {
        observed_phase: Phase::named(phase.py_str().map_err(JobError::Raised)?),
        evidence: Vec::new(),
        action: None,
        automatic: false,
        gate: None,
        declined: false,
        reason: String::new(),
        protocol: Some(ProtocolInfo {
            document,
            row: String::new(),
            disposition: String::new(),
            action_id: None,
            arguments: Vec::new(),
            state_identity: None,
            phase: None,
            route: None,
            alternatives: Vec::new(),
            release: None,
            protocol_version: None,
            script_digests: None,
        }),
        gate_code: None,
    }))
}

/// The gate itself, and the head of the landed commits, which the plan role has none of.
fn make_gate(
    decision: &Decision,
    record: &Value,
    root: &Path,
    why: &NotMade,
    interrupts: &Interrupts,
) -> Result<(Decision, Option<String>)> {
    let work_item_id = text_of(record, "work_item_id")?;
    let block = required(record, "codex_carry")?;
    let snapshot = target_state::read(root)?;
    let item = target_state::select_work_item(&snapshot, Some(&work_item_id))?;
    let role = text_of(block, "role")?;
    let head = match lands_commits(&role) {
        true => current_head(root, interrupts)?,
        false => None,
    };
    let shown_root = path_text(&py_normalize(root));
    let resume = explain_gate_command(&shown_root, &string(work_item_id.as_str()))?;
    let range = Range {
        base: block.get("base_commit").unwrap_or(&Value::None),
        head: head.as_deref(),
    };
    let base_commit = item.map_or(&Value::None, |item| &item.base_commit);
    let text = gate_text(&role, &work_item_id, base_commit, &resume, &range, why)?;
    let repo = Repo {
        root,
        release: None,
        protocol_version: None,
        script_digests: None,
    };
    let item = item.map(Into::into);
    let gate = gate_for(&repo, item, decision, CARRY_BUNDLE_GATE_CODE, &text, &[])?;
    Ok((gate, head))
}

/// `fields`, the end of a job, ended at the gate instead. The Workflow's answer stays in `protocol`. `None`
/// when no gate can be made, also because the state of the target cannot be read: the caller then ends the
/// job as failed.
pub(super) fn gate_fields(
    fields: &Fields,
    record: &Value,
    root: &Path,
    why: &NotMade,
    interrupts: &Interrupts,
) -> Result<Option<Fields>> {
    let Some(decision) = decided(record, field(fields, "observed_phase_after"))? else {
        return Ok(None);
    };
    let (gate, head) = match make_gate(&decision, record, root, why, interrupts) {
        Ok(made) => made,
        Err(JobError::Refused(_)) => return Ok(None),
        Err(error) => return Err(error),
    };
    let base = record
        .get("codex_carry")
        .and_then(|it| it.get("base_commit"));
    let reconcile = field(fields, "protocol").get("reconcile");
    let class = reconcile.and_then(|reconcile| reconcile.get("class"));
    let evidence = dict(vec![
        ("code", string(CARRY_BUNDLE_GATE_CODE)),
        ("reconcile_class", class.cloned().unwrap_or(Value::None)),
        ("carry_base", base.cloned().unwrap_or(Value::None)),
        ("landed_head", optional(head.as_deref())),
        ("regeneration", dict(why.items())),
    ]);
    let mut ended = fields.clone();
    ended.retain(|(key, _)| key != "reconciliation_evidence");
    set(&mut ended, "status", string(STATUS_GATE_BLOCKED));
    set(&mut ended, "transition_verified", Value::Bool(false));
    let pending = gate.gate.as_ref().map_or(Value::None, human_gate_dict);
    set(&mut ended, "human_gate_pending", pending);
    set(&mut ended, "reconciliation_evidence", evidence);
    if let Some(block) = protocol_gate_block(&gate) {
        set(&mut ended, "protocol_gate", block);
    }
    Ok(Some(ended))
}

/// The `regeneration` block of a run that was refused; `more` is what the generator printed.
pub(super) fn refused_block(stage: Stage, why: &NotMade, more: Vec<(&str, Value)>) -> Value {
    let mut block = vec![
        ("stage", string("refused")),
        ("argument", string(stage.name())),
    ];
    block.extend(why.items());
    block.extend(more);
    dict(block)
}

/// The fields of a job that failed before the Workflow was asked.
pub(super) fn unasked(record: &Value) -> Result<Fields> {
    let phase = below(record, "pre_state", "phase")?;
    let phase = phase.py_str().map_err(JobError::Raised)?;
    let mut protocol = match get(record, "protocol")? {
        block if block.truthy() => unpacked(block)?,
        _ => Vec::new(),
    };
    set(&mut protocol, "reconcile", Value::None);
    Ok(crate::runtime::evidence(vec![
        ("status", string(STATUS_FAILED)),
        ("transition_verified", Value::Bool(false)),
        ("observed_phase_after", Value::Str(phase)),
        ("protocol", Value::Dict(protocol)),
    ]))
}

/// What a refusal says; any other error goes on.
pub(super) fn generator_stop(error: GeneratorError) -> Result<NotMade> {
    match error {
        GeneratorError::Refused(refusal) => Ok(NotMade {
            cause: refusal.cause,
            detail: refusal.detail,
        }),
        GeneratorError::Raised(error) => Err(error.into()),
        GeneratorError::Interrupted => Err(JobError::Interrupted),
    }
}

/// What a function of the carry raises, as what a job raises.
pub(super) fn carry_stop(stop: CarryStop) -> JobError {
    match stop {
        CarryStop::Refused(error) => python_error(CarryError::CODE, error.message),
        CarryStop::NoClone(error) => python_error(CodexTreeError::CODE, error.message),
        CarryStop::Raised(error) => error.into(),
        CarryStop::Interrupted => JobError::Interrupted,
    }
}

#[cfg(test)]
mod tests {
    use super::CARRY_BUNDLE_GATE_CODE;
    use crate::codex_carry::CAUSES;

    #[test]
    fn the_gate_is_no_cause_of_a_refused_carry() {
        assert!(CAUSES
            .iter()
            .all(|cause| cause.name() != CARRY_BUNDLE_GATE_CODE));
    }
}
