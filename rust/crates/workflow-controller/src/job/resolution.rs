//! What the end of a job means, from the Workflow's own `reconcile`.

use std::path::Path;

use workflow_core::pyfmt::os::path_text;
use workflow_core::pyfmt::py_repr_str;
use workflow_platform::process::Interrupts;

use super::pre_state::observe_post_phase;
use super::release::{
    answered, changed_scripts, changed_since, changed_text, identity_now, installed_release,
};
use super::{current_head, dict, error_dict, get, git_read, python_error, string, strings};
use super::{JobError, Result, STATUS_FAILED, STATUS_FINISHED, STATUS_INTERRUPTED};
use crate::decision::{in_set, phase_to_wire};
use crate::errors::{ControllerError, ErrorKind};
use crate::evidence;
use crate::gitrepo::{self, GitRepoError};
use crate::milestone_branch::{verify_post_step, Context};
use crate::protocol::{self, Digests, PhaseIdentity};
use crate::review::snapshot::raised;
use crate::runtime;
use crate::target_state;
use crate::value::Value;
use crate::worker_stream::{FAILURE, INTERRUPTED, SUCCESS};
use crate::workflow_contract::set;

/// The worker outcomes after which `reconcile` is asked.
pub(super) const VERIFYING_WORKER_OUTCOMES: [&str; 2] = [SUCCESS, INTERRUPTED];
/// The classes of a `reconcile` answer that the Controller knows.
const RECONCILE_CLASSES: [&str; 4] = ["progress", "gate_reached", "no_progress", "invalid"];
/// The one action whose `progress` must also be in the state committed at `HEAD`.
const CHECKPOINT_ACTION: &str = "implementation.checkpoint";

/// The `reason`s of a failed job.
pub const WORKFLOW_RELEASE_CHANGED_REASON: &str = "workflow_release_changed";
pub const WORKFLOW_PROTOCOL_FAILED_REASON: &str = "workflow_protocol_failed";
pub const RECONCILE_INVALID_REASON: &str = "reconcile_invalid";
pub const COMPLETION_NOT_COMMITTED_REASON: &str = "completion_not_committed_at_head";
/// The `code` of a job that stopped at the usage limit and moved nothing.
pub const USAGE_LIMIT_REACHED_CODE: &str = "UsageLimitReached";
/// The `code` of a job that broke the rules of its bound branch.
pub const BRANCH_INVARIANT_VIOLATED_CODE: &str = "BranchInvariantViolated";

/// Fields of a job record, in the order in which they are written.
pub type Fields = Vec<(String, Value)>;

/// The two sides of the runtime root. A normal caller names the same folder twice; a run that only
/// watches another Controller writes below a folder of its own.
#[derive(Clone, Copy, Debug)]
pub struct RuntimeRoots<'a> {
    /// The job files are read from here.
    pub read: &'a Path,
    /// `jobs/<job_id>/decision.json` is written below this folder.
    pub write: &'a Path,
}

/// Whether `value` has the shape of the stream's usage-limit fact: a finite `resets_at`, and a text
/// or nothing as `rate_limit_type` and `window`.
pub fn usage_limit_valid(value: &Value) -> bool {
    let is_finite = match value.get("resets_at") {
        Some(Value::Int(_)) => true,
        Some(Value::Float(number)) => number.is_finite(),
        _ => false,
    };
    let is_text_or_none =
        |key: &str| matches!(value.get(key), None | Some(Value::None | Value::Str(_)));
    is_finite && is_text_or_none("rate_limit_type") && is_text_or_none("window")
}

/// The usage-limit fact of a job whose worker failed with one. A malformed fact counts as none, so
/// the job is an ordinary failure.
pub fn usage_limit_of(record: &Value) -> Option<Value> {
    if record.get("worker_outcome") != Some(&string(FAILURE)) {
        return None;
    }
    let diagnosis = record.get("worker")?.get("stream_diagnosis")?;
    let fact = diagnosis.get("usage_limit")?;
    usage_limit_valid(fact).then(|| fact.clone())
}

/// Python's `is True`: a 1 in a damaged record is not.
fn is_comparable(entry: &Value) -> bool {
    matches!(entry.get("comparable"), Some(Value::Bool(true)))
}

