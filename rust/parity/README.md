# Parity harness

A temporary tool for the Python-to-Rust port (decisions D-001/D-002 in
`docs/rust-port/DECISIONS.md`). It runs the Python Workflow and the Rust port
on the same case, in a hermetic environment, and compares the results byte for
byte. It is deleted at cutover. Python 3.11+ standard library only; it calls
both implementations as subprocesses.

## Commands

```
python3 rust/parity/parity.py list [<dir>] [--names] [--shard I/N]
python3 rust/parity/parity.py record <case|dir>   # run Python, write expected/
python3 rust/parity/parity.py record-rust <case>  # divergence cases only: run Rust, write expected-rust/
python3 rust/parity/parity.py check  <case|dir>   # run Rust, diff against expected/
python3 rust/parity/parity.py both   <case|dir>   # run both, diff against each other
python3 rust/parity/parity.py binaries [<dir>]   # the {RUST_TARGET}/ binaries the cases run
python3 rust/parity/parity.py coverage <reports-dir> [<dir>] [--cases-from FILE]   # shards ran every case once (see Sharding)
python3 rust/parity/parity.py changed <base> <head> [<dir>] --out FILE   # the cases `both` must run for a change (see Sharding)
python3 rust/parity/parity.py scrub-meta <dir>    # strip absolute paths from recorded meta.json files
python3 -m unittest discover -s rust/parity -p 'test_*.py'   # the harness self-tests
```

`both` compares the two programs with each other, not with the recording: a scene
that is broken itself passes. A change is proven by `check`; `both` comes on top
of it when a recording is new or Python's side is in doubt. A case may hold a
`.gitignore` of its own: add a new one with `git add -f`, or recorded files stay
out of the commit.

Everything below describes the Workflow's corpus. A second product with its own
corpus is a component ("Components", below).

`record`, `record-rust`, `check` and `both` also take `--shard I/N`,
`--jobs P`, `--report FILE`, `--require-rust` and `--cases-from FILE` (see Sharding); `--jobs "$(nproc)"` is the
quick way to run the whole corpus locally.

`<case|dir>` is a case directory, a bare id under `cases/`, or a directory
holding cases (searched recursively). Statuses: `PASS`, `FAIL`, `SKIP`
(`rust-missing`: no Rust command configured or the binary does not exist; never
a PASS), `ERROR` (a harness or case problem), `RECORDED`. The exit code is
nonzero on any FAIL or ERROR (2 for a bad target or case file). `record` runs
Python twice and refuses to write `expected/` if the two runs differ, so a
nondeterministic case is caught at record time.

A mismatch report shows, for each of stdout, stderr, exit code and files, the
first differing byte (offset, lengths, surrounding bytes) and a unified diff
when both sides are UTF-8 text.

## Sharding

CI (`.github/workflows/rust.yml`) splits the corpus over parallel jobs:

- `--shard I/N` selects shard I of N. Each case goes to the shard with the
  lowest estimated load, starting with the longest cases. The case id and
  the shard index break ties. Cases missing from `shard-costs.json` use the
  table median. `list --names --shard I/N` previews the sorted selection.
- `components.py matrix` lists the component with the longest shards first,
  because eight shards run at once and a long one should not start last.
- `--require-rust` makes a SKIP of a case that has a Rust command an ERROR:
  only a case with `"rust": null` (not ported yet) may SKIP, so a shard that
  lacks a binary fails instead of passing with SKIPs.
- `--jobs P` runs P cases at once, in worker processes that share the run's
  private temp root; the output and the report keep the order of the cases.
- `--report FILE` writes JSON: the command, the target, the shard, each case
  run with its status and seconds, the summary and the exit code.
- `--cases-from FILE` runs only the cases of the target whose ids FILE lists,
  one per line (blank lines ignored), before `--shard` splits them; an id that
  is not a case of the target is an error (exit 2). An empty FILE runs no case.
- `coverage <reports-dir> [<dir>]` reads every `*.json` report in the
  directory and, for each of `both` and `check` (`--commands`), fails unless
  shards 1..N each reported once with exit 0 and the cases they ran are
  exactly the cases under `<dir>` (`list <dir> --names`), or with
  `--cases-from FILE` exactly the listed ones: none missing, none
  twice, none foreign, and none with a Rust command SKIPped. It prints the
  summed statuses.
- `binaries [<dir>]` prints the binaries the cases run as
  `{RUST_TARGET}/<name>`, one per line (an error when there is none).
- `changed <base> <head> [<dir>] --out FILE` writes to FILE the ids of the
  cases `both` must run for the change from revision `<base>` to `<head>`
  (below), prints `all` (every case) or `changed` (a subset), and the reasons
  on stderr. It reads only those two revisions, never the work tree.

CI's `parity-shim` job builds exactly the binaries the cases of every component
run (`components.py binaries`) and hands them to the shards as one artifact, so
a case that runs a new `[[bin]]` needs no workflow edit. The shards of a
component (ten for the Workflow, for any other the number in its
`component.json`) assign its corpus by LPT before
selecting live cases on each shard. Each shard installs the binaries, runs
its selected `both` cases and its full `check` slice, then uploads both
reports. Verdict independently verifies coverage and reasons.

Each shard logs `parity-timing ` followed by a JSON phase record and uploads
`timing-I.jsonl` alongside its reports. Phase records contain `component`, `shard`, `phase`,
`start_utc`, `end_utc` and monotonic `elapsed_seconds`. `setup_oracle` covers
case discovery, oracle verification and source setup within the shard command;
the separate CI oracle cache and ensure steps are outside it. `selection_inputs` covers diff, manifest and audit preparation; `live_selection`
covers shard assignment, fingerprint probing and selection. `both` and `check`
cover each suite invocation, including its `report_writing` phase, which is
also logged separately. Bytecode proof runs produce additional records marked
`bytecode`. The JSONL also contains `case` records with `command`, `case_id`,
`bytecode` and `elapsed_ms`, derived from the existing per-case report times
(rounded to milliseconds). Case times are worker durations and can overlap.
Timing records do not participate in selection or verdict verification.

### Refreshing the duration estimates

`shard-costs.json` records per-case worker milliseconds. For each successful
full-mode run, the generator adds each case's `both` and `check` timings,
then takes the median across the runs that measured that case. Use the same
runner type for the input runs. The tables of the Workflow and the Manager use the
two `main` runs below, the Controller's uses the full run 52156016908.

```bash
reports_dir=/path/to/downloaded-reports
for run in 52090033898 52079801479; do
  gh run download "$run" -p 'parity-report-*' -D "$reports_dir/$run"
done
for component in workflow controller manager; do
  python3 rust/parity/regenerate_shard_costs.py --component "$component" \
    "$reports_dir"/{52090033898,52079801479}
done
```

