# Slice P9d: the automatic and mixed histories, and the deferred writer halves

No Rust code. The slice records, step by step and with slice P9c's recorder
(`rust/parity/tools/protocol_p9/record.py`, unchanged), the automatic and mixed lifecycle tests of
`scripts/workflow_protocol_test.py` (Workflow 2.29.22), the write halves of
`TestTriggerAndRemedyRuns`, and the writer halves that slices P5b-2, P5c and P5d left to slice P9.
Every protocol call a test makes becomes a function case of a shim op that already exists
(`p5a_op_next_action`, `p6_op_reconcile`, `protocol_op_record_external_result`), plus a thin
command-line chain per history. No shim op, wrapper or harness change. The tools are in
`rust/parity/tools/protocol_p9d/`; they reuse P9c's case builders, mutant list, oracle and trim
(loaded by path, so neither directory imports the other's modules by name).

## The recorder, and its extension for the writer halves

The tests run unchanged under `record.run_history`, with their own assertions. Three points of
slice P9c's API carry this slice:
- **A per-step clock.** `build_fixtures.py` records with `clock(n) = 2026-05-06T07:MM:SSZ`, step
  n's own value: each `record-external-result` step writes its own stamps, keeps the value as
  `now`, and its case passes it. The 22 write steps carry 18 distinct values (four aliases share
  their first step's). The satisfy writers (`build_policy_approval_record`,
  `satisfy_acceptance_gate`, `begin_pr_review`, `mark_pr_key_applied`,
  `mark_technical_approval_stale`) take the drivers' `tick()` or the tests' fixed strings. Two
  recordings give byte-identical `fixtures.json` files (`cmp`).
- **The forge double and `origin`.** `_AutoLifecycle`'s `pr` script is recorded with every step,
  and the label of a step whose forge is not the default names it (`pending`,
  `changes-requested`). `seed_lifecycle` adds `origin`, so the write steps carry the harness
  `setup` that adds it.
- **Shared starts.** `dedup` folds `autoreopen`'s first 46 calls onto `auto`, and 31 of
  `autoadd`'s; `sighead` and `sigfail` run `autoadd` up to its `decision-only` near miss and fold
  their first 48 calls each onto `auto` and `autoadd`, so each adds one step.

`histories.writer_snaps` is this slice's extension, in its own module (`record.py` is not
edited). It uses only `Session.snap` and `Session.listener`, and patches inside a context manager.
It wraps the writers a test calls: the test module's `mutate`, `write_feedback`,
`write_policy_file` and `commit_policy_file`; the harness's `commit_state`, the two bundle
generators, `publish_and_bind_plan_bundle` and `ScratchRepo.commit`; `gpt.record_local` and
`gpt.ingest`; and `begin_pr_review`, `satisfy_acceptance_gate`, `state_transaction`,
`adopt_gate_policy` and `commit_gate_policy_floor` of `workflow_state`. When the repository's
last plain `next-action` decision is automatic or validation, every outermost writer call that
returns is followed by a `next-action` step and a `reconcile` step of that decision at the state
the writer left (labelled `w-<writer>`). A writer called inside another writer, or inside a
protocol call, takes no step; a writer that raises takes none either.

One fault of `record.py` was found and worked around, not changed: `Session.snap` and
`Session.after` take `repo.root` from their argument, and a `pathlib.Path` has its own `.root`
(`"/"`). A writer whose first argument is a path (`state_transaction(repo.root, ...)`) would be
snapped at `/`. `writer_snaps` resolves the root itself and passes `snap` a string.

## Scope: the histories

