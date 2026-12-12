# Slice P5a: the `next-action` engine and its structural rows

Reference: Workflow 2.29.22, `scripts/workflow_protocol.py` lines 879-1103 (`_fn`, `_ConditionRefused`,
`_CallResult`, `_Context`), 1137-1243 (`_match`, `_alt`, `_withdraw_alt`, rows 1 to 7), 1376
(`_gate_blocked`) and 2304-2421 (`_snapshot`, `_decision`, `_condition_refused`, `evaluate_catalogue`,
`decide`, `op_next_action`). Three hand-written modules:

- `src/protocol_next.rs`, the engine: `Context` (`_Context`'s core), `CallResult`, `Stop`
  (`_ConditionRefused` and any other exception), `Match` with `alt`/`withdraw_alt`/`gate_blocked`,
  `decision`, the snapshot, `evaluate_catalogue`, `decide`, `op_next_action`,
  `condition_function_module` (`_CONDITION_FUNCTION_MODULES`) and `NextActionEnv` (the seams);
- `src/protocol_rows.rs`, the row registry: `row_predicate(row_id)`, `ROW_TABLES` (one table per
  slice) and, until slice P9a removed it, `PENDING_ROWS` (each row not ported yet with the slice
  that ports it);
- `src/protocol_rows_p5a.rs`, rows 1, 1b, 1a, 2, 3, 4, 5, 6, 6a and 7, and the accessor
  `Context::publication` (row 5's, read again by P5c's `P()`).

| Python | Rust | notes |
|---|---|---|
| `_fn(name)` | the row's thunk calls the native function | Python resolves `_fn` at call time so a test can patch it; every function behind the table is native, so `condition_function_module(name)` keeps only the table (an unknown name is `None`, Python's `KeyError`) |
| `_Context.__init__` | `Context::new(env, repo_root, state, work_item_id)` | `state["work_items"][id]` (`py_getitem`); `phase`/`gv` read with `.get` only when the item is truthy |
| `_Context.call` | `Context::call(function, key, thunk)` | `CONDITION_CALLS[row_id]` (an unknown or `None` row is `KeyError` of its `repr`), the row's entries for the function (none is `AssertionError`), `reached`, then the memo keyed by `(function, key)`: the thunk runs once; a Workflow exception (`is_workflow_error`) is memoized, any other propagates unmemoized; `in_call` is reset on every exit; the outcome is classified against THIS row's entries by the exact class name, the first entry that lists it giving the kind, else `Stop::Refused` |
| `_Context.memo_value` | `Context::memo_value(function, key)` | `null` when never called or memoized as an exception |
| `base_commit`, `registry()`, `regenerate_implementation_command()` | same names | `registry`: `None` path is `None`; a path that is not a `str` is Python's `TypeError: unsupported operand type(s) for /: 'PosixPath' and '<type>'`; the file through `state_reader::load_json` (missing, `null` or not an object is `CorruptJsonError`); `regenerate`: `post-fix` for an `int` (a `bool` too) above 1 |
| `_match`, `_alt`, `_withdraw_alt`, `_gate_blocked` | `Match::new`, `alt`, `withdraw_alt`, `gate_blocked` | `Match` carries every keyword `_match` takes (alternatives with extra keys, arguments, `satisfied_by`, action id, policy) for the later slices' rows |
| `_snapshot`, `_decision`, `_condition_refused` | `snapshot`, `decision`, `condition_refused` | the snapshot reads the memo of `registry_completion_status` (its element 0), `select_next_checkpoint` and `plan_review_publication_status` (its `status`) |
| `evaluate_catalogue` | `evaluate_catalogue(env, repo_root, state, id)` | the catalogue in order (`protocol_catalogue::CATALOGUE`, `protocol_lookup::row_covers`); every row is ported since slice P5f (before, a covering row not ported yet was `NotImplementedError: workflow_protocol._row_<id> is not ported (step 6, slice <slice>)`) |
| `decide` | `decide(env, repo_root, state, work_item_id, expect)` | Python's order: the active item; with none, the `--expect-state-identity` refusal (`invalid_request`) or the no-item rows and the sorted ids; `unknown_work_item` (`work_item_of`), the identity and `stale_decision` (`!=`, any value), `not_applicable` (`gv` compared with `==`), `state_invalid` (the phase hashed into `KNOWN_PHASES`), the catalogue, then `basis` and the snapshot |
| `op_next_action` | `op_next_action(env, repo_root, work_item, expect)` | `load_valid_state`, then `decide` |

