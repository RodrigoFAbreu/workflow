# Slice P5c: the two-stage plan-review rows 10 to 16

Reference: Workflow 2.29.22, `scripts/workflow_protocol.py` lines 958-1084 (the `_Context`
accessors), 1322-1384 (rows 10 to 16, `_PUBLICATION_BLOCKING_STATUSES`) and 1736-1783 (`_unmet`,
`_unmet_text`, `_review_gate_unmet_remedy`, `_review_gate_row`, rows 14a and 14b). One hand-written
module, `src/protocol_rows_p5c.rs`, on the engine of slice P5a, through the extension points that
slice names: its `ROWS` table appended to `protocol_rows::ROW_TABLES`, its ten rows removed from
`PENDING_ROWS`, and its accessors in an `impl Context` block of its own. Nothing in
`protocol_next.rs` or `protocol_rows_p5a.rs` changes.

| Python | Rust | notes |
|---|---|---|
| `_row_10` | `row_10` | `publication["status"]` in the tuple `("CONTENT_DRIFTED", "BUNDLE_UNVERIFIED", "LEGACY_UNVERIFIED")` (equality); the code is the status lowered, the text `detail` or, when that is falsy, the status, the remedy the status's own; withdraw alternative |
| `_row_11` | `row_11` | `content_current(P())`, then (only then) a second `fb()` read for `Status: BLOCK` (equality: `block` is not); withdraw alternative |
| `_row_11a` | `row_11a` | at `AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW` only when `unrecorded_manual_verdict("plan")`; then `generation_refuses("plan")`: a `WorktreeOrHeadMismatchError` (the row's declared guard) matches with its text, the remedy naming `base_commit` and the id |
| `_row_12`, `_row_14` | `row_12`, `row_14` | unconditional; row 14's `satisfied_by` is `plan_review_verdict` |
| `_row_13` | `row_13` | `unrecorded_manual_verdict("plan")` |
| `_row_14a`, `_row_14b`, `_review_gate_row(ctx, "plan_approval", ...)` | `row_14a`, `row_14b`, `plan_gate_row` | no match unless `gate_mode` is `automatic`, the wrapper `reachable` (truthy) and the evaluation's `satisfiable` the row's (`==`); the decision carries `policy_object`; 14b's text joins `_unmet`'s `id: detail` with `; `, its remedy is `_review_gate_unmet_remedy`'s plan branch (the withdrawal only when an unmet id is one of `_RECORDED_AT_INGEST_REQUIREMENTS`) |
| `_row_15`, `_row_16` | `row_15`, `row_16` | `plan_gate()["reachable"]` (truthy); row 16 is `_gate_blocked` with the remedy `resolve <cause>, or withdraw with /milestone-plan <id>` and the withdraw alternative |
| `_Context.P` | `Context::fresh_content_id` | `publication().value.get("fresh_review_content_id")` |
| `_Context.fb` | `Context::fb` | one `parse_review_feedback_header` call: `resolve_feedback_dir` (a Workflow refusal is memoized and classified, so undeclared: `condition_refused`), `read_text()` of `REVIEW_FEEDBACK.md` (strict UTF-8, universal newlines; only `FileNotFoundError` is "no file", any other `OSError` and `UnicodeDecodeError` propagate), the parser's seven fields; memoized as `{path, text, fields, present}`, `present` false for no file or a `Work item:` naming another item |
| `_Context.content_current` | `Context::content_current` | `fb["present"]`, the id not `None`, and fb's `review_content_id` `==` it |
| `_Context.unrecorded_manual_verdict("plan")` | `Context::unrecorded_manual_plan_verdict` | Python's order: `P()`, then `normalize_plan_review_stages(plan_review_stages or {})` outside any call (its `AmbiguousPlanReviewStageKeyError`, or the `AttributeError` of a truthy non-dict, propagates), then `content_current`, a second `fb()` read, the role normalized (`_normalize_plan_review_stage_key`), `APPROVE`/`REVISE` (equality), and no manual stage recorded for the current content |
| `_Context.generation_refuses("plan")`, `plan_bundle_dir` | `Context::plan_generation_refuses` | `resolve_bundle_dir(stage="plan")` before the call (outside it), then `assert_local_generation_matches(repo_root, repo_root / dir / MANIFEST.md)` memoized under the key `"plan"` |
| `_Context.plan_gate`, `effective`, `gate_mode`, `gate_evaluation`, `policy_object` | same names | `plan_approval_gate_status`, `effective_policy`, `evaluate_gate` (memoized under the gate id) through their declared calls; `gate_mode` outside any call; the policy object `{source, digest, gate, mode}` plus `gate_lowering` (`sha256`, `adopted_at`, `list(lowered)`) when the effective policy's is truthy |

Reused, not re-ported: `plan_review_publication_status` (through P5a's `Context::publication`),
`feedback::parse_review_feedback_header`, `fingerprint_io::{resolve_feedback_dir,
resolve_bundle_dir}`, `fingerprint_git::assert_local_generation_matches`,
`validate_leaf::{normalize_plan_review_stages, normalize_plan_review_stage_key}`,
`git_transitions_5f_policy::{plan_approval_gate_status, NativeReviewGateStatus, with_gp}`,
`gate_policy_history::effective_policy`, `gate_policy_evidence::gate_mode` and
`gate_policy_evidence_git::evaluate_gate`, and P5a's `gate_blocked`, `withdraw_alt` and `Match`.

**Seams.** None new: `ctx.env.git` and `ctx.env.temp` build every seam the rows reach
(`NativeReviewGateStatus { git, temp }` for `evaluate_gate`'s two wrappers; `with_gp` gives each
`effective_policy` and `evaluate_gate` call a fresh `GpCache`, which answers what Python's
process-wide, content-addressed caches answer).

**Shared with later slices.** `fb`, `fresh_content_id` and `content_current` are what slices P5b-2
(rows 7a-9) and P5d read; `effective`, `gate_mode`, `gate_evaluation` and `policy_object` are what
P5e (rows 28a/28b) and P5f read. `plan_gate_row` and `unrecorded_manual_plan_verdict` are the plan
halves of `_review_gate_row` and `unrecorded_manual_verdict`: P5e adds the technical gate
(`technical_gate`) and the implementation stage (`I()`, the implementation ledger). With no item
(`work_item_id` `None`, which no row of this slice is evaluated with) `fb` and
`plan_generation_refuses` do what Python does: `resolve_feedback_dir` and `resolve_bundle_dir` are
handed the `None`, and `validate_work_item_id` refuses it (`InvalidWorkItemIdError`, `str` `None`):
`condition_refused` inside `fb`'s call, the exception itself from the bundle directory, which is
resolved outside any call (`tests/protocol_next.rs`,
`the_p5c_accessors_refuse_a_missing_item_id_as_python_does`).

What reaches IO or git: everything `plan_review_publication_status` reaches (P5a), the state file
(`resolve_feedback_dir`'s layout read), `REVIEW_FEEDBACK.md`, the plan bundle's `MANIFEST.md` and
`git rev-parse --show-toplevel`/`HEAD` (the generation check), and through the plan gate and the
policy the bundle and its archive, the plan-stage files, the policy file and the policy history in
git. Nothing writes.

## The boundary after slice P5c

The three ready plan phases at `"2.1"`/`"2.2"` (`AWAITING_LOCAL_PLAN_REVIEW`,
`AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW`, `AWAITING_PLAN_APPROVAL`) are now answered completely: their
chains end at the unconditional rows 12, 14 and 16. `REVISING_PLAN` still stops at row 7a (P5b-2)
when rows 5 and 6 pass, and `AWAITING_EXTERNAL_PLAN_REVIEW` at `"1"` at row 16a (P5d).
`boundary_table.py` regenerated `tests/protocol_next_boundary.rs`: the six clean ready-phase pairs
moved from `NotImplementedError: workflow_protocol._row_10 is not ported (step 6, slice P5c)` to
`row:10:blocked:legacy_unverified` (the table's item has no binding record and no bundle); with a
`REJECTED` marker they were and stay row 6. Every row past 16 stays pending and raises the registry's
error.

## Parity

No new shim op or wrapper: the cases run P5a's `protocol.decide`, `protocol.evaluate_catalogue` and
`protocol.op_next_action` (`p5a_decide`, `p5a_evaluate_catalogue`, `p5a_op_next_action`), and CLI
cases `protocol-p5c-e2e-*` run `next-action` through the script and the binary.

The fixtures are real repositories (`tools/protocol_p5c/fixture.py`): `plan_item_at`'s item (the
all-human policy file) and `at_approval`'s (the default policy, the manual stage ingested by the
real `ingest_manual_review_verdict`, so the ledger carries the audit keys) at each ready phase and
each two-stage version. The generator commits `seed_bundle_item`'s plan-stage files and the state as
a `repo` spec, builds it with the harness's own `build_repo` (fixed dates, so the SHAs are the ones
each run sees), then makes a minimal plan bundle (`REVIEW_REQUEST.md`, `TEST_RESULTS.md`,
`MANIFEST.md` and the archive) whose `review_content_id` and `bundle_id` the frozen Python computes,
binds it with `publish_plan_revision`, `verify_plan_review_bundle` and `bind_plan_review_bundle`, and
records the stages with the real writers. The manifest has no `worktree_root:` line, so the
generation check compares `generation_head` alone (the legacy shape `assert_local_generation_matches`
accepts); one case writes a root the run's is not (`row-11a-other-worktree-root`, `tmp-paths` at
`stdout:$.reason.text`). A commit a fixture needs before the bundle (the policy adoption of the
`gate-lowering` cases) is made with the harness's dates for its index. The state is the case's
argument and the state file an unstaged change, the bundle and the feedback untracked files. Each
case's row is checked against the frozen Python when it is generated (a CLI case's too, through
`op_next_action`), and where the row alone does not show what the case is for, a property of the
decision: the unmet requirements its text names, or the `gate_lowering` its `policy` carries.

