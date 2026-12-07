//! The parity-harness operations of slice 3c-3 (the review-round and manual-verdict helpers):
//! the `pure_state.<function>` ops of `workflow-core-parity-shim`, dispatched from
//! `pure_state_ops2` ahead of `pure_state_ops3`. Arguments and frames follow slices 3c-1 and
//! 3c-2; the Python wrappers (`ps3_*` in `rust/parity/adapters/parity_wrappers.py`) turn a
//! `repo_root` string into a `Path` and patch the seams in.
//!
//! The seams are canned from a `seam` argument: `plan_id` and `impl_id` are the two review-content
//! computations ([`ReviewContentSource`]), `effective` and `mode` the gate policy
//! ([`ReviewGatePolicy`]). A value is the string a computation answers or `{"raise": [class,
//! message]}`; a seam the case does not give answers `NotImplementedError`, except `mode`: without
//! it the native `gate_mode` answers (slice GP-1), as the Python wrapper leaves the real one in.
//! `reviewer_family` is never canned: the native one answers, against the real Python function.

use std::path::Path;

use serde_json::Value;

use crate::errors::{is_workflow_class, WorkflowError};
use crate::fingerprint_ops::Frame;
use crate::git::SystemGit;
use crate::ids::SequenceIds;
use crate::pure_state::manual_verdict as mv;
use crate::pure_state::review_audit::{self as audit, ReviewGatePolicy};
use crate::pure_state::review_bundles::{self as bundles, ReviewContentSource, ReviewIo};
use crate::pure_state::review_counts as counts;
use crate::pure_state::review_stages::{self as stages, ManualReview};
use crate::pure_state_ops::{
    json_frame, null_frame, outcome, str_frame, strings_json, BadArgs, Call,
};
use crate::temp::SystemTempRoot;
use crate::wferr::Error;

/// What `py_call` answers for a value: a `str` is a `#str` frame, anything else compact JSON.
pub(crate) fn value_frame(v: &Value) -> Frame {
    match v {
        Value::String(s) => str_frame(s.clone()),
        other => json_frame(other),
    }
}

pub(crate) fn opt_str_frame(s: Option<String>) -> Frame {
    s.map_or_else(|| json_frame(&Value::Null), str_frame)
}

pub(crate) fn error_frame(e: &Error) -> Frame {
    Frame {
        tag: "exception",
        payload: format!("{}: {}", e.class_name(), e.message()).into_bytes(),
    }
}

pub(crate) fn error_outcome<T>(r: Result<T, Error>, ok: impl FnOnce(T) -> Frame) -> Frame {
    match r {
        Ok(v) => ok(v),
        Err(e) => error_frame(&e),
    }
}

/// `None` for an absent or `null` argument.
pub(crate) fn optional<'a>(c: &Call<'a>, index: Option<usize>, name: &str) -> Option<&'a Value> {
    c.get(index, name).filter(|v| !v.is_null())
}

pub(crate) fn opt_string<'a>(
    c: &Call<'a>,
    index: Option<usize>,
    name: &str,
) -> Result<Option<&'a str>, BadArgs> {
    match optional(c, index, name) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(format!("argument {name} must be a string or null")),
    }
}

pub(crate) fn flag(
    c: &Call,
    index: Option<usize>,
    name: &str,
    default: bool,
) -> Result<bool, BadArgs> {
    match c.get(index, name) {
        None => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(format!("argument {name} must be a boolean")),
    }
}

/// A canned answer of a seam.
#[derive(Clone)]
pub(crate) enum Canned {
    Absent,
    Ok(Value),
    Raise(String, String),
}

pub(crate) fn canned(seam: Option<&Value>, key: &str) -> Result<Canned, BadArgs> {
    // an absent key and a `null` are both "not canned" (the wrapper tests `spec is None`)
    let Some(value) = seam.and_then(|s| s.get(key)).filter(|v| !v.is_null()) else {
        return Ok(Canned::Absent);
    };
    match value {
        Value::Object(o) if o.len() == 1 && o.contains_key("raise") => {
            match o["raise"].as_array().map(Vec::as_slice) {
                Some([Value::String(class), Value::String(message)]) => {
                    Ok(Canned::Raise(class.clone(), message.clone()))
                }
                _ => Err(format!("seam {key}: raise needs [class, message]")),
            }
        }
        other => Ok(Canned::Ok(other.clone())),
    }
}