Add `--check` to compare with the committed table and exit 1 if it differs.
CI reports are retained for seven days. For later refreshes, substitute recent
successful full-mode runs with both reports from every shard.

## Trusted recordings and live runs

Every Rust parity run checks the whole corpus against the recorded outputs.
Which cases also run live against Python is decided below.

### What runs live

`live_plan.py` holds the one decision. The shards and the verdict both ask it;
`rust.yml` only passes its inputs, which its `changes` job reads once
(`actions_runs.py plan`). The first row that applies decides:

| the run | live `both` | reason in the report |
|---|---|---|
| the daily run, a dispatch with `force_full` (or a bytecode proof) | every case | `forced-full` |
| a push to `main`, or a dispatch on it, whose commit will publish a release | every case | `release` |
| a push or a pull request while main's newest full live run is not green | every case | `audit-red` |
| the same, with no green full live run in the last 36 hours | every case | `audit-stale` |
| the same, when GitHub gives no answer about those runs | every case | `audit-unavailable` |
| a push without an earlier green commit | every case | `no-green-base` |
| a push or a pull request whose diff cannot be read | every case | `diff-unavailable` |
| any other push to `main` | what changed since the last green commit | `own-directory`, `changed-input` |
| any other pull request | what its diff can affect | `own-directory`, `changed-input` |
| a pull request that affects every Workflow case | the Workflow cases whose own directory changed | `own-directory` |
| a dispatch without `force_full` | what the stamps do not cover | `unstamped`, `digest`, `fingerprint` and so on |

"What changed" is what `parity.py changed` selects ("Broad diff selection",
below): a changed file in the case's directory, or a changed adapter, step tool,
defect entry or stamp that it uses. A deleted case has no live run. When a case is
renamed, the new case runs. A pull request's diff is `HEAD^1..HEAD` of its merge ref.

