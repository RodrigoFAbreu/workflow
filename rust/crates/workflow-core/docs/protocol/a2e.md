# Slice A2e — Functional review and acceptance steps

A2-INV rows 40–51, following [the step conventions](step-conventions.md). The reference
steps compose the installed Workflow 2.29.22 functions resolved by `oracle.frozen_scripts()`.
The case wrapper records the commit SHA, tree, message, index entries and tracked status
alongside the normal stdout, stderr, status and filesystem comparison.

| Row | Step and reference function | Frozen calls and lines | Rust body | Cases |
| --- | --- | --- | --- | --- |
| 40 | `legacy adopt` / `legacy_adopt` | `workflow_state.promote_legacy_work_item` 19014 | `legacy_adopt` | `a2e-legacy-*` (4) |
| 41 | `functional evidence` / `functional_evidence` | `workflow_state.discover_current_functional_checklist_evidence` 16524 | `functional_evidence` | `a2e-evidence-*` (9) |
| 42 | `functional checklist-commit` / `checklist_commit` | checklist discovery 16524, `workflow_fingerprint.ensure_feedback_dir` 2304 | `checklist_commit` | `a2e-checklist-*` (6) |
| 43 | `functional begin-apply` / `begin_apply` | `workflow_state.load_config` 10517, `workflow_fingerprint.assert_functional_review_not_already_consumed` 2351 | `begin_apply` | `a2e-begin-*` (6) |
| 44 | `functional consume` / `consume` | `workflow_fingerprint.mark_functional_review_consumed` 2381 | `consume` | `a2e-consume-*` (4) |
| 45 | `remediation preflight` / `remediation_preflight` | `workflow_state.assert_default_admits_new_work_item` 10580 | `remediation_preflight` | `a2e-remediation-preflight`, `a2e-remediation-retired` (2) |
| 46 | `remediation create-child` / `create_child` | `workflow_state.create_remediation_child_work_item` 13996, `mark_pr_key_applied` 22100 | `create_child` | `a2e-child-*` (7) |
| 47 | `gate mark-stale` / `mark_stale` | `workflow_state.mark_technical_approval_stale` 15281 | `mark_stale` | `a2e-stale-*` (6) |
| 48 | `accept preflight` / `accept_preflight` | `workflow_state.validate_user_confirmation` 14517, `resolve_own_registry_completion_status` 11583, `milestone_complete_gate_reachable` 11572, `assert_finding_dispositions_recorded` 16922, `assert_human_acceptance_pr_approved` 21950, `workflow_backlog.cmd_preflight_accept` 1215 | `accept_preflight` | `a2e-preflight-*` (13) |
| 49 | `accept complete` / `accept_complete` | confirmation 14517, `workflow_state.complete_work_item` 13898 | `accept_complete` | `a2e-complete-*` (15) |
| 50 | `gate satisfy --stage acceptance` / `gate_satisfy` | backlog preflight 1215, `workflow_state.satisfy_acceptance_gate` 21891 | `gate_satisfy` | `a2e-satisfy-*` (10, including implementation delegation) |
| 51 | `accept finish` / `accept_finish` | `workflow_backlog.cmd_accept` 1243, `workflow_state.write_finding_dispositions_record` 16976, `stage_scoped_state` 21158, `acceptance_satisfied_by_trailer` 21866 | `accept_finish` | `a2e-finish-*` (17) |

## Step contracts

The shared parser and item resolution follow [the step conventions](step-conventions.md).
Options are optional unless marked required. `--attribution` and `--stage-path` are repeatable.
An omitted optional `--work-item` resolves to the active item. The result fields below extend
the shared success envelope.

