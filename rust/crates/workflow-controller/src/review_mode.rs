//! Port of `controller/review_mode.py`: how the external review runs.
//!
//! Pure: no I/O, no clock. The Workflow still decides whether a verdict is acceptable.

use std::collections::BTreeSet;

use workflow_core::pyfmt::{is_decimal, py_repr_str};

use crate::harness;
use crate::protocol;
use crate::routing::{self, RoutingOptions};
use crate::runtime::Raised;
use crate::settings::REVIEW_MODES;

pub const MODE_AUTO: &str = REVIEW_MODES[0];
pub const MODE_CROSS_MODEL: &str = REVIEW_MODES[1];
pub const MODE_SINGLE_PROVIDER: &str = REVIEW_MODES[2];
pub const MODE_MANUAL: &str = REVIEW_MODES[3];

/// The stop's gate code.
pub const REVIEW_MODE_UNAVAILABLE: &str = "review_mode_unavailable";

/// The family whose usage is the Claude provider's.
pub const CLAUDE_FAMILY: &str = "anthropic";

/// The harness a same-provider review runs on.
pub const SAME_PROVIDER_HARNESS: &str = "claude";

pub const CHECK_ID: &str = "gate_policy";

/// The stage of an external review.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Plan,
    Implementation,
}

impl Stage {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "plan" => Some(Stage::Plan),
            "implementation" => Some(Stage::Implementation),
            _ => None,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Stage::Plan => "plan",
            Stage::Implementation => "implementation",
        }
    }

    /// The `GATE_POLICY.json` gate the stage's approval is held by.
    pub const fn gate(self) -> &'static str {
        match self {
            Stage::Plan => "plan_approval",
            Stage::Implementation => "technical_approval",
        }
    }

    /// The `gate_policy` check field the stage's lowered `require` is named by.
    pub const fn field(self) -> &'static str {
        match self {
            Stage::Plan => "plan_approval.require",
            Stage::Implementation => "technical_approval.require",
        }
    }

    /// The local review role of the stage.
    pub const fn local_review_role(self) -> &'static str {
        match self {
            Stage::Plan => routing::REVIEW_PLAN,
            Stage::Implementation => routing::REVIEW_IMPLEMENTATION,
        }
    }
}

// The allow-list: the only clauses of the check's detail that leave the signal standing. Each is
// `re.fullmatch` of the Python pattern.

/// `[a-z_]+\.[a-z_]+`
fn is_field(text: &str) -> bool {
    let word = |w: &str| !w.is_empty() && w.bytes().all(|b| b == b'_' || b.is_ascii_lowercase());
    text.split_once('.')
        .is_some_and(|(section, name)| word(section) && word(name))
}

/// `[0-9a-f]+`, then `after`; the rest.
fn hex_then<'a>(text: &'a str, after: &str) -> Option<&'a str> {
    let rest = text.trim_start_matches(|c: char| matches!(c, '0'..='9' | 'a'..='f'));
    if rest.len() == text.len() {
        return None;
    }
    rest.strip_prefix(after)
}

/// The fields of the gate-lowering clause.
fn lowering(clause: &str) -> Option<Vec<&str>> {
    let rest = clause.strip_prefix("gate-lowering event: the adoption ")?;
    let rest = hex_then(rest, " (commit ")?;
    let fields: Vec<&str> = hex_then(rest, ") lowers ")?.split(", ").collect();
    fields.iter().all(|f| is_field(f)).then_some(fields)
}

fn is_label(clause: &str) -> bool {
    const MIDDLE: &str = " disagrees with the recomputed lowering ";
    let Some(rest) = clause.strip_prefix("the adoption's recorded lowered label ") else {
        return false;
    };
    !rest.contains('\n')
        && rest
            .match_indices(MIDDLE)
            .any(|(at, _)| at > 0 && at + MIDDLE.len() < rest.len())
}

