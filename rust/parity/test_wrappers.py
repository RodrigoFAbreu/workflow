"""The wrapper registry (`adapters/parity_wrappers.py`) and the slice modules it imports
(`adapters/wrappers/<slice>.py`, README.md, "Wrapper modules")."""
import ast
import subprocess
import sys
import unittest
from pathlib import Path

import parity

HERE = Path(__file__).resolve().parent
ADAPTERS = HERE / "adapters"
WRAPPERS = ADAPTERS / "wrappers"

#: The slice modules Refactor B2 split `parity_wrappers.py` into, in the registry's order.
B2_SLICES = (
    "s3a", "s2ab", "s5a", "s3c1", "s3c2", "s2c_alpha", "s5b", "s5c", "s5d", "s5e", "s3b", "s3c3",
    "s3c4a", "s3c4b", "gp1", "gp2", "gp3", "fg", "p1", "s5f", "s5g", "pyast", "p2", "p3", "s5h",
    "s5i", "s5j", "s5k", "s5l", "s5m", "p4", "s5n", "s5o", "s5p", "s5q", "r1", "p7", "p5a", "p5b1",
    "p5b2", "p5d",
)

#: The registry's keys before the split: every public def of the single `parity_wrappers.py`.
B2_KEYS = (
    "fg_assert_all_changed_paths_classified_commit",
    "fg_assert_all_changed_paths_classified_worktree",
    "fg_assert_functional_review_not_already_consumed", "fg_assert_local_generation_matches",
    "fg_changed_tracked_paths", "fg_changed_tracked_paths_between",
    "fg_compute_review_content_id_implementation_stage",
    "fg_compute_review_content_id_implementation_stage_at_commit",
    "fg_compute_review_content_id_implementation_stage_at_commit_for_declaration",
    "fg_compute_review_content_id_plan_stage", "fg_compute_review_content_id_plan_stage_at_commit",
    "fg_compute_review_content_id_plan_stage_at_commit_for_work_item",
    "fg_compute_review_content_id_plan_stage_for_work_item",
    "fg_compute_review_content_manifest_implementation_stage_commit",
    "fg_compute_review_content_manifest_implementation_stage_worktree",
    "fg_compute_review_content_manifest_plan_stage_commit",
    "fg_compute_review_content_manifest_plan_stage_worktree", "fg_current_worktree_root_and_head",
    "fg_hash_blob_bytes", "fg_implementation_stage_protected_changed_paths",
    "fg_load_implementation_stage_classification", "fg_load_plan_revision",
    "fg_load_plan_stage_classification", "fg_load_workflow_state_work_items",
    "fg_mark_functional_review_consumed", "fg_plan_approval_removal_paths",
    "fg_render_manifest_md_implementation_stage", "fg_resolve_plan_stage_approval_commit_paths",
    "fg_resolve_plan_stage_metadata", "fg_set_difference", "fg_snapshot_worktree",
    "fg_untracked_paths", "fg_validate_plan_stage_metadata_path", "forge_check_identity",
    "forge_check_state", "forge_check_time", "forge_checks", "forge_default_run", "forge_derive",
    "forge_gh_argv", "forge_git", "forge_origin_repository", "forge_owner_argv",
    "forge_parse_forge_raw", "forge_parse_owner_raw", "forge_query_forge_pr_facts",
    "forge_resolve_gh", "forge_standing_state", "forge_temp_roots", "forge_under",
    "forge_worktree_roots", "forge_world_writable", "fp_after_mkdir", "fp_after_mkfifo",
    "fp_artifacts_path_for_work_item", "fp_assert_bundle_not_rejected",
    "fp_assert_manifest_binding_agrees", "fp_assert_plan_stage_document_matches_pin",
    "fp_assert_review_request_states_review_content_id", "fp_assert_stage_completeness",
    "fp_assert_test_results_consistent_with_plan_review_request", "fp_capture_plan_stage_pin",
    "fp_clear_rejected_marker_if_present", "fp_compute_archived_bundle_id", "fp_compute_bundle_id",
    "fp_compute_bundle_id_files", "fp_derive_plan_stage_document", "fp_discard_plan_stage_staging",
    "fp_ensure_feedback_dir", "fp_join_lines_preserve_trailing", "fp_literal_pathspec_env",
    "fp_load_feedback_layout_work_items", "fp_naming_work_item",
    "fp_normalize_changed_files_header", "fp_pin_dir_for_work_item", "fp_pin_files",
    "fp_plan_stage_staging_paths", "fp_previous_findings_text", "fp_promote_plan_stage_staging",
    "fp_read_manifest_binding_fields", "fp_read_manifest_generation_metadata",
    "fp_read_manifest_identifiers", "fp_read_plan_stage_manifest_base_commit",
    "fp_read_plan_stage_manifest_fields", "fp_read_plan_stage_manifest_protected_paths",
    "fp_read_stage_baseline_state_revision", "fp_record_stage_baseline",
    "fp_refresh_files_copy_from_pin", "fp_reject_foreign_bundle_id_field",
    "fp_relocate_flat_bundle_to_scoped_layout", "fp_remove_leftover_plan_stage_staging",
    "fp_remove_stage_baseline", "fp_render_changes_since_review", "fp_render_section",
    "fp_resolve_bundle_dir", "fp_resolve_feedback_dir", "fp_resolve_feedback_layout",
    "fp_resolve_feedback_path_contract", "fp_resolve_functional_review_consumed_marker_path",
    "fp_resolve_plan_review_inputs_dir", "fp_resolve_rejected_marker_path",
    "fp_seed_plan_review_inputs", "fp_snapshot_directory_file_hashes",
    "fp_split_lines_preserve_trailing", "fp_stage_baseline_role_dir", "fp_stage_baseline_root",
    "fp_strip_manifest_self_reference", "fp_validate_repo_relative_file",
    "fp_verify_relocation_file_set_complete", "fp_withdraw_bundle",
    "g5a_activation_event_description", "g5a_assert_committed_path_set_matches",
    "g5a_assert_index_clean_apart_from_state", "g5a_assert_staged_path_set_within",
    "g5a_bundle_generation_record_chain_tip", "g5a_changed_paths_between",
    "g5a_checkpoint_commit_claims_complete", "g5a_commit_top_level_diff", "g5a_committed_blob",
    "g5a_committed_checkpoint_status", "g5a_dirty_paths", "g5a_discover_legacy_retirement_commit",
    "g5a_find_probed_worktree", "g5a_first_parent_commits_ordered", "g5a_forbidden_state_mutation",
    "g5a_git_identity", "g5a_git_ls_tree_blobs", "g5a_git_path_set", "g5a_git_show_json_at_commit",
    "g5a_head_sha", "g5a_highest_missing_test_item", "g5a_load_and_run_named_test",
    "g5a_ls_tree_at_commit", "g5a_materialize_census", "g5a_materialize_plan_approval_state",
    "g5a_origination_reference_commits", "g5a_registered_worktrees", "g5a_rev_sha",
    "g5a_rollback_plan_approval_write", "g5a_rollback_plan_approval_write_probe",
    "g5a_run_named_test_in_scratch", "g5a_run_verifier_driver", "g5a_stage_state_for_commit",
    "g5a_stage_state_for_commit_probe", "g5a_symbolic_head_branch",
    "g5a_verify_committed_blob_sha256", "g5a_verify_committed_plan_approval_state_blob",
    "g5a_verify_legacy_branch_reconciliation", "g5a_work_item_field_diff",
    "g5a_workflow_release_version_key", "g5a_worktree_git_dir", "g5b_amendment_witness_path",
    "g5b_any_protected_path_changed_since", "g5b_any_protected_path_dirty",
    "g5b_assert_lifecycle_lock_held", "g5b_assert_plan_approval_index_clean",
    "g5b_attach_ownership_evidence", "g5b_build_claim_record",
    "g5b_checkpoint_origination_provable", "g5b_claim_is_this_worktree", "g5b_claim_path",
    "g5b_claims_dir", "g5b_commit_own_changed_paths", "g5b_find_latest_activation_event",
    "g5b_generation_record_interval_first_parent_members", "g5b_guard_mutation_lock_path",
    "g5b_guard_path", "g5b_hash_dirty_paths", "g5b_head_sha_or_none", "g5b_here_identity",
    "g5b_identity_gap_authorization_path", "g5b_identity_gap_authorizations_dir",
    "g5b_identity_gap_lock_path", "g5b_is_activated", "g5b_lifecycle_lock_held",
    "g5b_lifecycle_lock_path", "g5b_ownership_escape_hint", "g5b_package_tracked_subtree",
    "g5b_probe_worktrees", "g5b_publish_guard", "g5b_read_amendment_witness_bytes",
    "g5b_read_guard", "g5b_release_guard_path_locked", "g5b_scan_identity_reference",
    "g5b_validate_technical_approval_commit", "g5b_verify_dirty_resume_safety",
    "g5b_witness_sha256", "g5b_workflow_release_lags", "g5b_working_tree_diverges_from_commit",
    "g5b_working_tree_release_is_current", "g5c_acceptance_cli_context",
    "g5c_assert_generation_record_terminal_chain_continuity",
    "g5c_authorize_identity_reference_gap", "g5c_commit_pending_applying_review_feedback_entry",
    "g5c_committed_item_view", "g5c_discover_approval_commits",
    "g5c_discover_bundle_generation_record_commits", "g5c_discover_checkpoint_commits",
    "g5c_discover_functional_checklist_commits", "g5c_discover_plan_approval_commit",
    "g5c_discover_review_subject_declarations", "g5c_discover_state_writers",
    "g5c_discover_technical_approval_commit", "g5c_discover_trailer_commits",
    "g5c_establish_or_repair_identity", "g5c_execute_verifier_isolated", "g5c_follow_import_name",
    "g5c_guard_mutation_lock", "g5c_identity_gap_lock", "g5c_identity_reference_admits",
    "g5c_lifecycle_lock", "g5c_load_config", "g5c_mark_identity_reference_gap_consumed",
    "g5c_materialize_pinned_worktree_at_commit", "g5c_observe_claim",
    "g5c_reconciliation_evidence_ids_at_commit", "g5c_repair_worktree_identity",
    "g5c_replay_completion_obligation", "g5c_reservation_liveness", "g5c_resolve_claim",
    "g5c_rollback_plan_approval_transaction", "g5c_scan_views",
    "g5c_validate_bundle_generation_record_commit", "g5c_validate_legacy_retirement_commit",
    "g5c_validate_resume_implementation_commit", "g5c_verify_checkpoint_completions",
    "g5c_verify_pinned_worktree_clean", "g5c_verify_wfo_state_serialization",
    "g5c_write_worktree_identity", "g5d_acquire_guard", "g5d_acquire_guard_locked",
    "g5d_assert_claim_owner", "g5d_claim_or_refuse", "g5d_classify_checkpoint_start",
    "g5d_classify_generation_record_interval", "g5d_classify_plan_approval_outcome",
    "g5d_clear_malformed_guard", "g5d_current_owner_token",
    "g5d_discover_current_bundle_generation_record_commit",
    "g5d_discover_current_functional_checklist_evidence", "g5d_guard_holder_is_running",
    "g5d_observe_checkpoint_start_release", "g5d_other_revision_found_suffix",
    "g5d_owner_mutation", "g5d_publish_amendment_witness", "g5d_read_amendment_witness",
    "g5d_release_checkpoint", "g5d_release_guard", "g5d_release_guard_path",
    "g5d_rollback_witness", "g5d_takeover_evidence", "g5d_write_registry_and_mapping",
    "g5e_adopt_claim", "g5e_advance_amendment_witness", "g5e_assert_amendment_resolution_held",
    "g5e_bootstrap_amendment_witness", "g5e_bootstrap_derivable_entries", "g5e_claim_checkpoint",
    "g5e_clear_amendment_resolution", "g5e_clear_amendment_witness", "g5e_clear_witness",
    "g5e_enforce_claim_lifecycle", "g5e_evaluate_lifecycle", "g5e_lagging_checks",
    "g5e_open_witness_liveness", "g5e_parse_reconciliation_table",
    "g5e_pre_flight_wfo_ledger_coverage", "g5e_recover_abandoned_destructive_guard",
    "g5e_release_amendment_resolution", "g5e_release_checkpoint_start",
    "g5e_release_checkpoint_start_confirmed", "g5e_reserve_amendment_resolution",
    "g5e_resolution_visible_anywhere", "g5e_resolve_checkpoint_ownership",
    "g5e_resolving_commits_trailers", "g5e_take_over_claim", "g5e_take_over_claim_window",
    "g5e_verify_checkpoint_reachability_conformance", "g5e_verify_wfo_ledger_coverage",
    "g5e_write_findings_record_cli", "g5f_assert_human_acceptance_pr_approved",
    "g5f_assert_plan_approval_member_set_unchanged", "g5f_assert_plan_approval_members_fresh",
    "g5f_begin_pr_review", "g5f_commit_gate_policy_floor", "g5f_commit_gate_policy_floor_cli",
    "g5f_commit_pending_gate_policy_floor", "g5f_gate_policy_adoption_preview",
    "g5f_implementation_provenance_interval_reachable", "g5f_implementing_entry_reachable",
    "g5f_implementing_entry_status", "g5f_ingest_feedback_only_verdict",
    "g5f_load_pre_amendment_snapshot", "g5f_plan_approval_gate_reachable",
    "g5f_plan_approval_gate_status", "g5f_plan_approval_member_bytes",
    "g5f_promote_legacy_work_item", "g5f_prove_plan_approval_index_closure",
    "g5f_query_and_store_pr_fact", "g5f_resolve_bundle_generation_outcome",
    "g5f_resolve_fresh_plan_approval_members", "g5f_stage_plan_approval_commit_paths",
    "g5f_stage_plan_approval_members", "g5f_technical_approval_gate_status",
    "g5f_validate_gate_policy_adoption_commit", "g5f_validate_gate_policy_floor_commit",
    "g5f_verify_implementation_provenance_interval",
    "g5f_verify_implementation_provenance_recovery", "g5g2_adopt_gate_policy",
    "g5g2_open_plan_approval_journal", "g5g2_request_plan_amendment",
    "g5g2_request_plan_amendment_transaction", "g5g2_resume_implementation",
    "g5g2_route_work_item", "g5g2_verify_plan_approval_commit", "g5g3_acceptance_gate_cli",
    "g5g3_acceptance_gate_report", "g5g3_apply_acceptance_satisfaction",
    "g5g3_ingest_manual_review_verdict", "g5g3_ingest_two_stage_manual_verdict",
    "g5g3_satisfy_acceptance_cli", "g5g3_satisfy_acceptance_gate", "g5g_complete_work_item",
    "g5g_completion_obligations_satisfied", "g5g_resolve_completion_obligations",
    "g5g_resolve_one_obligation", "g5g_static_import_closure", "g5g_work_item_completion_status",
    "g5h_acquire_plan_approval_guard_locked", "g5h_classify_plan_approval_materialize_target",
    "g5h_classify_post_commit_verification_failure", "g5h_forget_inherited_guard_locks",
    "g5h_plan_approval_guard_path", "g5h_plan_approval_guard_release_authorization_literal",
    "g5h_plan_approval_state_matches_pre_transaction",
    "g5h_plan_approval_takeover_authorization_literal", "g5h_plan_approval_takeover_evidence",
    "g5h_release_plan_approval_guard_locked", "g5h_take_over_plan_approval_transaction",
    "gp2_adoption_merge_cause", "gp2_assert_gate_policy_fields_unchanged_or_tightened", "gp2_blob",
    "gp2_blob_shas", "gp2_clear_caches", "gp2_commit_trailer", "gp2_effective_policy",
    "gp2_gate_lowering_event", "gp2_git", "gp2_git_text", "gp2_gp_fields", "gp2_head_commit",
    "gp2_history", "gp2_history_call", "gp2_load_gp", "gp2_prefetch_blobs", "gp2_read_policy_file",
    "gp2_record_gate_policy_floor", "gp2_verify_check", "gp2_verify_gate_policy_provenance",
    "gp2_working_file_differs_from_head", "gp3_actionable_pr_keys", "gp3_anchor_of",
    "gp3_apply_invalidation", "gp3_assert_acceptance_evidence_current", "gp3_current_at_anchor",
    "gp3_evaluate_gate", "gp3_functional_record_current", "gp3_identity_at",
    "gp3_ingest_functional_evidence", "gp3_ingest_pr_facts", "gp3_is_ancestor", "gp3_position_of",
    "gp3_pr_approved_requirements", "gp3_reopen_candidate", "gp3_require_head",
    "gp3_store_workflow_pr_fact", "gp_key_string", "gp_next_seq", "gp_parse_gp",
    "gp_parse_policy_bytes", "p5a_condition_function_modules", "p5a_context_call",
    "p5a_context_method", "p5a_decide", "p5a_decision", "p5a_evaluate_catalogue",
    "p5a_gate_blocked", "p5a_op_next_action", "p5b1__apply_review_bundle_dir",
    "p5b1__content_bound_apply_review_feedback", "p5b1_apply_review_feedback_binding_selection",
    "p5b1_assert_apply_plan_review_feedback", "p5b1_assert_apply_review_feedback_binding",
    "p5b2_decide", "p5b2_evaluate_catalogue", "p5b2_row_steps", "p5d_decide",
    "p5d_evaluate_catalogue", "p5d_row_steps", "p6_classify", "p6_op_reconcile",
    "p6_read_decision", "p6_reconcile", "p6_validate_decision", "protocol__record_evidence",
    "protocol_artifact_kinds", "protocol_basis", "protocol_check_result_kind",
    "protocol_checkpoint_start_descendant", "protocol_code_for_workflow_exception",
    "protocol_default_version_check", "protocol_evidence_input", "protocol_feedback_file",
    "protocol_functional_checklist", "protocol_head_commit", "protocol_invalid_request",
    "protocol_is_check_refusal", "protocol_is_workflow_exception", "protocol_load_valid_state",
    "protocol_native_of", "protocol_op_record_external_result", "protocol_op_resolve_artifact",
    "protocol_op_verify", "protocol_plan_document", "protocol_plan_review_inputs",
    "protocol_protocol_error", "protocol_prove_checkpoint_completions",
    "protocol_read_state_and_config", "protocol_record_external_result", "protocol_refusal_detail",
    "protocol_remedy_commands_for", "protocol_review_bundle", "protocol_row_covers",
    "protocol_utc_now", "protocol_work_item_of", "ps10_import_legacy_work_item",
    "ps10_migrate_plan_review_stage_keys", "ps10_retire_legacy_work_item",
    "ps11_apply_technical_approval", "ps11_mark_technical_approval_stale",
    "ps11_record_technical_review_block_pin", "ps11_resolve_approval_basis",
    "ps11_resolve_policy_approval_basis", "ps11_validate_user_confirmation",
    "ps12__assert_not_consumed", "ps12__plan_amendment_is_open",
    "ps12__plan_review_binding_for_write", "ps12__plan_review_remedy_rerun",
    "ps12_assert_plan_review_entry_phase", "ps12_assert_plan_review_withdrawal_allowed",
    "ps12_bind_plan_review_bundle", "ps12_ensure_plan_review_binding_marker",
    "ps12_record_local_plan_review", "ps12_transition_to_awaiting_local_plan_review",
    "ps12_validate_local_plan_review_preconditions",
    "ps12_validate_local_plan_review_preconditions_bound", "ps12_withdraw_plan_review",
    "ps13_apply_implementation_provenance_recovery", "ps13_enter_applying_review_feedback",
    "ps13_record_bundle_generation", "ps13_record_local_implementation_review",
    "ps13_validate_implementation_provenance_recovery_confirmation",
    "ps13_validate_local_implementation_review_preconditions",
    "ps14_assert_policy_still_satisfied", "ps14_build_policy_approval_record",
    "ps14_build_policy_evidence", "ps14_create_remediation_child_work_item",
    "ps14_gate_satisfied_by_trailer", "ps14_local_review_audit", "ps14_mark_pr_key_applied",
    "ps14_policy_ledger_inputs", "ps15__publish_plan_revision_two_stage",
    "ps15_publish_plan_revision", "ps17_record_functional_evidence", "ps17_record_pr_fact",
    "ps3_assert_plan_review_bundle_bound", "ps3_compute_fresh_plan_review_content_id",
    "ps3_count_review_round", "ps3_join_advisories", "ps3_plan_review_publication_status",
    "ps3_read_review_feedback", "ps3_record_manual_stage_baseline", "ps3_review_stage_audit",
    "ps3_review_stage_gate_context", "ps3_two_stage_manual_verdict_guards",
    "ps3_verify_implementation_review_bundle", "ps3_verify_plan_review_bundle",
    "ps3_write_consumed_plan_review_binding", "ps4_approval_review_content_id",
    "ps4_assert_committed_plan_approval_closure", "ps4_assert_ingest_reviewer_model_admissible",
    "ps4_assert_registry_covered_by_current_plan_approval",
    "ps4_load_authoritative_registry_or_none", "ps4_resolve_own_registry_completion_status",
    "ps4_resume_implementation_state", "ps4_verify_post_approval_manifest_match",
    "ps6__acceptance_reachability_blocker", "ps6__finding_dispositions_cli",
    "ps6_assert_finding_dispositions_recorded",
    "ps6_assert_gate_policy_fields_unchanged_or_tightened", "ps6_build_acceptance_satisfaction",
    "ps6_gate_policy_adoption_lowering", "ps6_key_order_of_record_gate_policy_adoption",
    "ps6_key_order_of_reopen_work_item", "ps6_record_gate_policy_adoption",
    "ps6_reopen_for_stored_fact", "ps6_reopen_work_item", "ps7__plan_early_check_work_item",
    "ps7_assert_plan_artifact_declaration_coverage", "ps7_assert_plan_checkpoint_anchors",
    "ps7_assert_plan_governing_version_sweep", "ps7_check_narrative_content",
    "ps7_document_level_unit", "ps7_find_applying_review_feedback_version_claims",
    "ps7_find_governing_version_occurrences", "ps7_find_named_top_level_units",
    "ps7_key_order_of_find_named_top_level_units", "ps7_key_order_of_plan_named_paths",
    "ps7_parse_markdown_units", "ps7_sweep_applying_review_feedback_version_claims",
    "ps7_sweep_governing_version_enumeration", "ps7_unit_state", "ps8__classify_declared_backlog",
    "ps8_generate_artifacts_declarations", "ps8_ordered__classify_declared_backlog",
    "ps8_ordered__implementation_stage_default", "ps8_ordered_build_activated_config",
    "ps8_ordered_build_rolled_back_config", "ps8_ordered_generate_artifacts_declarations",
    "ps8_ordered_generate_mapping", "ps8_ordered_generate_registry", "ps9__primitive_held",
    "ps9_complete_checkpoint", "ps9_enter_self_reviewing_implementation",
    "ps9_transition_checkpoint_in_progress", "ps_build_verifier_driver",
    "ps_close_plan_approval_journal", "ps_close_plan_approval_owner_progress",
    "ps_finding_dispositions_path", "ps_finding_dispositions_record_path",
    "ps_finding_dispositions_report", "ps_git_blob_sha1", "ps_identity_document_lock_path",
    "ps_ledger_status_path_for_work_item", "ps_legal_committed_phases",
    "ps_parse_reconciliation_table_working_tree", "ps_parse_state_bytes", "ps_path_marker",
    "ps_plain_command_state", "ps_plan_approval_journal_path", "ps_read_finding_dispositions",
    "ps_read_json_from_working_tree", "ps_reconciliation_evidence_by_item",
    "ps_render_finding_dispositions", "ps_require_state_revision_step", "ps_state_file_digest",
    "ps_unrecorded_local_amendment", "ps_validate_claim", "ps_validate_state",
    "ps_validate_witness", "ps_wf8c_evidence_path_for_work_item",
    "ps_write_finding_dispositions_record", "psr1_record_functional_evidence",
    "psr1_record_pr_fact", "pyast_parse", "pyast_walk", "state_load",
)


