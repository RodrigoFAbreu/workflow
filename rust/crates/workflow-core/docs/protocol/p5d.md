# Slice P5d: the v1/2.1 external review and `APPLYING_REVIEW_FEEDBACK` rows of `next-action`

Reference: Workflow 2.29.22, `scripts/workflow_protocol.py` lines 995-1013 (`_Context.B`,
`_Context.bundle_binding_accepts`), 1386-1444 (rows 16a, 17, 18, 19, 20, 20a, 21 and the helpers
`_v1_plan_fb`, `_v1_applied_revise`), 1554-1622 (rows 30a, 31, 31a, 32, 33, 34, 35,
`_v1_implementation_fb`, `_v1_pinned`, `_RECOVERABLE_CAUSES` at 1535) and 1624-1647 (rows 35a,
36), their `CONDITION_CALLS` (800-822) and catalogue entries (1993-1999, 2022-2036). One
hand-written module, `src/protocol_rows_p5d.rs`, added by P5a's recipe ("Extension points"): its
`ROWS` table appended to `protocol_rows::ROW_TABLES` last (after slices P5a, P5c, P5e and P5b-2),
its sixteen ids removed from `PENDING_ROWS`, an `impl Context` block for `B` and
`bundle_binding_accepts`. Slice P5d is the last slice of the 16a-36 range: no row of it is pending.

| Python | Rust | notes |
|---|---|---|
| `_Context.B(stage)` | `Context::bundle(stage)` | the bundle directory resolved outside the call (`resolve_bundle_dir` with `stage="plan"` for the `str` `"plan"`, the compatibility rule for any other stage; its refusal propagates; a `None` id is handed over as Python does, through slice P5c's `resolver_id`), then `compute_bundle_id(repo_root / dir)[0]` through `ctx.call(_B, key=stage)`, memoized per stage |
| `_Context.bundle_binding_accepts(stage)` | `Context::bundle_binding_accepts(stage)` | Python's order: `fb()` (slice P5c's `Context::fb`), not present is `False`; **B**, not ok is `False`; then `assert_feedback_matches_bundle` (memoized under no key) over `parse_review_feedback_binding_fields(fb["text"])`, **B**, the item's `base_commit` (subscripted inside the thunk: absent is `KeyError`, raised) and the id (the state key), through `feedback::assert_feedback_matches_bundle_value` (Python's `!=` on the decoded value) |
| `_v1_plan_fb`, `_v1_implementation_fb`, `_v1_applied_revise`, `_v1_pinned` | same names, `pub` | the pins test is `pure_state::gate_reach::is_technical_review_block_pinned` over **B**'s value |
| `_row_16a`, `_row_30a` | `row_16a`, `row_30a` | a declared guard (`MissingRequiredBundleFileError`): `bundle_unverified` with `str(error)`; the remedies subscript `base_commit` (16a) or use P5a's `regenerate_implementation_command` (30a); both name the state key |
| `_row_17`, `_row_18`, `_row_32` | same | a current verdict with `Status: BLOCK` / `REVISE` (`==`) |
| `_row_19`, `_row_20`, `_row_20a` | same | slice P5c's `Context::plan_gate` (native `plan_approval_gate_status`), called only when the earlier operands hold (Python's short-circuit, so `reached` matches); `reachable` truth-tested; 20a is `gate_blocked` with the remedy `resolve <cause>, ...` and the alternative `plan.review.external` with `satisfied_by` |
| `_row_21` | `row_21` | unconditional, `satisfied_by` `plan_review_verdict` |
| `_row_31`, `_row_31a` | same | the pins read even when not current (31), the code by the status; 31a reads the verdict pair then the pins, `satisfied_by` `implementation_review_verdict` |
| `_row_33` | `row_33` | a current `APPROVE`, then (only then) slice P5e's `technical_gate()["reachable"]`, truth-tested |
| `_row_34` | `row_34` | not a current `APPROVE` is no match; else `technical_gate()` once, its `cause` in `_RECOVERABLE_CAUSES` (equality over the tuple): the alternative `implementation.recover_provenance` and the remedy `for an excluded-only commit past generation_head, /recover-implementation-provenance <id>`, else no alternative and `resolve <cause>`; `_gate_blocked`'s code and text |
| `_row_35` | `row_35` | unconditional: the alternative `implementation.review.local`, then `implementation.approve` when `_v1_applied_revise` holds and (only then) the technical gate is reachable; `satisfied_by` `implementation_review_verdict` |
| `_row_35a` | `row_35a` | no verdict for the item (`repr` of the named work item and the id), else slice P5b-1's `assert_apply_review_feedback_binding(..., stage="implementation", ...)` with the state key; its five declared classes split into `bundle_unverified` (`MissingRequiredBundleFileError`, `ReviewBundleManifestMismatchError`) and `review_feedback_not_current`, each `"<Class>: <message>"` |
| `_row_36` | `row_36` | unconditional |