fn is_unreferenced(clause: &str) -> bool {
    let rest = clause.trim_start_matches(is_decimal);
    rest.len() < clause.len()
        && rest
            .strip_prefix(
                " review verdict(s) were recorded without a run_ref, so the producing run cannot \
                 be traced (",
            )
            .and_then(|rest| rest.strip_suffix(')'))
            .is_some_and(|inside| !inside.contains('\n'))
}

/// What the `gate_policy` check says: `status` as reported, `lowered` the fields of its lowering
/// clause, `label_clause` whether the label-disagreement clause is there and `other` whether any
/// clause outside the allow-list is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signal {
    pub status: String,
    pub lowered: Vec<String>,
    pub label_clause: bool,
    pub other: bool,
}

impl Signal {
    fn lowers(&self, stage: Stage) -> bool {
        self.lowered.iter().any(|field| field == stage.field())
    }

    /// Whether the Workflow reports the stage's `require` lowered and nothing else.
    pub fn holds(&self, stage: Stage) -> bool {
        self.status == "warn" && !self.other && self.lowers(stage)
    }

    /// The signal key: the status, the allow-listed parts and whether another clause is there.
    pub fn key(&self, stage: Stage) -> (&str, bool, bool, bool) {
        (
            &self.status,
            self.lowers(stage),
            self.label_clause,
            self.other,
        )
    }
}

/// The signal of one `gate_policy` check. A clause is what lies between `"; "` separators, so a
/// clause that holds one is read as several, none of them allowed.
pub fn read_signal(status: &str, detail: &str) -> Signal {
    let mut signal = Signal {
        status: status.to_owned(),
        lowered: Vec::new(),
        label_clause: false,
        other: false,
    };
    // Nothing is lowered; the detail is a sentence of its own.
    if status == "pass" {
        return signal;
    }
    for clause in detail.split("; ") {
        if let Some(fields) = lowering(clause) {
            signal.lowered.extend(fields.into_iter().map(str::to_owned));
        } else if is_label(clause) {
            signal.label_clause = true;
        } else if !is_unreferenced(clause) {
            signal.other = true;
        }
    }
    signal
}

/// The signal of a `verify` answer's checks, or `None` without a `gate_policy` check.
pub fn signal_of_checks(checks: &[protocol::Check]) -> Option<Signal> {
    checks
        .iter()
        .find(|check| check.id == CHECK_ID)
        .map(|check| read_signal(&check.status, &check.detail))
}

/// The verdict family of a review harness; `None` for a harness with no registered reviewer.
pub fn harness_family(name: &str) -> Option<&'static str> {
    harness::REVIEWER_FAMILY
        .iter()
        .find(|(known, _)| *known == name)
        .map(|(_, family)| *family)
}

/// The families of the harnesses that `options` routes every worker role to, over every entry of
/// each role's fallback chain.
pub fn worker_families(options: &RoutingOptions) -> Result<BTreeSet<&'static str>, Raised> {
    let mut families = BTreeSet::new();
    for (role, adapter_role) in routing::ADAPTER_ROLE {
        let counted = [
            harness::WORKER,
            harness::IMPLEMENTER,
            harness::LOCAL_REVIEWER,
            harness::LOCAL_APPLIER,
        ];
        if !counted.contains(adapter_role) {
            continue;
        }
        for route in options.chain(role).map_err(value_error)? {
            families.insert(harness::get(&route.harness)?.family);
        }
    }
    Ok(families)
}

fn value_error(message: String) -> Raised {
    workflow_core::errors::WorkflowError::builtin("ValueError", message).into()
}

/// The configured `reviewer.harness` when its family is not the workers' (`None`: the built-in
/// routing's).
pub fn distinct_harness<'a>(
    reviewer: Option<&'a str>,
    workers: Option<&BTreeSet<&str>>,
) -> Result<Option<&'a str>, Raised> {
    let Some(name) = reviewer else {
        return Ok(None);
    };
    let family = harness_family(name);
    let same = |families: &BTreeSet<&str>| family.is_some_and(|f| families.contains(f));
    let same = match workers {
        Some(families) => same(families),
        None => same(&worker_families(&routing::no_overrides())?),
    };
    Ok((!same).then_some(name))
}

