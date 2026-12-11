# Slice P9a: the reconcile cases after P5f, and the pending rows retired

Slice P9a adds parity cases for the `reconcile` scenarios that slice P6 left for after P5f
(slice P6, "Done after P5f"). It also retires the pending-row machinery and removes stale
comments. Rust behaviour does not change: the Rust diff deletes `PENDING_ROWS` and edits comments
and tests only.

## The pending rows retired

Every catalogue row has been ported since slice P5f, so the registry's pending table is gone:

- `protocol_rows.rs`: `PENDING_ROWS` and `row_predicate`'s slice lookup are deleted. The engine
  asks only for catalogue rows. An id outside the catalogue is still
  `NotImplementedError: workflow_protocol._row_<id> is not ported (step 6, slice unknown)`
  (`a_row_outside_the_catalogue_names_no_slice`). `every_row_is_ported_exactly_once` replaces
  `every_row_is_ported_or_pending_exactly_once`. `every_pending_row_names_its_slice` and its D-023
  slice map are deleted.
- `tests/protocol_next_boundary.rs` keeps its table of all 60 pairs, with clean guards and with a
  `REJECTED` marker. The table is now the frozen Python's own walk with nothing patched. The test
  is `every_pair_answers_as_the_frozen_python_walk`. `protocol_p5a/boundary_table.py` drops the
  patch and records any exception's text; `--check` passes with the table unchanged.
- The P6 oracle `pending_rows()` and its `PENDING` table are deleted (`protocol_p6/common.py`).
  The P6 generator no longer skips pairs: it emits every pair, and every case it emitted before
  is byte-identical (`case.json` and `input/`). It adds 63 pair cases at the pairs whose walk
  reached a pending row when P6 was generated: the clean `REVISING_PLAN`, `APPLYING_REVIEW_FEEDBACK`
  and external-review pairs, and every `AWAITING_FUNCTIONAL_REVIEW` and `MILESTONE_COMPLETE` pair.
  These cases are committed under their P6 ids.
- The fuzzers of slices P5a, P5b-2, P5c, P5d, P5e, P5f, P6 and P8 drop their pending patches and
  their second comparison with the unpatched Python. The oracle is the frozen Python, unpatched.
  P8's fuzz compares every input; no input is skipped as not ported.
- The `mutants.py` files of earlier slices keep their registry mutants (`bnd-*`). Those name text
  of `PENDING_ROWS` as it was at the slice's own revision, and are rerun only from that revision.

Comments only: the gate-status section header in `gate_policy_evidence_git.rs`, the `TODO(step 5g)`
of `pure_state/acceptance.rs` (its caller `apply_acceptance_satisfaction` passes
`protocol_constants::WORKFLOW_RELEASE`), the "not ported" paragraph of
`pure_state/review_bundles.rs`, and the pending-row sentences of `protocol_cli.rs` and
`protocol_next.rs`.

## Parity

`rust/parity/tools/protocol_p9a/gen_cases.py` builds each scenario from a pair of trees: the
state before an action, and the state after the action or its writer sequence. It takes the frozen
Python's `next-action` decision on the before tree, reconciles it on the after tree, and holds the
answer to the class, the next row and the leading invalid reasons. For a writer scenario of a thin
state it uses slice P6's `decision()` instead. It writes `op` (`op_reconcile` with the decision
file, a function case) and `cli` (`reconcile --decision`) for each scenario. For each distinct
before tree it also writes `next` (`op_next_action`), the decision itself. The trees are the
repository fixtures of slices P5c, P5e and P5f, built by their `fixture.py`, and P5d's `"1"`
plan-review tree (`protocol_p9a/p5d_plan.py`). No bundle generator runs. The cases use the existing
shim ops (`protocol.op_reconcile`, `protocol.op_next_action`) and the protocol CLI, with no new op
or wrapper.

