# Slice P5e: the implementing and 2.2 implementation-review rows 22 to 30

Reference: Workflow 2.29.22, `scripts/workflow_protocol.py` lines 958-1084 (the `_Context`
accessors), 1447-1551 (`_IMPLEMENTING_ENTRY_REMEDIES`, rows 22 to 30, `_registry_completion`) and
1736-1783 (`_unmet`, `_unmet_text`, `_review_gate_unmet_remedy`, `_review_gate_row`, rows 28a and 28b).
Row 30a, which covers `AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW` at `"1"`/`"2.1"`, is slice P5d's. One
hand-written module, `src/protocol_rows_p5e.rs`, on the engine of slice P5a, through the extension
points that slice names: its `ROWS` table appended to `protocol_rows::ROW_TABLES` and its thirteen
rows removed from `PENDING_ROWS`. Nothing in `protocol_next.rs` or `protocol_rows_p5a.rs` changes. The
`_Context` terms the rows read are free functions of the module (not `impl Context` methods), so they
cannot collide with another slice's accessors of the same name; each goes through `Context::call`.

| Python | Rust | notes |
|---|---|---|
| `_row_22` | `row_22` | `implementing_entry_status(repo_root, work_item, base_commit)` (`ctx.base_commit` subscripted inside the call: a missing key is the `KeyError` of the thunk, which propagates); `reachable` truthy is no match, else the code is the `cause` itself, the text names it, the remedy is `_IMPLEMENTING_ENTRY_REMEDIES[cause]` with `{id}` replaced (a cause outside the table would be the dict's `KeyError`; the native function returns none) |
| `_registry_completion`, `_row_23` | `registry_completion`, `row_23` | only at `IMPLEMENTING` (the row covers no other phase, so the check never fails); `(True, None)` for a registry-less item (`registry()` is `None`), else `registry_completion_status(work_item, registry())`, memoized as the list `[terminal, outstanding]` (the snapshot reads index 0); not terminal: `select_next_checkpoint(work_item, registry())` (memoized as the id; the snapshot's `next_checkpoint_id`), the text `checkpoint <str(id)> is next` and the argument `checkpoint_id` (any JSON value) |
| `_row_24`, `_row_26`, `_row_28` | `row_24`, `row_26`, `row_28` | unconditional; row 28's `satisfied_by` is `implementation_review_verdict` |
| `_row_25` | `row_25` | `content_current(I())` (**I** first, then fb), then a second `fb()` read for `Status: BLOCK` (equality) |
| `_row_25a` | `row_25a` | at `AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW` only when `unrecorded_manual_verdict("implementation")`; then `generation_refuses("implementation")`: a `WorktreeOrHeadMismatchError` (the declared guard) matches with its text and the `implementation.recover_provenance` alternative |
| `_row_25b` | `row_25b` | `verify_implementation_review_bundle(repo_root, id, state=state)`; its `ImplementationReviewBundleUnverifiedError` (the declared guard) matches with its text and the remedy `regenerate the implementation bundle (<regenerate_implementation_command()>)` |
| `_row_27` | `row_27` | `unrecorded_manual_verdict("implementation")` |
| `_row_28a`, `_row_28b`, `_review_gate_row(ctx, "technical_approval", ...)` | `row_28a`, `row_28b`, `gate_row` | `gate_mode(effective(), "technical_approval", gv)` must be `automatic`, `technical_gate()["reachable"]` truthy and the evaluation's `satisfiable` `==` the row's; the decision carries `policy_object`; 28b's text joins `_unmet`'s `id: detail` with `; `, its remedy is `_review_gate_unmet_remedy`'s implementation branch (`/approve-review implementation`; the withdrawal `/apply-implementation-review` only when an unmet id is one of `_RECORDED_AT_INGEST_REQUIREMENTS`) |
| `_row_29`, `_row_30` | `row_29`, `row_30` | `technical_gate()["reachable"]` (truthy); row 30 is `_gate_blocked` with the cause's remedy: `bundle_unverified` the regeneration command, `bundle_generation_mismatch` and `implementation_provenance_stale` the recovery (alternative `implementation.recover_provenance`), `review_blocked` and `review_block_pinned` the late-fix re-entry (alternative `implementation.apply_review`), any other `resolve <cause>` (the tuples are compared with `==`; `_RECOVERABLE_CAUSES` is not read) |
| `_Context.I` | `current_i` | `approval_review_content_id(repo_root, stage="implementation", base_commit=..., work_item_type=work_item["work_item_type"], work_item_id=..., head="HEAD", artifacts_path=artifacts_path_for_work_item(id))`, every argument evaluated inside the call in Python's order |
| `_Context.fb`, `content_current` | `fb`, `content_current` | as slice P5c's (`parse_review_feedback_header` over `REVIEW_FEEDBACK.md`, only `FileNotFoundError` is "no file"; memoized `{path, text, fields, present}`) |
| `_Context.unrecorded_manual_verdict("implementation")` | `unrecorded_manual_verdict` | Python's order: `I()`, then `normalize_implementation_review_stages(implementation_review_stages or {})` outside any call (the `AttributeError` of a truthy non-dict propagates, fb or not), then `content_current`, a second `fb()` read, the role through `_normalize_implementation_review_stage_key` (the identity: a lower-case role is not the manual one), `APPROVE`/`REVISE` (equality), and no manual stage (`is not None`) recorded for the current content |
| `_Context.generation_refuses("implementation")`, `implementation_bundle_dir` | `generation_refuses` | `resolve_bundle_dir(repo_root, id)` (the compatibility rule: the flat `.ai-review/current/` when the item's own directory is absent) before the call, then `assert_local_generation_matches(repo_root, repo_root / dir / MANIFEST.md)` memoized under the key `"implementation"` |
| `_Context.technical_gate`, `effective`, `gate_mode`, `gate_evaluation`, `policy_object` | `technical_gate`, `effective`, `gate_row`, `gate_evaluation`, `policy_object` | `technical_approval_gate_status`, `effective_policy`, `evaluate_gate` (memoized under `"technical_approval"`) through their declared calls; `gate_mode` outside any call; the policy object `{source, digest, gate, mode}` plus `gate_lowering` (`sha256`, `adopted_at`, `list(lowered)`) when the effective policy's is truthy |

Reused, not re-ported: `git_transitions_5f::implementing_entry_status`,
`pure_state::completion::registry_completion_status`, `pure_state::checkpoint::select_next_checkpoint`,
`pure_state::approval::approval_review_content_id`, `pure_state::review_bundles::
{verify_implementation_review_bundle, ReviewIo, WorktreeContent}`,
`git_transitions_5f_policy::{technical_approval_gate_status, NativeReviewGateStatus, with_gp}`,
`gate_policy_history::effective_policy`, `gate_policy_evidence::gate_mode`,
`gate_policy_evidence_git::evaluate_gate`, `fingerprint::artifacts_path_for_work_item`,
`fingerprint_io::{resolve_bundle_dir, resolve_feedback_dir}`,
`fingerprint_git::assert_local_generation_matches`, `feedback::parse_review_feedback_header`,
`validate_leaf::{normalize_implementation_review_stages, normalize_implementation_review_stage_key}`,
P5a's `Context::{base_commit, registry, regenerate_implementation_command}`, `gate_blocked`, `alt` and
`Match`, and the constants `_IMPLEMENTING_ENTRY_REMEDIES` and `_RECORDED_AT_INGEST_REQUIREMENTS`. No
seam is new: `ctx.env.git` and `ctx.env.temp` build every one the rows reach. `_registry_completion`
reads the registry once where Python's thunk reads it twice; the file cannot change between the two
reads of one evaluation.

**Shared with slice P5c.** `fb`, `content_current`, `effective`, `gate_evaluation` and `policy_object`
are the terms slice P5c ports as `Context` methods (`Context::fb`, ...). Both memoize through
`Context::call` under the same `(function, key)`, so a value is shared whichever term made the call.
Both slices are on `main`; the five free functions stay until a later refactor replaces them with
P5c's methods, and each side is held to Python by its own cases. The technical halves here and the
plan halves of slice P5c read in the same order: `gate_row` and `plan_gate_row` are `_review_gate_row`
(`effective()` and `gate_mode` outside any call, the wrapper's `reachable`, `gate_evaluation`, then
`policy_object`; the unmet text before the remedy), and `unrecorded_manual_verdict` and
`Context::unrecorded_manual_plan_verdict` are its two branches (the current id, the ledger normalized
outside any call, `content_current`, a second `fb()` read, the role, the status, the ledger). One
difference no row of either slice reaches: with no item (`work_item_id` `None`) P5c's `fb` and
`plan_generation_refuses` hand the `None` to the directory resolvers, as Python does, and this
module's accessors an empty id; a row of either slice is evaluated only with an item
(`evaluate_catalogue` runs the no-item rows alone without one).

What reaches IO or git: the state file (`resolve_feedback_dir`'s layout read), `REVIEW_FEEDBACK.md`,
the registry file, the artifact declarations and the committed implementation-stage content
(`approval_review_content_id` at `HEAD`), the implementation bundle and its `MANIFEST.md`, `git
rev-parse --show-toplevel`/`HEAD`, the plan-approval history (`git log`, `merge-base --is-ancestor`)
and the plan-stage content at `HEAD`, the provenance interval, the dirty-path check, and the policy
file and its history. Nothing writes.

## The boundary after slice P5e

Every pair rows 22 to 30 cover is now answered completely: `IMPLEMENTING` and
`SELF_REVIEWING_IMPLEMENTATION` at `"2.1"`/`"2.2"` (rows 22, 23, 24), and the three `"2.2"`
implementation-review phases (rows 6, then 25, 25a, 25b and 26; 25, 25a, 25b, 27 and 28; 28a, 28b, 29
and 30). `AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW` at `"1"`/`"2.1"` still stops at row 30a (P5d).
`boundary_table.py` regenerated `tests/protocol_next_boundary.rs`: the four clean and four
`REJECTED` pairs of `IMPLEMENTING`/`SELF_REVIEWING_IMPLEMENTATION` moved from the registry's
`NotImplementedError` of row 22 to `row:22:blocked:plan_approval_not_current` (the table's item has no
plan approval); the clean `"2.2"` review phases moved from row 25's or 28a's error to
`row:25:blocked:condition_refused` (local and manual: **I** of the table's item, which has no artifact
declarations: `MissingWorkItemArtifactsDeclarationError`) and `row:30:blocked:bundle_unverified` (external); with a marker they were and stay
row 6.

## Parity

No new shim op or wrapper: the cases run P5a's `protocol.decide`, `protocol.evaluate_catalogue` and
`protocol.op_next_action` (`p5a_decide`, `p5a_evaluate_catalogue`, `p5a_op_next_action`), and CLI cases
`protocol-p5e-e2e-*` run `next-action` through the script and the binary.

The fixtures are real repositories (`tools/protocol_p5e/fixture.py`): `TestImplementingRows`' item
(`seed_bundle_item`'s plan-stage files with the registry checkpoints and their plan anchors, then
`approve_plan`'s approval commit) at `IMPLEMENTING` and `SELF_REVIEWING_IMPLEMENTATION` at each
two-stage version, and `implementation_item_at`, `implementation_at_manual` and
`implementation_at_external_2_2` (the all-human policy file) and `at_approval(repo, "implementation")`
(the default policy, the manual stage ingested by the real `ingest_manual_review_verdict`) at the three
`"2.2"` review phases. The generator commits the files and the state as a `repo` spec, builds it with
the harness's own `build_repo`, makes each later commit (the approval, `impl.txt`, the
bundle-generation record of `record_bundle_generation`, a mutation's commit) with the harness's dates
for its index, so the SHAs the state and the bundle record are the ones each run sees, then writes a
minimal bundle (`REVIEW_REQUEST.md`, `IMPLEMENTATION_SUMMARY.md`, `MANIFEST.md` with no
`worktree_root:` line, so the generation check compares `generation_head` alone) whose
`review_content_id` and `bundle_id` the frozen Python computes, and records the stages with the real
writers. One case writes a root the run's is not (`row-25a-other-worktree-root`, `tmp-paths` at
`stdout:$.reason.text`); two carry a symbolic link in an `input/` tree. The state is the case's
argument and the state file an unstaged change, the bundle and the feedback untracked files. Each
case's row is checked against the frozen Python when it is generated.

Cases `protocol-p5e-<family>-<label>`: `decide` (every pair, each row's match and pass at each pair it
covers, each condition function's branches, malformed and type-confused fields, the calls that refuse
or raise, the snapshot), `evaluate` (the `(row, function)` calls reached), `op-next-action` and
`e2e`, and the `*-divergence` pins (Divergences, below). No case is `rust-missing`: every chain these phases start ends at a row of this slice. Slice
P5a's `protocol-p5a-op-next-action-unported-row-p5e` (an `IMPLEMENTING` item at `"2.2"`) now runs its
Rust side (row 22, PASS; its generator line no longer marks it); the other four `rust-missing` P5a cases
wait for slices P5d and P5f.

The domain: P5a's (any decoded state with Python's value semantics, the work item id a `str`). The
condition values are the native functions' own: the rows read `implementing_entry_status`'s and the
technical gate's `reachable` and `cause`, the evaluation's `satisfiable` and `requirements` and the
policy's `source`, `digest` and `gate_lowering` as their writers build them, and **I** as the `str`
`approval_review_content_id` returns (so `content_current`'s `is not None` never fails here). Python's
test-only patching of a condition function through `_fn` has no Rust counterpart (P5a). No new
divergence class; the registered ones reach `next-action` at new sites (Divergences, below).

## Divergences

Rows 22 to 30 are the first of `next-action` to read the item's registry, the committed plan-stage
files, the artifact declarations and, at the technical gate, the gate policy. Python decodes each with
`json.loads`; the Rust readers refuse a float (`DIV-FLOAT`), a document nested deeper than 1,000
levels (`DIV-NESTING`, D-011) and a lone surrogate escape (`DIV-LONE-SURROGATE`), and the Rust
canonical writer more than 127 levels (D-008), as the registered entries record for the functions
(steps 2c-alpha and 3c-4a for the registry, the mapping and the declarations; slice GP-2 for the
policy). The state argument's own divergences (slices P2/P5a) apply unchanged. Which row reads each
file first, and what the Rust side answers:

| site | first read | Python | Rust |
|---|---|---|---|
| the working-tree registry (`IMPLEMENTING`) | row 23 (`Context::registry`) | row 23, `automatic`, `implementation.checkpoint` | row 23, `blocked`, `condition_refused` (`CorruptJsonError` naming the file and the reader's refusal): a decision at exit 0, and the snapshot's `registry_complete` `null` |
| the committed registry, mapping or artifact declarations (`IMPLEMENTING`, `SELF_REVIEWING_IMPLEMENTATION`) | row 22 (`implementing_entry_status` at `HEAD`) | row 23 (or 24) | `ValueError`: an exception frame at `decide`, `internal_error` (exit 1) at the CLI |
| the working-tree artifact declarations (the review phases) | row 25 (**I**); at the external phase the gate's dirty-path check (row 28a or 29) | row 26 (local), 28 (manual), 30 `protected_path_dirty` (external, default policy) | the same `ValueError` |
| the state file on disk (the argument clean) | row 25 (`resolve_feedback_dir`'s layout read) | row 26 | the same `ValueError` at `decide`; at the CLI the state read of slice P3 refuses first (`state_unreadable`, exit 3, slice P3's pins) |
| `GATE_POLICY.json` (external phase) | row 28a (`effective_policy`) | row 28a (`implementation.satisfy`, `policy.source` `invalid`) or 29 under an all-human committed policy | the same `ValueError` |

Only the working-tree registry is a decision on the Rust side: `state_reader::load_json` maps the
reader's refusal to `CorruptJsonError`, a Workflow exception, which `Context::call` memoizes and row 23
answers as `condition_refused`. Everywhere else the reader's `ValueError` is not a Workflow
exception and leaves the evaluation. The nesting thresholds are slice P5c's: in the policy file 127
levels (an object and 126 lists) are hashed by both and answer row 28a, 128 levels are Python's row
28a and the Rust writer's `ValueError: the state nests deeper than 127 levels, refused` (Python's
`policy_digest` hashes an invalid policy's canonical JSON), and 1,001 levels the Rust reader's refusal.
The registry is not written, so 128 levels are read by both (row 23) and only 1,001 diverge. A lone
surrogate inside the policy object fails on both sides with a different class (Python's digest
cannot encode it: `UnicodeEncodeError`, `internal_error` at the CLI), and a policy file that is the
one string `"\ud800"` is hashed by Python from its bytes (row 28a) where Rust raises the reader's
refusal. A registry that is the one string `"\ud800"` is `condition_refused` at row 23 on both
sides, with a different text (Python: not a JSON object; Rust: the reader's refusal). The registry and
the mapping are not read at the review phases, and both sides agree there whatever they hold.

Pinned by 28 cases with `expected-rust/`:

- `DIV-FLOAT` (16): `protocol-p5e-decide-registry-float-divergence` and
  `protocol-p5e-op-next-action-registry-float-divergence` (row 23); `-committed-registry-float-`,
  `-committed-mapping-float-` and `-committed-artifacts-float-divergence` at `decide` and at the CLI
  (row 22); `-local-artifacts-float-divergence` at `decide` and at the CLI and
  `-local-state-file-float-divergence` and `-external-artifacts-float-divergence` at `decide`;
  `-policy-float-divergence` (`{"schema_version": 1.0}`, default policy) and
  `-policy-float-all-human-divergence` (an unknown key holding `1e3` beside `human_approval: true`)
  at `decide` and at the CLI.
- `DIV-NESTING` (6): `-registry-nesting-1001-levels-divergence` at `decide` and through
  `op-next-action`; `-policy-nesting-128-levels-divergence` and
  `-policy-nesting-1001-levels-divergence` at `decide` and at the CLI. The boundary cases that pass:
  `protocol-p5e-decide-policy-nesting-127-levels` and
  `protocol-p5e-decide-registry-nesting-128-levels`.
- `DIV-LONE-SURROGATE` (6): `-registry-lone-surrogate-divergence` at `decide` and through
  `op-next-action`, `-registry-lone-surrogate-top-level-string-divergence`,
  `-policy-lone-surrogate-divergence` at `decide` and at the CLI (the CLI case runs Python under slice
  P8's internal-error runner, `py-runtime-exception`),
  `-policy-lone-surrogate-top-level-string-divergence`.

The working-tree registry's three pins are `op-next-action` cases rather than CLI cases: through the
CLI the Rust answer names the registry by its absolute path, which differs per run, and Python's
answer names no path, so no normalizer location matches on both sides; `op_next_action` is the
operation the CLI runs (the state read from the file), here with the root `.`.

## Evidence of slice P5e

- **Cases.** The full pre-trim set is 355 (commit "record the full pre-trim parity case set of slice
  P5e"; the earlier commit of that name holds the 319 cases of before the cross-review): `decide` 316,
  `evaluate` 18, `op-next-action` 6, `e2e` 15. Generated by rule (`gen_cases.py`): every pair at each
  policy (rows 23, 24, 26, 28, 29 and 28a); row 22's three causes at each of its four pairs (no or a
  `STALE` approval, a committed plan edit, HEAD detached at the base) and its passes (an excluded
  commit, an uncommitted edit) and refusals (a plan title without its revision marker, an unclassified
  commit), the approval record's near misses (the status's case, padding, newline, `null`, `int`,
  absent; the record `null`, empty, a list, a string, zero; the content id another, upper-case,
  absent, `null`; the item's `base_commit` and `work_item_id`); row 23's checkpoint at both versions
  (`C1`, `C2`, complete, registry-less, the self-review phase) and its branches (an in-progress
  current checkpoint, a current id that is an int or a list, the status's case, the checkpoints'
  shapes, a dependency cycle or a missing dependency (`NoCheckpointReadyError`: `condition_refused`),
  ids that are an int, multibyte, `null`, a list or absent, and the registry missing, corrupt, a list,
  `null`, not UTF-8, a directory, unreadable, its path an int or a list); row 25 at both phases and
  its passes (another, no, an upper-case or a short content id, another or an upper-case work item, a
  work item that is a prefix or an extension of the id, `APPROVE`/`REVISE`, a lower-case or absent
  status, an empty file, CRLF, multibyte, the flat feedback file, the content moved) and **I**'s
  inputs (`base_commit` and `work_item_type` absent, `null`, an int, another type, an unknown base;
  the declarations missing, corrupt, a list); row 25a (HEAD moved at the local phase, at the manual
  phase only with an unrecorded verdict, moved back, another worktree root, the manifest's
  `generation_head` absent or malformed); row 25b with each bundle fault at both phases (directory or
  manifest missing, a file added or edited, the manifest's stage, content id or bundle id, a manifest
  directory or symbolic link, a link in the bundle, an unreadable file, the implementation content
  reclassified) and the remedy's revision (`2`, `1`, `3`, `true`, `"2"`, `null`, a big int); the flat
  bundle layout; row 27 at both policies (`APPROVE`, `REVISE`) and each branch of the manual-verdict
  test (the role's spellings, the status, another content or item, the ledger recorded, `null`,
  `false`, under another content id (also upper-case, one character short, padded) or a lower-case
  key, empty, `null`, absent, zero, `false`, a list, a string, an int); rows 28a and 28b (unaudited,
  the audit digest alone absent so that `review_evidence_audited` is the one unmet requirement, one
  family, the verdict not naming the bundle, each policy toggle, a corrupt or list policy file, an
  unadopted loosening, an adopted lowering at row 28a and at row 28b (`require: []` adopted, then
  unaudited: the decision that is not satisfiable carries `gate_lowering`), an adoption of the
  default's own requirement, which lowers nothing, each unreachable cause); rows 29 and 30 (each of
  the eight causes, the post-fix remedy, the ledger's shapes, the item's `work_item_id` field another
  than the state's key: the remedy names the key); the calls that refuse (`UnknownFeedbackLayoutError`
  of the state file's layout at rows 25, 29 and 28a; `CorruptJsonError` and `NoCheckpointReadyError`
  at 23; `AmbiguousBaseError`, `InvalidWorkItemTypeError`, `MissingWorkItemArtifactsDeclarationError`
  at 25; `UnsupportedPathTypeError` at 25b; `PlanRevisionMismatchError` and `UnclassifiedPathError` at
  22) or raise (`KeyError`, `AttributeError`, `TypeError`, `CalledProcessError`, `JSONDecodeError`,
  `IsADirectoryError`, `NotADirectoryError` of a feedback directory that is a regular file,
  `PermissionError`, `UnicodeDecodeError`); the snapshot of the P5e checklist (outstanding, terminal,
  registry-less, not ready, refused, the identity current and stale); and the 28 divergence pins with
  their two boundary cases (Divergences, above). `trim.py` keeps 291 (`decide` 252, `evaluate` 18,
  `op-next-action` 6, `e2e` 15): every value-level, `input/` and register-entry case (its value tokens
  are whole words of the label, `flat`, `lowercase` and `uppercase` among them, so
  `row-25-pass-flat-layout-file` and `row-27-role-lowercase` are kept), every case of the pair,
  row-22, row-23, row-25, row-27, row-30 and snapshot grids, one case per (function, arc set, output
  template), then what an arc or a mutant needs; 263 PASS and 28 DIVERGED (the pins), `both` and
  `check --require-rust`, none rust-missing.
- **Arcs.** `arcs.py` (`sys.monitoring` over the thirteen rows, `_registry_completion`, the shared
  gate and remedy functions and the fourteen `_Context` terms they read, nested code included): 402
  arcs in the full set, the same 402 in the kept set. Every line and branch direction of that code
  is reached but the plan-stage branches of the shared terms (slice P5c's), row 23's phase check (the
  row covers `IMPLEMENTING` only) and `content_current`'s `None` test (**I** is a `str`).
- **P5e checklist.** `snapshot-outstanding` (and every row 23 match) reads `registry_complete: false`
  and `next_checkpoint_id: "C1"`; `snapshot-terminal` and `snapshot-registry-less` read `true` and
  `null`; `snapshot-not-ready` reads `false` and `null` (the value was memoized, the selection
  raised). The mutants `checklist-registry-index-1` (index 1 of the memo) and
  `checklist-next-checkpoint-null` are killed by 35 and 20 cases of the full set.
- **Mutants.** 108 Rust mutants (`mutants.py`). Structural: each row's condition dropped, inverted or
  moved, each accessor's checks (fb's presence and absent-file rule, `content_current`, **I**'s stage
  and inputs, the manual-verdict test's role, status and ledger checks and its read order, the
  generation check's directory, key and metadata mode, the technical gate's mode, reachability and
  evaluation checks, the policy object and its lowering, the unmet text and both remedies), each
  match's code, text, remedy, alternatives, arguments and `satisfied_by`, and the two checklist
  mutants. Value-level (`val-*`, 17): comparisons trimmed, case-folded, by prefix, by `str()`,
  truthiness for `is not None` or `==`. Eleven are the memo-key and governing-version mutants slice
  P5c leaves to this slice (below). Seven came from the cross-review, each killed by the case named:
  the verdict's work item by prefix (`row-25-pass-item-prefix`) and by extension
  (`row-25-pass-item-extends`), `ENOTDIR` taken for no file (`raise-feedback-dir-is-a-file`), the flat
  layout's file read for a scoped item (`row-25-pass-flat-layout-file`), `review_evidence_audited` not
  counted as recorded at ingest (`row-28-gate-audit-digest-absent`,
  `row-28b-gate-lowering-unaudited`), the lowering dropped from a decision that is not satisfiable
  (`row-28b-gate-lowering-unaudited`) and row 30's remedy naming the item's `work_item_id` field
  (`row-30-review-blocked-item-field-other`). The full set kills 89 and the kept set the same 89 (from
  the per-case kill lists of a run on the full set). The ten survivors of the first 90 are equivalent:
  `current-null-accepted` (**I** is a `str`, never `None`), `generation-key-plan` (an
  implementation-phase evaluation makes one generation check, so the memo key is never shared),
  `r23-phase-check-dropped` (row 23 covers `IMPLEMENTING` only), `val-block-case-folded`,
  `val-status-case-folded`, `val-rcid-case-folded`, `val-rcid-prefix` and `val-item-trimmed` (the
  verdict parser answers a status only as an exact upper-case token, a content id only as 64
  lower-case hex digits and a work item stripped, so the relaxed comparison sees the same values),
  `val-ledger-rcid-str` (`str()` of a ledger value equals the 64-hex **I** only when the value is that
  `str`; an `int` would need an **I** without a hex letter) and `val-satisfiable-truthy` (the
  evaluation's `satisfiable` is a `bool`).
- **The mutants slice P5c leaves to P5e.** Its section asks P5e to kill the memo-key mutants of
  `plan_generation_refuses` and `gate_evaluation` and the `gate_mode` mutant that passes another
  governing version than `self.gv`. `mutants.py` has each kind twice: in this module's free functions
  (`generation-key-dropped`, `gate-eval-key-dropped`, `gate-eval-key-plan`, `gate-mode-gv-2-1`,
  `gate-mode-gv-1`) and in slice P5c's methods (`p5c-generation-key-dropped`,
  `p5c-generation-key-implementation`, `p5c-gate-eval-key-dropped`, `p5c-gate-eval-key-technical`,
  `p5c-gate-mode-gv-2-1`, `p5c-gate-mode-gv-1`). The two governing-version mutants of this module are
  killed: rows 28a and 28b cover `"2.2"` only, and at `"1"` and `"2.1"` the technical gate is always
  human (`_ALWAYS_HUMAN`), so every case that reaches the automatic gate stops elsewhere (22 cases of
  the full set, 15 of the kept set, among them every `row-28-gate-*` case, `e2e-external-28a` and
  `-28b` and `evaluate-external-28a`). The other nine survive, and are equivalent or unreachable:
  - The memo keys (`generation-key-dropped`, `gate-eval-key-dropped`, `gate-eval-key-plan` and the
    four `p5c-*-key-*`). A key only tells apart two calls of one function within one evaluation, and
    no evaluation calls either function under two keys: `assert_local_generation_matches` is declared
    by rows 11a (`AWAITING_LOCAL_PLAN_REVIEW`, `AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW`) and 25a
    (`AWAITING_LOCAL_IMPLEMENTATION_REVIEW`, `AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW`) alone,
    and `evaluate_gate` by rows 14a/14b (`AWAITING_PLAN_APPROVAL`), 28a/28b
    (`AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW`) and 38e-38i (`AWAITING_FUNCTIONAL_REVIEW`), each
    with one key; `evaluate_catalogue` evaluates the rows of one phase, and the snapshot reads no memo
    entry of either function. So the mutants are equivalent in Python's shared accessor and in both
    Rust ports, with or without the dedupe.
  - `p5c-gate-mode-gv-2-1` and `p5c-gate-mode-gv-1`. No row of 22 to 30 calls P5c's methods: this
    module asks the library's `gate_mode` with `ctx.gv` itself, so through rows 22 to 30 they are
    unreachable. On P5c's own cases (a run of `protocol_p5c/run_mutants.py` with the two added),
    `"1"` makes the plan gate human and 21 cases kill it; `"2.1"` survives and is equivalent there,
    since `_ALWAYS_HUMAN` lists `"1"` alone for the plan gate (and nothing for `acceptance`). It
    becomes visible when the later refactor routes rows 28a and 28b through `Context::gate_mode`,
    where `gate-mode-gv-2-1`'s cases kill it.
- **Differential fuzz.** 20,000 inputs, seed 20261209, Python in process (six worker processes)
  against the shim, every input a fixture of `fixture.py` with random changes aimed at rows 22-30 (see
  `fuzz.py`): 0 mismatches under the exact oracle (every Rust frame equals the patched Python frame
  byte for byte, and every Rust JSON answer equals the unpatched Python's). Outcomes: row 22 2,629, 23
  1,982, 24 3,516, 25 964, 25a 296, 25b 760, 26 2,002, 27 229, 28 1,933, 28a 238, 28b 176, 29 427, 30
  2,277, `condition_refused` at 23 (370), 25 (657), 28a (76) and 29 (100), rows 4 and 6a where the
  phase or `gv` was switched (403), Python exceptions (861), and 104 inputs past the boundary (row
  30a, slice P5d), where the patched Python's `NotImplementedError` is the expected frame. After the
  merge with slice P5c, 20,000 inputs at seed 71210: 0 mismatches (rows 22 to 30 17,416,
  `condition_refused` 1,171, rows 4 and 6a 374, Python exceptions 905, past the boundary 134). After
  the cross-review, 20,000 inputs at seed 83417: 0 mismatches (rows 22 to 30 17,432,
  `condition_refused` 1,207, rows 4 and 6a 366, Python exceptions 863, past the boundary 132). The
  files the fuzz writes hold no float, lone surrogate or deep nesting: those inputs are the pinned
  divergences.
- **Python test classes.** Mirrored by the cases: `TestImplementingRows` (its next-action tests: row
  23 at both versions with the action's arguments and the snapshot, row 24 complete and
  self-reviewing, the three row-22 causes at its four pairs; `implementing_entry_status`'s own causes
  are slice 5f's function, reached here through row 22), `TestImplementationReviewRows2_2` (all eight
  tests: 26, 25 at both phases, 28 then 27, 25a, 25b's four faults at both phases and with no bundle
  at the manual phase, the post-fix remedy, 29, 30's eight causes), `TestPlanAndTechnicalGateRows`'
  technical half (28a, the toggles, 28b's remedies, the unreachable wrapper at 30, a rejected bundle
  at 6), `TestDeclaredCalls`' implementing and implementation scenarios (the `evaluate` cases: every
  call a row reaches is declared, or `Context::call` refuses it), and `TestNeverWrites`' `next-action`
  half at these phases (every case compares the working tree after the run). Waiting: the
  `"1"`/`"2.1"` half of `TestPlanAndTechnicalGateRows` (rows 30a-35, P5d),
  `TestImplementationReviewRowsV1` and `TestApplyingRows` (P5d), `TestRaisingConditions`'
  patched-function tests (Python's `_fn` patching, no Rust counterpart; rows 7a, 17 and 38 besides),
  `TestCommandAgreement`'s guard half for rows 23, 24, 26 and 27 (the commands' guards, not the
  protocol), and the lifecycle classes (P9).

## Rerunning the evidence of slice P5e

The tools are in `rust/parity/tools/protocol_p5e/` and read the frozen `scripts/` (the parity oracle). Run
each under the D-013 memory cap with `TMPDIR` and every output outside the repository; record with
`TMPDIR` unset.

- `gen_cases.py WT OUTDIR` writes the full set (355 cases; it builds every fixture and checks each
  case's row, and where the row alone does not show what the case is for a property of the decision,
  against the frozen Python), then `parity.py record OUTDIR` and, for each `*-divergence` case,
  `parity.py record-rust` (the case must be listed under its `defects.toml` entry first); `trim.py
  CASESDIR ARCS.json MUT.json OUT.json` writes the ids to keep. The fixtures' `.gitignore` ignores the
  recorded `.ai-review/` files under each case's `expected/files/`: add new cases with `git add -f`.
- `arcs.py CASESDIR OUT.json` traces the function cases (402 arcs).
- `run_mutants.py CASESDIR WORKDIR OUT.json [mutant ...]` copies `rust/`, `scripts/` and the
  `protocol-p5e-*` cases to WORKDIR (outside the checkout), applies each mutant in turn, rebuilds the
  shim and the CLI and runs `parity.py check`; a DIVERGED pin that still matches its `expected-rust/`
  or a SKIP is never a kill (89 of 108 killed).
- `fuzz.py N SEED` (N at most 20,000; seeds 20261209, 71210 and 83417) needs the debug shim; `JOBS`
  sets the Python worker processes; wrap it in `timeout`.