def top_level(path):
    return ast.parse(path.read_text("utf-8")).body


def defined(path):
    """The names a module's top-level defs and classes bind."""
    return [n.name for n in top_level(path) if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef))]


def slice_files():
    return sorted(p for p in WRAPPERS.glob("*.py") if p.name not in ("__init__.py", "_common.py"))


def registered():
    out = []
    for node in top_level(ADAPTERS / "parity_wrappers.py"):
        if isinstance(node, ast.Expr) and isinstance(node.value, ast.Constant):
            continue  # the docstring
        ok = isinstance(node, ast.ImportFrom) and node.level == 0 and (node.module or "").startswith("wrappers.") \
            and [a.name for a in node.names] == ["*"]
        if not ok:
            raise AssertionError("parity_wrappers.py may only hold `from wrappers.<slice> import *` lines: line %d"
                                 % node.lineno)
        out.append(node.module.split(".", 1)[1])
    return out


class RegistryTest(unittest.TestCase):
    def test_the_registry_imports_each_slice_module_once(self):
        slices = registered()
        self.assertEqual(len(slices), len(set(slices)), "a slice module registered twice")
        self.assertEqual(sorted(slices), sorted(p.stem for p in slice_files()))
        self.assertEqual(tuple(slices[:len(B2_SLICES)]), B2_SLICES, "new slices are appended after B2's")

    def test_no_public_name_is_defined_twice(self):
        seen = {}
        for path in slice_files() + [WRAPPERS / "_common.py"]:
            for name in defined(path):
                if name.startswith("_") and path.name == "_common.py":
                    continue
                self.assertNotIn(name, seen, "%s is defined in %s and %s" % (name, seen.get(name), path.name))
                seen[name] = path.name
        common = [n for n in defined(WRAPPERS / "_common.py") if not n.startswith("_")]
        self.assertEqual(common, [], "_common.py holds private helpers only")

    def test_the_keys_are_b2s_plus_the_defs_of_later_modules(self):
        keys = set()
        later = set()
        for path in slice_files():
            names = {n for n in defined(path) if not n.startswith("_")}
            keys |= names
            if path.stem not in B2_SLICES:
                later |= names
        self.assertEqual(len(B2_KEYS), len(set(B2_KEYS)))
        self.assertEqual(keys - later, set(B2_KEYS))
        self.assertEqual(set(B2_KEYS) & later, set(), "a later module redefines a B2 key")

    def test_each_wrapper_is_a_def_and_imports_are_explicit(self):
        """No module-level wrapper assignment (a case's name is a def), and no star import
        outside the registry, so the registry's names are exactly the slice modules' defs."""
        for path in slice_files() + [WRAPPERS / "_common.py", WRAPPERS / "__init__.py"]:
            for node in ast.walk(ast.parse(path.read_text("utf-8"))):
                if isinstance(node, ast.ImportFrom):
                    self.assertNotIn("*", [a.name for a in node.names], path.name)
                    self.assertEqual(node.level, 0, "%s: a relative import" % path.name)

    def test_the_registry_answers_every_key_from_its_slice_module(self):
        """Import the registry as py_call.py does and check every key's owner."""
        code = ("import sys, json; sys.path[:0] = [sys.argv[1], sys.argv[2]]; import parity_wrappers as pw; "
                "print(json.dumps({k: getattr(pw, k).__module__ for k in json.loads(sys.argv[3])}))")
        expected = {}
        for path in slice_files():
            for name in defined(path):
                if not name.startswith("_"):
                    expected[name] = "wrappers." + path.stem
        import json
        out = subprocess.run([sys.executable, "-B", "-c", code, str(parity.python_scripts()), str(ADAPTERS), json.dumps(sorted(expected))],
                             capture_output=True, text=True, cwd=str(HERE))
        self.assertEqual(out.returncode, 0, out.stderr)
        self.assertEqual(json.loads(out.stdout), expected)


if __name__ == "__main__":
    unittest.main()
