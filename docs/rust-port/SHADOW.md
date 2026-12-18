# Rust port: shadow history replay (slice S1)

> For: the two orchestrator lanes and the owner. How to run the read-only shadow replay of the Rust front ends against a target repository's own installed Python Workflow, how to read its ledger, and how the 4-week clock is counted. The tool is `rust/shadow/shadow.py` (stdlib only); it is temporary and is deleted at cutover.

## What it does

For a target repository (a lane repository using the Workflow), the runner:

1. Clones the target into a scratch directory (`git clone --no-hardlinks`). The target is only read: every git command that writes (`checkout`, `clean`) runs through one function that refuses any path that is not a clone this tool made under the scratch root (a marker file in the clone's git dir names the clone's own path). The scratch root and the target must not contain each other, and the state dir and the ledger must not be inside the target.
2. **History mode** (`--last N` or `--range A..B`): checks out each commit touching `docs/ai-workflow/WORKFLOW_STATE.json`, oldest first, then `git clean -ffdx`.
3. **Branch mode** (`--branches N`): the same for the last N such commits on the target's other local branches (for example `milestone/<id>`) that are not reachable from its `HEAD`. `main` is squash-merged, so items mostly reach it already complete; the in-flight phases are on the branches. Rows have mode `branch`.
4. **Live mode** (`--live`): checks out the target's current `HEAD` and copies its `.ai-review/`: regular files and directories only. A symlink is neither followed nor kept; its path is recorded in the row's `live.skipped_links`. Uncommitted changes to tracked files are not copied; the row's `live.uncommitted` records the target's state: the sha256 of its `git status` (read with `--no-optional-locks`, so git does not refresh the target's index), the number of modified tracked files and whether the state file is one of them (common at a gate).
5. At each checkout, runs every read-only operation twice, once with the target's own installed Python (`scripts/workflow_protocol.py` and `scripts/workflow_state.py` at that commit, with `python3` from `PATH`) and once with the Rust front end, with the same argv after the program and the same environment: `PATH`, `LANG=C.UTF-8`, `GIT_CONFIG_NOSYSTEM=1`, `GIT_TERMINAL_PROMPT=0`, `PYTHONDONTWRITEBYTECODE=1`, and a scratch `HOME` and `TMPDIR` at fixed paths, emptied before each call. No credentials are passed, so an operation that would ask the forge sees no `gh` login on both sides. Each call has a 120 s timeout.
6. Before and after each side, takes a snapshot of the clone (its `git status --ignored --untracked-files=all` plus each listed path's size and mtime). A side that changed the clone is recorded in `clone_changed` and makes the pair a DIFF: Python runs first, so a write would otherwise change Rust's input unseen.

The operations, per checkout:

| front end | operation | how often |
|---|---|---|
| protocol | `describe`, `verify`, `next-action` | once |
| protocol | `next-action --work-item <id>`, `resolve-artifact --work-item <id> --kind <k>` for every kind `describe` lists | per item |
| state CLI | `--plan-review-publication-status`, `--finding-dispositions`, `--acceptance-gate` | per item |
| not ported (recorded, not run) | `workflow_backlog.py status`, `next`, `check`; `workflow_retention.py report --json` | once |
| not ported (recorded, not run) | `workflow_fingerprint.py --resolve-feedback-path <id>` | per item |

The protocol calls pass `--protocol-major 1 --repo-root <clone>`; the state CLI runs with the clone as its working directory. The items are, in history and branch mode, those whose entry differs from the parent commit's state plus the active item (`--items all` takes every item); in live mode, every item.

## Building the pinned binaries

D-003: no Rust release exists during the port, so the shadow runs a build of a pinned commit. `pin` builds the binaries itself, into a fresh target dir of its own, so a pin cannot carry a stale build from another commit. From a clean checkout of this repository at that commit (never set `CARGO_TARGET_DIR`; under a memory cap, D-013):

```bash
CARGO_BUILD_JOBS=4 systemd-run --user --scope -q -p MemoryMax=5G -p MemorySwapMax=1G -- \
  python3 rust/shadow/shadow.py pin --tree . --out <pin-dir>
```

`pin` refuses a tree with uncommitted changes under `rust/crates` or the workspace files, deletes any earlier `build.json` in `<pin-dir>`, runs `cargo build --release --locked --target-dir <pin-dir>/cargo-target -p workflow-core --bin workflow-core-protocol-cli --bin workflow-core-state-cli` in `rust/` with that target dir deleted first, refuses a tree that changed during the build, copies the two binaries from `<pin-dir>/cargo-target/release` into `<pin-dir>`, deletes the target dir and writes `build.json`: `built_by`, the cargo arguments, the commit, the release the Rust port implements (`WORKFLOW_RELEASE` of `protocol_constants.rs`) and each binary's sha256. The explicit `--target-dir` overrides `CARGO_TARGET_DIR` and a cargo-config `build.target-dir`; when the binaries are not in it after the build, `pin` refuses. Every pin is a full build. `run` refuses a `build.json` without `pin`'s marker (`built_by`) and binaries whose sha256 differs from `build.json`'s; it cannot tell a hand-written `build.json` with matching digests from one `pin` wrote.

A target that installs a Workflow release newer than the pinned build's gets DIFFs (and no counted rows): a new Workflow release needs a port update and a re-pin.

## Running it

```bash
python3 rust/shadow/shadow.py run --target <repo> --rust <pin-dir> --scratch <scratch-dir> \
  --state-dir <state-dir> --last 100 --branches 50 --live
python3 rust/shadow/shadow.py summary --state-dir <state-dir>
```

The **scratch directory** holds the clone and the per-call `HOME` and `TMPDIR`; it can be deleted after a run. The **state dir** (`--state-dir`, or `SHADOW_STATE_DIR`) is durable and lives outside every target; it is never committed to a target. It holds the run index `index.jsonl`, the ledgers (`<repo-name>.jsonl` by default, appended to; `--ledger` sets another path outside the target), each run's summary and `<repo-name>-diffs/`, one directory per DIFF (`<run>-NNNN`) with the row (`record.json`) and both sides' stdout and stderr. The run writes a DIFF row first and then its directory, under a temporary name (`.partial-<run>-NNNN` in the state dir) renamed into place, so a directory is complete or absent; a leftover `.partial-*` directory can be deleted. The run prints the sha256 of the index line it appended last (`index_head`, also on stderr); record it outside the state dir (see The run index). The run exits 1 when any pair is a DIFF, 2 on a refusal.

Times are UTC: the run id (`YYYYMMDDTHHMMSSZ-<6 hex digits>`, unique per run), the run date the clock compares, and the default date of a decision.

## The ledger

One JSON object per line and per operation (schema 3). Keys, in order: `schema`, `run`, `target`, `root_commits` (the root commits of the target's `HEAD`: its identity), `mode` (`history`, `branch` or `live`), `commit`, `installed_release` (the target's `.workflow-manager/installation.json` at that commit, else the script's `WORKFLOW_RELEASE`), `rust_build_commit`, `rust_release`, `cpython`, `item`, `phase` (the item's phase at that commit), `front_end` (`protocol`, `state` or `none`), `op`, `argv` (after the program, identical on both sides), `exit` (per side), `sha256` (stdout and stderr per side), `class`, `normalizers` (name to the number of values it replaced, both sides together), `seconds` (per side), `abnormal` (per side: `timeout`, `spawn failure`, `signal N`, `panic (exit N)`, `clone changed`, or null), `clone_changed` (per side), `live` (live mode only: `uncommitted` and `skipped_links`) and `detail` (the compare's first difference and diff, for `older-release` and `DIFF` only).

## The classes

- `identical`: stdout, stderr and the exit code are byte-identical, and neither side is abnormal.
- `identical-after-normalizers`: identical once the normalizers declared for the front end are applied. Only `rust/parity/parity.py`'s closed set is used, imported, validated by its `parse_use` and applied by its `normalize` and `compare` (D-005). Today the only use is `workflow-release` at `stdout:$.workflow_release` and `stdout:$.result.workflow_release` on the protocol (D-022); the state CLI has none. Each use is counted in the record. When it fires, the raw values are checked: the Python side must name the target's installed release and the Rust side the pinned build's `rust_release`, else the pair is not identical.
- `older-release`: still different after the normalizers, and the target's installed Workflow release at that commit is older than the release the Rust build ports. Evidence only: never counted for the clock, its `detail` stays in the ledger.
- `not-ported`: an operation the Rust front ends do not serve yet; nothing runs.
- `DIFF`: everything else. Always a DIFF, whatever the release: a timeout, a spawn failure, a signal, a Rust panic (exit 101 or a `panicked at` message), a write into the clone. Also an unknown or newer installed release, and an interpreter other than CPython 3.14 at the ported release. The tool never explains a DIFF.

`python-version` is not a class the tool assigns. Under the D-002 addendum it is a difference traced to the CPython interpreter version, so it exists only as a recorded decision on one DIFF row (see Decisions).

The summary counts the commits (checkouts), the calls, the items seen, the items seen through `MILESTONE_COMPLETE` (exercised in another phase and later in `MILESTONE_COMPLETE`), the calls per class and per operation, and the time per side.

## What it does not cover

- Write operations (`record-external-result`, `reconcile`, the state CLI's `--satisfy-acceptance`, `--write-findings-record` and `--commit-gate-policy-floor`, the generator, `backlog accept`, `retention ... --apply`): slice S2.
- In-process library calls the agents make through `state_transaction`: slice S3.
- Forge reads run without credentials.
- CI: the tests are not wired into CI yet (that needs a shared workflow file).

## The 4-week clock

By the owner's decision on question Q-O4 (answer A), the 4-week shadow clock started on 2026-12-11 for the two ported surfaces, `protocol` (the protocol CLI) and `state-cli` (the state CLI). It covers the history replay and live mode in workflow-manager and workflow-controller. RepFlow is excluded; workflow is a replay target for evidence only and does not count. The rest of the port continues in parallel, and the shadow keeps checking that the responses match.

`rust/shadow/clock.json` records, per surface, the start date, the resets and the other decisions. The later surfaces (`generator`, `fingerprint-cli`, `backlog`, `retention`) have no start date yet; each gets its own when it is ported, and needs a replay plus at least one week live.

A ledger row belongs to a surface by its front end (`protocol`, `state`), or, for a `not-ported` row, by the tool its operation names.

**What counts** (agreed by the Manager and Controller lanes, 2026-12-11). A row advances its surface's clock and its 10-item count only when all of these hold: its repository is a clock repository, known by its name and by the root commit `clock.json` pins for it (`clock_repositories`); its run date is on or after the clock start; the target's installed release equals the release the pinned build ports (read from `build.json`); and the interpreter is CPython 3.14. Every other row stays in the ledger and is reported under its reason (`evidence-repository`, `unknown-repository` (a clock repository's name without its pinned root commit, for example another repository cloned into a directory of that name), `before-clock-start`, `older-release`, `newer-release`, `unknown-release`, `cpython-<version>`); it advances nothing. So a repository counts only from its first commit on the ported release.

- Run note: workflow-controller moved to Workflow 2.29.22 at its `main` commit `012e927d77363b9ef77499b1a6282f3769b1cdd4` (PR #400, 2026-12-11). Its rows count from that commit on; its earlier rows (2.6.0 to 2.29.3) are `older-release` evidence.

`summary --state-dir <state-dir>` reports, per surface: the start, the current clock start (the last reset, else the start), the days since it, the resets and decisions, the counted rows (calls per class, items seen, items seen through `MILESTONE_COMPLETE` against the target of 10, unexplained DIFFs), the evidence-only rows per reason, per repository the counted and evidence-only rows, its first counted commit and the installed releases seen, a line for each clock repository that adds no clock evidence, the days with live runs per ISO week per repository, and a status. A decided DIFF is shown as `DIFF (<decision>)`.

**Status.** `clean` needs: the run index check passes, the surface has counted rows, and the surface has no unexplained DIFF. An unexplained DIFF is a DIFF row without a decision that passes every rule above against the surface's original start date, not its last reset: a reset moves the start of the counted rows, but it covers only the row it decides, so an undecided DIFF from before it still blocks the clock (listed under `unexplained_before_reset`). Otherwise the status says why (`NOT CLEAN: ...`, `no clock evidence`, `not-started`). `summary` exits 0 only when every started surface is `clean`, else 1. Any other evidence-only DIFF is reported (`evidence_only.unexplained_diffs`) but does not block the clock.

## The run index

Ledgers are scratch-like files, so `run` records each run in `<state-dir>/index.jsonl` (schema 2), two lines per run:

- `started`, appended before the run's first row: the run, the target, its root commits and `HEAD`, the ledger's absolute path, its row count and sha256 before the run, the build and the interpreter;
- `finished`, appended after its last row: the same, plus the ledger's row count and sha256 after the run, the class counts and the ledger lines of the run's DIFFs.

Each index line holds the sha256 of the line before it. Runs of several targets may share a state dir (the index is appended to under a lock); one ledger takes one run at a time: a run is refused while another run on its ledger is open, a check made under the lock.

`summary --state-dir` reads every ledger the index names, never a list given by hand, and fails the check (no clean clock, exit 1) when: an index line is not JSON, not a schema-2 line or breaks the hash chain; a run started and has neither a `finished` nor an `abandoned` line; a ledger is missing; a ledger's sha256 or row count differs from its last run's; a run started from a ledger state the index does not record; a `<repo-name>-diffs/` directory belongs to a run the index has no started line for; a finished or abandoned run's diffs directories and its DIFF rows disagree (a directory whose `record.json` is not one of the run's DIFF rows, a DIFF row without its directory, DIFF lines other than the index records, or a directory count other than the number of DIFF lines); or `--expect-head` names a line that is not in the index. `--expect-head` takes exactly 64 lowercase hex digits; an empty or malformed value is refused (exit 2), so an unset shell variable cannot switch the check off. `summary LEDGER...` reads ledgers given by path for inspection only and never reports a clean clock.

**A run that did not finish** (killed, timed out, crashed) leaves its `started` line open, and `summary` fails until an orchestrator acknowledges it: `decide --state-dir <state-dir> --abandon-run <run> --reason "<why>"`. It is refused unless the run is open, the ledger still begins with exactly the rows it had when the run started, every row after them is complete, and the run's rows still hold its DIFF evidence: every one of its `<run>-NNNN` directories must match a distinct DIFF row of the run, and every DIFF row must have its directory, except the run's last row (a writer stopped between that row and its directory). It appends an `abandoned` line with the reason, the date, the ledger's row count and sha256 now, the class counts, the DIFF lines of the run's rows and the DIFF line without a directory, if any. Those rows stay in the ledger and are read like any other: each DIFF among them needs its own decision. `run` refuses a ledger that fails the check, so the next run on that ledger waits for the acknowledgement.

**A partial last row.** A writer killed inside a row (a row longer than the 8 KiB write buffer is written in pieces) leaves a last line without its newline, and abandon refuses the ledger. Cut only that incomplete final line, the bytes after the last newline, and nothing else:

```bash
python3 -P -c 'import sys; p = sys.argv[1]; d = open(p, "rb").read(); open(p, "wb").write(d[:d.rfind(b"\n") + 1])' <ledger>
```

Never cut whole rows (for example `head -n <rows_before>` to "drop the failed run"): the run's complete rows are its evidence, and each DIFF among them must stay to be decided. A cut that removes a DIFF row whose directory exists is refused. The partial row itself has no directory (the directory is written after the row), so cutting it loses no recorded DIFF.

**Trust boundary.** The index catches accidents and naive edits: a dropped or edited line in the middle, a changed or dropped ledger, a run that did not finish. It does not catch a rewrite by someone with write access to the state dir: dropping the last lines together with their rows, or rewriting the whole chain, leaves a consistent index; so does deleting an open run's DIFF rows together with their diffs directories, or its `started` line together with its directories. A repository's identity is that its `HEAD`'s root commits include the pinned one, not that they are exactly it: a repository that merged the pinned root commit into an unrelated history counts too (a deliberate construction, inside this boundary). So the head lives outside the state dir: `run` prints the sha256 of its last index line (`index_head`) and `summary` reports the current one (`index_last_line_sha256`). Record it with each weekly report and each decision (in the report or the commit message, never only in the state dir), and pass the last recorded one to `summary --expect-head <sha256>`: that line must still be in the index, and the hash chain makes everything before it unchanged. Lines after the recorded head are covered only once a later head is recorded.

## Decisions

The tool never explains a DIFF and never resets a clock; the orchestrators classify each DIFF and record the decision on its ledger row:

```bash
python3 rust/shadow/shadow.py decide --state-dir <state-dir> --ledger <ledger> --line <N> \
  --decision port-error|not-a-port-error|python-version --reason "<why>" [--date YYYY-MM-DD]
python3 rust/shadow/shadow.py reset --state-dir <state-dir> --ledger <ledger> --line <N> --surface protocol \
  --reason "<why this is a port error>" [--date YYYY-MM-DD]
```

- `port-error` (also `reset`): a real port error. It is appended to the surface's `resets` and restarts that surface's clock from its date.
- `not-a-port-error`: for example a frozen-Python defect (`defect:<id>`) or a difference a named normalizer should cover; the reason says which. Appended to `decisions`.
- `python-version`: a difference traced to the interpreter version (D-002 addendum). Refused on a row that ran on the reference CPython 3.14.

A decision names one row: the sha256 of its ledger through that row (the ledger's first N lines, unchanged by later runs appending to it), its line N and the row's own sha256. The key is content only: a row at another line, or after other rows, is not covered; a ledger whose first N lines are byte-identical to the decided one's shares the key (unique run ids make that unreachable without a hand-made file).

A decision is refused for: a row that is not a DIFF; a ledger the run index does not record, one changed since its last run, or one with an open run; a row that already has a decision; an empty reason; a date before the row's run date or after today (the real UTC date: there is no option to set today); for `reset`, a row of another surface; and, for `port-error`, a surface that has not started. The entry records the decision, the date, the reason, the ledger's file name (the ledger itself is not committed), its sha256 through the row and the line, the row's sha256 and its identifying fields (run, target, mode, commit, operation, argv, item, installed release, Rust build commit, interpreter), so it stands on its own once the ledger is gone. The edited `clock.json` is committed like any other change. "Zero unexplained differences" is then provable: every DIFF of a row that counts against the surface's original start has a decision, the run index shows no ledger was dropped or changed and no run left open, and `--expect-head` ties the index to a head recorded outside it.

## Tests

`python3 -m unittest rust/shadow/test_shadow.py` (stdlib, no network, no Rust build): the classifier on synthetic pairs (the abnormal results at every release, the raw release check, `older-release`, no automatic `python-version`), the ledger schema, the live-mode copy and its symlinks, the uncommitted flag, the clone snapshot, the write refusals, the state dir and ledger refused inside the target, the branch commits, `pin` with a stub cargo and the refused pins (including a stub that honours only `CARGO_TARGET_DIR`), an end-to-end run with stub front ends and its run index, the counted and evidence-only rows, the repository identity, the clock status (including the undecided DIFF before a reset), the decisions, their refusals and their row key, the run index checks, the interrupted run and its acknowledgement, the diffs directories against the DIFF rows (rows cut or deleted below them, a partial last row over 8 KiB, a last DIFF row without its directory), and `--expect-head` and its format.

## S2a. Synthetic write replay

`run-writes` generates synthetic invocations from real historical
`WORKFLOW_STATE.json` snapshots and their Git checkouts. It uses S1's
`--last` history selection and defaults to the changed and active items in
each snapshot. Use `--items all` to probe every item. Replay of real
invocations comes later, when the shadow phase captures them during lane use.

| Operation | When generated | Synthetic input |
|---|---|---|
| `protocol record-external-result` with a plan or implementation verdict | The manual verdict row for the item's phase and governing version | An approval bound to the item's review fields. Missing review manifests and plan archives are synthesized in scratch. |
| `protocol record-external-result` with functional evidence or a reported PR fact | An item with an implementation anchor and a supported governing version. The PR probe also requires a recognized origin. | A functional result for the anchor or an offline, empty PR query response for it. |
| `state --satisfy-acceptance` | `AWAITING_FUNCTIONAL_REVIEW` or `AWAITING_USER_ACCEPTANCE` | Item ID. Forge queries are unavailable during replay. |
| `state --write-findings-record`, `state --commit-gate-policy-floor` | `MILESTONE_COMPLETE` | Item ID and the checkout's committed inputs. |

The history run used the latest 30 state commits each from workflow-manager,
workflow-controller and the Workflow evidence repository. Supplemental runs
used four P7 fixtures. Counts are rows that changed the checkout snapshot
and rows that moved HEAD, respectively.

| Operation | History tree changed / HEAD moved | Fixtures tree changed / HEAD moved |
|---|---:|---:|
| Functional evidence | 88 / 0 | 2 / 0 |
| PR result | 88 / 0 | 0 / 0 |
| Findings-record | 0 / 0 | 0 / 0 |
| Gate-policy floor | 0 / 0 | 0 / 0 |
| Plan review verdict | 0 / 0 | 2 / 0 |
| Implementation review verdict | 0 / 0 | 1 / 0 |
| Satisfy acceptance | 0 / 0 | 1 / 0 |

Findings-record and gate-policy floor returned matching no-op results in
history. The acceptance fixture returned a matching refusal.

The probe inputs and run references are derived from the commit and the
stored item. The runner preserves committed review inputs and state. Each
probe starts from two independent scratch checkouts of the same commit, with
identical synthesized inputs. The runner requires Linux Bubblewrap and Git and
uses Bubblewrap to give both invocations the same absolute checkout path.
For synthetic writes, the replay runs with a private HOME and namespace and does not trust the clone's Git configuration.
It refuses with exit 2 if either dependency is missing or the trial call fails.
A sandbox launch failure on a probe is a port error even when both sides fail.
Both front ends get the same Git
identity and dates. The Python side uses the verified
`oracle.frozen_scripts()` tree and the FG3 traceback convention. The Rust
side runs the unified `workflow` binary.

```bash
build_commit=$(git rev-parse HEAD)
(cd rust && CARGO_BUILD_JOBS=4 cargo build --locked --bin workflow)
PARITY_FROZEN_SCRIPTS=/path/to/verified/frozen/scripts \
python3.14 -B rust/shadow/shadow.py run-writes --target /path/to/lane \
  --rust rust/target/debug/workflow --build-commit "$build_commit" \
  --scratch /path/to/scratch --state-dir /path/to/replay-state --last 30
```

The runner uses a locally provisioned oracle. See
[Which Python tree](../../rust/parity/README.md#which-python-tree) for the
release pin and cache. `--build-commit` is the caller's declaration of the
source commit used for the build. The ledger records the actual binary hash.

The comparison covers stdout, stderr, exit status, and every working-tree
entry, including ignored files, deletions, symlink targets, and file modes.
It compares Git HEAD and staged entries separately from the worktree.
Matching refusals are passes. Scoped `utc-now` normalizers apply to the
fields written by the selected operation when both values have the same
format and each falls within its invocation's observed time window.
The replay verifies any dependent state digest or Git commit before
comparing its normalized form. A registered divergence must match a CLI
pin's Python and Rust streams, exit codes, and asymmetric tree changes.
Matching is fixture-exact: the whole-file bytes of each asymmetric path must
match the recorded fixture. An unmatched registered divergence is reported as
`port-error` (fails loud) and needs an S1 `decide` rerun decision.
With a non-reference interpreter, `python-version` requires a matching
rerun on CPython 3.14. The runner finds `python3.14` on PATH or uses
`--reference-python`.

Write rows use the S1 index and schema 3 with `mode: synthetic-write` and
one additional `write` object:

- `classification` is `pass`, `normalizer:<name>`, `defect:<id>`,
  `python-version`, or `port-error`. The top-level `class` preserves S1's
  raw result classes, including `DIFF` for explained differences.
- `oracle_release` and `rust_binary_sha256` identify the two executables.
- `inputs` lists paths and SHA-256 digests of synthesized files. The
  `$TMPDIR/shadow-input` argument is expanded inside the scratch invocation.
- `tree_before` and `tree_after` hash the raw checkout snapshots, Git HEAD and
  index. `tree_after` contains a separate digest for each implementation.
  These digests describe the writes, while `clone_changed` retains S1's
  meaning of an unexpected write.
- `head_moved` records whether Git HEAD changed on each side.
- `case` records the divergence pin when matched. `reference` records
  the confirming CPython version, comparison class, normalizer counts, exit
  code, output digests and tree digest for a `python-version` result.

Synthetic write rows never advance S1's clock; they are reported under evidence-only.
The `summary` top-level counters include synthetic rows. The surface counters track clock evidence.
Use a separate `--ledger` for synthetic runs to keep summaries tidy.
`run-writes` exits 1 for a port error and 2 for a runner refusal. Its summary
includes the states checked, states with no eligible probes, exit pairs, and
write classifications. Under `write_operations`, a row counts toward
`tree_changed` if either side's checkout snapshot digest changed and toward
`head_moved` if either side moved HEAD. External-result counts are grouped
by result kind.
Generator, backlog and retention write replay belong to later slices.

The shadow unit suite exercises independent scratch writes, a planted
tree-only difference, and a divergence matched against both registered
recordings. Verdict preparation and the real frozen front ends are covered only
by replay runs, not by unit tests.

### S2b. Backlog replay

For states with a declared backlog file, `run-writes` also synthesizes backlog
`accept` and `generate` calls on independent historical checkouts. It selects
the ready item and an idea when available, with and without a release, and
runs generation with and without `--replace`. It also probes `status`, `next`,
`check`, and preflight for selected items. Selection uses the frozen reference;
the declared generator runs in the sandbox. Arguments and results are recorded
as synthetic evidence. The summary counts states without a backlog and backlog
operation rows, tree changes, and HEAD moves. These rows never advance a clock.

The history replay adds a stale-roadmap `generate --replace` probe for every
state with a backlog, recording the staged page and its digest. Those rows
changed the tree; plain `generate` and `generate --replace` on current roadmaps
were no-ops in history. The unit test uses stubs, so the stale-roadmap probe is
the history evidence for the write path; BK2's parity cases cover it too.

In three 30-state history replays, the manager, controller, and Workflow
repositories had respectively 6, 90, and 6 generate rows, of which 2, 30,
and 2 changed the tree. All 752 rows matched, including 14 after
normalization; no HEAD moved.
