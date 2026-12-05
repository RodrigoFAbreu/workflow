//! The parity-harness operations of slice 3c-4b (the acceptance, finding, reopen and gate-policy
//! adoption helpers): the `pure_state.<function>` ops of `workflow-core-parity-shim`, dispatched
//! from `pure_state_ops5`. Arguments and frames follow slices 3c-1 to 3c-4a; the Python wrappers
//! (`ps6_*` in `rust/parity/adapters/parity_wrappers.py`) turn a `repo_root` string into a `Path`
//! and patch the gate-policy seam in.
//!
//! The gate policy is canned from a `seam` argument: an object whose key is a
//! `workflow_gate_policy` function name and whose value is `{"ret": <answer>}` or
//! `{"raise": [class, text]}`. `policy_digest` answers its first call from `policy_digest` and a
//! later one from `policy_digest_resolved` (the one it falls back to is `policy_digest`).
//! `is_retired_legacy_item` cannot raise (GP-1's native signature); it answers `false` when it is
//! not canned. The Python side of an `EvidenceRefusedError` takes its `code` from the text before
//! the first `: `.

use std::cell::Cell;
use std::path::Path;

use serde_json::{Map, Value};

use crate::errors::WorkflowError;
use crate::fingerprint_ops::Frame;
use crate::git::SystemGit;
use crate::pure_state::gate_policy_seam::GatePolicySeam;
use crate::pure_state::{acceptance, adoption, findings, gate_reach, reopen};
use crate::pure_state_ops::{json_frame, null_frame, outcome, strings_json, BadArgs, Call};
use crate::pure_state_ops4::{root_of, value_frame};

fn string_list(list: Vec<String>) -> Value {
    strings_json(list)
}

/// The canned answers of `workflow_gate_policy` for one case.
pub(crate) struct CannedSeam {
    map: Map<String, Value>,
    digest_calls: Cell<u32>,
}

impl CannedSeam {
    pub(crate) fn of(seam: Option<&Value>) -> Result<Self, BadArgs> {
        let map = match seam {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(o)) => o.clone(),
            Some(_) => return Err("argument seam must be an object or null".to_string()),
        };
        for (name, spec) in &map {
            let ok = matches!(spec, Value::Object(o)
            if o.keys().all(|k| matches!(k.as_str(), "ret" | "raise" | "expect" | "ret_by_arg"))
                && (o.contains_key("ret") || o.contains_key("ret_by_arg")
                    || o.get("raise").is_some_and(|r| {
                        matches!(r.as_array().map(Vec::as_slice),
                            Some([Value::String(_), Value::String(_)]))
                    })));
            if !ok {
                return Err(format!(
                    "seam {name}: needs {{ret}}, {{ret_by_arg}} or {{raise: [class, text]}}, with an optional expect"
                ));
            }
        }
        Ok(CannedSeam {
            map,
            digest_calls: Cell::new(0),
        })
    }

    fn answer_of(&self, key: &str, what: &str) -> Result<Value, WorkflowError> {
        let Some(Value::Object(spec)) = self.map.get(key) else {
            return Err(WorkflowError::builtin(
                "NotImplementedError",
                format!("{what} is not canned by this case"),
            ));
        };
        if let Some(Value::Array(raise)) = spec.get("raise") {
            let (Some(class), Some(text)) = (raise[0].as_str(), raise[1].as_str()) else {
                unreachable!("validated in of()")
            };
            return Err(if class == "EvidenceRefusedError" {
                let (code, rest) = text.split_once(": ").unwrap_or((text, ""));
                WorkflowError::evidence_refused(code, rest)
            } else if crate::errors::is_workflow_class(class) {
                WorkflowError::new(class, text)
            } else {
                WorkflowError::builtin(
                    "NotImplementedError",
                    format!("{what}: {class} is not a workflow exception class"),
                )
            });
        }
        Ok(spec["ret"].clone())
    }

    fn answer(&self, name: &str) -> Result<Value, WorkflowError> {
        self.answer_of(name, name)
    }

    /// `answer` for a call whose arguments the case pins: `expect` lists the arguments (without
    /// `repo_root`) and `ret_by_arg` maps the compact sorted JSON of the arguments to the answer.
    fn answer_args(&self, name: &str, args: &[&Value]) -> Result<Value, WorkflowError> {
        self.answer_args_of(name, name, args)
    }

    fn answer_args_of(
        &self,
        key: &str,
        name: &str,
        args: &[&Value],
    ) -> Result<Value, WorkflowError> {
        if let Some(Value::Object(spec)) = self.map.get(key) {
            if let Some(Value::Array(expect)) = spec.get("expect") {
                let same =
                    expect.len() == args.len() && expect.iter().zip(args).all(|(e, a)| e == *a);
                if !same {
                    return Err(WorkflowError::builtin(
                        "NotImplementedError",
                        format!("{name}: unexpected arguments"),
                    ));
                }
            }
            if let Some(Value::Object(by_arg)) = spec.get("ret_by_arg") {
                let key = String::from_utf8(
                    crate::json::compact_sorted_bytes(&Value::Array(
                        args.iter().map(|a| (*a).clone()).collect(),
                    ))
                    .expect("a frame value holds no float"),
                )
                .expect("UTF-8");
                return by_arg.get(&key).cloned().ok_or_else(|| {
                    WorkflowError::builtin(
                        "NotImplementedError",
                        format!("{name}: no answer for the arguments"),
                    )
                });
            }
        }
        self.answer_of(key, name)
    }

    fn list_args(&self, name: &str, args: &[&Value]) -> Result<Vec<String>, WorkflowError> {
        match self.answer_args(name, args)? {
            Value::Array(items) => Ok(items
                .iter()
                .map(|v| v.as_str().unwrap_or_default().to_string())
                .collect()),
            _ => Err(WorkflowError::builtin(
                "NotImplementedError",
                format!("{name} must be canned as a list"),
            )),
        }
    }
}