/// What the step does at the gate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The ordinary gate.
    Gate,
    /// Run the harness.
    Review,
    /// The `review_mode_unavailable` stop.
    Refused,
}

impl Kind {
    pub const fn name(&self) -> &'static str {
        match self {
            Kind::Gate => "gate",
            Kind::Review => "review",
            Kind::Refused => "refused",
        }
    }
}

/// The choice at an external gate. `lowered` marks a same-provider review, `reason` is the text of
/// a refusal before the remedies, `signal` is what was read, when it was needed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub kind: Kind,
    pub harness: Option<String>,
    pub lowered: bool,
    pub reason: String,
    pub signal: Option<Signal>,
}

pub const GATE: Choice = Choice {
    kind: Kind::Gate,
    harness: None,
    lowered: false,
    reason: String::new(),
    signal: None,
};

fn review(harness: &str) -> Choice {
    Choice {
        kind: Kind::Review,
        harness: Some(harness.to_owned()),
        ..GATE
    }
}

fn refuse(reason: String, signal: Option<&Signal>) -> Choice {
    Choice {
        kind: Kind::Refused,
        reason,
        signal: signal.cloned(),
        ..GATE
    }
}

fn mixed(workers: Option<&BTreeSet<&str>>) -> bool {
    workers.is_some_and(|families| families.len() > 1)
}

fn listed(families: &BTreeSet<&str>) -> String {
    families.iter().copied().collect::<Vec<_>>().join(", ")
}

/// Whether [`choose`] reads the lowered-policy signal.
pub fn needs_signal(
    mode: &str,
    reviewer: Option<&str>,
    workers: Option<&BTreeSet<&str>>,
) -> Result<bool, Raised> {
    if mixed(workers) {
        return Ok(false);
    }
    if mode == MODE_SINGLE_PROVIDER {
        return Ok(true);
    }
    Ok(mode == MODE_AUTO && distinct_harness(reviewer, workers)?.is_none())
}

/// The choice at an `external_gate` of `stage`. `reviewer` is `reviewer.harness` (`None` while
/// unset), `signal` the `gate_policy` check's (`None` when absent or unread), `workers` the
/// workers' families; more than one is refused.
pub fn choose(
    mode: &str,
    reviewer: Option<&str>,
    stage: Stage,
    signal: Option<&Signal>,
    workers: Option<&BTreeSet<&str>>,
) -> Result<Choice, Raised> {
    if mode == MODE_MANUAL {
        return Ok(GATE);
    }
    if let Some(families) = workers.filter(|_| mixed(workers)) {
        let reason = format!(
            "the worker roles are routed to harnesses of more than one family ({}), so there is \
             no single provider to be distinct from; route every worker role to harnesses of one \
             family, or choose --review-mode manual",
            listed(families)
        );
        return Ok(refuse(reason, None));
    }
    let distinct = distinct_harness(reviewer, workers)?;
    if mode == MODE_CROSS_MODEL {
        if let Some(name) = distinct {
            return Ok(review(name));
        }
        let missing = match reviewer {
            None => "reviewer.harness is unset".to_owned(),
            Some(set_to) => format!(
                "reviewer.harness is {}, the workers' own provider",
                py_repr_str(set_to)
            ),
        };
        let reason = format!(
            "review.mode is cross-model, but {missing}: there is no distinct provider to ask. \
             Set reviewer.harness to a distinct provider's harness (codex), or choose \
             --review-mode manual (or the review.mode setting)"
        );
        return Ok(refuse(reason, None));
    }
    if let Some(name) = distinct.filter(|_| mode == MODE_AUTO) {
        return Ok(review(name));
    }
    if signal.is_some_and(|signal| signal.holds(stage)) {
        return Ok(Choice {
            lowered: true,
            signal: signal.cloned(),
            ..review(SAME_PROVIDER_HARNESS)
        });
    }
    if mode == MODE_AUTO {
        return Ok(Choice {
            signal: signal.cloned(),
            ..GATE
        });
    }
    let reason = format!(
        "review.mode is single-provider, but the Workflow does not report the {} stage's {} \
         lowered (a same-provider approval is refused at APPROVE unless the policy lowered \
         distinct_reviewer_models). {}",
        stage.name(),
        stage.field(),
        remedies(mode, stage)
    );
    Ok(refuse(reason, signal))
}

