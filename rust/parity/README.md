# Parity harness

A temporary tool for the Python-to-Rust port (decisions D-001/D-002 in
`docs/rust-port/DECISIONS.md`). It runs the Python Workflow and the Rust port
on the same case, in a hermetic environment, and compares the results byte for
byte. It is deleted at cutover. Python 3.11+ standard library only; it calls
both implementations as subprocesses.

## Commands

```
python3 rust/parity/parity.py list [<dir>] [--names]
python3 rust/parity/parity.py record <case|dir>   # run Python, write expected/
python3 rust/parity/parity.py record-rust <case>  # divergence cases only: run Rust, write expected-rust/
python3 rust/parity/parity.py check  <case|dir>   # run Rust, diff against expected/
python3 rust/parity/parity.py both   <case|dir>   # run both, diff against each other
python3 rust/parity/parity.py binaries [<dir>]   # the {RUST_TARGET}/ binaries the cases run
python3 rust/parity/parity.py coverage <reports-dir> [<dir>]   # shards ran every case once (see Sharding)
python3 rust/parity/parity.py scrub-meta <dir>    # strip absolute paths from recorded meta.json files
python3 -m unittest discover -s rust/parity -p 'test_*.py'   # the harness self-tests
```

`record`, `record-rust`, `check` and `both` also take `--shard I/N`,
`--jobs P`, `--report FILE` and `--require-rust` (see Sharding); `--jobs "$(nproc)"` is the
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

- `--shard I/N` runs shard I of N: the cases sorted by id, every N-th one
  starting at the I-th (round-robin, because cost clusters by id prefix: a
  family of cases shares one fixture). It depends only on the set of ids, so
  the N shards are disjoint and together are every case. Measured on the
  11,179 cases of step 2c-alpha, the summed per-case seconds of the two
  shards differ by 0.5% for `both` and 1.3% for `check` (contiguous halves
  would differ by 5% and 160%); a longest-first split by recorded durations
  would gain nothing, so there is no weights file.
- `--require-rust` makes a SKIP of a case that has a Rust command an ERROR:
  only a case with `"rust": null` (not ported yet) may SKIP, so a shard that
  lacks a binary fails instead of passing with SKIPs.
- `--jobs P` runs P cases at once, in worker processes that share the run's
  private temp root; the output and the report keep the order of the cases.
- `--report FILE` writes JSON: the command, the target, the shard, each case
  run with its status and seconds, the summary and the exit code.
- `coverage <reports-dir> [<dir>]` reads every `*.json` report in the
  directory and, for each of `both` and `check` (`--commands`), fails unless
  shards 1..N each reported once with exit 0 and the cases they ran are
  exactly the cases under `<dir>` (`list <dir> --names`): none missing, none
  twice, none foreign, and none with a Rust command SKIPped. It prints the
  summed statuses.
- `binaries [<dir>]` prints the binaries the cases run as
  `{RUST_TARGET}/<name>`, one per line (an error when there is none).

CI's `parity-shim` job builds exactly the binaries `binaries` names and hands
them to the shards as one artifact, so a case that runs a new `[[bin]]` needs
no workflow edit. Each CI shard installs them, runs `both` and then `check` on
its slice with `--jobs $(nproc) --require-rust` and uploads its two reports;
`verdict` downloads all of them and runs `coverage`. The number of shards is
the length of the `parity` job's matrix list.

## Case format

```
cases/<id>/
  case.json
  input/            optional file tree, copied into the run's cwd when cwd_tree is true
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

Placeholders in argv: `{PYTHON}` (the running interpreter), `{WF}` (this
repository, the Python Workflow tree), `{PARITY}` (this directory),
`{RUST_TARGET}` (`$PARITY_RUST_TARGET`, default `rust/target/debug`).

`expected/files.json` is the snapshot of the cwd tree after the run:
`entries` (path to `{type: file|dir|symlink, sha256, exec, target}`) and
`deleted` (input paths that no longer exist). File bodies are in
`expected/files/`. `.git` is not snapshotted.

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
below `cases/`, so a plain `git add` tracks those files; no `git add -f`.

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
the repository `scripts/` and `adapters/` directories on `sys.path` (`adapters/parity_wrappers.py` holds thin wrappers for functions whose arguments JSON cannot carry, such as a `Path`), reading `{"args": [...], "kwargs": {...}}` on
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
op should exit 2 with a message on stderr and no frame.

The Rust shim writes a `#json` frame with the compact writer, which keeps
D-008's 127-level limit, so an op returning a value nested 128 to 1000 levels
deep (which the reader accepts, D-011) shows the writer's refusal, not the
value: a case cannot show the reader alone at those depths
(`DIV-NESTING`).