impl GatePolicySeam for CannedSeam {
    fn validate_policy(&self, policy: &Value) -> Result<(), WorkflowError> {
        self.answer_args("validate_policy", &[policy]).map(|_| ())
    }
    fn resolve_policy(&self, policy: &Value) -> Result<Value, WorkflowError> {
        self.answer_args("resolve_policy", &[policy])
    }
    fn policy_digest(&self, policy: &Value) -> Result<String, WorkflowError> {
        let n = self.digest_calls.get();
        self.digest_calls.set(n + 1);
        let key = if n > 0 && self.map.contains_key("policy_digest_resolved") {
            "policy_digest_resolved"
        } else {
            "policy_digest"
        };
        if !self.map.contains_key(key) {
            return Err(WorkflowError::builtin(
                "NotImplementedError",
                "policy_digest is not canned by this case",
            ));
        }
        match self.answer_args_of(key, "policy_digest", &[policy])? {
            Value::String(s) => Ok(s),
            _ => Err(WorkflowError::builtin(
                "NotImplementedError",
                "policy_digest must be canned as a string",
            )),
        }
    }
    fn validate_gate_policy_confirmation(
        &self,
        text: &Value,
        digest: &Value,
    ) -> Result<(), WorkflowError> {
        self.answer_args("validate_gate_policy_confirmation", &[text, digest])
            .map(|_| ())
    }
    fn adoption_record_errors(&self, record: &Value) -> Result<Vec<String>, WorkflowError> {
        self.list_args("adoption_record_errors", &[record])
    }
    fn adoption_lowering(
        &self,
        adoption_before: &Value,
        floor_before: &Value,
        policy: &Value,
    ) -> Result<Vec<String>, WorkflowError> {
        self.list_args(
            "adoption_lowering",
            &[adoption_before, floor_before, policy],
        )
    }
    fn assert_gate_policy_fields_unchanged_or_tightened(
        &self,
        _repo_root: &Path,
        commit: &Value,
    ) -> Result<(), WorkflowError> {
        self.answer_args(
            "assert_gate_policy_fields_unchanged_or_tightened",
            &[commit],
        )
        .map(|_| ())
    }
    fn effective_policy(&self, _repo_root: &Path, state: &Value) -> Result<Value, WorkflowError> {
        self.answer_args("effective_policy", &[state])
    }
    fn reopen_candidate(
        &self,
        _repo_root: &Path,
        state: &Value,
        work_item_id: &Value,
        policy: &Value,
    ) -> Result<Value, WorkflowError> {
        self.answer_args("reopen_candidate", &[state, work_item_id, policy])
    }
    fn gate_evidence_of(&self, work_item: &Value) -> Result<Value, WorkflowError> {
        self.answer_args("gate_evidence_of", &[work_item])
    }
    fn is_retired_legacy_item(&self, _work_item: &Value) -> bool {
        matches!(self.answer("is_retired_legacy_item"), Ok(Value::Bool(true)))
    }
    fn pr_key_actionable(
        &self,
        policy: &Value,
        fact: &Value,
        cause: &Value,
    ) -> Result<bool, WorkflowError> {
        Ok(self.answer_args("pr_key_actionable", &[policy, fact, cause])? == Value::Bool(true))
    }
    fn position_of(
        &self,
        _repo_root: &Path,
        work_item_id: &Value,
        work_item: &Value,
        head: &Value,
        identity_at_head: &Value,
    ) -> Result<Value, WorkflowError> {
        self.answer_args(
            "position_of",
            &[work_item_id, work_item, head, identity_at_head],
        )
    }
    fn evidential_causes(
        &self,
        position: &Value,
        fact: &Value,
    ) -> Result<Vec<String>, WorkflowError> {
        self.list_args("evidential_causes", &[position, fact])
    }
    fn cause_key(&self, cause: &Value, fact: &Value) -> Result<Option<String>, WorkflowError> {
        Ok(self
            .answer_args("cause_key", &[cause, fact])?
            .as_str()
            .map(str::to_string))
    }
    fn acceptance_trust(&self) -> Result<Value, WorkflowError> {
        self.answer("acceptance_trust")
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
    let seam = |index: Option<usize>| CannedSeam::of(c.get(index, "seam"));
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
                &seam(None)?,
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
                &seam(None)?,
                c.value(a0, "adoption_before")?,
                c.value(a1, "floor_before")?,
                c.value(a2, "policy")?,
            ),
            |l| json_frame(&string_list(l)),
        ),
        "assert_gate_policy_fields_unchanged_or_tightened" => {
            null_frame(adoption::assert_gate_policy_fields_unchanged_or_tightened(
                &seam(None)?,
                root_of(c.string(a0, "repo_root")?),
                c.value(a1, "commit")?,
            ))
        }
        "record_gate_policy_adoption" => outcome(
            adoption::record_gate_policy_adoption(
                &seam(None)?,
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
                &seam(None)?,
                c.value(a0, "state")?,
                c.value(None, "policy")?,
                c.value(None, "confirmation")?,
                c.value(None, "now")?,
                c.value(None, "lowered")?,
            ),
            |v| json_frame(&key_order(&v)),
        ),
        "key_order_of_reopen_work_item" => outcome(
            reopen::reopen_work_item(
                &seam(None)?,
                c.value(a0, "state")?,
                c.value(a1, "work_item_id")?,
                c.value(None, "cause")?,
                c.value(None, "fact")?,
                c.value(None, "now")?,
                root_of(c.string(None, "repo_root")?),
            ),
            |v| json_frame(&key_order(&v)),
        ),
        "open_bundles_staled_by_adoption" => outcome(
            adoption::open_bundles_staled_by_adoption(c.value(a0, "state")?),
            |l| json_frame(&Value::Array(l)),
        ),
        "reopen_work_item" => outcome(
            reopen::reopen_work_item(
                &seam(None)?,
                c.value(a0, "state")?,
                c.value(a1, "work_item_id")?,
                c.value(None, "cause")?,
                c.value(None, "fact")?,
                c.value(None, "now")?,
                root_of(c.string(None, "repo_root")?),
            ),
            |v| json_frame(&v),
        ),
        "reopen_for_stored_fact" => outcome(
            reopen::reopen_for_stored_fact(
                &seam(None)?,
                root_of(c.string(a0, "repo_root")?),
                c.value(a1, "state")?,
                c.value(a2, "work_item_id")?,
                c.value(None, "now")?,
            ),
            |(state, outcome)| json_frame(&Value::Array(vec![state, outcome])),
        ),
        _ => return crate::pure_state_ops4::call(name, c),
    };
    Ok(Some(frame))
}
