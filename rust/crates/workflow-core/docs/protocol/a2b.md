# Slice A2b-i: the plan authoring steps

The first half of slice A2b (A2-INV section 4, rows #7 to #12): the steps `milestone-plan.md` and
`apply-plan-review.md` run to author a plan revision and hand it to review. It follows the frozen
[step conventions](step-conventions.md) and reuses slice A2a's framework (the grammar, the
envelope, `step_txn::with_locks`, the reference-step oracle) unchanged. The review and amendment
steps (#13 to #19) are the second half, A2b-ii. Reference: the pinned oracle tree (Workflow 2.29.22's
`oracle.frozen_scripts()`) and its command bodies.

## What is ported

| Rust | Python reference | What |
| --- | --- | --- |
| `src/step_a2b.rs` | `rust/parity/tools/steps/steps_a2b.py` | the six steps below |
| `step_cli::Opt::required_any`, `Opt::choice` | `Opt(True)`, `Opt(choices=...)` | a required option that admits any value; an optional one that admits a set |
| `step_cli::run` | `step.main` | a step that is not item-scoped and names the item it acted on (`plan route`, `plan authorize-identity-gap`) reports it as `work_item_id`, `"work_item_source": "argument"` |

Every frozen function the steps run was already ported by an earlier slice; A2b-i adds glue only.
`step_a2a::check_governing_version` is shared (now `pub(crate)`). Its cases are command-line
cases, so it has no wrapper module, and no case diverges, so it has no register file (`index.md`:
a slice that needs none creates none).

## The steps

None of them commits: the plan stage writes no commit of its own (`apply-plan-review.md` step 5).
Each state write is one `state_transaction`-equivalent (`Txn::publish`); the state lock is held for
that call only.