/// Whether the changed files are the same as at the launch. Without a recorded baseline, or with a
/// path on either side that cannot be compared, they are not.
fn tracked_tree_unchanged(root: &Path, pre_state: &Value, interrupts: &Interrupts) -> Result<bool> {
    let Some(baseline @ Value::Dict(launched)) = pre_state.get("tracked_changes") else {
        return Ok(false);
    };
    let read = git_read(interrupts, || gitrepo::tracked_change_digests(root, None))?;
    let Ok(now) = read else {
        return Ok(false);
    };
    let Value::Dict(entries) = &now else {
        return Ok(false);
    };
    let comparable = launched
        .iter()
        .chain(entries)
        .all(|(_, entry)| is_comparable(entry));
    Ok(comparable && *baseline == now)
}

/// Whether the phase, `HEAD` and the changed files are all as at the launch.
pub fn limit_moved_nothing(
    root: &Path,
    pre_state: &Value,
    observed_phase: &str,
    interrupts: &Interrupts,
) -> Result<bool> {
    let head = current_head(root, interrupts)?;
    let was = |key: &str, now: &str| pre_state.get(key) == Some(&string(now));
    Ok(was("phase", observed_phase)
        && head.is_some_and(|head| was("target_head", &head))
        && tracked_tree_unchanged(root, pre_state, interrupts)?)
}

/// The record fields of a job that stopped at the usage limit and moved nothing.
pub fn usage_limit_interrupted(limit: &Value, observed_phase: &str) -> Fields {
    let evidence = dict(vec![
        ("code", string(USAGE_LIMIT_REACHED_CODE)),
        ("usage_limit", limit.clone()),
        ("observed_phase", string(observed_phase)),
    ]);
    runtime::evidence(vec![
        ("status", string(STATUS_INTERRUPTED)),
        ("observed_phase_after", string(observed_phase)),
        ("usage_limit", limit.clone()),
        ("reconciliation_evidence", evidence),
    ])
}

/// The `reconciliation_evidence` of a failed job. `expected_to_any_of` is always empty: the
/// Controller does not know a protocol target's phases.
pub fn failure_evidence(
    reason: &str,
    observed_phase: &str,
    worker_outcome: &Value,
    more: Vec<(&str, Value)>,
) -> Value {
    let mut items = vec![
        ("code", string("TransitionNotObservedError")),
        ("reason", string(reason)),
        ("expected_to_any_of", Value::List(Vec::new())),
        ("observed_phase", string(observed_phase)),
        ("worker_outcome", worker_outcome.clone()),
    ];
    items.extend(more);
    dict(items)
}

/// The `workflow_error` of a job whose target no longer has the release and the scripts that the
/// job was decided under. A target that cannot say what it has counts as changed.
fn release_change(
    root: &Path,
    record: &Value,
    block: &Value,
    interrupts: &Interrupts,
) -> Result<Option<Value>> {
    let recorded = get(block, "workflow_release")?;
    let digests = dict_or_empty(get(block, "script_sha256")?)?;
    let shown_root = path_text(root);
    let shown = recorded.py_str().map_err(JobError::Raised)?;
    let changed = |message: String, evidence: Vec<(&str, Value)>| {
        let kind = ErrorKind::WorkflowReleaseChangedError;
        let error = ControllerError::new(kind, message).with_evidence(runtime::evidence(evidence));
        Ok(Some(error_dict(&error)))
    };
    let installed = match installed_release(root)? {
        Ok(installed) => installed,
        Err(problem) => {
            let message = format!(
                "the installed Workflow release of {shown_root} cannot be established ({}: {}); \
                 the job was decided under Workflow {shown}",
                problem.code, problem.message
            );
            let evidence = vec![
                ("recorded", recorded.clone()),
                ("installed", Value::None),
                ("manifest_error", problem.value()),
            ];
            return changed(message, evidence);
        }
    };
    let now = match identity_now(root, interrupts)? {
        Ok(now) => now,
        Err(error) => {
            let changed_scripts = changed_since(root, &digests)?;
            let message = match changed_scripts.is_empty() {
                true => format!(
                    "{shown_root}'s Workflow protocol script no longer answers ({}); the job was \
                     decided under Workflow {shown}",
                    error.message
                ),
                false => format!(
                    "{shown_root}'s Workflow identity changed since the job was decided under \
                     Workflow {shown}{} ({})",
                    changed_text(&changed_scripts),
                    error.message
                ),
            };
            let evidence = vec![
                ("recorded", recorded.clone()),
                ("protocol_error", error_dict(&error)),
                (
                    "changed_scripts",
                    strings(changed_scripts.iter().map(String::as_str)),
                ),
            ];
            return changed(message, evidence);
        }
    };
    let scripts = changed_scripts(&digests, &now.digests);
    let is_text = |value: &Value, text: &str| matches!(value, Value::Str(found) if found == text);
    if scripts.is_empty()
        && is_text(recorded, &now.release)
        && is_text(get(record, "target_workflow_version")?, &installed)
    {
        return Ok(None);
    }
    let message = format!(
        "{shown_root} now reports Workflow {} (installed {installed}), not Workflow {shown}, which \
         the job was decided under{}; it is not reconciled under any other",
        now.release,
        changed_text(&scripts)
    );
    let evidence = vec![
        ("recorded", recorded.clone()),
        ("installed", string(installed)),
        ("reported", string(now.release)),
        ("changed_scripts", strings(scripts)),
    ];
    changed(message, evidence)
}

