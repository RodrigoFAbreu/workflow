//! The pure helpers of `workflow_state.py` that steps 5c and 5d call (slice 3c-1): 34 functions
//! with no git and, apart from three plain file reads and two `unlink`s, no IO. Reference:
//! Workflow 2.29.17 on CPython 3.14 (D-002). See `docs/PURE_STATE.md` for the function table.
//!
//! * `config`: `default_config`, `validate_config`.
//! * `registry`: the registry's topological order and its coverage by the mapping.
//! * `paths`: the plan-approval journal, identity lock, ledger-status and WF8c evidence paths,
//!   and the two idempotent closes of a journal and an owner-progress record.
//! * `literals`: the authorization digests and literals, the claim reference, the trailer hint.
//! * `confirmation`: `validate_user_only_confirmation`.
//! * `bundle_generation`: the trailer role and the target and legal phases of a generation record.
//! * `views`: state bytes, work-item views, claim and witness validation, the acceptance CLIs'
//!   plain state, the state-revision step.
//! * `verifier`: the verifier driver, census and import-path helpers, the blob SHA-1, and the
//!   `state_writer:` / `review-subject:` declaration parsers.
//!
//! Slice 3c-2 adds the 38 helpers step 5e needs (`docs/PURE_STATE.md`):
//!
//! * `amendment`: the item view's `history` and `entry`, the canonical JSON digest, the request
//!   and resolution projections, the witness records, the journal's pinned resolution and the
//!   two clear literals.
//! * `authorization`: the takeover, abandoned-guard and release-sentence literals and the
//!   release-sentence check.
//! * `checkpoint`: `select_next_checkpoint`.
//! * `reconciliation`: the reconciliation table parser and its evidence files.
//! * `dispositions`: the Optional-finding dispositions file, report and record.
//! * `file_digests`: `_state_file_digest` and `_path_marker`.
//!
//! Slice 3b adds `validate_state` and its closure (`docs/PURE_STATE.md`, "Slice 3b"):
//!
//! * `validate_leaf`: the work-item kind, the review-stage ledgers' key normalisation, the
//!   approval record and the ledger-entry audit.
//! * `validate_ledgers`: `acceptance_satisfaction_errors`, `optional_findings_errors`,
//!   `reopenings_errors`.
//! * `validate_item`: `_validate_work_item` and the per-item shape checks it runs.
//! * `validate_state`: `validate_state` itself (the one that reaches the file system and git).
//! * `validate_gate`: the seam to `workflow_gate_policy` (D-015); `crate::gate_policy::GatePolicy`
//!   implements it (slice GP-1).
//!
//! Slice 3c-3 adds the review-round and manual-verdict helpers step 5g needs
//! (`docs/PURE_STATE.md`):
//!
//! * `review_counts`: the review-round counters and the ledger entry.
//! * `review_stages`: the two-stage ledgers' preconditions and manual writers, the
//!   `plan_review_binding` record and the plan-stage phase allow-list.
//! * `review_bundles`: the bundle verifiers, the publication status and the binding check.
//! * `review_audit`: the gate context and audit of a ledger entry (the gate policy is a seam).
//! * `manual_verdict`: the ingest row, the verdict parser, the guards and the stage baseline.
//!
//! Slice 3c-4a adds the approval, registry, checkpoint and anchor helpers step 5g needs
//! (`docs/PURE_STATE.md`):
//!
//! * `anchors`: the checkpoint anchor tags, their content hash and the post-side validation.
//! * `reconcile`: `reconcile_checkpoints_after_amendment`.
//! * `plan_approval`: `apply_plan_approval`.
//! * `approval`: `approval_review_content_id` and the two commit-source approval checks.
//! * `completion`: the registry completion status, its authoritative load and coverage check,
//!   `incomplete_children`, the route text and `resume_implementation_state`.
//! * `defaults`: the governing version of a new work item and `default_work_item`.
//!
//! Slice 3c-4b adds the acceptance, finding, reopen and gate-reachability helpers step 5g needs
//! (`docs/PURE_STATE.md`):
//!
//! * `gate_reach`: the gate-reachability predicates and `_acceptance_reachability_blocker`.
//! * `findings`: the finding label, the undispositioned-findings guard, the skeleton and the
//!   `--finding-dispositions` command.
//! * `acceptance`: the acceptance satisfaction record and its trailer.
//! * `adoption`: the four gate-policy adoption helpers.
//! * `reopen`: `reopen_work_item` and `reopen_for_stored_fact`.
//! * `gate_policy_seam`: `GatePolicySeam`, the one seam to the Controller lane's gate policy.
//!
//! Slice 5i adds the marker and narrative parser and the early plan checks of `workflow_state.py`
//! (`docs/PURE_STATE.md`):
//!
//! * `markers`: the review-material-lifecycle marker, the heading-delimited `MarkdownUnit`, its
//!   classification, the marker-presence checks, the narrative-content check and the marking pass.
//! * `marker_sweeps`: the governing-version enumeration sweep and the
//!   `enter_applying_review_feedback` version-claim sweep, with the historical spans they exempt.
//! * `plan_checks`: the work-item gate of the early plan checks, the anchor, governing-version
//!   and artifact-declaration assertions, the Files paragraph's named paths and the two advisories.
//! * `rescan`: the pieces of `re` those patterns are matched with by hand, over code points.
//!
//! Slice 5j adds the config and registry generators of `workflow_state.py` (`docs/PURE_STATE.md`):
//!
//! * `generators`: `build_activated_config`, `build_rolled_back_config`, `render_registry_markdown`,
//!   `generate_registry` and `generate_mapping`.
//! * `declarations`: the default `<work_item_id>-artifacts.json` template
//!   (`generate_artifacts_declarations`, `_implementation_stage_default`) and the classification
//!   of the declared backlog files (`_classify_declared_backlog`).
//! * `backlog_decl`: the part of `workflow_backlog.py` that classification calls
//!   (`declared_paths`, `protected_conflicts`, the conflict error).
//!
//! Slice 5k adds the checkpoint transitions (`docs/PURE_STATE.md`):
//!
//! * `checkpoint_transitions`: a checkpoint's start and completion (with the `WFR-69` pre-flight
//!   table) and `enter_self_reviewing_implementation`.
//!
//! Slice 5l adds the legacy work items and the stage-key migration (`docs/PURE_STATE.md`):
//!
//! * `legacy_items`: `import_legacy_work_item`, `retire_legacy_work_item`,
//!   `migrate_plan_review_stage_keys` and `build_approval_record`.
//!
//! Slice 5m adds the approval basis and the technical-approval transitions (`docs/PURE_STATE.md`):
//!
//! * `approval_basis`: `validate_user_confirmation`, `resolve_approval_basis`,
//!   `resolve_policy_approval_basis`, `record_technical_review_block_pin`,
//!   `apply_technical_approval` and `mark_technical_approval_stale`.
//!
//! Slice 5n adds the local plan-review recording and the bundle binding (`docs/PURE_STATE.md`):
//!
//! * `plan_review_binding`: `validate_local_plan_review_preconditions` (and its repo-aware
//!   `_bound` wrapper), `record_local_plan_review`, the retired
//!   `transition_to_awaiting_local_plan_review`, `assert_plan_review_entry_phase`,
//!   `_plan_review_binding_for_write`, `_assert_not_consumed`, `ensure_plan_review_binding_marker`,
//!   `bind_plan_review_bundle`, `withdraw_plan_review` and `assert_plan_review_withdrawal_allowed`.
//!
//! Slice 5o adds the implementation-review recording and the provenance recovery
//! (`docs/PURE_STATE.md`):
//!
//! * `impl_review_recording`: `record_bundle_generation`, `enter_applying_review_feedback`,
//!   `validate_implementation_provenance_recovery_confirmation`,
//!   `apply_implementation_provenance_recovery`,
//!   `validate_local_implementation_review_preconditions` and
//!   `record_local_implementation_review`.
//!
//! Slice 5p adds the policy evidence and approval records (`docs/PURE_STATE.md`):
//!
//! * `policy_records`: `local_review_audit`, `_policy_ledger_inputs`, `build_policy_evidence`,
//!   `gate_satisfied_by_trailer`, `create_remediation_child_work_item` and
//!   `mark_pr_key_applied`. The two that read the repository, `build_policy_approval_record` and
//!   `assert_policy_still_satisfied`, are `crate::policy_records_git`.
//!
//! Slice 5q adds the plan-revision publication (`docs/PURE_STATE.md`):
//!
//! * `plan_publication`: `publish_plan_revision` and its two-stage branch
//!   `_publish_plan_revision_two_stage`.
//!
//! Step 6's slice P5b-1 adds the apply-review-feedback binding (`docs/protocol/p5b1.md`):
//!
//! * `apply_binding`: `assert_apply_plan_review_feedback`, `_apply_review_bundle_dir`,
//!   `apply_review_feedback_binding_selection`, `assert_apply_review_feedback_binding` and
//!   `_content_bound_apply_review_feedback`.
//!
//! Wrong JSON types reproduce CPython's own exception (`crate::pyfmt::ops`), because these
//! functions take state, registry and config values an agent can hand-edit (D-011).