Reused, not re-ported: `load_config` (5c), `plan_review_publication_status` with `ReviewIo` and
`WorktreeContent` (3c), `assert_bundle_not_rejected` (step 2), `state_reader::load_json`,
`protocol_helpers::{work_item_of, state_identity, basis, review_round, native_of_error,
is_workflow_error, ProtocolError, Raised}`, `protocol_lookup::{render_action, row_covers, row_meta}`,
`protocol_verify::load_valid_state`, the generated `CATALOGUE` and `CONDITION_CALLS`, and
`pyfmt::{ops, conv, os}`. `protocol_cli` wires `next-action` (the seams' `temp` for the scratch root);
`decision` is `pub` for the shim.

What reaches IO or git: the state read (`op_next_action`), `load_config` (the config file, then
`git log` for the activation events when it is absent or corrupt), `plan_review_publication_status`
(the registry file; git only at a ready phase with a bound record), `assert_bundle_not_rejected` (a
`stat` and a read of the marker), `registry()` (its file) and `basis`'s `git rev-parse`. Nothing
writes.

## The boundary: which decisions are ported

A `(phase, gv)` pair is answered completely when every row of its chain up to the first
unconditional one is a row of this slice; at any other pair the evaluation answers exactly when a
P5a row matches before the first row of a later slice, and otherwise stops with that row's
`NotImplementedError` (`internal_error`, exit 1, in the CLI), never with a decision Python would not
give. The boundary is therefore the first row in catalogue order that `PENDING_ROWS` lists.

- Complete: no item (rows 1, 1b, 1a); the four vocabulary-only phases at every `gv` (row 2);
  `LEGACY_READY` at every `gv` (row 3); the 11 illegal pairs (row 4); `PLANNING`, `AMENDING_PLAN` and
  `IMPLEMENTING` at `"1"` (row 6a); `PLANNING` and `AMENDING_PLAN` at `"2.1"`/`"2.2"` (rows 5, 7):
  33 pairs and the no-item case.
- Answered when row 5 or 6 matches, else stopped at the next row: `REVISING_PLAN` and the three ready
  plan phases at `"2.1"`/`"2.2"` (rows 5, 6, then 7a or 10), `AWAITING_EXTERNAL_PLAN_REVIEW` at
  `"1"` (row 6, then 16a), the implementation review phases (row 6, then 25, 28a or 30a) and
  `APPLYING_REVIEW_FEEDBACK` at every `gv` (row 6, then 35a).
- Stopped at once: `IMPLEMENTING` and `SELF_REVIEWING_IMPLEMENTATION` at `"2.x"` (row 22, P5e),
  `AWAITING_FUNCTIONAL_REVIEW` (row 37, P5f) and `MILESTONE_COMPLETE` (row 38d, P5f).

Since slice P5c (rows 10 to 16) the three ready plan phases at `"2.1"`/`"2.2"` are answered
completely as well (rows 5, 6, 10, then 11, 11a and 12; 11, 11a, 13 and 14; 14a, 14b, 15 and 16);
`REVISING_PLAN` still stops at row 7a (P5b-2). See "The boundary after slice P5c" below.

Row 5's `None` (the guard passes) is observable at `PLANNING` and `AMENDING_PLAN` on `"2.1"`/`"2.2"`,
where row 7 answers next (for example `decide-pair-planning-22`). Row 6's `None` is observable only
past a later slice's row, so no parity case shows it; `tests/protocol_next.rs` calls the predicates
directly. `tests/protocol_next_boundary.rs` pins the boundary itself: every one of the 60 pairs, with
clean guards and with a `REJECTED` marker, answers `row:<id>:<disposition>:<code>` or the exact
`NotImplementedError` of its first unported row. Its table is the frozen Python's catalogue walk with
every `PENDING_ROWS` row patched to raise that error; `rust/parity/tools/protocol_p5a/boundary_table.py`
regenerates it in place (`--check` reports a stale table). Every slice that ports rows reruns it.
Slice P9a retired the patch with `PENDING_ROWS`: every row is ported, so the table is Python's
whole walk, and the test is `every_pair_answers_as_the_frozen_python_walk`.

## Extension points for slices P5b-2, P5c, P5d, P5e and P5f

A later slice edits nothing in `protocol_next.rs` or `protocol_rows_p5a.rs`:

1. **Rows.** A module `src/protocol_rows_<slice>.rs` with `pub const ROWS: &[(&str, RowFn)]`
   (`RowFn = fn(&mut Context) -> Result<Option<Match>, Stop>`). The slice appends its table to
   `protocol_rows::ROW_TABLES` and removed its ids from the pending table (until slice P9a, which
   retired that table); the test `every_row_is_ported_exactly_once` holds `ROW_TABLES` to `ROW_IDS`.
2. **Accessors.** An `impl Context<'_> { ... }` block in the slice's own module (inherent impls may
   be spread over the crate's modules), as `publication` is in `protocol_rows_p5a.rs`. A condition
   call goes through `self.call(<CONDITION_CALLS name>, key, |ctx| native(...))`, so the declared
   classes, the memo and `reached` apply; a memoized value is a JSON `Value` (a `Path` as its POSIX
   text, a tuple as a list: P5e must memoize `registry_completion_status` with the completeness
   first, which the snapshot reads at index 0, and `select_next_checkpoint` as the id).
   **P5e checklist:** the snapshot's reads of `registry_completion_status` (its index 0, the
   `registry_complete` field) and of `select_next_checkpoint` (`next_checkpoint_id`) in
   `protocol_next.rs`'s `snapshot` are unreachable in P5a, since no P5a row memoizes either value.
   P5e's cases must reach both and kill a mutant reading index 1 and a mutant answering `null` for
   the next checkpoint.