| history | source (test file lines) | calls | unique | cases full / kept |
|---|---|---|---|---|
| `auto` | `TestAutomaticLifecycle.test_the_item_is_planned_implemented_and_accepted_with_no_person` (6615, through `accepted` 6561 and `_AutoLifecycle` 6334): `plan.satisfy`, `implementation.satisfy`, the acceptance refused while CI is pending, the reported fact, 38d's own query, `acceptance.satisfy` | 46 | 44 | 44 / 32 |
| `autoreopen` | `test_a_changes_requested_fact_reopens_the_item_and_it_completes_again` (6645): the reopen, `/apply-pr-review` (`begin_pr_review`, `mark_technical_approval_stale`, `mark_pr_key_applied`, the post-fix generation), re-review, re-validation, the second completion | 78 | 29 | 29 / 23 |
| `mixplan` | `TestMixedLifecycle`, plan gate human (6709) | 38 | 34 | 34 / 25 |
| `mixaccept` | acceptance gate human (6735) | 32 | 32 | 32 / 23 |
| `mixtech` | technical gate human (6755) | 25 | 25 | 25 / 18 |
| `trquery` | `TestTriggerAndRemedyRuns` (5081): any successful query clears the trigger, both phases (5103) | 16 | 12 | 12 / 8 |
| `trgh` | `gh` unavailable stores nothing (5122) | 4 | 2 | 2 / 2 |
| `trtoggle` | the toggle remedy of 14b (5145) | 2 | 2 | 2 / 2 |
| `tradopt` | an adoption at 14b stales the bundle (5155) | 4 | 3 | 3 / 3 |
| `trwithdraw` | the withdrawal remedy of 14b through both stages (5172) | 9 | 7 | 7 / 7 |
| `trfloor` | a pending floor, then its commit (5190) | 3 | 3 | 3 / 3 |
| `rpapply` | `TestRevisingPlanRows` (1491): a recorded REVISE applied whatever its bundle fields say (1510, `apply_sequence` 1494) | 6 | 6 | 6 / 1 |
| `rpwrapper` | after a wrapper-only regeneration (1530) | 1 | 1 | 1 / 1 |
| `rpwithdraw` | an unrecorded REVISE then a withdrawal (1658) | 2 | 2 | 2 / 1 |
| `v1block` | `TestImplementationReviewRowsV1` (1959): a current BLOCK, then `pin_then_post_fix` (1965) at `"1"` and `"2.1"` (1998) | 24 | 22 | 22 / 13 |
| `v1applied` | an applied REVISE with a reachable gate (2032) | 1 | 1 | 1 / 1 |
| `applying` | `TestApplyingRows` (2056): content-bound REVISE variants, `apply_sequence` (2059), the applier's commit (2070) | 8 | 6 | 6 / 3 |
| `routeplan` | `TestIngestToApplyRouting.test_plan_stage` (3325) | 12 | 12 | 12 / 4 |
| `routeimpl` | `test_implementation_stage` (3356) | 5 | 5 | 5 / 2 |
| `polsat` | `test_2_7_0_reads_every_simulated_state_and_refuses_the_new_basis` (5989), its current side (below) | 4 | 3 | 3 / 3 |
| `autoadd` | P9d's additions on `auto` (below) | 57 | 26 | 26 / 23 |
| `sighead` | `autoadd` to `decision-only`, then `reviewed-head-only` (below) | 49 | 1 | 1 / 1 |
| `sigfail` | `autoadd` to `decision-only`, then `failing-only` (below) | 49 | 1 | 1 / 1 |

There are 475 calls, 279 unique steps and 279 function cases. The command-line chain adds 69
cases (every fifth unique `next-action` and `reconcile` step of each history, and its first
`record-external-result`, with the `workflow-release` and `utc-now` normalizers, as slice P9c).
The 10 pins below bring the full set to 358.

The writer halves record what each writer leaves. `v1block`'s `pin_then_post_fix` gives, for row
31's `implementation.apply_review` at both versions: `no_progress` after the pin, `progress` after
`enter_applying_review_feedback`, its commit and the fix, and `gate_reached` (row 35) after the
post-fix generation. `applying`'s applier commit is `no_progress` for row 36. `trquery`'s
`begin_pr_review` is `gate_reached` (next 38f, after a `state: none` answer) or `no_progress`
(next 38h, or row 40 at `MILESTONE_COMPLETE`). `trwithdraw`'s
publication is `progress` for row 9's `plan.author`, and the local review and the ingest that
follow it are `invalid` for that decision (the item has moved past the edge). `trfloor`'s floor
commit is `no_progress` for row 14a (it moves HEAD past the open bundle: row 16 is next). `polsat`'s `state_transaction` is `progress` for 14a.

