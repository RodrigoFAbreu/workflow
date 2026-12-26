# Slice P9b: the scenario matrix (single states of the lifecycle corpus)

No Rust code. The slice mirrors, as recorded single states, the scenario classes of
`scripts/workflow_protocol_test.py` (Workflow 2.29.22) that run one builder and then ask the
protocol: the builder runs, then the repository is snapshotted, and each state becomes cases of
the shim ops that already exist (`p5a_op_next_action`, `protocol_op_verify`,
`workflow_protocol.op_describe`, `protocol_op_record_external_result`) and, for a thin layer, of
the two command lines. No shim op, wrapper or harness change. The tools are in
`rust/parity/tools/protocol_p9b/`.

## The recorder

`recorder.py` (plan P9, section 3.2, "the builder, then the snapshot"). A builder runs in a
scratch repository on disk, with three changes from the Python tests' own run, each patched only
inside the `recording()` context manager (no module-level assignment anywhere):

- every `git commit` goes through a `git` wrapper first on `PATH` that dates commit n
  `REPO_EPOCH + n * REPO_STEP`, as `parity.build_repo` dates it (and refuses `commit-tree`,
  `merge`, `rebase` and the other commands that write commits); `snapshot()` checks the history
  is linear, reads each message back with `cat-file` and checks each author and committer line,
  so the fixture rebuilt by the harness has the same SHAs and every content id stays current;
- `install_workflow_scripts` installs nothing, and the generator copies `scripts/` in only while
  it runs, kept out of the bundle by `.git/info/exclude` (slice P7's pattern): no fixture carries
  the 1.7 MB of scripts (risk 3, below);
- right after each generator run the manifest loses its `worktree_root:` line (the harness runs
  each case in a temp root of its own; `assert_local_generation_matches` admits that shape and
  still compares `generation_head:`), and the bundle id and the archive are rewritten to match
  before anything reads them.

Also inside `recording()`: `gpt.now()`'s counter restarts at zero, `tempfile.tempdir` is the
scratch directory, and `local_review_audit`, which `gpt.record_local` hands the feedback file's
absolute path for the ledger's `run_ref`, gets that path relative to the repository root (no case
names a machine path). `build_fixtures.py` takes each state's Python answers in the scratch
repository, rebuilds the state with `parity.build_repo` (no `origin`, no `.git/config`, no
`scripts/`) and requires the same HEAD and the same answers there; `gen_cases.py --check` then
holds every recorded answer to the builder's. The fixtures file stays in the scratch directory:
the cases carry the repository specs.

## Scope: the families

