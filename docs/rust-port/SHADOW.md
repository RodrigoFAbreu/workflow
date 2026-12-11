# Rust port: shadow history replay (slice S1)

> For: the two orchestrator lanes and the owner. How to run the read-only shadow replay of the Rust front ends against a target repository's own installed Python Workflow, and how to read its ledger. The tool is `rust/shadow/shadow.py` (stdlib only); it is temporary and is deleted at cutover.

## What it does

For a target repository (a lane repository using the Workflow), the runner:

1. Clones the target into a scratch directory (`git clone --no-hardlinks`). The target is only read: every git command that writes (`checkout`, `clean`) runs through one function that refuses any path that is not a clone this tool made under the scratch root (a marker file in the clone's git dir names the clone's own path). The scratch root and the target must not contain each other.
2. **History mode** (`--last N` or `--range A..B`): checks out each commit touching `docs/ai-workflow/WORKFLOW_STATE.json`, oldest first, then `git clean -ffdx`.
3. **Live mode** (`--live`): checks out the target's current `HEAD` and copies (never links) its `.ai-review/` into the clone. Uncommitted changes to tracked files are not copied.
4. At each checkout, runs every read-only operation twice, once with the target's own installed Python (`scripts/workflow_protocol.py` and `scripts/workflow_state.py` at that commit, with `python3` from `PATH`) and once with the Rust front end, with the same argv after the program and the same environment: `PATH`, `LANG=C.UTF-8`, `GIT_CONFIG_NOSYSTEM=1`, `GIT_TERMINAL_PROMPT=0`, `PYTHONDONTWRITEBYTECODE=1`, and a scratch `HOME` and `TMPDIR` at fixed paths, emptied before each call. No credentials are passed, so an operation that would ask the forge sees no `gh` login on both sides. Each call has a 120 s timeout.

The operations, per checkout:

| front end | operation | how often |
|---|---|---|
| protocol | `describe`, `verify`, `next-action` | once |
| protocol | `next-action --work-item <id>`, `resolve-artifact --work-item <id> --kind <k>` for every kind `describe` lists | per item |
| state CLI | `--plan-review-publication-status`, `--finding-dispositions`, `--acceptance-gate` | per item |
| not ported (recorded, not run) | `workflow_backlog.py status`, `next`, `check`; `workflow_retention.py report --json` | once |
| not ported (recorded, not run) | `workflow_fingerprint.py --resolve-feedback-path <id>` | per item |

The protocol calls pass `--protocol-major 1 --repo-root <clone>`; the state CLI runs with the clone as its working directory. The items are, in history mode, those whose entry differs from the parent commit's state plus the active item (`--items all` takes every item); in live mode, every item.

## Building the pinned binaries

D-003: no Rust release exists during the port, so the shadow runs a build of a pinned commit. From a clean checkout of this repository at that commit (never set `CARGO_TARGET_DIR`; heavy commands under a memory cap, D-013):

```bash
cd rust && CARGO_BUILD_JOBS=4 systemd-run --user --scope -q -p MemoryMax=5G -p MemorySwapMax=1G -- \
  cargo build --release --locked -p workflow-core --bin workflow-core-protocol-cli --bin workflow-core-state-cli
cd .. && python3 rust/shadow/shadow.py pin --tree . --out <pin-dir>
```

`pin` refuses a tree with uncommitted changes under `rust/crates` or the workspace files, copies the two binaries into `<pin-dir>` and writes `build.json`: the commit, the release the Rust port implements (`WORKFLOW_RELEASE` of `protocol_constants.rs`) and each binary's sha256. `run` refuses binaries whose digest no longer matches.

## Running it

```bash
python3 rust/shadow/shadow.py run --target <repo> --rust <pin-dir> --scratch <scratch-dir> --last 100 --live
python3 rust/shadow/shadow.py summary <scratch-dir>/<repo-name>.jsonl [<more ledgers>...]
```

The scratch directory holds the clone, the per-call `HOME` and `TMPDIR`, the ledger `<repo-name>.jsonl` (appended to; `--ledger` sets another path), its `.summary.json` and `<repo-name>-diffs/`, one directory per DIFF with both sides' stdout and stderr. The run exits 1 when any pair is a DIFF, 2 on a refusal.

## The ledger

