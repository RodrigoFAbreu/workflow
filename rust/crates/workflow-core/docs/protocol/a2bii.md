# Slice A2b-ii: the plan review and amendment steps

The second half of slice A2b (A2-INV section 4, rows #13 to #19): the steps `review-plan.md`,
`record-manual-plan-review.md`, `apply-plan-review.md` (its step 1) and `request-plan-amendment.md`
run, and the two evidence-bound escapes those bodies name. It follows the frozen
[step conventions](step-conventions.md) and reuses slice A2a's framework and slice A2b-i's helpers
unchanged. Reference: the pinned oracle tree (Workflow 2.29.22's `oracle.frozen_scripts()`) and its
command bodies.

## What is ported

| Rust | Python reference | What |
| --- | --- | --- |
| `src/step_a2bii.rs` | `rust/parity/tools/steps/steps_a2bii.py` | the seven steps below |
| `git_transitions_5g2::request_plan_amendment_transaction_with` | (`request_plan_amendment_transaction`) | the frozen entry point with its one state write made by a caller's `publish`: `request_plan_amendment_transaction` passes `state_transaction`, `amendment request` passes `Txn::publish_for_commit`; the lifecycle lock, the evaluation, the witness publish inside the mutator and the rollback of a failed write are unchanged |

Every frozen function the steps run was already ported by an earlier slice; A2b-ii adds glue and the
one `_with` seam above. Its cases are command-line cases, so it has no wrapper module. Its register
entries are `defects/a2b.toml`: A2b-i and A2b-ii share the A2b row of `index.md`'s table (A2b-i needed none).

The R3 body rewrite passes the verdict file under `.ai-review/` (or at the feedback path). The
`UnclassifiedPathError` remedy text for a file elsewhere in the repository does not say so.

## The steps

`review context`, `review record-local` and `review ingest-manual` take `--stage plan` only; slice
A2d adds `implementation` to the values they admit (a value a step does not admit is
`invalid_request`, and no message enumerates the set). `amendment request` is the one step that
commits.

| step | options | results | refusals (besides section 2 of the conventions) |
| --- | --- | --- | --- |
| `review context` | `--work-item`, `--stage plan` | `context` (`phase`, `base_commit`, `governing_workflow_version`, `bundle_dir`, `bundle_id`, `review_content_id`, `advisory`, `requires_distinct`, `gate`, `round`, `feedback_path`, `prior_feedback`, `changes_since_review`) | `WrongGoverningVersionForPlanReviewStageError`, `WrongPhaseForPlanReviewStageError`; the bundle id's (`MissingRequiredBundleFileError`, ...); the content id's; `WorktreeOrHeadMismatchError`; `BundleRejectedError`; the bound check's (`ReviewedContentDriftError`, `PlanReviewBundleUnverifiedError`, `PlanReviewBindingInconsistentError`, `PlanReviewNotReadyError`) |
| `review record-local` | `--work-item`, `--stage plan`, `--verdict-file` (required) | `recorded` (`verdict`, `phase`, `bundle_id`, `review_content_id`, `advisory`, `round`, `audit`, `feedback_path`) | `review context`'s; `MalformedVerdictError`; `FeedbackOwnedByOtherWorkItemError`; `UnknownPlanReviewVerdictError`; the gate policy's (the audit) |
| `review ingest-manual` | `--work-item`, `--stage plan`, `--verdict-file`, `--two-stage-only true\|false` (default `false`), `--run-ref` | `ingested` (the ingest's seven keys, `feedback_path`, `run_ref`) | `FeedbackMissing`; the ingest's own (A2-INV Appendix A, record-manual-plan-review) |
| `review apply-check` | `--work-item`, `--stage plan` | `applicable` (`acceptance`, `binding`, `status`, `feedback_path`) | `FeedbackMissing`; `FeedbackStatusNotApplicableError`, `FeedbackNotForConsumedContentError`; the binding's (`FeedbackContentMismatchError`, `ReviewBundleManifestMismatchError`, `MissingRequiredBundleFileError`, `MissingFeedbackBindingFieldError`, `FeedbackBundleMismatchError`, with `evidence`: `binding`, `bundle_id`); `BundleRejectedError` |
| `amendment request` | `--work-item` (required), `--confirmation`, `--reason` (required), `--attribution` (repeatable) | `requested` (`phase`, `amendment_id`, `amendment_seq`, `amendment_base_commit`, `pre_amendment_approval_commit`, `recovered`) | `UserConfirmationRejectedError`, `AmendmentReasonRequired`; `PlanApprovalInProgressError`, `PlanApprovalJournalUnavailableError`; the lifecycle's (`AmendmentInFlightError`, `StaleLifecycleStateError`, `AmendmentResolutionConflictError`, `LaggingWorktreeAmendmentError`, `AmendmentBootstrapConflictError`, `AmendmentWitnessUnavailableError`, `LifecycleStateUnreadableError`, each with its `evidence`); `request_plan_amendment`'s (`WrongPhaseForAmendmentRequestError`, `AmendmentCheckpointActiveError`, `AmendmentRegistryMissingIdError`, `AmendmentCheckpointIdShapeError`, `AmendmentApprovalCommitUnreachableError`); exit 4: `GatePolicyFieldsChangedError` |
| `amendment clear-witness` | `--work-item` (required), `--authorization` (required) | `cleared` (`witness`: the witness it wrote) | `AmendmentWitnessClearRefusedError` (with `evidence` when the frozen refusal carries it), `AmendmentWitnessUnavailableError` |
| `amendment clear-resolution` | as `clear-witness` | as `clear-witness` | as `clear-witness` |

How each step sequences the frozen functions:

- **`review context`** is review-plan steps 2, 3 and 5, read-only: `validate_local_plan_review_preconditions`
  (the version and phase guards), the recomputed `compute_bundle_id` of the plan-stage bundle and
  `compute_review_content_id_plan_stage_for_work_item`, `assert_local_generation_matches` over its
  `MANIFEST.md`, the first `assert_bundle_not_rejected`, then
  `validate_local_plan_review_preconditions_bound` (its advisory). It adds what step 7's header needs:
  `review_stage_gate_context(..., "plan")` (`requires_distinct` asks for the `Reviewer model:` line),
  the feedback path, and `CHANGES_SINCE_REVIEW.md` beside the bundle when it exists (the agent reads
  its preamble). `round` is owner decision OQ6: the item's `review_round_counts` for the plan stage's
  local role plus one, or 1 while the counter is absent, malformed or not kept for the stage
  (`review_round_counts_errors`).
- **`review record-local`** is review-plan steps 2 to 8: the same guards again (a separate process),
  `assert_verdict_well_formed`, the second `assert_bundle_not_rejected`, the ownership guard
  (`read_review_feedback`, `assert_feedback_not_owned_by_other_work_item` with the state),
  `ensure_feedback_dir`, then one `state_transaction`: its mutator computes the audit
  (`local_review_audit`, an `APPROVE` only, as the body passes it) and the round on the state read
  under the lock and runs `record_local_plan_review` with the verdict text; its `before_publish`
  stores the verdict at the feedback path (`_write_review_feedback_atomically`). The verdict is the
  `Status:` the file states. A2-INV default D7: the body writes the file before the transaction; the
  step stores it in the transaction's critical section, as the manual ingest does, so a refusal
  inside the transaction leaves neither (`a2bii-rec-store-refused`); every success writes the same
  file and state. The verdict file is read before the guards; a file the plan stage classifies is a
  change to the reviewed content, so the agent writes it under `.ai-review/` or at the feedback path
  itself (`a2bii-rec-verdict-in-repo`, `a2bii-rec-verdict-in-docs`: a verdict file inside the repository
  but outside `.ai-review/` is refused with the frozen `UnclassifiedPathError` on both sides).
- **`review ingest-manual`** is record-manual-plan-review's one call,
  `ingest_manual_review_verdict(stage="plan", two_stage_only=..., run_ref=...)`, with the text of the
  resolved `REVIEW_FEEDBACK.md` (absent: `FeedbackMissing`, the body's step 4) or of
  `--verdict-file`. `run_ref` defaults to the body's: `session:local` and the resolved paste path.
  The body passes `--two-stage-only true`; without it the protocol's feedback-only row applies to a
  `"1"` item. The ingest's baseline warning goes to stderr, as Python prints it.
- **`review apply-check`** is apply-plan-review step 1, read-only: the feedback present
  (`FeedbackMissing`), then for a two-stage item the acceptance rule first
  (`assert_apply_plan_review_feedback` with `plan_review_publication_status`'s status), then, when
  it answers `bundle` (always for a `"1"` item), `assert_apply_review_feedback_binding(stage="plan")`,
  then the first `assert_bundle_not_rejected`.
- **`amendment request`** is request-plan-amendment steps 0 to 3: the user-only guard, the open-journal
  stop (`plan_approval_takeover_evidence`; any open journal stops it, as the body says, with the
  frozen class `PlanApprovalInProgressError`), the one entry point `request_plan_amendment_transaction`
  (the lifecycle lock (9), the lag probe and the predicate list, then one state transaction whose
  mutator publishes the `OPEN` witness before the state), `git add` of the state file (whole-file
  staging, as the body keeps it), one commit with `Workflow-Work-Item: <id>` as its final paragraph
  (`--attribution` lines before it), then `assert_gate_policy_fields_unchanged_or_tightened` on the
  commit. The lifecycle lock is released when the transaction returns, before the staging and the
  commit, as in the body (`a2bii-req-hook-probes-locks`). Step 1's own early reads of the phase and
  the checkpoints are not run: the body says they only report early, and the transaction checks
  both with the same classes. A design choice, not a register entry (it changes the reported refusal,
  never the state, and the reference step makes it too): every refusal the transaction reports (the
  lifecycle ones included: in flight, stale, lagging, resolution conflict, bootstrap conflict, witness
  unavailable) comes after the guard and the journal stop, and ahead of what the body's early reads
  would have reported first (the wrong phase and the active checkpoint, `a2bii-req-journal-wrong-phase`
  pins the journal stop at a wrong phase).
- **`amendment clear-witness` / `clear-resolution`** call `clear_amendment_witness` /
  `clear_amendment_resolution` with the user's literal.

### The user-only guards

`amendment request`, `clear-witness` and `clear-resolution` record a person's decision: each takes
the literal as an argument, `--work-item` is required, and, as the conventions say, the binary
cannot prove that the text came from the user. The two escapes run the frozen evidence-bound
validators. `request-plan-amendment.md` states its guard in prose only (literal text naming the
exact work item and the word `amendment`, and a non-empty reason); the step and its reference step
check that prose before anything is read or written, with the matching of `validate_user_confirmation`,
whose authority shape the body says it shares with `/approve-review`: the text is not blank, contains
the work item id and contains `amendment` (`UserConfirmationRejectedError`, the frozen class, with
messages in that function's form), and the reason is not blank (`AmendmentReasonRequired`). The
body's own rule (never invoke it for the user, never infer or carry over either text) stays the
body's.

New names (A2-INV section 1.2): `FeedbackMissing` (evidence: `feedback_path`) and
`AmendmentReasonRequired`.

## Committed intermediate states (A2-INV section 6)

| row | state | Python (the reference step) | Rust | register |
| --- | --- | --- | --- | --- |
| 2 | the verdict stored, the state not published | tolerated as frozen | one critical section (D7), the same end state | none |
| 3 | the ingest's baseline written, the state not published | `on_failure` removes it | the same | none (`a2bii-ing-on-failure`) |
| 5 | the `OPEN` witness published, the state not | the transaction's rollback, else the orphan test | the same function | none |
| 6 | the commit refused: `AMENDING_PLAN` published and staged | left published; the next request refuses (`AmendmentInFlightError`: its own request is open) | the state file, its index entries and the witness restored, so that the next request goes through on any branch or a detached `HEAD`; a stop between the state and the witness leaves row 5's state | `DIV-OQ2-RESTORE-ON-FAILED-COMMIT`: `a2bii-req-commit-refused`, `a2bii-req-restored-then-again` |
| 6 | the request published, not committed (staged or not) | refused (`AmendmentInFlightError`) | recognised as its own write under the lifecycle lock and committed as it is (`recovered: true`), the same commit a direct run makes | `DIV-OQ2-PENDING-AMENDMENT-REQUEST`: `a2bii-req-pending-staged`, `a2bii-req-pending-unstaged` |
| 30 | committed, the gate-policy check refuses | exit 4, the commit stays | the same | none (`a2bii-req-gate-policy-changed`) |

The recogniser (`pending_own_request`): the working item differs from `HEAD`'s only inside the fields
`request_plan_amendment` writes, with `amendment_history` and `phase` among them; the witness is
`OPEN` at the working history's length with that entry's request digest; the published
`state_revision` is above `HEAD`'s; and `request_plan_amendment` run on the state with those fields
back at `HEAD`'s values (the revision one below), the call's own reason and the entry's
`requested_at` reproduces the working item; and this worktree is the witness's requester (its root,
git dir and branch are the witness's). A pending request with another reason is not this call's, and
both sides refuse it (`a2bii-req-pending-other-reason`); the same state copied into a second linked
worktree is not that worktree's request, and both sides refuse it (`a2bii-req-pending-other-worktree`).

The recovered commit is of the bytes that were verified: the recogniser keeps them, and the step, under
the state lock, adopts the write only while the file still holds exactly those bytes, then checks that
the staged blob after `git add` is the hash of them; otherwise it refuses (`PendingRequestChanged`),
puts the index entry back and commits nothing. The recognition runs under the lifecycle lock, which the
step then releases, so the commit's binding is the bytes check rather than a longer lock: the entry
point takes the lifecycle lock itself, ahead of the state lock, and the lock order of
`step-conventions.md` forbids taking it inside the runner that holds the state lock. Recovery applies
only while `HEAD` is unchanged: the rebuilt `amendment_base_commit` is `HEAD`, so a request left
pending across any other commit falls back to the frozen `AmendmentInFlightError` on both sides.

## Cases

150 cases (`a2bii-*`), written by `rust/parity/tools/a2bii/gen_cases.py` (with slices A2a's and
A2b-i's helpers) from thirteen lifecycle states of slices P9c and P9d (`BASES`), all recorded with
`env -u TMPDIR`; `parity.py both` over them: 146 PASS, 4 DIVERGED (the four cases above).

| step | cases | what |
| --- | --- | --- |
| `review context` | 22 | bound rounds under human and automatic gates, a second round (the counter, the prior feedback, CHANGES_SINCE_REVIEW.md), the counter null, malformed and absent, the advisory, a legacy ready item; every refusal the fixtures reach (three wrong phases, two governing versions, no manifest, REJECTED, drift, a moved HEAD, row 4d); item resolution |
| `review record-local` | 27 | APPROVE (human, automatic with and without the model line, with an Optional finding, a second round, in place, `--work-item`), REVISE (Blocking, Important), BLOCK; the three malformed shapes, no or an unknown Status, a wrong phase, REJECTED, drift; the ownership guard (a foreign scoped file, the terminal-owner relaxation, an absent owner); the store refused in `before_publish`; argv |
| `review ingest-manual` | 26 | APPROVE, REVISE, BLOCK, a stated round, a 2.1 item, no bundle id, an automatic gate (admitted, the same family, no model line), `--verdict-file`, `--run-ref`; the missing file and every header, shape, binding, phase, version, duplicate and REJECTED refusal the fixtures reach; a `"1"` item on both rows; `on_failure` |
| `review apply-check` | 14 | row 10 (2.2, 2.1), row 11, BLOCK and APPROVE, the durable and content mismatches, a manifest naming another item, a `"1"` item (current, another bundle, a missing field), no feedback, REJECTED; argv |
| `amendment request` | 46 | IMPLEMENTING, SELF_REVIEWING, `"1"`, automatic, installed, attribution, the lock scope at the commit; every guard failure; the journal (this item, another, unreadable); every refusal of `request_plan_amendment`; the seven lifecycle refusals (the resolution conflict on both the lagging and the predicate path, and the write's own stale check); exit 4; the four OQ2 cases the pending request that is not this call's (another reason, another worktree), an open journal at a wrong phase and an outstanding claim; argv and item resolution |
| `amendment clear-witness` | 10 | cleared, then a request goes through; a wrong or stale literal; no, a `NONE` or a `RESOLVING` witness; a live witness; a torn one; argv |
| `amendment clear-resolution` | 5 | cleared; a wrong literal; an `OPEN` witness; none; argv |

The amendment witness lives under the git common directory, outside the fixture's tree: a case
writes it in its wrapper from bytes the frozen `_witness_template` builds (a requester or resolver
that no longer exists makes it undecidable, so its literal is fixed), and a case that needs a
request's own published state runs the Python reference step once in the wrapper, with the refusing
hook, on both sides. The lifecycle messages and the witness name the worktree's absolute path; the
wrapper writes it as `<CWD>` on both sides, so a divergence case needs no normalizer one side
lacks. `a2bii-cw-live` takes its literal from the witness the wrapper's own run wrote.