/// `dict(value or {})`
pub(super) fn dict_or_empty(value: &Value) -> Result<Fields> {
    if value.truthy() {
        dict_of(value)
    } else {
        Ok(Vec::new())
    }
}

/// `dict(value)` of a value that a record holds. Python also takes a list of pairs, which no
/// Controller writes there; it is refused like any other list.
pub(super) fn dict_of(value: &Value) -> Result<Fields> {
    match value {
        Value::Dict(items) => Ok(items.clone()),
        Value::List(_) | Value::Str(_) if !value.truthy() => Ok(Vec::new()),
        Value::Str(_) => Err(python_error(
            "ValueError",
            "dictionary update sequence element #0 has length 1; 2 is required",
        )),
        Value::List(_) => Err(python_error("TypeError", "object is not iterable")),
        other => {
            let message = format!("'{}' object is not iterable", other.type_name());
            Err(python_error("TypeError", message))
        }
    }
}

/// `value[key]`
pub(super) fn required<'a>(value: &'a Value, key: &str) -> Result<&'a Value> {
    value
        .get(key)
        .ok_or_else(|| python_error("KeyError", py_repr_str(key)))
}

/// A job of a protocol target, and what every ending of it needs.
struct Job<'a> {
    root: &'a Path,
    /// The record's `protocol` block.
    block: &'a Value,
    /// `None` for the work item that the job was to create.
    work_item_id: Option<&'a str>,
    /// `{}` when the record has none.
    pre_state: &'a Value,
    /// `None` when the worker's end was not recorded.
    worker_outcome: &'a Value,
    /// Set only for a failed worker.
    limit: Option<Value>,
    interrupts: &'a Interrupts,
}

const NOTHING: &Value = &Value::Dict(Vec::new());

/// The record's work item, and its state before the step.
pub(super) fn before(record: &Value) -> Result<(Option<&str>, &Value)> {
    let work_item_id = match get(record, "work_item_id")? {
        Value::None => None,
        Value::Str(id) => Some(id.as_str()),
        other => {
            let message = format!("work_item_id must be str, not {}", other.type_name());
            return Err(python_error("TypeError", message));
        }
    };
    let pre_state = Some(get(record, "pre_state")?).filter(|found| found.truthy());
    Ok((work_item_id, pre_state.unwrap_or(NOTHING)))
}

/// The phase at the launch, as text.
pub(super) fn phase_before(pre_state: &Value) -> Result<String> {
    let phase = get(pre_state, "phase")?;
    phase.py_str().map_err(JobError::Raised)
}

/// The phase that the work item is at now; the one at the launch when the state is unreadable.
fn observed_phase(root: &Path, work_item_id: Option<&str>, pre_state: &Value) -> Result<String> {
    match observe_post_phase(root, work_item_id, pre_state) {
        Ok(phase) => Ok(phase_to_wire(&phase).to_owned()),
        Err(JobError::Refused(_)) => phase_before(pre_state),
        Err(error) => Err(error),
    }
}

/// [`observed_phase`] for the work item of a record.
pub(super) fn protocol_observed_phase(record: &Value, root: &Path) -> Result<String> {
    let (work_item_id, pre_state) = before(record)?;
    observed_phase(root, work_item_id, pre_state)
}

