# Slice P9c: the lifecycle recorder and the human-gate histories

No Rust code. The slice records, step by step, the human-gate lifecycle tests of
`scripts/workflow_protocol_test.py` (Workflow 2.29.22): the frozen test runs unchanged, its
writers drive the repository, and every protocol call it makes (`next-action`, `reconcile`,
`record-external-result`) becomes a function case of the shim op that already exists
(`p5a_op_next_action`, `p6_op_reconcile`, `protocol_op_record_external_result`), plus a thin
command-line chain per history. No shim op, wrapper or harness change. The recorder is
`rust/parity/tools/protocol_p9/record.py` (shared with slice P9d); P9c's tools are in
`rust/parity/tools/protocol_p9c/`.

## The recorder

`record.py` builds on slice P9b's `recorder.py` (its patches, `snapshot()` and `rebuild()`) and
adds the step loop. Every patch is made inside a context manager and undone on exit, and no
patch or wrapper is assigned at module level. `record.py`'s only process-wide settings at import
are the `sys.path` entries its imports need and `sys.dont_write_bytecode`, as in P9b's recorder.

- `session(scratch, name, clock=None, scripts=False)` yields a `Session` and restores the
  process environment on exit (the hermetic one stays in `Session.env`). Inside it P9b's
  `recording()` holds: commit n is dated `REPO_EPOCH + n * REPO_STEP` by a `git` wrapper, no
  scripts are installed and the generator copies them in only while it runs, the manifest loses
  its `worktree_root:` line, `gpt.now()` restarts, `tempfile.tempdir` is the scratch directory,
  and the audit gets the feedback path relative to the repository. P9c adds two wrappers first
  on `PATH` that fix the generator's two clock reads: `date -u +%Y-%m-%dT%H:%M:%SZ` (the
  `generated:` line of `CHANGED_FILES.txt`) and `tar -czf` (member order, mtimes and owners, and
  the gzip header). A re-recording is therefore byte-identical (checked with `cmp`), and two
  histories that share a start share their cases.
- Three functions of the test module are wrapped: `next_action` (op `next`, with the
  `--work-item` and `--expect-state-identity` forms), `reconcile` (op `reconcile`, the decision
  object) and `record_external` (op `rer`). Every driver goes through them: `_Lifecycle`,
  `_AutoLifecycle`, and the plain helpers `reconciled` and `recorded`. Before each call the
  repository is snapped (the commits plus what is uncommitted, `.ai-review/` included) and the
  frozen Python's wrapper answers the same op there, as the case will call it (the repository
  the cwd, its paths relative). The answer must equal what the test's own call then gets.
- `workflow_protocol._utc_now` answers `clock(n)` during step n's `record-external-result`
  (default: the fixed `2026-05-06T07:08:09Z`). The step keeps the value as `now`, and it flows
  end to end: `check()` replays the step with it, `stamps()` looks for it, and the step's case
  passes it as `now`. The written state is therefore the one the case writes. P9c's histories
  use the default. The satisfy writers (`build_policy_approval_record`,
  `satisfy_acceptance_gate`, `begin_pr_review`) take the drivers' own `now=self.tick()`, which
  is already fixed.
- `_Lifecycle.__init__` (and so every subclass) is wrapped to set `session.driver`. Each step
  records the driver's forge double state (`driver.pr`, `_AutoLifecycle`'s script, which its
  `run_forge` answers) and whether the repository has an `origin`. A `record-external-result`
  step with an `origin` (`seed_lifecycle`, the all-human run) gets the harness `setup` that adds
  `https://github.com/o/r.git`, and its CLI case adds the same remote in its `sh -c` wrapper.
- `Session.snap(repo, ops, label)` takes a step by hand: the builder, then the snapshot.
  `Session.after(owner, attr, ops, label)` wraps a function so that each return of it is
  followed by `snap()`. Wrap a function whose return leaves the repository in the state to snap
  (the test module's `mutate`, `h.commit_state`, `h.publish_and_bind_plan_bundle`, a driver's
  writer method). A pure-state writer of `workflow_state` returns before the state is written.
  A driver binds its writer methods when it is constructed (`_Lifecycle.writers`), so a driver's
  writer method must be wrapped before the driver is built. A block that ends without a snap
  raises `AssertionError` rather than recording nothing.
