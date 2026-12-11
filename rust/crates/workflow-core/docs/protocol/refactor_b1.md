# Refactor B1: the five deferred sites pinned, near misses at the acceptance evaluation, the ingest's feedback reader

Rust changes in one function: the manual verdict ingest's feedback reader. The rest is cases, a
recorder fix and documents. The tools are in `rust/parity/tools/refactor_b1/`.

**The five sites, pinned.** Each site of refactor A's "Deferred: five sites" table now has cases,
recorded at the function-level op where the answers differ. The Rust code of the sites is unchanged.
Each pin is a `*-divergence` case under the entry of the reader that refuses (DIV-FLOAT,
DIV-LONE-SURROGATE, DIV-NESTING). Its `expected/` is the frozen Python's answer and its
`expected-rust/` is Rust's refusal. Each site has a float, a lone-surrogate escape and a 1,001-level
pin, plus the 128-level neighbour that both sides answer (a `PASS`).

| Site | Op (cases `refactor-b1-...`) | Python | Rust |
| --- | --- | --- | --- |
| `gate_reach.rs` | `pure_state._acceptance_reachability_blocker` (`reach-registry-*`) | `null` | `registry_unresolvable` |
| `gate_reach.rs`, through the act | `git.satisfy_acceptance_gate` (`sag-registry-*`) | the acceptance recorded | `AcceptancePreflightError` |
| `git_transitions_5g.rs` | `git.resolve_one_obligation` (`obligation-declarations-*`, plus `-encoded-surrogate-divergence`) | `VERIFIER_UNAPPROVED` | `VERIFIER_UNRESOLVABLE` |
| `claims_io.rs` | `stateio.script` `identity_observation` (`identity-observation-*`, plus `-encoded-surrogate-divergence`) | `valid` | `undecidable`, with the refusal |
| `load_config` | `git.load_config` (`load-config-*`) | the config as read | `default_config()` |
| `load_config`, no item | the library `protocol.decide` (`decide-no-item-config-*`) | row 1 `plan_start` | row 1a blocked `plan_start_not_tracked` |
| `manual_verdict.rs` | `pure_state._record_manual_stage_baseline` (`manual-baseline-declarations-*`) | `7`, the baseline written | `null`, a `stage baseline not recorded` warning |

The sites read these files:
- the committed registry, for both `gate_reach.rs` rows;
- the committed artifact declarations, for `git_transitions_5g.rs` and `manual_verdict.rs` (the
  encoded-surrogate pin uses the working-tree copy);
- `WORKTREE_IDENTITY.json`, for `claims_io.rs`;
- `WORKFLOW_CONFIG.json`, for both `load_config` rows.

`git.load_config` answers the config itself. At 128 levels the harness's compact frame refuses the
answer (more than 127 levels, DIV-NESTING), so that site's neighbour both sides answer is 127 levels
(`load-config-nesting-127-levels`), and `load-config-nesting-128-levels-divergence` pins the frame.
With a lone surrogate, Python's frame of the config cannot encode it (`UnicodeEncodeError`), which
is Python's recorded answer.

