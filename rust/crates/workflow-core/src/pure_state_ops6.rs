//! The parity-harness operations of slice 3c-4b (the acceptance, finding, reopen and gate-policy
//! adoption helpers): the `pure_state.<function>` ops of `workflow-core-parity-shim`, dispatched
//! from `pure_state_ops5`. Arguments and frames follow slices 3c-1 to 3c-4a; the Python wrappers
//! (`ps6_*` in `rust/parity/adapters/parity_wrappers.py`) turn a `repo_root` string into a `Path`
//! and patch the gate-policy seam in.
//!
//! The 11 `workflow_gate_policy` functions slice GP-1 ported and the two of slice GP-2
//! (`effective_policy`, `assert_gate_policy_fields_unchanged_or_tightened`) run natively on both
//! sides. Only the two calls of [`crate::pure_state::gate_policy_seam::GatePolicySeam`] that slice
//! GP-3 ports (`reopen_candidate`, `position_of`) are canned, from a `seam` argument: an object whose key is the function name
//! and whose value is `{"ret": <answer>}` or `{"raise": [class, text]}` (optionally with
//! `expect` or `ret_by_arg`). The Python side of an `EvidenceRefusedError` takes its `code` from
//! the text before the first `: `.

use std::path::Path;

use serde_json::Value;

use crate::errors::WorkflowError;
use crate::fingerprint_ops::Frame;
use crate::gate_policy_evidence_git::NativeGatePolicy;
use crate::gate_policy_history::{Gp, GpCache};
use crate::git::{GitRunner, SystemGit};
use crate::pure_state::gate_policy_seam::GatePolicySeam;
use crate::pure_state::{acceptance, adoption, findings, gate_reach, reopen};
use crate::pure_state_ops::{json_frame, null_frame, outcome, strings_json, BadArgs, Call};
use crate::pure_state_ops4::{error_outcome, root_of, value_frame};
use crate::wferr::Error;

fn string_list(list: Vec<String>) -> Value {
    strings_json(list)
}

/// The canned answers of `workflow_gate_policy` for one case. It mirrors `_ps6_answer` of the
/// Python wrapper, including what it does with a malformed case, so a bad case is the same
/// exception on both sides (and never a panic).
pub(crate) struct CannedSeam {
    /// `seam or {}` when it is a dict, else the value that has no `.get`.
    seam: Value,
}

fn malformed(key: &str) -> WorkflowError {
    WorkflowError::builtin("ValueError", format!("seam {key}: malformed spec"))
}

impl CannedSeam {
    pub(crate) fn of(seam: Option<&Value>) -> Result<Self, BadArgs> {
        Ok(CannedSeam {
            seam: seam.cloned().unwrap_or(Value::Null),
        })
    }

    /// `_ps6_answer(seam, key, what, args)`.
    fn answer_args(&self, key: &str, args: &[&Value]) -> Result<Value, WorkflowError> {
        let spec = match &self.seam {
            Value::Object(o) => o.get(key),
            other if !crate::pyfmt::py_truthy(other) => None,
            other => {
                return Err(WorkflowError::builtin(
                    "AttributeError",
                    format!(
                        "'{}' object has no attribute 'get'",
                        crate::pyfmt::py_type_name(other)
                    ),
                ))
            }
        };
        let spec = match spec {
            None | Some(Value::Null) => {
                return Err(WorkflowError::builtin(
                    "NotImplementedError",
                    format!("{key} is not canned by this case"),
                ))
            }
            Some(Value::Object(o)) => o,
            Some(_) => return Err(malformed(key)),
        };
        let raise = match spec.get("raise") {
            None => None,
            Some(Value::Array(r)) => match r.as_slice() {
                [Value::String(class), Value::String(text)] => {
                    Some((class.as_str(), text.as_str()))
                }
                _ => return Err(malformed(key)),
            },
            Some(_) => return Err(malformed(key)),
        };
        if spec.get("ret_by_arg").is_some_and(|r| !r.is_object()) {
            return Err(malformed(key));
        }
        if let Some(expect) = spec.get("expect") {
            let same = matches!(expect, Value::Array(e)
                if e.len() == args.len() && e.iter().zip(args).all(|(x, a)| crate::pyfmt::py_eq(x, a)));
            if !same {
                return Err(WorkflowError::builtin(
                    "NotImplementedError",
                    format!("{key}: unexpected arguments"),
                ));
            }
        }
        if let Some(Value::Object(by_arg)) = spec.get("ret_by_arg") {
            let text = crate::json::compact_sorted_bytes(&Value::Array(
                args.iter().map(|a| (*a).clone()).collect(),
            ))
            .ok()
            .and_then(|b| String::from_utf8(b).ok());
            return text.and_then(|t| by_arg.get(&t).cloned()).ok_or_else(|| {
                WorkflowError::builtin(
                    "NotImplementedError",
                    format!("{key}: no answer for the arguments"),
                )
            });
        }
        if let Some((class, text)) = raise {
            return Err(if class == "EvidenceRefusedError" {
                let code = text.split_once(": ").map_or(text, |(c, _)| c);
                WorkflowError::evidence_refused_text(code, text)
            } else if crate::errors::is_workflow_class(class) {
                WorkflowError::new(class, text)
            } else {
                WorkflowError::builtin(
                    "ValueError",
                    format!("seam {key}: {class} is not a workflow exception class"),
                )
            });
        }
        Ok(spec.get("ret").cloned().unwrap_or(Value::Null))
    }
}