- `Session.listener(step, root)` runs at each wrapped call just before the test's own call (the
  history fuzz compares the two sides there). `Session.probe` (`session(..., scripts=True)`)
  skips the snapshots.
- `run_history(scratch, name, body, clock=None, scripts=False)` runs `body(session)` in a fresh
  hermetic environment, restored afterwards, then `check()`: every step is rebuilt with
  `parity.build_repo` (no `origin`, no `.git/config`, no `scripts/`) and must have the same HEAD
  and the same answer. A `record-external-result` step must give the answer the test got and
  leave the files the test's call left. The step also lists the JSON locations where its write
  put the `now` stamp, for the CLI chain's `utc-now` normalizers.
- `dedup(steps)` collapses steps with the same repository, op and setup onto the first one,
  across histories, and returns `(unique, aliases)`.

For slice P9d, on the five points the Manager lane asked about:
1. `_AutoLifecycle` and `seed_lifecycle` drive unchanged. The wrapped functions are the module's,
   and P9c's fuzz drives both drivers through the recorder.
2. The `origin` setup and the forge double's state are recorded per step. The double is the
   driver's own `run_forge` over `driver.pr`; set `driver.pr` to script it.
3. The clock is fixed per step for `record-external-result` (`clock`), and the satisfy writers
   take the drivers' `tick()`. A writer that reads the real clock would show up as a
   re-recording that is not byte-identical, so re-record twice and `cmp`.
4. `Session.after` (wrapped before the driver is built) and `Session.snap` take the states a
   single writer call leaves.

`selfcheck.py SCRATCH --parity OUTDIR` checks points 3 and 4 and the environment on
`TestAutomaticLifecycle`'s start (`seed_lifecycle`, `_AutoLifecycle`, through row 14a's
`plan.satisfy`):
- It records with `clock=lambda n: "2026-05-06T07:08:%02dZ" % (n % 60)`: 11 steps are rebuilt
  and replayed, and the `record-external-result` step carries `2026-05-06T07:08:06Z`, its
  stamps and its case's `now`. The harness records the 11 function cases and checks them
  against the debug shim: 11 PASS.
- `Session.after` wrapped before the driver is built records the state after `plan.satisfy`
  (row 23). Wrapped after, it raises.
- `session()` leaves the environment as it found it.
5. `dedup` shares the common start of histories (here, five of the eight histories start as
   `h22` does).

Usage: `build_fixtures.py SCRATCH` (the histories of `histories.py`, each rebuilt and checked,
then deduplicated into `SCRATCH/fixtures.json`); `gen_cases.py FIXTURES OUTDIR [--check]`.

## Scope: the histories