impl Canned {
    fn answer(&self, what: &str) -> Result<Value, WorkflowError> {
        match self {
            Canned::Absent => Err(WorkflowError::builtin(
                "NotImplementedError",
                format!("{what} is not canned by this case"),
            )),
            Canned::Ok(v) => Ok(v.clone()),
            Canned::Raise(class, message) if is_workflow_class(class) => {
                Err(WorkflowError::new(class, message.clone()))
            }
            Canned::Raise(class, _) => Err(WorkflowError::builtin(
                "NotImplementedError",
                format!("{what}: {class} is not a workflow exception class"),
            )),
        }
    }

    fn text(&self, what: &str) -> Result<String, WorkflowError> {
        match self.answer(what)? {
            Value::String(s) => Ok(s),
            _ => Err(WorkflowError::builtin(
                "NotImplementedError",
                format!("{what} must be canned as a string"),
            )),
        }
    }
}

pub(crate) struct CannedContent {
    plan: Canned,
    implementation: Canned,
}

impl CannedContent {
    pub(crate) fn of(seam: Option<&Value>) -> Result<Self, BadArgs> {
        Ok(CannedContent {
            plan: canned(seam, "plan_id")?,
            implementation: canned(seam, "impl_id")?,
        })
    }
}

impl ReviewContentSource for CannedContent {
    fn plan_stage_worktree_id(
        &self,
        _repo_root: &Path,
        _work_item_id: &str,
    ) -> Result<String, Error> {
        Ok(self.plan.text("plan_id")?)
    }

    fn implementation_stage_id(
        &self,
        _repo_root: &Path,
        _base_commit: &Value,
        _work_item_type: &Value,
        _work_item_id: &str,
        _artifacts_path: &str,
    ) -> Result<String, Error> {
        Ok(self.implementation.text("impl_id")?)
    }
}

pub(crate) struct CannedPolicy {
    pub(crate) effective: Canned,
    pub(crate) mode: Canned,
}

impl CannedPolicy {
    pub(crate) fn of(seam: Option<&Value>) -> Result<Self, BadArgs> {
        Ok(CannedPolicy {
            effective: canned(seam, "effective")?,
            mode: canned(seam, "mode")?,
        })
    }
}

impl ReviewGatePolicy for CannedPolicy {
    fn effective_policy(&self, _repo_root: &Path, _state: &Value) -> Result<Value, WorkflowError> {
        self.effective.answer("effective")
    }

    /// The canned `mode`, else the native `gate_mode` (slice GP-1).
    fn gate_mode(
        &self,
        effective: &Value,
        gate_id: &str,
        governing_version: &Value,
    ) -> Result<String, WorkflowError> {
        match self.mode {
            Canned::Absent => crate::gate_policy_evidence::gate_mode(
                effective,
                &Value::String(gate_id.to_owned()),
                governing_version,
            ),
            _ => self.mode.text("mode"),
        }
    }

    /// The native `reviewer_family` (slice GP-1): no case cans it, and the Python wrapper leaves
    /// the real function in place.
    fn reviewer_family(&self, value: &Value) -> Result<Option<String>, WorkflowError> {
        Ok(crate::gate_policy_evidence::reviewer_family(value))
    }
}

fn status_value(status: &bundles::PublicationStatus) -> Value {
    Value::Object(status.fields.clone())
}

/// `Path("")` is `.`: an empty `repo_root` must not become an empty working directory.
pub(crate) fn root_of(text: &str) -> &Path {
    Path::new(if text.is_empty() { "." } else { text })
}

