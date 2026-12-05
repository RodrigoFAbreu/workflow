//! The parity-harness operations of slice 3c-4a (the approval, registry, checkpoint and anchor
//! helpers): the `pure_state.<function>` ops of `workflow-core-parity-shim`, dispatched from
//! `pure_state_ops2` ahead of `pure_state_ops4`. Arguments and frames follow slices 3c-1 to 3c-3;
//! the Python wrappers (`ps4_*` in `rust/parity/adapters/parity_wrappers.py`) turn a `repo_root`
//! string into a `Path` and patch the gate-policy seam in.
//!
//! The gate policy is canned from a `seam` argument (`effective`, `mode`), as in slice 3c-3;
//! `reviewer_family` is the shim's copy of the Controller lane's function (see
//! `pure_state_ops4::CannedPolicy`).

use serde_json::Value;

use crate::fingerprint_ops::Frame;
use crate::git::SystemGit;
use crate::pure_state::{
    amendment, anchors, approval, completion, defaults, plan_approval, reconcile, review_audit,
};
use crate::pure_state_ops::{
    json_frame, null_frame, outcome, str_frame, strings_json, BadArgs, Call,
};
use crate::pure_state_ops4::{
    error_outcome, flag, opt_str_frame, opt_string, optional, root_of, value_frame, CannedPolicy,
};

static NULL: Value = Value::Null;

fn status_frame(r: Result<(bool, Value), crate::wferr::Error>) -> Frame {
    error_outcome(r, |(terminal, outstanding)| {
        json_frame(&Value::Array(vec![Value::Bool(terminal), outstanding]))
    })
}

