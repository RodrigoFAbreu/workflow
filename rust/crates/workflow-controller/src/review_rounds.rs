//! Port of `controller/review_rounds.py`: which review round an item is in, and the caps on rounds.

use crate::pynum::Num;
use crate::value::Value;
use std::cmp::Ordering;
use workflow_core::errors::WorkflowError;

/// Default legacy review cap.
pub const DEFAULT_REVIEW_ROUND_CAP: i64 = 4;

/// Default local review cap.
pub const DEFAULT_LOCAL_ROUND_CAP: i64 = 6;

/// Default external review cap.
pub const DEFAULT_EXTERNAL_ROUND_CAP: i64 = 4;

/// Local cap identifier.
pub const CAP_LOCAL: &str = "local";

/// External cap identifier.
pub const CAP_EXTERNAL: &str = "external";

/// Plan stage identifier.
pub const STAGE_PLAN: &str = "plan";

/// Implementation stage identifier.
pub const STAGE_IMPLEMENTATION: &str = "implementation";

/// Functional stage identifier.
pub const STAGE_FUNCTIONAL: &str = "functional";

/// Identifier for an unknown stage.
pub const STAGE_NONE: &str = "none";

/// Count supplied by the Workflow.
pub const SOURCE_WORKFLOW: &str = "workflow";

/// Count reconstructed from jobs.
pub const SOURCE_JOBS: &str = "jobs";

/// Protocol action identifiers and their stages.
pub const STAGE_OF_ACTION: &[(&str, &str)] = &[
    ("plan.start", STAGE_PLAN),
    ("plan.author", STAGE_PLAN),
    ("plan.apply_review", STAGE_PLAN),
    ("plan.review.local", STAGE_PLAN),
    ("plan.review.external", STAGE_PLAN),
    ("plan.record_external", STAGE_PLAN),
    ("plan.satisfy", STAGE_PLAN),
    ("implementation.checkpoint", STAGE_IMPLEMENTATION),
    ("implementation.self_review", STAGE_IMPLEMENTATION),
    ("implementation.review.local", STAGE_IMPLEMENTATION),
    ("implementation.review.external", STAGE_IMPLEMENTATION),
    ("implementation.record_external", STAGE_IMPLEMENTATION),
    ("implementation.apply_review", STAGE_IMPLEMENTATION),
    ("implementation.satisfy", STAGE_IMPLEMENTATION),
    ("functional.prepare", STAGE_FUNCTIONAL),
    ("functional.apply_findings", STAGE_FUNCTIONAL),
];

/// Actions that open another review round.
pub const APPLY_ACTIONS: &[&str] = &["implementation.apply_review", "plan.apply_review"];

/// Actions that perform a local review.
pub const LOCAL_REVIEW_ACTIONS: &[&str] = &["implementation.review.local", "plan.review.local"];

/// Actions guarded by the legacy cap.
pub const CAPPED_ACTIONS: &[&str] = &[
    "implementation.apply_review",
    "implementation.review.local",
    "plan.apply_review",
    "plan.review.local",
];

/// Actions that perform an external review.
pub const EXTERNAL_REVIEW_ACTIONS: &[&str] =
    &["implementation.review.external", "plan.review.external"];

/// Phases that show a published plan revision.
pub const PLAN_REVIEW_READY_PHASES: &[&str] = &[
    "AWAITING_LOCAL_PLAN_REVIEW",
    "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW",
    "AWAITING_PLAN_APPROVAL",
];

/// Single-stage items publish their plan for external review.
const _LEGACY_PLAN_REVIEW_READY_PHASE: &str = "AWAITING_EXTERNAL_PLAN_REVIEW";

/// This version uses single-stage review.
const _LEGACY_VERSION: &str = "1";

/// A blocked job supplies no round evidence.
const _GATE_BLOCKED: &str = "GATE_BLOCKED";

fn text(value: &Value) -> Result<String, WorkflowError> {
    match value {
        Value::Str(s) => Ok(s.clone()),
        _ => value.py_repr(),
    }
}

fn get<'a>(v: &'a Value, key: &str) -> &'a Value {
    v.get(key).unwrap_or(&Value::None)
}

fn int(v: &Value) -> Option<Num> {
    if let Value::Int(n) = v {
        Some(Num::Int(n.clone()))
    } else {
        None
    }
}

fn cmp(a: &Num, b: &Num) -> Ordering {
    a.compare(b).unwrap_or(Ordering::Equal)
}