impl GatePolicySeam for CannedSeam {
    fn reopen_candidate(
        &self,
        _repo_root: &Path,
        state: &Value,
        work_item_id: &Value,
        policy: &Value,
    ) -> Result<Value, Error> {
        Ok(self.answer_args("reopen_candidate", &[state, work_item_id, policy])?)
    }
    fn position_of(
        &self,
        _repo_root: &Path,
        work_item_id: &Value,
        work_item: &Value,
        head: &Value,
        identity_at_head: &Value,
    ) -> Result<Value, Error> {
        Ok(self.answer_args(
            "position_of",
            &[work_item_id, work_item, head, identity_at_head],
        )?)
    }
}

/// The seam of one call: the case's canned answers, or the native GP-3 functions.
fn seam_of<'a>(canned: &'a Option<CannedSeam>, cx: Gp<'a>) -> Box<dyn GatePolicySeam + 'a> {
    match canned {
        Some(c) => Box::new(CannedSeamRef(c)),
        None => Box::new(NativeGatePolicy { cx }),
    }
}

struct CannedSeamRef<'a>(&'a CannedSeam);

impl GatePolicySeam for CannedSeamRef<'_> {
    fn reopen_candidate(
        &self,
        repo_root: &Path,
        state: &Value,
        work_item_id: &Value,
        policy: &Value,
    ) -> Result<Value, Error> {
        self.0
            .reopen_candidate(repo_root, state, work_item_id, policy)
    }
    fn position_of(
        &self,
        repo_root: &Path,
        work_item_id: &Value,
        work_item: &Value,
        head: &Value,
        identity_at_head: &Value,
    ) -> Result<Value, Error> {
        self.0
            .position_of(repo_root, work_item_id, work_item, head, identity_at_head)
    }
}

/// The key order of every object of `value`: an object as `[[key, order(item)], ...]` (the
/// harness frame sorts keys, so this is how a case pins the insertion order a state write keeps).
fn key_order(value: &Value) -> Value {
    match value {
        Value::Object(o) => Value::Array(
            o.iter()
                .map(|(k, v)| Value::Array(vec![Value::String(k.clone()), key_order(v)]))
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(key_order).collect()),
        other => other.clone(),
    }
}