`polsat`: the 2.7.0 module is not available from `scripts/` (slice P9b), so the release
comparison stays Python-only. Its current side is recorded: at the manual plan stage with the
external APPROVE ingested, `next-action` is row 14a (`plan.satisfy`); after `/satisfy-gate
plan`'s record written by `state_transaction` (the `POLICY_SATISFIED` basis 2.7.0 refuses), it is
row 22 `plan_approval_commit_unreachable` (exit 0: the current release reads its own state), and
`reconcile` of 14a is `progress`.

P9d's additions (`autoadd`) are states the Python tests do not build. Each is a value-level near
miss on the automatic run, taken on the state of the moment and undone, for a mutant no test state
kills:
- `feedback-other-bundle` (14a): the external verdict file names another bundle; 14b. Kills
  `gr-bound-bundle-ignored`.
- `proof-last-completed-null` (23, after CP1's writer): `no_progress`. Kills
  `rc-proof-last-completed-ignored`.
- `report-before-query` (38h, nothing queried): 38d `pr_query_due`. Kills
  `tr-no-stored-fact-no-query`.
- `approval-stale` (38h, `mark_technical_approval_stale` alone): 38i. Kills
  `ac-approval-current-always`.
- `failed-flow`, `failed-flow-queried`, `failed-flow-same-report` (38h): a failed flow reported,
  then the Workflow's own query (`query_and_store_pr_fact`), then the same fact reported again
  (newer, the same signature): 38i each time. Kill `ac-met-any`, `ac-non-pr-functional-dropped`
  and `tr-signature-ignored`.
- `decision-only` (40): a report that differs from the stored fact only by its review decision:
  38d `pr_query_due`. Kills `fs-decision-dropped`.
- after the reopen (38d `pr_review_actionable`): `key-applied` (`mark_pr_key_applied` alone: the
  key is no longer actionable, the standing objection remains, 38i; kills `ak-applied-ignored` and
  `ap-objection-changes-case`), `review-id-only` (a report differing only by its review id: 38d
  `pr_query_due`; kills `fs-review-id-dropped`), `same-fact` (the stored fact reported again:
  `pr_review_actionable`).

`sighead` and `sigfail` (`histories.signature_additions`) add two near misses of the 38d
signature (`_fact_signature`, 1745) on the completed item (40): a reported fact equal to the
stored one in every field of the signature but one, so the Workflow's own query is due (38d
`pr_query_due`):
- `reviewed-head-only`: its `reviewed_head` names the base commit. Kills `fs-reviewed-dropped`.
- `failing-only`: one more name (`lint`) in `checks.failing`, `checks.state` unchanged. Kills
  `fs-failing-dropped`.

A forge payload cannot build either (`workflow_forge._derive`: `reviewed_head` comes only with a
review decision, a failing check only with a `failure` state), so each takes `autoadd`'s
`decision-only` report (the same `record-external-result` step, deduplicated) and edits the
`pr_reported` slot by hand to the stored fact's signature fields plus the one field. The shape
validator (`_fact_errors`) holds no field to another, so Python reads the state and answers
through the same wrappers. Each also has its command-line case.