| Step | Options | Named results and fields | Refusals |
| --- | --- | --- | --- |
| `legacy adopt` | `--work-item`, required `--required-active-milestone-substring` | `adopted` or `skipped` with `adopted`, `governing_workflow_version`, `phase` | `LegacyReconciliationError` and `LegacyAdoptionStaleApprovalError`, pinned by `a2e-legacy-milestone-substring-absent` and `a2e-legacy-stale-approval` |
| `functional evidence` | `--work-item` | `evidence` with `phase`, `base_commit`, `implementation_revision`, `evidence.commit_sha`, `evidence.blob`, `live_blob`, `blob_matches`, `technical_approval_status` | `phase_not_awaiting_functional_review`, `no_checklist_evidence`, `checklist_blob_mismatch` (includes both blobs), `AmbiguousFunctionalChecklistTrailerError`, `NonFirstParentFunctionalChecklistEvidenceError`, and the malformed approval error described below |
| `functional checklist-commit` | `--work-item`, `--attribution` | `reused`, `created`, or `empty` with `mode`, `commit_sha`, `blob`, `implementation_revision`, `feedback_dir`, `functional_review_path`, `next_steps` | Checklist discovery propagates the same frozen trailer errors as `functional evidence`. A Git failure is `internal_error` (`a2e-checklist-failed-commit`). |
| `functional begin-apply` | `--work-item` | `ready` with `has_state_entry`, `phase`, `governing_workflow_version`, `feedback_dir`, `functional_review_path`, `findings_present`, `config_default_version` | `work_item_terminal`, `findings_missing`, `FunctionalReviewAlreadyAppliedError`, `CorruptJsonError`, pinned by `a2e-begin-*` |
| `functional consume` | `--work-item` | `consumed` with `marker_path` and `blob` | `findings_missing` (`a2e-consume-missing`) |
| `remediation preflight` | None | `ready` with `governing_workflow_version` | `DefaultWorkflowVersionRetiredError` (`a2e-remediation-retired`) and configuration read errors |
| `remediation create-child` | `--work-item` or `--parent` to select the parent (`--work-item` takes precedence), required `--plan-path`, optional `--applied-pr-key` | `created` with `child_work_item_id`, `parent`, `governing_workflow_version` | `DefaultWorkflowVersionRetiredError`, `RemediationChildAlreadyExistsError`, `InvalidWorkItemTypeError`, and `internal_error` for malformed applied-key data, pinned by `a2e-child-*` |
| `gate mark-stale` | `--work-item`, `--attribution` | `stale` or `nothing_to_commit` with `state_revision`, `committed`, `commit_sha` | `InvalidApprovalRecordError`, `DirtyIndexBeforeStagingError`, and failed commit as `internal_error`, pinned by `a2e-stale-no-record`, `a2e-stale-dirty-index`, and `a2e-stale-restore` |
| `accept preflight` | Required `--work-item` and `--confirmation` | `ready` with `ready`, `is_remediation_child`, `backlog`, `pr_approved` | `UserConfirmationRejectedError`, `CompletionPhaseNotReachableError` (codes `work_item_terminal` or `phase_not_reachable`), registry and disposition errors, `BacklogError`, and `PullRequestNotApprovedError`, pinned by `a2e-preflight-*` |
| `accept complete` | Required `--work-item` and `--confirmation` | `completed` with `phase`, `is_remediation_child`, `active_work_item_reset` | `UserConfirmationRejectedError`, `CompletionPhaseNotReachableError`, `RegistryCoverageError`, `IncompleteOwnCheckpointsError`, `IncompleteChildWorkItemError`, `UndispositionedFindingsError`, `InvalidFindingDispositionsError`, `UnsatisfiedCompletionObligationError`, pinned by `a2e-complete-*` |
| `gate satisfy` | `--work-item`, required `--stage` (`acceptance` or `implementation`), `--attribution` | Acceptance returns `satisfied` with `stage`, `record`, `trailer`. Implementation keeps [the A2a result contract](a2a.md). | Acceptance propagates `BacklogError`, `AcceptancePreflightError` (codes include `work_item_terminal`, `registry_unresolvable`, `phase_not_reachable`), `GateNotSatisfiableError`, and forge refusals such as `ForgeUnavailableError` and `ForgeUndecidableError`, pinned by `a2e-satisfy-*`. |
| `accept finish` | Required `--work-item`, `--policy` (`true` or `false`, defaults to `false`), `--release` for backlog acceptance, `--stage-path`, `--attribution` | `finished` with `commit_sha`, `paths`, `backlog` | `NoPendingAcceptance`, `BacklogError`, `DirtyIndexBeforeStagingError`, and `internal_error` for malformed committed state, missing policy trailer data, or Git failures, pinned by `a2e-finish-*` |

A2e names the step refusals `phase_not_awaiting_functional_review`
(`a2e-evidence-wrong-phase`), `no_checklist_evidence` (`a2e-evidence-missing`),
`checklist_blob_mismatch` (`a2e-evidence-mismatch`), `work_item_terminal`
(`a2e-begin-terminal`), `findings_missing` (`a2e-begin-missing` and
`a2e-consume-missing`), and `NoPendingAcceptance` (`a2e-finish-no-pending` and
`a2e-finish-already-committed`). `BacklogError` carries the backlog's `code` and
`evidence.next_step`.