impl<'a> Job<'a> {
    fn of(
        record: &'a Value,
        root: &'a Path,
        worker_outcome: &'a Value,
        interrupts: &'a Interrupts,
    ) -> Result<Job<'a>> {
        let Some(block @ Value::Dict(_)) = record.get("protocol") else {
            return Err(no_protocol(record, root)?.into());
        };
        let (work_item_id, pre_state) = before(record)?;
        let failed = matches!(worker_outcome, Value::Str(outcome) if outcome == FAILURE);
        Ok(Job {
            root,
            block,
            work_item_id,
            pre_state,
            worker_outcome,
            limit: if failed { usage_limit_of(record) } else { None },
            interrupts,
        })
    }

    fn pre_phase(&self) -> Result<String> {
        phase_before(self.pre_state)
    }

    fn observed_phase(&self) -> Result<String> {
        observed_phase(self.root, self.work_item_id, self.pre_state)
    }

    /// The `protocol` block with `reconcile` filled in. `is_idle`: the worker succeeded and moved
    /// nothing.
    fn block_with(&self, is_idle: bool, reconcile: Value) -> Value {
        let mut block = match self.block {
            Value::Dict(items) => items.clone(),
            _ => Vec::new(),
        };
        if is_idle {
            set(&mut block, "progress", string("none"));
        }
        set(&mut block, "reconcile", reconcile);
        Value::Dict(block)
    }

    fn failed(
        &self,
        reason: &str,
        observed: &str,
        reconcile: Value,
        more: Vec<(&str, Value)>,
    ) -> Fields {
        let limit = self
            .limit
            .iter()
            .map(|limit| ("usage_limit", limit.clone()));
        let more = limit.chain(more).collect();
        runtime::evidence(vec![
            ("status", string(STATUS_FAILED)),
            ("transition_verified", Value::Bool(false)),
            ("observed_phase_after", string(observed)),
            ("protocol", self.block_with(false, reconcile)),
            (
                "reconciliation_evidence",
                failure_evidence(reason, observed, self.worker_outcome, more),
            ),
        ])
    }

    /// The job fails because the Workflow gave no answer. The phase is read now.
    fn unanswered(&self, reason: &str, error: Value) -> Result<Fields> {
        let observed = self.observed_phase()?;
        let more = vec![("workflow_error", error)];
        Ok(self.failed(reason, &observed, Value::None, more))
    }

    /// What the working tree records as complete and the state committed at `HEAD` does not.
    fn uncommitted_facts(&self) -> Result<Vec<String>> {
        let snapshot = target_state::read(self.root)?;
        let item = target_state::select_work_item(&snapshot, self.work_item_id)?;
        let Some(item) = item else {
            let message = "'_NoWorkItemYetType' object has no attribute 'work_item_id'";
            return Err(python_error("AttributeError", message));
        };
        self.interrupts.check()?;
        let id = &item.work_item_id;
        let (phase, checkpoints) = (&item.phase, &item.checkpoints);
        let facts = evidence::uncommitted_implementation_state(self.root, id, phase, checkpoints);
        // A Ctrl-C also ends Git, and then HEAD looks unreadable.
        self.interrupts.check()?;
        facts.map_err(JobError::Raised)
    }
}

/// The refusal of a job without a `protocol` block: its target did not speak the protocol when the
/// job was launched. Python judges it from the table of its release.
pub(super) fn no_protocol(record: &Value, root: &Path) -> Result<ControllerError> {
    let version = get(record, "target_workflow_version")?;
    let message = format!(
        "the job was launched under Workflow {} without the orchestration protocol; this \
         Controller does not judge such a job",
        version.py_repr().map_err(JobError::Raised)?
    );
    let kind = ErrorKind::UnsupportedWorkflowVersionError;
    Ok(
        ControllerError::new(kind, message).with_evidence(runtime::evidence(vec![
            ("root", string(path_text(root))),
            ("observed_workflow_version", version.clone()),
            ("reason", string("no_protocol")),
        ])),
    )
}

fn phase_identity(found: Option<&PhaseIdentity>) -> Value {
    found.map_or(Value::None, |found| {
        dict(vec![
            ("phase", string(&found.phase)),
            ("state_identity", string(&found.state_identity)),
        ])
    })
}