fn is(v: &Value, s: &str) -> bool {
    matches!(v, Value::Str(x) if x == s)
}

/// Find the stage associated with a protocol action.
pub fn stage_of(action_id: Option<&str>) -> &'static str {
    STAGE_OF_ACTION
        .iter()
        .find(|(a, _)| Some(*a) == action_id)
        .map_or(STAGE_NONE, |(_, s)| *s)
}

/// Build the stable oldest-first key for a job record.
pub fn record_key(record: &Value) -> Result<(String, Num, String), WorkflowError> {
    Ok((
        text(get(record, "created_at"))?,
        int(get(get(record, "protocol"), "decided_ns")).unwrap_or_else(|| Num::from(0)),
        text(get(record, "job_id"))?,
    ))
}

/// Select a matching job's pre-state unless the gate blocked it.
pub fn counted_pre_state<'a>(
    record: &'a Value,
    target_repo: &Value,
    work_item_id: &Value,
) -> Option<&'a Value> {
    if !matches!(record, Value::Dict(_))
        || get(record, "target_repo") != target_repo
        || get(record, "work_item_id") != work_item_id
        || is(get(record, "status"), _GATE_BLOCKED)
    {
        return None;
    }
    let pre = get(record, "pre_state");
    if matches!(pre, Value::Dict(_)) {
        Some(pre)
    } else {
        None
    }
}

/// Read a positive integer round supplied by the Workflow.
pub fn stored_round<'a>(snapshot: &'a Value, stage: &str) -> Option<&'a Value> {
    let value = get(get(snapshot, "review_round"), stage);
    int(value)
        .filter(|n| cmp(n, &Num::from(1)) != Ordering::Less)
        .map(|_| value)
}

/// Treat list and dict phases as unready where Python set membership raises `TypeError`.
fn ready(v: &Value) -> bool {
    let phase = get(v, "phase");
    if is(get(v, "governing_workflow_version"), _LEGACY_VERSION) {
        is(phase, _LEGACY_PLAN_REVIEW_READY_PHASE)
    } else {
        PLAN_REVIEW_READY_PHASES.iter().any(|s| is(phase, s))
    }
}

/// Running evidence for plan and implementation rounds.
#[derive(Default)]
pub struct RoundCounter {
    revisions: Vec<Num>,
    rises: usize,
    previous: Option<Num>,
}

impl RoundCounter {
    /// Create an empty counter.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add one chronological pre-state to the evidence.
    pub fn observe(&mut self, observation: &Value) {
        if ready(observation) {
            if let Some(n) = int(get(observation, "plan_revision")) {
                if !self.revisions.iter().any(|p| cmp(p, &n) == Ordering::Equal) {
                    self.revisions.push(n);
                }
            }
        }
        if let Some(n) = int(get(observation, "implementation_revision")) {
            if self
                .previous
                .as_ref()
                .is_some_and(|p| cmp(&n, p) == Ordering::Greater)
            {
                self.rises += 1;
            }
            self.previous = Some(n);
        }
    }

    /// Count a stage while treating the snapshot as the final observation.
    pub fn count(&self, stage: &str, snapshot: &Value) -> usize {
        if stage == STAGE_PLAN {
            let extra = ready(snapshot)
                && int(get(snapshot, "plan_revision"))
                    .is_some_and(|n| !self.revisions.iter().any(|p| cmp(p, &n) == Ordering::Equal));
            return (self.revisions.len() + usize::from(extra)).max(1);
        }
        let extra = int(get(snapshot, "implementation_revision")).is_some_and(|n| {
            self.previous
                .as_ref()
                .is_some_and(|p| cmp(&n, p) == Ordering::Greater)
        });
        1 + self.rises + usize::from(extra)
    }
}