Not mirrored, and why:
- **The guard sequences and the parts of the tests that are not protocol output.** These stay in
  Python, as in slice P9c: `apply_sequence` of `TestRevisingPlanRows` and `TestApplyingRows`
  (the binding the commands' step 1 computes; the states it runs at are recorded), the
  `COMMAND_GUARDS` a launch runs, the forge double's `forge_calls`, `owner_calls`, `begun`,
  `refusals`, `acceptances` and `satisfied`, the approval records' own validators
  (`validate_approval_record`, `acceptance_satisfaction_errors`), and the trace equalities, which
  each recording asserts by running the test.
- **The release comparison** of `test_2_7_0...` (the 2.7.0 module's refusal): Python against
  older Python, as slice P9b says.
- The other tests of `TestApplyingRows` and `TestImplementationReviewRowsV1` drive no writer after
  a decision: their decisions are slice P5d's cases.
- **The states between two wrapped writers.** `writer_snaps` wraps the writers `writers()` lists.
  A test's own `h.git` commits (for example `trwithdraw`'s "revise the plan" commit, test line
  5181) and its direct `write_text` edits are not wrapped, so the state each leaves is not
  snapped on its own; the next wrapped writer or protocol call records the state that follows.
  This is coverage not taken, not a state hidden from a comparison.

## Divergences

P9d adds no Rust JSON reader. Its diff holds no Rust file:

```
$ git diff --name-only origin/main HEAD -- '*.rs' 'rust/Cargo.*' rust/codegen | wc -l
0
$ git diff --name-only origin/main HEAD -- rust/crates
rust/crates/workflow-core/docs/PROTOCOL.md
```

`evidence.py trace` lists every JSON document the frozen Python decodes over the corpus, by file
family, reader and operation. Against slice P9c's corpus the only new (operation, reader) pairs
are the gate-policy history's read of the committed state blobs (`workflow_gate_policy._parse_gp`)
at `next-action` and at `reconcile`. The complete list of families these histories reach, and
where each is pinned:
- the state, the registry, the artifact declarations, the requirements mapping and
  `GATE_POLICY.json` (working tree and committed versions): slices P5c, P5e, P5f, P5b-2, P5d and
  P9b at `next-action`, read by `reconcile` through the same readers;
- `WORKFLOW_CONFIG.json` at all three operations: slice P9c;
- the decision file: slice P6 (and P9a's decision families);
- the evidence input and the forge `raw` at `record-external-result`: slices P2, P7 and FG;
- `BASELINE.json`: step 2b-ii;
- the history's committed state blobs (`_parse_gp`): the float at `next-action` by slices P5c and
  P5f (`protocol-p5c-decide-policy-history-state-float-divergence`), and **here**: the float, the
  lone surrogate and the nesting at `reconcile`, and the lone surrogate and the nesting at
  `next-action`.

The list is complete. The pins edit `trfloor`'s floor commit (HEAD), whose state blob holds
`gate_policy_floor`, with one more key `"x"`, and keep the working-tree state as it was, so only
the history read sees the value. Python reads it and decides as the step did; the Rust reader
refuses it (`ValueError`: an exception frame at the function, `internal_error` with exit 1 at the
command line), so Rust fails closed. Eight pins, each with `expected-rust/`:
- `DIV-FLOAT` (4): `protocol-p9d-pin-{next,reconcile}-history-state-float-divergence` and the CLI
  forms `protocol-p9d-pin-cli-{next,reconcile}-history-state-float-divergence`;
- `DIV-LONE-SURROGATE` (2): `protocol-p9d-pin-{next,reconcile}-history-state-lone-surrogate-divergence`;
- `DIV-NESTING` (2): `protocol-p9d-pin-{next,reconcile}-history-state-nesting-1001-levels-divergence`.

The agreeing neighbours pass: `protocol-p9d-pin-{next,reconcile}-history-state-nesting-128-levels`
(the key is neither hashed nor returned).

## Evidence of slice P9d

- **Cases.** The full pre-trim set is 358 (279 history steps, 69 CLI cases and 10 pins): the 354
  of the commit "record the full pre-trim parity case set of slice P9d (354 cases)" and the four
  of `sighead` and `sigfail`. `trim.py` keeps 279.
  - By rule (183): every pin, CLI case, `reconcile` and `record-external-result`, and every label
    with a value-level token (slice P9c's list, the verdict and forge states included).
  - By decision (93): the first `next-action` case of each (row, disposition, reason code) per
    history.
  - For the arcs (2) and as a mutant witness (1: `autoadd`'s `decision-only`, for
    `fs-decision-dropped`).

  Kept by family: `auto` 32, `autoreopen` 23, `autoadd` 23, `mixplan` 25, `mixaccept` 23,
  `mixtech` 18, `v1block` 13, `trquery` 8, `trwithdraw` 7, `routeplan` 4, `applying` 3,
  `tradopt` 3, `trfloor` 3, `polsat` 3, `routeimpl` 2, `trgh` 2, `trtoggle` 2, `rpapply` 1,
  `rpwithdraw` 1, `rpwrapper` 1, `v1applied` 1, `sighead` 1, `sigfail` 1, `cli` 69, `pin` 10.
  Under `parity.py check` and `both`: 271 PASS and 8 DIVERGED (the pins). The decisions reached
  are rows 1, 7a, 8, 9, 12, 14, 14a, 14b, 15, 16, 22, 23, 24, 26, 28, 28a, 28b, 29, 30, 31, 35,
  36, 37, 38d (`pr_query_due` and `pr_review_actionable`), 38e, 38f, 38h, 38i, 39 and 40 (31
  (row, reason code) pairs). `reconcile` reaches `progress`, `gate_reached`, `no_progress` and
  `invalid`, and `record-external-result` records both stages' `APPROVE`, functional evidence and
  pull-request facts. The 275 cases of the first round are unchanged byte for byte; the four of
  `sighead` and `sigfail` were recorded on their own.

  Each `expected/meta.json` keeps the `/tmp` root `parity.py record` writes: the cases are
  recorded with `TMPDIR` unset, the project's rule, and the harness keeps that root by design.
- **Size and time.** The 279 kept cases add 84 MB under `rust/parity/cases` on disk (`du`; 53 MB
  of file content; `sighead` and `sigfail` add 1.6 MB of it); the full set was 106 MB. On a
  4-core machine with `--jobs 4`, `check` and `both` over the first 275 took 13.7 s and 28.1 s. A
  random sample of 1,190 other cases takes 10.5 s and 58.8 s, so a P9d case costs about 5.6 times
  an average case at `check` and 2.1 times at `both`. That projects to under a minute and a half
  added over both CI shards, well under a minute a shard, against the 55-to-58-minute baseline and
  the 120-minute timeout.
- **Arcs.** `evidence.py arcs` (slice P9c's scope) finds 2,746 arcs (1,641 line, 1,095 branch,
  10 exception) on the full set, and the same 2,746 on the kept set.
- **Mutants.** `mutants.py` holds 51 single-edit Rust mutants of existing code the histories
  reach: slice P9c's 20 (`reconcile`'s classifier and allowed-results check, the same-phase proof
  and the checkpoint delta, the identity check, the `record-external-result` applicability, the
  38d trigger compare) and 31 of P9d's (above, in `mutants.py`'s doc): the review gates'
  requirements (`review_gate_requirements`, `evaluate_gate`), the acceptance gate's
  (`evaluate_acceptance`, `acceptance_pr`), five fields of the 38d signature (the review decision,
  the reviewed head, the checks state, the failing checks and the review id; its pull-request
  number, state and head are not mutated here), the actionable-key read, `mark_pr_key_applied`,
  and the remedy routes of rows 14b and 16. Three of them are unreachability probes (a panic at
  the site); the other 48 are value-level. Each is built once (`run_mutants.py build`, on this
  head, after the merge of refactor part A) and checked against both sets.

  The full set kills 43, and the kept set the same 43; `fs-reviewed-dropped` and
  `fs-failing-dropped` are killed by `reviewed-head-only` and `failing-only` and their command-line
  cases. The eight survivors:
  - `rc-proof-delta-ignored`, equivalent for every input (slice P9c's argument; `EQUIVALENT`);
  - the three probes (`PROBES`): `mk-probe-panics` (a panic at `mark_pr_key_applied`'s entry),
    `gr-probe-unreachable-panics` (a panic in `review_gate_requirements` when the gate status is
    not reachable) and `gr-probe-human-branch-panics` (a panic in `evaluate_gate`'s `human`
    branch). No protocol operation reaches these sites;
  - four value-level mutants at the probes' sites (`KILLED_ELSEWHERE`), which slice P9d's
    protocol-op cases cannot kill and the existing corpus kills at function level:
    `mk-applied-check-inverted` and `mk-append-dropped` (`mark_pr_key_applied`: the histories run
    that writer in Python; its reader, `actionable_pr_keys`, is reached, and `ak-applied-ignored`
    is killed by `autoadd`'s `key-applied`), `gr-reachable-always` (rows 14a, 14b, 28a and 28b
    return before the evaluation when the wrapper is not reachable) and `gr-human-mode-case`
    (every caller of `evaluate_gate` on a protocol path first requires the gate to be automatic).

  `run_mutants.py corpus` runs the control, the probes and the four over every case directory of
  the corpus (40,157 cases, not only the protocol ones), with builds that hold the three
  binaries the cases run. The control passes every case (PASS, DIVERGED, or SKIP for the two
  cases with no Rust command). The run took 1,133 s with `--jobs 4`. The kills:
  - `mk-probe-panics` 206, all `ps5p-mark-pr-key-applied-*` (the `pure_state.mark_pr_key_applied`
    op); `mk-applied-check-inverted` 138 and `mk-append-dropped` 114 of them (for example
    `ps5p-mark-pr-key-applied-absent-evidence`);
  - `gr-probe-unreachable-panics` 31 and `gr-reachable-always` 33 (the 31 and
    `gp-review-gate-requirements-reachable-missing` and `-status-list`): `git5f-native-eg-*` 13
    (`gate_policy_evidence_git.evaluate_gate`, for example `git5f-native-eg-tech-not-reachable`),
    `gp-review-gate-*` 4 and 6 (`_review_gate_requirements`), `gp3-eg-*` 4, and
    `ps5p-assert-policy-*` 6 and `ps5p-build-policy-*` 4 (`assert_policy_still_satisfied`,
    `build_policy_approval_record`);
  - `gr-probe-human-branch-panics` 22 and `gr-human-mode-case` the same 22: `gp3-eg-human-*` 3
    (`gp3-eg-human-policy`, `gp3-eg-human-tech-v21`, `gp3-eg-human-v1`), `gp3-aaec-human`,
    `git5g3-{aas,agr,sag}-aaec-human` and `git5g3-agr-dispositions-human-and-pending` (the 5g3
    acceptance writer and report), and `ps5p-assert-policy-*` 7 and `ps5p-build-policy-*` 7.
  No `protocol-p9d-*` case kills any of the seven, and no protocol case (`protocol-*`, `p5b2-*`,
  `p5d-*`) kills a probe.
- **History fuzz.** `fuzz.py`, 200 random histories, seed 20261211, took 1,273 s with four
  workers (2-hour cap, D-013 memory cap), with slice P9c's oracle as fixed in its review round:
  an exception of the oracle itself, or the recorder's own check failing, counts as a mismatch.
  The shapes are `auto` (`seed_lifecycle` under the default, one gate human or an acceptance
  without CI, audited reviews, the forge double changing at random before each step, up to two
  reported facts after a completion: the reopen, the remediation and the re-acceptance),
  `trigger` (`ReopenRepo` at either phase, random stored and reported facts, `begin_pr_review`
  answering a random query, then `next-action` and `reconcile`), `pin` (a random prefix of
  `pin_then_post_fix`'s writers after a random verdict) and `route` (the ingests of
  `TestIngestToApplyRouting` at random versions, roles and variants). Every protocol call, and
  every state a writer left (`writer_snaps`), was compared with the debug shim byte for byte:
  15,678 calls (9,112 `next-action` over 33 (row, reason code) pairs, 5,329 `reconcile`:
  `progress` 2,686, `no_progress` 1,466, `gate_reached` 999, `invalid` 170, and 8
  `invalid_request`; 1,237 `record-external-result` calls, each on two copies with the files
  compared: both stages' `APPROVE` 427, functional evidence 311, pull-request facts 499). It found
  0 mismatches, no oracle crash and no recorder disagreement. 190 histories ran to their end and
  10 `auto` histories stopped at the fuzz's own 90-step cap (reopen cycles), every call up to it
  compared. After the merge of refactor part A, a smoke run of 50 histories (seed 20261212, the
  merged head's debug shim) compared 3,588 calls with 0 mismatches in 245 s.

  No shape reports a failed functional flow or marks an approval stale, so the fuzz never reaches
  rows 38i, 14b, 28b, 16 or 30: the acceptance gate's "not satisfiable" side and those remedy rows
  are covered by the recorded histories only (`autoadd`'s `approval-stale` and `failed-flow`, and
  the `TestTriggerAndRemedyRuns` and mixed histories). `fuzz.py`'s `snapping` takes a `str` or
  `os.PathLike` argument as the path itself (`os.fspath`) and reads `.root` only from a repository
  object, so a `pathlib.Path` is never snapped at its own `.root` (`/`).
- **Python test classes.** Mirrored as above: `TestAutomaticLifecycle` (its 2 tests),
  `TestMixedLifecycle` (3), `TestTriggerAndRemedyRuns` (6), the writer halves of
  `TestRevisingPlanRows` (3), `TestImplementationReviewRowsV1` (2), `TestApplyingRows` (1) and
  `TestIngestToApplyRouting` (2), and the current side of `test_2_7_0...`.

## Rerunning the evidence of slice P9d

The tools read this checkout's `scripts/`. Run each under the D-013 memory cap with every output
outside the repository, and with `TMPDIR` pointing to a scratch directory on disk.

```sh
P9D=rust/parity/tools/protocol_p9d
python3 "$P9D/build_fixtures.py" "$SCRATCH/fx"                # 23 histories, 475 calls, 279 unique steps
python3 "$P9D/gen_cases.py" "$SCRATCH/fx/fixtures.json" "$SCRATCH/full"
python3 rust/parity/parity.py record "$SCRATCH/full" --jobs 4
ls -d "$SCRATCH"/full/*-divergence | xargs -n1 basename > "$SCRATCH/pins"
python3 rust/parity/parity.py record-rust "$SCRATCH/full" --cases-from "$SCRATCH/pins"
python3 "$P9D/gen_cases.py" "$SCRATCH/fx/fixtures.json" "$SCRATCH/full" --check
python3 rust/parity/parity.py check "$SCRATCH/full" --jobs 4 --require-rust
python3 "$P9D/evidence.py" trace "$SCRATCH/full" "$SCRATCH/trace.json"        # the JSON families
python3 "$P9D/evidence.py" arcs "$SCRATCH/full" "$SCRATCH/arcs-full.json"
python3 "$P9D/run_mutants.py" build "$SCRATCH/mutation"
python3 "$P9D/run_mutants.py" check "$SCRATCH/full" "$SCRATCH/mutation" "$SCRATCH/mutants-full.json"
python3 "$P9D/trim.py" "$SCRATCH/full" "$SCRATCH/arcs-full.json" "$SCRATCH/mutants-full.json" "$SCRATCH/kept.json"
mkdir -p "$SCRATCH/kept" && cp -a rust/parity/cases/protocol-p9d-* "$SCRATCH/kept/"
python3 "$P9D/evidence.py" arcs "$SCRATCH/kept" "$SCRATCH/arcs-kept.json"
python3 "$P9D/run_mutants.py" check "$SCRATCH/kept" "$SCRATCH/mutation" "$SCRATCH/mutants-kept.json"
python3 "$P9D/run_mutants.py" corpus rust/parity/cases "$SCRATCH/mutation" "$SCRATCH/mutants-corpus.json"
python3 "$P9D/fuzz.py" 200 20261211 "$SCRATCH/fuzz"                           # mkdir -p it first
```

`run_mutants.py corpus` runs the control, the three probes and the four `KILLED_ELSEWHERE`
mutants over every case directory of the corpus (`parity.py check --require-rust`, with
`PARITY_RUST_TARGET` pointing to each build, which holds the three binaries `parity.py binaries`
lists), and fails unless the control passes every case and each of the seven is killed: by no
`protocol-p9d-*` case, a probe by no protocol case (`protocol-*`, `p5b2-*`, `p5d-*`), and a
`KILLED_ELSEWHERE` mutant in each of its families. A second `build_fixtures.py` run gives a
byte-identical `fixtures.json`. As in slices P9b and P9c, the fixtures' own `.gitignore` ignores
the recorded `.ai-review/` files under `expected/files/`, so add new cases with `git add -f`.