Cases `protocol-p5c-<family>-<label>`: `decide` (every pair, each row's match and pass at each pair
it covers, each condition function's branches, malformed and type-confused fields, the calls that
refuse or raise), `evaluate` (the `(row, function)` calls reached: the second `fb()` read of rows 11,
11a and 13 and the second `effective()` read of the policy object are entries of their own),
`op-next-action` and `e2e`; the `decide` and `e2e` cases named `policy-*-divergence` pin the
registered divergences of the policy reads (Divergences, below). No case is `rust-missing`: every
chain these phases start ends at a row of this slice.

The domain: P5a's (any decoded state with Python's value semantics, the work item id a `str`). The
condition values are the native functions' own: the rows read `publication`'s `status`, `detail` and
`remedy` as the `str`s `plan_review_publication_status` returns, the gate's `reachable` and `cause`,
the evaluation's `satisfiable` and `requirements` and the policy's `source`, `digest` and
`gate_lowering` as their writers build them; Python's test-only patching of a condition function
through `_fn` has no Rust counterpart (P5a). Outside the domain: a file the gate policy is read
from that holds a float, a lone surrogate or deep nesting (Divergences, below).

## Divergences

No new divergence class; three registered ones at a site `next-action` reaches here for the first
time. The state argument's own (`DIV-FLOAT`, `DIV-LONE-SURROGATE`, `DIV-NESTING`, slices P2/P5a)
apply unchanged.