| Python test | scenarios (each at `"1"`, `"2.1"`, `"2.2"` unless named) |
|---|---|
| P6's to-do: `functional.prepare` (row 37) at `AWAITING_FUNCTIONAL_REVIEW` | unchanged: `no_progress` (37); the checklist committed: `gate_reached` (38e), with the acceptance gate human `gate_reached` (39); the flow and a green fact: `no_progress` (38h, a validation row); a failed flow: `no_progress` (38i); to `MILESTONE_COMPLETE` and to `FIXING_FUNCTIONAL_FINDINGS`: `invalid`, `illegal_edge` (next 40, 2) |
| P6's to-do: the milestone-complete next decision | `acceptance.satisfy` (38h) to `MILESTONE_COMPLETE`: `progress`, next 40; with a reported fact, or a stored red fact: `progress`, next 38d; to `FIXING_FUNCTIONAL_FINDINGS`: `invalid`, `illegal_edge` |
| `TestNewActionEdgesAndReconcile`: the acceptance refusal classes | 38h, then pending checks stored: `gate_reached` (38f); the toggle turned human: `gate_reached` (39); a red fact stored: `no_progress` (38d) |
| `test_forge_unavailable_stays_38h_and_is_no_progress` | 38h unchanged: `no_progress` (38h) |
| `test_pr_apply_review_at_a_completed_item_reconciles_through_the_unchanged_edge` | 38d at `MILESTONE_COMPLETE` with `--work-item`: unchanged `no_progress`; the reopen to `AWAITING_FUNCTIONAL_REVIEW` (with and without `--work-item`): `progress`; to `FIXING_FUNCTIONAL_FINDINGS`: `invalid`; 38d at `AWAITING_FUNCTIONAL_REVIEW` unchanged: `no_progress` |
| `test_a_validation_decision_reconciles_and_a_refusal_is_the_unchanged_edge`, `test_a_refusal_after_the_toggle_turned_human_is_gate_reached` | 14a (`"2.1"`, `"2.2"`, default policy) unchanged: `no_progress` (14a); the plan gate turned human: `gate_reached` (15) |
| `test_an_illegal_edge_and_milestone_complete_are_invalid` | row 12 (`"2.1"`, `"2.2"`), then the phase edited to `IMPLEMENTING` or to `MILESTONE_COMPLETE` (active pointer cleared): `invalid`, `illegal_edge`, next 22 or 40 |
| `test_a_v1_plan_apply_needs_its_revision_advance` | `"1"`, a current REVISE (row 18): unchanged `no_progress`; the plan revision advanced and the bundle regenerated: `gate_reached` (20); the revision advanced only: `progress` (18); the bundle regenerated only: `gate_reached` (20); unchanged with the snapshot's `plan_revision` absent, `null`, `true` or `"0"`: `no_progress`, `false` or 0: `progress` (an `int` or a `bool` is compared, and the item's is 1) |
| `TestWriterSequencesEndOnLegalEdges.test_plan_rows` (`"2.1"`, `"2.2"`) | `plan.author` (7) to the bound publication: `progress` (12), unchanged `no_progress`; `record_local_plan_review` APPROVE: `gate_reached` (14), REVISE: `progress` (9) |
| `TestWriterSequencesEndOnLegalEdges.test_implementation_rows` | row 23 (`"2.1"`, `"2.2"`): `transition_checkpoint_in_progress` `no_progress` (23); `complete_checkpoint` without its trailer commit `invalid`, `checkpoint_completion_unproven`; with it `progress` (24); row 24 then `record_bundle_generation`: `progress` (30a at `"2.1"`, 25b at `"2.2"`), unchanged `no_progress`; row 26 (`"2.2"`) then `record_local_implementation_review` APPROVE `gate_reached` (28), REVISE `progress` (35a); row 36 then the post-fix generation record: `progress`, unchanged `no_progress`, unchanged with the snapshot's `implementation_revision` absent, `null`, `false` or 0: `progress` (a falsy revision counts as 0); rows 31 and 32 (`"1"`, `"2.1"`) then `enter_applying_review_feedback`: `progress` (35a), and at `"2.1"` with the after item's version `"2.2"`: `invalid`, `illegal_edge` (the edge is judged at the after item's version) |
| `test_a_v1_plan_apply_stays_at_its_phase` | rows 17 and 18 (`"1"`, thin state) then `publish_plan_revision`: `progress` (16a) |

Two scenarios repeat P6's `gate-row-11-same-phase` and `gate-row-29-same-phase` with the
decision file under `.ai-review/`: row 12's decision, then a BLOCK verdict (`gate_reached`, 11),
and row 28a's decision on the all-human tree (`gate_reached`, 29), so the CLI holds those gates too.

The decision file of the `op` and `cli` cases is `.ai-review/decision.json`, in the directory
the fixtures ignore. The generator checks the answer by running `op_reconcile` with that file in
the tree, as the case runs it. An untracked file elsewhere is part of the plan-stage content id,
so a bound publication would read as not bound. The CLI twins of some of P6's wiring cases keep
their `d.json` at the root, so they answer differently from their function twins:
`protocol-p6-cli-gate-row-11-*`, `-14-*`, `-15-*` and `protocol-p6-cli-recorded-stage-plan-progress`
answer with `plan_review_not_bound` (next row 5), and `protocol-p6-cli-gate-row-29-*` answer
`no_progress` and `progress`, the next decision row 29 blocked by `condition_refused` (the
`UnclassifiedPathError` of `d.json` at the implementation stage). Python and Rust agree on each, so those cases are
unchanged; P9a's scenarios hold both twins to the same answer.

Checkpoint C1's deliverable in the row 23 and 24 trees is `c1.txt`. The artifact declaration
excludes it at the plan stage and protects it at the implementation stage, as
`seed_bundle_item` classifies `impl.txt`.

## Divergences

P9a adds no Rust JSON reader: the Rust diff adds no call that parses JSON. The decision files of
`functional.prepare`, `acceptance.satisfy` and `pr.apply_review` are new to the reconcile cases,
and slice P6 pinned the decision-file reader with `plan.author` decisions. So the first read of
each new decision is pinned: a well-formed decision with one more key holding `1.5`
(`DIV-FLOAT`), a lone surrogate escape (`DIV-LONE-SURROGATE`) or an object nested 3,000 levels
(`DIV-NESTING`). Python reconciles each file. The Rust reader refuses it as the
`invalid_request` of an unreadable decision file. These are nine `*-divergence` cases, listed
in `rust/parity/defects.toml` with an `expected-rust/` recording each. The pins are `op` cases at
`"2.2"` only. That is enough: `read_decision` is one read site whatever the action, and the CLI
reads the file through it, so they pin the new families' first read without a new read site.

## Evidence of slice P9a

The generator writes 285 cases: 126 scenarios, each an `op` and a `cli` case; 24 `next`
decisions; nine pins. The P6 generator adds the 63 pair cases, for 348 in all. Every case passes
live and recorded parity; the nine pins are `DIVERGED`. The trim keeps 335: 272 of P9a and the 63
pairs.

What the trim keeps:
- every `op`, `cli`, pin and pair case;
- of the `next` cases, the first of each (scenario group, row, disposition, reason code), then any
  case the measured arcs or a mutant witness needs.

The snapshot-revision variants (`absent`, `null`, `false`, `int-0`, `true`, `str-0`) are `op` and
`cli` cases, so the trim keeps them whole. The full and kept sets reach the same 570 Python arcs
(208 branches, 352 lines, 10 raise sites). They are measured over reconcile, the `next-action`
engine and every row predicate (`arcs.py`).

`mutants.py` holds 24 mutants of the paths these cases decide.

Reconcile's wiring:
- the illegal-edge check;
- the gate test: human only, external only, after the progress test;
- invalid reasons ignored, the phase change ignored, the decision's own disposition used;
- the checkpoint proof skipped;
- the next decision of the active item instead of the decided one.

Value-level:
- an equal plan or implementation revision counted as advanced;
- the v1 plan proof keyed to `"2.1"`;
- the implementation proof's default of a falsy snapshot revision taken as 1;
- a `bool` plan revision before no longer compared as an `int`;
- the `acceptance.satisfy` edge to `MILESTONE_COMPLETE` dropped, and an edge of it to
  `FIXING_FUNCTIONAL_FINDINGS` added;
- `pr.apply_review`'s reopen edge dropped;
- version `"1"` dropped from the completed item's unchanged edge;
- `"2.2"` added to `implementation.apply_review`'s entry edge;
- a padded version on `functional.prepare`'s edge, and an edge of it to `MILESTONE_COMPLETE`;
- `functional.prepare`'s allowed results narrowed to `no_progress` or widened by `progress` (the
  rendered decision carries them);