pub mod acceptance;
pub mod adoption;
pub mod amendment;
pub mod anchors;
pub mod apply_binding;
pub mod approval;
pub mod approval_basis;
pub mod authorization;
pub mod backlog_decl;
pub mod bundle_generation;
pub mod checkpoint;
pub mod checkpoint_transitions;
pub mod completion;
pub mod config;
pub mod confirmation;
pub mod declarations;
pub mod defaults;
pub mod dispositions;
pub mod file_digests;
pub mod findings;
pub mod gate_policy_seam;
pub mod gate_reach;
pub mod generators;
pub mod impl_review_recording;
pub mod legacy_items;
pub mod literals;
pub mod manual_verdict;
pub mod marker_sweeps;
pub mod markers;
pub mod paths;
pub mod plan_approval;
pub mod plan_checks;
pub mod plan_publication;
pub mod plan_review_binding;
pub mod policy_records;
pub mod reconcile;
pub mod reconciliation;
pub mod registry;
pub mod reopen;
pub mod rescan;
pub mod review_audit;
pub mod review_bundles;
pub mod review_counts;
pub mod review_stages;
pub mod validate_gate;
pub mod validate_item;
pub mod validate_leaf;
pub mod validate_ledgers;
pub mod validate_state;
pub mod verifier;
pub mod views;

use crate::errors::WorkflowError;

pub(crate) fn raise(class: &str, message: impl Into<String>) -> WorkflowError {
    WorkflowError::new(class, message)
}