One JSON object per line and per operation. Keys, in order: `schema` (1), `run`, `target`, `mode` (`history` or `live`), `commit`, `installed_release` (the target's `.workflow-manager/installation.json` at that commit, else the script's `WORKFLOW_RELEASE`), `rust_build_commit`, `rust_release`, `cpython`, `item`, `phase` (the item's phase at that commit), `front_end` (`protocol`, `state` or `none`), `op`, `argv` (after the program, identical on both sides), `exit` (per side), `sha256` (stdout and stderr per side), `class`, `normalizers` (name to the number of values it replaced, both sides together), `seconds` (per side) and `detail` (the compare's first difference and diff, for `python-version` and `DIFF` only).

## The classes

- `identical`: stdout, stderr and the exit code are byte-identical.
- `identical-after-normalizers`: identical once the normalizers declared for the front end are applied. Only `rust/parity/parity.py`'s closed set is used, imported, validated by its `parse_use` and applied by its `normalize` and `compare` (D-005). Today the only use is `workflow-release` at `stdout:$.workflow_release` and `stdout:$.result.workflow_release` on the protocol (D-022); the state CLI has none. Each use is counted in the record.
- `python-version`: still different after the normalizers, and produced by an older Python: either the target's installed Workflow release at that commit is older than the release the Rust build ports, or the interpreter is older than CPython 3.14 (D-002 addendum). The class says where the difference comes from; it does not say the difference is harmless, and its `detail` stays in the ledger.
- `not-ported`: an operation the Rust front ends do not serve yet; nothing runs.
- `DIFF`: everything else, including a timeout on either side and an unknown installed release. A DIFF is never explained by the tool.

The summary counts the commits (checkouts), the calls, the items seen, the items seen through `MILESTONE_COMPLETE` (exercised in another phase and later in `MILESTONE_COMPLETE` within the run), the calls per class and per operation, and the time per side.

## What it does not cover

- Write operations (`record-external-result`, `reconcile`, the state CLI's `--satisfy-acceptance`, `--write-findings-record` and `--commit-gate-policy-floor`, the generator, `backlog accept`, `retention ... --apply`): slice S2.
- In-process library calls the agents make through `state_transaction`: slice S3.
- A write by a read-only operation inside the clone is not detected.
- Forge reads run without credentials.
- CI: the tests are not wired into CI yet (that needs a shared workflow file).

## The 4-week clock

By the owner's decision on question Q-O4 (answer A), the 4-week shadow clock started on 2026-12-11 for the two ported surfaces, `protocol` (the protocol CLI) and `state-cli` (the state CLI). It covers the history replay and live mode in workflow-manager and workflow-controller. RepFlow is excluded; workflow is a replay target for evidence only and does not count. The rest of the port continues in parallel, and the shadow keeps checking that the responses match.

`rust/shadow/clock.json` records, per surface, the start date and the resets. The later surfaces (`generator`, `fingerprint-cli`, `backlog`, `retention`) have no start date yet; each gets its own when it is ported, and needs a replay plus at least one week live.

A ledger row belongs to a surface by its front end (`protocol`, `state`), or, for a `not-ported` row, by the tool its operation names. `summary` reports, per surface: the start, the current clock start (the last reset, else the start), the days since it, the resets, and the calls per class, the items seen and the items seen through `MILESTONE_COMPLETE` of the rows that count: a clock repository, from a run on or after the clock start.

**Resets.** A DIFF that the orchestrators classify as a real port error restarts that surface's clock. The classification is manual; the tool never resets a clock and never explains a DIFF, it only records the decision:

```bash
python3 rust/shadow/shadow.py reset --ledger <ledger> --line <N> --surface protocol \
  --reason "<why this is a port error>" [--date YYYY-MM-DD]
```

`reset` refuses a row that is not a DIFF, a row of another surface, a surface that has not started and an empty reason. It appends to the surface's `resets` the date, the reason, the ledger file name (no path: the file is committed) and line, the row's sha256 and its identifying fields (run, target, mode, commit, operation, argv, item, installed release, Rust build commit), so the entry stands on its own once the scratch ledger is gone. The edited `clock.json` is committed like any other change.

## Tests

`python3 -m unittest rust/shadow/test_shadow.py` (stdlib, no network, no Rust build): the classifier on synthetic pairs, the ledger schema, the live-mode copy, the write refusal, the same argv on both sides, and an end-to-end run with stub front ends, the committed clock, the per-surface counters, and the reset and its refusals.