## Defect register

`defects.toml` lists deliberate non-identities between Python and Rust. Each
entry has `id`, `description`, `link`, `cases` (ids using it), optional
`example = true` (documentation only; no case may use it) and a `kind`:

- `reproduce` (the default): Python behaviour that is knowingly wrong and that
  Rust must reproduce until fixed after cutover. A case naming it passes only
  when Rust reproduces the recorded Python output; the report names the id.
- `divergence` (D-009): a deliberate difference. Its description must cite a
  decision id matching `D-0\d\d`, or the harness refuses to load the register.

A case names an entry with `defect`; the entry must list the case in `cases`.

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

This repository holds two copies of the Python Workflow (`docs/RELEASING.md`):
the release source, `payload/scripts/`, and this repository's own
installation, `scripts/`, which changes only when a published release is
installed. The Rust side reads both:

| tree | read by |
| --- | --- |
| `payload/scripts/` | the generators in `rust/codegen/` (`gen_workflow_state_tables.py`, `gen_workflow_fingerprint_tables.py`, `gen_workflow_gate_policy_tables.py`, `gen_exception_vectors.py`), and the `workflow-core` tests that rerun them and compare with the committed tables (`python_tables.rs`, `fingerprint_tables.rs`, `gate_policy_tables.rs`); `gate_policy_history_calls.rs` also runs it |
| `scripts/` | this harness (`{WF}/scripts` in the cases, the adapters, `parity.py both`, `test_forge_guard.py`), and the `workflow-core` cross-language tests `forge_calls.rs`, `forge_python.rs`, `git_python_equivalence.rs`, `state_io_cross_language.rs` and `gate_policy_evidence_git_calls.rs` |

`parity.py check` reads neither: it compares Rust with the outputs recorded
from `scripts/` when each case was recorded. `json_golden.rs` round-trips a
committed snapshot of `docs/ai-workflow/WORKFLOW_STATE.json`
(`tests/data/WORKFLOW_STATE.snapshot.json`), never the live file. A pull
request that changes either tree runs the Rust checks and the whole corpus (`rust/ci/affected_crates.py`,
`EXTERNAL_INPUTS`).

A change to the Python Workflow reaches the two trees in two pull requests:
the release-source change (`payload/scripts/`, frozen, so a `severe-hotfix`
pull request during the port) and, once that release is published, the
installation (`scripts/`). Between the two merges the trees differ, and:

- **The release-source pull request** must leave the generated tables equal
  to what the generators now produce from `payload/scripts/`: if the change
  moves anything a generator emits (a constant, an exception class, a comment
  it copies), it reruns the generator with `--write` and commits the result.
  #315 did not, its Rust job did not run, and `main` failed
  `gate_policy_tables` until #316 regenerated the table. Everything that reads
  `scripts/` (the corpus, `check` and `both`, and the cross-language tests)
  still runs the old installed Python against unchanged Rust, and stays green.
  The Rust port of a behaviour change cannot ride in this pull request: `both`
  and the cross-language tests would compare it with the old `scripts/` and
  fail.
- **The installation pull request** carries every Rust change the new
  `scripts/` need: the port of the behaviour change and the re-recorded
  `expected/` outputs of the cases it changes (`parity.py record`), as #319
  carried the Rust forge port and the re-recorded `forge-*` cases with the
  2.29.19 installation. Without them `both`, `check` and the cross-language
  tests fail against the new Python.

One case this layout does not resolve: a release-source change that alters
the value of a constant the generators port, where a parity case or a
cross-language test observes that value. Regenerated, the table matches the
new `payload/scripts/` while the corpus still runs the old `scripts/`; left
alone, the table tests fail. Either way something is red until the
installation, so raise it with the lanes before merging such a change.

## Plugging in a Rust crate

1. Build the binaries into `rust/target/debug` (or set `PARITY_RUST_TARGET`).
2. For cli cases, put the Rust command in `argv.rust`
   (e.g. `["{RUST_TARGET}/workflow", "backlog", "--help"]`).
3. For function cases, implement the shim contract above and point
   `rust_shim` at it; add one `rust_op` per ported function.
4. `check cases` turns SKIP into PASS or FAIL; `both` compares live runs.