/// The text of the mixed-lane stop: [`choose`]'s sentence, then the pair the Workflow's
/// `distinct_reviewer_models` rule compares at `stage`.
pub fn mixed_lane_reason(
    options: &RoutingOptions,
    reviewer: Option<&str>,
    stage: Stage,
) -> Result<String, Raised> {
    let workers = worker_families(options)?;
    let role = stage.local_review_role();
    let chain = options.chain(role).map_err(value_error)?;
    // A chain holds at least the role's own route.
    let local = chain.first().map_or("", |route| route.harness.as_str());
    let mut local_families = BTreeSet::new();
    for route in &chain {
        local_families.insert(harness::get(&route.harness)?.family);
    }
    let local_family = harness::get(local)?.family;
    let mut pair = format!(
        "the {} stage's local review role {role} runs on {local} ({local_family})",
        stage.name()
    );
    if chain.len() > 1 {
        let mut others = Vec::new();
        for route in &chain[1..] {
            let family = harness::get(&route.harness)?.family;
            others.push(format!("{} ({family})", route.harness));
        }
        pair.push_str(" and falls back to ");
        pair.push_str(&others.join(", "));
    }
    match reviewer {
        None => pair.push_str("; reviewer.harness is unset"),
        Some(name) => {
            let family = harness_family(name);
            pair.push_str(&format!(
                " and reviewer.harness is {name} ({}), ",
                family.unwrap_or("not a registered reviewer")
            ));
            pair.push_str(if family.is_some_and(|f| local_families.contains(f)) {
                "so the two are of one family and the Workflow's distinct_reviewer_models rule \
                 would refuse the approval"
            } else {
                "so that pair is distinct and the stop comes from the other worker roles"
            });
        }
    }
    Ok(format!(
        "the worker roles are routed to harnesses of more than one family ({}), so there is no \
         single provider to be distinct from: {pair}. Route every worker role to harnesses of one \
         family (for a collision, route the local review role or reviewer.harness to another \
         family), or choose --review-mode manual",
        listed(&workers)
    ))
}

/// The ways out of a same-provider refusal, naming only those that act for `mode`.
pub fn remedies(mode: &str, stage: Stage) -> String {
    let (name, field, gate) = (stage.name(), stage.field(), stage.gate());
    let mut paths = vec![format!(
        "(1) lower the {name} stage's {field} by adopting a policy \
         (docs/ai-workflow/GATE_POLICY.md): the signal changes and the next step runs the review; \
         an open review bundle is not changed by it, so withdraw the bundle and generate it again \
         first"
    )];
    if mode == MODE_AUTO {
        paths.push(format!(
            "(2) turn the {gate} gate human with an uncommitted edit of \
             docs/ai-workflow/GATE_POLICY.json: it takes effect at once and the next step stops at \
             the ordinary gate for a person"
        ));
    }
    let third = if mode == MODE_SINGLE_PROVIDER {
        "record a verdict from a distinct model by hand through the Workflow's external-result \
         ingest, or run with --review-mode manual (or set review.mode)"
    } else {
        "record a verdict from a distinct model by hand through the Workflow's external-result \
         ingest"
    };
    paths.push(format!(
        "(3) {third}, or turn on a distinct provider (reviewer.harness, or --review-mode \
         cross-model), which runs that review"
    ));
    format!("Ways out: {}.", paths.join("; "))
}

/// The text of a `DistinctReviewerModelsRequiredError` that ends a same-provider review: the
/// Workflow's sentence, then [`remedies`].
pub fn distinct_refusal_message(mode: &str, stage: Stage, detail: &str) -> String {
    format!(
        "{detail} The next step stops without launching while the state and the policy signal are \
         unchanged. {}",
        remedies(mode, stage)
    )
}