/// What the end of a job writes into its record, without the look at its branch
/// ([`job_ending`]). `worker_outcome` is `None` when the worker's end was not recorded.
///
/// The release comes first, before the worker's outcome is looked at. After a failed worker no
/// state is trusted and `reconcile` is not asked, unless the worker stopped at the usage limit.
///
/// This writes one file, `jobs/<job_id>/decision.json` below [`RuntimeRoots::write`]: `reconcile`
/// reads the decision from there. Nothing else in this module writes.
pub fn protocol_resolution(
    record: &Value,
    root: &Path,
    roots: RuntimeRoots,
    worker_outcome: &Value,
    interrupts: &Interrupts,
) -> Result<Fields> {
    let job = Job::of(record, root, worker_outcome, interrupts)?;
    let pre_phase = job.pre_phase()?;
    if let Some(change) = release_change(root, record, job.block, interrupts)? {
        return job.unanswered(WORKFLOW_RELEASE_CHANGED_REASON, change);
    }
    let is_judged = matches!(worker_outcome, Value::None)
        || in_set(worker_outcome, &VERIFYING_WORKER_OUTCOMES)?;
    if !is_judged && job.limit.is_none() {
        let observed = job.observed_phase()?;
        return Ok(job.failed("worker_outcome", &observed, Value::None, Vec::new()));
    }

    let job_id = required(record, "job_id")?.py_str();
    let path = format!("jobs/{}/decision.json", job_id.map_err(JobError::Raised)?);
    let decision = Value::Dict(dict_of(required(job.block, "decision")?)?);
    let path = runtime::write_json(roots.write, path, &decision)?;
    // The release did not change, so each digest is a text; a `None` stands for an absent script.
    let digests: Digests = dict_or_empty(get(job.block, "script_sha256")?)?
        .into_iter()
        .filter_map(|(key, digest)| match digest {
            Value::Str(digest) => Some((key, digest)),
            _ => None,
        })
        .collect();
    let options = protocol::Options {
        expected_digests: Some(&digests),
        ..protocol::Options::new(interrupts)
    };
    let answer = match answered(protocol::reconcile(root, &path, job.work_item_id, options)) {
        Ok(Ok(answer)) => answer,
        Ok(Err(e)) => return job.unanswered(WORKFLOW_PROTOCOL_FAILED_REASON, error_dict(&e)),
        Err(JobError::Refused(e)) if e.kind.is_a(ErrorKind::WorkflowReleaseChangedError) => {
            return job.unanswered(WORKFLOW_RELEASE_CHANGED_REASON, error_dict(&e));
        }
        Err(error) => return Err(error),
    };

    let class = answer.outcome.as_str();
    let reasons = answer.invalid_reasons.iter();
    let reasons =
        reasons.map(|(code, text)| dict(vec![("code", string(code)), ("text", string(text))]));
    let reasons = Value::List(reasons.collect());
    let summary = dict(vec![
        ("class", string(class)),
        ("invalid_reasons", reasons.clone()),
        ("evidence", answer.evidence),
        ("from", phase_identity(answer.from.as_ref())),
        ("to", phase_identity(answer.to.as_ref())),
        ("next", answer.next),
    ]);
    let observed = answer.to.map_or(pre_phase, |to| to.phase);
    if !RECONCILE_CLASSES.contains(&class) {
        let message = format!(
            "reconcile answered the class {}, which this Controller does not know",
            py_repr_str(class)
        );
        let error = ControllerError::new(ErrorKind::WorkflowProtocolFailedError, message)
            .with_evidence(runtime::evidence(vec![
                ("reason", string(protocol::UNKNOWN_VALUE)),
                ("field", string("reconcile.class")),
                ("value", string(class)),
            ]));
        let more = vec![("workflow_error", error_dict(&error))];
        return Ok(job.failed(WORKFLOW_PROTOCOL_FAILED_REASON, &observed, summary, more));
    }
    if let Some(limit) = &job.limit {
        // `no_progress` says nothing about HEAD and the files, so they are compared here.
        let now = job.observed_phase()?;
        if class == "no_progress" && limit_moved_nothing(root, job.pre_state, &now, interrupts)? {
            let mut fields = usage_limit_interrupted(limit, &now);
            set(&mut fields, "protocol", job.block_with(false, summary));
            return Ok(fields);
        }
        return Ok(job.failed("worker_outcome", &now, Value::None, Vec::new()));
    }
    if class == "invalid" {
        let more = vec![
            ("reconcile_class", string(class)),
            ("invalid_reasons", reasons),
        ];
        return Ok(job.failed(RECONCILE_INVALID_REASON, &observed, summary, more));
    }
    if class == "progress" && *get(job.block, "action_id")? == string(CHECKPOINT_ACTION) {
        let facts = job.uncommitted_facts()?;
        if !facts.is_empty() {
            let more = vec![("facts", strings(facts.iter().map(String::as_str)))];
            return Ok(job.failed(COMPLETION_NOT_COMMITTED_REASON, &observed, summary, more));
        }
    }
    let is_idle = class == "no_progress";
    if is_idle && *worker_outcome != string(SUCCESS) {
        return Ok(runtime::evidence(vec![
            ("status", string(STATUS_INTERRUPTED)),
            ("observed_phase_after", string(observed)),
            ("protocol", job.block_with(false, summary)),
        ]));
    }
    Ok(runtime::evidence(vec![
        ("status", string(STATUS_FINISHED)),
        ("transition_verified", Value::Bool(true)),
        ("observed_phase_after", string(observed)),
        ("protocol", job.block_with(is_idle, summary)),
    ]))
}

