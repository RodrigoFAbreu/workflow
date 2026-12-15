# Slice A2e — Functional review and acceptance steps

A2-INV rows 40–51, following [the step conventions](step-conventions.md). The reference
steps compose the installed Workflow 2.29.22 functions resolved by `oracle.frozen_scripts()`.
The case wrapper records the commit SHA, tree, message, index entries and tracked status
alongside the normal stdout, stderr, status and filesystem comparison.

| Row | Step and reference function | Frozen calls and lines | Rust body | Cases |
| --- | --- | --- | --- | --- |
| 40 | `legacy adopt` / `legacy_adopt` | `workflow_state.promote_legacy_work_item` 19014 | `legacy_adopt` | `a2e-legacy-*` (4) |
| 41 | `functional evidence` / `functional_evidence` | `workflow_state.discover_current_functional_checklist_evidence` 16524 | `functional_evidence` | `a2e-evidence-*` (7) |
| 42 | `functional checklist-commit` / `checklist_commit` | checklist discovery 16524, `workflow_fingerprint.ensure_feedback_dir` 2304 | `checklist_commit` | `a2e-checklist-*` (6) |
| 43 | `functional begin-apply` / `begin_apply` | `workflow_state.load_config` 10517, `workflow_fingerprint.assert_functional_review_not_already_consumed` 2351 | `begin_apply` | `a2e-begin-*` (6) |
| 44 | `functional consume` / `consume` | `workflow_fingerprint.mark_functional_review_consumed` 2381 | `consume` | `a2e-consume-*` (4) |
| 45 | `remediation preflight` / `remediation_preflight` | `workflow_state.assert_default_admits_new_work_item` 10580 | `remediation_preflight` | `a2e-remediation-preflight`, `a2e-remediation-retired` (2) |
| 46 | `remediation create-child` / `create_child` | `workflow_state.create_remediation_child_work_item` 13996, `mark_pr_key_applied` 22100 | `create_child` | `a2e-child-*` (7) |
| 47 | `gate mark-stale` / `mark_stale` | `workflow_state.mark_technical_approval_stale` 15281 | `mark_stale` | `a2e-stale-*` (6) |
| 48 | `accept preflight` / `accept_preflight` | `workflow_state.validate_user_confirmation` 14517, `resolve_own_registry_completion_status` 11583, `milestone_complete_gate_reachable` 11572, `assert_finding_dispositions_recorded` 16922, `assert_human_acceptance_pr_approved` 21950, `workflow_backlog.cmd_preflight_accept` 1215 | `accept_preflight` | `a2e-preflight-*` (13) |
| 49 | `accept complete` / `accept_complete` | confirmation 14517, `workflow_state.complete_work_item` 13898 | `accept_complete` | `a2e-complete-*` (15) |
| 50 | `gate satisfy --stage acceptance` / `gate_satisfy` | backlog preflight 1215, `workflow_state.satisfy_acceptance_gate` 21891 | `gate_satisfy` | `a2e-satisfy-*` (10, including implementation delegation) |
| 51 | `accept finish` / `accept_finish` | `workflow_backlog.cmd_accept` 1243, `workflow_state.write_finding_dispositions_record` 16976, `stage_scoped_state` 21158, `acceptance_satisfied_by_trailer` 21866 | `accept_finish` | `a2e-finish-*` (13) |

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
  pointer. A remediation child skips backlog writes. The final paragraph carries the work
  item trailer and, with `--policy true`, the policy digest trailer.

## Shared changes

- `step_cli::find_step` selects the last matching definition, as the Python registry does
  (commit `8c6182c9d0`). A2e registers the acceptance and implementation stages under
  `gate satisfy` and calls the A2a body for implementation. The effective step list contains
  each name once. The raw registry test checks the single A2e-owned override.
- The dispatcher accepts the remediation step's `--parent` spelling through the common item
  resolver. The step seams accept a canned forge for parity runs, while the production CLI
  uses the ported default resolver and runner.
- The coverage ledger keeps the call sets of both registry definitions and recognizes the
  backlog reference functions.

## Registered divergences

- `DIV-OQ2-RESTORE-ON-FAILED-COMMIT` — `a2e-stale-restore` compares the frozen
  published and staged state on hook failure with Rust's restored state and index.
- `DIV-OQ1-A2E-STALE-INDEX` — `a2e-stale-dirty-index` compares the frozen whole-index
  commit with Rust's refusal before publish when an unrelated path is staged.

## Verification

The 93 A2e cases compare the frozen and Rust envelopes, files and Git effects. The parity
suite reports 91 PASS and two registered DIVERGED cases under both `both` and `check`.
The Python monitoring run observed 510 of 545 lines and 181 of 232 branch directions across
the reference steps and the selected frozen functions. Unobserved branches include injected
I/O failures, and additional malformed input shapes. The mutation run killed all 11 mutations, including removing the
OQ2 restore, ignoring a consumed marker, dropping the applied PR key, and losing a pending
completion's scoped staging. The mutation tool verified the restored source bytes after each
build. Both tools live under `rust/parity/tools/a2e/`.

A2f can reuse `gate mark-stale` and `remediation` for PR review. The implementation and
post-fix flows continue to use their separate bundle generation and input steps. The agent
continues to author the checklist, apply findings, and copy plans to the archive.

A later plan-stage override of `gate satisfy` must preserve dispatch for both registered stages.