After evidence matches, a falsey technical approval gives a null status while a truthy
non-object raises `internal_error` with the Python `AttributeError` message. The
`a2e-evidence-falsy-approval` and `a2e-evidence-malformed-approval` cases pin both.
With a pending completion, a non-object committed state or explicit null `work_items`
raises the corresponding `AttributeError` before backlog, findings, or staging writes
(`a2e-finish-head-nonobject`, `a2e-finish-head-null-items`). An absent committed key
uses the empty-object default. `a2e-finish-cleared-active-dirty-index` pins the
`DirtyIndexBeforeStagingError` message, unchanged HEAD and retained staged state blob.

## Behavior and reuse

- Adoption publishes only state. Preparing a checklist can reuse the nearest first-parent
  evidence, create a path-limited commit, or create an empty commit for a new round. A missing
  implementation revision is spelled `None` in the trailer. The commit records the checklist
  and work item trailers after any attribution paragraph.
- Functional apply entry reads configuration and the resolved feedback location. Consumption
  uses the ported atomic marker writer and preserves the legacy-flat layout. Remediation
  preflight reads configuration. Child creation accepts `--parent` or `--work-item` and uses the
  id allocated by the frozen transition for the registry path. An optional applied PR key is
  recorded in the child's creation transaction.
- Staling uses the existing state lock and scoped staging, commits without a Workflow trailer,
  and skips the commit when nothing is staged. It preserves the transition's repeated STALE
  behavior.
- Human preflight and completion both require the explicit item and the frozen substring
  confirmation. Completion runs the obligation verifier inside the transaction. Policy
  acceptance runs backlog preflight before querying the forge. A red fact can publish a
  reopening before the command refuses. The forge fixtures inject responses at the ported
  query seam through the same step dispatcher used by the CLI.
- Finish requires an uncommitted completed item. It can reuse the scoped index entry left by a
  failed commit. It writes the BK2 backlog and the findings record, stages those paths and
  any explicit `--stage-path` values, and scopes the state to the item and its cleared active
  pointer. It commits those staged blobs through a private index, so unrelated entries stay
  staged in the real index. A remediation child skips backlog writes. The final paragraph
  carries the work item trailer and, with `--policy true`, the policy digest trailer.

## Shared changes

- `step_cli::find_step` selects the last matching definition, as the Python registry does
  (commit `8c6182c9d0`). A2e registers the acceptance and implementation stages under
  `gate satisfy` and calls the A2a body for implementation. The effective step list contains
  each name once. The raw registry test checks the single A2e-owned override.
- The dispatcher accepts the remediation step's `--parent` spelling through the common item
  resolver. The step seams accept a canned forge for parity runs, while the production CLI
  uses the ported default resolver and runner.
- The coverage ledger keeps the call sets of both registry definitions. Its AST scan credits
  direct calls through the backlog alias. In A2e, `run_backlog` receives `cmd_accept` and
  `cmd_preflight_accept` as function values, so the step cases do not credit those calls in
  the ledger.

## Registered divergences

- `DIV-OQ2-RESTORE-ON-FAILED-COMMIT` — `a2e-stale-restore` compares the frozen
  published and staged state on hook failure with Rust's restored state and index.
- `DIV-OQ1-A2E-STALE-INDEX` — `a2e-stale-dirty-index` compares the frozen whole-index
  commit with Rust's refusal before publish when an unrelated path is staged.
- `DIV-OQ1-A2E-FINISH-INDEX` — `a2e-finish-foreign-index` pins both commit trees and
  the remaining index. The frozen finish commit includes unrelated entries. Rust leaves the
  staged README edit and added file in the index while committing the scoped completion.

## Verification

The 99 A2e cases compare the frozen and Rust envelopes, files and Git effects. The parity
suite reports 96 PASS and three registered DIVERGED cases under both `both` and `check`.
The Python monitoring run observed 512 of 545 lines and 183 of 232 branch directions across
the reference steps and the selected frozen functions. Unobserved branches include injected
I/O failures and additional malformed input shapes. The mutation run killed all 15 mutations,
including committing the whole index, bypassing either malformed-input check, and overwriting a
conflicting staged state. The mutation tool verified the restored source bytes after each build.
Both tools live under `rust/parity/tools/a2e/`.

A2f can reuse `gate mark-stale` and `remediation` for PR review. The implementation and
post-fix flows continue to use their separate bundle generation and input steps. The agent
continues to author the checklist, apply findings, and copy plans to the archive.

A later plan-stage override of `gate satisfy` must preserve dispatch for both registered stages.