At `AWAITING_PLAN_APPROVAL` row 14a's `gate_mode` is the first call of `next-action` that reads the
gate policy. `effective_policy` reads the working-tree `docs/ai-workflow/GATE_POLICY.json`, the
committed versions of it, and the committed state blobs the provenance check reads, all through slice
GP-2's readers (`_parse_policy_bytes`, `_parse_gp`). Rows 14b, 15 and 16 are evaluated only after
that call, so what follows holds for every decision of that phase past row 10. At the local and
manual review phases nothing reads the policy, and both sides agree whatever those files hold.

Python decodes each file with `json.loads`. A working-tree file that is not a valid policy does not
stop it: `effective_policy` answers from the base policy and the floor with `source: "invalid"`, an
invalid committed version is left out, and a decoded object or list that fails the schema is hashed
(`policy_digest`, its canonical JSON). The Rust reader refuses a float, a lone surrogate escape and
more than 1,000 levels, and the Rust canonical writer more than 127 levels. Each refusal is a
`ValueError`: not a Workflow exception, so `Context::call` does not memoize or classify it and it
leaves the evaluation, an exception frame at `decide` and `internal_error` (exit 1) at the CLI.
Fourteen pinned cases, each with `expected-rust/` (`protocol-p5c-decide-policy-*-divergence`, nine,
and `protocol-p5c-e2e-policy-*-divergence`, five):