/// Run the op `pure_state.<name>`; `Ok(None)` when `name` is not one of this slice's ops.
pub(crate) fn call(name: &str, c: &Call) -> Result<Option<Frame>, BadArgs> {
    let (a0, a1, a2, a3) = (Some(0), Some(1), Some(2), Some(3));
    let frame = match name {
        // --- review_counts
        "initial_review_round_counts" => outcome(
            counts::initial_review_round_counts(c.value(a0, "governing_workflow_version")?),
            |v| json_frame(&v),
        ),
        "_is_count" => json_frame(&Value::Bool(counts::is_count(c.value(a0, "value")?))),
        "_stage_counts_well_formed" => json_frame(&Value::Bool(counts::stage_counts_well_formed(
            c.value(a0, "value")?,
        ))),
        "review_round_counts_errors" => json_frame(&strings_json(
            counts::review_round_counts_errors(c.value(a0, "value")?),
        )),
        // wrapper: calls `_count_review_round` and answers the work item it changed in place
        "_count_review_round" => {
            let mut work_item = c.value(a0, "work_item")?.clone();
            outcome(
                counts::count_review_round(
                    &mut work_item,
                    c.string(a1, "stage")?,
                    c.string(a2, "role")?,
                ),
                |()| json_frame(&work_item),
            )
        }
        "_ledger_entry" => outcome(
            counts::ledger_entry(
                c.value(a0, "bundle_id")?,
                c.value(a1, "round")?,
                c.string(a2, "now")?,
                optional(c, a3, "audit"),
            ),
            |v| json_frame(&v),
        ),
        // --- review_stages
        "_require_v2_1_plan_review" => {
            null_frame(stages::require_v2_1_plan_review(c.value(a0, "work_item")?))
        }
        "_require_implementation_review_stage_version" => null_frame(
            stages::require_implementation_review_stage_version(c.value(a0, "work_item")?),
        ),
        "_stage_ledger_entries" => outcome(
            stages::stage_ledger_entries(c.value(a0, "work_item")?, c.string(a1, "stage")?),
            |(local, manual)| json_frame(&Value::Array(vec![local, manual])),
        ),
        "_local_approval_round" => outcome(
            stages::local_approval_round(c.value(a0, "work_item")?, c.string(a1, "stage")?),
            |v| value_frame(&v),
        ),
        "check_manual_stage_bundle_id_advisory" => {
            opt_str_frame(stages::check_manual_stage_bundle_id_advisory(
                c.value(a0, "feedback_bundle_id")?,
                c.value(a1, "current_bundle_id")?,
            ))
        }
        "_plan_review_bundle_id_advisory" => opt_str_frame(stages::plan_review_bundle_id_advisory(
            c.value(a0, "current_bundle_id")?,
            c.value(a1, "bundle_id")?,
        )),
        "_plan_review_remedy_withdraw" => str_frame(stages::plan_review_remedy_withdraw(
            c.string(a0, "work_item_id")?,
        )),
        "_not_plan_stage_message" => outcome(
            stages::not_plan_stage_message(
                c.string(a0, "work_item_id")?,
                c.value(a1, "phase")?,
                c.string(a2, "action")?,
            ),
            str_frame,
        ),
        "assert_plan_stage_non_ready_phase" => {
            null_frame(stages::assert_plan_stage_non_ready_phase(
                c.value(a0, "work_item")?,
                c.string(a1, "work_item_id")?,
                c.string(None, "action")?,
            ))
        }
        "_plan_review_binding_record" => outcome(
            stages::plan_review_binding_record(
                c.value(a0, "work_item")?,
                c.string(a1, "work_item_id")?,
            ),
            |v| json_frame(&v),
        ),
        // wrapper: calls `_write_consumed_plan_review_binding` and answers the work item
        "_write_consumed_plan_review_binding" => {
            let mut work_item = c.value(a0, "work_item")?.clone();
            outcome(
                stages::write_consumed_plan_review_binding(
                    &mut work_item,
                    c.value(a1, "review_content_id")?,
                    c.value(a2, "plan_revision")?,
                    c.string(a3, "now")?,
                ),
                |()| json_frame(&work_item),
            )
        }
        "_consumed_plan_review_content_ids" => outcome(
            stages::consumed_plan_review_content_ids(c.value(a0, "work_item")?),
            |ids| json_frame(&strings_json(ids)),
        ),
        "validate_manual_plan_review_preconditions" => {
            null_frame(stages::validate_manual_plan_review_preconditions(
                c.value(a0, "work_item")?,
                c.string(None, "current_review_content_id")?,
                c.string(None, "feedback_role")?,
                c.string(None, "feedback_review_content_id")?,
            ))
        }
        "validate_manual_implementation_review_preconditions" => {
            null_frame(stages::validate_manual_implementation_review_preconditions(
                c.value(a0, "work_item")?,
                c.string(None, "current_review_content_id")?,
                c.string(None, "feedback_role")?,
                c.string(None, "feedback_review_content_id")?,
            ))
        }
        "record_manual_plan_review" | "record_manual_implementation_review" => {
            let review = ManualReview {
                verdict: c.string(None, "verdict")?,
                bundle_id: c.value(None, "bundle_id")?,
                round: c.value(None, "round")?,
                now: c.string(None, "now")?,
                current_review_content_id: c.string(None, "current_review_content_id")?,
                feedback_role: c.string(None, "feedback_role")?,
                feedback_review_content_id: c.string(None, "feedback_review_content_id")?,
                audit: optional(c, None, "audit"),
                verdict_text: opt_string(c, None, "verdict_text")?,
            };
            let (state, id) = (c.value(a0, "state")?, c.string(a1, "work_item_id")?);
            let result = if name == "record_manual_plan_review" {
                stages::record_manual_plan_review(state, id, &review)
            } else {
                stages::record_manual_implementation_review(state, id, &review)
            };
            outcome(result, |v| json_frame(&v))
        }
        // --- manual_verdict
        "_manual_verdict_row_is_two_stage" => outcome(
            mv::manual_verdict_row_is_two_stage(
                c.value(a0, "work_item")?,
                c.string(None, "stage")?,
                flag(c, None, "two_stage_only", false)?,
            ),
            |b| json_frame(&Value::Bool(b)),
        ),
        "select_manual_verdict_row" => outcome(
            mv::select_manual_verdict_row(
                c.value(a0, "work_item")?,
                c.string(None, "stage")?,
                flag(c, None, "two_stage_only", false)?,
            ),
            |v| json_frame(&v),
        ),
        "parse_manual_verdict" => {
            json_frame(&mv::parse_manual_verdict(c.string(a0, "verdict_text")?))
        }
        "require_manual_verdict_fields" => outcome(
            mv::require_manual_verdict_fields(
                c.value(a0, "fields")?,
                flag(c, None, "two_stage", false)?,
            ),
            |v| json_frame(&v),
        ),
        "_manual_verdict_bundle_advisory" => opt_str_frame(mv::manual_verdict_bundle_advisory(
            opt_string(c, a0, "feedback_bundle_id")?,
            c.string(a1, "current_bundle_id")?,
        )),
        // wrapper: `_join_advisories(*advisories)`
        "_join_advisories" => {
            let advisories: Vec<Option<String>> = match c.value(a0, "advisories")? {
                Value::Array(items) => items
                    .iter()
                    .map(|v| match v {
                        Value::Null => Ok(None),
                        Value::String(s) => Ok(Some(s.clone())),
                        _ => Err("advisories holds a non-string".to_owned()),
                    })
                    .collect::<Result<_, _>>()?,
                _ => return Err("argument advisories must be a list".to_owned()),
            };
            opt_str_frame(mv::join_advisories(&advisories))
        }
        // --- review_audit
        "review_stage_gate_context" => {
            let policy = CannedPolicy::of(c.get(Some(4), "seam"))?;
            outcome(
                audit::review_stage_gate_context(
                    &policy,
                    root_of(c.string(a0, "repo_root")?),
                    c.value(a1, "state")?,
                    c.string(a2, "work_item_id")?,
                    c.string(a3, "stage")?,
                ),
                |g| json_frame(&g.to_value()),
            )
        }
        "review_stage_audit" => {
            let policy = CannedPolicy::of(c.get(Some(6), "seam"))?;
            outcome(
                audit::review_stage_audit(
                    &policy,
                    root_of(c.string(a0, "repo_root")?),
                    c.value(a1, "state")?,
                    c.string(a2, "work_item_id")?,
                    c.string(a3, "stage")?,
                    c.string(Some(4), "verdict_text")?,
                    opt_string(c, Some(5), "run_ref")?,
                ),
                |v| json_frame(&v.unwrap_or(Value::Null)),
            )
        }
        // --- review_bundles and the guards that call them
        "read_review_feedback" => error_outcome(
            bundles::read_review_feedback(
                root_of(c.string(a0, "repo_root")?),
                c.string(a1, "work_item_id")?,
            ),
            opt_str_frame,
        ),
        "compute_fresh_plan_review_content_id" => {
            let content = CannedContent::of(c.get(a2, "seam"))?;
            let temp = SystemTempRoot;
            let io = ReviewIo {
                content: &content,
                temp: &temp,
            };
            error_outcome(
                bundles::compute_fresh_plan_review_content_id(
                    root_of(c.string(a0, "repo_root")?),
                    c.string(a1, "work_item_id")?,
                    &io,
                ),
                opt_str_frame,
            )
        }
        "verify_plan_review_bundle" | "verify_implementation_review_bundle" => {
            let content = CannedContent::of(c.get(a3, "seam"))?;
            let temp = SystemTempRoot;
            let io = ReviewIo {
                content: &content,
                temp: &temp,
            };
            let (root, id) = (
                root_of(c.string(a0, "repo_root")?),
                c.string(a1, "work_item_id")?,
            );
            let state = optional(c, a2, "state");
            let result = if name == "verify_plan_review_bundle" {
                bundles::verify_plan_review_bundle(root, id, state, &io)
            } else {
                bundles::verify_implementation_review_bundle(root, id, state, &io)
            };
            error_outcome(result, |v| json_frame(&v))
        }
        "plan_review_publication_status" => {
            let content = CannedContent::of(c.get(a3, "seam"))?;
            let temp = SystemTempRoot;
            let io = ReviewIo {
                content: &content,
                temp: &temp,
            };
            error_outcome(
                bundles::plan_review_publication_status(
                    root_of(c.string(a0, "repo_root")?),
                    c.value(a1, "state")?,
                    c.string(a2, "work_item_id")?,
                    &io,
                ),
                |status| json_frame(&status_value(&status)),
            )
        }
        "assert_plan_review_bundle_bound" => {
            let content = CannedContent::of(c.get(a3, "seam"))?;
            let temp = SystemTempRoot;
            let io = ReviewIo {
                content: &content,
                temp: &temp,
            };
            error_outcome(
                bundles::assert_plan_review_bundle_bound(
                    root_of(c.string(a0, "repo_root")?),
                    c.string(a1, "work_item_id")?,
                    optional(c, a2, "state"),
                    &io,
                ),
                opt_str_frame,
            )
        }
        "_two_stage_manual_verdict_guards" => {
            let content = CannedContent::of(c.get(Some(6), "seam"))?;
            let temp = SystemTempRoot;
            let io = ReviewIo {
                content: &content,
                temp: &temp,
            };
            let git = SystemGit::default();
            error_outcome(
                mv::two_stage_manual_verdict_guards(
                    &mv::GuardEnv { git: &git, io: &io },
                    root_of(c.string(a0, "repo_root")?),
                    c.value(a1, "state")?,
                    c.string(a2, "work_item_id")?,
                    c.string(a3, "stage")?,
                    c.string(Some(4), "verdict_text")?,
                    c.value(Some(5), "fields")?,
                ),
                |v| json_frame(&v),
            )
        }
        // wrapper: `uuid.uuid4().hex` is the counter 1, 2, ... (D-005); the warning goes to stderr
        "_record_manual_stage_baseline" => {
            let git = SystemGit::default();
            let ids = SequenceIds::new();
            let request = mv::StageBaselineRequest {
                stage: c.string(a3, "stage")?,
                status: c.string(Some(4), "status")?,
                review_content_id: c.string(Some(5), "review_content_id")?,
                bundle_id: opt_string(c, Some(6), "bundle_id")?,
                verdict_text: c.string(Some(7), "verdict_text")?,
                now: c.string(Some(8), "now")?,
            };
            error_outcome(
                mv::record_manual_stage_baseline(
                    &git,
                    &ids,
                    &mut std::io::stderr(),
                    root_of(c.string(a0, "repo_root")?),
                    c.string(a1, "work_item_id")?,
                    c.value(a2, "new_state")?,
                    &request,
                ),
                |revision| json_frame(&revision.map_or(Value::Null, |n| n.to_value())),
            )
        }
        _ => return crate::pure_state_ops3::call(name, c),
    };
    Ok(Some(frame))
}