**The last green commit** is the nearest commit before the push, on `main`'s first
parents, whose newest `CI` run on `main` ended green with its parity coverage
verified. A commit whose run is red, cancelled, unfinished or missing is passed
over, so what it changed runs live again in the next push. The shards fetch that
one commit without its history. A push that is run again as a whole ("Re-run all
jobs") takes no such commit and runs everything live; "Re-run failed jobs" keeps
the first answer.

**A full live run is green** for a component when all its shards ran every case
live and passed, and the verdict verified the coverage. Only full runs count: a
later small run, green or red, says nothing about them. Each job counts by its
latest attempt, so a red shard that was run again and passed is green, and a
run whose jobs are being run again is red until it ends. A full run that was
cancelled is red. A first attempt that has not ended says nothing yet. A failure
that is proven to lie outside the comparison (another component's shard,
`cargo audit`) is neither green nor red; for a forced dispatch it is red, because
its bytecode proof may not have been compared.

GitHub starts a timed run late, and sometimes drops it. After 36 hours without a green
full run every push and pull request runs everything live, with a warning that says
why. The next push to `main` is then itself a full run and ends that state when it is
green. Anyone with write access can also start one:

```bash
gh workflow run rust.yml --ref main -f force_full=true
```

**Pull requests that affect every case.** When the selector says `all` for the
Workflow (a change to `parity.py`, the oracle pin, `rust.yml` or `ci.yml`, for
example), the pull request runs live only the cases whose own directory changed.
The verdict then names the paths in a warning and in the job summary, and does not
fail: a `force_full` run on the integrated candidate is needed before the merge. Any
other component runs its whole corpus live on the pull request instead, so it never
needs that dispatch.

**Stamps** decide only for a dispatch without `force_full`: a case can skip live
`both` when its whole tree matches its stamp in `recording-env.json` and the shard
fingerprint matches the stamp. If fingerprint collection fails, or the shard's
fingerprint matches no stamp, the shard runs its entire slice live. An empty
manifest selects every case.

### Fingerprints and stamps

The fingerprint includes CPython version, build, resolved executable and
stdlib directory, site-packages paths and content digest, Git version,
resolved executable, compression library and system configuration digest,
runner image name and version, OS, kernel, architecture, locale, TZ and umask.
It also includes digests of the frozen payload, the oracle scripts tree, adapters
and wrappers, parity and its normalizers, shared fixtures, harness and gate
code, and the defect register. The Rust toolchain file and `rustc -V` complete
the fingerprint. The manifest stores the canonical fields keyed by their hash.
The JSON manifest keeps stamps sorted by case ID, with each compact stamp on one line
so refreshes produce small diffs. Each stamp records that hash and the case's Git tree digest, including all
inputs, fixtures, and `expected/` and `expected-rust/` outputs.

Each shard writes its fingerprint to both reports. The `both` report lists
which cases ran live and their reasons. Verdict replays the event's selection
using the same inputs and checks the reported fingerprints against the verified
oracle. It checks that `check` covered the whole corpus and `both` covered
exactly the selected cases, each once on its assigned shard.

### Full runs and stamping

A merge needs a full live `both` on the integrated candidate only when
`python3 rust/parity/parity.py changed <main> <candidate> --out FILE` prints
`all` or selects a case the PR did not run live. That covers the CI files that
D-024 names (`CI_INPUTS` in `components.py`). In that case, merge
`origin/main` into the PR branch and dispatch `Rust` from that branch tip. The
dispatch always covers every component.

```bash
gh workflow run rust.yml --ref "$PR_BRANCH" -f force_full=true
```

The Actions run must have `event=workflow_dispatch`, `path=.github/workflows/rust.yml`
and `head_sha` equal to the integrated candidate SHA. In the run's jobs, the
`changes` step **Record explicit full parity request** and the `verdict` step
**Record verified full parity coverage** (every component ran in full) both
report `success` for a green queue dispatch. The `verdict` job must also conclude `success`.

The daily schedule runs full `both` and `check` on main. It is what finds a new
runner image or host tool. Use `force_full=true` to dispatch a main audit
immediately when an image change is announced. R1, cutover and releases require a
green full main audit. `build-and-publish.yml` checks it for a release
(`actions_runs.py release`) and logs the run's number: a release that holds a
compiled program needs the run on exactly its tree. The S1 shadow clock runs
independently.

The maintainer reviewing the daily parity audit prepares the stamp refresh
PR while the reports are available. The schedule produces the evidence and
the `python-checks` job validates the committed manifest.

For the first refresh, or after changes to fingerprinted inputs such as the
shard cost table, use a full run on main that includes those changes. An
earlier run can have green results for the same cases and still have a
different fingerprint. Use the next daily audit or dispatch a run after the
changes land.

1. Choose a completed green run on `refs/heads/main` from a push, schedule or
   manual dispatch that covered the whole corpus in both commands. The
   verdict job records `Record verified full parity coverage` when it
   verifies that coverage. For an on-demand run, use
   `gh workflow run rust.yml --ref main -f force_full=true`. Note the run ID
   and head SHA after it completes.
2. In a clean worktree at the exact run SHA, run the stamping tool within
   seven days, while the report artifacts are available. The tool uses
   `GITHUB_TOKEN` or `gh auth` to verify the run and fetch its artifacts.

   ```bash
   git worktree add -b "$REFRESH_BRANCH" "$WORKTREE" "$HEAD_SHA"
   python3 rust/parity/stamp_recordings.py --worktree "$WORKTREE" --run-id "$RUN_ID"
   python3 rust/parity/stamp_recordings.py --check --worktree "$WORKTREE"
   ```

   No case needs `--keep-live CASE_ID` today. It leaves a case unstamped when
   its checked-out tree differs from its committed digest; the tool suggests it
   when it finds one. Use `--offline-reports` only with test fixtures.
3. Commit `rust/parity/recording-env.json` in a `ci(rust): ...` PR. CI verifies
   the full source run and recomputes each stamped tree digest and fingerprint ID.
   Offline `--check` checks self-consistency only. On a push or a pull request,
   added, changed or removed stamp entries and changes to their fingerprint
   entries select the affected cases for live parity. A source change
   selects all cases stamped under either source. Remove an old stamp when
   changing or deleting a stamped case. A re-recorded case gets a new stamp
   after the next full green main run. Removing the last stamp also resets
   `source` to null.

A red scheduled run, dispatch or full push that is newer than the source of new
stamps refuses that source. Every red scheduled run counts there, whatever failed.
Each scheduled
failure is recorded on the open “Scheduled Rust parity is red” issue with its
run URL and the failed jobs. If both complete report sets are available from
a failed run, the stamping tool can also remove the red cases' stamps.
It exits nonzero and issues zero new stamps in that case.

### Python bytecode proof

`PARITY_BYTECODE=1` enables precompiled bytecode for the parity shard driver.
It defaults to off in CI and requires a green proof in
`rust/parity/bytecode-proof.json`. The driver compiles the standard library, installed
scripts and adapters with that job's CPython at optimisation level zero and
checked-hash invalidation. It gives the Python child a fresh job-local
`PYTHONPYCACHEPREFIX` and keeps `PYTHONDONTWRITEBYTECODE=1`. Standard library
test fixtures and third-party site-packages are excluded from compilation.

The owner or orchestrator needs to dispatch `Rust` on main with
`bytecode_proof=true` before enabling bytecode by default in a follow-up.
Each shard runs full `both` with bytecode off, then repeats full `both` with
bytecode on using the same interpreter and runner. Verdict compares every
case's status, tree digest and normalised output digests for Python and Rust,
including streams, exit code and the file snapshot. It uses the declared
exception category where a case specifies the `py-runtime-exception`
normalizer. At the proof run's head SHA, record the successful comparison with
`python3 rust/parity/stamp_recordings.py --record-bytecode-proof --run-id "$RUN_ID"`.
The tool fetches the proof reports and repeats the comparison. Commit the
resulting file before enabling bytecode. To compare downloaded reports offline, collect the
`bytecode/both-*.json` files from all shards in `WARMED` and point `CONTROL`
at the normal report directory. From a checkout of the tested corpus, run
`python3 rust/parity/parity_ci.py compare CONTROL --warmed WARMED`.

### Broad diff selection for PRs, main pushes and `parity.py changed`

The standalone `changed` command (`EVERY_CASE_INPUTS` and `select_changed`
in `parity.py`) selects the following cases. PR CI uses the same selector for
`HEAD^1..HEAD`, and main-push CI from the last green commit to `HEAD`.

- every case whose directory holds a changed file: `case.json`, `expected/`,
  `expected-rust/`, `input/`, anything. A deleted case is dropped.
- every case with a changed stamp or referenced manifest fingerprint, and every
  stamped case when the manifest source changes.
- every case a changed defect register entry lists, before or after the change
  (an entry added, removed or edited), comparing the merged register
  (`defects/*.toml`, "One file per slice") of each revision. A register that
  does not merge, or any other file under `defects/`, selects every case.
- for a changed slice module of the wrappers, `adapters/wrappers/<slice>.py`
  (`wrapper_selection`; below, "Wrapper modules"): the registry imports every
  slice module, so its top level runs in every function case and its names are
  the registry's. When the change only appends (below; a new import may also
  name a module another adapters file already imports), the function cases
  calling a name it appends, plus one canary function case; otherwise every
  function case. A new slice module is the same, read as appended to an empty
  module after its docstring: the cases calling a name it binds plus a canary,
  or every function case when its top level runs code. A change to the
  registry `adapters/parity_wrappers.py` that only adds
  `from wrappers.<slice> import *` lines for slice modules new at the head
  selects nothing itself (their own selection covers them); any other change
  is read as a wrapper module change, below. A deleted slice module, or
  anything else under `adapters/wrappers/`, selects every case.