| history | source (test file lines) | calls | unique | cases full / kept |
|---|---|---|---|---|
| `h22` | `TestLifecycleEndToEnd2_2.test_from_no_work_item_to_milestone_complete` (4301): `_seed_unrouted` (4244), then the 22 steps of `EXPECTED` to row 40 | 56 | 56 | 56 / 33 |
| `h22cp1` | `test_the_first_checkpoint_is_same_phase_progress` (4314): the CP1 same-phase `reconcile` | 24 | 0 (its CP1 reconcile is `h22`'s step 24) | 0 / 0 |
| `h22gate` | `test_a_gates_own_decision_is_refused_by_reconcile` (4329): `reconcile` of the plan-approval gate's decision, `invalid_request` | 23 | 1 | 1 / 1 |
| `v1plan` | `TestLifecycleEndToEndV1.test_the_plan_round` (4344): 21 -> 18 -> 20 -> 6a | 7 | 7 | 7 / 6 |
| `v1impl` | `test_the_implementation_round` (4365): 35 -> 32 -> 35 -> 33 -> 37 -> 39 -> 40 | 13 | 13 | 13 / 10 |
| `human` | `TestAllHumanLifecycle` (6777): the 2.2 trace with `origin`, then the reported `CHANGES_REQUESTED` fact, 38d `pr_query_due`, the query and reopen, 38d `pr_review_actionable`, the remediation and the second completion | 74 | 25 | 25 / 21 |
| `h22add` | P9c's addition on `h22` (below) | 25 | 2 | 2 / 2 |
| `humanfact` | P9c's addition on `human` (below) | 65 | 4 | 4 / 4 |

There are 287 calls, 108 unique steps and 108 function cases. The command-line chain adds 28
cases: for each history, every fifth of its unique `next-action` and `reconcile` steps and its
first `record-external-result`. The `record-external-result` cases carry the `workflow-release`
normalizer and `utc-now` at the stamps the write puts (the CLI's clock is the real one), and the
envelope's `state_identity` is scrubbed by P7's `sh -c` wrapper on both sides. No history's write
prints a warning, so a `tmp-paths` normalizer would match nothing, and the harness refuses a stale
normalizer. The 14 pins below bring the full set to 150.

P9c's additions are states the Python tests do not build. Each is a value-level near miss on a
history, labelled in the case id, for a mutant that no test state kills:
- `h22add-s23-...-before-writer`: the CP1 decision reconciled before its writer ran. The phase
  is the same and nothing is completed, so the same-phase proof fails: `no_progress`. This kills
  `rc-no-progress-is-progress`.
- `h22add-s24-...-proof-last-completed-null`: after the writer, with the state's
  `last_completed_checkpoint_id` cleared. CP1 is completed, but the proof also asks that the
  item's last completed checkpoint be among the completed: `no_progress`. This kills
  `rc-proof-last-completed-ignored`.
- `humanfact-s61..s64`: right after the Workflow's own query stored the `workflow_gh` fact, the
  same fact is reported again (newer, the same signature: still `pr_review_actionable`), then an
  approval (newer, another signature: `pr_query_due`). These kill `tr-order-swapped`,
  `tr-signature-inverted` and `tr-signature-ignored`.

Not mirrored, and why:
- **A Rust-driven lifecycle.** The bundle generator is Python and bash only:
  `prepare-ai-review.sh` runs the unported `workflow_fingerprint.py` CLI. The writers therefore
  run in Python, and the histories are recorded snapshots. Writers in Rust, with the state
  sequence compared, are left for after the port.
- **The parts of the tests that are not protocol output.** These stay in Python:
  - the `COMMAND_GUARDS` a launch runs;
  - the schema and prose checks inside the test's `next_action`;
  - the user writers' direct calls of `plan_approval_gate_status`,
    `technical_approval_gate_status` and `milestone_complete_gate_reachable`;
  - `run.trace`'s equality with `EXPECTED`, which is the sequence of the recorded envelopes, and
    whose run each recording asserts by running the test;
  - `forge_calls`, `owner_calls` and `begun` of the forge double, which are test-side
    bookkeeping.
- `h22cp1` adds no case: its every call is a step of `h22`. Its CP1 reconcile (`progress`,
  `IMPLEMENTING` to `IMPLEMENTING`, completed `["CP1"]`) is `protocol-p9c-h22-s24-r23-reconcile-progress`.

## Risk 3: `scripts/` out of the tree

`probe_scripts.py` runs every history again with the harness's own `install_workflow_scripts` and
generator: the scripts are committed in the base, and the manifest keeps its `worktree_root:`
line. It then compares each call's answer with the recorded history's, step by step. Commit SHAs,
content ids and bundle ids are masked, and the bases and state identities are dropped. All
287 answers in the eight histories are equal, and so are the steps the histories take. The
raw answers all differ, because the probe's SHAs differ, so the scripts were indeed committed.
The plan-stage declarations of `_seed_unrouted` exclude nothing under `scripts/`, but no history
changes a path there.

## Divergences

P9c adds no Rust JSON reader. Its diff holds no Rust file:

```
$ git diff --name-only origin/main HEAD -- '*.rs' 'rust/Cargo.*' rust/codegen | wc -l
0
$ git diff --name-only origin/main HEAD -- rust/crates
rust/crates/workflow-core/docs/PROTOCOL.md
```

`evidence.py trace` records every JSON document the frozen Python decodes while the corpus runs,
with its file family, reader and operation. Most families and sites are already pinned:
- the state, the registry, the artifact declarations, the requirements mapping and the gate
  policy (their working-tree, committed-version and history-blob readers), at `next-action`, by
  the slices P9b names;
- the same families at `reconcile`: `reconcile` reads them through the same readers as
  `next-action` (`read_state_and_config`, then `decide`), and slice P6 pinned its decision file
  (`protocol-p6-op-decision-opaque-*`);
- the evidence inputs and the state at `record-external-result`, by slice P7;
- `BASELINE.json` (`_read_stage_baseline_state_revision`), by step 2b-ii's pins, at the function
  slice P7's operation calls.

The one family new to these cases is the repository's `WORKFLOW_CONFIG.json`. `_seed_unrouted`
writes one, and no P5, P6, P7, P9a or P9b state has one. `read_state_and_config` reads it at the
start of all three operations, and row 1's `load_config` reads it again. Slice P3 pinned the
function (`protocol-p3-read-state-and-config-config-float-divergence`). P9c pins it at each
operation, on `h22`'s first step of each: `next-action` at row 1 (step 0), `reconcile` of
`plan.start` (step 1), and the first `record-external-result` (step 12). Python reads what the
Rust reader refuses, and Rust fails closed: the reader's refusal is `state_unreadable`.

Eleven pins, each with `expected-rust/`:
- `DIV-FLOAT` (5): `protocol-p9c-pin-{next,reconcile,rer}-config-float-divergence`, and the CLI
  forms `protocol-p9c-pin-cli-{next,reconcile}-config-float-divergence`. Python exits 0 and Rust
  answers `state_unreadable` with exit 3. The CLI forms replace the repository root with `<ROOT>`
  on both sides in an `sh -c` wrapper, because the Rust refusal names the absolute config path
  and Python names no path.
- `DIV-LONE-SURROGATE` (3): `protocol-p9c-pin-{next,reconcile,rer}-config-lone-surrogate-divergence`.
- `DIV-NESTING` (3): `protocol-p9c-pin-{next,reconcile,rer}-config-nesting-1001-levels-divergence`,
  the reader's limit (D-011).

The agreeing neighbours pass: `protocol-p9c-pin-{next,reconcile,rer}-config-nesting-128-levels`.
The config is neither hashed nor written, so both sides read it at 128 levels.

## Evidence of slice P9c

- **Cases.** The full pre-trim set is 150 (commit "record the full pre-trim parity case set of
  slice P9c (150 cases)"): 108 history steps, 28 CLI cases and 14 pins. `trim.py` keeps 119.
  - By rule (88): every pin, CLI case, `reconcile` and `record-external-result`, and every label
    with a value-level token. The tokens are slice P9b's list: `flat`, `lowercase`, `uppercase`,
    `crlf`, `cr`, `bom`, `empty`, `int`, `null`, `absent`, `nul`, and the verdict and forge
    states `revise`, `approve`, `pending`, `success`, `failure`, `changes-requested`, `stale`,
    `reopened`.
  - By decision (31): the first `next-action` case of each (row, disposition, reason code) per
    history.
  - No case was needed for the arcs or as a mutant witness.

  Kept by family: `h22` 33, `human` 21, `v1impl` 10, `v1plan` 6, `humanfact` 4, `h22add` 2,
  `h22gate` 1, `cli` 28, `pin` 14. Under `parity.py check` and `both`: 108 PASS and 11 DIVERGED
  (the pins). The decisions reached are rows 1, 6a, 8, 12, 14, 15, 18, 20, 21, 23, 24, 26, 28,
  29, 32, 33, 35, 36, 37, 38d (`pr_query_due` and `pr_review_actionable`), 39 and 40.
  `reconcile` reaches `progress`, `gate_reached`, `no_progress` and the gate decision's
  `invalid_request`, and `record-external-result` records both stages' `REVISE` and `APPROVE`
  and a `pr_review_result` (`pr_reported`).
- **Size and time.** The 119 kept cases add 36 MB under `rust/parity/cases` on disk (`du`; 21 MB of file
  content), and the full set was 46 MB. On a 4-core machine with `--jobs 4`, `check` and
  `both` over them take 8.9 s and 15.4 s. A random sample of 1,190 other cases takes 10.6 s and
  60.8 s, so a P9c case costs about 3.4 times an average case. That projects to about 1.2
  minutes added over both CI shards, roughly 35 to 70 seconds a shard, against the 55-to-58-minute
  baseline and the 120-minute timeout.
- **Arcs.** `evidence.py arcs` traces every function of `workflow_protocol.py` and
  `workflow_gate_policy.py`, P9b's classifiers, the writers `record-external-result` calls
  (`ingest_manual_review_verdict`, `record_functional_evidence`, `record_pr_fact`), and the two
  gate statuses. It finds 1,896 arcs (1,207 line, 682 branch, 7 exception) on the full set, and
  the same 1,896 on the kept set.
- **Mutants.** `mutants.py` holds 20 single-edit Rust mutants of existing code the histories
  reach, value-level included. Each is built once (`run_mutants.py build`) and checked against
  both sets. They cover:
  - `reconcile`'s classifier: `external_gate` dropped, `human_gate` case-folded, the
    allowed-results check inverted, `no_progress` answered as `progress`, the phase change
    inverted, the recorded stage dropped;
  - its same-phase proof: `checkpoint_completed` case-folded, the last-completed membership
    dropped, the delta's truth dropped;
  - its checkpoint delta: `COMPLETE` case-folded, the before-state ignored;
  - `next-action`'s identity check: inverted, and the identity upper-cased;
  - `record-external-result`'s applicability: the governing-version check inverted, the verdict
    kinds inverted;
  - the 38d trigger compare (`pr_query_trigger`): no stored fact answered as no query, the
    policy switch inverted, the sequence order swapped, the signature compare inverted or
    ignored.

  The full set kills 19, and the kept set the same 19. The one survivor, `rc-proof-delta-ignored`
  (`Ok(py_truthy(completed) && py_in(last, completed))` becomes `Ok(true && py_in(last,
  completed))`), is equivalent for every input, with no reachability claim. `completed` is
  always the list `checkpoint_delta` builds, and when it is empty `py_in(last, completed)` is
  false whatever `last` is, so the dropped conjunct never decides the result.
  The 38d trigger's signature is compared as a whole here: `humanfact`'s approval differs from the
  stored fact in several fields at once. Each single field of `fact_signature` is covered by the
  `gp-fact-signature-*` and `gp-pr-query-trigger-*` cases of earlier slices.
- **History fuzz.** `fuzz.py`, 200 random histories, seed 20261211, took 548 s with four
  workers (2-hour cap, D-013 memory cap; the first run took 529 s and gave the same counts). The
  shapes are `h22` (2.2, or 2.1, which stops at row 1b after one call), `human` (the
  all-human run, then a reported fact of a random forge state), `policy` (`seed_lifecycle` with
  no file, the technical or the plan gate human, or the all-human file, audited reviews and a
  random forge state, then a reported fact), `v1plan` and `v1impl`. They use random verdict
  scripts (`REVISE` rounds, now and then a `BLOCK`). The fuzz compared the frozen Python in
  process with the debug shim byte for byte at every one of 7,261 protocol calls:
  - 4,766 `next-action` calls, over 33 distinct (row, reason code) pairs;
  - 1,770 `reconcile` calls: `progress` 977, `gate_reached` 719, `no_progress` 74;
  - 725 `record-external-result` calls, run on two copies with the written files compared too:
    both stages' `REVISE`, `APPROVE` and `BLOCK`, 54 functional records and 192 pull-request
    facts.

  It found 0 mismatches. An exception of the oracle itself (the shim crashing or timing out) or
  of the recorder's own check counts as a mismatch and is never filed as an end; there were
  none. 170 histories ran to their end, and 30 ended where the test's own driver stops, with
  every call up to that point compared:
  - 15 `h22` histories of the "2.1" variant stop at row 1b (`plan_start_default_retired`,
    `blocked`) after their first call, so that variant adds no 2.1 lifecycle;
  - 11 (`h22` 4, `human` 7) end at a `KeyError` from `review.resolve_block` after a `BLOCK`
    verdict, where the driver has no writer;
  - 4 `policy` histories end in the acceptance refusal loop.
- **Python test classes.** Mirrored as above: `TestLifecycleEndToEnd2_2` (its 3 tests),
  `TestLifecycleEndToEndV1` (2) and `TestAllHumanLifecycle` (1). The automatic and mixed
  histories, and the deferred writer halves, are slice P9d's.

## Rerunning the evidence of slice P9c

The tools read this checkout's `scripts/`. Run each under the D-013 memory cap with every output
outside the repository, and with `TMPDIR` pointing to a scratch directory on disk.

```sh
P9C=rust/parity/tools/protocol_p9c
python3 "$P9C/build_fixtures.py" "$SCRATCH/fx"                # 8 histories, 287 calls, 108 unique steps
python3 "$P9C/gen_cases.py" "$SCRATCH/fx/fixtures.json" "$SCRATCH/full"
python3 rust/parity/parity.py record "$SCRATCH/full" --jobs 4
ls -d "$SCRATCH"/full/*-divergence | xargs -n1 basename > "$SCRATCH/pins"
python3 rust/parity/parity.py record-rust "$SCRATCH/full" --cases-from "$SCRATCH/pins"
python3 "$P9C/gen_cases.py" "$SCRATCH/fx/fixtures.json" "$SCRATCH/full" --check
python3 rust/parity/parity.py check "$SCRATCH/full" --jobs 4 --require-rust
python3 "$P9C/probe_scripts.py" "$SCRATCH/fx/fixtures.json" "$SCRATCH/probe"   # risk 3
python3 "$P9C/evidence.py" trace "$SCRATCH/full" "$SCRATCH/trace.json"        # the JSON families
python3 "$P9C/evidence.py" arcs "$SCRATCH/full" "$SCRATCH/arcs-full.json"
python3 "$P9C/run_mutants.py" build "$SCRATCH/mutation"
python3 "$P9C/run_mutants.py" check "$SCRATCH/full" "$SCRATCH/mutation" "$SCRATCH/mutants-full.json"
python3 "$P9C/trim.py" "$SCRATCH/full" "$SCRATCH/arcs-full.json" "$SCRATCH/mutants-full.json" "$SCRATCH/kept.json"
mkdir -p "$SCRATCH/kept" && cp -a rust/parity/cases/protocol-p9c-* "$SCRATCH/kept/"
python3 "$P9C/evidence.py" arcs "$SCRATCH/kept" "$SCRATCH/arcs-kept.json"
python3 "$P9C/run_mutants.py" check "$SCRATCH/kept" "$SCRATCH/mutation" "$SCRATCH/mutants-kept.json"
python3 "$P9C/fuzz.py" 200 20261211 "$SCRATCH/fuzz"                           # mkdir -p it first
python3 "$P9C/selfcheck.py" "$SCRATCH/self" --parity "$SCRATCH/self-cases"   # the recorder's API
```

A second `build_fixtures.py` run gives a byte-identical `fixtures.json`. As in slice P9b, the
fixtures' own `.gitignore` ignores the recorded `.ai-review/` files under `expected/files/`, so
add new cases with `git add -f`.