- row 38d needing both pull-request facts.

Four of these came from the cross-review of PR #394:
- `rc-impl-proof-default-1`;
- `e-acceptance-to-fixing`;
- `e-impl-apply-21-entry-v22`;
- the bool plan-revision one, added with them.

All 24 are killed on the full set and on the kept set. The kept kill set is the full kill set
restricted to the kept ids, and no mutant loses its last witness.

One mutant is equivalent (`EQUIVALENT`): P6's `wiring-allowed-all`, where the classifier is given
every class as allowed. It survives, for these reasons:
- only `functional.prepare` and `implementation.checkpoint` restrict their allowed results;
- `functional.prepare`'s one edge stays at `AWAITING_FUNCTIONAL_REVIEW` with no proof, so a class
  outside its set needs a phase change, which is an illegal edge whose reason comes first;
- `implementation.checkpoint`'s edges end where no row is a gate.

The exact-oracle fuzz (`fuzz.py`, four workers, seeds 20261211 to 20261214) compared 20,000 inputs
with zero mismatches. About half pass the decision in process (`reconcile`). The other half go
through the decision file (`op_reconcile`) in one of these forms: indented, compact, CRLF, the
next-action envelope, a BOM, or trailing data. The file reader itself is also covered by P6's
reader cases and fuzz. The outcomes were:
- 7,066 request refusals (a gate or blocked decision, an unreadable file, or a mismatched
  `--work-item`);