- `DIV-FLOAT` (seven cases). A float anywhere in a working-tree file that is valid JSON (a syntax
  error is Python's own on both sides): `{"schema_version": 1.0}`
  (`-policy-float-divergence` at `decide` and at the CLI; Python's schema asks for the `int` 1, so
  the file is invalid and the default policy answers row 14a, `plan.satisfy`, with
  `policy.source: "invalid"`), an unknown key holding `NaN` (`-policy-nan-divergence`), and, on the
  all-human fixture, a file `{"schema_version": 1, "human_approval": true, "x": 1e3}`, where the
  committed all-human version keeps the gate human and Python answers row 15, `plan.approve`
  (`-policy-float-all-human-divergence` at `decide` and at the CLI). A float in a committed version
  of the file that the working tree no longer holds (`-policy-committed-version-float-divergence`:
  Python leaves the version out, `source: "default"`, row 14a) and in a committed state blob after
  an adoption (`-policy-history-state-float-divergence`: Python answers row 14a with the adopted
  policy and its `gate_lowering`). In each the Rust side is the reader's float refusal.
- `DIV-NESTING` (four cases), on a working-tree file that is an object with one unknown key holding
  nested lists. The writer's limit (D-008): with 126 lists (127 levels) both hash the file and
  answer row 14a (`protocol-p5c-decide-policy-nesting-127-levels`, the boundary case that passes);
  with 127 lists (128 levels) Python answers row 14a and Rust raises `ValueError: the state nests
  deeper than 127 levels, refused` (`-policy-nesting-128-levels-divergence` at `decide` and at the
  CLI). The reader's limit (D-011): with 1,000 lists (1,001 levels) Python still answers row 14a and
  the Rust reader refuses the document (`-policy-nesting-1001-levels-divergence` at `decide` and at
  the CLI).
- `DIV-LONE-SURROGATE` (three cases). `{"schema_version": 1, "x": "\ud800"}`: Python reads the
  file, and its `policy_digest` of the invalid object cannot encode the string, so
  `UnicodeEncodeError` leaves the evaluation; the Rust reader refuses the file first. Both sides are
  an exception frame, `internal_error` at the CLI, with a different class and text
  (`-policy-lone-surrogate-divergence` at `decide` and at the CLI; the CLI case runs Python under
  slice P8's internal-error runner, `py-runtime-exception`). A file that is the one string
  `"\ud800"` is hashed by Python from its bytes: Python answers row 14a where Rust raises the same
  refusal (`-policy-lone-surrogate-top-level-string-divergence`).

## Evidence of slice P5c

- **Cases.** The full pre-trim set is 182 (commit "record the full pre-trim parity case set of slice
  P5c (182 cases)"; the earlier commit of that name holds the 162 cases of before the cross-review):
  `decide` 159, `evaluate` 11, `op-next-action` 2, `e2e` 10. Generated by rule
  (`gen_cases.py`): the six pairs at each policy (rows 12, 14, 15 and 14a); row 10 at each of its six
  pairs (drift) and with each blocking status; row 11 at each of its four pairs and its passes (another
  content id, none, another or an upper-case work item, a work item that is a prefix or an extension
  of the id, `APPROVE`/`REVISE`, a lower-case or absent
  status, a short id, an empty file, CRLF, a flat layout); row 11a at its four pairs (HEAD moved, at
  the manual phase only with an unrecorded verdict) and with a recorded worktree root; row 13 at its
  pairs (`APPROVE`, `REVISE`) and each branch of the manual-verdict test (the role's spellings, the
  status, another content or item, the ledger recorded, `null`, under legacy keys, ambiguous, empty,
  a list, a string, zero); rows 14a and 14b (unaudited at both versions, the audit digest alone
  absent so that `review_evidence_audited` is the one unmet requirement, one family, both unmet, the
  verdict not naming the bundle, each policy toggle, a corrupt or list policy file, an unadopted
  loosening, an adopted lowering at row 14a and at row 14b (`require: []` adopted, then unaudited:
  the decision that is not satisfiable carries `gate_lowering`), an adoption of the default's own
  requirement, which lowers nothing, an adoption that stales the bundle, each unreachable cause); rows 15
  and 16 (each unreachable cause at both versions, the ledger's shapes); a wrapper-only regeneration
  at each phase; the calls that refuse (`UnknownFeedbackLayoutError` of the state file's layout:
  `condition_refused` at row 11, 15 or 14a) or raise (`IsADirectoryError`, `NotADirectoryError` of a
  feedback directory that is a regular file, `UnicodeDecodeError`,
  `PermissionError` of the feedback file; `AmbiguousPlanReviewStageKeyError` and `AttributeError` of
  the ledger); and the fourteen divergence pins with their boundary case (Divergences, above).
  `trim.py` keeps 154 (`decide` 131, `evaluate` 11, `op-next-action` 2, `e2e` 10): 140 PASS, 14
  DIVERGED (the pins), none rust-missing. Its value tokens are whole words of a case's label, so a
  boundary case must name its value: `lowercase`, `uppercase` and `flat` are tokens, and the ledger
  case of the local phase is `row-11a-local-ledger-list-not-read` and the policy file that sets only
  the technical and acceptance gates `row-14-gate-other-gates-human-plan-absent`.
- **Arcs.** `arcs.py` (`sys.monitoring` over the ten rows, `_review_gate_row`, `_unmet`,
  `_unmet_text`, `_review_gate_unmet_remedy`, `_gate_blocked` and the eleven accessors): 224 arcs in
  the full set, the same 224 in the kept set. Every line of them is reached but the implementation-stage
  branches of `unrecorded_manual_verdict` and `_review_gate_unmet_remedy`, which are slice P5e's.
- **Mutants.** 65 Rust mutants (`mutants.py`): each row's condition, code, text, remedy, alternatives
  and `satisfied_by`; `fb` (an absent file raising, another read error or a decode error taken for
  no file, another item's verdict taken as present, an unnamed one as absent); `content_current`;
  the manual-verdict test (the role not normalized, `REVISE` dropped, the ledger ignored, any
  content, a recorded `null`, the ledger read unnormalized or after the currency test, `P()` read
  from the memo); the generation check in strict mode; row 11a's manual-phase test (skipped, or at
  the local phase), its guard and remedy; the plan gate row's mode, reachability, `satisfiable`,
  policy object (dropped, the lowering dropped, the gate's name, `effective()` from the memo), the
  unmet filter, separator and remedy; rows 14a and 14b swapped; rows 15 and 16; and seven value-level
  ones (`val-*`: the `BLOCK` status, the role and the manual status case-folded, the content id by
  prefix, the work item case-folded, by prefix and by extension). Eight of the 65 came from the
  cross-review, each killed by one or two cases: the work item by prefix (`row-11-pass-item-prefix`)
  and by extension (`row-11-pass-item-extends`), `ENOTDIR` taken for no file
  (`raise-feedback-dir-is-a-file`), the flat layout's file read for a scoped item
  (`row-11-pass-flat-layout-file`), the manual stage looked up in the ledger as stored
  (`row-13-recorded-lowercase-key`), the ledger read at the local phase
  (`row-11a-local-ledger-list-not-read`), `review_evidence_audited` not counted as recorded at
  ingest (`row-14-gate-audit-digest-absent`, `row-14b-gate-lowering-unaudited`) and the lowering
  dropped from a decision that is not satisfiable (`row-14b-gate-lowering-unaudited`). Two came from
  the second cross-review: the gate `Context::gate_mode` asks about replaced by `acceptance` or by
  `technical_approval` (`gate-mode-acceptance`, `gate-mode-technical`), killed in the kept set by
  `row-14-gate-other-gates-human-plan-absent` (and the technical one also by the `"2.1"` pairs, where
  that gate is always human). The full set kills 61 and the kept set the same 61 (a run of each). The four survivors are equivalent:
  `content-current-null-id` (rows 11, 11a
  and 13 run only after rows 5 and 10 passed, so the publication status is `BOUND`, publication rows
  2 and 3, whose `fresh_review_content_id` is the computed id, never `None`),
  `val-block-casefold` and `val-manual-status-casefold` (the parser's `Status:` is
  `APPROVE|REVISE|BLOCK` exactly, or `None`) and `val-content-id-prefix` (the parser's
  `review_content_id` and the fresh id are both 64 lower-case hex digits, so a prefix is the whole).
  **For slice P5e:** three mutant kinds of these accessors no P5c case can see, since P5c reads each
  memo under one key only and asks `gate_mode` at the two-stage versions alone. P5e, whose rows call
  the generation check and `evaluate_gate` under a second key (`"implementation"`,
  `"technical_approval"`), must kill the memo-key mutants of `plan_generation_refuses` and
  `gate_evaluation` (the key dropped or made constant), and the `gate_mode` mutant that passes another
  governing version than `self.gv` (the technical gate is always human at `"1"` and `"2.1"`). Slice
  P5e ran them: the governing-version mutant of its gate row is killed, and the memo-key mutants are
  argued equivalent (no evaluation calls either function under two keys) in its evidence, "The
  mutants slice P5c leaves to P5e".
- **Boundary.** No boundary mutant: every chain these rows start ends at row 12, 14 or 16, so no case
  stops past them. `tests/protocol_next_boundary.rs` holds the six pairs that moved, and
  `every_pending_row_names_its_slice` the rows that stay pending.
- **Differential fuzz.** `fuzz.py`, 20,000 `decide` inputs, seed 38702, Python in process
  against the shim, every input one of the twelve fixtures with random changes aimed at rows 10 to 16
  (the feedback file's status, role, work item, content id, bundle and model, an unreadable or
  undecodable file, a drifted plan, HEAD moved, a tampered bundle, the ledger's shapes, the binding
  dropped, the phase or `gv` switched, a policy file, the state file's layout). The oracle is P5a's
  exact one: the Python side runs with every `PENDING_ROWS` row patched to raise the registry's
  `NotImplementedError`, every Rust frame must equal that frame byte for byte, and a Rust JSON answer
  must equal the unpatched Python's too. Outcomes: row 10 2,641, 11 2,062, 11a 786, 12 3,580, 13 764,
  14 3,264, 14a 575, 14b 337, 15 950, 16 3,279, earlier rows (4, 5, 6a, 7) 1,131, exception frames
  621, past the boundary (a phase switched to `REVISING_PLAN`, row 7a) 10: 0 mismatches. The run
  before the cross-review (seed 20261210, 20,000 inputs) had 0 mismatches too. The policy files the
  fuzz writes hold no float, lone surrogate or deep nesting: those inputs are the pinned
  divergences.
- **Python test classes.** Mirrored by the cases: `TestTwoStagePlanRows`' rows 10 to 16
  (`test_local_review_is_row_12`, `test_content_drift_at_a_ready_phase_is_row_10`,
  `test_a_current_block_is_review_resolve_block_at_both_review_phases`,
  `test_manual_phase_without_and_with_an_unrecorded_verdict`,
  `test_a_wrapper_only_regeneration_keeps_rows_11_to_14`, `test_head_moved_past_generation_head_is_row_11a`,
  `test_a_different_worktree_root_is_row_11a` (a recorded root, not a second worktree),
  `test_the_plan_approval_gate`, `test_the_plan_gate_unreachable_causes_are_row_16`);
  `TestPlanAndTechnicalGateRows`' plan halves (satisfiable at both versions, each toggle, an unmet
  requirement with its remedies, one family and an unadopted loosening, an unreachable wrapper, a
  lowering adoption); `TestUnawareConsumer`'s row 14a decision (`pair-approval-*-default-policy`: the
  `validation` disposition and the `plan.satisfy` action the 1.0 consumer blocks on); the
  `next-action` halves of `TestTriggerAndRemedyRuns` (an adoption at 14b stales the bundle, the human
  toggle reaches row 15) and `TestUpdateSimulationInFlightDefault` (both unmet requirements named,
  the toggle, the adoption that is no route); `TestDeclaredCalls` for rows 10 to 16 (the `evaluate`
  cases' `reached` lists; `Context::call` refuses an undeclared call). Left for later slices:
  `TestPlanAndTechnicalGateRows`' technical halves (rows 28a, 28b: P5e) and its `"1"` plan gate (row 19:
  P5d); `TestUnawareConsumer`'s rows 38d, 38e and 38h (P5f); the rows 5 and 6 parts and the
  `REVISING_PLAN` parts of `TestTwoStagePlanRows` (P5a, P5b-2); the write halves of
  `TestTriggerAndRemedyRuns` and `TestUpdateSimulationInFlightDefault` (the withdrawal through
  `/milestone-plan`, the lifecycle corpus of P9); `TestPlanGateRace` (it patches
  `plan_review_publication_status` between two reads through `_fn`, which has no Rust counterpart);
  the release-comparison classes (`TestAllHumanEquivalence`, `TestEquivalenceAgainstV280`,
  `TestUpdateSimulation27To28`), which run older releases.

## Rerunning the evidence of slice P5c

The tools are in `rust/parity/tools/protocol_p5c/` and read the frozen `scripts/` (the parity oracle). Run
each under the D-013 memory cap with `TMPDIR` and every output outside the repository; record with
`TMPDIR` unset.

- `gen_cases.py WT OUTDIR` writes the full set (182 cases; it exits naming any case whose row, or
  whose checked property, the frozen Python no longer gives), then `parity.py record OUTDIR` and,
  for each `*-divergence` case, `parity.py record-rust` (the case must be listed under its
  `defects.toml` entry first); `trim.py CASESDIR ARCS.json MUT.json
  OUT.json` writes the ids to keep. The fixtures' own `.gitignore` is snapshotted under each case's
  `expected/files/` and ignores the recorded `.ai-review/` files there: add new cases with
  `git add -f` (`test_tracked.py` fails on an untracked one).
- `arcs.py CASESDIR OUT.json` traces the function cases (224 arcs).
- `run_mutants.py CASESDIR WORKDIR OUT.json [mutant ...]` copies `rust/`, `scripts/` and the
  `protocol-p5c-*` cases to WORKDIR (outside the checkout), applies each mutant of `mutants.py`,
  rebuilds the shim and the CLI and runs `parity.py check`: 61 of 65 killed.
- `fuzz.py N SEED` (N at most 20,000; seed 38702) needs the debug shim; wrap it in `timeout`.
- `rust/parity/tools/protocol_p5a/boundary_table.py [--check]` regenerates the boundary table.