| family | source (test file lines) | states | ops |
|---|---|---|---|
| `matrix` | the 64 `equivalence_scenarios()` (4485) x {the harness's all-human file committed (`human`), no file (`nofile`, `no_policy_file`, 5788)}: `TestAllHumanEquivalence` (4506), `test_under_the_default_only_the_gate_rows_differ` (4659), `TestEquivalenceAgainstV280.test_next_action_is_equal_except_on_the_exempt_rows` and `test_verify_is_byte_identical_in_every_cell` (5678, 5742) | 128 | next-action, verify |
| `verifyfile` | `test_verify_with_no_file_an_unadopted_file_and_an_invalid_file` (4551): no file, the all-human file unadopted, `{not json`; and two of P9b's at a gate row, where the policy's source shows: the file not JSON (`invalid`) and the committed human file deleted (the floor) | 5 | next-action, verify |
| `adopted` | `test_an_adopted_all_human_file_changes_no_decision` (4636): `implementing` and `functional` committed and adopted, `no item` committed | 3 | next-action, verify |
| `v280` | `added_scenarios` (5662): `LEGACY_READY` at each version, `IMPLEMENTING@1` with and without a registry, `PLANNING@1`, `AMENDING_PLAN@1` (`--work-item`) | 7 | next-action, verify |
| `update` | the 15 `SIMULATION_ITEMS` (5878) x {no file, human file} after `apply_update` (5869, `TestUpdateSimulation27To28`, 5898), and the 38e item of 5949 | 31 | next-action, verify |
| `legacy` | `TestUpdateSimulationLegacyDeclaration` (6062): the toggle unclassified, committed or not (6079); the prefix or the exact path declared, committed or not, before and after publication (6095); the template's prefix (6106); the guide (6115); AWAITING_PLAN_APPROVAL at its four variants and baseline (6133); the external implementation review at its three variants and baseline (6146); both withdrawal routes step by step (6159, 6183); and P9b's value-level near misses (below) | 46 | next-action, verify |
| `inflight` | the write halves of `TestUpdateSimulationInFlightDefault` (6208): the user's approval after the toggle (6247) at both stages, both withdrawal routes through both stages (6261), the manual verdict as a `record-external-result` write step | 12 | next-action, verify, record-external-result |
| `unaware` | `TestUnawareConsumer` (5347): row 14a at `at_approval`, then 38e, 38h and 38d (`checks: failure`) on one `AcceptanceRepo`; and P9b's 38h with a green pull request queried | 5 | next-action, verify |
| `describe` | the `describe` of 4571 and 5755: an empty state | 1 | describe |

Not mirrored, and why:
- **The release-comparison property** (the 2.7.0 and 2.8.0 modules against the current one, the
  `without_release`/`_normalize_1_2` equalities, `test_row_6a_is_byte_identical...`,
  `test_row_3_gains_only...`, `test_a_retired_item...`, `test_2_7_0_reads...`,
  `test_the_posture_rests...`) stays Python-only: it compares Python with older Python. `V270`
  and `V280` are unavailable when the tests run from `scripts/` (`REPO_ROOT` is `parents[2]` of
  the test file, 4402, outside the checkout), so those classes skip there and run only from
  `payload/scripts/`. P9b mirrors their scenarios on the current side only.
- The next-action halves of `TestUpdateSimulationInFlightDefault` (both unmet requirements, the
  toggle, the adoption that is no route): slice P5c's cases.
- `test_2_7_0`'s `POLICY_SATISFIED` next-action (the action the 2.7.0 comparison reads): slice
  P9d's.
- `consumer_1_0` (5355): test-side logic over a decision; the four decisions are cases.
- Assertions that are not protocol output: `tree_snapshot`'s "deciding writes nothing" (the
  harness compares every file a case leaves), `readers_refuse`'s direct calls of the gate status
  functions and of the content-id functions, the schema and prose checks inside `next_action`.
- `test_record_external_result_writes_the_same_bytes_and_no_reviewer_model` (4592): slice P7's
  cases (the same writes on the same kind of fixture).

P9b's additions (value-level near misses, each a state the Python tests do not build, labelled
in the case id): a path that extends the declared exact path (`...GATE_POLICY.json.orig`) and one
that starts with the prefix's text without its `/` (`docs/ai-workflow.notes`), both unclassified;
a protected plan-stage path edited after publication with only the exact path declared; the exact
path declared at the implementation stage, and its near miss; a path under an
implementation-stage protected prefix (`.claude/commands/`); the two gate-row policy states of
`verifyfile`; and the green-PR 38h. The near misses each kill a mutant no Python test state
reaches: `cp-exact-path-as-prefix` (the plan stage's exact path matched as a prefix, killed by
the two `...declare-exact-path-*-published-near-miss` states), `cp-prefix-without-slash` (the
prefix matched without its `/`, by the two `...declare-prefix-*-published-near-miss` states) and
`cip-exact-path-as-prefix` (the same at the implementation stage, by
`legacy-external-exact-path-declared-near-miss`). The other additions (the exact path declared
without the near miss, the edited protected path, the `verifyfile` gate rows, the green-PR 38h)
kill only mutants a Python test state also kills: `cip-exact-path-dropped`, for one, is also
killed by `legacy-external-baseline-next`.

## Risk 3: `scripts/` out of the tree

`probe_scripts.py` builds every state again with the harness's own `install_workflow_scripts`
and generator (the scripts committed in the base, the manifest keeping its `worktree_root:`) and
compares the frozen Python's answers there with the fixtures', ids masked and `basis` dropped:
443 answers in 238 states, all equal; the legacy-declaration and prefix/exact-path states (46
states, 72 answers) included. The implementation stage's generated declaration protects the
prefix `scripts/`; the scripts sit in the base commit, so no state changes a path under it and no
decision reads them.