3. **Seams.** `ctx.env.git` and `ctx.env.temp` build every native seam the remaining rows need
   (`WorktreeContent`/`ReviewIo`, `NativeReviewGateStatus { git, temp }`, `with_gp(git, ..)` or a
   `GpCache`). A slice that needs another seam (a canned one for parity) adds a field to
   `NextActionEnv` and a default in `NextActionEnv::new`, so no caller changes.
4. **Shim ops.** Chain the slice's ops after `call_p5a` in `protocol_ops.rs` (its `_ => Ok(None)`),
   wrappers appended to `parity_wrappers.py`; `p5a_decide`, `p5a_evaluate_catalogue` and
   `p5a_context_call` already take any row.
5. **The CLI** needs nothing: `next-action` answers every pair as rows land.

## Parity

Shim ops `protocol.decide`, `protocol.op_next_action`, `protocol.evaluate_catalogue` (the decision and
the `(row, function)` calls reached), `protocol._Context.call` (a sequence of steps over canned
thunks, each reporting its result, refusal or exception and how many times its thunk ran, then
`reached`, `in_call` and `row_id`), `protocol._Context.method` (`base_commit`, `registry`,
`regenerate_implementation_command`), `protocol._CONDITION_FUNCTION_MODULES`, `protocol._gate_blocked`
and `protocol._decision` (`call_p5a` of `protocol_ops.rs`), with the wrappers `p5a_*` of
`parity_wrappers.py` (`repo_root` is `Path(repo_root)`; a raised `ProtocolError` is P2's view; a
canned thunk answers `{"value"}` or raises a P2 exception spec). CLI cases `protocol-p5a-e2e-*` run
`next-action` through the script and the binary.

Cases `protocol-p5a-<family>-<label>`: `decide` (states as arguments; config, markers and registry in
`input/`; the harness `repo` fixture for `basis.head` and the activation events), `op-next-action`,
`evaluate`, `context-call`, `context-method`, `modules`, `gate-blocked`, `decision` and `e2e`. Five
cases are `rust-missing` by design: the boundary (`decide-row-6-unported-next-row`,
`decide-row-6-marker-dangling`, `op-next-action-unported-row-p5e`, `-p5f`, `e2e-unported`); they run
once their row's slice lands.

The domain: `decide` and `op_next_action` take any decoded state with Python's value semantics, with
one refusal by name: a `work_items` that is a list holding an int equal to the id (Python goes on
with an int id; `validate_state` refuses such a state) is `NotImplementedError` outside the domain.
`_Context.call`'s thunks raise Workflow or builtin exceptions (not a `ProtocolError`). No new
divergence.

## Evidence of slice P5a