**`_read_json_from_working_tree`.** These sit next to `ps-read-json-from-working-tree-nan` and are
named like it:
- `-lone-surrogate` (DIV-LONE-SURROGATE; Python's frame of the value raises `UnicodeEncodeError`);
- `-nesting-1001-levels` (DIV-NESTING);
- `-nesting-127-levels`, the neighbour both sides answer;
- `-nesting-128-levels-divergence`: the reader reads it, and the compact frame refuses it, as at
  `load_config`.

**The ingest's feedback reader.** `_store_manual_verdict` reads the existing `REVIEW_FEEDBACK.md`
through `read_review_feedback`: `read_text()` under `except FileNotFoundError: return None`. The
Rust reader (`claims_io::existing_feedback`, used by `store_manual_verdict` for
`_ingest_feedback_only_verdict`, `ingest_manual_review_verdict` and so `record-external-result`) now
takes `ENOENT` from `open()` or from `read()` as an absent file, the rule of refactor A's
`feedback_text`. Before, it did so only at `open()`. Every other `OSError` and the
`UnicodeDecodeError` are still raised. A unit test holds it, because no case can make `read()` fail
with `ENOENT`. The test also holds `ENOTDIR`, `ENAMETOOLONG` and `ELOOP` at `open()` and `EISDIR`
at `read()` as raised. On the two-stage ingest (`git5g3-ingb-*`), where nothing reads the file
before `_store_manual_verdict`, five cases hold the raise side and the text:
- `refactor-b1-git5g3-ingb-existing-feedback-self-symlink`: `OSError` `[Errno 40]`;
- `-through-a-file`, a symlink to a path under a regular file: `NotADirectoryError` `[Errno 20]`;
- `-directory`: `IsADirectoryError`;
- `-unreadable`: `PermissionError`;
- `-bom`: the verdict after a UTF-8 BOM. The text then differs from the verdict, and Python writes
  it (`feedback_written: true`).

An `LD_PRELOAD` `read()` hook was run in both processes. It fails only reads of
`REVIEW_FEEDBACK.md`. Over the 434 cases of the `protocol-p7-rer-*`, `git5f-ingest-*` and
`git5g3-ing*` families:
- `ENOENT` at `read()`: every case agrees (425 `PASS`, 9 `DIVERGED`). The reader before this change
  fails 25.
- `EIO` at `read()`: every case agrees.

**Near misses at the acceptance evaluation.** These are valid states, on slice P5f's fixture, each
one input away from an existing case. Each runs through the library `decide`
(`refactor-b1-near-miss-decide-*`); the two `_acceptance_pr` ones also run through
`gate_policy.evaluate_gate` (`refactor-b1-near-miss-evaluate-gate-*`):

| Case | What it holds | Python |
| --- | --- | --- |
| `content-changed-key-applied` | a fact ahead of the anchor whose `content_changed` key (with the identity at its head, here recomputed) is applied | 38i; the key not actionable |
| `checks-failed-unsorted-key-applied`, `checks-failed-unsorted` | two failing checks stored unsorted; `cause_key` sorts them, so the applied key matches | 38i; without the key 38d |
| `reopen-on-without-checks-failed` | an adopted policy whose `reopen_on` leaves `checks_failed` out, and a red fact | 38i; no reopen |
| `equal-content-not-descending` | the technical approval at HEAD, the fact at an earlier commit of the same content (equal, not descending) | `pr_fact_current` unmet |
| `ahead-checks-pending`, `ahead-checks-pending-needs-approval` | a fact ahead of the anchor with checks pending, or undecided where approval is required | `obtainable` empty |

**`content_current`'s guard (`r-cc-null-current`, #397).** The guard is `current_id is not None` in
`ctx.content_current`. It is equivalent: no input reaches `content_current` with a `None` id.
- Rows 11, 11a and 13 call it with `ctx.P()`, at the ready plan phases, at `"2.1"` and `"2.2"`.
  There the publication status answers one of these:
  - row 2: the fresh id, equal to the bound one, a `str`;
  - row 3: the manifest's `review_content_id`, which verification refuses when it is absent and
    requires to equal the fresh digest, so a `str`;
  - rows 4a to 4c: blocking statuses, which row 10 answers before row 11;
  - row 4d: an exception, which row 10 refuses.
- Slice P5e calls it with `ctx.I()`, always a `str`.
- No function-level op reaches those rows' predicates outside their phases.

#397's review said the guard is reachable through P5c's `P()`. That remark is superseded by the
evidence here:
- `PROBES`: over every case of the corpus, function-level ops included, a build that panics on any
  call of `content_current` changes 312 cases (slices P5c, P5e, P6, P9a to P9d), and a build that
  panics on a `None` id changes none.
- `null_current.py`: 180 targeted states through the library `decide` and `op_next_action`, at rows
  11, 11a and 13, the three ready phases and both versions. They try:
  - the manifest or the whole bundle missing;
  - the manifest's `review_content_id` absent, empty or the text `None`;
  - `plan_review_binding` absent, or its bound id `null`;
  - the plan document missing;
  - the binding as a string, a list, an `int`, an empty object or with no `bound`;
  - and two combinations of these.

  Each holds a `REVIEW_FEEDBACK.md` without a `Review content ID`. The answers:
  - row 10 for the bundle and manifest states;
  - row 5 `condition_refused`, or `state_invalid`, for the binding and plan-file states;
  - rows 12, 14 or 15 for an absent binding.

  Python and Rust agree on all 180. Eight of them reach `content_current`, all with a `str`.

**The recorder's repository argument.** `record.py`'s `Session.snap` read a repository as
`getattr(repo, "root", repo)`. A `pathlib.Path`'s own `.root` is its anchor, `/`. `root_of` now
takes:
- a `str` or `os.PathLike` path (`os.fspath`);
- an object whose `.root` is one (a `ScratchRepo`).

It refuses anything else, and a path that is not text, with `TypeError`. `selfcheck_record.py` takes
one step with a `ScratchRepo`, a `Path`, a `str` and a `.root` path. All four give the same step,
and each is rebuilt and replayed. It also checks that four values that are not paths are refused.
With the old `record.py`, the `Path` step snapshots `/` and fails. Slices P9c and P9d, regenerated
with the fix (`build_fixtures.py`, `gen_cases.py`), give byte-identical `case.json` files for all
119 and 279 committed cases.

**P6 nits.**

| Nit | Closed by |
| --- | --- |
| row 28 named for row 28a in `protocol_reconcile.rs` | refactor A (#397) |
| the reconcile test's skip at `protocol_reconcile.rs:610` | refactor A (#397): the test runs on a git root and allows no exception |
| row 28 named for row 28a in this file's P6 section | this part |
| `functional.prepare` at `AWAITING_FUNCTIONAL_REVIEW`, and the milestone-complete next decision | slice P9a (#394), its table of P6's to-dos |
| `TestUnawareConsumer` | slice P9b (#393), the `unaware` family |
| the P6 wrappers' `now` patching, the pending-row unit test | no longer apply: the P6 wrappers patch no clock, and slice P9a retired the pending rows |
| P6's fuzz answers no `gate_reached` | kept as it is, see below |

P6's fuzz builds every state on a one-commit repository with no bundle, verdict or policy history.
At every (phase, version) pair of that fixture, with and without a rejection marker, `decide`
answers no gate row, so no reconcile there can answer `gate_reached`. A 2,000-sample rerun (seed
20261211) gave 0 `gate_reached` and 0 mismatches. `gate_reached` is covered elsewhere:
- slice P9a's reconcile fuzz (1,062 of 20,000 inputs);
- slice P9c's history fuzz (719 calls);
- slice P9d's history fuzz (999 calls);
- P6's 48 classifier-wiring cases.

**Documents.**
- `protocol-p5e-decide-registry-nesting-128-levels` is restored: its generator writes it unchanged.
  It is cited by the P5e text and by DIV-NESTING, and the slice's trim had dropped it.
- The P6 section names row 28a.
- The P5d section's accessor note now names refactor A's rule.

**CI headroom.** These are the full-mode parity shards of the latest main runs of `rust.yml`
(`timeout-minutes: 120`), read with `gh run view --job <id> --log`. The `both` and `check` times are
the shard's own `parity.py both: N s` and `parity.py check: N s` lines. The shard time is the
`Parity shard` step, from its start to its end.

| main head (run) | Shard | `both` | `check` | Shard step | Headroom |
| --- | --- | --- | --- | --- | --- |
| `b6814206da`, P9d (48747632364) | 1 | 51.0 min | 4.2 min | 55.1 min | 64.9 min |
| | 2 | 38.3 min | 2.6 min | 40.9 min | 79.1 min |
| `0f292894c6`, refactor A (48727251064) | 1 | 62.9 min | 4.5 min | 67.3 min | 52.7 min |
| | 2 | 35.7 min | 2.5 min | 38.2 min | 81.8 min |
| `57f5181f0f`, P9c (48708931303) | 1 | 42.2 min | 3.3 min | 45.5 min | 74.5 min |
| | 2 | 47.7 min | 3.4 min | 51.1 min | 68.9 min |

Each shard runs about 20,080 cases. Shards of the same size took from 38 to 67 minutes, so the
spread is the runners' own. The longest shard left 52.7 minutes of the 120. This part's 55 cases
take 14 s of `both` and 11 s of `check` run serially (`--jobs 1`), so they add less than 10 s to a
shard.

Evidence (`rust/parity/tools/refactor_b1/`):

- 55 new cases: the 54 of `gen_cases.py` and the restored P5e case. They are 27 pins (7 DIV-FLOAT,
  10 DIV-LONE-SURROGATE, 10 DIV-NESTING), each `DIVERGED` with Python's answer in `expected/`, and
  28 that pass. `gen_cases.py --check` holds each recorded answer to what its case is for. The
  generator also wrote four `evaluate_gate` twins of the decide-only near misses; they killed no
  mutant (the acceptance evaluation reads no reopen key), and were not kept. Four of the cases put
  an existing feedback path that cannot be read (a directory, a file without read permission) in
  front of `_ingest_feedback_only_verdict` and the feedback-only ingest: both sides raise, at the
  read that comes before `_store_manual_verdict`. Five more do the same on the two-stage ingest
  (above).
- `mutants.py`, 32 mutants. Each was run against every case of `rust/parity/cases` under
  `check --require-rust` and against the workflow-core unit tests. All 32 are killed, none is equivalent,
  and the kill sets are the same on the generated set and the kept set (the four `evaluate_gate`
  twins killed nothing). They cover:
  - the five sites, value-level: a refusal given Python's answer, its text and its class (each
    killed by the new pins, and some by earlier cases too);
  - the state reader's refusal as a `ValueError` or as an absent file;
  - the ingest's feedback reader: the reader before this change; as absent, any `OSError`,
    `EACCES`, `ENOTDIR`, `ENAMETOOLONG`, `ELOOP`, `EISDIR` from `read()` and an undecodable file; a
    leading BOM stripped; newlines kept. Each is killed: the `git5g3-ingb` cases kill the
    `OSError`, `EACCES`, `ENOTDIR` and `ELOOP` mutants, `-bom` kills the BOM mutant, two earlier
    cases kill the newline mutant, and the unit test kills every one but the BOM mutant. The fuzz
    below also kills the reader before this change and the `OSError`, `EACCES`, undecodable and
    newline mutants;
  - refactor A's four `_read_json_from_working_tree` mutants: two are killed by the two new pins and
    `-nan`, and two by the unit test;
  - the #398 review's five acceptance mutants, each killed by a near miss.

  `EQUIVALENT` holds `r-cc-null-current`, which survives every case and the unit tests. `PROBES` are
  the two whole-corpus probes described above.
- `fuzz.py`: an exact oracle over the ingest's feedback reader. Seeds 71001 to 71004, 750 cases
  each: 3,000 cases, each run with no hook and with `ENOENT`, `EIO`, `EACCES` and `EISDIR` at
  `read()`. That is 15,000 runs and 0 mismatches. The cases' forms were 1,649 written, 451 no-ops,
  259 `FeedbackOwnedByOtherWorkItemError`, 221 `IsADirectoryError`, 220 `PermissionError` and 200
  `UnicodeDecodeError`. The oracle is sensitive: on seed 71001, the reader before this change gives
  452 mismatches under `ENOENT`, and each of the four other feedback mutants gives between 8 and 182
  under one or more of the five conditions.

```sh
RB=rust/parity/tools/refactor_b1
python3 "$RB/gen_cases.py" rust/parity/cases "$SCRATCH/b1"
python3 rust/parity/parity.py record "$SCRATCH/b1" --jobs 4
ls -d "$SCRATCH"/b1/*-divergence \
  "$SCRATCH"/b1/ps-read-json-from-working-tree-{lone-surrogate,nesting-1001-levels} \
  | xargs -n1 python3 rust/parity/parity.py record-rust
python3 "$RB/gen_cases.py" rust/parity/cases "$SCRATCH/b1" --check
python3 "$RB/run_mutants.py" rust/parity/cases "$SCRATCH/mut" "$SCRATCH/mut.json"
python3 "$RB/run_mutants.py" rust/parity/cases "$SCRATCH/mut" "$SCRATCH/eq.json" --equivalent
python3 "$RB/run_mutants.py" rust/parity/cases "$SCRATCH/mut" "$SCRATCH/probes.json" --probes
python3 "$RB/null_current.py" . "$SCRATCH/null"     # then parity.py both, with each probe build
python3 "$RB/selfcheck_record.py" "$SCRATCH/selfcheck"
for seed in 71001 71002 71003 71004; do
  python3 "$RB/fuzz.py" gen "$SCRATCH/fz/$seed" "$seed" 750
  python3 "$RB/fuzz.py" run "$SCRATCH/fz/$seed" "$SCRATCH/failread.so" "$SCRATCH/fz-$seed"
done
```

`failread.so` is the `read()` hook: `read()` on a descriptor whose path ends in `REVIEW_FEEDBACK.md`
fails with `FAILREAD_ERRNO`; build it from `failread.c` with `gcc -shared -fPIC -o failread.so
failread.c -ldl`.