## Divergences

P9b adds no reader. `trace_json.py` records every `json.loads` of the frozen Python while the
corpus runs, with the file each decodes and its reader: the state (`_load_json`,
`_load_feedback_layout_work_items`, `_load_workflow_state_work_items`, the committed blobs of
`_read_json_at_commit_or_empty`), the registry (`load_plan_revision`,
`resolve_plan_stage_metadata`, `_load_authoritative_registry_or_none`, `_load_json`,
`validate_state`), the artifact declarations (`load_plan_stage_classification`,
`load_implementation_stage_classification`, `resolve_plan_stage_metadata`), the requirements
mapping (`resolve_plan_stage_metadata`) and the gate policy (`_parse_policy_bytes` of the
working tree and of committed versions, `_parse_gp` of an adoption's committed state blobs). No
config file, installation record or decision file is in any state. Every family and every
`next-action` and `record-external-result` site is already pinned: the state by P3, P5b-2, P5d
and P5f; the registry by P5b-2, P5e, P5f and the plan-review publication status; the
declarations by P5b-2, P5d, P5e and P5f; the mapping by P5b-2 and P5e; the policy, its committed
versions and its history blobs by P5c and P5f. The list is complete in files.

The one site no slice had pinned at its operation is `verify`: the registry read by
`validate_state(state, repo_root=...)` (`state_valid`) and the policy reads of the `gate_policy`
check. Python reads what the Rust readers refuse; Rust fails closed (the reader's `ValueError`:
an exception frame, `internal_error` with exit 1 at the CLI) where Python answers a report.
Eleven pins with `expected-rust/` (the first commit's message says "ten verify pins"; there are eleven), on
`matrix-human-plan-approval` unless named:

- `DIV-FLOAT` (6): `protocol-p9b-pin-verify-registry-float-divergence` (Python: `state_valid`
  passes), `-pin-verify-policy-float-divergence` (Python: `gate_policy` fails, the file invalid),
  `-pin-verify-policy-committed-version-float-divergence` (a committed version holding the float,
  the working tree's file deleted; Python: `warn`, the floor),
  `-pin-verify-policy-history-state-float-divergence` (on `adopted-implementing`: an adoption's
  committed state blob; Python: `pass`, the adopted policy), and the CLI forms
  `protocol-p9b-pin-cli-verify-{registry,policy}-float-divergence` (Python exit 0, Rust
  `internal_error`).
- `DIV-LONE-SURROGATE` (2): `-pin-verify-registry-lone-surrogate-divergence` (Python passes),
  `-pin-verify-policy-lone-surrogate-divergence` (Python's digest raises `UnicodeEncodeError`;
  both are exception frames, with different classes).
- `DIV-NESTING` (3): `-pin-verify-registry-nesting-1001-levels-divergence`,
  `-pin-verify-policy-nesting-1001-levels-divergence` (the reader's limit, D-011) and
  `-pin-verify-policy-nesting-128-levels-divergence` (the canonical writer behind the digest,
  D-008).

The agreeing neighbours pass: `protocol-p9b-pin-verify-registry-nesting-128-levels` (the
registry is not hashed) and `protocol-p9b-pin-verify-policy-nesting-127-levels`.

**No new Rust JSON reader.** The slice's diff holds no Rust file, and under `rust/crates` only
this document:

```
$ git diff --name-only origin/main HEAD -- '*.rs' 'rust/Cargo.*' rust/codegen | wc -l
0
$ git diff --name-only origin/main HEAD -- rust/crates
rust/crates/workflow-core/docs/PROTOCOL.md
```

## Evidence of slice P9b

- **Cases.** The full pre-trim set is 482 (commit "record the full pre-trim parity case set of
  slice P9b (482 cases)"), from 238 states: `matrix` 256, `legacy` 72, `update` 62, `inflight`
  18, `v280` 14, `verifyfile` 10, `adopted` 6, `unaware` 6, `describe` 1, `cli` 22 (`next-action`,
  `verify` and `describe` through the script and the binary, at least one per family), `pin` 13,
  `probe` 2. `trim.py` keeps 154: every pin, CLI case, probe, write step and `describe`, every
  label with a value-level token (`flat`, `lowercase`, `uppercase`, `crlf`, `cr`, `bom`, `empty`,
  `int`, `null`, `absent`, `nul`, and the verdict and forge states `revise`, `approve`,
  `pending`, `success`, `failure`, `changes-requested`, `stale`, `reopened`), the first case of
  each decision per family (`next-action`: row, disposition and reason code; `verify`: `healthy`
  and every check's status), six cases for the arcs and one mutant witness. Kept: `matrix` 36,
  `legacy` 23, `update` 20, `inflight` 14, `verifyfile` 6, `adopted` 6, `unaware` 6, `v280` 5,
  `describe` 1, `cli` 22, `pin` 13, `probe` 2. Under `parity.py check` and `both`: 143 PASS and
  11 DIVERGED (the pins). The decisions reached: rows 1a, 3, 5, 6a, 7, 8, 9, 10, 12, 13, 14, 14a,
  14b, 15, 17, 18, 19, 23, 24, 26, 27, 28, 28a, 28b, 29, 30, 31, 32, 35, 36, 37, 38, 38b, 38c,
  38d, 38e, 38h, 38i and 39, and `state_invalid` (the probes).
- **Added later.** The `next-action` cases of `update` that the trim dropped (12 without a policy
  file, 3 with the human file), so that each of the 15 items is recorded in both configurations.
  `trim.py` would drop them again; they are kept by hand.
- **Size and time.** The 154 kept cases add 28 MB on disk (`du`; the full set was 81 MB). The
  baseline is not small: main's full parity shards ran 58:06 (shard 1, at 4e45f06) and 54:48
  (shard 2, at bacd930). The shard timeout was 60 minutes then; #395 raised it to 120. P9b's cases cost about 2.2 times an average
  case, roughly 25 to 50 seconds more per shard (the cross-review's figures; on a 4-core machine
  `parity.py both` over them alone takes 12 s and `check` 4 s with `--jobs 4`). That leaves
  shard 1 about an hour under the 120-minute timeout.
- **Arcs.** `arcs.py` traces every function of `workflow_protocol.py` and `workflow_gate_policy.py`
  and the classifiers of `workflow_fingerprint.py` (`classify_path`,
  `classify_path_implementation_stage`, the two classification loaders,
  `_validate_exclusion_prefixes`): 2,651 arcs (1,545 line, 1,050 branch, 56 exception) on the
  full set, the same 2,651 on the kept set.
- **Mutants.** 36 single-edit Rust mutants (`mutants.py`) of existing code the states reach, each
  built once (`run_mutants.py build`) and checked against both sets: the policy file's presence,
  validity and adoption (`effective_policy`'s adopted base, the file equal to the base, the
  `invalid` source, the floor's strictness, presence and validity; `read_policy_file`'s absence;
  `verify_check`'s invalid file, tightened warning, adopted and no-file details and pending
  floor); the declaration's classification (`classify_path` and
  `classify_path_implementation_stage`: the prefix dropped, matched exactly or without its `/`,
  the exact path dropped or matched as a prefix, the protected path and the protected prefix
  dropped; the prefix-key check of `validate_prefix_keys` inverted); the withdrawal routes (the
  unmet-requirement remedies of rows 14b and 28b, the withdrawal command, the publication
  record's `BOUND` test); the 38e -> 38h -> 38d chain (the failed-checks cause and the fact's
  `open` state case-folded, a flow's `passed` case-folded, row 38d's query test, row 38e's
  functional requirement, row 38h's `satisfiable` and its query suffix); and the item id read
  from the item's field instead of the state key at rows 38i and 38d. The full set kills 34 and
  the kept set the same 34. The two survivors are equivalent (`EQUIVALENT`): the id-from-field
  mutants change a value only when an item's `work_item_id` field differs from its state key,
  and the only operation that reaches those rows here, `op_next_action`, refuses such a state
  before any row: the probes `protocol-p9b-probe-*-id-field-other-next` (at the 14b and the 38e
  state) answer `state_invalid` (`WorkItemIdKeyMismatchError`) on both sides. Slice P5f holds
  the field at `decide`, which does not validate.
- **State fuzz.** `fuzz.py`, 25,000 inputs, seed 20261211, 293 s with four workers (cap 2 hours,
  under the D-013 memory cap): each input one of the 238 states with random changes to the
  builders' fields (the phase, the governing version, the active pointer, the review ledgers,
  the plan-review binding record, the checkpoint, the approvals, the gate evidence; the policy
  file absent, all-human, plan-only or technical-only human, the no-require loosening, equal to
  the default, or not JSON; the declaration legacy, with the prefix or the exact path; the
  review feedback removed or of another status, role or item; the installed guide, the near-miss
  paths, a findings file), the frozen Python in process against the debug shim, `next-action`
  for four inputs in five and `verify` for one: 0 mismatches. Outcomes: 80 distinct
  (row, reason code) pairs over 17,671 decisions, `state_invalid` 1,888, `unknown_work_item` 484,
  `verify` 4,957. An earlier run over the first 228 states (seed 20261210, 25,000 inputs) had 0
  mismatches too. The fuzz writes no float, lone surrogate or deep nesting: those inputs are the
  pins.
- **Python test classes.** Mirrored as above: `TestAllHumanEquivalence` and
  `TestEquivalenceAgainstV280` (their scenarios, current side), `TestUpdateSimulation27To28`
  (both configurations after the update), `TestUpdateSimulationLegacyDeclaration`,
  `TestUpdateSimulationInFlightDefault` (the write halves), `TestUnawareConsumer` (its four
  decisions). The rest of the lifecycle corpus (the recorded histories) is slices P9c and P9d's.

## Rerunning the evidence of slice P9b

The tools read this checkout's `scripts/`. Run each under the D-013 memory cap with every output
outside the repository; record with `TMPDIR` unset.

```sh
P9B=rust/parity/tools/protocol_p9b
python3 "$P9B/build_fixtures.py" "$SCRATCH/fx"                # 238 states, each rebuilt and rechecked
python3 "$P9B/gen_cases.py" "$SCRATCH/fx/fixtures.json" "$SCRATCH/full"
python3 rust/parity/parity.py record "$SCRATCH/full" --jobs 4
grep -l '"defect"' "$SCRATCH"/full/*/case.json | xargs -n1 dirname | xargs -n1 basename > "$SCRATCH/pins"
python3 rust/parity/parity.py record-rust "$SCRATCH/full" --cases-from "$SCRATCH/pins"
python3 "$P9B/gen_cases.py" "$SCRATCH/fx/fixtures.json" "$SCRATCH/full" --check
python3 rust/parity/parity.py check "$SCRATCH/full" --jobs 4 --require-rust
python3 "$P9B/probe_scripts.py" "$SCRATCH/fx/fixtures.json" "$SCRATCH/probe"   # risk 3
python3 "$P9B/trace_json.py" "$SCRATCH/full" "$SCRATCH/trace.json"            # the JSON families
python3 "$P9B/arcs.py" "$SCRATCH/full" "$SCRATCH/arcs-full.json"
python3 "$P9B/run_mutants.py" build "$SCRATCH/mutation"
python3 "$P9B/run_mutants.py" check "$SCRATCH/full" "$SCRATCH/mutation" "$SCRATCH/mutants-full.json"
python3 "$P9B/trim.py" "$SCRATCH/full" "$SCRATCH/arcs-full.json" "$SCRATCH/mutants-full.json" "$SCRATCH/kept.json"
mkdir -p "$SCRATCH/kept" && cp -a rust/parity/cases/protocol-p9b-* "$SCRATCH/kept/"
python3 "$P9B/arcs.py" "$SCRATCH/kept" "$SCRATCH/arcs-kept.json"
python3 "$P9B/run_mutants.py" check "$SCRATCH/kept" "$SCRATCH/mutation" "$SCRATCH/mutants-kept.json"
python3 "$P9B/fuzz.py" "$SCRATCH/fx/fixtures.json" 25000 20261211 "$SCRATCH/ftmp"   # mkdir -p it first
```

The fixtures' own `.gitignore` is snapshotted under each case's `expected/files/` and ignores the
recorded `.ai-review/` files there: add new cases with `git add -f`. A rebuilt fixture's archive
bytes differ between builds (gzip) and so does `CHANGED_FILES.txt`'s `generated:` line; the ids do not.