/// Determine the Workflow round or reconstruct it from sorted job evidence.
pub fn current_round(
    snapshot: &Value,
    stage: &str,
    records: &[Value],
    target_repo: &Value,
    work_item_id: &Value,
) -> Result<(Value, &'static str), WorkflowError> {
    if let Some(n) = stored_round(snapshot, stage) {
        return Ok((n.clone(), SOURCE_WORKFLOW));
    }
    let mut ordered = Vec::new();
    for r in records {
        if let Some(p) = counted_pre_state(r, target_repo, work_item_id) {
            ordered.push((record_key(r)?, p));
        }
    }
    ordered.sort_by(|(a, _), (b, _)| {
        a.0.cmp(&b.0)
            .then_with(|| cmp(&a.1, &b.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    let mut counter = RoundCounter::new();
    for (_, p) in ordered {
        counter.observe(p);
    }
    Ok((
        Value::Int(counter.count(stage, snapshot).to_string()),
        SOURCE_JOBS,
    ))
}

/// Check whether the legacy cap stops an action.
pub fn cap_decision(action_id: &str, round_number: &Num, cap: &Num) -> bool {
    let order = round_number.compare(cap);
    (APPLY_ACTIONS.contains(&action_id) && order.is_some_and(Ordering::is_ge))
        || (LOCAL_REVIEW_ACTIONS.contains(&action_id) && order == Some(Ordering::Greater))
}

/// Recorded local and external review counts.
#[derive(Clone, Debug)]
pub struct SplitRounds {
    pub local: Num,
    pub external: Num,
}

/// Effective local and external review caps.
#[derive(Clone, Debug)]
pub struct RoundCaps {
    pub local: i64,
    pub external: i64,
}

/// Built-in caps when no setting overrides them.
pub const DEFAULT_ROUND_CAPS: RoundCaps = RoundCaps {
    local: DEFAULT_LOCAL_ROUND_CAP,
    external: DEFAULT_EXTERNAL_ROUND_CAP,
};

/// Read both nonnegative role counts from the snapshot.
pub fn split_rounds(snapshot: &Value, stage: &str) -> Option<SplitRounds> {
    let rounds = get(snapshot, "review_round");
    let local = int(get(rounds, &format!("{stage}_local")))?;
    let external = int(get(rounds, &format!("{stage}_external")))?;
    if cmp(&local, &Num::from(0)) == Ordering::Less
        || cmp(&external, &Num::from(0)) == Ordering::Less
    {
        None
    } else {
        Some(SplitRounds { local, external })
    }
}

/// Apply individual, deprecated, and built-in cap precedence.
pub fn effective_caps(
    local: Option<i64>,
    external: Option<i64>,
    deprecated: i64,
    deprecated_given: bool,
) -> RoundCaps {
    RoundCaps {
        local: local.unwrap_or(if deprecated_given {
            deprecated
        } else {
            DEFAULT_LOCAL_ROUND_CAP
        }),
        external: external.unwrap_or(if deprecated_given {
            deprecated
        } else {
            DEFAULT_EXTERNAL_ROUND_CAP
        }),
    }
}

/// Identify the first split cap that blocks an action.
pub fn split_cap_decision(
    action_id: &str,
    rounds: &SplitRounds,
    caps: &RoundCaps,
) -> Option<&'static str> {
    let local = rounds
        .local
        .compare(&Num::from(caps.local))
        .is_some_and(Ordering::is_ge);
    let external = rounds
        .external
        .compare(&Num::from(caps.external))
        .is_some_and(Ordering::is_ge);
    if (APPLY_ACTIONS.contains(&action_id) || LOCAL_REVIEW_ACTIONS.contains(&action_id)) && local {
        Some(CAP_LOCAL)
    } else if (APPLY_ACTIONS.contains(&action_id) || EXTERNAL_REVIEW_ACTIONS.contains(&action_id))
        && external
    {
        Some(CAP_EXTERNAL)
    } else {
        None
    }
}

/// Count functional test jobs that ended with findings.
pub fn functional_rounds(records: &[Value], target_repo: &Value, work_item_id: &Value) -> usize {
    records
        .iter()
        .filter(|r| {
            is(get(r, "kind"), "functional_test")
                && get(r, "target_repo") == target_repo
                && get(r, "work_item_id") == work_item_id
                && is(get(get(r, "functional"), "outcome"), "findings")
        })
        .count()
}

/// Find the newest matching job that launched a tester.
pub fn last_functional_run<'a>(
    records: &'a [Value],
    target_repo: &Value,
    work_item_id: &Value,
) -> Result<Option<&'a Value>, WorkflowError> {
    let mut best: Option<((String, String), &Value)> = None;
    for r in records {
        if is(get(r, "kind"), "functional_test")
            && get(r, "target_repo") == target_repo
            && get(r, "work_item_id") == work_item_id
            && matches!(get(get(r, "functional"), "launched"), Value::Bool(true))
        {
            let key = (text(get(r, "created_at"))?, text(get(r, "job_id"))?);
            if best.as_ref().is_none_or(|(old, _)| key > *old) {
                best = Some((key, r));
            }
        }
    }
    Ok(best.map(|(_, r)| r))
}