Slice P5c's accessors used: `Context::fb`, `Context::plan_gate` and `Context::resolver_id` (made
`pub(crate)`); slice P5e's: `technical_gate` (a free function of `protocol_rows_p5e.rs`, made
`pub(crate)`). Their `effective`, `gate_mode`, `gate_evaluation`, `policy_object` and
`content_current` are not read by these rows. No new seam, no canned answer: the plan gate, the
technical gate, the bundle digest (exact since #384), the pins and the binding are native, so
PHASE0's canned seams for rows 19, 20, 20a, 33, 34 and 35 are not needed (the gate statuses were
ported by slice 5f before this slice).

What reaches IO or git: `fb` (the state file for the layout, the feedback read), the bundle walk,
the plan gate (the state file, the manifest, `git rev-parse` for the generation check, the bundle
walk, the feedback read), the technical gate (the same, the artifact declarations, the dirty-path
check, the implementation-stage content at `HEAD`, the provenance interval and the committed state
blobs of the generation record and its parent), the binding (P5b-1). Nothing writes.

The boundary moved: `AWAITING_EXTERNAL_PLAN_REVIEW` at `"1"`, `AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW`
at `"1"`/`"2.1"` and `APPLYING_REVIEW_FEEDBACK` at every `gv` are answered completely (rows 21, 35
and 36 are unconditional); `tests/protocol_next_boundary.rs` was regenerated (`boundary_table.py`,
`--check` passes). Only slice P5f's rows stay pending. P5a's `decide-row-6-marker-dangling` and
`decide-row-6-unported-next-row` now run (PASS); `e2e-unported` and
`op-next-action-unported-row-p5f` stay `rust-missing` (P5f).

## Rebuilt on main

The slice was first built on a branch that carried slice P5b-2's commits before their squash and an
early slice P5c merge. It was rebuilt on `main` (P5a, P5b-1, P5c, P5e, P6, P5b-2): the port, the
trim, this section and the wrappers were cherry-picked (`-x`), each conflict resolved with `main`'s
blocks first and this slice's after (`lib.rs`'s module list, `ROW_TABLES` and `PENDING_ROWS`, the
`protocol_ops` chain, `parity_wrappers.py` as an append, `tests/protocol_next_boundary.rs`
regenerated), then rows 33, 34 and 35 were ported and the cases regenerated.

**Accessors.** The first build read slice P5b-2's own `Context::fb` (at the head of that branch);
`main`'s is slice P5c's, which this slice now reads. Where the two disagree, against Python's
`_Context.fb`:

- `FileNotFoundError`. Python's `try: read_text() except FileNotFoundError` covers both the open
  and the read. P5b-2's copy took any `OsFail` whose class is `FileNotFoundError` (`ENOENT` at the
  open or at a read) for no file; P5c's took `ENOENT` at the open only. Refactor A's one accessor
  (`feedback_text`) takes `ENOENT` at the open or at a read for no file, as Python does, and every
  other `OSError` propagates. No case can show the read-time `ENOENT`: it needs a file system that
  drops an open file's data (a network or FUSE mount); a unit test holds it.
- A `None` id. P5b-2's copy handed `""` to `resolve_feedback_dir`; P5c's hands the `None`, as
  Python does (`InvalidWorkItemIdError`, `str` `None`). P5c's is Python's. This slice's own `B`
  took the same `""` in the first build; it now uses P5c's `resolver_id`
  (`p5d-steps-edge-domain-null-id`).
- The decode error (`e.into()` against `Error::builtin("UnicodeDecodeError", ...)`) and the
  work-item test (`py_eq` against `as_str() ==`) answer the same for every value the parser gives.

