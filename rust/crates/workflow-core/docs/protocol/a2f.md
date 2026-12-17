# Slice A2f

A2f adds the eight step names in A2-INV rows 52–58 using the
[step conventions](step-conventions.md) and the frozen Workflow 2.29.22
oracle. Successful calls use the step envelope. The retention engines also
remain available through the existing `workflow retention` command.

| Step | Frozen Python function and line | Rust entry in `step_a2f` | Case prefix | Cases |
| --- | --- | --- | --- | ---: |
| `pr begin-review` | `workflow_state.begin_pr_review` 22146 | `begin_review` | `a2f-pr-begin-` | 22 |
| `pr mark-applied` | `workflow_state.mark_pr_key_applied` 22100 | `mark_applied` | `a2f-pr-mark-` | 4 |
| `policy preview` | `workflow_state.gate_policy_adoption_preview` 21441 | `preview_policy` | `a2f-policy-preview-` | 6 |
| `policy adopt` | `workflow_state.adopt_gate_policy` 21491, `record_gate_policy_adoption` 21024, `validate_gate_policy_adoption_commit` 21074 | `adopt_policy` | `a2f-policy-adopt-` | 15 |
| `archive preview` | `workflow_retention.archive_item` 1197 and `remove_item` 1808, both dry runs | `preview_archive` | `a2f-archive-preview-` | 9 |
| `archive apply` | `workflow_retention.archive_item` 1197 and `remove_item` 1808 | `apply_archive` | `a2f-archive-apply-` | 9 |
| `archive prune` | `workflow_retention.prune_archives` 2106 | `prune` | `a2f-archive-prune-` | 11 |
| `legacy retire` | `workflow_state.retire_legacy_work_item` 19130 and `validate_legacy_retirement_commit` 19213 | `retire` | `a2f-legacy-` | 13 |

## Calls and reuse

- PR begin runs the existing PR transition with its forge query inside the
  same state transaction. Its four continuation results carry `cause`, `key`,
  `phase` and `reopened`. A stop outcome keeps the frozen result code and fact
  evidence. Marking a key applied runs the existing mutator in one transaction
  and reports `applied` or `already_applied`. Both require `--work-item`.
- Policy preview exposes the frozen preview fields. Adoption takes
  `--confirmation` and repeatable `--attribution`. It composes the existing
  policy preview, confirmation validator, state mutator, top-level staging and
  commit validator around the shared transaction runner. The fixed subject and
  adoption trailer use the preview digest. The result includes the effective
  policy after the commit.
- Archive preview runs both RT3 dry runs for an explicit `--work-item`.
  Archive apply takes the returned `--mode archive_then_remove|remove_only`
  and `--confirmation`. It stops on the first apply refusal. A fresh preview
  identifies the remove-only path when the archive has been placed. Prune takes
  repeatable `--work-item` options and applies when `--confirmation` is present.
  Engine refusals carry their code and next-step text as evidence.
- Legacy retirement takes explicit `--work-item` and `--confirmation` and
  supports repeatable `--attribution`. The existing mutator and state staging
  feed a single commit with the confirmation body line and the two frozen
  trailers. The gate-policy and retirement validators run on the new commit.

The fixtures reuse the lifecycle and retention inputs. The PR and retention
queries use fixed replies through the forge seam. Commit fixtures compare
HEAD, its tree and message, the stage entries, and the working state. Archive
fixtures also compare the archive and index after each step.

## Divergences

| Register entry | Pinning cases | Behavior |
| --- | --- | --- |
| `DIV-OQ2-RESTORE-ON-FAILED-COMMIT` | `a2f-policy-adopt-hook-refusal`, `a2f-legacy-hook-refusal` | The runner restores the pre-write state bytes and index entry. |
| `DIV-OQ2-PENDING-POLICY-ADOPTION` | `a2f-policy-adopt-pending` | A verified pending adoption keeps the history reconstructed from the committed parent and the original timestamp. |
| `DIV-OQ2-PENDING-LEGACY-RETIREMENT` | `a2f-legacy-pending`, `a2f-legacy-pending-staged` | The runner can commit a pending retirement verified by rebuilding the item from HEAD with the published clock. |

## Evidence

The 89 A2f cases produced 84 exact matches and five registered divergences
in both parity modes. The archive cases include a partially removed review
folder and a busy prune lock.

`tools/a2f/arcs.py` measured 479 of 553 lines and 240 of 320 branch
directions in the selected frozen functions and the A2f reference steps.
`tools/a2f/mutants.py` killed all eight hand-written Rust mutants. Their
pinning cases cover repeat PR consumption, adoption index checks and
restoration, retirement re-entry and validation, archive creation, and
prune confirmation.

## Later integration

The Controller's apply-PR route composes these calls with A2c's generation
recording and A2e's stale approval and remediation steps. The launcher and
shadow slices still need to route and replay the new verbs. The bootstrap
command's retirement belongs to cutover.
