//! The parity-harness operations of slice 5p (the policy evidence and approval records of
//! `workflow_state.py`): the `pure_state.<function>` ops of `workflow-core-parity-shim`,
//! dispatched from `pure_state_ops13` with the unstripped name; any other name is handed on to
//! `pure_state_ops15`, the end of the chain. The Python
//! wrappers are the `ps14_*` functions of `rust/parity/adapters/parity_wrappers.py`.
//!
//! `local_review_audit` answers the audit or `null`; its `seam` cans the effective policy (and
//! the mode) as slice 3c-3's `review_stage_audit` op does, and `"@native"` reads the repository
//! (after the `setup` steps) with the native gate policy. `build_policy_approval_record` and
//! `assert_policy_still_satisfied` run the `setup` steps, then the call against the real git with
//! one `GpCache`; their `gate_status` cans the two gate-status functions of `evaluate_gate`, as
//! slice GP-3's ops do (`"@native"` runs the native ones). A dict is answered as its
//! `json.dumps(indent=2)` text, so a case sees the key order Python built;
//! `create_remediation_child_work_item` answers `{child_id, state}` and `mark_pr_key_applied`
//! `{same, state}` (`same`: the input itself came back, Python's `result is state`).

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::fingerprint_ops::Frame;
use crate::gate_policy::GatePolicy;
use crate::gate_policy_evidence_git::ReviewGateStatusSeam;
use crate::gate_policy_evidence_git_ops::CannedStatus;
use crate::gate_policy_history::{Gp, GpCache};
use crate::gate_policy_history_ops::run_steps;
use crate::git::{GitRunner, SystemGit};
use crate::git_transitions_5f_policy::NativeReviewGateStatus;
use crate::policy_records_git as pg;
use crate::pure_state::policy_records as pr;
use crate::pure_state::review_audit::ReviewGatePolicy;
use crate::pure_state_ops::{json_frame, null_frame, outcome, str_frame, BadArgs, Call};
use crate::pure_state_ops4::{error_frame, error_outcome, root_of, CannedPolicy};
use crate::pyfmt::dumps::dumps_indent2;
use crate::pyfmt::os::py_normalize;
use crate::temp::FixedRootTemp;
use crate::wferr::Error;

fn dumped(value: &Value) -> Result<String, Error> {
    Ok(dumps_indent2(value)?)
}

fn is_native(seam: Option<&Value>) -> bool {
    matches!(seam, Some(Value::String(s)) if s == "@native")
}

