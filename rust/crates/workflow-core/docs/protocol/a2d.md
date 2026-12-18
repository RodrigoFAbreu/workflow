# Slice A2d: implementation review and technical approval

The implementation-review steps (A2-INV section 4, rows #35 to #39, and the implementation stage of
rows #13 to #15): `review-implementation.md`, `record-manual-implementation-review.md`,
`apply-implementation-review.md`'s entry write and step 1, and `approve-review.md`'s implementation
half. It follows the frozen [step conventions](step-conventions.md) and reuses slice A2a's framework,
slice A2b-ii's review steps (extended to `--stage implementation`, not forked) and slice A2b2's `gate
approve` (likewise). Reference: the pinned oracle tree (Workflow 2.29.22's `oracle.frozen_scripts()`)
and its command bodies.

## What is ported

| Rust | Python reference | What |
| --- | --- | --- |
| `src/step_a2d.rs` | `rust/parity/tools/steps/steps_a2d.py` | `bundle verify`, `review write-advisory`, `review apply-begin`, `review pin-block`, and the implementation stage of the four steps below |
| `src/step_a2bii.rs` (`review context`, `record-local`, `ingest-manual`) | `steps_a2bii.py` | `--stage implementation` admitted, dispatched to `step_a2d`; `record-local` and `ingest-manual` take `--attribution` for the implementation stage only (an implementation REVISE commits; the plan stage still finds the option unknown) |
| `src/step_a2b2.rs` (`gate approve`) | `steps_a2b2.py` | `--stage implementation` admitted, dispatched to `step_a2d` |

Every frozen function the steps run was already ported by an earlier slice; A2d adds glue only. Its
cases are command-line cases, so it has no wrapper module; its register entries are `defects/a2d.toml`.
None of its steps calls `bundle record-generation` (slice A2c's): the bodies run it as a separate step
between these, and a case that needs a recorded generation starts from a lifecycle state that holds
one.

## The steps

| step | options | results | refusals (besides section 2 of the conventions) |
| --- | --- | --- | --- |
| `bundle verify` | `--work-item`, `--stage implementation` | `verified` (`bundle_dir`, `bundle_id`, `review_content_id`, `base_commit`) | `ImplementationReviewBundleUnverifiedError`, `WorktreeOrHeadMismatchError`, `BundleRejectedError` |
| `review context --stage implementation` | `--work-item` | `context` (`mode`: `authoritative` or `advisory`, `phase`, `base_commit`, `governing_workflow_version`, `plan_path`, `bundle_dir`, `bundle_id`, `review_content_id`, `gate`, `requires_distinct`, `round` (authoritative only), `feedback_path`, `prior_feedback`, `changes_since_review`) | `WrongPhaseForAdvisoryReview`; `WrongGoverningVersionForImplementationReviewStageError`, `WrongPhaseForImplementationReviewStageError`; `bundle verify`'s |
| `review write-advisory` | `--work-item`, `--verdict-file` (required) | `written` (`verdict`, `bundle_id`, `review_content_id`, `feedback_path`) | `WrongPhaseForAdvisoryReview`; `bundle verify`'s; `FeedbackOwnedByOtherWorkItemError`; the self-check's (`MissingFeedbackBindingFieldError`, `FeedbackBundleMismatchError`) |
| `review record-local --stage implementation` | `--work-item`, `--verdict-file` (required), `--attribution` (repeatable) | `recorded` (`verdict`, `phase`, `bundle_id`, `review_content_id`, `round`, `audit`, `feedback_path`); a REVISE's commit | `review context`'s authoritative ones; `MalformedVerdictError`; `FeedbackOwnedByOtherWorkItemError`; the record's; commit-pending's (`ReviewStageWriteNotCommittableError`, `DirtyIndexBeforeStagingError`) |
| `review ingest-manual --stage implementation` | `--work-item`, `--verdict-file`, `--two-stage-only true` (optional; `false` is invalid_request), `--attribution` (repeatable); `--run-ref` is invalid_request | `ingested` (the ingest's seven keys, `feedback_path`, `run_ref`); a REVISE's commit | `FeedbackMissing`; the ingest's own (A2-INV Appendix C, record-manual-implementation-review); commit-pending's |
| `review apply-begin` | `--work-item`, `--stage implementation`, `--attribution` (repeatable) | `begun` (`entered`, `binding`, `status`, `entry_commit`, `pin_recorded`, `pin_commit`, `recovered`, `feedback_path`) | `TerminalWorkItem`, `UnsupportedGoverningVersion`; `IllegalApplyingReviewFeedbackEntryPhaseError`; `FeedbackMissing`; the binding's (`ReviewBundleManifestMismatchError`, `MissingRequiredBundleFileError`, `FeedbackContentMismatchError`, `MissingFeedbackBindingFieldError`, `FeedbackBundleMismatchError`, with `evidence`: `binding`, `bundle_id`); `BundleRejectedError`; commit-pending's |
| `review pin-block` | `--work-item`, `--command approve-review` (required), `--attribution` (repeatable) | `pinned`, `already_pinned`, `not_block` (`command`, `status`, `pin_recorded`, `committed`, `recovered`, `bundle_id`, `review_content_id`) | `UnsupportedGoverningVersion`, `FeedbackMissing`; the bundle id's and content id's |
| `gate approve --stage implementation` | `--work-item` (required), `--confirmation` (required), `--attribution` (repeatable) | `approved` (`stage`, `phase`, `basis`, `record`, `bundle_id`, `review_content_id`, `pin_recorded`, `recovered`) | `UnsupportedGoverningVersion`; `GateNotSatisfiableError` (code: the wrapper's cause; on `implementation_provenance_stale` the verifier's own message); `BundleRejectedError`; `UserConfirmationRejectedError`; the content id's; the transaction's and staging's own; exit 4: `MalformedTechnicalApprovalCommitError`, `MissingApprovalRecordError`, `PostApprovalManifestMismatchError` |

### How each step sequences the frozen functions

- **`bundle verify`** is review-implementation step 4 (and A3): `verify_implementation_review_bundle`,
  `assert_local_generation_matches` over the bundle's `MANIFEST.md`, then the first
  `assert_bundle_not_rejected`. Read-only.
- **`review context --stage implementation`** is step 0's branch: a `"2.2"` item at
  AWAITING_LOCAL_IMPLEMENTATION_REVIEW is `authoritative` (A1:
  `validate_local_implementation_review_preconditions`); anything else is `advisory`, whose step 2
  phase guard admits AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW only, for every governing version (the
  body names no version refusal there). Then `bundle verify`'s three calls and
  `review_stage_gate_context(..., "implementation")`. `round` is owner decision OQ6 (the item's
  `review_round_counts` for the implementation stage's local role, plus one), for the authoritative
  branch only.
- **`review write-advisory`** is the advisory branch's steps 1, 2, 4 and 7: the phase guard, `bundle
  verify`'s calls, then the verdict file's read (the phase and the bundle are checked before anything
  is read, as the body orders them), the second `assert_bundle_not_rejected`, the ownership guard
  (`read_review_feedback`, `assert_feedback_not_owned_by_other_work_item` with the state, including
  its legacy terminal-owner relaxation), the self-check of the composed text
  (`parse_review_feedback_binding_fields`, `assert_feedback_matches_bundle` against the recomputed
  `bundle_id` and the item's `base_commit`), `ensure_feedback_dir`, then the write of
  `REVIEW_FEEDBACK.md`, as the body writes it (A2-INV default D6); nothing else is written. A
  `"2.2"` item at AWAITING_LOCAL_IMPLEMENTATION_REVIEW is the authoritative branch, so the advisory
  write refuses it (`WrongPhaseForAdvisoryReview`).
- **`review record-local --stage implementation`** is the authoritative branch A1 to A6: the version
  and phase guards, `bundle verify`'s calls, the verdict file's read, `assert_verdict_well_formed`, the second
  `assert_bundle_not_rejected`, the ownership guard, `ensure_feedback_dir`, then one
  `state_transaction` whose mutator computes the audit (`local_review_audit`, an APPROVE only) and the
  round on the state read under the lock and runs `record_local_implementation_review` with the
  verdict text, and whose `before_publish` stores the verdict file (A2-INV default D7, as slice
  A2b-ii's plan stage). A REVISE is then committed alone by
  `commit_pending_applying_review_feedback_entry` with the `--attribution` lines; an APPROVE is left
  uncommitted (the approval commit takes it); a BLOCK writes the file only.
- **`review ingest-manual --stage implementation`** is record-manual-implementation-review's one call,
  `ingest_manual_review_verdict(stage="implementation")` (the same ported function the protocol's
  `record-external-result` calls), then a REVISE's commit by
  `commit_pending_applying_review_feedback_entry`. The body's own arguments are fixed:
  `two_stage_only=True` (an omitted `--two-stage-only` is true, an explicit `false` an invalid
  request: a `"1"` or `"2.1"` item is refused with
  `WrongGoverningVersionForImplementationReviewStageError`, never recorded as a feedback-only row) and
  `run_ref` `session:local <resolved paste path>` (a reporter's `--run-ref` belongs to the protocol's
  `record-external-result`, so the command port refuses it). The call, its input and its output
  projection are slice A2b-ii's (`ingest_manual_call`), shared with the plan stage; only the stage, the
  two arguments and the REVISE commit differ.
- **`review apply-begin`** is apply-implementation-review's entry write and step 1: a terminal item
  (`TerminalWorkItem`, the body's "non-terminal") and step 0's governing-version refusal write
  nothing; then, unless the item is already at APPLYING_REVIEW_FEEDBACK, one transaction
  `enter_applying_review_feedback`; then the feedback (`FeedbackMissing`),
  `assert_apply_review_feedback_binding(stage="implementation")` on the state that entry published
  (its content mode depends on the phase, ws:18073, so the entry comes first, as frozen), the first
  `assert_bundle_not_rejected`, `commit_pending_applying_review_feedback_entry` (it commits the entry
  or a pending REVISE write alone), and, for a `BLOCK` feedback, `review pin-block`'s pin with the
  binding's recomputed `bundle_id` and the implementation-stage content id, committed alone. A refusal
  after the entry write carries `"state_changed": true` (A2-INV section 6 row 26). The binding's
  evidence (`binding`, `bundle_id`) is attached only to a Workflow class (with its string `code`); a
  built-in the helper raised inside its `try` (a `KeyError` for an absent `base_commit`) stays a raised
  error, `internal_error` with exit 1, as the central classifier makes it.
- **`review pin-block --command approve-review`** is approve-review step 1's durable BLOCK pin: the
  governing-version refusal, the feedback, its `Status:`, the recomputed `compute_bundle_id` and
  implementation-stage content id, then one transaction `record_technical_review_block_pin`, compared
  with the state read immediately before it (the body's "if identical, no new commit is needed"). The
  pin stays uncommitted, as frozen (the body never commits it; A2-INV section 8, item 7).
  apply-implementation-review's pin is written only by `review apply-begin`, after the entry's binding,
  the first REJECTED check and commit-pending, as the frozen flow does: a new pin is committed alone
  there, the state file staged whole (`git add -- WORKFLOW_STATE.json`, as the body says), subject
  `chore(workflow): review pin-block <id>` (the pin operation's subject: apply-begin's second commit
  carries it too, after the entry commit's own `chore(workflow): record entry into
  APPLYING_REVIEW_FEEDBACK for <id>`), the `--attribution` paragraph, `Workflow-Work-Item: <id>` as
  the final paragraph.
- **`gate approve --stage implementation`** is approve-review steps 0 to 4 and its implementation half
  (C1), in slice A2a's `gate satisfy` shape: the governing-version branch; for a `BLOCK` feedback the
  pin first (left uncommitted, as frozen); the one `technical_approval_gate_status` call on the state
  re-read after it (unreachable: `GateNotSatisfiableError` with the cause as `code`); the first
  `assert_bundle_not_rejected`; the fresh content id and projection
  (`load_implementation_stage_classification`,
  `compute_review_content_id_implementation_stage_at_commit` at `HEAD`); `resolve_approval_basis` with
  the `--confirmation` text and the wrapper's `pinned_block`; `build_approval_record` with the
  projection's `review_content_manifest` and the item's `reviewed_implementation_head`; one transaction
  `apply_technical_approval`; the item-scoped staging (`_stage_state_for_commit`); one commit (subject
  `chore(workflow): gate approve <id>`, the `--attribution` paragraph, then
  `Workflow-Technical-Approval: <content id>` and `Workflow-Work-Item: <id>`);
  `validate_technical_approval_commit` and `verify_post_approval_manifest_match` (exit 4).

### The user-only guard

`gate approve` records a person's decision: `--work-item` and `--confirmation` are required, and the
frozen `validate_user_confirmation` runs inside `resolve_approval_basis`, before any write except the
BLOCK pin, which the body records first. As the conventions say, the binary cannot prove that the text
came from the user; the body's rule (never supply it for the user, never infer or carry it over) stays
the body's. `review pin-block`, `review apply-begin` and the review steps record no person's decision.

New names (A2-INV section 1.2): `WrongPhaseForAdvisoryReview` (review-implementation step 2 refuses
"naming the actual phase" with no class). `TerminalWorkItem` and `FeedbackMissing` are slices A2b-i's
and A2b-ii's; `apply-begin`'s `FeedbackMissing` message drops "Nothing was written", since the entry
write precedes it.

## Committed intermediate states (A2-INV section 6)

| row | state | Python (the reference step) | Rust | register |
| --- | --- | --- | --- | --- |
| 2 | the verdict stored, the state not published | as frozen | one critical section (D7) | none |
| 3 | the ingest's baseline written, the state not published | `on_failure` removes it | the same function | none |
| 8 | the approval published, not committed (its commit refused) | left published and staged | the state file and its index entry restored | `DIV-OQ2-RESTORE-ON-FAILED-COMMIT`: `a2d-ga-commit-refused` |
| 8 | the item-scoped staging refused (the state already staged and differing from `HEAD`, another item's residue) after the approval is published | left published | the state file and its index entry restored | `DIV-OQ2-RESTORE-ON-FAILED-COMMIT`: `a2d-ga-staging-dirty` |
| 8 | the approval published, not committed (staged or not) | builds and writes the record again, then commits | rebuilt like Python builds it (this call's basis, literal and ids, the published `recorded_at`, the revision one below the published one, above `HEAD`'s); when it reproduces the working item and nothing else is staged, committed as verified: the state file's bytes checked when the restore is armed, scoped staging as frozen, the staged blob checked against the verified one (`recovered: true`) | `DIV-OQ2-PENDING-USER-TECHNICAL-APPROVAL`: `a2d-ga-pending-staged`, `a2d-ga-pending-unstaged` |
| 8 | the recovered approval's commit refused again | writes a new approval, commit refused, left published and staged | the pending bytes kept, the state file's index entry restored as it stood (staged or not) | `DIV-OQ2-RESTORE-ON-FAILED-COMMIT`: `a2d-ga-pending-staged-refused`, `a2d-ga-pending-unstaged-refused` |
| 9 | the approval committed, the validators not run | refused: `HEAD` moved past the generation (`bundle_generation_mismatch`) | the same | none (`a2d-ga-already-committed`) |
| 25 | a local or manual REVISE published, its commit not made | left published; `review apply-begin` commits it (ws:21240) | the same | none (`a2d-rec-revise-commit-refused`, `a2d-ing-revise-commit-refused`, `a2d-ab-22-revise-pending`, `a2d-ab-manual-revise-pending`) |
| 26 | the entry written, then a refusal (binding, feedback, REJECTED, staging) | the refusal with `state_changed: true`; re-entry skips the entry and resumes | the same | none (`a2d-ab-binding-mismatch`, `-again`, `a2d-ab-binding-missing-field`, `a2d-ab-binding-bundle-file-missing`, `a2d-ab-binding-base-commit-missing`, `a2d-ab-content-mismatch`, `a2d-ab-content-manifest-mismatch`, `a2d-ab-feedback-missing`, `a2d-ab-rejected`, `a2d-ab-index-dirty`, `a2d-ab-entry-commit-refused`) |
| 27 | the apply pin's commit refused | left published and staged; the re-run finds the pin idempotent and never commits it | restored | `DIV-OQ2-RESTORE-ON-FAILED-COMMIT`: `a2d-ab-pin-commit-refused` |
| 27 | the pin published, not committed (staged or unstaged) | idempotent: nothing committed | the working pin list holds this pin, `HEAD` lacks it and is readable, the working item rebuilt like Python builds it (this call's ids, the working list's last `recorded_at`, the revision one below the published one, above `HEAD`'s), nothing outside the item differs and nothing else is staged: committed as verified (bytes checked when the restore is armed, the staged blob checked against them) | `DIV-OQ2-PENDING-BLOCK-PIN`: `a2d-ab-pin-pending-staged`, `a2d-ab-pin-pending-unstaged` |
| 27 | the recovered pin's commit refused again | idempotent: nothing committed (exit 0) | the pending bytes kept, the index entry restored as it stood; the refusal | `DIV-OQ2-RESTORE-ON-FAILED-COMMIT`: `a2d-ab-pin-pending-staged-refused`, `a2d-ab-pin-pending-unstaged-refused` |

A pending write the rebuild does not reproduce, or beside which another path is staged, is not this
call's and runs as frozen on both sides (`a2d-ga-pending-other-confirmation`,
`a2d-ga-pending-revision-not-above`, `a2d-ga-pending-other-staged`, `a2d-ab-pin-pending-not-own`,
`a2d-ab-pin-pending-other-staged`). The pin's recovery is tried only when the working state already
holds this pin; an unreadable `HEAD` snapshot is insufficient evidence and the frozen transaction runs
(a function-level test, as `HEAD` cannot be unreadable at the pin once the entry commit has landed).
approve-review's own pin stays uncommitted on both sides (`a2d-pin-ar`, `a2d-ga-block`); beside an
entry write, commit-pending refuses it with its frozen remedy (`a2d-ab-residue-pin`). The pin's
recovery exists only inside `review apply-begin`.

## Cases

187 cases (`a2d-*`), written by `rust/parity/tools/a2d/gen_cases.py` (with slices A2a's, A2b-i's,
A2b-ii's and A2b2's helpers) from fourteen lifecycle states of slices P9c and P9d (`BASES`), all recorded
with `env -u TMPDIR`; `parity.py both` over them and the two argv cases of earlier slices below: 201
PASS, 11 DIVERGED (the eleven cases above), from an empty HOME. A setup run in a case's wrapper (`run_py`)
names the exit and the state it must leave and stops with `SETUP-FAILED` (exit 97) otherwise; no recorded
case holds it, and the harness hands the verified oracle to either side whose argv names the reference
steps, so the Rust side's setup builds the fixture the Python side's does.

| step | cases | what |
| --- | --- | --- |
| argv | 16 | the new options' and stages' parser refusals; the user-only options of `gate approve`; the apply pin's command refused; `--attribution` unknown at the plan stage |
| item resolution | 5 | an unknown id on four steps, no active item |
| `bundle verify` | 8 | verified (2.2 local, `"1"`, 2.2 terminal); no manifest, a removed bundle file, a later state-only commit (`WorktreeOrHeadMismatchError`), a later content commit, REJECTED |
| `review context` | 16 | authoritative (human, automatic, second round, no counter), advisory (`"1"`, 2.1, 2.2 terminal, an unknown version), the advisory phase guard at five phases (a 2.1 item at the local phase included), a moved HEAD, REJECTED, no manifest |
| `review write-advisory` | 17 | written (`"1"`, 2.1 REVISE, 2.2 terminal), the authoritative phase refused, the three self-check refusals and a base-commit mismatch, REJECTED, an unverified bundle (the existing feedback and the state untouched), the ownership guard (scoped, legacy terminal owner admitted, legacy live owner), a moved HEAD, no verdict file, and the phase and the bundle refused before an absent verdict file |
| `review record-local` | 21 | APPROVE (human, Optional finding, automatic with and without the model line, second round), REVISE (committed, attribution, Important only, the commit refused, a dirty index, not committable), BLOCK, malformed, wrong phase, wrong version, REJECTED, an unverified bundle, a moved HEAD, a foreign owner, and the phase and the bundle refused before an absent verdict file |
| `review ingest-manual` | 32 | APPROVE, REVISE (committed, attribution, the commit refused, a dirty index, not committable), BLOCK, `--verdict-file`, `--run-ref` refused, `--two-stage-only` omitted on 2.2, `"1"` and 2.1 items and explicit `false` on 2.2 and `"1"` items, an automatic gate (distinct, same family), no feedback, the wrong role, a stale content id, the wrong phase, a `"1"` item, two missing header fields, a malformed REVISE, a foreign work item and a foreign feedback owner, no local APPROVE, a duplicate manual stage, an unverified, stale and REJECTED bundle |
| `review apply-begin` | 30 | 2.2 with the REVISE pending (and again), a manual REVISE pending, `"1"` and 2.1 REVISE, `"1"` BLOCK (entry and pin commits, and again), terminal, unknown version, the illegal entry phase, the row-26 refusals and their re-entry (feedback missing, a bundle mismatch, a missing binding field, a missing bundle file, an absent `base_commit` (a raised built-in), a content and a manifest mismatch on the content-bound path, REJECTED), a dirty index, the entry commit refused, approve-review's residue pin, and the row-27 cases (the pin's commit refused; a pending pin staged and unstaged, committed and refused again; one that is not this call's, or beside another staged path) |
| `review pin-block` | 7 | approve-review (pinned, again, not BLOCK, no feedback, no manifest, unknown version, a 2.2 item) |
| `gate approve --stage implementation` | 35 | EXTERNAL_APPROVE (`"1"`, 2.2 human and automatic, attribution, scoped staging), USER_OVERRIDE (REVISE `"1"` and 2.1, another bundle), the BLOCK pin then `review_block_pinned` (`"1"` and 2.2), each gate cause the fixtures reach, REJECTED, an unknown version, four literal failures, exit 4 (the first validator, and the second after the first passes), rows 8 and 9 (the commit refused, the staging refused, the recovered approval committed and refused again, with another path staged), a hook probing the lock, a commit that lands before git fails, two pending approvals that are not this call's |

Two cases of earlier slices pinned the absence of what this slice adds, and were recorded again with
this slice (their ids and argv unchanged, their descriptions updated):
`a2bii-argv-context-stage-implementation` and `a2b2-argv-approve-stage-implementation` (the
implementation stage was "not admitted yet (slice A2d)"). Each now parses and stops at the repository
root, as its fixture-less call does on both sides. `a2bii-argv-record-attribution` keeps its original
recording: its argv selects the plan stage, which finds `--attribution` unknown.

States no case reaches, at function level:
- `BlockCannotApproveError` through `gate approve`: a `BLOCK` feedback records the pin first, so the
  gate wrapper answers `review_block_pinned`; a pin already present answers the same; any other
  status that `approval_gate_reachable` refuses answers `review_blocked`. `resolve_approval_basis`
  therefore never sees `pinned_block` true or a `BLOCK` status here (its own function cases cover it).
- `InvalidApprovalRecordError` from `build_approval_record`: the stage is fixed and the manifest is
  the projection's inner list.
- `bundle_unverified` at `gate approve`: the generation check over `MANIFEST.md` fails first when the
  manifest is absent, and any other removed file still computes a bundle id.
- The second `assert_bundle_not_rejected` of `review write-advisory` and `review record-local`: a marker
  present from the start is refused by the first check (`a2d-adv-rejected`, `a2d-rec-rejected`); a
  marker created between the two needs an interleaving no step offers a seam for.