| step | options | results | refusals (besides section 2 of the conventions) |
| --- | --- | --- | --- |
| `plan entry` | `--work-item`, `--command milestone-plan\|apply-plan-review` (required), `--explicit-id true\|false` (default `false`) | `entered` (`withdrawal`, `marker_written`, `phase`, `status`: `plan_review_publication_status` without its private keys); `inert` for an item that is not two-stage | `TerminalWorkItem`; `UnsupportedGoverningVersion` (apply-plan-review); `PlanReviewPhaseNotPlanStageError`; `PlanReviewWithdrawalNeedsExplicitIdError`, `PlanApprovalInProgressError`, `PlanApprovalJournalUnavailableError` (the withdrawal); `PlanReviewBindingInconsistentError` (rows 4d and 6) |
| `plan route` | `--work-item`, `--work-item-type`, `--work-item-kind`, `--plan-path`, `--registry-path`, `--mapping-path`, `--plan-revision` (all required), `--base-commit` | `routed` (`created`, `governing_workflow_version`, `phase`, `plan_revision`, `state_revision`, `active_work_item_id`) | `BacklogError` (`code` `declaration_conflict`, `evidence.next_step`); `IdentityReferenceUndecidableError` (with its `evidence`); the route's own (`WorkItemIdReusedError`, `WorkItemTerminalReuseError`, `WorkItemDeclarationFactConflictError`, `PlanReviewInProgressError`, `PlanReviewPhaseNotPlanStageError`, `DefaultWorkflowVersionRetiredError`, `InvalidWorkItemIdError`, `InvalidWorkItemTypeError`); the configuration's (`CorruptJsonError`) |
| `plan authorize-identity-gap` | `--work-item`, `--authorization`, `--evidence-file` (required), `--checkpoint` | `authorized` (`checkpoint_id`, `record`) | `CheckpointClaimTakeoverRefusedError`; `CorruptJsonError` (the evidence file) |
| `plan sync-registry` | `--work-item`, `--checkpoints-file`, `--requirements-file` (required), `--plan-revision` (default the state's `plan_revision`), `--artifacts write\|keep` (default `keep`) | `synced` (`plan_revision`, `registry_path`, `mapping_path`, `artifacts_path`, `artifacts`, `checkpoint_ids`, `table`: `render_registry_markdown`) | the generators' (`NonTopologicalRegistryOrderError`, `UnownedCheckpointError`, `UnmappedRequirementError`), `CheckpointIdReusedError`, `IdentityReferenceUndecidableError` (with its `evidence`), `BacklogError`; `git add -N` failing is `internal_error` |
| `plan publish` | `--work-item`, `--plan-revision` (default the state's `plan_revision`) | `published` or `unchanged` (`plan_revision`, `review_content_id`, `phase`, `record`, `advisories`: `plan_size` and `plan_files`, two-stage items) | the three early checks (`AmendmentAnchorCoverageError`, `AmendmentAnchorMalformedError`, `AmendmentCheckpointIdShapeError`, `AmendmentPostRegistryMalformedError`, `PlanGoverningVersionSweepError`, `PlanArtifactDeclarationCoverageError`); the publish's (`ConsumedPlanReviewContentError`, `LegacyPlanReviewBindingUnknownError`, `PlanReviewInProgressError`, `PlanReviewPhaseNotPlanStageError`, `PlanReviewBindingInconsistentError`, `TerminalPlanRevisionPublicationError`, `UnsupportedGoverningVersionError`) |
| `plan bind` | `--work-item` | `bound` or `already_bound` (`phase`, `binding`, `current_bundle_id`) | the three early checks (the same classes as `plan publish`'s, `AmendmentPostRegistryMalformedError` included); the verifier's (`PlanReviewBundleUnverifiedError`, `ReviewedContentDriftError`); the bind's (`PlanReviewNotPublishedError`, `ConsumedPlanReviewContentError`, `LegacyPlanReviewBindingUnknownError`, `PlanReviewAlreadyReadyError`, `PlanReviewPhaseNotPlanStageError`, `PlanReviewBindingInconsistentError`, `WrongGoverningVersionForPlanReviewStageError`) |

How each step sequences the frozen functions:

- **`plan entry`** is step 0 of both bodies. A terminal item is refused first (`TerminalWorkItem`,
  the body's "refuse, naming the id"), then apply-plan-review's governing-version refusal. The
  step refuses a terminal item for any resolved target; milestone-plan's body refuses one only
  when `$ARGUMENTS` named it, and for a derived terminal target the frozen flow refuses later
  (`PlanReviewPhaseNotPlanStageError` for a two-stage item, `WorkItemTerminalReuseError` at the
  route for a `"1"` item). Nothing is written in either case; only the refusal's name differs.
  apply-plan-review refuses every terminal target, so it matches. An item
  that is not two-stage answers `inert`. Otherwise: `assert_plan_review_entry_phase` (row 1);
  milestone-plan only, at a ready phase: `assert_plan_review_withdrawal_allowed` with
  `--explicit-id`, then one transaction `withdraw_plan_review`; then one transaction
  `ensure_plan_review_binding_marker` (always, both bodies); then
  `plan_review_publication_status` once on the state that transaction published. The agent routes
  on `status.row`, as the bodies say; apply-plan-review never withdraws. `--explicit-id true` is
  given only when the user's argument named the work item (the body's `explicit_id`); it is
  separate from `--work-item`, which the agent may give for a derived target too.
- **`plan route`** is step 1 [2.1]: `generate_artifacts_declarations` with the four declared facts
  and `repo_root` (the collision check, its result discarded), then one transaction
  `route_work_item(state, load_config(repo_root), ...)`: the configuration is read inside the
  transaction, on both sides. `route_work_item` takes the configuration as a parameter and the
  reference step reads it inside the transaction as Rust does, so the sequential end states are
  identical to the body's: a parity-neutral placement.
- **`plan authorize-identity-gap`** is the escape both call sites name: the route's work-item form
  (no `--checkpoint`) and sync-registry's checkpoint form. The evidence file is the `evidence`
  the refusal's envelope carried; the literal is the user's. `authorize_identity_reference_gap`
  validates it as frozen; as the conventions say, the binary cannot prove who typed it.
- **`plan sync-registry`** is step 3 [2.1] and the publication point's items 1 and 3:
  `generate_registry`, `generate_mapping`, `write_registry_and_mapping` (the item's declared
  paths), with `--artifacts write` `generate_artifacts_declarations` written to
  `artifacts_path_for_work_item` as `write_registry_and_mapping` writes its files
  (`json.dumps(..., indent=2)` and a newline), then `git --literal-pathspecs add -N --` of the
  plan, registry, mapping and declaration paths. The table re-embed stays the agent's (A2-INV
  default D1). The declaration is written only when asked, because steps 4 and 5 may edit it and
  the publication point and apply-plan-review step 5 rewrite only the registry and mapping.
  What the R3 body rewrite passes: milestone-plan step 3 passes `--artifacts write`, because the
  frozen body always writes the declaration there; the publication point and apply-plan-review
  step 5 pass `keep`. With `keep` at step 3 a fresh item fails at `git add -N` (the declaration
  is missing; case `a2b-sync-fresh-keep-no-artifacts`), and a revising item keeps the previous
  revision's declaration, which the frozen step 3 would have regenerated from the template.
- **`plan publish`** is the publication point's items 4 and 5: for a two-stage item the three early
  checks, then one transaction whose mutator computes F
  (`compute_review_content_id_plan_stage_for_work_item`) and runs `publish_plan_revision`, then the
  two advisories; a `"1"` item publishes with no content id and no checks.
- **`plan bind`** is step 6's bind and apply-plan-review step 7'.2: the three early checks,
  `verify_plan_review_bundle`, then one transaction `bind_plan_review_bundle` with its binding, as
  the bodies run them.

Input files (`--checkpoints-file`, `--requirements-file`, `--evidence-file`) are read with
`_load_json` relative to the repository root. An absent file or JSON null is `invalid_request`
(`<option> '<path>' names no file, or a file holding JSON null`), as is a value of the wrong kind
(`... does not hold a list` / `an object`); JSON that does not parse is `CorruptJsonError`. A
`--plan-revision` is one to eighteen decimal digits, else `invalid_request` (`--plan-revision '<v>'
is not a whole number`).

New names (A2-INV section 1.2): `TerminalWorkItem`. `BacklogError` (a class of
`workflow_backlog`, which the framework does not name) is named by the two steps that call the
declaration generator, with its `code` and, in `evidence.next_step`, its next step.

## Committed intermediate states (A2-INV section 6)

No step here commits, so OQ2's two windows (restore on a failed commit, a pending own write) do not
arise. Rows 1 and 4, re-entered as frozen:

| row | state | case |
| --- | --- | --- |
| 1 | after the withdrawal: the non-ready row, no second withdrawal | `a2b-entry-mp-after-withdrawal` |
| 1 | after the marker: a no-op | `a2b-entry-mp-revising`, `a2b-entry-ap-revising` |
| 1 | after the route: the resume branch steps `state_revision` again (tolerated, not byte-idempotent) | `a2b-route-resume-again` |
| 1, 4 | after the registry files: rewritten, no id rechecked | `a2b-sync-same` |
| 1, 4 | after the publish: row 9, then the publish is unchanged for equal content | `a2b-entry-mp-published`, `a2b-publish-again` |
| 1 | after the bind: `already_bound` | `a2b-bind-after-bind` |

## Cases

141 cases (`a2b-*`), written by `rust/parity/tools/a2b/gen_cases.py` (with slice A2a's helpers)
from eight lifecycle states of slices P9c and P9d (`BASES`), all recorded with `env -u TMPDIR`;
`parity.py both` over them: 141 PASS.

| group | cases | what |
| --- | --- | --- |
| `a2b-argv-*` | 11 | the new options' parser refusals, `--plan-revision` shapes, `--attribution` on a step that does not commit |
| `a2b-entry-*` | 38 | rows 1, 2, 3, 4a, 4b, 4c, 4d, 5 (the marker), 6, 7, 8, 9, 10, 11 through both bodies; the withdrawal at the three ready phases, with an open amendment, with no record, refused without `--explicit-id true`, the journal (this item, another, unreadable) and the re-run after it; the terminal, `"1"` and unknown-version items |
| `a2b-route-*` | 20 | fresh (with a base, taking the active pointer, with no state file), resume (again, a fact conflict, a null fact filled, ready, past the plan stage), terminal, the configuration (retired default, invalid, edited, missing), the collision, a bad id and type, a reused id, the undecidable reference with its evidence |
| `a2b-gap-*` | 12 | both forms authorized, then the route and the sync admitted; a second authorization; a wrong literal, another identity, the wrong form, evidence of no gap; the evidence file absent, of the wrong kind, not JSON |
| `a2b-sync-*` | 18 | the same checkpoints, the declaration written, an explicit revision, a new checkpoint (admitted, undecidable, reused), the generators' three refusals, the input files, the collision after the write, a fresh item's four intent-to-add paths, `git add -N` failing twice, a null `mapping_path` |
| `a2b-publish-*` | 22 | published (2.2, 2.1, a legacy marker with the revision advanced, the Files advisory), unchanged, every refusal of the publish, each early check failing on its own (the malformed registry included), a `"1"` item, a revision the registry does not hold |
| `a2b-bind-*` | 20 | bound, already bound (twice), every refusal of the bind, each cause of the verifier on its own (no manifest, REJECTED, no archive, a mixed bundle, a stale revision, drift), each early check failing on its own (the malformed registry included) |

Cases that read the lock files list `.ai-review/runtime` (A2a's `EVIDENCE_LOCKS`): a refusal before
the first write leaves no lock file, and the route's configuration refusal (read inside the
transaction) leaves it on both sides.

Not a case, and why:
- **`plan_size_advisory` above the soft limit**: the plan would need seven anchored checkpoints;
  the advisory is a pure function with its own function cases, and the step only passes the
  registry through.
- **`BacklogScriptUnavailableError`**: the Rust program carries the backlog code, so the import
  cannot fail; only the parity ops reach that branch.