/// The git-reaching ops: `setup`, then the call with the real git, one cache and the gate-status
/// seam the case names.
fn with_repo(
    c: &Call,
    f: impl FnOnce(Gp<'_>, &dyn ReviewGateStatusSeam, &Path) -> Result<Frame, BadArgs>,
) -> Result<Frame, BadArgs> {
    let root: PathBuf = py_normalize(Path::new(c.string(Some(0), "repo_root")?));
    run_steps(c.get(None, "setup"))?;
    let git = SystemGit::default();
    let cache = GpCache::new();
    let cx = Gp::new(&git as &dyn GitRunner, &cache);
    let canned = CannedStatus(c.get(None, "gate_status"));
    let temp = FixedRootTemp::new(".");
    let native = NativeReviewGateStatus {
        git: &git,
        temp: &temp,
    };
    let status: &dyn ReviewGateStatusSeam = if is_native(c.get(None, "gate_status")) {
        &native
    } else {
        &canned
    };
    f(cx, status, &root)
}

/// Run the op `pure_state.<name>` of this slice, or hand it on to `pure_state_ops15`. The
/// name arrives unstripped: an `ordered_` prefix is not an alias of these ops.
pub(crate) fn call(name: &str, c: &Call) -> Result<Option<Frame>, BadArgs> {
    let (a0, a1, a2, a3) = (Some(0), Some(1), Some(2), Some(3));
    let frame = match name {
        "local_review_audit" => {
            let seam = c.get(None, "seam");
            let git = SystemGit::default();
            let native = GatePolicy::new(&git);
            let canned;
            let policy: &dyn ReviewGatePolicy = if is_native(seam) {
                run_steps(c.get(None, "setup"))?;
                &native
            } else {
                canned = CannedPolicy::of(seam)?;
                &canned
            };
            outcome(
                pr::local_review_audit(
                    policy,
                    root_of(c.string(a0, "repo_root")?),
                    c.value(a1, "state")?,
                    c.string(a2, "work_item_id")?,
                    c.string(a3, "stage")?,
                    c.string(None, "feedback_text")?,
                    c.string(None, "feedback_path")?,
                ),
                |v| json_frame(&v.unwrap_or(Value::Null)),
            )
        }
        "policy_ledger_inputs" => error_outcome(
            pr::policy_ledger_inputs(c.value(a0, "entry")?)
                .map_err(Error::from)
                .and_then(|v| dumped(&v)),
            str_frame,
        ),
        "build_policy_evidence" => {
            c.string(a0, "repo_root")?;
            error_outcome(
                pr::build_policy_evidence(
                    c.value(a1, "state")?,
                    c.value(a2, "evaluation")?,
                    c.string(None, "now")?,
                )
                .and_then(|v| dumped(&v)),
                str_frame,
            )
        }
        "gate_satisfied_by_trailer" => error_outcome(
            pr::gate_satisfied_by_trailer(c.value(a0, "record")?),
            str_frame,
        ),
        "build_policy_approval_record" => with_repo(c, |cx, status, root| {
            Ok(error_outcome(
                pg::build_policy_approval_record(
                    cx,
                    status,
                    root,
                    c.value(a1, "state")?,
                    c.string(a2, "work_item_id")?,
                    c.string(a3, "stage")?,
                    c.string(None, "now")?,
                )
                .and_then(|v| dumped(&v)),
                str_frame,
            ))
        })?,
        "assert_policy_still_satisfied" => with_repo(c, |cx, status, root| {
            Ok(
                match pg::assert_policy_still_satisfied(
                    cx,
                    status,
                    root,
                    c.value(a1, "state")?,
                    c.string(a2, "work_item_id")?,
                    c.string(a3, "stage")?,
                    c.value(Some(4), "record")?,
                ) {
                    Ok(()) => null_frame(Ok(())),
                    Err(e) => error_frame(&e),
                },
            )
        })?,
        "create_remediation_child_work_item" => {
            let child = pr::RemediationChild {
                parent_work_item_id: c.string(None, "parent_work_item_id")?,
                plan_path: c.string(None, "plan_path")?,
                registry_path: c.string(None, "registry_path")?,
                base_commit: c.string(None, "base_commit")?,
                now: c.string(None, "now")?,
            };
            match pr::create_remediation_child_work_item(
                c.value(a0, "state")?,
                c.value(a1, "config")?,
                &child,
            )
            .and_then(|(state, id)| Ok((dumped(&state)?, id)))
            {
                Ok((text, id)) => json_frame(&json!({"child_id": id, "state": text})),
                Err(e) => error_frame(&e),
            }
        }
        "mark_pr_key_applied" => {
            let state = c.value(a0, "state")?;
            match pr::mark_pr_key_applied(
                state,
                c.string(a1, "work_item_id")?,
                c.string(a2, "key")?,
                c.string(a3, "now")?,
            ) {
                Ok(out) => {
                    let same = matches!(out, Cow::Borrowed(_));
                    match dumped(&out) {
                        Ok(text) => json_frame(&json!({"same": same, "state": text})),
                        Err(e) => error_frame(&e),
                    }
                }
                Err(e) => error_frame(&e),
            }
        }
        _ => return crate::pure_state_ops15::call(name, c),
    };
    Ok(Some(frame))
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Map};

    use crate::pure_state_ops::call;

    /// The ops of slice 5p are reached through ops8 to ops13 with the name
    /// unstripped, so they do not answer to `pure_state.ordered_<op>`: the dispatcher refuses
    /// those as it refuses any unknown op.
    #[test]
    fn ordered_prefix_is_not_an_alias_of_a_slice_5p_op() {
        let kwargs = Map::new();
        let args = [json!({"policy_evidence": {"policy_digest": "abcdef0123456789"}})];
        assert!(matches!(
            call("pure_state.gate_satisfied_by_trailer", &args, &kwargs),
            Ok(Some(_))
        ));
        for op in [
            "ordered_local_review_audit",
            "ordered_policy_ledger_inputs",
            "ordered__policy_ledger_inputs",
            "ordered_build_policy_evidence",
            "ordered_build_policy_approval_record",
            "ordered_assert_policy_still_satisfied",
            "ordered_gate_satisfied_by_trailer",
            "ordered_create_remediation_child_work_item",
            "ordered_mark_pr_key_applied",
            "no_such_op",
        ] {
            let full = format!("pure_state.{op}");
            let err = call(&full, &args, &kwargs).err();
            assert_eq!(err, Some(format!("unknown op {full}")), "{op}");
        }
    }
}