/// Run the op `pure_state.<name>`; `Ok(None)` when `name` is not one of this slice's ops.
pub(crate) fn call(name: &str, c: &Call) -> Result<Option<Frame>, BadArgs> {
    let (a0, a1, a2) = (Some(0), Some(1), Some(2));
    // A case without a `seam` argument runs the native GP-3 functions (the Python wrapper's
    // sentinel default); an explicit `seam`, `null` included, is canned.
    let canned = match c.get(None, "seam") {
        Some(spec) => Some(CannedSeam::of(Some(spec))?),
        None => None,
    };
    let frame = match name {
        "milestone_complete_gate_reachable" => {
            value_frame(&gate_reach::milestone_complete_gate_reachable(
                c.value(None, "phase")?,
                c.value(None, "is_terminal")?,
            ))
        }
        "approval_gate_reachable" => json_frame(&Value::Bool(gate_reach::approval_gate_reachable(
            c.value(a0, "latest_round_status")?,
        ))),
        "technical_approval_gate_reachable" => outcome(
            gate_reach::technical_approval_gate_reachable(&gate_reach::TechnicalGateInputs {
                latest_round_status: c.value(None, "latest_round_status")?,
                protected_path_dirty: c.value(None, "protected_path_dirty")?,
                head_matches_reviewed_implementation_head: c
                    .value(None, "head_matches_reviewed_implementation_head")?,
                pinned_block: c.get(None, "pinned_block").unwrap_or(&Value::Bool(false)),
                governing_workflow_version: c.value(None, "governing_workflow_version")?,
                implementation_review_stages: c.value(None, "implementation_review_stages")?,
                current_review_content_id: c.value(None, "current_review_content_id")?,
            }),
            |b| json_frame(&Value::Bool(b)),
        ),
        "_gate_status" => json_frame(&gate_reach::gate_status(
            c.value(a0, "reachable")?,
            c.value(a1, "cause")?,
            c.value(a2, "inputs")?,
        )),
        "is_technical_review_block_pinned" => outcome(
            gate_reach::is_technical_review_block_pinned(
                c.value(a0, "work_item")?,
                c.value(a1, "bundle_id")?,
            ),
            |b| json_frame(&Value::Bool(b)),
        ),
        "_acceptance_reachability_blocker" => {
            let git = SystemGit::default();
            outcome(
                gate_reach::acceptance_reachability_blocker(
                    &git,
                    root_of(c.string(a0, "repo_root")?),
                    c.value(a1, "work_item_id")?,
                    c.value(a2, "work_item")?,
                ),
                |v| json_frame(&v.unwrap_or(Value::Null)),
            )
        }
        "_finding_label" => outcome(findings::finding_label(c.value(a0, "item")?), |s| {
            crate::pure_state_ops::str_frame(s)
        }),
        "assert_finding_dispositions_recorded" => {
            null_frame(findings::assert_finding_dispositions_recorded(
                c.string(a0, "repo_root")?,
                c.value(a1, "state")?,
                c.value(a2, "work_item_id")?,
            ))
        }
        "finding_dispositions_skeleton" => outcome(
            findings::finding_dispositions_skeleton(
                c.value(a0, "report")?,
                c.value(a1, "work_item_id")?,
            ),
            |v| json_frame(&v),
        ),
        "_finding_dispositions_cli" => {
            let (code, stdout) = findings::finding_dispositions_cli(
                root_of(c.string(a0, "repo_root")?),
                c.value(a1, "work_item_id")?,
            );
            json_frame(&Value::Array(vec![
                Value::from(code),
                Value::String(stdout),
            ]))
        }
        "build_acceptance_satisfaction" => outcome(
            acceptance::build_acceptance_satisfaction(
                c.value(a0, "evaluation")?,
                c.value(None, "now")?,
                c.string(None, "workflow_release")?,
            ),
            |v| json_frame(&v),
        ),
        "acceptance_satisfied_by_trailer" => outcome(
            acceptance::acceptance_satisfied_by_trailer(c.value(a0, "record")?),
            crate::pure_state_ops::str_frame,
        ),
        "gate_policy_adoption_lowering" => outcome(
            adoption::gate_policy_adoption_lowering(
                c.value(a0, "adoption_before")?,
                c.value(a1, "floor_before")?,
                c.value(a2, "policy")?,
            ),
            |l| json_frame(&string_list(l)),
        ),
        "assert_gate_policy_fields_unchanged_or_tightened" => {
            let (git, cache) = (SystemGit::default(), GpCache::new());
            let cx = Gp::new(&git as &dyn GitRunner, &cache);
            error_outcome(
                adoption::assert_gate_policy_fields_unchanged_or_tightened(
                    cx,
                    root_of(c.string(a0, "repo_root")?),
                    c.value(a1, "commit")?,
                ),
                |()| json_frame(&Value::Null),
            )
        }
        "record_gate_policy_adoption" => outcome(
            adoption::record_gate_policy_adoption(
                c.value(a0, "state")?,
                c.value(None, "policy")?,
                c.value(None, "confirmation")?,
                c.value(None, "now")?,
                c.value(None, "lowered")?,
            ),
            |v| json_frame(&v),
        ),
        "key_order_of_record_gate_policy_adoption" => outcome(
            adoption::record_gate_policy_adoption(
                c.value(a0, "state")?,
                c.value(None, "policy")?,
                c.value(None, "confirmation")?,
                c.value(None, "now")?,
                c.value(None, "lowered")?,
            ),
            |v| json_frame(&key_order(&v)),
        ),
        "key_order_of_reopen_work_item" => {
            let (git, cache) = (SystemGit::default(), GpCache::new());
            let cx = Gp::new(&git as &dyn GitRunner, &cache);
            let seam = seam_of(&canned, cx);
            error_outcome(
                reopen::reopen_work_item(
                    cx,
                    &*seam,
                    c.value(a0, "state")?,
                    c.value(a1, "work_item_id")?,
                    c.value(None, "cause")?,
                    c.value(None, "fact")?,
                    c.value(None, "now")?,
                    root_of(c.string(None, "repo_root")?),
                ),
                |v| json_frame(&key_order(&v)),
            )
        }
        "open_bundles_staled_by_adoption" => outcome(
            adoption::open_bundles_staled_by_adoption(c.value(a0, "state")?),
            |l| json_frame(&Value::Array(l)),
        ),
        "reopen_work_item" => {
            let (git, cache) = (SystemGit::default(), GpCache::new());
            let cx = Gp::new(&git as &dyn GitRunner, &cache);
            let seam = seam_of(&canned, cx);
            error_outcome(
                reopen::reopen_work_item(
                    cx,
                    &*seam,
                    c.value(a0, "state")?,
                    c.value(a1, "work_item_id")?,
                    c.value(None, "cause")?,
                    c.value(None, "fact")?,
                    c.value(None, "now")?,
                    root_of(c.string(None, "repo_root")?),
                ),
                |v| json_frame(&v),
            )
        }
        "reopen_for_stored_fact" => {
            let (git, cache) = (SystemGit::default(), GpCache::new());
            let cx = Gp::new(&git as &dyn GitRunner, &cache);
            let seam = seam_of(&canned, cx);
            error_outcome(
                reopen::reopen_for_stored_fact(
                    cx,
                    &*seam,
                    root_of(c.string(a0, "repo_root")?),
                    c.value(a1, "state")?,
                    c.value(a2, "work_item_id")?,
                    c.value(None, "now")?,
                ),
                |(state, outcome)| json_frame(&Value::Array(vec![state, outcome])),
            )
        }
        _ => return crate::pure_state_ops4::call(name, c),
    };
    Ok(Some(frame))
}