Slice P5e's free `fb` (its rows' copy) hands `""` for a `None` id, like P5b-2's; no row of this slice
reads it. `technical_gate` had no copy here (rows 33-35 were pending in the first build).

**The `protocol_ops` chain.** `call_p5a` ends `protocol_reconcile::ops` (which chains
`protocol_record_ops`), then `protocol_ops_p5b2`, then this slice's `protocol_ops_p5d`. A name none
of them answers is still `Ok(None)`, which the shim reports as `unknown op "<name>"` (exit 2, nothing
on stdout): `tests/protocol_rows_p5d.rs`, `an_unknown_protocol_op_still_fails_as_before`.

## Parity

Shim ops (`src/protocol_ops_p5d.rs`, at the end of the chain): `protocol.p5d_decide` and
`protocol.p5d_evaluate_catalogue` (P5b-2's ops under this slice's names) and
`protocol.p5d_row_steps`: one `_Context` over steps `{row, call, stage}`, `call` one of `fb`, `B`,
`accepts`, `plan_fb`, `impl_fb`, `applied_revise`, `pinned`, `tgate` (`technical_gate`) and
`predicate`, each answering its value, its `_ConditionRefused` or its exception, then `reached` and
the memo (`compute_bundle_id` under each stage, the acceptance, the pins, the plan gate, the
technical gate, the binding). Its domain, checked before any step runs by the shim's `steps_domain`
and the wrapper alike: the id a string or `null`; `steps` a list of objects with a `row` (a string
or `null`), a `call` of the list and, when present, a string `stage`; a `predicate` naming one of
this slice's rows. Outside it both sides raise the same `ValueError: p5d_row_steps domain: ...`
(`steps-wrong-domain-*`): a predicate of another slice's row would otherwise run Python's predicate
against the Rust registry's `NotImplementedError` once that slice is pending. A `null` id is inside
the domain and every call answers as Python does. Wrappers `p5d_*` appended to `parity_wrappers.py`
(P5b-2's private temp root and `setup_entries`), with every helper local to a function (no
module-level assignment, so `parity.py changed` selects only the wrappers' own cases).

Cases `p5d-<family>-<label>`, generated by rule (`gen_cases.py`), with `repo_root` `.`. Two
fixtures. The light one: a one-commit repository (its SHA is the item's `base_commit` and the
generation check's HEAD), the state as the argument and as the state file, synthetic bundles and
feedback. It has no artifact declarations, so the technical gate refuses there
(`MissingWorkItemArtifactsDeclarationError`: `condition_refused` at row 33 or 35, whichever calls it
first). The `tg-*` scenarios are built on `fixture_v1.py` (on slice P5e's fixture helpers):
`implementation_item_at(repo, version)` for `"1"`/`"2.1"` without the bundle generator script (the
plan-stage files and declarations protecting `impl.txt`, the implementation commit, the generation
record and its commit, a minimal bundle whose `bundle_id` and `review_content_id` the frozen Python
computes, the commits dated as the harness dates them), where the technical gate is reachable and
each cause can be made. `.ai-review/` is excluded by both stages of the declarations rather than
ignored, so the recorded snapshots are tracked files and `git status --ignored` shows none. Every
`tg-*` case and every pin is checked against the frozen Python when it is generated (its row and
code, and where the row alone does not show it a property: the alternatives, no `policy`).

Families: `decide`, `steps`, `memo` (steps in orders the catalogue never runs: a later row first,
undeclared calls, the stage keys and their near misses, the technical gate's shared memo), `evaluate`,
`op` (`op_next_action` through P5a's `p5a_op_next_action`, root `.`), `e2e`, and the `*-divergence`
pins (Divergences, below).

**The 82 scenarios the first build left out.** The first build wrote no `decide` case where Python
decided at row 33, 34 or 35 (`gen_cases.py --drop-boundary`: 82 of 542). With the rows ported, the
rule is gone and each is the `decide` case of the same id (`p5d-decide-impl-*`), 82 of 82 PASS:
68 answer row 35 with the alternative `implementation.review.local` only (no feedback, a stale or
foreign verdict, a verdict for another item, near misses of the bundle id and the work item, every
pin shape at `"2.1"`), 10 answer `condition_refused` at row 35 (an applied REVISE: the technical
gate is called and refuses on the light fixture) and 4 `condition_refused` at row 33 (a current
APPROVE). The `tg-*` cases are the same scenarios with a reachable gate.

## Divergences

No new divergence class; the three registered ones at sites `next-action` reaches first through
these rows. The state argument's own divergences (slices P2/P5a) apply unchanged. The Rust readers
refuse what Python's `json.loads` reads: a float (`DIV-FLOAT`, D-007), a lone surrogate escape
(`DIV-LONE-SURROGATE`, D-006) and more than 1,000 levels (`DIV-NESTING`, D-011). In every pin the
Rust side fails closed (an exception frame at `decide`, `internal_error` at the CLI,
`state_unreadable` through `op`); it never answers where Python refuses, and never answers a
different row.

Every file these rows read, found by tracing every `json.loads` of the frozen Python while the
cases ran (`decide` at each phase on both fixtures). The list is complete: the feedback file, the
bundle entries and the manifests are read as text or bytes (no JSON); the plan gate at `"1"` reads
no plan-stage content (only the two-stage versions compute its content id); the binding of row 35a
reads the manifest as text; the registry, the mapping and `GATE_POLICY.json` are not read by any
row of this slice (a working-tree policy that makes every gate automatic leaves rows 19 and 33 human:
`p5d-decide-plan-edge-policy-automatic-19`, `p5d-decide-tg-approve-policy-automatic-*`). None of
slice P5a's rows 1 to 6 reads these files at these phases.

| site | first read | Python | Rust |
|---|---|---|---|
| the state file on disk (the argument clean), `"1"` plan review | row 17's fb (`resolve_feedback_dir`'s layout read) | row 19 (a current APPROVE) | `ValueError`: an exception frame at `decide` |
| the same at the `"1"`/`"2.1"` implementation review | row 31's fb | row 31 (a current BLOCK) | the same |
| the same at `APPLYING_REVIEW_FEEDBACK` | row 35a's fb | row 36 (a bound verdict) | the same |
| a state file that is the number `1.5` or the string `"\ud800"`, or whose item's `feedback_layout` is `1.0`, at each phase | the same | `condition_refused` at row 17, 31 or 35a (`FeedbackLayoutUndecidableError`; `UnknownFeedbackLayoutError`) | the reader's `ValueError`, not `condition_refused` |
| the state file read as the state (`op_next_action`, root `.`: the operation the CLI runs) | slice P3's state read, before any row | row 19, 31 or 36 | `ProtocolError` `state_unreadable` (the file named by its relative path); the CLI fails closed (exit 3) |
| the working-tree artifact declarations, `"1"`/`"2.1"` implementation review | the technical gate of row 33 (`load_implementation_stage_classification`; also `approval_review_content_id`), or of row 35 after an applied REVISE | row 33 (committed with the member: the tree clean), 34 `protected_path_dirty` (the file edited), 35 | `ValueError`: an exception frame at `decide`, `internal_error` (exit 1) at the CLI |
| the committed state blobs of the generation-record commit and its parent | the technical gate's provenance check (`_read_json_at_commit_or_empty` in `validate_bundle_generation_record_commit`), row 33 or 35 | row 33, 35 | the same |

The state file's divergence through the CLI is pinned by `op` cases, not CLI cases: the Rust CLI's
`state_unreadable` names the file by its absolute path, which differs per run, and Python's
decision names no path, so no normalizer location matches on both sides. The artifact and committed
blob pins are CLI cases too: neither side's output holds an absolute path there. Both sides agree at
900 and 128 levels in the state file and at 128 levels in the declarations and the committed blobs
(the boundary cases that pass). The committed blobs need the technical gate to get that far: on the
light fixture the gate refuses on the missing declarations first.

Pinned by 45 cases with `expected-rust/`, with eight boundary cases that pass
(`p5d-decide-{plan,impl,apply}-state-file-nesting-{900,128}-levels`,
`p5d-decide-tg-artifacts-nesting-128-levels-v1`, `p5d-decide-tg-committed-state-nesting-128-levels-v1`):

- `DIV-FLOAT` (25): `p5d-decide-{plan,impl,apply}-state-file-{float,nan,exponent,top-level-float,
  layout-float}-divergence` (15); `p5d-op-{plan,impl,apply}-state-file-float-divergence` (3);
  `p5d-decide-tg-artifacts-float-divergence-v1`, `-artifacts-float-dirty-divergence-v1`,
  `-artifacts-float-row-35-divergence-v21`, `-committed-state-float-divergence-v1`,
  `-committed-state-float-row-35-divergence-v21` and `p5d-e2e-tg-artifacts-float-divergence`,
  `-committed-state-float-divergence` (7).
- `DIV-LONE-SURROGATE` (13): `p5d-decide-{plan,impl,apply}-state-file-{lone-surrogate,
  lone-surrogate-key,top-level-lone-surrogate}-divergence` (9); `p5d-decide-tg-artifacts-` and
  `-committed-state-lone-surrogate-divergence-v1`, and their `p5d-e2e-tg-*` (4).
- `DIV-NESTING` (7): `p5d-decide-{plan,impl,apply}-state-file-nesting-1001-levels-divergence` (3);
  `p5d-decide-tg-artifacts-` and `-committed-state-nesting-1001-levels-divergence-v1`, and their
  `p5d-e2e-tg-*` (4).

## Evidence of slice P5d

- **Cases.** The full pre-trim set is 792 (commits "port next-action rows 33, 34 and 35 and
  regenerate the slice P5d cases" (786) and "add the slice P5d cases of a BOM before the verdict's
  Status line" (6)): `decide` 533, `steps` 204, `memo` 18, `evaluate` 12, `op` 6, `e2e` 19. The
  grid: every verdict status (`BLOCK`, `REVISE`, `APPROVE`, none) against every binding of the
  verdict to **B** (current, a stale bundle id, a stale base, each field absent, another item), the
  plan gate reachable and not (a stale `generation_head`), and at the implementation review the pins
  (absent, a member, a non-member) at both `gv`s; the bundle (absent, no manifest, a symbolic link,
  a foreign `bundle_id:` line, flat only, the post-fix stage); the item's `base_commit` (absent, an
  `int`, `null`, upper case, short, long); near misses of every verdict field and of the pins (case,
  prefix, extension, wrong types, malformed pins, order); the feedback file (each layout, absent,
  empty, a directory, a regular file where its directory should be (`ENOTDIR`), the flat file alone
  under the scoped layout, not UTF-8, unreadable, a link, CRLF, CR, a BOM before the first line and
  before `Status:`); the item's `work_item_id` field `other` in the argument, in the state file or
  in both, at the rows whose texts and remedies name the id (16a, 19, 30a, 31, 34, 35a, 36); at
  `APPLYING_REVIEW_FEEDBACK` both binding modes and each refusal. On the fixture (`tg-*`, both
  `gv`s): row 33; row 34 with each cause a current APPROVE can meet (`protected_path_dirty`,
  `bundle_generation_mismatch`, `implementation_provenance_stale`, the last also from the item's
  field); row 35 with and without the approval alternative (an applied REVISE with the gate
  reachable or dirty, a REVISE of another base, no feedback, stale and foreign verdicts); rows 31
  and 31a by a pin; a ledger of another shape (ignored below `"2.2"`); the declarations removed
  (`condition_refused` at 33 or 35); a lowering adoption and an automatic working-tree policy (row
  33 stays human, no `policy`). Python's kept `decide` cases answer 16a (10), 17 (5), 18 (2), 19
  (20), 20 (12), 20a (7), 21 (49), 30a (18), 31 (44), 31a (32), 32 (15), 33 (26), 34 (11), 35 (114),
  35a (80), 36 (39), `condition_refused` among them at 16a, 17, 30a, 31, 33, 35 and 35a, and 37
  exceptions (36 of them the pins). `trim.py` keeps 778 (`decide` 521, `steps` 202, `memo` 18,
  `evaluate` 12, `op` 6, `e2e` 19): 733 PASS and 45 DIVERGED (the pins), none `rust-missing`.
  Tracked paths are UTF-8, no directory under the cases is empty, and `git status --ignored` shows
  no ignored path under them (the fixture cases have no `input/`: an `input/.keep` would be an
  untracked file the technical gate's classification refuses).
- **Arcs.** `arcs.py` (`sys.monitoring` over `B`, `bundle_binding_accepts`, the four helpers and the
  16 rows, their thunks included): 344 arcs on the full set, the same 344 on the kept set. Every
  line and branch direction is reached but one: `bundle_binding_accepts`'s `if not bundle.ok: return
  False`. Only rows 16a and 30a declare a class for `compute_bundle_id`, and neither declares the
  feedback parser, so the call that reaches that line refuses (or asserts) first. Row 34's `resolve
  <cause>` branch is reached only off the catalogue (a `steps` case runs its predicate past row 33's
  match, where the gate is reachable and its cause `None`): in `decide`, a current APPROVE that is
  not pinned (row 31 answers a pinned one) can only meet the three recoverable causes.
- **Mutants.** 124 Rust mutants (`mutants.py`): structural (the row table swapped or replaced, the
  slice's table dropped, rows 21, 35 and 36 not matching, row 32 matching unconditionally, each
  **B**'s stage, the memo keyed wrongly or bypassed, a call under another function's name, the
  technical gate called outside `ctx.call`, a guard error taken for a value, the 35a class split,
  each row's tests and codes and their order (row 33's gate first, row 35's gate without an applied
  REVISE), `_v1_applied_revise`'s operands, the plan gate first or ignored, row 34's recoverable
  test inverted, its alternative or remedy dropped, row 35's alternatives (either dropped, reordered
  or always offered), the alternatives and `satisfied_by`, the shim view's fields and memo, the
  shim's domain, the texts) and value-level (`val-*` and `id-*`: the stage compared case-folded,
  trimmed or by prefix, the status case-folded, `reachable` tested by `null`, the pins and `present`
  tested by `null`, the pins and the binding fields compared case-folded, by prefix or by extension,
  fb's `Work item:` by prefix or by extension, its `ENOTDIR` taken for no file, the flat file read
  for a scoped item, a BOM stripped, an empty file taken for none, a CR read as a newline, the
  recoverable causes by prefix or case-folded, the id of **B**, of the acceptance, of the binding
  and of the remedies of rows 16a, 30a, 34 and 35a taken from the item's field, a `gate_lowering`
  policy added to row 33's decision on a lowering adoption). The full set kills 118 and the kept set
  the same 118 (the per-case kill lists intersected with the kept ids; `val-fb-bom-stripped` is
  killed by the six BOM cases, which were added after the run over the 786 and checked against every
  survivor of it). The six survivors are equivalent: `accepts-bundle-error-taken` (the line above),
  `memo-accepts-keyed-by-stage` (the plan and the implementation stage resolve the same directory
  whenever the plan bundle computes, so the shared acceptance memo answers the same at either
  stage), `val-status-casefold` (the verdict parser yields only `APPROVE`, `REVISE`, `BLOCK` or
  `None`), `val-fb-cr-is-lf` (`read_text`'s universal newlines have already turned every CR into a
  newline, as Python's do), `val-recoverable-prefix` and `val-recoverable-casefold` (the gate's
  causes are its own lower-case vocabulary, none a prefix of a recoverable cause but itself, and
  `None` when it is reachable).
- **Boundary mutants.** The class `B` (four: a ported row also pending, a pending row of P5f
  answering row 35's predicate, a pending row naming P5d, the slice's table listed twice) kills no
  parity case; `protocol_rows`' `every_row_is_ported_or_pending_exactly_once` and
  `a_pending_row_names_its_slice` and `tests/protocol_next_boundary.rs` kill all four.
- **Differential fuzz.** 20,000 inputs per family, seed 20261213, Python in process against the
  shim, absolute `repo_root`s, P5a's exact oracle (every `PENDING_ROWS` row patched to raise the
  registry's error; a JSON answer must also equal the unpatched Python's), 30% of the inputs on the
  fixture: `decide` (16a 1,557, 17 674, 18 191, 19 185, 20 90, 20a 59, 21 1,432, 30a 1,327, 31
  1,230, 31a 219, 32 684, 33 1,273, 34 634, 35 4,559, 35a 3,408, 36 774, other slices' rows 891,
  protocol refusals 175, exceptions 638; none past the boundary) and `steps` (18,751 step sequences
  answered: 11,378 predicates that do not match and 9,000-odd matches, among them 130
  `approval_gate_reachable` (rows 19 and 33), 63 matches with a gate cause (rows 20a and 34) and
  4,434 `awaiting_external_review`; `tgate` called 963 times with every cause it has at these
  phases; 12,393 `_ConditionRefused` and 8,177 raised steps; 1,249 sequences outside the domain, the
  same `ValueError` on both sides): 0 mismatches in both.

## Python test classes

`TestV1PlanRound` is mirrored by the cases: no feedback (`plan-absent-fb`, row 21), a current REVISE,
APPROVE and BLOCK (`plan-grid-*-current`, rows 18, 19, 17), the REVISE and BLOCK after the bundle's
regeneration (`plan-grid-revise-stale-bid`, row 20; `plan-grid-block-stale-bid`, row 21), the moved
HEAD (`plan-grid-gen-approve-current`, row 20a), stale verdicts (`plan-grid-*-stale-*`,
`plan-grid-approve-absent-base`) and a missing bundle with its remedy (`plan-absent-bundle`).
`TestImplementationReviewRowsV1`: `test_rows_by_version` is `tg-absent-fb-*` (row 35, the local
review alternative), `tg-revise-current-*` (32), `tg-approve-current-*` (33, `implementation.approve`),
`tg-approve-dirty-*` (34 `protected_path_dirty` with the recovery alternative) and
`tg-approve-stale-bid-*` (35); a current BLOCK is `tg-block-current-*` (31 `review_blocked`); a pinned
BLOCK edited to REVISE is `impl-grid-revise-current-pins-member-*` (31 `review_block_pinned`); a
pinned BLOCK without a current verdict or naming another item is `impl-pins-member-nofb`,
`impl-grid-block-nonmember-wi-pins-member-*` and `tg-revise-applied-pinned-member-*` (31a);
`test_an_applied_revise_with_a_reachable_gate_offers_approval` is `tg-revise-applied-*` (35 with
`implementation.review.local` and `implementation.approve`, the latter user-only in the recorded decision);
a missing bundle is `impl-absent-bundle*` (30a with its remedy). Its writers (the pin, the
post-fix republication of `pin_then_post_fix`) wait for slice P9; their decisions are the cases'
states. `TestPlanAndTechnicalGateRows`' `"1"`/`"2.1"` halves: `tg-approve-policy-automatic-*` (row
33 stays human under an automatic working-tree policy) and `plan-edge-policy-automatic-19` (row 19,
no `policy`). `TestApplyingRows`: content-bound REVISE variants (`apply-content-bound`,
`apply-content-advisory-bid`, row 36), the forgery (`apply-content-nonmember-rcid`, 35a
`review_feedback_not_current`), a tampered or missing bundle and a manifest of another base or stage
(`apply-content-manifest-*`, `apply-bundle-absent-*`, 35a `bundle_unverified`); its `apply_sequence`
and the commits it makes wait for P9. `TestIngestToApplyRouting`'s implementation half (row 36) is
`apply-content-bound`. `TestNeverWrites`: its `next-action` half at a `"1"` plan review, at the
`"1"`/`"2.1"` implementation review (row 35) and at `APPLYING_REVIEW_FEEDBACK` is
`tests/protocol_rows_p5d.rs`; the `reconcile` half is slice P6's.

## Rerunning the evidence of slice P5d

The tools are in `rust/parity/tools/external_review_p5d/` and read this checkout's installed
`scripts/` (and slice P5e's `tools/protocol_p5e/fixture.py`). Run each under the D-013 memory cap with
`TMPDIR` and every output outside the repository; record with `TMPDIR` unset.

- `gen_cases.py WT OUTDIR` writes the full set (792 cases; it exits naming any checked case
  whose row or property the frozen Python no longer gives), then `parity.py record OUTDIR` and, for
  each `*-divergence` case, `parity.py record-rust` (the case listed under its `defects.toml` entry
  first); `trim.py CASESDIR ARCS.json OUT.txt [--prune] [--mutants MUT.json ...]` writes the ids to
  keep.
- `arcs.py CASESDIR OUT.json` traces the function cases.
- `run_mutants.py CASESDIR WORKDIR OUT.json [mutant ...]` (WORKDIR outside the checkout) applies each
  mutant of `mutants.py` to a copy, rebuilds the shim and the CLI and runs `parity.py check`; the
  class `B` also runs the registry, boundary and `protocol_rows_p5d` tests (a kill `test:<name>`).
- `fuzz.py FAMILY N SEED` (FAMILY `decide`, `steps`; N at most 20,000) needs the debug shim; wrap it in
  `timeout`.