/// Run the op `pure_state.<name>`; `Ok(None)` when `name` is not one of this slice's ops.
pub(crate) fn call(name: &str, c: &Call) -> Result<Option<Frame>, BadArgs> {
    let (a0, a1, a2, a3) = (Some(0), Some(1), Some(2), Some(3));
    let frame = match name {
        // --- anchors
        "checkpoint_id_supports_anchor" => outcome(
            anchors::checkpoint_id_supports_anchor(c.value(a0, "checkpoint_id")?),
            |b| json_frame(&Value::Bool(b)),
        ),
        "parse_checkpoint_anchor_spans" => outcome(
            anchors::parse_checkpoint_anchor_spans(
                c.string(a0, "text")?,
                flag(c, a1, "strict", true)?,
            ),
            |spans| json_frame(&spans.to_value()),
        ),
        "checkpoint_content_hash" => outcome(
            anchors::checkpoint_content_hash(
                c.string(a0, "text")?,
                c.value(a1, "checkpoint_id")?,
                flag(c, a2, "strict", false)?,
            ),
            opt_str_frame,
        ),
        "validate_post_anchor_coverage" => null_frame(anchors::validate_post_anchor_coverage(
            c.string(a0, "post_plan_text")?,
            c.value(a1, "post_registry")?,
        )),
        "_assert_post_registry_well_formed" => {
            null_frame(anchors::assert_post_registry_well_formed(
                c.string(a0, "work_item_id")?,
                c.value(a1, "post_registry")?,
            ))
        }
        "reconcile_checkpoints_after_amendment" => outcome(
            reconcile::reconcile_checkpoints_after_amendment(
                c.value(a0, "pre_registry")?,
                c.value(a1, "post_registry")?,
                c.string(a2, "pre_plan_text")?,
                c.string(a3, "post_plan_text")?,
                c.value(Some(4), "checkpoints")?,
            ),
            |v| json_frame(&v),
        ),
        // --- the plan approval's state write
        "apply_plan_approval" => outcome(
            plan_approval::apply_plan_approval(
                c.value(a0, "state")?,
                c.string(a1, "work_item_id")?,
                c.value(a2, "record")?,
                c.string(a3, "now")?,
                optional(c, None, "pre_registry"),
                opt_string(c, None, "pre_plan_text")?,
                optional(c, None, "post_registry"),
                opt_string(c, None, "post_plan_text")?,
            ),
            |v| json_frame(&v),
        ),
        // --- the commit-source checks of an approval record
        "approval_review_content_id" => {
            let git = SystemGit::default();
            error_outcome(
                approval::approval_review_content_id(
                    &git,
                    root_of(c.string(a0, "repo_root")?),
                    c.value(a1, "stage")?,
                    c.value(a2, "base_commit")?,
                    c.value(a3, "work_item_type")?,
                    c.value(Some(4), "work_item_id")?,
                    opt_string(c, Some(6), "head")?.unwrap_or("HEAD"),
                    c.string(Some(5), "artifacts_path")?,
                ),
                str_frame,
            )
        }
        "verify_post_approval_manifest_match" => {
            let git = SystemGit::default();
            error_outcome(
                approval::verify_post_approval_manifest_match(
                    &git,
                    root_of(c.string(a0, "repo_root")?),
                    c.value(a1, "work_item")?,
                    c.value(a2, "stage")?,
                    c.value(a3, "base_commit")?,
                    c.string(Some(4), "commit")?,
                    optional(c, Some(5), "expected_review_content_id"),
                ),
                |()| json_frame(&NULL),
            )
        }
        "assert_committed_plan_approval_closure" => {
            let git = SystemGit::default();
            error_outcome(
                approval::assert_committed_plan_approval_closure(
                    &git,
                    root_of(c.string(a0, "repo_root")?),
                    c.string(a1, "commit")?,
                    c.value(a2, "review_content_manifest")?,
                    c.value(a3, "removal_paths")?,
                ),
                |()| json_frame(&NULL),
            )
        }
        // --- registry completion
        "registry_completion_status" => status_frame(
            completion::registry_completion_status(
                c.value(a0, "work_item")?,
                c.value(a1, "registry")?,
            )
            .map_err(Into::into),
        ),
        "resolve_own_registry_completion_status" => {
            let git = SystemGit::default();
            status_frame(completion::resolve_own_registry_completion_status(
                &git,
                root_of(c.string(a0, "repo_root")?),
                c.value(a1, "work_item")?,
            ))
        }
        "_load_authoritative_registry_or_none" => {
            let git = SystemGit::default();
            error_outcome(
                completion::load_authoritative_registry_or_none(
                    &git,
                    root_of(c.string(a0, "repo_root")?),
                    c.value(a1, "work_item")?,
                    flag(c, a2, "require_plan_approval_coverage", true)?,
                ),
                |v| json_frame(&v.unwrap_or(Value::Null)),
            )
        }
        "_assert_registry_covered_by_current_plan_approval" => {
            let git = SystemGit::default();
            error_outcome(
                completion::assert_registry_covered_by_current_plan_approval(
                    &git,
                    root_of(c.string(a0, "repo_root")?),
                    c.value(a1, "work_item")?,
                    c.value(a2, "registry_path")?,
                ),
                |()| json_frame(&NULL),
            )
        }
        "incomplete_children" => outcome(
            completion::incomplete_children(c.value(a0, "state")?, c.string(a1, "work_item_id")?),
            |ids| json_frame(&strings_json(ids)),
        ),
        "_incomplete_own_checkpoints_route" => outcome(
            completion::incomplete_own_checkpoints_route(c.value(a0, "work_item")?),
            str_frame,
        ),
        "resume_implementation_state" => {
            let git = SystemGit::default();
            error_outcome(
                completion::resume_implementation_state(
                    &git,
                    c.value(a0, "state")?,
                    root_of(c.string(a1, "repo_root")?),
                    c.string(a2, "work_item_id")?,
                    c.string(a3, "now")?,
                    c.value(Some(4), "user_confirmation")?,
                ),
                |v| json_frame(&v),
            )
        }
        // --- the governing version of a new work item
        "validate_governing_version" => null_frame(defaults::validate_governing_version(
            c.value(a0, "governing_workflow_version")?,
            c.value(a1, "config")?,
        )),
        "assert_default_admits_new_work_item" => outcome(
            defaults::assert_default_admits_new_work_item(c.value(a0, "config")?),
            |v| value_frame(&v),
        ),
        "default_work_item" => {
            let opt = |name: &str| c.get(None, name).unwrap_or(&NULL);
            outcome(
                defaults::default_work_item(&defaults::NewWorkItem {
                    work_item_id: c.value(None, "work_item_id")?,
                    work_item_type: c.value(None, "work_item_type")?,
                    work_item_kind: c.value(None, "work_item_kind")?,
                    plan_path: c.value(None, "plan_path")?,
                    registry_path: c.value(None, "registry_path")?,
                    governing_workflow_version: c.value(None, "governing_workflow_version")?,
                    plan_revision: c.value(None, "plan_revision")?,
                    last_transition: c.value(None, "last_transition")?,
                    mapping_path: opt("mapping_path"),
                    base_commit: opt("base_commit"),
                }),
                |v| json_frame(&v),
            )
        }
        // --- amendment and ingest helpers
        "_sha256_canonical" => outcome(amendment::sha256_canonical(c.value(a0, "obj")?), str_frame),
        "_witness_without_previous" => outcome(
            amendment::witness_without_previous(c.value(a0, "witness")?),
            |v| json_frame(&v),
        ),
        "_release_start_next_step" => str_frame(amendment::release_start_next_step(
            c.value(a0, "work_item_id")?,
            c.value(a1, "checkpoint_id")?,
            flag(c, None, "entry_may_be_unclaimed", false)?,
        )),
        "assert_ingest_reviewer_model_admissible" => {
            let policy = CannedPolicy::of(c.get(Some(6), "seam"))?;
            null_frame(review_audit::assert_ingest_reviewer_model_admissible(
                &policy,
                root_of(c.string(a0, "repo_root")?),
                c.value(a1, "state")?,
                c.string(a2, "work_item_id")?,
                c.string(a3, "stage")?,
                c.string(Some(4), "verdict")?,
                c.string(Some(5), "verdict_text")?,
            ))
        }
        _ => return crate::pure_state_ops6::call(name, c),
    };
    Ok(Some(frame))
}