- 6,874 `invalid`;
- 3,882 `no_progress`;
- 1,116 `progress`;
- 1,062 `gate_reached`.

The kept cases add 14.1 MB (apparent size) under `rust/parity/cases`, 29.3 MB on disk. Measured
with `--jobs 4`, they add 47 case-seconds to `both` and 18 to `check`. Over CI's two shards that
is well under a minute of wall time a shard, far inside the 120-minute job timeout.
`boundary_table.py --check` passes.

## Rerunning the evidence of slice P9a

Set `TMPDIR` to a scratch directory on disk, build the workspace binaries with
`CARGO_BUILD_JOBS=4 cargo build --locked --workspace --bins` from `rust/`, and run from the
repository root with `PARITY_RUST_TARGET` naming that build's `debug` directory.

```sh
T=rust/parity/tools/protocol_p9a
python3 $T/gen_cases.py "$S/full"
python3 rust/parity/tools/protocol_p6/gen_cases.py "$S/p6"   # its pair-* ids not in rust/parity/cases are the 63
python3 rust/parity/parity.py record "$S/full" --jobs 8
for c in "$S"/full/*-divergence; do python3 rust/parity/parity.py record-rust "$c"; done
# copy the 63 pair cases of $S/p6 (recorded) and every case of $S/full into $S/corpus
python3 rust/parity/parity.py both "$S/corpus" --jobs 8 --require-rust
python3 $T/arcs.py "$S/corpus" "$S/arcs.json" --prefix protocol-p9a- --prefix protocol-p6-reconcile-pair-
python3 $T/run_mutants.py "$S/corpus" "$S/mut" "$S/mutants.json"
python3 $T/trim.py "$S/corpus" "$S/arcs.json" "$S/mutants.json" "$S/kept.txt"
python3 $T/arcs.py "$S/corpus" "$S/arcs-kept.json" --kept "$S/kept.txt" --prefix protocol-p9a- --prefix protocol-p6-reconcile-pair-
python3 $T/run_mutants.py "$S/corpus" "$S/mut" "$S/mutants-kept.json" --kept "$S/kept.txt"
python3 $T/run_mutants.py "$S/corpus" "$S/mut" "$S/equivalent.json" --equivalent --kept "$S/kept.txt"
timeout 3000 python3 $T/fuzz.py 20000 20261211
python3 rust/parity/tools/protocol_p5a/boundary_table.py --check
```

The cases are recorded with `TMPDIR` set, so `meta.json` holds no temporary root. The
recorded `expected/files/` trees hold `.ai-review/` files that a fixture's own `.gitignore`
ignores, so they are committed with `git add -f` (`test_tracked.py`).