- for a changed wrapper module `adapters/<m>.py` (not `py_call.py`): when the
  change only appends (below), the function cases whose `function.python`
  calls a name it appends, plus one canary case of `<m>` (any case importing
  it, so an append that breaks the module's import still fails a case);
  otherwise every function case importing `<m>`. `py_call.py` loads a wrapper
  module only for a case that names it. The oracle scripts and the cases
  do not import these wrapper modules. A new module selects its own cases, unless it shadows a standard
  library module or an oracle module. Either way, when another adapters module
  imports `<m>` (`import pw_common` in `parity_wrappers.py`), directly or
  through a third one, every case of each such module is selected too; an
  adapters module that may import another without naming it (a relative import,
  `importlib`, `__import__`, `eval`, or a use of `sys.modules` other than a
  constant-string subscript or `.get("name", ...)`, which count as importing
  `name`'s top-level module), or that does not parse, selects every case.
  Computed `getattr` or `operator.attrgetter` calls, aliases of either
  function, and renamed imports of `builtins`, `operator`, `getattr` or
  `attrgetter` also make adapter imports unfollowable. This detection is a
  best-effort check of our own reviewed adapter code, not a defence against
  adversarial code; other aliasing forms are not detected.
- every case, for a change to `rust/parity/oracle.json` (the published Python pin),
  the CI files of `CI_INPUTS` in `components.py` (`rust.yml`, `ci.yml` and
  `rust/ci/affected_crates.py`),
  `rust/crates/workflow-pyast/tools/gen_parity_cases.py` (writes the `pyast-*`
  cases), a file under `cases/` that belongs to no case (`_sio/runner.py`,
  `.gitignore`), and anything else in this directory (`parity.py`,
  `adapters/py_call.py`, a deleted or non-module adapters file, `fixtures/`, a
  new file) except `README.md`, `recording-env.json`, the `test_*.py` self-tests and `tools/` (the
  slice analysis tools read the recordings and never write them). The exception is
  `tools/steps/`, the Python reference steps the step cases run: a change under it runs
  `both` over the cases whose Python argv names `{PARITY}/tools/steps/`.
- nothing for a file in another component's folder ("Components", below), but every
  case for any other file under `components/`.
- nothing for anything else. Notably `rust/codegen/`: the generators write
  Rust tables only, never a recording; `check`, the table-freshness tests and
  the Rust tests cover those tables, and a generator change that alters a
  recording shows up as that case's changed files.

"Only appends" (`appended_names`) compares the module's top-level statements
before and after, by their source lines (split on newlines only, as `ast`
numbers them) and their AST: every old statement must still be there,
unchanged and in the same order, and each new one must be a def or class
whose creation runs no code (no decorator, every default a constant or a
tuple of constants, no annotation that calls anything, no class keyword or
metaclass, a class body of such defs, literals and docstrings), or an
`import x` / `from x import y` of a module the old version already imports
(never `__future__`, which changes how the whole module compiles). What can
still break the module's import (a base class or an annotation naming an
unbound name, a `from x import y` of a missing `y`) fails the canary case.
Any other new statement (an assignment, a module-level patch such as
`ws.foo = bar`, an expression, an `if`, `try`, `with` or `for`) does not
qualify. Each name a new statement binds must be new to the whole old module:
not bound, read, used as an attribute or as a string anywhere in it, and not
under a prefix the old module looks up through `globals()` (`globals()["fp_" + n]`
makes every new `fp_*` name reachable). An old module that reaches names any
other dynamic way (`eval`, `vars()`, `sys.modules`, a module `__getattr__`, ...)
admits nothing. A case can then reach only code the old module had, unchanged,
and the new name it calls, so only the cases calling a new name can change.
Replayed over the 40 `main` commits before this rule, most slice-porting pull
requests only append wrappers and select a few hundred cases. A slice can keep
its wrappers appendable by putting module constants and seams inside its
functions, or in a new wrapper module of its own (since Refactor B2, a slice
module `adapters/wrappers/<slice>.py`, "Wrapper modules").

## Case format

```
cases/<id>/
  case.json
  input/            optional file tree, copied into the run's cwd when cwd_tree is true
                    (names stored portably, see Portable case paths)
  expected/         written by `record`: stdout, stderr, exit_code, files.json, files/
  expected-rust/    divergence cases only, written by `record-rust`, same format
```

`case.json` fields:

| field | meaning |
|---|---|
| `id` | must equal the directory name |
| `kind` | `cli` or `function` |
| `argv` | cli only: `{"python": [...], "rust": [...] or null}` |
| `stdin` | cli only, optional: text fed to stdin |
| `function` | function only: `{"python": "module.func", "rust_op": "op.name", "rust_shim": [argv] or null}` |
| `args`, `kwargs` | function only: JSON positional list and keyword object |
| `cwd_tree` | true: copy `input/` into the temp cwd |
| `env` | extra variables; names must start with `WF_`, `WORKFLOW_` or `PARITY_` |
| `defect` | optional defect-register id (see below) |
| `normalize` | optional list of `{"name", "where"}` normalizer uses (see Normalizers); empty by default, parity is byte for byte |
| `runtime_exception_note` | text; required with `py-runtime-exception` unless `defect` is set |
| `repo` | optional git fixture built in the cwd before every run, see Repo fixtures |
| `chmod` | optional `{relative path: "0o000"}` map, see Permission cases |
| `timeout` | seconds, default 120 |
| `expand_parity` | function cases only, default false: `{PARITY}` inside the strings of `args` and `kwargs` becomes this directory's absolute path (see Forge cases); without it the text stays literal |

The argv placeholders are `{PYTHON}` for the running interpreter, `{WF}`
for the Python oracle root on the Python side and the checkout on the Rust side,
`{PARITY}` for this directory, and `{RUST_TARGET}` for `$PARITY_RUST_TARGET`
(default `rust/target/debug`). `{COMPONENT}` is the folder of the case's
component and `{ORACLE}` its verified Python tree ("Components", below).

`expected/files.json` is the snapshot of the cwd tree after the run:
`entries` (path to `{type: file|dir|symlink, sha256, exec, target}`) and
`deleted` (input paths that no longer exist). File bodies are in
`expected/files/`. `.git` is not snapshotted.

## Portable case paths

Many fixtures test odd paths on purpose (a quote, a colon, a newline or a
trailing space in a name, two names that differ only in case), and Windows or
macOS cannot check such a path out. Since Refactor B2 the repository stores a
case's file trees (`input/`, `expected*/files/`) with portable names, and the
harness gives both sides the original bytes:

- One reversible scheme, per path component (`encode_component`): a name that
  Windows and macOS can hold stays as it is; any other is stored as `%%`
  followed by the name with these characters written as the `%XX` escapes of
  their bytes (two upper-case hex digits): `%` itself, a control byte
  (0x00-0x1f), one of `<>:"|?*\`, a byte that is not UTF-8, a trailing dot or
  space, and the first character of a reserved name (CON, PRN, AUX, NUL,
  COM0-9, LPT0-9, CONIN$, CONOUT$, with any extension). A name that itself
  starts with `%%` is encoded too, so an encoded name and a plain one never
  collide. Siblings that are one name once case and Unicode normalization are
  ignored (`Z.py` and `z.py`) also escape every character that is not ASCII
  or that case folding changes, in each of them: `src/%%%5A.py`, `src/z.py`.
- `.gitattributes`, in any case, is stored encoded too (`%%%2Egitattributes`):
  under its own name git would apply it to the recorded files next to it, and
  rewrite them on `git add` or checkout.
- Decoding happens in one place: `materialise_tree` copies `input/` into the
  run's cwd as `shutil.copytree(..., symlinks=True)` did, with every name
  decoded. `write_expected` and `read_expected` reach a recorded file through
  `stored_paths`, the stored name of every file a `files.json` lists (the
  listed paths stay the original ones). A stored name that does not decode
  to one component (a bad escape, or `/`, NUL, `.` or `..` once decoded) is
  refused. A generator writes a tree with `store_tree`, or with
  `encode_component` per name when no two siblings differ only in case.
- `test_portable_paths.py` fails when a tracked path under `rust/parity/`
  falls into any class (`portable_problems`: a reserved name, a trailing dot
  or space, one of `<>:"|?*\`, a control byte, names that collide once case
  or Unicode normalization is ignored, a name that is not UTF-8, a path longer
  than 260 characters with a 43-character Windows checkout prefix before it;
  the five existing paths of that length are listed and need `core.longpaths`), or
  when a case tree contains a plain `.gitattributes` or is not stored in its
  canonical form.