/// The evidence of a job that left its bound branch or rewrote it; `None` when it did not, or when
/// no branch was bound. A Git that cannot answer counts as a violation.
pub fn branch_invariant_violation(
    root: &Path,
    runtime_root: &Path,
    record: &Value,
    interrupts: &Interrupts,
) -> Result<Option<Value>> {
    let block = get(record, "branch_binding")?;
    if matches!(block, Value::None) {
        return Ok(None);
    }
    interrupts.check()?;
    let error = match get(block, "pre_step_tip")? {
        Value::None => {
            let branch = get(block, "branch")?.py_str().map_err(JobError::Raised)?;
            let message = format!("the job recorded no pre-step tip for {branch}");
            ControllerError::new(ErrorKind::BranchInvariantViolatedError, message)
                .with_evidence(dict_of(block)?)
        }
        Value::Str(tip) => {
            let context = Context::new(root, runtime_root);
            match verify_post_step(&context, block, tip) {
                Ok(()) => return Ok(None),
                Err(GitRepoError::Refused(error)) => {
                    interrupts.check()?;
                    error
                }
                Err(GitRepoError::Raised(error)) => return Err(raised(error).into()),
            }
        }
        other => {
            let kind = other.type_name();
            let message = format!("expected str, bytes or os.PathLike object, not {kind}");
            return Err(python_error("TypeError", message));
        }
    };
    Ok(Some(dict(vec![
        ("code", string(BRANCH_INVARIANT_VIOLATED_CODE)),
        ("error", string(error.kind.class_name())),
        ("message", string(error.message)),
        ("evidence", Value::Dict(error.evidence)),
    ])))
}

/// What the end of an ordinary job writes into its record: [`protocol_resolution`], and for a
/// finished job the rules of its branch, which make it a failed one.
///
/// A launch and a resume differ only in `worker_outcome`. The launch gives the worker's; a resume
/// gives the recorded one of a `COMPLETED` job, and `None` for a `LAUNCHED` one. The caller adds the
/// times and writes the record.
pub fn job_ending(
    record: &Value,
    root: &Path,
    roots: RuntimeRoots,
    worker_outcome: &Value,
    interrupts: &Interrupts,
) -> Result<Fields> {
    let mut fields = protocol_resolution(record, root, roots, worker_outcome, interrupts)?;
    let is_finished =
        |(key, value): &(String, Value)| key == "status" && *value == string(STATUS_FINISHED);
    if !fields.iter().any(is_finished) {
        return Ok(fields);
    }
    if let Some(violation) = branch_invariant_violation(root, roots.read, record, interrupts)? {
        set(&mut fields, "status", string(STATUS_FAILED));
        set(&mut fields, "transition_verified", Value::Bool(false));
        set(&mut fields, "reconciliation_evidence", violation);
    }
    Ok(fields)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::loads;

    #[test]
    fn only_true_makes_a_file_comparable() {
        let of =
            |mark: &str| is_comparable(&loads(&format!(r#"{{"comparable": {mark}}}"#)).unwrap());
        assert!(of("true"));
        for other in ["false", "1", "1.0", "null"] {
            assert!(!of(other), "{other}");
        }
    }
}