- **Cases.** The full pre-trim set is 521 (commits "record the full pre-trim parity case set of slice
  P5a", "add the terminal active item case ..." and "add the _decision cases ..."): `decide` 266,
  `context-call` 116, `context-method` 56, `op-next-action` 27, `decision` 16, `evaluate` 14,
  `gate-blocked` 13, `modules` 1, `e2e` 12. Generated by rule (`gen_cases.py`): every pair of the
  catalogue whose chain ends inside the slice (33), row 5 at each of its 12 pairs, row 6 at each of the
  17 pairs where it comes first, one `_Context.call` case per catalogue row (every declared function,
  each declared class, an undeclared Workflow class, a builtin, an undeclared function, `memo_value`
  probes), every refusal of `decide`, and value-level near misses of the work item id, the identity
  (case, truncation, trailing newline, padding, wrong type, another item's), the `gv` and the phase
  (case, padding, trailing newline, lookalikes, prefix, `""`, wrong types) and the config's default.
  `trim.py` keeps 504: 499 PASS and 5 SKIP; the four P8 cases that reach `next-action` now run (PASS).
- **Arcs.** `arcs.py` (`sys.monitoring` over the 28 ported functions and their nested code): 534 arcs
  in the full set, the same 534 in the kept set. Three more are reached only by the `rust-missing`
  cases: row 6's `return None` (the unit test above covers it) and a condition call raising
  `MissingRequiredBundleFileError` in a later row.
- **Mutants.** 84 Rust mutants (`mutants.py`): the memo (bypassed, key ignored, builtins memoized,
  errors not memoized), the declared classes (any row's, prefix, last entry first, an undeclared call
  allowed), `reached`, `in_call`, the refusal mapping, the catalogue walk (row order reversed, no-item
  test inverted, a refusal skipped, `row_id` not updated, rows 1 and 1b swapped), `decide`'s checks
  and their order, the snapshot and the decision, the rows' conditions and texts, the CLI arguments,
  and 12 value-level ones (`val-*`: the `gv`, the phase and the identity compared trimmed,
  case-folded, by prefix, a trailing newline dropped, an int `gv`, a fullwidth letter folded). The full
  set kills 79 and the kept set the same 79 (from the per-case kill lists). The five survivors are
  equivalent: `class-prefix` (no class of the exception tables shares a declared class's stem),
  `kind-last-entry` (no row declares one class under two entries of one function), `registry-path-
  plain-join` (`load_json` normalises the path it opens and prints), `val-member-unhashed` (the rows
  hash only a validated config's default and a phase and `gv` that `decide` has already checked) and
  `row-1-config-unmemoized-key` (no reader looks `load_config` up by key).
- **Boundary mutants.** The parity cases cannot see a mutant that changes what happens past a P5a
  row, since every such case is `rust-missing`. `mutants.py`'s class `B` holds six: row 6 blocking
  with no marker at one phase or at every phase, a pending row (all of them, or every one but 7a)
  skipped or answering a made-up match, and a pending row naming the wrong slice. Each kills no
  parity case; `tests/protocol_next_boundary.rs` kills all six and `every_pending_row_names_its_slice`
  the four pending-row ones.
- **Differential fuzz.** 20,000 inputs per family, seed 20261206, Python in process against the shim:
  `decide` (random states, configs, markers, ids and identities; 6,127 decisions, 10,699 protocol
  refusals, the rest exceptions; 1,600 inputs stopped at a later slice's row, none where Python decided
  at a P5a row), `context` and `method`: 0 mismatches.
  The oracle is exact: the Python side runs with every `PENDING_ROWS` row patched to raise the
  registry's `NotImplementedError`, and every Rust frame must equal that frame byte for byte; when
  Rust answers JSON, the unpatched Python must give the same frame too. Rerun with it: `decide`
  20,000 inputs at seed 20261209 (1,576 past the boundary, where the patched Python's
  `NotImplementedError` is the expected frame) and 4,000 per family at seed 20261208: 0 mismatches.
- **Python test classes.** `TestNoItemRows`, `TestFixedRows` (its P5a rows), `TestRaisingConditions`'
  mechanism and `TestStaleDecision` are mirrored by the cases; `TestDeclaredCalls`,
  `TestNeverWrites` (its `next-action` half, at rows 3, 6 and 7 and with no item) and
  `TestUnaware1_1Consumer`'s legacy test are `tests/protocol_next.rs`. Waiting: the `reconcile` half of
  `TestNeverWrites` and its `REVISING_PLAN` state (P6, P5b-2), `TestUnawareConsumer` (rows 14a, 38d,
  38e, 38h: P5c, P5f; its row 14a part is slice P5c's, below), `TestUnaware1_1Consumer`'s row 38c
  test (P5f).

## Rerunning the evidence of slice P5a

The tools are in `rust/parity/tools/protocol_p5a/` and read the frozen `scripts/` (the parity oracle). Run
each under the D-013 memory cap with `TMPDIR` and every output outside the repository; record with
`TMPDIR` unset.

- `gen_cases.py WT OUTDIR` writes the full set (521 cases), then `parity.py record OUTDIR`;
  `trim.py CASESDIR ARCS.json MUT.json OUT.json` writes the ids to keep.
- `arcs.py CASESDIR OUT.json` traces the function cases (534 arcs).
- `run_mutants.py CASESDIR WORKDIR OUT.json [mutant ...]` copies `rust/`, `scripts/`, the
  `protocol-p5a-*` cases and the four P8 `next-action` cases to WORKDIR (outside the checkout, refused
  otherwise), applies each mutant in turn, rebuilds the shim and the CLI and runs `parity.py check`; a
  SKIP is never a kill. 79 of 84 killed. For the class `B` it also runs the boundary tests (a kill
  `test:<name>`): 6 of 6 killed, by the tests only.
- `boundary_table.py [--check]` regenerates the table of `tests/protocol_next_boundary.rs` in place
  (or exits 1 when it is stale); rerun it whenever `PENDING_ROWS` changes.
- `fuzz.py FAMILY N SEED` (FAMILY `decide`, `context`, `method`; N at most 20,000; seed 20261206)
  needs the debug shim; wrap it in `timeout`.