- Case directory names were all portable, so case ids did not change.
- What reads a case tree without the harness sees the stored names: the
  analysis tools under `tools/` call `materialise_tree`, and the Rust unit
  tests read only `fp-man-archived-rv-bomb-trailing-zeros/input/arc.tar.gz`,
  a portable name. The Rust side (`pyfmt`, the fingerprint walks) never reads
  a case tree: it runs in the materialised cwd on the original bytes. So a
  slice that walks or writes a tree (a manifest writer, a retention walk)
  needs nothing from this scheme beyond `store_tree` for its fixtures.

## Hermetic runs

Every harness process makes one private temp root (`tempfile.mkdtemp(prefix="parity-")`,
removed at exit; nothing globs or deletes shared `/tmp` names, so concurrent runs
cannot touch each other). Every run, on either side, gets a fresh `side-*` dir
under it holding an empty `home/` and the `cwd/`, and an environment built from scratch (nothing is inherited except
`PATH`): `HOME`, `LANG`/`LC_ALL=C.UTF-8`, `TZ=UTC`, `PYTHONHASHSEED=0`,
`PYTHONDONTWRITEBYTECODE=1`, `GIT_CONFIG_NOSYSTEM=1`, `GIT_CONFIG_GLOBAL` (an
empty file), fixed `GIT_AUTHOR_*`/`GIT_COMMITTER_*` name, email and date,
`GIT_TERMINAL_PROMPT=0` and `GIT_CEILING_DIRECTORIES` (so git never finds an
outer repository). No `GIT_*` variable is inherited. Runs have a timeout.
Anything that still prints a temp path, a clock value or a pid needs a declared normalizer (below).

## Repo fixtures (`repo`)

Git-backed cases need a real repository in the cwd, which `input/` cannot carry
(no `.git`). An optional `repo` object is built in the run's cwd after `input/`
is copied and before `chmod` and the run, for every run (Python, Rust, each
record run), so the cwd is a normal repository with the cases' files as
worktree content.

```
"repo": {
  "default_branch": "main",                       # optional
  "commits": [                                     # ordered
    {"id": "base",                                 # optional label
     "files": {"a.txt": "text", "b.bin": {"base64": "AAEC"}, "old.txt": null},
     "message": "full message, trailers included, verbatim\n",
     "branch": "feat",                             # optional; created from HEAD if new
     "parents": ["other-id"],                      # optional merge, see below
     "tag": "v1"}                                  # optional lightweight tag
  ],
  "checkout": "main",                              # branch or commit id (detached) to leave checked out
  "staged":    {"path": "text" | {base64} | null}, # written AND git add-ed; null = staged deletion
  "unstaged":  {"path": "text" | {base64}},        # written, not staged (index keeps committed/staged content)
  "untracked": {"path": "text" | {base64}},        # new files never added
  "deleted":   ["path"],                           # removed from the worktree only
  "intent_to_add": ["path"]                        # git add -N (the file must exist, e.g. in untracked)
}
```

- Commits are made with `git commit-tree` (no hooks, templates or editor); the
  message bytes are exactly the `message` string. `files` is applied on top of
  the current branch's tree, so a merge commit (`parents`: ids of earlier
  commits, added after the first parent, which is the current branch tip) gets
  that tree, like `merge -s ours` plus `files`.
- The uncommitted state is applied after the last commit and `checkout`, in
  the order staged, unstaged, untracked, deleted, intent_to_add. A path in
  `staged` and then `unstaged` gives a staged version plus a different
  worktree version.
- Determinism: the hermetic git env plus commit `n` dated `2000-01-01T00:00:00Z
  + 60 s * n` (UTC), so SHAs are identical on every run and for both sides.
  `record` refuses to write when its two Python runs built different SHAs.
- `expected/meta.json` gains `commits` (id to SHA), `tags`, `heads` (branch to
  SHA) and `head`. The files snapshot still excludes `.git`.
- Placeholders `{{sha:LABEL}}` in `args`, `kwargs`, `argv` and `stdin` are
  substituted after the build, for both sides. `LABEL` is a commit `id`, a
  `tag`, `HEAD` or `branch:NAME`. A label the fixture lacks, or a placeholder
  in a case without `repo`, is refused (exit 2).
- Refused: unknown keys, absolute or `..` or `.git` paths, a path resolving
  outside the cwd, an unknown or later parent label, duplicate labels, an
  unknown `checkout`, bad base64.

## `.ai-review/` inside cases

The repository's root `.gitignore` hides `.ai-review/`, but cases need it (the
state IO cases keep runtime files under `input/.ai-review/` and
`expected/files/.ai-review/`). `cases/.gitignore` re-includes any `.ai-review/`
below `cases/`, so a plain `git add` tracks those files, unless the case's own
tree holds a `.gitignore` that ignores them again: a fixture's `.gitignore`
snapshotted under `expected*/files/` is a real ignore file once committed, and
it overrides `cases/.gitignore` for everything below it. Add such files with
`git add -f`; once tracked, later changes to them are staged by a plain
`git add`, but a new file there needs `-f` again. `test_tracked.py` fails when
a file under a case's `expected*/` tree, or a file that a `files.json` lists,
is not tracked.

## Permission cases (`chmod`)

`chmod` maps paths inside the cwd tree to octal mode strings (`"0o000"`). It is
applied after `input/` is copied and before the run, for the Python and the Rust
run and for every record run. Paths must be relative, without `..`, must exist,
and must resolve (symlinks included) to inside the cwd; otherwise the case is
refused. Deeper paths are changed first. At teardown every mode under the temp
dir is restored (0o700 dirs, 0o600 files) before it is removed, so cleanup never
fails.

The files snapshot does not restore readability: an entry that is not readable
after the run is recorded in `files.json` as `{type, mode, unreadable: true}`
with no content (`mode` is the octal permission, e.g. `"0o0"`), and an
unreadable directory is not descended into; paths below it are neither listed
nor reported as deleted. A difference in unreadable state or mode is a files
mismatch. Readable entries are recorded exactly as before.

When the harness runs as root (`os.geteuid() == 0`) permissions are bypassed, so
a case with `chmod` reports `SKIP` with reason `root-bypasses-permissions` (in
`record`, `record-rust`, `check` and `both`) and is never a PASS.

## Normalizers (D-005)

A closed set of named normalizers; each use in `case.json` is
`{"name": ..., "where": ...}`:

| name | pattern |
|---|---|
| `utc-now` | ISO-8601 UTC stamp, `2026-12-04T10:20:30Z` (optional fraction) |
| `uuid-hex` | 32 lowercase hex digits |
| `pid` | a decimal process id |
| `tmp-paths` | the run's temp root, replaced by `<ROOT>` |
| `abs-repo-root` | the absolute repository root of the current tree, replaced by `<REPO>` (a recording does not store it, so committed outputs must not contain it) |
| `py-stdlib-path` | the stdlib directory prefix, `.../lib/python3.N`, replaced by `<stdlib>`; the rest of the path, the line number and the source line stay compared. Line-regex locations only |
| `git-binary-payload` | the base85 payload block of a `GIT binary patch` hunk (after its `literal N`/`delta N` header, up to the blank line), collapsed to one `<zlib-payload>` line; the header stays. Line-regex locations only |
| `workflow-release` | a release number of ASCII digits `N.N.N`, replaced by `<workflow-release>`; only at `stdout:$.workflow_release` (the top-level key of a `workflow_protocol.py` envelope, or of an `op_describe` function case's `#json` output) or `stdout:$.result.workflow_release` (the `result` of the `describe` envelope), D-022; every other location is refused at load |
| `py-runtime-exception` | see below |

`where` is `stdout:$.json.path`, `file:PATH:$.json.path` (path segments are keys,
list indexes or `*`), or a line regex: `stdout:re:REGEX`, `stderr:re:REGEX`,
`file:PATH:re:REGEX` (the regex selects lines; the normalizer's pattern is
replaced inside them). A value is replaced only at a declared location and only
when it matches the pattern; the same value anywhere else stays raw and a
difference there FAILs.

- `py-stdlib-path` recognises any `.../lib/python3.N` prefix (plus the running
  interpreter's own stdlib dirs), not only this machine's, so a recording made
  under `/usr/lib/python3.14` passes under `/opt/hostedtoolcache/Python/3.14.10/x64/lib/python3.14`
  and the reverse. `git-binary-payload` hides only the zlib-build-dependent
  bytes (zlib-ng versus stock zlib). See D-016 in `docs/rust-port/DECISIONS.md`.
- Expected outputs are stored raw, exactly as Python produced them
  (`expected/meta.json` keeps the temp root of the recording run when it is under `/tmp/`, and never a repository path or another machine-specific absolute path; an old `repo` key in a recorded meta.json is ignored, and `parity.py scrub-meta <dir>` strips it).
  Normalization is applied to both sides only inside the compare, and the
  report counts uses per normalizer, per case and in total.
- A declared location that matches nothing is a FAIL (`stale normalizer`), and
  an ERROR at record time, so declarations cannot rot.
- `record` runs Python twice and refuses when the runs differ outside the
  declared locations.
- `py-runtime-exception` (declared with `where: "stderr"`) is allowed only when
  stdout and the exit code are byte-identical, and the case must carry a
  `defect` id or a `runtime_exception_note`. stderr then compares by exception
  category: for a Python traceback the last line, otherwise the first line, up
  to the first `:`, with any module prefix dropped (`ValueError`, `KeyError`);
  the rest is ignored.

## Forge cases (`forge-*`)

The forge slice (`workflow_forge.py`, `docs/FORGE.md` in `workflow-core`) runs `git` and `gh`.
No case may reach GitHub or the network, and none does:

- The `forge_*` wrappers (Python) and the `forge.*` ops (Rust) set `PATH` themselves from the
  case's `env.PATH` list before the call, and refuse a call that runs git or gh without one. The
  entries are case-controlled directories only: `{PARITY}/fixtures/forge` (the committed fake
  `gh`), `{HOME}/...` (a `gitlink` step puts a `git` symlink there; fake `git` scripts live
  there too), `{CWD}/...` or relative ones. `test_forge_guard.py` checks every case for this.
- `fixtures/forge/gh` is a `#!/bin/sh` fake that runs the `.fake-gh` behaviour file the case
  wrote into its working directory (fixed bytes via octal `printf`, an exit status) and
  refuses with exit 97 when there is none. The harness environment carries no `GH_*` or
  `GITHUB_*` variable.
- A `gh` that passes `resolve_gh` legitimately must lie outside every temporary directory,
  and every side runs under the harness's temporary root, so the only such place is this
  checkout: those cases set `expand_parity` and name `{PARITY}/fixtures/forge`. The checkout
  itself must therefore not be under `/tmp`, `/var/tmp`, `/dev/shm` or `$TMPDIR`.
- Results are answered as `{"result": ...}` or `{"raised": "Class: message"}`, with the real
  paths of `{PARITY}`, `HOME` and the working directory written `<PARITY>`, `<HOME>` and
  `<CWD>`, so no machine path is recorded.

## Function cases

The Python side is `adapters/py_call.py DOTTED.FUNCTION`, with
the oracle `scripts/` and repository `adapters/` directories on `sys.path` (`adapters/parity_wrappers.py` registers thin wrappers for functions whose arguments JSON cannot carry, such as a `Path`; see "Wrapper modules"), reading `{"args": [...], "kwargs": {...}}` on
stdin. The Rust side is a shim binary per crate (suggested name
`<crate>-parity-shim`, found through `rust_shim`) reading
`{"op": "<rust_op>", "args": [...], "kwargs": {...}}` on stdin. Both write one
framed result to stdout, exit 0 for every frame; the first line names the frame:

```
#bytes\n<raw bytes>              bytes result
#str\n<utf-8 text>               str result, no newline added
#json\n<compact JSON>            anything else: sorted keys, separators (",", ":"),
                                 ensure_ascii=false, UTF-8, no trailing newline
#exception\n<Class>: <message>   failure; Class is the Python exception class
                                 name, message its str()
```

The exception frame is compared as bytes, so a Rust shim must reproduce the
Python class name and message text (or the case carries a `defect`). An unknown
op should exit 2 with a message on stderr and no frame. `record` and `record-rust`
refuse a function case that exits with another status than 0 or writes no frame.
A component's own adapter may also write a `#refusal` frame, which its README describes.

The Rust shim writes a `#json` frame with the compact writer, which keeps
D-008's 127-level limit, so an op returning a value nested 128 to 1000 levels
deep (which the reader accepts, D-011) shows the writer's refusal, not the
value: a case cannot show the reader alone at those depths
(`DIV-NESTING`).

### Wrapper modules

The wrappers are split per slice (Refactor B2): `adapters/wrappers/<slice>.py`
holds one slice's wrappers, `adapters/wrappers/_common.py` the private helpers
that more than one slice uses (the setup steps, the fixed temp root, the
protocol call views), and `adapters/parity_wrappers.py` is only the registry:
one `from wrappers.<slice> import *` line per slice module, in the order the
slices were added, so a case still names `parity_wrappers.<name>` and the
registry's names are exactly the slice modules' public defs. A new slice
creates its own module and appends its line to the registry; it never edits
another slice's module. A helper another slice also needs moves to `_common.py`
in its own pull request. `test_wrappers.py` checks that every slice module is
registered once, no public name is defined twice (a later module never redefines
one), every name is a def (no module-level wrapper assignment) and no module but
the registry star-imports, and holds the registry's names at B2 as a frozen
list. The modules of B2 are named after the slices that wrote them: `s2ab`
(steps 2a and 2b, `fp_*`: one module, since `fp_after_mkdir` and `fp_after_mkfifo`
look up any `fp_*` wrapper through `globals()`), `s2c_alpha` (`fg_*`), `s3a` ... `s3c4b` (the pure
state slices), `s5a` ... `s5q` (step 5; the three parts of 5g are one module),
`gp1` ... `gp3`, `fg` (`forge_*`), `pyast`, `p1` ... `p5d` and `r1` (both of
its sections).

## Defect register

The register (`defects/*.toml`) lists deliberate non-identities between
Python and Rust. Each entry has `id`, `description`, `link`, `cases` (ids
using it), optional `example = true` (documentation only; no case may use it)
and a `kind`:

- `reproduce` (the default): Python behaviour that is knowingly wrong and that
  Rust must reproduce until fixed after cutover. A case naming it passes only
  when Rust reproduces the recorded Python output; the report names the id.
- `divergence` (D-009): a deliberate difference. Its description must cite a
  decision id matching `D-0\d\d`, or the harness refuses to load the register.

A case names an entry with `defect`; the entry must list the case in `cases`.

### One file per slice

Since Refactor B2 the register is split per slice: `defects/<slice>.toml`
holds the `[[defect]]` entries the slice introduced and lists its own cases;
`defects/_shared.toml` holds the entries several slices use (`DIV-FLOAT`,
`DIV-NESTING`, `DIV-LONE-SURROGATE`, `DIV-NONUTF8-ARGV`, `DIV-LIST-SORT-GALLOP`,
`DIV-NONSTR-KEYS`) and the example entry, with no cases of its own. A slice
lists its cases of an entry another file defines in an `[[extend]]` table of
its own file:

```
[[extend]]
id = "DIV-FLOAT"
cases = ["p5d-...", "p5d-..."]
```

The harness reads every `defects/*.toml` and merges them (`merge_register`):
an entry's cases are its own plus every extension's. It refuses a case listed
under two ids (or twice under one), an `[[extend]]` of an id no file defines
or of an example entry, an id defined twice, and any other table; a case that
names an id the merged register lacks is refused as before. `changed` compares
the merged registers of its two revisions, so moving a case between files
selects nothing. A slice edits only its own file: it never edits another
slice's file or `_shared.toml`, except that an entry it introduces for several
slices goes to `_shared.toml`. B2 attributed each case to the slice whose pull
request added it. `test_defects.py` checks that B2's files merge to the
register before the split (`tools/refactor_b2/defects_pre_b2.toml`, compared as
data) and the loader's refusals.

### Divergence cases

A case naming a divergence id keeps `expected/` (the recorded Python output)
and commits `expected-rust/` (same format) which the Rust side must match byte
for byte; declared normalizers apply to both. `check` and `both` compare the
live Python side with `expected/` (so a change in the frozen Python is still
caught) and the live Rust side with `expected-rust/`. A match is reported as
`DIVERGED <id>` (never PASS) and counted in a total line. A Rust side that is
missing is still SKIP (`rust-missing`).

Record `expected-rust/` with `parity.py record-rust <case>`: it runs Rust twice
(refusing nondeterminism and stale declarations like `record`), prints the diff
against the Python side, and refuses to write when the two are identical.

The harness refuses: `expected-rust/` in a case that does not name a divergence
id (plain or reproduce); an unknown, example or unlisted id; `record-rust` on a
non-divergence case. A divergence case without `expected-rust/` is accepted
only while the Rust side is missing (SKIP); once a Rust binary exists it is an
ERROR. A divergence id with no `expected-rust/` cannot be told apart from a
reproduce case in the other direction, so "divergence id in a reproduce case"
shows up as exactly that ERROR.

Registered divergences: `DIV-LONE-SURROGATE`, `DIV-FLOAT`, `DIV-NESTING`,
`DIV-NONUTF8-PATH-STR` (`DIV-CORRUPT-STATE` and `DIV-STATE-NOT-UTF8` were retired by D-011).

## Which Python tree

Live parity uses the published Workflow 2.29.24 package. `rust/parity/oracle.json`
pins the release tag, asset names, SHA-256 digests of `SHA256SUMS`, the archive
and the external manifest, and the digest of the installed-form scripts tree.
The helper extracts the archive's `payload/scripts/` into `scripts/` in its
cache entry. The tree digest hashes sorted JSON rows containing relative paths,
entry types, executable bits and file SHA-256 digests.

Run `python3 rust/parity/oracle.py ensure` from the repository root to obtain
and verify the scripts. The command prints their absolute path. It downloads
the published assets on a cache miss. An existing entry is verified offline,
including the three assets, the checksum entries and the extracted scripts.
The cache lives at `$RUNNER_TEMP/workflow-parity-oracle/<archive-sha256>/` when
`RUNNER_TEMP` is set and at `~/.cache/workflow-parity-oracle/<archive-sha256>/`
otherwise. So with a new, empty `HOME` the cases and some Rust tests download the release from
GitHub: copy the cache folder there first to avoid that. A cache entry that fails verification is evicted with a warning on
stderr and rebuilt from source; a rebuilt entry that still fails, a missing or
invalid pin or a digest mismatch is an error. Downloads are capped at 64 MiB
per asset, and the archive extractor refuses `..`, links, special files and
duplicate members. For local inputs, pass `--from-dir DIR` with the three assets or
`--from-archive FILE` with `SHA256SUMS` and the manifest beside the archive.
Both options verify the same pin.

`both`, `record` and the live Python in divergence cases under `check` use the
verified scripts for Python-side `{WF}/scripts` and adapter imports. CI restores
the cache by the pin file's SHA-256 and runs verification before the parity
tests, shards and verdict. `PARITY_PYTHON_TREE=repo` selects the checkout's
installed `scripts/` for local debugging. GitHub Actions and any environment
with `CI=true` reject this setting. In repo mode, `record` and `record-rust`
require the installed scripts tree to match the pinned digest. In oracle mode the fingerprint's
`oracle_scripts` field is the pinned tree digest, which `ensure()` has
verified against the extracted tree before any case runs.

Every other reader of the frozen Python uses the same tree through
`oracle.frozen_scripts()` (`python3 rust/parity/oracle.py scripts-dir` prints
it): the reference steps (`tools/steps/step.py`), the `rust/codegen/`
generators, the `workflow-core` regeneration and cross-language tests
(`crates/workflow-core/tests/frozen/mod.rs`), the coverage ledger and the
authoring tools under `tools/`. It honours `PARITY_PYTHON_TREE=repo` and its
CI refusal and turns bytecode writing off, since a `__pycache__` in the oracle
tree would fail its digest. The step cases run in a hermetic environment with
no cache root, so the harness hands them the resolved directory in
`PARITY_FROZEN_SCRIPTS`, which the child verifies again. Installing a newer
Workflow release in this repository therefore changes no parity result,
generated file or Rust test; `test_frozen_readers.py` fails when a direct read
of the installed tree comes back. A change to `scripts/` still selects the
Rust crate checks above and their dependents. It selects zero
cases in `parity.py changed` on its own. The Rust CI shards still run `check`
against the recorded outputs. A change to the oracle pin selects every case
in the broad selector used on PRs, main pushes and by `parity.py changed`.
The Rust cutover re-pins the oracle. The parity fingerprint includes the
scripts digest and the pin file as well as the release source `payload/`.

## Components

A component is one product's corpus with everything only that corpus uses. The
Workflow is the component `workflow`: its folder is this directory. Any other
component is a folder `components/<name>/`, and adding or changing one edits no
shared file, voids no other component's stamps and selects none of its cases.
`components.py` discovers and validates the folders; CI derives its jobs from it.

```
components/<name>/         a name matches [a-z][a-z0-9-]*; `workflow` is reserved
  component.json           {"shards": N, "crates": ["crate", ...]}, 1 to 16 shards
  oracle.json              the pin of its published wheel
  recording-env.json       its stamps; start from
                           {"source": null, "fingerprints": {}, "stamps": {}}
  cases/                   as above; ids are unique within the component
  adapters/ defects/ fixtures/ tools/ shard-costs.json     optional, as above
  normalizers.py           optional: NORMALIZERS = {name: rule}
  test_*.py, README.md     optional; the tests run with `components.py test`
```

A stray file in `components/`, an unknown key or a missing file is an error.

- `crates` must name the crate of every `{RUST_TARGET}` binary its cases run
  (`components.py binaries` checks it).
- Cases use `{COMPONENT}` for the component's folder and `{ORACLE}` for the
  extracted wheel. `{PARITY}` and `{WF}` are the Workflow's and are refused. A
  function case needs the component's own `adapters/py_call.py`.
- The pin is `{"kind": "wheel", "repository": "owner/repo", "tag": "vX.Y.Z",
  "assets": {"SHA256SUMS": sha256, "<wheel>": sha256}, "tree_sha256": digest}`.
  The whole wheel is extracted. Only regular files and directories at plain
  relative paths are accepted, up to 256 MiB in total. `oracle.py ensure` covers
  every component, `--component <name>` one. `PARITY_PYTHON_TREE=repo` applies
  to the Workflow only.
- A rule in `normalizers.py` is a regex, whose matches become `<name>`, or a
  function from text to `(text, replacements)`. It cannot replace a shared one.
- The fingerprint covers the shared harness code, `rust.yml`, the toolchain and
  the component's own folder, never another component's.
- Selection (`select_component_changed`): a changed case selects itself and the
  cases that name it, because they may read its files. Changed stamps and changed
  defect entries select their cases, as in the Workflow. A changed file under
  `adapters/`, `fixtures/` or `tools/` selects the cases that use it, below.
  `README.md`, `test_*.py` and a new number of shards in `component.json` select
  nothing. Everything else in the folder selects the component's whole corpus:
  the rest of `component.json`, `oracle.json`, `normalizers.py`,
  `shard-costs.json`, a file in the root of `cases/` and any unknown file. A change
  to shared harness code or a `CI_INPUTS` file selects every case of every
  component. A crate change selects none; `check` still covers the whole corpus.
- A case uses the helper files that its `case.json` and `input/` name, the ones
  that those name, and so on (`component_uses.py`). A name is a file's name, with or
  without its ending, or a folder that holds it, in any import or string:
  `import x as y`, a path, a shell script and a program in a string all count, and
  comments and docstrings do not. `f"{kind}_wrappers"` names every file that fits. An
  adapter that builds a name in the same place where it imports or runs it may use any
  file, so its cases use every one.
- When an adapter only appends (above), the function cases that call another name
  of it, and reach it in no other way, are left out but for one canary.
- Every case runs when a helper file is deleted or renamed, when an adapter or
  fixture is named by no case, when a module has the name of a standard library module or of one
  in the oracle, and when any helper or case cannot be read. A tool that no case names
  selects nothing.
- The rule cannot see a file that is found by listing a folder, or a name put
  together from pieces shorter than four characters. `tools/trace_uses.py` finds
  those. `record` runs both sides of the cases under `strace` and writes down which files of
  the repository each case opens; `compare` fails for a case that opened a file which
  does not select it. The proof does not see a file whose existence or mode a case only
  looks at (`stat`). Nor does it test the rule for appended names, because it has no older
  version to compare with: `test_component_uses.py` holds that one.
- The proof counts for landing as long as everything under `rust/parity/` is the same
  tree as in the proven commit; `compare` refuses the records of any other. After that,
  repeat the whole proof when `component_uses.py` or `helper_selection` gets narrower:

  ```
  python3 rust/parity/tools/trace_uses.py record <cases> --shard 1/4 --jobs 4 --out uses-1.json
  python3 rust/parity/tools/trace_uses.py compare <cases> uses-*.json
  ```
- CI jobs are `parity (<name> <i>)` and reports
  `parity-report-<name>-<i>/both-<name>-<i>.json`. The Workflow keeps
  `parity (<i>)` and `both-<i>.json`. The verdict requires every
  report of every component, and the main audit is judged per component.
- `stamp_recordings.py` and `regenerate_shard_costs.py` take `--component <name>`
  (default `workflow`); `stamp_recordings.py --check` covers every component.
  The bytecode proof is the Workflow's only: in a proof dispatch the others do
  an ordinary full run.

## Plugging in a Rust crate

1. Build the binaries into `rust/target/debug` (or set `PARITY_RUST_TARGET`).
2. For cli cases, put the Rust command in `argv.rust`
   (e.g. `["{RUST_TARGET}/workflow", "backlog", "--help"]`).
3. For function cases, implement the shim contract above and point
   `rust_shim` at it; add one `rust_op` per ported function.
4. `check cases` turns SKIP into PASS or FAIL; `both` compares live runs.
