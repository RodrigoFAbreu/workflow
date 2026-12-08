# Git invocation inventory (step 4a)

Reference: Workflow 2.29.17 scripts, `scripts/workflow_state.py` (S) and
`scripts/workflow_fingerprint.py` (F). Every line below was read from the
frozen Python; the Rust seam is `workflow_core::git`.

## What the Python does NOT do

There is no isolation layer. None of these appear anywhere in `scripts/`:
`GIT_CONFIG_NOSYSTEM`, `GIT_CONFIG_GLOBAL`, `LC_ALL`/`LANG`, `core.fsmonitor`,
`GIT_DIR`/`GIT_*` bulk removal, and no `query_git_not_isolated` (that name is
not in this repository). The environment is always the inherited
`os.environ` with at most the small edits below. `core.hooksPath` is passed
by a few callers as a `-c` argument of their own (S:12677, 12737, 12738,
12886, 12897), always as part of the caller's argument list, never by the
hardened helpers; that belongs to step 4b with those callers.

## Argv and environment patterns

| # | Pattern | argv (after the program) | Environment | Output / errors | Where |
|---|---|---|---|---|---|
| 1 | `_git_probe(cwd, args)` | `git <args>`, cwd `str(cwd)` | inherited | no check, bytes; only spawn errors raise | S:7979 (used S:7987-8306, 8444) |
| 2 | `_hardened_run(args, cwd)` | `git --no-replace-objects <args>` | inherited + `GIT_NO_REPLACE_OBJECTS=1` | text mode; `CalledProcessError(rc, args, out, err)`, `args` without `git`/flag | S:11649-11664 (callers S:11722..13509) |
| 3 | `_hardened_run_bytes` | as 2 | as 2 | bytes, same error | S:11667-11678 (S:13278) |
| 4 | `_blob_exists_at_commit` | `git --no-replace-objects cat-file -e <c>:<p>` | as 2 | bytes, status only | S:13149-13156 |
| 5 | state `_run(args, cwd, env=None)` | args as given (`git ...`) | inherited, or the given dict | text mode, `check=True`, `CalledProcessError(rc, args)` with `git` included | S:1702-1704 |
| 6 | state `_run_bytes` | args as given | inherited | bytes, `check=True` | S:1711-1713 |
| 7 | fingerprint `_run(args, cwd, input_bytes=None)` | args as given | inherited | no input: text mode `check=True`; with input: bytes in, bytes out, `.decode()` strict | F:730-734 |
| 8 | literal-pathspec calls | `git --literal-pathspecs <ls-files/ls-tree> ...` | inherited minus `GIT_GLOB_PATHSPECS`, `GIT_NOGLOB_PATHSPECS`, `GIT_ICASE_PATHSPECS` (`literal_pathspec_env`) | bytes or text, `check` varies | F:720-726, 978-980, 986-988, 1627-1629; S:2361, 2677, 2680 |
| 9 | `_pinned_git_diff` | `git --literal-pathspecs diff --no-ext-diff --no-textconv --no-color --no-renames --binary -U3 --src-prefix=P --dst-prefix=Q <args>` | inherited minus `GIT_DIFF_OPTS` | bytes; rc 0, or rc 1 with output, else `RuntimeError("git diff failed (<rc>): <stderr replaced, stripped>")` | F:3205-3235 |
| 10 | plain direct calls | `git <args>` with `cwd=repo_root` | inherited | per call: raw `capture_output`, `text=True`, `check=True` | F:748-751, 796-799, 832-835, 845-847, 3473-3841; S:2101, 2321, 2611, 2719, 4351, 4370, 5681, 5695, 6382, 6471, 9650, 9665, 15516, 20355, 21040, 21158 |
| 11 | `-c core.hooksPath=<dir>` callers | `git -c core.hooksPath=<dir> <args>` (inside 2/3 or 12886 `git -c core.hooksPath=... clone`) | as 2 or inherited | see callers | S:12677, 12737, 12738, 12886, 12897 |
| 12 | `-c core.quotepath=off` | `git -c core.quotepath=off diff --no-renames --name-only -z <h>` | inherited | text | F:3687 |
| 13 | driver subprocesses (Python, not git) | `env={"PATH": ...}` only | PATH only | not a git call; no seam | S:12249, 12952, 13326 |

Locale: text-mode decoding assumes UTF-8, which PEP 538/540 give Python in
the C/POSIX locale and which is the locale of every recorded run; other
locales are outside the parity domain.

Generated tables: `src/pytables.rs` (printability of every code point for
`repr(str)`, Unicode 16.0.0 from Python 3.14, and `signal.Signals`) is written
by `tools/gen_py_tables.py`; `tests/pytables_fresh.rs` reruns it under Python
3.14 and compares byte for byte.

Notes on Python text mode (`text=True`): output is decoded with the locale
encoding (UTF-8 here), strictly, stdout then stderr, and `\r\n`/`\r` become
`\n`, all before the return code is checked, so an undecodable stderr raises
`UnicodeDecodeError` even on a failing command. `stdin` is inherited unless
`input=` is given.

## Calls outside the two core modules (deferred, supported by the seam)

These modules are ported later; `git::subprocess_run(&SubprocessCall)` already
expresses each call (optional cwd, optional `input`, `text`, `check`,
`timeout`), and `tests/git_python_equivalence.rs` checks the argv, cwd,
environment and flags of each against the real Python.

| Module | Call | Shape |
|---|---|---|
| `workflow_gate_policy.py:432-433` `_git` | `git <args>`, cwd `Path` | bytes, optional `input`, optional `check`, no `OSError` wrapping (ported in slice GP-2, below) |
| `workflow_protocol.py:339` `head_commit` | `git rev-parse --verify --quiet HEAD^{commit}` | text, no check |
| `workflow_protocol.py:1664` `_worktree_blob` | `git hash-object -- <path>` | text, no check |
| `workflow_retention.py:159` `_tracked_counts`, `:1091` `_git_tracked` | `git ls-files -z -- .ai-review[/<id>]` | bytes, no check, `OSError` converted to `RetentionError` |
| `workflow_forge.py:82` `_git` | `git <args>`, cwd `Path` | text, no check, `OSError` becomes `ForgeUnavailableError` (ported as `forge::git_text`, see [Forge (gh)](#forge-gh)) |
| `workflow_backlog.py:1347` `_default_root` | `git rev-parse --show-toplevel`, no cwd | text, no check, `timeout=30`, `OSError`/`SubprocessError` swallowed |
| `workflow_backlog.py:931` | `tempfile.mkstemp(dir=path.parent, prefix=".backlog-")` | covered by `TempRoot::make_file` |

`workflow_forge.py:156` and `workflow_backlog.py:1051` run non-git programs and
are out of scope for the git seam; the first has its own `GhRunner` seam (below).

## Exceptions and texts (mirrored in `GitError`)

| Python | Class | `str(exc)` |
|---|---|---|
| nonzero rc, `check=True` or the hardened helpers | `subprocess.CalledProcessError` | `Command '<repr(list)>' returned non-zero exit status N.` (killed: `Command '<repr(list)>' died with <Signals.SIGKILL: 9>.`) |
| missing `git` | `FileNotFoundError` | `[Errno 2] No such file or directory: 'git'` |
| missing cwd, cwd not a directory, cwd without search permission | `FileNotFoundError` / `NotADirectoryError` / `PermissionError` | `[Errno N] <strerror>: PosixPath('<cwd>')` when Python passed a `Path`, `'<cwd>'` when it passed a `str` (`_git_probe`); a chdir failure blames the cwd, an exec failure blames `'git'` |
| undecodable text-mode output | `UnicodeDecodeError` | `'utf-8' codec can't decode byte 0xff in position 2: invalid start byte` (and the `bytes ... position A-B` / `unexpected end of data` forms) |
| a NUL in an argument, in the working directory or in an environment name or value (any `subprocess.run`, before the fork; `GitError::Value`, checked in `execute`, so before the runner runs) | `ValueError` | `embedded null byte` |
| an environment name containing `=` (checked before the NUL tests; the seam's own `env_set` names never have one) | `ValueError` | `illegal environment variable name` |
| `_pinned_git_diff` failure | `RuntimeError` | `git diff failed (<rc>): <stderr>` |
| `timeout=` elapsed | `subprocess.TimeoutExpired` | `Command '<repr(list)>' timed out after N seconds` (`N` is `str(timeout)`: `30`, `0.5`, `30.0`) |

`CalledProcessError.stdout`/`.stderr` keep Python's representation:
decoded, newline-translated `str` for `text=True` calls, `bytes` otherwise
(`Captured`). `Captured::strip_for_fstring` renders `(exc.stderr or "").strip()`
as an f-string prints it (`_refusal_detail`, workflow_protocol.py:433): text
stripped, bytes as `b'...'`. Signal names come from `signal.Signals`
(all members, generated).

Workflow-level exceptions built on top (`AmbiguousBaseError`,
`CheckpointOwnershipStateMismatchError`, ...) are raised by the step 4b
functions (see below) as `wferr::Error::Named { class, message }`.

## Deterministic seams and the Python they replace

| Seam | Replaces |
|---|---|
| `Clock` / `utc_now_stamp` | S:20501 `_utc_now_stamp()`, `strftime("%Y-%m-%dT%H:%M:%SZ")`, truncated to seconds |
| `IdSource` | F:2800, F:3352 `uuid.uuid4().hex` (32 lowercase hex, version and variant bits as `uuid4`) |
| `TempRoot::make_dir` / `gettempdir` | `tempfile.mkdtemp(prefix=)`: S:12229, 12879, 12882, 12932, 13322, 13360, 13388 |
| `TempRoot::make_file` | `tempfile.mkstemp(dir=, prefix=, suffix=)`: S:1972, 3316, 3665, 3953, 4200, 4425, 5508, 6179, 8248, 9860, 10020, 18458; F:2395; workflow_backlog.py:931 |
| `TempRoot` (TemporaryDirectory) | F:2871, 3613, 4825 (callers create a dir and remove it themselves) |

`TempRoot::make_file` opens `O_RDWR|O_CREAT|O_EXCL|O_NOFOLLOW` mode 0600; paths are `os.path.abspath`-normalised; the system root follows `tempfile.gettempdir()`'s candidate search (`TMPDIR`, `TEMP`, `TMP`, `/tmp`, `/var/tmp`, `/usr/tmp`, cwd; each probed by creating a file) without Python's process-wide cache.

Process ids in temporary manifest names (D-005 `pid`) are not part of 4a.

## Verification

`tests/git_python_equivalence.rs` imports the real Python modules with
`subprocess.run` recorded and compares argv, cwd kind, environment edits and
stdin per pattern, and compares exception class and text for real git
failures, a missing cwd, undecodable output and a sample of UTF-8 decode
errors. `tests/git_system.rs` runs `SystemGit` in scratch repositories.

## Step 4b: the functions that run git

`src/git_state.rs` (workflow_state.py), `src/git_fingerprint.rs`
(workflow_fingerprint.py) and `src/trailers.rs` port the 25 functions of
`state_layers.json` (`direct_git_workflow_state`, `direct_git_workflow_fingerprint`)
over the seam above; each doc comment names the Python original and line. The
shim ops are `git.<function>` (`src/parity_ops.rs`), and the cases are
`rust/parity/cases/git-*`.

- **Errors.** `wferr::Error` is `Git(GitError)` (the seam's `CalledProcessError`,
  `UnicodeDecodeError`, `FileNotFoundError`, `RuntimeError`, ...) or
  `Named { class, message }` for the Workflow's own classes and the builtins
  the Python raises (`ValueError`, `IndexError`, `AttributeError`, `TypeError`).
  Until the exception table of slice 3a is in this crate the classes are named
  by string.
- **JSON.** `pyjson::loads` is `json.loads(str)`: it validates the text the way
  CPython's C scanner does and reproduces `JSONDecodeError` messages and
  positions (compared with the real Python over every prefix and many single
  mutations of sample documents in `tests/pyjson_python.rs`), then builds the
  value with the state reader. Floats, lone surrogate escapes, `NaN`, nesting
  beyond 127 and UTF-16/32 encoded bytes are Python-valid but outside the
  parity domain (D-007): `LoadsError::OutOfDomain`, no case.
- **Python behaviours reproduced.** `str.splitlines()` (U+2028 etc. split a
  trailer line), `dict == dict` with `True == 1` and `-0 == 0`, `.get()` equality
  where a missing key reads as `None` (`stage_scoped_state`), `Path` joins
  and normalisation in error texts, `set(stored)` over a non-dict
  `gate_evidence` (`TypeError` texts), an empty-string commit that is not
  `None` (`git show :path` reads the index), a directory path accepted by
  `cat-file -e`.
- **The corpus test** (`tests/trailer_corpus.rs`) reads the private local trailer
  corpus (not committed; skipped when absent) and checks the Rust trailer
  parse, in key order, against Python's recorded answer for every record.
- **Cases that need a `Path` or bytes argument** (a JSON argument is a `str`)
  are `cli` cases: both sides read the same request on stdin, Python through a
  small wrapper that turns `{"path": ...}` into `pathlib.Path` and
  `{"b64": ...}` into bytes, then `git ls-files -s` shows the index.

## Step 5a: the git transitions of `workflow_state.py`

`src/git_transitions.rs` ports 39 of the slice's 40 functions (each doc comment names
its Python line); the shim ops are `git.<function>` without the leading underscore
(`src/git_transitions_ops.rs`), the Python wrappers are `g5a_*` in
`rust/parity/adapters/parity_wrappers.py`, and the cases are `rust/parity/cases/git5a-*`.

- **Held back:** `_working_tree_diverges_from_commit` (13440) calls
  `workflow_fingerprint._hash_object`, a git-layer fingerprint function owned by step 2c
  that was not in Rust yet; it is ported in step 5b.
- **Interpreter drivers** (`_load_and_run_named_test`, `_run_named_test_in_scratch`,
  `_run_verifier_driver`): the same `GitRunner` seam starts the interpreter (`-I -B -S
  <driver>`, environment `{"PATH": ...}` plus `extra_env`, `timeout=120`, text mode);
  `system_python_program()` picks the first `python3` on `PATH` for Python's absolute
  `sys.executable`. The scratch directory comes from `TempRoot::make_dir` and is removed on
  every exit. Not hermetic by nature: a `TimeoutExpired` text names the interpreter path;
  the interpreter's own output (tracebacks with the run's paths) needs the `tmp-paths`
  normalizer in the cases.
- **Python behaviours added to `pyfmt`:** `os.path.realpath` (`py_realpath`),
  `str.isdigit` and `int()` over Unicode digits with the 4300-digit limit (`is_digit`,
  `int_of_digits`, table `DIGIT` generated by `tools/gen_py_tables.py`), and `repr` of a
  `str` holding lone surrogates (`py_repr_code_points`, for `os.fsdecode` paths).
- **Index and HEAD probes:** the case snapshot leaves `.git` out, so the
  `*-probe-*` cases of `_stage_state_for_commit` and `rollback_plan_approval_write` call the
  `_probe` wrapper/op, which returns the call's effect as `git ls-files -s` plus `HEAD`.
- **Wrong JSON shapes (D-011):** the three per-commit state diffs reproduce Python's `set()`, `in`,
  `.get` and `sorted()` on a list, str, int, bool or null where a dict belongs (320 `shape` cases,
  and a 1,125-case grid checked once). The only inexact spot is `sorted()` over mixed str and int
  keys, whose `TypeError` operand order follows the string-hash seed; Rust uses document order (first appearance) and names the first comparison of that order; registered as `DIV-HASH-SEED-ORDER`. Five shape cases whose Python output varies with the seed were dropped.
- **Non-UTF-8 paths:** `_git_identity` refuses a repository at such a path with the same
  `UnicodeDecodeError`; `_find_probed_worktree` compares real paths as bytes (equal to Python's
  surrogate-escaped comparison). See `DIV-NONUTF8-PATH-STR`.
- **`py_realpath` inputs exercised** (for the later merge onto the shared one): the unit test
  covers a symlink to a relative directory, `..` through a symlink, a missing tail with `..`, a
  two-link loop, `/..`, `//a`; the cases use `.`, `./sub/.`, `sub/..`, `sub`, `.git` and absolute
  nonexistent paths (`/no/such/...`, `/../../a`, `/no/such/./x/..`) through `_git_identity` and
  `_find_probed_worktree`.
- `// TODO(3c-1): use pyfmt::ops` marks the four local JSON-value helpers to consolidate.

## Step 5b: the claim, guard and lifecycle helpers and the history checks

`src/git_transitions_5b.rs` ports the 38 functions of slice 5b and the held-back
`_working_tree_diverges_from_commit`; the shim ops are `git.<function>` without the leading
underscore (`src/git_transitions_5b_ops.rs`, reached through the end of the 5a dispatch), the
Python wrappers are `g5b_*`, and the cases are `rust/parity/cases/git5b-*`.

- **Nothing was ported twice.** The 3d primitives the functions need (`read_claim_bytes`,
  `publish_claim_exclusive`, `validate_worktree_identity`, `local_identity_observation`, the
  process registry of held primitives and guard locks) and the 5a functions (`git_identity`,
  `dirty_paths`, `origination_reference_commits`, ...) are called, not copied. None of the 38
  existed in 3d under another name (3d has `read_plan_approval_guard`, not `read_guard`).
- **Where the types are `Value`.** What Python stores or prints as it came is a `serde_json`
  `Value`: the fields of `_build_claim_record`, the claim of `claim_is_this_worktree`,
  `_ownership_escape_hint` and `_attach_ownership_evidence`, the ids of
  `_release_guard_path_locked`, the census, the version of `workflow_release_lags` and the root of
  `_working_tree_release_is_current` (`Path(5)` is a `TypeError`). `work_item_id` and `gap_oid` are
  `&str` in the core; the shim raises `'<type>' object has no attribute 'encode'` for any other
  type before it calls them. The mappings of `any_protected_path_*` are passed as key lists; the
  callers validate them.
- **Exceptions that carry data.** `WorkflowError::set_attr` and `attr_mut` let
  `_attach_ownership_evidence` set `ownership_evidence` in place; a failure part-way leaves what was
  attached before it, as Python does. A refusal with `.evidence` answers `{"raised", "evidence"}` in
  the wrapper and the op, so the evidence is compared too.
- **Files under `.git`.** The case snapshot leaves `.git` out, so a case seeds the claim, guard and
  witness files, a linked worktree or a held primitive with `setup` steps (`write`, `mkdir`,
  `symlink`, `remove`, `git`, `note_primitive`; `{claims}`, `{top}`, `{common}`, `{token:ID}` and
  `{lifecycle:ID}` in paths and texts), run by the same rules in the wrapper and in the op; the
  writing ops (`_publish_guard`, `_release_guard_path_locked`) answer the claims directory's
  contents and the held primitives afterwards.
- **Randomness.** `_build_claim_record` draws `owner_token` from the `IdSource` seam; its cases
  declare the `uuid-hex` normalizer on that line.
- **Typed parameters traced to their Python producers (D-011).**
  - `any_protected_path_*` mappings: the only callers pass `fingerprint.load_implementation_stage_classification(...)`, which returns `MappingProxyType(dict(...))` and validates every prefix key with `_validate_exclusion_prefixes`. A hand-written wrong type fails inside the loader (a different function, earlier). A non-`str` key can survive only in the two path mappings (`dict([[1, 2]])`); it never equals a `str` path, so a key list of the `str` keys is exact. Not reachable at this boundary.
  - `work_item_id`: production values are CLI arguments or state dict keys (JSON object keys are always `str`); `work_item["work_item_id"]` is the one state value a hand edit could type wrongly. Only the path builders and what calls them (`claim_path`, `guard_path`, `guard_mutation_lock_path`, `lifecycle_lock_path`, `amendment_witness_path`, `read_guard`, `lifecycle_lock_held`, `assert_lifecycle_lock_held`, `read_amendment_witness_bytes`, `_witness_sha256`, `_publish_guard`) call `work_item_id.encode()`, so only they raise `'<type>' object has no attribute 'encode'` for a non-`str` id; a caller that holds a `Value` passes it through `git_transitions_5b::encode_arg`, as the shim does (cases `*-int-id-attribute-error`). `_ownership_escape_hint`, `_attach_ownership_evidence` and `verify_dirty_resume_safety` never encode: Python carries on and prints `repr(work_item_id)` (`no claim exists for 5 -- ...`), and `verify_dirty_resume_safety` tests `id not in <dict>` (a list or dict id is `TypeError: cannot use 'list' as a dict key`); these three take a `Value` and reproduce that (cases `*-id-int-*`, `verify-resume-id-*`). `scan_identity_reference`, `checkpoint_origination_provable` and `validate_technical_approval_commit` also never encode but pass the id to the shared 5a/git_state readers (`.get(id)` on decoded state, `repr`), which take `&str`; a non-`str` id has no production caller (state keys are `str`), so it is documented, not reproduced, and the shim refuses it as a bad request.
  - `gap_oid`: `identity_gap_authorization_path` is called with `gap_observation_id(...)` (a sha256 hex digest) by `authorize_identity_reference_gap` and the identity query that reads an authorization, and with a caller-supplied `gap_oid` by `mark_identity_reference_gap_consumed`; no production caller passes a non-`str`. The shim raises the `.encode()` `AttributeError` for another type.
  - `reviewed_implementation_head` (`older` of `_generation_record_interval_first_parent_members`) and `technical_approval["reviewed_content_commit"]` (`base` of `any_protected_path_changed_since`): hand-edited state values that Python only tests for truthiness. A truthy non-`str` reaches `subprocess` and raises `TypeError: expected str, bytes or os.PathLike object, not <type>`. Reproduced by `git_transitions_5b::fspath_arg` at the boundary (the first bad argument wins), with int, list, true, dict, null and float-valued cases.
  - `_publish_guard` body `lease_id`: `secrets.token_hex(16)` built by `acquire_guard` (and its sibling at the guard takeover). Not reachable; a non-`str` lease is refused by the shim as outside the domain.
  - `release_guard_path_locked(lease_id)`: `held.get("lease_id")` of a guard `read_guard` validated, or a caller value; typed as `Value` with the exact refusal, cases `release-guard-lease-*`.
- **Temp names.** `_publish_guard`'s case replaces Python's `mkstemp` names with the counter `00000001` (the wrapper patches `tempfile._get_candidate_names`, the op uses `FixedRootTemp`), as the 3d cases do, so the `FileExistsError` text compares byte for byte.
- **Scratch files in a recorded tree.** The `diverges-untracked-pyc*` and `*pycache*` cases write their `.pyc` and `__pycache__` fixtures with `setup` steps and remove them with `teardown` steps after the call, so no bytecode-named file is recorded (they are text fixtures, not bytecode, and neither side runs Python on them).
- **`DIV-HASH-SEED-ORDER`.** `validate_technical_approval_commit` sorts the field diff of a
  hand-edited work item (a list holding a str and an int); the `TypeError` operand order follows the
  string-hash seed in Python, document order in Rust. Unit test
  `technical_commit_field_diff_with_mixed_key_types_is_ordered_by_document_position`; no case.

## Step 5c: the history discovery, the verifier checkout and the claim, lock and identity functions

`src/git_transitions_5c.rs` (discovery, validators, pinned checkout, isolated verifier, review-entry
commit) and `src/git_transitions_5c_claims.rs` (claims, the three locks, the identity document, the
identity-reference gap, `load_config`, the plan-approval rollback) port 39 of the slice's 40
functions; the shim ops are `git.<function>` without the leading underscore
(`src/git_transitions_5c_ops.rs`, reached through the end of the 5b dispatch), the Python wrappers
are `g5c_*`, and the cases are `rust/parity/cases/git5c-*`. Each doc comment names its Python line.

- **Held back:** `_static_import_closure` (workflow_state.py:13194) calls `ast.parse` and
  `ast.walk` over the verifier sources, a Python source parser with CPython's `SyntaxError` text
  that no slice ported then (it is ported in step 5g, part 1, over `workflow-pyast`). Its callee
  `_follow_import_name` is ported (`follow_import_name`).
- **Nothing was ported twice.** The 3c helpers (`parse_state_writer_declarations`,
  `build_verifier_driver`, `validate_claim`, `plain_command_state`, `item_view`, `default_config`,
  `bundle_generation_*`, the literals, `require_state_revision_step`, ...), the 3d primitives
  (`read_claim_bytes`, `publish_worktree_identity`, `read_identity_gap_authorization`,
  `PrimitiveHeld`, the plan-approval guard and journal readers) and the 5a/5b functions
  (`ls_tree_at_commit`, `materialize_census`, `run_verifier_driver`, `scan_identity_reference`,
  `claim_path`, ...) are called, not copied. Two visibility changes only: `scoped_state_from` and
  `make_driver_dir` are `pub(crate)`.
- **Locks are closures.** `guard_mutation_lock` (primitive 6), `lifecycle_lock` (9) and
  `identity_gap_lock` (4) take the body as a closure and release the primitive and the descriptor
  on every exit, as the `with` statement does; the identity-document lock (3) is the same
  helper. The lifecycle lock refuses (`LifecycleLockOrderError`) before any git call while any
  primitive is held.
- **Scratch directories and temp files** come from the `TempRoot` seam. The wrappers of the
  functions that make them (`_materialize_pinned_worktree_at_commit`,
  `_execute_verifier_isolated`, `replay_completion_obligation`) give Python a private root whose
  names are the counter `00000001`, ... (they patch `tempfile._get_candidate_names` as the 5b
  wrapper of `_publish_guard` does) and the Rust ops use `FixedRootTemp` on a root of their own;
  both show the root as `<TMP>` in an error text and answer what is left in it.
- **Hand-written JSON (D-011).** What a file or a state can feed stays a `serde_json::Value`: the
  work item of `verify_checkpoint_completions`, the work item id of the four `discover_*` searches
  and of `verify_checkpoint_completions` (a `null` id matches the commits that lack the
  `Workflow-Work-Item` trailer, as Python's `None != None` does), the review content id of the two
  single-commit lookups (`dict.get` of an unhashable value is a `TypeError`), the census, the
  recorded verdict, the obligation id, the evidence mapping, the witness and the probe. The
  committed states are read through `read_json_at_commit_or_empty` and the `py_get`/`py_subscript`/
  `py_iter` helpers, so a list, `null` or string where a dict belongs raises Python's exact text,
  and succeeds where Python does (`.get` on a missing key). `value in <frozenset>` of the
  generation-record and review-entry phases is `in_str_set`: an unhashable phase is the
  `TypeError` of CPython.
- **Typed parameters traced to their Python producers.**
  - `work_item_id` of `resolve_claim`, `observe_claim` and the three locks: a CLI argument or a
    state key; `claim_path` and the lock path builders call `.encode()`, so the shim raises the
    `AttributeError` for another type (cases `*-int-attribute-error`).
  - `work_item_id` of the three commit validators, `_assert_generation_record_terminal_chain_continuity`,
    `commit_pending_applying_review_feedback_entry` and `rollback_plan_approval_transaction` (the
    journal's validated `work_item_id`): a state key or a validated journal string, `&str`; the
    shim refuses another type as a bad request (no production caller, `str` JSON keys).
  - `owner_token` of the rollback: a command-line value compared with the journal's validated
    string.
  - `now` of the identity writers and of `authorize_identity_reference_gap`: `_utc_now_stamp()`,
    always a `str`.
  - `evidence` of `authorize_identity_reference_gap` and `_establish_or_repair_identity`: the
    `.evidence` of the library's own `IdentityReferenceUndecidableError` and the output of
    `local_identity_observation`; a `Value`, so a wrong-typed one raises Python's error (cases
    `evidence-is-a-list-attribute-error`, `local-identity-is-a-string-attribute-error`), except its
    `state_rel_path`, which the scan always sets to a `str` and a non-`str` is outside the domain.
  - `user_authorization`: a command-line `str` or `None`; any value compares unequal and refuses.
  - `gap_oid` of `mark_identity_reference_gap_consumed`: a digest the caller read from a record;
    a `Value` whose `.encode()` fails inside the identity-gap lock, as in Python.
  - `probe` worktree rows of `_scan_views` and `_reservation_liveness`: built by
    `_probe_worktrees` (`path` is a `str`); a non-`str` path is outside the domain and the port
    refuses it with a named `TypeError`. The rest of the probe and the witness stay `Value`s.
  - `attribution` of the review-entry commit: command-line strings, `&[String]`.
  - `repo_root` of `verify_wfo_state_serialization` is `str | Path`; the wrapper passes the `str`.
- **Case setup.** The 5b `setup` steps gained `chmod` (`{"chmod": path, "mode": "0o755"}`), used
  to flip the executable bit in a pinned-checkout case. The identity document, claim and
  authorization files are written by `setup` steps under `.git` (which the snapshot leaves out)
  and the writing ops answer what is left there. Cases whose output carries the case's own path
  declare `tmp-paths`, including the identity document file it wrote.
- **Python behaviours added to the shared helpers:** none; the ports use `pyfmt`, `pure_state`
  and `pyjson` as they are.
- **`DIV-HASH-SEED-ORDER`.** `validate_legacy_retirement_commit` and
  `validate_resume_implementation_commit` sort the field diff of a hand-edited work item (a list
  holding a str and an int) before they read the item as a dict; the `TypeError` operand order
  follows the string-hash seed in Python, document order in Rust. Unit test
  `legacy_and_resume_field_diffs_with_mixed_key_types_are_ordered_by_document_position`; no case.
  `validate_bundle_generation_record_commit` reads the item with `.get` first, so the same input is
  a plain `AttributeError` there (unit test
  `bundle_record_validation_reads_the_item_as_a_dict_before_it_sorts_a_field_diff`).

## Step 5d: the generation-record, claim, guard, witness and registry transitions

`src/git_transitions_5d.rs` ports the 23 functions of slice 5d (each doc comment names its Python
line, Workflow 2.29.18); the shim ops are `git.<function>` without the leading underscore
(`src/git_transitions_5d_ops.rs`, reached through the end of the 5c dispatch), the Python wrappers
are `g5d_*`, and the cases are `rust/parity/cases/git5d-*`. Nothing is held back: every callee was
already in Rust.

- **Ported:** `discover_current_bundle_generation_record_commit`, `_classify_generation_record_interval`,
  `_other_revision_found_suffix`, `discover_current_functional_checklist_evidence`,
  `classify_plan_approval_outcome`, `_claim_or_refuse`, `_classify_checkpoint_start`,
  `_current_owner_token`, `clear_malformed_guard`, `guard_holder_is_running`, `assert_claim_owner`,
  `takeover_evidence`, `read_amendment_witness`, `write_registry_and_mapping`,
  `observe_checkpoint_start_release`, `_acquire_guard_locked`, `_release_guard_path`,
  `_publish_amendment_witness`, `acquire_guard`, `release_guard`, `_rollback_witness`,
  `owner_mutation` and `release_checkpoint`.
- **Nothing was ported twice.** The history lookups (`discover_*_commits`,
  `validate_bundle_generation_record_commit`, `assert_generation_record_terminal_chain_continuity`),
  the claim and guard readers and writers of 5b and 5c (`resolve_claim`, `observe_claim`,
  `read_guard`, `publish_guard`, `release_guard_path_locked`, `guard_mutation_lock`,
  `lifecycle_lock`, `identity_reference_admits`, `registered_worktrees`, `claim_is_this_worktree`,
  the path builders), the 3d primitives (`read_claim_bytes`, `observation_id`,
  `describe_unreadable_record`, `guard_observation_id`, `assert_not_symlink`, `loads_raw`, the
  holder-lock registry, `guard_held_by_another_process`, `live_holder_message`) and the 3c helpers
  (`bundle_generation_record_role`, `claim_reference`, both authorization literals,
  `validate_witness`, the two registry validators) are called. `_primitive_held` is the
  `PrimitiveHeld` guard of `state_io.rs`; `_validate_claim` is `pure_state::views::validate_claim`
  (through `resolve_claim`). The one helper added to the shared code is `pyfmt::dumps::dumps_indent2`
  (`json.dumps(value, indent=2)`, insertion order, `ensure_ascii`), which the registry writer needs.
- **Shared-code fix.** `WorkflowError` now gives every `LifecycleRefusalError` subclass the
  `evidence = {}` attribute `LifecycleRefusalError.__init__` always sets (a refusal built without
  evidence, like `LifecycleLockOrderError` of 5c, had none, so a wrapper that reports `.evidence`
  answered a bare exception frame). Cases `git5d-publish-witness-lifecycle-lock-refused-*`.
- **Locks and windows are closures.** `owner_mutation` is `acquire_guard`, `assert_claim_owner`
  under the guard, the body, then `release_guard` on every exit; an error of the release replaces
  the body's, as a `finally` does. `release_checkpoint` converts an `OSError` of the whole window
  (including the guard's acquisition and release) into `CheckpointOwnershipUnavailableError`
  (`cannot release ... ({exc})`); the unit test makes the claims directory unwritable and skips
  as root.
- **Randomness and temp names.** `acquire_guard` draws the lease id (`secrets.token_hex(16)`) from the
  `IdSource` before its first git call, as the body dict does (unit test). `_publish_guard`'s and the
  witness writer's temp files come from the `TempRoot`; the cases use the counter names
  (`00000001`, ...) on both sides and declare `uuid-hex` where a lease id is printed. Observation ids
  of records that hold the run's own paths are masked by the `mask` argument of the
  `takeover_evidence` wrapper and op (the same key names on both sides).
- **Hand-written JSON (D-011).** What a file or a state can feed stays a `serde_json::Value`: the
  claims, guards and witnesses read from the claims directory, the journal of
  `classify_plan_approval_outcome`, the record of `_claim_or_refuse`, the witness of
  `_publish_amendment_witness` and `_rollback_witness`, the lease of `release_guard`, the body of
  `_acquire_guard_locked`, the registry and mapping of `write_registry_and_mapping` and the
  registry file it reads (any shape: a list, `null`, a dict of `checkpoints`, an element without
  `id`, an unhashable id, bytes that are not UTF-8, NUL-led, UTF-16 or zero-filled), so Python's
  exact `TypeError`, `AttributeError`, `KeyError` or `JSONDecodeError` is raised, and Python's
  success where it succeeds (`dict([["schema_version", 1], ...])` of a `previous` that is a list of
  pairs, a registry whose `checkpoints` key is absent). `_rollback_witness` builds
  `dict(witness["previous"])` with the shared `PyDict::of`; a pair list that gives a key that is not
  a `str` fails the schema check as Python does, and one that would pass it with such a key is named
  out of the domain (a `TypeError`).
- **Typed parameters traced to their Python producers.**
  - `work_item_id` of the claim, guard and witness functions: a CLI argument or a state key, so
    `&str`; the path builders call `.encode()` and the shim raises the `AttributeError` for another
    type (cases `*-work-item-int-attribute-error`). `_classify_checkpoint_start` and
    `observe_checkpoint_start_release` reach `state.get(id)` first, so they take a `Value`: an `int`
    or `null` id finds no entry (`CheckpointNotInProgressLocallyError` naming `5`), a list id is the
    `unhashable` `TypeError` (cases `*-work-item-int-has-no-entry`, `*-work-item-list-is-unhashable`);
    an entry found means the id was a `str`.
  - `work_item_id` and `implementation_revision` of the history lookups
    (`discover_current_*`, `_other_revision_found_suffix`, `_classify_generation_record_interval`):
    state values that only reach f-strings and trailer comparisons, so `Value` (`None`, `True`, a
    list format as Python's `str()` does; a `null` id matches the commits without the work-item
    trailer). `_classify_generation_record_interval` hands the id to
    `validate_bundle_generation_record_commit` only for a commit whose trailer equals it, which for
    a non-`str` id is the `null` id and a commit without the work-item trailer: named out of the
    domain (a `TypeError`), since 5c's validator takes `&str`.
  - `base_commit`, `head`, `commit`, `checkpoint_id`, `now`, `step`, `step_class`, `role`:
    command-line values, state values the callers have validated, git output or library constants;
    `&str`, as in 5c. `classify_plan_approval_outcome` formats `journal["base_commit"]` as the
    f-string does (a validated journal holds only strings).
  - `owner_token` of `assert_claim_owner`, `owner_mutation` and `release_checkpoint`: the
    `--owner-token` argument or the `owner_token` of a claim `validate_claim` accepted (a `str`);
    `holder_owner_token` of `acquire_guard` is `str | None` (`Option<&str>`),
    `authorized_lease_id` the `lease_id` the authorization quoted or `None`. `user_authorization` of
    `clear_malformed_guard` is a `Value`: any non-`str` compares unequal and refuses.
  - the classification of the interval walk: `fingerprint.load_implementation_stage_classification`
    returns validated mappings, passed as key lists exactly as in 5b (`PathClasses`).
  - the registry of `write_registry_and_mapping` comes from `generate_registry` (which validates
    `work_item_id` with `validate_work_item_id`); a registry whose `work_item_id` or whose new
    checkpoint id is not a `str` reaches the origination scan, which takes `&str` (5b): named out of
    the domain (a `TypeError`), no case.
- **Case setup.** Two setup steps were added to the 5b ones, run by the same rules in the wrapper
  and in the op: `{"publish_guard": body, "work_item_id": id}` publishes a guard body through
  `_publish_guard`, so this process holds its lock and the primitive `5`; `{"hold_flock": path}`
  starts a child Python process that holds an exclusive `flock` on the file until the wrapper or
  op returns (the "another process holds the guard" case of `guard_holder_is_running`,
  `acquire_guard` and `observe_checkpoint_start_release`). The writing ops answer
  `{"result", "claims", "held"}` (the claims directory and the held primitives afterwards).
- **Cases.** 416 `git5d-*` cases (393 plus the cross-review additions: three pinned divergences of
  `write_registry_and_mapping`, fourteen mutation killers, two history cases, one witness case and
  three order cases), one per distinct (statements run, recorded output with run-specific
  paths, ids and type names masked). Python statement coverage of the 23 functions (line trace of
  the Python side of every case, header lines of compound statements counted): 281 of 287 statements
  with the 523 cases first written and 281 of 287 after trimming; the six never run are races
  (a guard published between two reads, an `OSError` of the guard window that needs a permission
  failure) covered by unit tests or unreachable without a second process.
- **Order of the git call and the `.encode()` of a non-`str` id.** In `acquire_guard` Python runs
  `_worktree_git_dir` (a git call) and the `step_class` check before the path builders reach
  `work_item_id.encode()`, so an id that is not a `str` fails with the git error (a missing
  repository, `FileNotFoundError`) or the unknown-`step_class` refusal first, and with the
  `AttributeError` only when both pass. The shim ops `acquire_guard` and `owner_mutation` run
  `guard_preamble` (the same two steps, which `acquire_guard` itself calls) before they report the
  `AttributeError` (cases `git5d-acquire-guard-work-item-int-in-a-missing-directory-fails-the-git-call-first`,
  `...-with-unknown-step-class-refuses-first`, `git5d-owner-mutation-work-item-int-in-a-missing-directory-fails-the-git-call-first`).
  The other ops reach `.encode()` first (the path builders hash the id before they call
  `claims_dir`), as before.
- **The witness writers report the claims directory.** The claims directory lies under `.git`, which
  the case snapshot does not hold, so the cleanup of the temp file of a failed replace was not
  observable. `g5d_publish_amendment_witness` and `g5d_rollback_witness` (and their Rust ops) answer
  an error as `{"raised", "claims"}` (plus `"evidence"` for a refusal that carries it), where `claims`
  is the sorted listing of the claims directory (`git5d-publish-witness-witness-path-is-a-directory-fails-the-replace`
  shows that no `.amendment-*.tmp` is left).
- **Unit tests that need harness hooks.** The release of the guard replacing the result or the error
  of the window (`an_error_of_the_guard_release_replaces_the_result_of_the_window`), the holder lock
  that `release_guard` closes when the guard is already gone (`release_guard_closes_the_holder_lock_of_the_lease`)
  and the null work item id of `id_matches` (`a_null_work_item_id_equals_an_absent_trailer_only`).
  The held-primitive registry is process-wide, so the tests name their own lease rather than asking
  whether any `5` is held.
- **Git call order** was recorded from Python (`subprocess.run` patched) for `acquire_guard` (fresh,
  own leftover, other worktree, own takeover guard), `assert_claim_owner`, `release_checkpoint`,
  `takeover_evidence`, `_current_owner_token`, `guard_holder_is_running` and `_claim_or_refuse` and is
  pinned by the unit tests of `git_transitions_5d.rs` (`top`/`common` pairs of the claims directory,
  `abs` of `_worktree_git_dir`); the history functions' call order is pinned with a scripted runner.
- **`DIV-HASH-SEED-ORDER`.** No new site. `write_registry_and_mapping` reaches the registered site of
  `validate_registry_mapping_coverage` (the `sorted()` of the unowned ids): unit test
  `registry_with_unowned_ids_of_mixed_types_is_ordered_by_document_position`.
- **Hygiene.** The unit tests of `plan_guard.rs` (slice 3d) made their scratch directories with
  `SystemTempRoot` and removed them at the end of the test, so a failed assertion (the flaky
  `the_staged_inode_lock_refuses_with_the_named_class`) left `wc-plan-guard-*` behind in `/tmp`,
  which is a RAM file system here. They use the `TestDir` drop guard now.

## Step 5e: the claim, takeover, release and ownership transitions and the amendment-witness lifecycle

Four modules port the 28 functions of slice 5e (each doc comment names its Python line, Workflow
2.29.18): `src/git_transitions_5e.rs` (the reconciliation table, the ledger coverage and the
checkpoint-reachability conformance, `--write-findings-record`), `src/git_transitions_5e_lifecycle.rs`
(the witness lifecycle), `src/git_transitions_5e_claims.rs` (the claim, takeover, release and ownership
functions) and `src/git_transitions_5e_ops.rs` (the shim ops `git.<function>` without the leading
underscore, reached through the end of the 5d dispatch). The Python wrappers are `g5e_*` and the cases
`rust/parity/cases/git5e-*`.

- **Ported:** `parse_reconciliation_table`, `_pre_flight_wfo_ledger_coverage`,
  `_write_findings_record_cli`, `_resolving_commits_trailers`, `_open_witness_liveness`,
  `_resolution_visible_anywhere`, `_bootstrap_derivable_entries`,
  `verify_checkpoint_reachability_conformance`, `_lagging_checks`, `verify_wfo_ledger_coverage`,
  `assert_amendment_resolution_held`, `_bootstrap_amendment_witness`, `release_amendment_resolution`,
  `_take_over_claim_window`, `recover_abandoned_destructive_guard`, `_evaluate_lifecycle`,
  `_clear_witness`, `release_checkpoint_start`, `_enforce_claim_lifecycle`,
  `reserve_amendment_resolution`, `advance_amendment_witness`, `clear_amendment_witness`,
  `clear_amendment_resolution`, `claim_checkpoint`, `release_checkpoint_start_confirmed`, `adopt_claim`,
  `take_over_claim` and `resolve_checkpoint_ownership`. Nothing is held back: no function of the slice
  needs the gate-policy or forge modules, an unported fingerprint function, the parser, or the open
  pull requests 3c-3 (#292) and 2c-gamma.
- **Reused, not ported twice:** every 3c helper the slice needs is on main (`entry`, `history`,
  `shows_resolved`, `journal_tokens`, `pinned_resolution`, `resolved_witness_from`, `none_witness`,
  `witness_template`, both projections and clear literals, `unrecorded_local_amendment`, the three
  authorization literals, `claim_reference`, `validate_checkpoint_start_release_confirmation`, the
  reconciliation parsers and evidence readers, `select_next_checkpoint`, `path_marker`,
  `state_file_digest`, `finding_dispositions_record_path`, `write_finding_dispositions_record`,
  `item_view`, `worktree_item_view`, `journal_holds_token`, `plain_command_state`); the 5a to 5d
  functions (`committed_item_view`, `scan_views`, `reservation_liveness`, `probe_worktrees`,
  `find_probed_worktree`, `rev_sha`, `symbolic_head_branch`, `read_amendment_witness`,
  `publish_amendment_witness`, `rollback_witness`, `claim_or_refuse`, `classify_checkpoint_start`,
  `observe_checkpoint_start_release`, `acquire_guard`, `release_guard`, `owner_mutation`,
  `release_checkpoint`, `takeover_evidence`, `observe_claim`, `establish_or_repair_identity`,
  `lifecycle_lock`, `guard_mutation_lock`, `verify_dirty_resume_safety`,
  `checkpoint_origination_provable`, `attach_ownership_evidence`, `highest_missing_test_item`,
  `reconciliation_evidence_ids_at_commit`, `materialize_pinned_worktree_at_commit`,
  `run_named_test_in_scratch`, `load_and_run_named_test`) and the 3d primitives (`state_lock`,
  `state_transaction`, `publish_claim_replacing`, `assert_not_symlink`, `guard_lock_is_ours`). The only
  addition to shared code is `in_fixed_tmp` of the 5c ops becoming `pub(crate)`.
- **Locks and windows are closures.** `with lifecycle_lock(...)`, `with state_lock(...)` and
  `state_transaction(...)` take the body as a closure. The 3d primitives take bodies that return a
  `WorkflowError`; an error of the git seam raised inside such a body is set aside while the primitive
  unwinds and returned unchanged afterwards (`Stash` in `git_transitions_5e_claims.rs`; unit test
  `a_git_error_set_aside_by_a_primitive_comes_back_unchanged`). `take_over_claim`'s and
  `recover_abandoned_destructive_guard`'s guarded windows release the guard on every exit, and an error
  of the release replaces the body's, as a `finally` does.
- **Hand-written JSON (D-011).** Everything an agent or a file can feed stays a decoded `serde_json::Value`
  read through the `py_*` accessors, so a wrong shape raises Python's exact `AttributeError`,
  `KeyError` or `TypeError` and Python succeeds where it succeeds: the state, registry, mapping,
  ledger-status and WF8c evidence documents (and `registry_path` or `mapping_path` of any truthy type),
  the plan-approval journal of the three reservation functions, the witness and the probe of the
  single-function ops, the takeover evidence (any JSON value, dict-like access with `.get`), the work
  item of `resolve_checkpoint_ownership`, the claim fields `takeover_count` and `previous_owner_tokens`
  (`+ 1` and `list(...)` of any type, including the `str`, `dict`, `bool` and `None` cases), the
  `state_revision` of `release_checkpoint_start`'s restore (`+ 1`: the `TypeError` texts of `str`,
  `list`, `None` and `dict`, a `bool` as 0 or 1, arbitrary-precision integers), the `journal_tokens`
  argument of `release_amendment_resolution` (`set(...)` of any iterable) and the amendment entries'
  `amendment_base_commit` (a list or a dict makes the `(seq, digest, base)` tuple unhashable:
  `TypeError: cannot use 'tuple' as a set element (unhashable type: 'list')`, also for the `in`
  test). `verify_wfo_ledger_coverage` keys its ledger by the first object stored (`True` and `1` are
  one key and `True` prints as `True`).
- **Typed parameters traced to their Python producers.**
  - `work_item_id` is `&str` in the functions whose first use of the id is a path builder (the
    path builders call `.encode()`, and the shim raises the `AttributeError` for another type; cases
    `*-work-item-id-int*`). Where Python refuses or returns before any path builder, the id is a
    `&Value` converted at the point where Python would `.encode()`: `adopt_claim`,
    `verify_checkpoint_reachability_conformance`, `take_over_claim`,
    `recover_abandoned_destructive_guard` (an int id with evidence given reaches the literal checks
    and quotes `5`), `assert_amendment_resolution_held`, `reserve_amendment_resolution` and
    `advance_amendment_witness` (no pinned amendment: the proof, `None` or `{}` comes back), and
    `release_checkpoint_start_confirmed` (the classify refusal before the release). An `int` or
    `null` id finds nothing in the state, a list id is the unhashable `TypeError` (cases
    `git5e-rv-*-int-id-*`).
  - `checkpoint_id`, `now`, `commit`, `head`, `seq` (a loop index of the bootstrap), `side`, `step`:
    command-line values, constants or library values; `&str` / `i64`. `side` outside the four sides is
    the `ValueError` of `_evaluate_lifecycle`. A witness `amendment_seq` is read as `seq >= 1`: a
    validated witness holds a non-negative `int`, beyond `i64` is beyond every history.
  - `holder_owner_token` and `authorized_lease_id` of the takeover and recovery windows are `str | None`
    (the claim's `owner_token` the evidence quotes, the guard's `lease_id`): an `int` in the evidence
    would be written into the guard body unchanged by Python and is named out of the domain here
    (`TypeError`; the evidence is built by `takeover_evidence`, never typed by hand).
  - `confirmed_claim_ref` is the first characters of a claim's `owner_token` (`str | None`);
    `user_authorization` and `guard_release_authorization` are `Value` (anything that is not the
    literal refuses); `user_confirmation` is a `Value` (a non-`str` is refused as the Python does).
  - the owner token of a claim is `validate_claim`'s `str`; `checkpoint_id` of a claim is a `str`, and
    both are read as such (a `TypeError` outside the domain otherwise).
  - the probe and the item views are built by `_probe_worktrees` and `_item_view`, so `path` and
    `realpath` are `str` and the history entries are objects; they keep their typed shape.
- **Order that is observable.** `_evaluate_lifecycle` reads the work item's committed view once per
  iteration of its eight-step loop; the order of `visible` entries, of `unreadable` reasons (deduplicated
  while extending) and of the `matching` scan (all digests computed, first match wins) follows Python.
  `_bootstrap_amendment_witness` sorts the resolved heads by path and the working-tree holders by
  `(head holds the entry, path)`, tests `if _entry(view, k)` by truthiness (an empty entry object is
  falsy) and ends in `StopIteration` when every entry at the last seq is empty. The git call order of
  `claim_checkpoint`, `_evaluate_lifecycle` and `release_checkpoint` was recorded from Python with
  `subprocess.run` patched (`tests/data/git_5e_calls.json`) and is pinned by
  `tests/git_transitions_5e_calls.rs`.
- **`--write-findings-record` prints.** `_write_findings_record_cli` answers `{"code", "stdout"}`: the
  failure body is `json.dumps(body, sort_keys=True)` (default separators, `ensure_ascii`), the success
  body the `indent=2` form; a lone surrogate in a message cannot be held by a Rust `String` (outside the
  domain).
- **DIV sites.** No new `DIV-HASH-SEED-ORDER` site: every set of `str` is only measured, tested for
  membership or passed through `sorted()`. `DIV-FLOAT` applies as everywhere (a float in a ledger or a
  state is refused by the reader; the cases avoid floats).
- **Races no case can reach (5 of 784 statements).** `release_checkpoint_start`: the restore mutator
  finding the entry gone (6541), the claim or guard changed between the restore and the unlink (6562) and
  the unlink failing (6569); `recover_abandoned_destructive_guard`: the claim changing between the
  fresh evidence and the observation under the guard (7635); `_open_witness_liveness`: the requester
  state becoming unreadable between two reads (8532).
- **Cases.** 867 `git5e-*` cases in the full set (committed first, so the dropped ones stay recoverable
  in the history), 774 after the trim of 93: a case is dropped when another case has the same set of
  Python arcs and the same output (run paths and ids masked), unless its name marks a boundary value or
  a byte shape (`*-bytes-*`: NUL-led, zero-filled, UTF-16 with either byte-order mark, UTF-8 BOM, empty,
  whitespace-only, truncated multibyte, not UTF-8; `-null`, `-empty`, `-zero`, `-bool*`, `-huge`,
  `-unhashable`, `-unicode`, `-crlf`; the seven quoting variants of the work item id: single, double and
  both quotes, newline, backslash, BMP and astral Unicode). The count is above the 600 target because 126
  byte-shape and 63 quoting cases are kept whole. Python statement coverage of the 28 functions (line and
  arc trace of the Python side of every case, header lines of compound statements counted): 779 of 784
  statements and 1655 arcs with the full set, and the same 779 and 1655 after the trim. 98 targeted Rust
  mutants (operators, boundaries, type checks, order, sides, evidence and journal shapes) were run against
  the full set: 96 are killed, and the kept set kills the same 96 (no mutant is killed only by a dropped
  case). The two survivors are equivalent mutants: `index == seq` to `index <= seq` right after an
  `index < seq` test, and the empty-string filter of the evidence map (which never holds an empty id).
  The first clause of `recorded_status` is killed by `git5e-rv-lagging-null-status-seq2` (a null status
  with seq 2).
- **Unit tests.** `tests/git_transitions_5e_calls.rs` pins the git call order of `claim_checkpoint`
  (fresh and repeated), `_evaluate_lifecycle` (witness absent and present) and `release_checkpoint`
  against the sequences recorded from Python, and the history walk of `_resolving_commits_trailers`
  against a scripted git; the modules' own tests cover the Python-exact helpers (`+ 1` of any JSON
  type, the unhashable tuple, dict displays, the set-aside git error, the findings command's JSON).
- **Known difference after the review.** `Stash::raise` keeps the set-aside git error when the
  unwinding of a 3d primitive itself fails after the body failed, where Python's second error would
  replace it. No realistic trigger (the unwinding is an `flock` release and a close); tracked as a
  `rust-post-port` issue, no code change. An error of the git seam that `_attach_ownership_evidence`
  annotates travels with its evidence as `Error::Carried` (case
  `git5e-rv-resolve-ownership-committed-state-not-utf8`), and `amendment_seq` is converted to an index
  only where Python compares it (cases `git5e-rv-open-liveness-seq-str-no-worktrees`,
  `git5e-rv-lagging-open-seq-null`).

## Step 5f: the plan-approval members, the provenance interval, the gate-policy commits, the pull-request transitions and the gate wrappers

Three modules port the 27 functions of slice 5f (each doc comment names its Python line, Workflow
2.29.19): `src/git_transitions_5f.rs` (the pre-amendment snapshot, the plan-approval members, the
`IMPLEMENTING` entry condition, the implementation-provenance interval, outcome and recovery, the
legacy promotion and the feedback-only manual verdict), `src/git_transitions_5f_policy.rs` (the two
gate-policy commit validators, the floor commits, the adoption preview, the three pull-request
transitions, `--commit-gate-policy-floor` and the two review-gate wrappers) and
`src/git_transitions_5f_ops.rs` (the shim ops `git.<function>` without the leading underscore,
reached through the end of the 5e dispatch). The Python wrappers are `g5f_*` and the cases
`rust/parity/cases/git5f-*`.

- **Ported:** `load_pre_amendment_snapshot`, `prove_plan_approval_index_closure`,
  `stage_plan_approval_commit_paths`, `promote_legacy_work_item`, `_plan_approval_member_bytes`
  (a 3c helper, ported here because only 5f calls it), `assert_plan_approval_members_fresh`,
  `resolve_fresh_plan_approval_members`, `assert_plan_approval_member_set_unchanged`,
  `implementing_entry_status`, `implementing_entry_reachable`, `_ingest_feedback_only_verdict`,
  `verify_implementation_provenance_interval`, `resolve_bundle_generation_outcome`,
  `stage_plan_approval_members`, `implementation_provenance_interval_reachable`,
  `verify_implementation_provenance_recovery`, `validate_gate_policy_adoption_commit`,
  `validate_gate_policy_floor_commit`, `commit_pending_gate_policy_floor`,
  `gate_policy_adoption_preview`, `query_and_store_pr_fact`, `begin_pr_review`,
  `assert_human_acceptance_pr_approved`, `commit_gate_policy_floor`, `_commit_gate_policy_floor_cli`,
  and, for GP-3's `ReviewGateStatusSeam`, `plan_approval_gate_status`,
  `technical_approval_gate_status` and the pure `plan_approval_gate_reachable`. `record_functional_evidence`
  and `record_pr_fact` are the protocol lane's (step 6); `_record_gate_evidence` was already ported
  (`claims_io::record_gate_evidence`) and `query_and_store_pr_fact` runs through it.
- **The seam is native.** `NativeReviewGateStatus { git, temp }` implements `ReviewGateStatusSeam`
  with the two wrappers; the stand-in `GateStatusNotPorted` and both `TODO(5f/5g)` markers are gone.
  The 16 GP-3 `evaluate_gate` / `assert_acceptance_evidence_current` cases that can the two wrappers
  keep their canned answers (they test the evaluation in isolation) and pass unchanged; 16
  `git5f-native-*` twins run the same fixtures with `"gate_status": "@native"`.
- **`implementing_entry_status` for the protocol lane** is `pub fn implementing_entry_status(git:
  &dyn GitRunner, repo_root: &Path, work_item: &Value, base_commit: &Value, head: &str) -> Result<Value,
  wferr::Error>` (Python's signature with the git seam first); `base_commit` is formatted with
  `str()` into the `base..head` range exactly as the Python's f-string does.
- **Shared-code edits.** `_plan_approval_member_bytes` (3c) is new in `git_transitions_5f.rs`;
  `git_state::verify_staged_blob_sha256_value` and `feedback::assert_feedback_matches_bundle_value`
  take the pinned sha256 and the work item's `base_commit` as decoded values (compared with Python's
  `!=`, quoted with `str()`/`repr()`), and the `&str` functions call them, so their outputs do not
  change; `BindingFields::to_value` builds the dict `parse_review_feedback_binding_fields` returns;
  `fingerprint_worktree::encode_link_target` and the 5e `with_state_lock` / `Stash` methods became
  `pub(crate)`; the GP-3 shim op runs the native seam for `"@native"`, and the 5e dispatch falls
  through to the 5f ops.
- **Git calls.** Every call goes through the 4a seam with the Python's argv and environment:
  `--literal-pathspecs ls-tree <commit> -- <path>` and `cat-file -p <blob>` (snapshot; a
  `CalledProcessError` is wrapped, any other failure propagates), `write-tree` (closure),
  `--literal-pathspecs add -- <present...>` and `--literal-pathspecs rm --cached -q --ignore-unmatch --
  <absent...>` with `literal_pathspec_env()` (staging), `cat-file blob <id>` (freshness), `rev-parse
  <head>` (interval, recovery), `diff --cached --name-only` and `commit -q -m "chore: record gate
  policy floor <digest[:12]>" -m "Workflow-Gate-Policy-Floor: <digest>"` (floor commits); the rest
  is the 5a-5e, fingerprint and GP-2/GP-3 functions'. The gate-policy caches are one `GpCache` per
  call, cleared where the Python calls `clear_caches()`. `gh` runs only through
  `forge::query_forge_pr_facts` with the caller's `GhRunner` and resolver (`run=`, `resolve=`); every
  forge case cans both, so no case spawns `gh`.
- **Seams.** Clock: `--commit-gate-policy-floor` without `now` reads the `Clock` (the cases fix it at
  `2026-02-03T04:05:06Z` on both sides: the wrapper patches `_utc_now_stamp`, the shim runs a
  `FixedClock`). Temp: the state transactions and the feedback write stage through the `TempRoot`.
  No id is made.
- **Typed parameters and D-011.** Every value read from a state, a journal, an amendment entry, a
  plan, a feedback field set, a fact or a forge answer is a decoded `Value`, converted at the
  Python's point: `repo_root / path` refuses a non-`str` member (`TypeError: unsupported operand
  type(s) for /`), a non-`str` revision in an argv is the `TypeError` of `os.fsencode`
  (`reviewed_implementation_head`, `reviewed_content_commit`, `pre_amendment_approval_commit`, a
  removal path), a NUL is `ValueError: embedded null byte`, a work-item id reaching a fingerprint
  resolver is validated first (`InvalidWorkItemIdError`), `base_commit` and `implementation_revision`
  are formatted with `str()`, phases and governing versions tested against a frozenset are hashed
  (`cannot use 'list' as a set element`), dict lookups by a decoded id are Python's (`KeyError: 5`,
  the unhashable `TypeError`), `state_revision + 1` follows Python for every JSON type, and `sorted()`
  of a journal's lists is Python's (the mixed-type `TypeError`). `head`, `mode`, `stage`,
  `required_active_milestone_substring`, `artifacts_path`, `state_path` and the floor command's
  `now` are command-line or library values (`&str`). `_ingest_feedback_only_verdict`'s
  `work_item_id` is `&str`: it is private and its only caller (`ingest_manual_review_verdict`, 5g)
  has resolved it.
- **Key order.** Every dict keeps the Python's insertion order. The parity frames sort keys, so 28
  `*-key-order` cases run a twin of a selected case with `PARITY_KEY_ORDER` set: both sides answer
  the result and an exception's evidence as their `json.dumps(indent=2)` text (entry status, plan dict, promoted state, ingest
  result, outcome, adoption preview, stored fact, requirements, review outcomes, both gate wrappers'
  `inputs`). The state files the transactions write are compared byte for byte by the files
  snapshot of every case.
- **`begin_pr_review`'s `next(...)`.** `chosen = fresh[0] if trigger or stored_key is None else
  next(c for c in fresh if c["key"] == stored_key["key"])` is `fresh[0]` in the port: the branch before
  it returned unless `fresh[0]["key"] == stored_key["key"]`, so the generator's first match is
  `fresh[0]` and `StopIteration` cannot arise.
- **Statements no public input reaches (3 of 701).** `commit_pending_gate_policy_floor`'s
  `floor_looser_than_head` refusal (21230-21231, one statement): it runs only when the working
  floor equals the virtual floor, and the virtual floor is `stricter(_effective_floor_of(adoption,
  committed), ...)`, so `stricter(effective, floor) == floor` always holds (`stricter` is a field-wise
  join); and its `return None` after staging (21237), which needs the staged state to equal `HEAD`'s
  although its floor differs from the committed one (a concurrent writer between the two reads, a
  race).
- **Cases.** 743 `git5f-*` cases in the full set (committed first, so the dropped ones stay
  recoverable in the history), 642 after the trim of 101: a case is dropped when another case has the
  same set of Python arcs and the same output (run paths and ids masked), unless its name marks a
  boundary value or a byte shape (`-null`, `-empty`, `-zero`, `-int`, `-list`, `-dict`, `-str`,
  `-true`, `-false`, `-huge`, `-big`, `-negative`, `-nul`, `-unicode`, `-quote(s)`, `-newline`, `-tab`,
  `-backslash`, `-colon`, `-glob`, `-dot`, `-dash`, `-symlink`, `-literal`, `-bytes-*`, `-utf8`,
  `-utf16`, `-utf32`, `-bom`, `-crlf`, `-unhashable`), is a `-key-order` or `-native` case, or is the
  only case that kills a mutant (8 cases). The cross-review of #332 restored
  `git5f-native-eg-tech-status-no-cause` (the trim had dropped it) and added four regression cases
  (`git5f-promote-items-list-id-int`, `-neg`, `-true`: a list of work items indexed by an `int` id,
  which the Python writes back through the same list; `git5f-floor-commit-working-floor-removed`,
  below), so 647 cases are committed. The set holds 16 `git5f-native-*` twins of GP-3 cases and
  28 `*-key-order` twins. Python coverage of the 28 functions (line and arc trace of the Python
  side of every case, nested functions included, header lines of compound statements counted): 698 of
  701 statements and 1098 arcs with the full set, and the same 698 and 1098 after the trim (the three
  are above). 166 hand-written Rust mutants (operators, boundaries, type checks, order, refusal
  classes, key order, git environment): 4 did not compile and were replaced by compiling variants;
  of the 162, the full set kills 157 and the kept set kills the same 157; `snap-literal-env`
  (`GitEnv::Inherit` for the snapshot's `ls-tree`) is invisible to the parity harness, which cannot
  set `GIT_*` variables, and is killed by `tests/git_transitions_5f_calls.rs`. The other four are
  equivalent over the whole domain: a non-`CalledProcessError` failure of the snapshot's `cat-file
  -p` (its argv is a hex id git itself printed, in the directory the `ls-tree` just ran in, so only a
  race can make it fail otherwise); `implementing_entry_status`'s ancestor test (the approval commit
  comes from `git log base..head`, so it is an ancestor of `head`); `commit_pending_gate_policy_floor`
  reading a non-dict working state's floor as `None` through the failed `.get` (the Python's
  `isinstance` gives the same `None`); and `gate_policy_adoption_preview`'s `head_commit` test
  (without a `HEAD` commit the file always differs from `HEAD`, which refused just before).
- **A refused floor commit stays on HEAD (as in the Python).** With the working state's
  `gate_policy_floor` key removed, `record_gate_policy_floor` re-adds the committed record as the last
  key, the reordered file stages, the commit is made, and `validate_gate_policy_floor_commit` refuses
  it (`state diff changes []`), leaving HEAD moved. Workflow 2.29.19 does the same on a canonical
  `HEAD` state; the port reproduces it (`git5f-floor-commit-working-floor-removed`) and #333 tracks
  the fix after cutover.
- **Write-back of the promoted item.** `promote_legacy_work_item` writes the new fields through the
  path the read took (`py_getitem`: a dict by a `str` key, a list by an `int` index, negative from
  the end), never assuming a dict; the subject of a floor commit slices the digest as
  `floor['digest'][:12]` does (a list sliced, a dict `KeyError`, any other non-`str` `TypeError`).
- **Unit tests.** `tests/git_transitions_5f_calls.rs` pins the argv and the removed pathspec
  variables of the snapshot's and the staging's git calls; `tests/git_transitions_5f_pure.rs` the
  plan predicate's matrix, the plan dict's field order and the staging-mode refusal.
- **DIV sites.** No new site: no set of `str` is iterated in hash order (the frozenset tests are
  membership only, `sorted()` everywhere else); floats and lone surrogates stay outside the domain
  (`DIV-FLOAT`, `DIV-LONE-SURROGATE`).

## Step 5g, part 1: the verifier closure and the completion obligations

Two modules port the six functions of slice 5g's first part (each doc comment names its Python line,
Workflow 2.29.19): `src/git_transitions_5g.rs` (`_static_import_closure`, `_resolve_one_obligation`,
`resolve_completion_obligations`, `completion_obligations_satisfied`, `work_item_completion_status`,
`complete_work_item` and the `ObligationVerdict` named tuple) and `src/linecache.rs` (the
`warnings.showwarning` of the closure's parse and the `linecache` it reads the source line with).
`src/git_transitions_5g_ops.rs` holds the shim ops `git.<function>` (reached through the end of
the 5f dispatch); the Python wrappers are `g5g_*` and the cases `rust/parity/cases/git5g-*`.
The verifier helpers the closure and the obligation call (`_follow_import_name`,
`_execute_verifier_isolated`, `discover_state_writers`, `_run_verifier_driver`) were already
ported in 5c.

- **The parse.** `_static_import_closure` parses each blob with `workflow_pyast::parse(text,
  path)` (D-017) and walks the AST in `ast.walk` order with `pyast_ops::closure_payload`, the
  payload the `pyast.parse` op answers. A `SyntaxError` (or subclass) is
  `VerifierClosureUnresolvableError` with its `str()`; any other failure of the parse (the
  `MAXSTACK` `MemoryError` "Parser stack overflowed - Python source too complex to parse")
  passes through, as Python's `except SyntaxError` lets it, and reaches the caller with its class
  and text. The text is the strict UTF-8, newline-translated output of `git show` (the 4a
  `hardened_run`), so a non-UTF-8 blob is `UnicodeDecodeError` before any parse. A deep AST is
  `DIV-PYAST-AST-DEPTH` (no case).
- **Warnings.** Every `SyntaxWarning` of a parse (a failed one included) is shown, in emission
  order, before the parse's result is used, through the `ShowWarning` seam: `Warning::format`'s
  line, then two spaces and the line `linecache.getline(path, lineno)` answers, stripped with
  `str.strip()` (`py_strip`), when it is not empty (a blank line prints as two spaces).
  `StderrWarnings` writes to stderr with the process's `Linecache` and an explicit working
  directory; `RecordedWarnings` keeps the text for unit tests. Python prints every warning of
  every parse (the default filters, `PyErr_WarnExplicitObject` with no registry), so a closure
  resolved for two obligations prints its warnings twice.
- **`linecache`.** `Linecache` keeps a read for the life of the process (a failure is not kept, as
  `updatecache` caches only lines it read), keyed by the path the name resolves to against the
  working directory given (absolute names as they are; Python keys by the name, against the one
  working directory of its process); `""`, `<...>` and `<frozen ...>` read
  nothing, a NUL in the name reads nothing (`os.stat`'s `ValueError`), a directory reads nothing
  (`IsADirectoryError`). The file is read as `tokenize.open` reads it: a UTF-8 BOM, the PEP 263
  cookie of the first line, or of the second when the first is blank or a comment (`cookie_re`,
  `blank_re`, `_get_normal_name`, then `codecs.lookup`'s lowercasing, `normalize_encoding` and the
  alias and module names of `encodings` that resolve to `utf-8` or `iso8859-1`, generated into
  `src/linecache_codecs.rs` by `rust/codegen/gen_linecache_codecs.py` and checked by
  `tests/linecache_codecs.rs`; the BOM test compares the normal name with `utf-8`, so `utf8`
  after a BOM reads nothing), the NUL check and the decode check of `detect_encoding`, then a
  strict decode with universal newlines (`\r\n` and `\r` become `\n`; `readlines()` splits only on
  `\n`, so U+2028 stays inside a line), an empty file is `['\n']` and a last line gets its `\n`.
  Its domain is the register entry `DIV-LINECACHE-ENV`: no `sys.path` search (in production
  `sys.path[0]` is the installed `scripts/`, and the closure's names are repository-relative
  `scripts/x.py`, so a hit there needs a `scripts/scripts/x.py`), no archive importer, a cookie
  naming another codec reads nothing (repository content: `git5g-closure-warn-disk-iso-8859-15-
  cookie-divergence` pins it), no `PYTHONWARNINGS`/`-W` filter (none is set by any
  Workflow command), and a FIFO or device is never opened.
- **`repr(exc)`.** `_resolve_one_obligation` reports any failure of the identity recomputation as
  `{exc!r}`. `wferr::Error::py_repr` gives `BaseException.__repr__` for the classes that reach it:
  `CalledProcessError(rc, [cmd])` for `check=True` and `CalledProcessError(rc, [args], stdout,
  stderr)` for `_hardened_run*`, which pass the outputs positionally (`GitError::CalledProcess`'s
  `positional_output`, set by `hardened_run` and `hardened_run_bytes`), `TimeoutExpired([cmd], timeout)`, a spawn `OSError` as
  `Class(errno, 'strerror')`, `UnicodeDecodeError('utf-8', b'<object>', start, end, 'reason')`,
  `KeyError(<key repr>)`, `JSONDecodeError('...')` and `Class('message')` for the rest. Exceptions
  raised with other arguments carry them as `WorkflowError::with_args_repr`:
  `InvalidWorkItemIdError(5)`, `InvalidWorkItemTypeError(3)` (the validators raise with the value
  itself), and the decode errors of `json.loads(bytes)` (the object is the text after a UTF-8 BOM).
  Each class is pinned against live Python by `wferr`'s unit test.
- **Shared-code edits.** `GitError::Decode` keeps the undecoded bytes (`Decode(error, object)`;
  the six construction and match sites); `GitError::CalledProcess` has `positional_output`
  (`GitError::raised_positionally`); `WorkflowError::with_args_repr` and `ARGS_REPR`;
  `fingerprint::validate_work_item_id`/`validate_work_item_type` and `fingerprint_git`'s
  `json.loads(bytes)` attach their arguments; `pyast_ops::closure_payload`,
  `gate_policy_evidence_git::argv_item` and `git_transitions_5c::conformance_of` became
  `pub(crate)`.
- **Git calls.** Through the 4a seam with the Python's argv: `cat-file -e <commit>:<path>` and
  `--no-replace-objects show <commit>:<path>` (closure), `--no-replace-objects cat-file blob
  <approval>:docs/ai-workflow/WORKFLOW_STATE.json` (a `CalledProcessError` and a `JSONDecodeError`
  are `VERIFIER_UNAPPROVED`; a decode error propagates), `rev-parse HEAD`
  (`resolve_completion_obligations`; a `CalledProcessError` is `UNRESOLVABLE` for every id), and
  the 4b/5c helpers' (`ls-tree`, `merge-base --is-ancestor`, `log base..head`, `hash-object`). The
  isolated verifier runs the first `python3` of `PATH` as 5c's does.
- **Seams.** `ObligationSeams { git, python, temp, warn }` travels down from
  `complete_work_item`. No clock and no id: `now` is the caller's.
- **Typed parameters and D-011.** The work item, the state and an obligation id are decoded
  values: `work_item["work_item_id"]` is Python's subscript (`KeyError`, the list/str
  `TypeError`), an unhashable id is the `dict.get` `TypeError`, the committed state's `.get`
  chain is Python's (`AttributeError` on a non-dict, `(x or {})` for a falsy owner), the live
  and durable records compare with `py_eq` (`True == 1`, a missing field equals `null`),
  `{entry.get("path"): entry}` hashes each path (`TypeError` for a list) and the last entry of a
  path wins, the verifier's `failing_assertions` go through `tuple()` (`py_iter`: a str's
  characters, a dict's keys, `TypeError` for an int or `None`), and the registry's ids are hashed
  as they are added to the set, then `sorted()` over CPython's set order (`setorder`, int/bool/
  `None` emulated exactly; ids mixing a `str` with a non-`str` are a `DIV-HASH-SEED-ORDER` site).
  A `base_commit` reaching the census's `ls-tree` goes through `argv_item`. `complete_work_item`'s
  `work_item_id` and `now` and the `commit` of `_resolve_one_obligation` are `&str` (a command line
  value and a `rev-parse` answer). A non-`str` obligation id is a dict key held as its
  `json.dumps` text in `completion_obligations_accepted` (`DIV-NONSTR-KEYS`); it never reaches
  the record, since such an id is never bound to a conformance and so never `PASS`.
- **Key order.** `ObligationVerdict::as_dict` is the named tuple's field order, pinned against
  `json.dumps(indent=2, ensure_ascii=False)` of live Python by a unit test; `complete_work_item`
  sets the existing keys in place and appends `completion_obligations_accepted`. 10 `*-key-order`
  twins run selected cases with `PARITY_KEY_ORDER`.
- **Statements no input reaches (1 of 152).** `_resolve_one_obligation`'s
  `verifier dependency ... absent at` refusal (13562): every closure path was checked with
  `cat-file -e` before it was queued (the entry by the closure, a module by
  `_follow_import_name`), so `ls-tree` finds it; a path that is a tree at the commit passes
  `cat-file -e` but its `git show` text (`tree <rev>:<path>` and the names) never parses, so the
  closure refuses it first.
- **Timing.** The closure over the real Workflow scripts (`workflow_state.py` and the five modules
  it imports, 1.6 MB) takes 0.59 s with a release build and 1.07 s with a debug build, against
  0.40 s for Python (interpreter start and the import of `workflow_state` included). No case
  commits those files (1.6 MB of fixture).
- **Cases.** 328 `git5g-*` cases in the full set (committed first, so the dropped
  ones stay recoverable in the history), 294 after the trim of 34: a case is dropped when another
  case has the same set of Python arcs and the same output (ids masked), unless its name marks a
  boundary value or a byte shape (the 5f list plus `-cr`, `-non-utf8`, `-isspace`, `-unreadable`),
  is a `-key-order` twin, or is the only case that kills a mutant (6 cases). The kept set: 84
  closure cases (36 of them warning cases: the line on disk present, absent, a directory, a
  symlink, unreadable, shorter, blank, whitespace only, with CR, CRLF, U+2028, a BOM, latin-1 and
  utf-8 cookies on the first or the second line, an unknown cookie, NUL bytes, undecodable bytes,
  a warning before a refusal), 124 `_resolve_one_obligation` cases, 35
  `resolve_completion_obligations`, 8 `completion_obligations_satisfied`, 8
  `work_item_completion_status` and 35 `complete_work_item` cases. The obligation fixtures follow
  `_ObligationFixture` of `workflow_state_completion_obligations_test.py` (a stub
  `scripts/workflow_state.py` whose `verify_wfo_*` the isolated verifier really runs). Python
  coverage of the six functions (line and arc trace of the Python side of every case, nested code
  included): 151 of 152 statements and 326 arcs with the full set, the same after the trim (the
  one statement is above). 139 hand-written Rust mutants (operators, boundaries, type checks,
  order, refusal classes, texts, key order, `linecache`'s reading and caching, `py_repr`), all
  compiling: the full set kills 131 and the kept set the same 131; 7 are killed only by the unit
  tests (`linecache`'s name, FIFO and cache rules and the final newline, which `str.strip()`
  removes before printing, and two `py_repr` shapes no case reaches); one is equivalent over the
  whole domain: `_resolve_one_obligation`'s `_is_ancestor` test, since the approval commit comes
  from `git log base..commit` and so is an ancestor of `commit` (the same as 5f's
  `implementing_entry_status`).
  After the cross-review, 12 cases were added (the cookie aliases `utf8`, `U8`, `cp65001`,
  `latin1`, `L1`, `8859`, `CP819`, `iso.8859.1`, `utf.8`, `utf8-`, a BOM before `utf8`, and the
  `DIV-LINECACHE-ENV` divergence case): 306 cases in all.
- **Unit tests.** `linecache.rs` (the `DIV-LINECACHE-ENV` pins: a file only under
  `scripts/scripts/` is not read, cookies outside the two families, the process-lifetime cache
  and an uncached failure, a FIFO that is never opened, names Python never reads, `tokenize.open`'s
  line handling, the warning text), `git_transitions_5g.rs` (the verdict's field order, the key
  text of a non-`str` id) and `wferr.rs` (`py_repr` per class against live Python).

## Step 5g, part 2: the plan-approval commit and journal, the routing, the amendment request, the resumption and the adoption

Two modules port seven functions of slice 5g (each doc comment names its Python line, Workflow
2.29.19): `src/git_transitions_5g2.rs` and `src/git_transitions_5g2_ops.rs` (the shim ops
`git.<function>`, reached through the end of the 5f dispatch). The Python wrappers are `g5g2_*`
and the cases `rust/parity/cases/git5g2-*`. Part 1 (#334) is independent of this part.

- **Ported:** `verify_plan_approval_commit`, `open_plan_approval_journal`, `route_work_item`,
  `request_plan_amendment` (209 lines, reviewed on its own), `request_plan_amendment_transaction`,
  `resume_implementation` and `adopt_gate_policy`. Every callee was ported before (5a-5f, 3c,
  3d, GP-1 to GP-3).
- **Shared-code edits.** `git_transitions::verify_committed_plan_approval_state_blob_value` and
  `verify_committed_blob_sha256_value` take the pinned sha256 as a decoded value (a journal's
  `expected_post_state_sha256` and `fifth_member_sha256`): Python's `!=` (only an equal `str`
  matches, through the new `pinned_sha256_differs`) and `str()` in the message; the `&str`
  functions call them, so their outputs do not change. `git_transitions_5f_ops::g5f_frame` became `pub(crate)` and the 5f dispatch falls
  through to the 5g-2 ops.
- **Git calls.** `rev-parse HEAD` through `_run` (the journal's `pre_procedure_head`, the
  amendment's `HEAD`) and `commit -q -m "chore: adopt gate policy <digest_prefix>" -m
  "Workflow-Gate-Policy-Adoption: <digest>"` (the adoption, the only commit of the part); the rest
  are the callees' calls. `base_commit` reaches `git log <base>..<head>` through `str()`, as the
  Python's f-string does (`None..<sha>` and `5..<sha>` fail in git, a NUL is `ValueError`).
- **Seams.** Id: the journal's `owner_token` (`secrets.token_hex(16)`) is drawn from an
  `IdSource`; the cases use a `SequenceIds` and the wrapper swaps `workflow_state.secrets` for a
  counter with the same answers. Temp: the journal is written to `mkstemp(dir=parent,
  prefix=".plan-approval-journal-", suffix=".tmp")` through the `TempRoot`, `fsync`ed, `os.link`ed
  (`FileExistsError` becomes `PlanApprovalTransactionInProgressError`, another `OSError`
  propagates), the directory is `fsync`ed and the temp name is unlinked in every case (an unlink
  failure replaces the outcome, as in the `finally`). The state transactions stage through the
  `TempRoot` too. No function reads the clock. The adoption commit takes the harness's fixed
  author and committer identity and dates (`GIT_AUTHOR_*`, `GIT_COMMITTER_*`) on both sides, so
  its sha is compared.
- **Typed parameters and D-011.** Every value read from a state, a journal, a config, a registry
  or a record is a decoded `Value`, converted at the Python's point: `journal[...]` is a
  subscript (`KeyError`, the list/str `TypeError`), `tuple(journal["applicable_paths"])` iterates
  any value (a `str` gives its characters, a dict its keys, an `int` is not iterable),
  `work_items.get(work_item_id)` hashes the id (`cannot use 'list' as a dict key`), `set(...)` of
  the journal paths hashes each element (`1` and `True` are one element) and `sorted()` is
  Python's (the mixed-type `TypeError`), `pre_history[-1]` indexes any truthy value (a `str`'s
  last character, a dict's `KeyError: -1`, `'int' object is not subscriptable`), phases and
  governing versions tested against a frozenset are hashed, `len(history)` and
  `history.append(entry)` follow the type (`object of type 'NoneType' has no len()`, `'str' object
  has no attribute 'append'`), `state_revision + 1` follows Python for every JSON type, and
  `setdefault` on a non-dict state is the `AttributeError`. `route_work_item`'s arguments are all
  decoded values (validated first, as the Python does). Command-line or library values are
  `&str`: `commit` and `state_path` of the verification, the journal's `work_item_id` and
  `approval_now` (both reach `&str` callees), `work_item_id` and `now` of the amendment, the
  transaction and the resumption; `reason`, `user_confirmation`, `confirmation` and the
  adoption's `now` are values.
- **Key order.** Every dict keeps the Python's insertion order (a new key is appended, an
  existing one keeps its place, as `dict.__setitem__` does). The journal file is
  `json.dumps(indent=2, sort_keys=True)` plus a newline, ASCII; the returned journal keeps the
  build order. 12 `*-key-order` twins answer the result as its `json.dumps(indent=2)` text; the
  files snapshot of every case compares the written state and journal byte for byte.
- **The transaction's witness.** The `request_plan_amendment_transaction` frame adds the
  amendment witness file after the call (it lives under `.git`, which the files snapshot leaves
  out), read as `Path.read_text()` reads it on both sides (strict UTF-8, universal newlines, a
  failed read raised out of the frame), so a rollback is compared:
  `git5g2-rpat-publish-fails-rolls-back` (the state directory made read-only) restores the
  bootstrap `NONE` witness on both sides, and `git5g2-x-unreadable-int` (a working history `[5]`
  under a matching `RESOLVED` witness, the state directory read-only) leaves the `OPEN` seq-2
  witness in place: the working view is unreadable after the failed publish, so `entry = {}`
  (workflow_state.py:9001) and no rollback.
- **The ancestor test after discovery is live.** `base_commit` is formatted into `git log
  <base>..<head>`, so a `base_commit` of `side.` makes the symmetric range `side...<head>`, which
  can discover an approval commit that exists only on `side`; `_is_ancestor` then refuses it
  (`git5g2-z-rpa-approval-not-ancestor-symmetric-range`).
- **Cases.** 306 `git5g2-*` cases in the first full set, trimmed to 286; the cross-review of #336
  added 69 (committed whole first), trimmed to 61, so 347 cases are committed. A case is dropped
  when another case has the same set of Python arcs and the same output (run paths and ids
  masked), unless its name marks a boundary value or a byte shape (the 5f list), it is the base of
  a `-key-order` twin, or it is the only case that kills a mutant (3 cases); the second trim
  touched only the added cases. The set holds 12 `*-key-order` twins. Python coverage of the
  seven functions (line and arc trace of the Python side of every case, nested functions
  included): 166 of 166 statements and 459 arcs with the full set, and the same after the trim.
- **Mutants.** 144 hand-written Rust mutants (operators, type checks, evaluation order, refusal
  classes and texts, key order, seams); the 3 that did not compile were replaced by compiling
  variants. The full set kills 131, the kept set the same 131; 5 more are killed only by unit
  tests: `len()` of a `str` in bytes and of a dict as 0 (`git_transitions_5g2.rs`), comparing the
  pinned sha256 by its `str()` (`git_transitions::pinned_sha256_differs`, an `int` of 64 ones
  against the `str` of 64 ones; no case can reach it, it needs a state blob whose sha256 is 64
  decimal digits), the second `git show` of the verification propagating its
  `CalledProcessError` (not killable by cases: it needs the object store to change between the two
  reads of the same `commit:path`, outside D-007; `tests/git_transitions_5g2_calls.rs` scripts a
  `FakeGit` whose second `show` fails and pins the `({exc})` text), and ignoring a failed witness
  rollback (both the state publish and the rollback stage temp files beside their targets, and a
  case cannot fail one directory and not the other in the right order; the same test file runs
  the `rpat-publish-fails-rolls-back` fixture with a `TempRoot` that refuses the state's temp with
  `EACCES` and every later one with `ENOSPC`, and asserts the rollback's `ENOSPC` replaces the
  publish's `EACCES`). The other 8 are equivalent over the whole domain: the committed state read
  as a list or any other non-dict (both answer `None`); `tuple()` before the path-set check (the
  callee builds the same set from any iterable and raises the same `TypeError` for a
  non-iterable); setting `active_work_item_id` to the equal id it already holds; a non-dict
  existing entry taking the creation branch (its `.get("phase")` raised before); a `None`
  approval commit counted reachable (the `let`-`else` refuses it anyway); the evidence's
  `witness_seq` taken from the expected previous sequence (a validated `NONE` witness has sequence
  0: `_validate_witness` enforces it); the witness's `requested_at` taken from `now`
  (`request_plan_amendment` writes `now` there); and a trailing space in the adoption subject
  (`git commit -m` strips trailing whitespace). Dropping the journal's directory `fsync` is not
  equivalent: with the parent at `0o300` the temp file and the link succeed and
  `os.open(parent, O_RDONLY)` refuses (`git5g2-y-journal-parent-no-read`).
- **Unit tests.** `git_transitions_5g2.rs` pins the base64 encoder, `len()` and the `setdefault` /
  item-assignment helpers (their key order against Python's `json.dumps(indent=2)` text and their
  refusal texts); `git_transitions.rs` the pinned-sha256 predicate; `tests/git_transitions_5g2_calls.rs`
  the two failures above.
- **DIV sites.** No new site: no set of `str` is iterated in hash order (the journal's sets are
  membership only, `sorted()` everywhere else); floats and lone surrogates stay outside the domain
  (`DIV-FLOAT`, `DIV-LONE-SURROGATE`).

## Step 5h: the plan-approval guard helpers, the takeover evidence and the takeover

Decision D-023 gives step 5h three functions that reach git or the file system and seven pure guard helpers of `workflow_state.py` (Workflow 2.29.22; each doc comment names its Python line). Two modules hold the new code: `src/git_transitions_5h.rs` and `src/git_transitions_5h_ops.rs` (the shim ops `git.<function>`, reached through the end of the 5g-2 dispatch). The Python wrappers are `g5h_*`, in an append-only section at the end of `parity_wrappers.py` that keeps every constant inside its functions. The cases are `rust/parity/cases/git5h-*`.

- **Already ported, extended here.** Slice 3d had ported `_acquire_plan_approval_guard_locked` (as the private `acquire_locked`) and `_release_plan_approval_guard_locked` (`plan_guard::release_locked`), and `plan_approval_guard_release_authorization_literal` (`plan_guard::release_authorization_literal`). They are extended, not ported again:
  - `acquire_locked` is now the public `plan_guard::acquire_plan_approval_guard_locked`. It takes `AcquireValues`, with the holder's owner token and the authorized lease as decoded values. A takeover passes the token and the lease it read from the evidence, and Python carries them into the guard body and compares them with `==` whatever their type. `acquire_plan_approval_guard(AcquireArgs)` converts its `&str` fields and calls `acquire_plan_approval_guard_values`, so its callers did not change.
  - The release literal is `plan_guard::plan_approval_guard_release_authorization_literal` and is fallible: a guard that is not a dict raises the `AttributeError` of `.get`.
  - `read_plan_approval_owner_progress_value` reads the progress record for a decoded token: the path embeds `str(token)`, and the record's own token is compared with Python's `!=`. The `&str` reader calls it.
- **Ported:** `plan_approval_guard_path` (`plan_guard`; the three guard functions now call it); `_forget_inherited_guard_locks` (`state_io::forget_inherited_guard_locks`, beside the table it clears; see `STATE_IO.md`); and, in `git_transitions_5h.rs`, `plan_approval_takeover_evidence`, `take_over_plan_approval_transaction`, `plan_approval_takeover_authorization_literal`, `classify_plan_approval_materialize_target`, `plan_approval_state_matches_pre_transaction` and `classify_post_commit_verification_failure` (`isinstance` over the exception table, so a subclass counts).
- **Shared-code edits.** `git_transitions_5g2::get_by` became `pub(crate)`, and the 5g-2 dispatch falls through to the 5h ops. `state_io::guard_lock_ids` (sorted `_guard_holder_locks`) serves the frames.
- **A NUL in a path (review B1).** `Path.read_bytes()`, `read_text()` and `os.link` refuse a NUL with `ValueError` before any system call, so the readers' `except OSError` never wraps it. Three shared helpers now do the same, for every caller: the guard, journal and owner-progress readers (`plan_guard`'s `read_file_json`, `ValueError: embedded null byte`), `state_reader::load_json` (the same text) and `state_io::link` (`link: embedded null character in src` or `dst`, the source checked first; it replaces 5h's own `link_checked`). `_release_plan_approval_guard_locked` catches only `PlanApprovalGuardUnavailableError`, so the `ValueError` reaches its caller. Cases `git5h-*-nul*`: a journal owner token with a NUL (the evidence, and the takeover that gathers it; since Workflow 2.29.20 the token's shape check refuses it first), a NUL in `guard_path`, `journal_path` (the evidence, the takeover, the acquisition with a guard held), in the guard's file name or its directory (the acquisition), in the released path and in `state_path` (`classify_plan_approval_materialize_target`).
- **Review note N4 (`git.rs`).** `SpawnError` now takes its class from `pyfmt::os::oserror_class` and its text from `os.strerror` for every errno, as `subprocess` raises `child_exception_type(errno, os.strerror(errno), filename)` for an error the child reports (a failing `chdir` or `exec`). Before, it mapped only 2, 13 and 20 and printed `Unknown error` for the rest. Unit tests pin 17 errnos against CPython 3.14's texts (`ENAMETOOLONG` and `ELOOP` are plain `OSError`, `EAGAIN` is `BlockingIOError`, `EPERM` is `PermissionError`, `EISDIR` is `IsADirectoryError`). They also pin a 300-byte working directory (`[Errno 36] File name too long: '<cwd>'`) and a symlink loop (`[Errno 40]`). An error CPython raises in the parent (`os.pipe`'s `EMFILE` or `ENFILE`, the fork's `EAGAIN` or `ENOMEM`) carries no filename (`[Errno 24] Too many open files`), while Rust always appends `: 'git'`: `Command::spawn` does not say which side failed, and `execve` can fail with each of these errnos too. That difference is outside the parity domain and registered as `DIV-SPAWN-PARENT-FILENAME` (D-007, no case).
- **Git calls.** None of their own: `plan_approval_takeover_evidence` runs `classify_plan_approval_outcome` (5d), with its `git log` and `rev-parse` calls.
- **Seams.** Id: `acquire_plan_approval_guard`'s lease id and the rotated owner token (`secrets.token_hex(16)`, in that order) come from an `IdSource`. The cases use a `SequenceIds`, and the wrappers swap `workflow_state.secrets` for a counter with the same answers. Temp: the guard and the journal stage through the `TempRoot`. No function reads the clock.
- **Typed parameters and D-011.** Every value read from an evidence dict, a guard, a journal, a progress record or a state is a decoded `Value`, converted at the Python's point:
  - `evidence.get(...)` of a non-dict is the `AttributeError`, and `evidence["journal"]["work_item_id"]`, `progress["step_seq"]` and `evidence["owner_token"]` are subscripts (`KeyError`, or the list, str or `NoneType` `TypeError`).
  - `progress` and `guard` are tested for truthiness (`{}`, `0` and `""` are `none` and `None`).
  - `==` and `!=` are Python's (`1 == True`, so an observed `step_seq` of `true` matches a record's `1`).
  - `dict.get(work_item_id)` hashes the id first (`cannot use 'list' as a dict key`).
  - f-strings show `str()` and `!r` shows `repr()`.
  - The observed owner token `T` names the claim's file and the progress record only after the shape check of Workflow 2.29.20 (`plan_guard::require_plan_approval_owner_token`, Python's `_require_plan_approval_owner_token`): a token that is not a `str` of 32 lowercase hexadecimal characters is `PlanApprovalJournalUnavailableError` (the token shown with `repr()`) before any path is built. The journal reader checks the journal's token after its field checks; the takeover checks the evidence's token after the no-transaction check and before the work-item check; the progress path checks its token before it is built. A token that passes holds no `/`, `.` segment or NUL, so the `ValueError`s of a NUL in these file names are no longer reachable through the token.
  - Since Workflow 2.29.21 the takeover requires the presented evidence to match the live journal, including its work item (`_refuse_unless_takeover_evidence_is_live`, line 4337, ported as `refuse_unless_takeover_evidence_is_live`): the live journal's `work_item_id` must equal the invoking one (`PlanApprovalTakeoverWorkItemMismatchError`, both shown with `repr()`), and its canonical serialization (`_canonical_json_bytes`, `json::compact_sorted_bytes`) must equal that of `evidence["journal"]`, so key order is ignored and types count (`false` is not `0`, a missing key differs; a value with no serialization refuses), else `PlanApprovalTakeoverRefusedError`. Floats are outside the parity domain (D-007), so the `0`/`0.0` difference is pinned by the Python tests only. Cases `git5h-tk-live-*`.
  - Since Workflow 2.29.22 the presented evidence is checked against a fresh read of the live state before anything is touched, whatever owner token it carries (`_refuse_unless_takeover_evidence_is_current`, line 4286, ported as `refuse_unless_takeover_evidence_is_current`, without the leading underscore). It runs after the authorization checks (the takeover literal, then an observed guard's destructive class and its release literal) and before the claim. In order: no live journal, or one whose `owner_token` is not the presented one, is `PlanApprovalTakeoverRefusedError` ("the transaction changed ... having mutated nothing"), except that a live journal with the claim `PLAN_APPROVAL_JOURNAL.claim.<T>` already on disk (`os.path.lexists`, so a dangling symlink counts) is `PlanApprovalTakeoverInProgressError`; then the two binding checks above; then the progress record's `step_seq` and `updated_at` must be the observed ones (`_plan_approval_takeover_progress_unchanged`, line 4279); then a guard on disk whose `holder_owner_token` is the presented token must be one the authorization may break. That last rule is shared with the guard acquisition's takeover role (`_refuse_unless_takeover_may_break_plan_approval_guard`, line 3891, `plan_guard::refuse_unless_takeover_may_break_plan_approval_guard`): a `"destructive"` guard is never broken, and an ordinary one only with the quoted `lease_id`. A guard of another owner token is left to the acquisition, which reclaims it as superseded. Every refusal here writes nothing: no claim is made, an observed guard stays held, and a dead claim of the epoch is not cleared. A torn progress record or guard raises its reader's error here, before the claim. Cases `git5h-tk-pre-*`, `git5h-tk-order-*`, `git5h-tk-foreign-token-*`, `git5h-tk-no-live-journal*`, `git5h-tk-stale-*`.
  - Under the guard the same checks run again as the authoritative ones (the owner token, then the progress record, read only for a journal of the observed epoch, then the binding pair). They refuse only when the journal or the progress record changed after the first check, and every refusal there ends with what it leaves (`_TAKEOVER_REFUSED_UNDER_GUARD`, line 4273): the journal unchanged, this attempt's claim kept until the next takeover of the epoch, and an observed guard whose release was authorized released. No case reaches them, so the unit test `the_checks_under_the_guard_refuse_a_change_made_after_the_first_check` changes the journal (another work item, another field, another owner token, the last with and without a torn progress record of the presented token) or the progress record when the lease id is minted.
  - `takeover_count + 1` follows Python for every integer (`2**70 + 1`, `-1 + 1`).
  - `work_item_id` and `now` of the takeover are the invoking command's values (`&str`); the two authorizations are values.
- **Key order.** The evidence keeps `journal`, `owner_token`, `progress`, `guard`, `outcome`. The guard body keeps `lease_id`, `holder_owner_token`, `stage`, `step`, `step_class`, `acquired_at`. The rotated journal keeps the journal's own order and changes three values in place (`dict(journal)` and item assignment). The journal file is written sorted. `-key-order` twins of the evidence, the guard body and the takeover answer as `json.dumps(indent=2)` text.
- **The frames.** The guard and takeover ops answer the 5f frame plus `held` (`held_primitives()`) and `ours` (`sorted(_guard_holder_locks)`), so a lock this process keeps or drops is compared. `publish` lists guard bodies this process publishes and holds before the call, and the `hold_flock` setup step holds a guard from another process. The files snapshot compares the rotated journal, the claim link and the guard's removal byte for byte.
- **Statements no public input reaches (4 of 126 measured at Workflow 2.29.20, and a fifth added by Workflow 2.29.22).**
  - `_forget_inherited_guard_locks`'s `except OSError: pass` (line 1845) needs a descriptor in the table that is already closed.
  - `_acquire_plan_approval_guard_locked`'s `return body` after the second publication (3816) needs the guard to vanish between a failed link and the read that follows. The read before it is reached (`git5h-acq-guard-dangling-symlink`: `os.link` refuses an existing dangling symlink, the read follows it to nothing, and the second publication raises the same `FileExistsError`).
  - The re-acquisition refusal during reclamation (3884) needs another session to publish between the compare-and-delete and the link. No case reaches it, but a unit test does, Rust arm included: its `TempRoot` publishes a guard when the second staging file is made (below).
  - The takeover's second `os.link` failing with `FileExistsError` (4231) needs another session to link between the dead claim's removal and the retry.
  - The takeover's "transaction changed" raise under the guard (4253) needs the journal or the progress record to change between the check before the claim and the check under the guard. No case reaches it, but the unit test `the_checks_under_the_guard_refuse_a_change_made_after_the_first_check` does, Rust arm included.
  All five are races or need state that no input can create.
- **Cases.** 375 `git5h-*` cases in the full set (362, then 13 more that kill mutants the first set missed), committed first so the dropped ones stay in the history; 332 after the trim of 43, 344 with the 12 NUL cases of review B1, 357 with the cases of Workflow 2.29.20 and 2.29.21, and 396 with the 36 of Workflow 2.29.22 (`git5h-tk-order-*`, `-foreign-token*`, `-no-live-journal*`, `-stale-*`, `-pre-guard-torn`, `-pre-order-*`) and the three added by the review of the Rust half (`git5h-tk-guard-path-lease-differs`, `git5h-tk-guard-path-disk-destructive`, `git5h-acq-takeover-guard-path-destructive`: the check before the claim and the shared guard rule with a custom `guard_path`), recorded against its Python; ten older `git5h-tk-*` cases were re-recorded then, as their refusal now comes before the claim. A case is dropped when another case has the same set of Python arcs and the same output (run paths and ids masked), unless its name marks a boundary value or a byte shape (the 5f list), it is the base of a `-key-order` twin, or it is the only case that kills a mutant. The set holds 5 `-key-order` twins. Python coverage of the eleven functions (line and arc trace of the Python side of every case): 122 of 126 statements and 278 arcs with the full set, and the same after the trim (the four are listed above); not measured again since Workflow 2.29.20.
- **Mutants.** There are 138 hand-written Rust mutants (operators, type checks, evaluation order, refusal classes and texts, key order, paths, seams). Three did not compile and were replaced by compiling variants. The full set kills 120, and the kept set kills the same 120. Unit tests kill five more: the two N4 spawn-error mutants, and three that the seams the takeover calls while it holds its guard can observe (review S1, the tests in `git_transitions_5h.rs`):
  - `tk-step`: an `IdSource` reads the guard when the new owner token is minted, and finds `step` `"takeover"` and the observed token `T` as the holder.
  - `acq-reacquired-class`: a `TempRoot` creates the guard at its destination when the acquisition stages its second publication, so `os.link` meets `FileExistsError` and the takeover refuses with `PlanApprovalGuardHeldError` (line 3884).
  - `tk-release-errors-ignored`: with `guard_path` `g/g.lease`, an `IdSource` makes `g` read-only (`0555`) when the new token is minted, and the release's `PermissionError` replaces the takeover's answer.

  Workflow 2.29.22 adds 22 mutants on the check before the claim, the shared guard rule and the checks under the guard: the call dropped, moved before the takeover literal, before the guard checks, before the evidence's work-item check or after the claim, or limited to a journal of the presented token; each of its four checks dropped, two of them swapped; the in-progress branch dropped, widened to a missing journal or narrowed to `Path.exists`; the guard check for any holder or with no authorized lease; the acquisition's rule dropped; under the guard, the binding check or the progress check dropped and either refusal text replaced by the one before the claim. The `git5h-tk-*` and `git5h-acq-*` cases kill 18. The other four, all under the guard, are killed by the unit test `the_checks_under_the_guard_refuse_a_change_made_after_the_first_check` (review S1 of Workflow 2.29.21): a `HookedIds` rewrites the journal (another work item, another field) or the progress record when the lease id is minted, and the takeover refuses with the text that says what it leaves. The review of the Rust half found six more survivors, now killed: the unit test's two added rows (the journal rewritten with another owner token, alone and with a torn progress record of the presented token) kill the owner-token test removed under the guard and the progress record read before the journal test; the three `guard_path` cases kill the default guard path swapped in for `a.guard_path` when step 2a reads the guard, when it passes the path to the shared rule, when the rule names the path in its destructive refusal, and when the acquisition's takeover role passes it to the rule.

  Each test was checked against Python 3.14 with the same hook (`secrets.token_hex`, `tempfile.mkstemp`). The other 13 of the first set are equivalent over the whole domain:
  - **The takeover's guard holder** (`acq-holder-str`, `tk-holder-str`). In the takeover role the holder token reaches only the guard body, and `str(T)` is `T` for a `str`. A `T` that is not a `str` fails the re-check under the guard (the journal's token is a validated `str`) before the takeover calls a seam that could read the body, and the takeover's own release removes that body before the call returns: the release compares the lease it has just published.
  - **The owner-role holder comparison** (`acq-holder-strict-eq`). It is reached only when the held holder equals the journal's token, a validated `str`, or both are `None`. For a `str` or `None`, Python's `==` and JSON equality agree.
  - **The authorized lease** (`acq-auth-null-kept`, `acq-auth-str-compare`). The held lease is a validated `str`. A null or non-`str` authorized lease equals it under neither comparison, and both forms print `None` in the message.
  - **The literal's evaluation order** (`lit-order`). Once `evidence.get("progress")` has passed, the evidence is a dict, and `.get("owner_token")` on a dict cannot raise.
  - **`isinstance` against an exact class match** (`pc-exact-class`). No class in the exception table derives from the five tree-content classes.
  - **Comparing the work item as a `str`** (`tk-wid-str-compare`). The resolved id is a `str`, and only an equal `str` matches it under either comparison.
  - **A lenient `guard.get`** (`tk-guard-lenient-get`). A guard that is not a dict reaches the release literal next, which raises the same `AttributeError`.
  - **The lease of an empty guard** (`tk-authorized-empty-guard`). A falsy guard that is not `None` is `{}`, whose lease is `None`, and the acquisition reads a null lease as `None`.
  - **A missing journal at the re-check** (`tk-no-journal-unchanged`). The `match` that follows (`git_transitions_5h.rs`, under the guard) refuses a missing journal too.
  - **A lenient observed progress** (`tk-observed-lenient`). A truthy progress that is not a dict has already failed the takeover literal's `progress["step_seq"]` before the re-check.
  - **Appending `str(T)`** (`tk-previous-str`). The rotation needs the journal's owner token, a validated `str`, to equal `T`, so `T` is a `str` there.
- **Unit tests.** `git.rs` covers the spawn errors (N4). `git_transitions_5h.rs` covers the post-commit classification of a git-seam error, the `link` NUL texts, the three takeover seams above (S1) and the checks under the takeover's guard (Workflow 2.29.22). `tests/git_transitions_5h_calls.rs` checks, in its own process, that forgetting the holder locks releases them and leaves the noted primitives alone.
- **DIV sites.** No set is iterated, and floats and lone surrogates stay outside the domain (`DIV-FLOAT`, `DIV-LONE-SURROGATE`). `defects.toml` gains `DIV-SPAWN-PARENT-FILENAME` (N4, above), with no case.

## Step 5g, part 3: the acceptance gate report and act, the manual verdict ingest and the command line

Slice 5g-3b (decision D-023 (a)) ports six functions of `workflow_state.py`, its two acceptance commands and the module's `__main__` (Workflow 2.29.19; each doc comment names its Python line). `src/git_transitions_5g3.rs` holds the code and `src/git_transitions_5g3_ops.rs` the shim ops `git.<function>`, reached through the end of the 5h dispatch (5f → 5g → 5g-2 → 5h → 5g-3 → `state_io`). The Python wrappers are `g5g3_*`, an append-only section at the end of `parity_wrappers.py` with every constant inside its functions. The cases are `rust/parity/cases/git5g3-*`. The command line is the binary `workflow-core-state-cli`.

- **Found already ported:** none of the nine. Every callee was ported before (3c-2 to 3c-4b, 5c to 5g-2, GP-3, the forge slice): `evaluate_gate`, `assert_acceptance_evidence_current`, `_acceptance_reachability_blocker`, `_absent_stored_pr_head`, the dispositions report, skeleton and label, `_acceptance_cli_context`, `complete_work_item`, `query_forge_pr_facts`, `store_workflow_pr_fact`, `reopen_for_stored_fact`, the manual-verdict row, fields, guards and baseline, the two manual writers, `_store_manual_verdict`, `_ingest_feedback_only_verdict` and the three sibling commands (`_finding_dispositions_cli`, `_write_findings_record_cli`, `_commit_gate_policy_floor_cli`).
- **Ported:** `acceptance_gate_report`, `apply_acceptance_satisfaction`, `satisfy_acceptance_gate`, `ingest_manual_review_verdict`, `_ingest_two_stage_manual_verdict`, `_acceptance_gate_cli`, `_satisfy_acceptance_cli`, `_plan_review_publication_status_cli` and the `if __name__ == "__main__":` block.
- **The Protocol state seam.** Decision D-021 names a `ProtocolStateSeam` that keeps `ingest_manual_review_verdict` behind a trait until 5g lands. No trait of that name exists yet (not on `main`, not on the open step-6 branch), so the ingest is a plain function with the Python's signature: `ingest_manual_review_verdict(IngestSeams, stderr, repo_root, IngestRequest)`. `IngestRequest` holds `work_item_id`, `stage`, `verdict_text`, `now`, `two_stage_only` and `run_ref`; `IngestSeams` holds git, the temp root, the id source of the baseline's staging names, the bundle readers (`ReviewIo`, whose `WorktreeContent` computes the content ids) and the gate policy of the reviewer-model check (`GatePolicy`). The result is the Python's dict, `{stage, verdict, review_content_id, round, bundle_id, advisory, feedback_written}` in that order, so the protocol's `record-external-result` can pick its six keys from it.
- **Shared-code edits.** `git_transitions_5g2::setdefault`, `set_item` and `subscript_mut` became `pub(crate)`; `git_transitions_5f_ops::Canned` (the canned `gh` run) and `pure_state_ops4::CannedContent` (the canned content ids) became `pub(crate)` for the new ops; the 5h dispatch falls through to the 5g-3 ops.
- **Git calls.** None of their own besides `rev-parse --show-toplevel` of the publication status and the dispositions command (`_run`, its `CalledProcessError` escaping as the Python's does): the callees run theirs. The acceptance act queries `gh` only through `query_forge_pr_facts` with the caller's `run` and `resolve`.
- **Seams.** `AcceptanceSeams { cx, temp, pr, obligations }` (the gate-policy context, the temp root of the state transaction, the forge and `complete_work_item`'s obligation seams), `IngestSeams` (above), and `CliSeams` (the acceptance seams, the clock of the commands that stamp, the bundle readers). The two acceptance commands read the clock through `Clock` when no `now` is given; the cases fix it (`G5G3_CLOCK`, and the wrappers replace `_utc_now_stamp`). The ingest's baseline names come from an `IdSource`; the cases use a `SequenceIds` and the wrappers swap `fingerprint.uuid` for the same counter.
- **Typed parameters and D-011.** `work_item_id` and `now` of the acceptance functions are `&str`: the command line's values (`complete_work_item` takes them as `&str` too). The ingest's `work_item_id`, `stage`, `verdict_text` and `now` are `&str` (the protocol and the record-manual commands pass `str`), and so is `run_ref` (`str` or `None`). Every value read from a state, a gate evaluation, a dispositions report, a verdict's fields or a reopen outcome is a decoded `Value`, converted where the Python converts it: `state["work_items"][work_item_id]` is a subscript (`KeyError`, the list's `TypeError`, `'NoneType' object is not subscriptable`), `work_item.get(...)` of a non-dict is the `AttributeError`, `r["id"] in (...)` compares with `==` (only an equal `str` is in the tuple), `not r["met"]` and `bool(...)` are Python's truthiness, f-strings show `str()` and `!r` and `{unmet}` show `repr()`, the hidden copy's `setdefault("gate_evidence", {})["pr"] = None` follows the type of the stored evidence, and a re-acceptance overwrites `acceptance_satisfaction` in place. `(_load_json(...) or {})` of the ingest's peek is Python's `or`.
- **`getattr(exc, "code", None)`.** `_satisfy_acceptance_cli` reports an exception's `code` when it is a `str`. Besides the codes set by the constructors (`AcceptancePreflightError`, `EvidenceRefusedError`, ...), `workflow_forge`'s `ForgeError` family declares `code` as a class attribute (`forge_unavailable`, `forge_undecidable`, ...), and so does `BacklogScriptUnavailableError`; the port finds it through the class's ancestry (`class_code`), so a forge refusal prints `"code": "forge_unavailable"` as the Python does.
- **The command line.** `_plan_review_publication_status_cli` builds its parser with `crate::pyargparse` (the docstring as the description, which the compiler stores without its indentation), coloured when `_colorize.can_colorize()` would answer true for the process (`can_colorize_stdout`: `PYTHON_COLORS`, `NO_COLOR`, `FORCE_COLOR`, `TERM=dumb`, then whether stdout is a terminal; the formatter asks it for stdout also when it prints an error's usage on stderr). Parse errors print the usage and `workflow_state.py: error: ...` with exit status 2; `-h` prints the help with exit status 0. The options are tested in the Python's order (`--commit-gate-policy-floor`, `--write-findings-record`, `--satisfy-acceptance`, `--acceptance-gate`, `--finding-dispositions`, then the publication status), and an empty id is not absent. The publication status prints its row as `json.dumps(sort_keys=True)` without the private `_` keys, `PlanReviewBindingInconsistentError` (rows 4d and 6) as one `{"error", "message"}` line with exit status 1, and lets every other exception escape: the binary then prints a traceback whose last line is the exception's (bare for a class of `workflow_state.py` and for a builtin, because `traceback` omits the module for `__main__` and `builtins`) and exits 1. The frames are not reproduced, so those cases compare by exception class (`py-runtime-exception`, with a note). Their Python side runs the script through a short `-c` runner (`runpy.run_path` with the script's directory first on `sys.path`, as `python3 <script>` runs it) that prints the header and the exception's last line and exits 1, because the real frames name machine paths, which no committed recording may hold (`test_meta.py`).
- **Out of the domain.** An argument that is not UTF-8 is refused before the parse (`DIV-NONUTF8-ARGV`, one pinning case): Python holds it surrogate-escaped. A working directory that no longer exists is reproduced command by command (each fails where its `Path.cwd()` raises; five cases). On a terminal with `COLUMNS` unset CPython wraps the help at the terminal's width, which needs `ioctl(TIOCGWINSZ)`; the port keeps 80 columns (no `unsafe`, D-020; no case runs on a terminal; issue #346 tracks it). The CLI has no option with `type=int`, so no bad-int case applies to it (the `pyargparse` probes cover `int` on the synthetic parsers).
- **Key order.** The report keeps `work_item_id`, `phase`, `gate`, `stored_pr_fact`, `dispositions`, `blockers`, `query_pending`, `ready`, `not_checked`; a replaced requirement keeps its keys' places (`dict(r, detail=...)`) and the gate its `requirements` place (`dict(gate, requirements=...)`). The act answers `{record, trailer}`; the ingest's outcome keeps its build order with `feedback_written` last. The commands sort their JSON (`sort_keys=True`, default separators for the one-line errors, `indent=2` for the documents). `-key-order` twins answer the result as its `json.dumps(indent=2)` text; the files snapshot compares the written state, feedback, baselines and records byte for byte.
- **Cases.** 1,081 `git5g3-*` cases in the full set, committed first so the dropped ones stay in the history, then 16 more that kill mutants the first set missed (1,097); 571 after the trim of 526. A case is dropped when another case has the same set of Python arcs and the same output (ids and run paths masked, the files snapshot included), unless its name marks a boundary value or a byte shape (the 5f list), it is the base of a `-key-order` twin, it is the divergence case, or it alone kills a mutant (3 cases). The set holds 13 `-key-order` twins and 1 divergence case. The fixtures are slice GP-3's acceptance repository (`gp3-aaec-ok`, with every GP-3 acceptance evaluation reused as a report, an act and a satisfaction case), slice 3c-3's two-stage guard and baseline fixtures (joined and renamed so a baseline is recorded), slice 5f's feedback-only ingest fixtures and canned `gh` answers, and command-line cases of `python3 scripts/workflow_state.py` against `workflow-core-state-cli` (the parse: help, unknown options, a missing value, prefixes, `--opt=value`, `--`, mutual exclusion; every command; a deleted working directory; the publication-status rows harvested from slice 3c-3's fixtures with native content ids). Python coverage of the nine (line and arc trace of the Python side of every case, nested functions included): 179 of 179 statements and 342 arcs with the full set, and the same after the trim.
- **Mutants.** 134 hand-written Rust mutants (operators, type checks, evaluation order, refusal classes and texts, key order, the hidden copy, the class codes, the dispatch order, the traceback, the colour theme and widths), all compiling. The cases kill 95, the kept set the same 95 (the trim keeps a killing case for each). The unit tests kill 15 more: the traceback's module and message (the cases compare a traceback by its class), and 13 colour mutants of `pyargparse` (the codes, `_is_long_option`, `_decolor` and its gating, the reset placement, the widths measured without codes, `NO_COLOR` set but empty), which the probe set's colour probes catch: a case cannot set the colour variables (a case `env` takes only `WF_`, `WORKFLOW_` and `PARITY_` names). The other 24 are equivalent over the whole domain:
  - **The requirements `evaluate_gate` builds** (`agr-requirements-null-only`, `agr-in-tuple-str`, `agr-met-strict`, `agr-detail-moved-last`, `sag-met-false-only`). `evaluate_gate` always answers a list of `_req` dicts `{id, met, detail}`: `id` a `str`, `met` a `bool`, `detail` last, so `dict(r, detail=...)` keeps it last.
  - **The gate's mode and flags** (`agr-mode-not-automatic`, `sag-mode-ignored`, `agr-pending-ignores-satisfiable`). The mode is `human` or `automatic`; a human gate is never `satisfiable`; `pending_query` makes every pull-request requirement unmet, so `satisfiable` is false with it.
  - **The re-raise** (`agr-reraise-rebuilt`). An `AmbiguousBaseError` carries only its class and text.
  - **The dispositions report** (`agr-pending-falsy`, `agr-missing-key-str`). A row's disposition is `None` or a validated, non-empty dict, and its key a `str` (a JSON object key).
  - **The ingest's ids** (`ing-current-from-fields`, `ing-rcid-from-fields`). The manual-stage preconditions refuse a verdict whose `Reviewed review_content_id` differs from the recomputed one before the writer runs.
  - **The repeated rejection check** (`ing-no-rejected`). The guards run `assert_bundle_not_rejected` themselves; only a marker written between the two reads (a race) tells them apart.
  - **The audit of a `REVISE`** (`ing-audit-revise`). The writers put the audit only into an `APPROVE` ledger entry. For a `REVISE`, `assert_ingest_reviewer_model_admissible` returns before it reads the policy, and `effective_policy` does not raise on a corrupt or bad-schema `GATE_POLICY.json` (the governing version is fixed by the row selection), so a `REVISE` ingest over such a file succeeds on both sides (probed: a `{` and a `schema_version` 99 policy on the `git5g3-ingb-plan-revise` setup, Python and Rust answer alike).
  - **The writer by stage** (`ing-writer-stage-neq`). A stage other than `plan` and `implementation` is refused by the row selection.
  - **The ownership check's state** (`ing-owner-check-new-state`). The written state differs from the read one only in the writer's own item, whose `feedback_layout` the writers never set; the owner's entry is the same.
  - **The baseline undo** (`ing-undo-any-revision`). The role's record was written by this ingest with this `state_revision`, under the state lock.
  - **The `code` attribute** (`cli-code-nonstr`, `cli-code-no-ancestry`). Every constructor sets a `str` code, and every `ForgeError` subclass is listed by name.
  - **The publication status's private keys and refusals** (`cli-status-filter-error-only`, `cli-status-catch-wide`). `_error` is its only private key, and no `PlanReview*` class but the binding refusal escapes it (the bundle refusals are caught as rows 4a to 4c; the others belong to the bind, withdraw and publish commands).
  - **The coloured header** (`pa-header-no-replace`): padding the coloured header by the plain one's length is what the `replace` produces; **a subparser's colour** (`pa-child-colour`): a subparser never formats.
- **Unit tests.** `git_transitions_5g3.rs` pins `json.dumps(sort_keys=True)`'s separators, the traceback's last line and the forge class codes.
- **DIV sites.** No set is iterated; floats and lone surrogates stay outside the domain (`DIV-FLOAT`, `DIV-LONE-SURROGATE`). `defects.toml` gains `DIV-NONUTF8-ARGV` (above).

## Gate policy (GP-2): the history, provenance and effective-policy half of `workflow_gate_policy`

Reference: `scripts/workflow_gate_policy.py` (Workflow 2.29.18, line numbers below). Rust:
`src/gate_policy_history.rs` (the functions), `src/gate_policy_history_ops.rs` (shim ops
`gate_policy.<function>`, reached through the end of the GP-1 dispatch); Python wrappers `gp2_*`
in `rust/parity/adapters/parity_wrappers.py`; cases `rust/parity/cases/gp2-*`. Slice GP-1 (the pure
half, `docs/PURE_STATE.md`, "Gate policy (GP-1)") is reused, not copied: the record validators,
`resolve_policy`, `stricter`, `loosened_fields`, `tightened_fields`, `policy_digest`, the two byte
parsers, the resolved-form helpers and `adoption_lowering`; `_field_stricter` became `pub`.

- **Ported (30):** `clear_caches` (425), `_git` (432), `_git_text` (436), `head_commit` (440),
  `_blob_shas` (445), `_prefetch_blobs` (458), `_blob` (477), `_load_gp` (496), `_gp_fields` (508),
  `_History` (517: `__init__`, `gp`, `first_parent_gp`, `other_parents`, `policy_blob`), `_history`
  (561), `_adoption_digests_held` (571), `_introduces_adoption` (585), `_commit_trailer` (624),
  `_check_adoption_change` (634), `_merge_bases` (659), `_check_floor_change` (666),
  `_range_for_floor` (722), `adoption_merge_cause` (735), `verify_gate_policy_provenance` (769),
  `assert_gate_policy_fields_unchanged_or_tightened` (806), `gate_lowering_event` (843),
  `read_policy_file` (879), `working_file_differs_from_head` (898), `observed_file_versions` (931),
  `_committed_gp` (961), `_virtual_floor` (965), `effective_policy` (989),
  `record_gate_policy_floor` (1053), `verify_check` (1106). GP-3 (`is_ancestor`, `_require_head`,
  `evaluate_gate`) calls `git`, `head_commit` and `effective_policy` from here (below).
- **Callers.** `workflow_protocol.op_verify` calls `verify_check`. In `workflow_state`:
  `assert_gate_policy_fields_unchanged_or_tightened` (its own wrapper, reached from
  `verify_plan_approval_commit`, and the two commit validators `validate_gate_policy_adoption_commit`
  and `validate_gate_policy_floor_commit`); `commit_gate_policy_floor` (`record_gate_policy_floor`
  twice, then `clear_caches`); `commit_pending_gate_policy_floor` (`verify_gate_policy_provenance`,
  `_history`, `_committed_gp`, `_virtual_floor`, `clear_caches`); `gate_policy_adoption_preview`
  (`read_policy_file`, `working_file_differs_from_head`, `effective_policy(ignore_file=True)`,
  `head_commit`); `adopt_gate_policy` (`clear_caches`); and `effective_policy` from
  `review_stage_gate_context`, `assert_human_acceptance_pr_approved`, `reopen_work_item`,
  `reopen_for_stored_fact` and `begin_pr_review`.

### The git calls

Every call is `_git`: `subprocess.run(["git", *args], cwd=repo_root, input=input,
capture_output=True, check=check)`, which is `git::subprocess_run` with `argv = ["git", ...]`,
`cwd = (repo_root, CwdRepr::Path)`, `GitEnv::Inherit`, bytes mode, `input` passed through (none
leaves stdin inherited) and `check` as given. Nothing is hardened: no `--no-replace-objects`, no
`GIT_NO_REPLACE_OBJECTS`, no `-c` option, because the Python adds none. A failed checked call is
`CalledProcessError` with the whole argv (`git` included) and bytes output; a missing `repo_root`
is `FileNotFoundError: [Errno 2] No such file or directory: PosixPath('<repo_root>')`.

| Python | argv after `git` | stdin | check | output use |
|---|---|---|---|---|
| `head_commit` | `rev-parse --verify --quiet <str(rev)>^{commit}` | inherited | no | rc 0: strict `.decode().strip()`, else `None` |
| `_History.__init__` (`_git_text`) | `rev-list --first-parent --parents <head>` | inherited | yes | `.decode("utf-8", "replace").strip()`, `splitlines`, `split` |
| `_blob_shas` | `cat-file --batch-check` | `<commit>:<path>\n` per commit | yes | strict decode, `splitlines`, `<id> blob <size>` or `None` |
| `_prefetch_blobs` | `cat-file --batch` | `<id>\n` per sorted uncached id | yes | `<id> blob <size>\n<bytes>\n` frames; another header is `GatePolicyError` |
| `_blob` | `cat-file blob <id>` | inherited | yes | raw bytes |
| `first_parent_gp`, `_check_floor_change`, `_merge_bases` (a commit off the first-parent chain) | `rev-list --parents -n1 <commit>` | inherited | yes | `_git_text`, `split()[1:]` (or `[1]`) |
| `_commit_trailer` | `log -1 --format=%B <commit>` | inherited | yes | raw bytes |
| `_commit_trailer` | `interpret-trailers --parse` | the message bytes | yes | strict decode, `splitlines`, `partition(":")` |
| `_merge_bases` | `merge-base --all <first parent> <other>` | inherited | no | rc 0 or 1: strict decode, `split()`; else `[]` |
| `working_file_differs_from_head` | `rev-parse --verify --quiet HEAD:docs/ai-workflow/GATE_POLICY.json` | inherited | no | rc 0: the id (a tree id for a directory) |
| `working_file_differs_from_head` | `hash-object -- docs/ai-workflow/GATE_POLICY.json` | inherited | yes | strict decode, strip |

The two `--batch-check` processes of a history read `WORKFLOW_STATE.json` then `GATE_POLICY.json`;
the state blobs are then read in `cat-file --batch` processes of at most 256 sorted ids
(`_load_gp`'s `chunk`), and the policy blobs in one more. `tests/gate_policy_history_calls.rs`
builds a history (an introducing adoption, a chained adoption on a side branch with its trailer, a
merge, several committed policy files, a working-tree file) and runs the same sequence against the
live Python with `subprocess.run` recorded and against a recording `GitRunner`: two
`effective_policy` calls (the second one, `ignore_file=True`, hits every cache), `verify_check`,
`assert_gate_policy_fields_unchanged_or_tightened` on `HEAD` and on the side branch,
`record_gate_policy_floor`, `working_file_differs_from_head`, `gate_lowering_event` at another head,
`clear_caches()`, and all of it again. The argv, the stdin and the order of every git call are equal,
so every cache hit and miss is the Python's.

### The caches

Python keeps three module dicts until `clear_caches()`: `_BLOB_CACHE[(str(repo_root), id)]` (raw
blobs), `_GP_CACHE[(str(repo_root), id)]` (the parsed `(adoption, floor)` of a state blob) and
`_HISTORY_CACHE[(str(repo_root), head)]` (`{"history": _History, "provenance": ...}`). The port has
one `GpCache` holding the same three maps, owned by the caller and passed in a `Gp { git, cache }`
context; its lifetime is the owner's, and `GpCache::clear` is `clear_caches` (it empties all
three; `gp2-clear-caches-*` compare the sizes after a call, after the clear and after a second call
with the Python's). Each `_History` (`Rc<History>`) keeps its own `extra` map of commits read off the
first-parent chain. `_load_gp` pops each raw state blob once parsed, before the parse, so a parse
failure leaves neither entry; a policy blob that is also a state blob is fetched again later, as in
the Python. `read_policy_file` and `working_file_differs_from_head` read the working tree every time,
in the Python and here: no working-tree read is cached.

The entries are content-addressed: a blob id, and the history of one commit id. A cache hit
therefore answers what a miss answers, errors included, because the one call that is never cached
(`head_commit`, at the start of every `_history`) is also the first that can fail.
`tests/gate_policy_history_calls.rs` checks a cold, a warm (by every other public function), and a
cleared cache against each other, and the `*-twice` cases run a call twice in one process on both
sides. `GatePolicy` (the `ReviewGatePolicy` and `GatePolicyChecks` implementation) holds the
caller's `&dyn GitRunner` and makes a fresh `GpCache` for each `effective_policy` call: by content
addressing that answers what the Python's process-wide cache answers.

### Typed parameters and the D-011 domain

- `state` (every function that takes it) and `now` are `&Value`: `(state or {}).get(...)` by
  truthiness, then `AttributeError: '<type>' object has no attribute 'get'` for a truthy non-dict;
  `record_gate_policy_floor`'s own `state.get` raises for any non-dict once a floor is computed
  (`None`, `[]`, `0`, `""`, `False` included). `record_gate_policy_floor` answers `Option<Value>`:
  `None` is Python's "the same object" (`commit_gate_policy_floor` tests it with `is`).
- `head` and `commit` are `&Value`. Every producer in the Workflow passes a `str` (a commit id from
  `_head_sha`, from `discover_plan_approval_commit` or from a command the agent runs, such as
  `assert_gate_policy_fields_unchanged_or_tightened(repo_root, <commit>)` in
  `milestone-implement.md`, `resume-implementation.md`, `request-plan-amendment.md` and
  `retire-legacy-work-item.md`), but the agent writes that call, so the value is formatted at the
  Python's point with Python's `str()` (`f"{rev}^{{commit}}"`: `5` becomes `5^{commit}` and git
  answers) and quoted with `repr()` in `GatePolicyError: <repr> names no commit`; `head or "HEAD"`
  is a truthiness test (`""`, `0`, `False`, `[]` mean `HEAD`). A NUL in the text is subprocess's
  `ValueError: embedded null byte` (cases `gp2-assert-fields-chained-commit-*`,
  `gp2-head-commit-*`, `gp2-*-head-*`). No value read from a state file or a trailer reaches an argv:
  the history's commit ids come from `rev-list` and `merge-base`.
- Every record read from a state blob is a decoded `Value` read through the `py_*` accessors, so a
  wrong type fails where the Python fails: `list(parent_adoption.get("history", []))` of an `int`,
  `bool` or `None` (`TypeError: '<type>' object is not iterable`; a `str` or `dict` is iterated),
  `adoption.get("sha256") in <other parent's history>` (`py_in`: the `str`, dict-key and
  not-a-container `TypeError`s of CPython 3.14), `!=` between records with Python's `==` (`True ==
  1`, so `gp2-*-true-equals-one` see no change), the label of `gate_lowering_event` (`list` only),
  and the `KeyError: 'sha256'` of a lowering event read without the provenance.
- `repo_root` is a `&Path` (`Path(repo_root)`, normalised as pathlib spells it); the private
  functions take the git output they get from the history as `&str`.

### Out of the domain

- **Mutable history under one cache.** A replace ref (`refs/replace/*`), a graft or a change of a
  shallow boundary made inside one process after a history is cached changes what `rev-list` and
  `merge-base` answer for the same commit id; the Python's cache (and this one) keeps the old answer
  until `clear_caches()`. Neither side runs `git` with `--no-replace-objects` here.
- **Commit messages that are not UTF-8.** `git commit` and `commit-tree` rewrite such a message, so
  `_commit_trailer`'s `UnicodeDecodeError` needs a commit written with `hash-object --literally`;
  the cases `gp2-commit-trailer-not-utf8`, `gp2-*-trailer-not-utf8` do that and both sides raise it.
  Every other decoded git output (`rev-parse`, `rev-list`, `--batch-check`, `merge-base`,
  `hash-object`) is hexadecimal ids or an echo of them.
- **Floats and lone surrogates** in a state blob or a policy file are read by Python and refused by
  the Rust reader (`DIV-FLOAT`, `DIV-LONE-SURROGATE`, cases `gp2-*-pinned-divergence`).

### Visibility

The functions whose arguments go into the git argv as revisions (`git`, `git_text`, `blob_shas`,
`prefetch_blobs`, `blob`, `load_gp`, `gp_fields`, `History::{build, gp, first_parent_gp,
other_parents}`, `adoption_digests_held`, `introduces_adoption`, `commit_trailer`,
`check_adoption_change`, `merge_bases`, `check_floor_change`, `range_for_floor`) are `pub(crate)`.
Their callers pass full hexadecimal object ids that come only from `head_commit` or `rev-list`; the
parity shim, which is in this crate (`gate_policy_history_ops.rs`), passes a case's own values. As
in the Python, they pass the value as it is, with no `--` and no validation. The public entry points
are the functions the Workflow modules call (`head_commit`, `history`, `committed_gp`,
`virtual_floor`, `observed_file_versions` and the public functions of the module).

### Key order

`serde_json` keeps insertion order here (`preserve_order`). Every dict the slice builds is built in
the Python's order: the floor record `{policy, digest, recorded_at, observed}`, which
`_serialize_state` writes into `WORKFLOW_STATE.json` without sorting; `effective_policy`'s report
(`file, provenance, gate_lowering, ignored_fields, adoption_merge`, then `policy, source, digest,
base, floor`, with `ignored_fields` keeping its place); the provenance, the lowering event, the merge
cause and the file report. `tests/gate_policy_history_calls.rs` compares them byte for byte with
the live Python's `json.dumps(indent=2)`, on a passing and on a failing provenance. The parity frames
sort keys, so the cases cannot show it.

### Statements no public entry point reaches

Every one of the 421 statement lines of the 30 functions (as `co_lines()` lists them, header lines of
compound statements included) runs in the case set. Some of them only run because the private
functions are called directly (`gp2_history_call`, `gp2_prefetch_blobs`, ...):
- the `rev-list --parents -n1` fallbacks of `first_parent_gp`, `_check_floor_change` and
  `_merge_bases`: every public caller passes a commit of the first-parent chain;
- `_prefetch_blobs`' `GatePolicyError`: the public callers prefetch only ids `--batch-check` just
  reported as blobs, so a header that is not `blob` needs the object to vanish between the two
  processes (a race; the direct cases remove the loose object or pass a tree or commit id);
- `_merge_bases`' `IndexError` on a root commit (a merge always has a first parent).
`assert_gate_policy_fields_unchanged_or_tightened`'s `_history(repo_root, sha)` answering `None`
right after `head_commit` resolved `sha` (Rust: `AttributeError: 'NoneType' object has no attribute
'gp'`) needs the commit to vanish in between: race-only, no case.

### Cases, coverage and mutants

- **Cases.** 1147 `gp2-*` cases in the full set (committed first, in two commits of this branch, so
  the dropped ones stay recoverable), 859 after the trim of 288, 858 since one case whose output was
  git-version-dependent was dropped. A case is kept when it is the first
  (by id) of its group (rust op and `_History` call, `twice`, exact recorded stdout, set of Python
  arcs), when its name marks a boundary value (`-null`, `-empty`, `-zero`, `-false`, `-true`, `-int`,
  `-bool`, `-list-empty`, `-str-empty`, `-unicode`, `-nul`, `-not-utf8`, `-bom`, `-utf16`, `-dup`,
  `-crlf`, `-line-separator`, `-quote`, the 5/6 unreferenced runs around `[:5]`, `-true-equals-one`),
  at most three per op and output, or when it alone kills a mutant (9 such cases). Every case runs a
  real repository built by the harness (`repo`), and `setup`/`between` steps where a symlink, a
  directory, a repo-local git config, a literal commit or a removed object is needed.
- **Coverage.** A line and arc tracer (`sys.settrace`) over the Python side of every case: all 421
  statement lines of the 30 functions run, and 623 line-to-line arcs are reached, the same 421 and 623
  with the full set and with the kept set.
- **Mutants.** 158 hand-written mutants of `gate_policy_history.rs`: argv and flags, `check`, strip
  and decode, the batch parsers, the sort and the cache filters of `_prefetch_blobs` and `_load_gp`,
  the chunk size, every cache read and write, the history's fallbacks, `isinstance` and truthiness
  tests, `==` against Python's `==`, the holders' `in`, the three-way bound, the reset, the range,
  the merge cause, the provenance cache, the label, the file and working-file checks, the virtual
  floor, the effective policy's sources and `verify_check`'s texts and limits.
  - 144 are killed by the full set, and the kept set kills the same 144.
  - 4 are killed only by `tests/gate_policy_history_calls.rs`: they change the git calls and not the
    answers. `rev-parse --verify` without `--quiet` (only stderr changes), `_load_gp` with a chunk of 1
    or 2 (more `cat-file --batch` processes), and `_merge_bases` always taking the `rev-list` fallback.
  - 10 are equivalent over the whole input domain:
    - `_blob_shas` keeping a repeated commit twice in its `Vec`: every consumer (the shim's map, the
      history's `HashMap`) collects it last-wins, which is the Python dict's `result[commit] =`.
    - `_History.__init__` splitting `rev-list` output on `\n` rather than `splitlines()`: the output of
      `rev-list --parents <id>` is hexadecimal ids, spaces and `\n` only (after `strip()`), none of the
      other line boundaries `splitlines()` knows.
    - `_check_adoption_change` comparing the history prefix with `==` of `serde_json` rather than
      Python's: the adoption is validated first, so its history is a list of 64-hex `str`; for a `str`
      operand Python's `==` is true exactly for the same `str`, whatever the other side's type, and so
      is the structural one, and both compare lengths first.
    - `gate_lowering_event`'s `label_agrees` with structural `==`: `lowered` is a list of field-name
      `str`, so the same argument holds.
    - `_merge_bases` accepting only status 0, or any status, over its production domain: both
      arguments are full hexadecimal object ids (the first parent from the history, `other` from
      `rev-list --parents`). For two object ids, `git merge-base --all A B` writes ids to stdout only
      when it exits 0; it exits 1, printing nothing, when there is no merge base, and a failure
      (`die`, 128) writes to stderr. So `[]` comes back either way. Outside that domain (an argument
      git parses another way) this is not claimed.
    - `adoption_merge_cause` testing `len(parents) > 0` for `> 1`: a single-parent commit has no other
      parent, so `_adoption_digests_held` is empty and `_introduces_adoption` is true, and `None` comes
      back either way; a root commit fails both tests.
    - `working_file_differs_from_head` with `working or committed` for `working != committed`: that
      return is taken only when at most one of the two is true, where `or` and `!=` agree.
    - `effective_policy` computing `base` from the adoption also when the provenance failed: that
      branch returns before `base` is read, and `_base_resolved` raises nothing (`resolve_policy` runs
      only on a policy `policy_errors` passed).
    - `effective_policy` computing the ignored fields before `effective = stricter(effective, file)`:
      field by field, `looser(e or f, f) = e and not f = looser(e, f)` for a `bool`, and
      `set(sorted(e | f)) - f = e - f` for a set; both operands are validated resolved forms, so the
      sort cannot raise.
  - The first run had 47 survivors. They led to the 64 cases added in the second full-set commit:
    - objects removed between two calls in one process, which show every cache read and write
      (`*-twice-*-removed`);
    - an octopus merge (`_adoption_digests_held`, the first of two holders, a failing second holder);
    - a merge base with its own floor (the three-way bound);
    - records `==`-equal under Python's `1 == True`;
    - falsy adoption and floor records;
    - a floor change before the newest introducing commit;
    - a working file whose digest repeats a committed version;
    - a policy version only before the adoption;
    - a merge cause under a failed provenance;
    - `HEAD` naming a tree;
    - `cat-file` names holding ` blob ` or U+2028;
    - a repo-local `trailer.<name>.key` with trailing spaces, and `trailer.separators` set to a space.

    Two survivors first thought equivalent are not:
    - `_commit_trailer` without `name.strip()`, killed by a configured trailer key with trailing
      spaces, which `interpret-trailers --parse` prints padded;
    - `_commit_trailer` without the separator test, killed by `trailer.separators = " "` with an
      empty value, which prints the bare key.
- **Gate.** See the pull request: `cargo fmt --check`, `clippy -D warnings`, `cargo test --workspace`,
  parity `both` and `check` on `rust/parity/cases` (also with `TMPDIR` set to a long path), and the
  harness self-tests.

## Gate policy (GP-3): the evidence half of `workflow_gate_policy`

Reference: `scripts/workflow_gate_policy.py` (Workflow 2.29.18, line numbers below), the installed
copy the parity harness runs. Rust: `src/gate_policy_evidence_git.rs` (the functions),
`src/gate_policy_evidence_git_ops.rs` (shim ops `gate_policy.<function>`, reached after GP-1's and
GP-2's); Python wrappers `gp3_*` in `rust/parity/adapters/parity_wrappers.py`; cases
`rust/parity/cases/gp3-*` and `ps-*-native*`. GP-1 (`docs/PURE_STATE.md`, "Gate policy (GP-1)") and
GP-2 (above) are reused, not copied: `_work_item`, `_with_evidence`, `_next_seq`, `gate_evidence_of`,
`cause_key`, `evidential_causes`, `pr_key_actionable`, `gate_mode`, `_review_gate_requirements`,
`canonical_bytes`, the two regexes, and GP-2's `git`, `head_commit` and `effective_policy`.

- **Ported (23):** `_review_gate_inputs` (1234), `evaluate_gate` (1301), `identity_at` (1475),
  `anchor_of` (1487), `is_ancestor` (1502), `position_of` (1506), `current_at_anchor` (1520),
  `_require_head` (1526), `ingest_functional_evidence` (1556), `functional_record_current` (1582),
  `_build_fact` (1591), `_check_fact_head` (1603), `ingest_pr_facts` (1608),
  `store_workflow_pr_fact` (1641), `actionable_pr_keys` (1714), `reopen_candidate` (1732),
  `apply_invalidation` (1792), `_acceptance_registry_requirement` (1856), `_acceptance_functional`
  (1868), `_acceptance_pr` (1904), `_evaluate_acceptance` (1971),
  `assert_acceptance_evidence_current` (2019), `pr_approved_requirements` (2040). The two exception
  classes, `EvidenceRefusedError` (`WorkflowError::evidence_refused`, attribute `code`) and
  `AcceptanceEvidenceNotCurrentError`, were already in the exception table; `INVALIDATION_RULES`,
  `ACCEPTANCE_REQUIREMENT_IDS` and the `OBTAINABLE_*` names come from the generated
  `gate_policy_constants.rs`.
- **Also ported, from `workflow_state.py`:** `approval_is_current` (2472), in
  `pure_state/approval.rs`, which `_evaluate_acceptance` calls; its dependencies were all native.
- **Behind a seam, native since slice 5f:** `workflow_state.plan_approval_gate_status` (14185)
  and `technical_approval_gate_status` (14257), which `_review_gate_inputs` calls for a plan or
  technical gate in `automatic` mode. `ReviewGateStatusSeam` has one method for each; its production
  implementation is `git_transitions_5f_policy::NativeReviewGateStatus` ("Step 5f" above). The shim
  answers both from a case's `gate_status` argument, and the Python wrapper patches the two
  `workflow_state` functions with the same answers (a function the case does not can is
  `NotImplementedError: <function> is not canned by this case` on both sides), so the evaluation
  logic is tested in isolation; `"gate_status": "@native"` runs the native seam on both sides
  instead (cases `git5f-native-*`).
- **No clock, no ids.** Every function takes `now` as an argument; none reads a clock or makes an
  id, so no `Clock` or `IdSource` seam is involved.
- **Callers.** `workflow_protocol` calls three of them through its call table (`_fn`):
  `evaluate_gate` (rows 14a, 14b, 28a, 28b and 38e to 38i), `actionable_pr_keys` (row 38d) and
  `pr_approved_requirements` (row 38g). In `workflow_state` (all
  step-5 functions not ported yet, except the two 3c-4b reopen helpers): `evaluate_gate` from the
  acceptance blocker's evaluation, `build_policy_approval_record` and
  `assert_policy_still_satisfied` (both ported by slice 5p, `src/policy_records_git.rs`, which
  calls this slice's `evaluate_gate` with the caller's `Gp` context and gate-status seam;
  `docs/PURE_STATE.md`, "Slice 5p"); `ingest_functional_evidence` from `record_functional_evidence`;
  `ingest_pr_facts` from `record_pr_fact`; `anchor_of` and `store_workflow_pr_fact` from
  `query_and_store_pr_fact`, `satisfy_acceptance_gate` and `begin_pr_review`;
  `assert_acceptance_evidence_current` from `satisfy_acceptance_gate`'s preflight;
  `pr_approved_requirements` from `assert_human_acceptance_pr_approved`; `actionable_pr_keys` from
  `begin_pr_review`; `position_of` from `reopen_work_item` and `reopen_candidate` from
  `reopen_for_stored_fact` (slice 3c-4b, now native, below). `apply_invalidation`,
  `current_at_anchor` and `functional_record_current` have no caller outside the tests.

### The git calls

| Python | how | argv after `git` | check |
|---|---|---|---|
| `is_ancestor` | `_git` (GP-2's `git`) | `merge-base --is-ancestor <ancestor> <descendant>` | no; status 0 |
| `_require_head` | GP-2's `head_commit`, then `is_ancestor` | `rev-parse --verify --quiet <head>^{commit}`, then `merge-base --is-ancestor <head> HEAD` | no |
| `identity_at` | `approval_review_content_id`'s implementation branch | the fingerprint functions' calls (`ls-tree`, `rev-parse`, `diff`, ...), unchanged | as there |
| `ingest_pr_facts` | `forge.origin_repository` (only with a falsy `repository`) | `remote get-url origin`, text mode | no |
| `evaluate_gate` | GP-2's `effective_policy` | GP-2's calls | as there |

`is_ancestor` passes both values into the argv exactly as the Python does, unvalidated. A value that is not a `str` is `subprocess`'s `TypeError: expected str,
bytes or os.PathLike object, not <type>` and a NUL its `ValueError: embedded null byte`, checked item
by item in argv order (the ancestor first), as `_posixsubprocess` converts them; both come before
any `cwd` failure. A stored fact's `head`, a recorded `reviewed_content_commit` or a
`reviewed_implementation_head` reaches it when `identity_at_head` is truthy (no identity is
recomputed first), so every type is in the domain (cases `gp3-is-ancestor-*`,
`gp3-position-of-anchor-commit-*`, `gp3-position-of-identity-given-head-*`).
`tests/gate_policy_evidence_git_calls.rs` runs one sequence of 25 calls (18 public calls of this slice, a human gate, a fact-less invalidation and five `approval_is_current` calls) on one repository
against the live Python (`subprocess.run` recorded) and against a recording `GitRunner`, and compares
the answers and the argv and stdin of every git call, fingerprint calls included, byte for byte.

No `gh` runs in this slice: `store_workflow_pr_fact` takes the dict `query_forge_pr_facts` already
returned (its provenance also records `owner_argv`, `owner_type` and `owner_raw_sha256` from
it, each `query.get(...)`, so a missing key is `null`), and `ingest_pr_facts` parses the
orchestrator's copy of the output with the forge slice's `parse_forge_raw`, with no owner type
(only the owner's reviews count). The `ingest_pr_facts` cases that read `origin` add it with a `setup` step; none
reaches the network.

### The identity and the approval (shared code of slice 3c-4a)

`identity_at` is `workflow_state.approval_review_content_id(stage="implementation", ...)`. The Rust
`approval_review_content_id` takes `head: &str`, but `identity_at`'s `head` is any value (a stored
functional record's `head`, read under `_acceptance_functional`'s catch-all, or a
`reviewed_implementation_head`). `pure_state/approval.rs` therefore splits its implementation branch
into `implementation_review_content_id(..., head: &Value, ...)`; `approval_review_content_id` keeps
its signature and calls it with the `str` head, so its outputs do not change (the 78 cases of
`ps-approval-review-content-id-*` and `ps-verify-post-approval-manifest-match-*` pass with `both`
and `check` before and after, and the unit tests of `WorktreeContent::implementation_stage_id`
pass). A non-`str` head is formatted with `str()` into `rev-parse` and quoted with `repr()` in
`AmbiguousBaseError: base <repr> does not resolve to exactly one commit`, as in the Python
(`gp3-identity-at-head-int`, `-null`, `-list`; a NUL is `ValueError`, `-nul`). The keyword arguments
are evaluated in Python's order: `base_commit`, `work_item_type`, then the artifacts path.
`approval_is_current` is new in the same file; `artifacts_path_text` became `pub(crate)`.

### The reopen seam (slice 3c-4b)

`GatePolicySeam` (`pure_state/gate_policy_seam.rs`) keeps its two methods, now returning
`wferr::Error` because the native `position_of` reaches git; `NativeGatePolicy { cx }` implements
them with `reopen_candidate` and `position_of`, and `NotPorted` is gone. The change is mechanical:
`reopen_work_item` and `reopen_for_stored_fact` already returned `wferr::Error`, the canned seam's
`WorkflowError` converts into `Error::Workflow` unchanged, so an `EvidenceRefusedError` keeps its
class and its `code` attribute and `reopen_for_stored_fact` still turns it into the `refused` code
of its outcome. The shim's `CannedSeam` stays for the 163 canned 3c-4b cases, which test the reopen
logic in isolation; a case without a `seam` argument now runs the native functions on both sides
(the Python wrapper's default is a sentinel, not `None`), and an explicit `"seam": null` still means
"not canned" (`NotImplementedError: reopen_candidate is not canned by this case`, case
`ps-reopen-for-stored-fact-seam-null-not-canned`). The 163 canned cases pass with `both` and `check`
before and after the change, the `*refused*` ones included; 15 new `ps-*-native*` cases run the
reopen helpers end to end on a real repository.

### Typed parameters and the D-011 domain

- `state`, `work_item`, `record`, `payload`, `query`, `fact`, `previous`, `policy`, `anchor`,
  `identity_at_head`, `head`, `now`, `run_ref` and `repository` are `&Value`: every value an agent or
  a stored state can hold reaches Python's own failure at Python's point, in Python's order
  (`KeyError` of a missing key, `TypeError` of a list or `str` subscripted with a `str`,
  `AttributeError` of `.get` on a non-dict, `x[k] = v` on a list, `str`, `None` or `int`, `a > b`
  between an `int` and a `str`, `in` on an `int`, the `subprocess` argv errors above). Python's
  truthiness is kept where the Python tests it (`anchor or anchor_of(...)`,
  `identity_at_head or identity_at(...)`, `repository or origin_repository(...)`, `if head`,
  `bool(previous and ...)`), and `is None` where it tests that (`fact is None`,
  `derived["head"] is not None`, `bundle_id is None`).
- `work_item_id` is `&Value` everywhere a public function takes it. `_review_gate_inputs` is private
  and reached only from `evaluate_gate`, which has already found the id as a key of a dict, so it
  takes the `str`.
- `_require_head`'s `prefix` is `&str` (the Python only formats it; its callers pass literals).
- `_COMMIT_RE.match` accepts one trailing `\n` (`$`), so a head `<40 hex>\n` passes the regex and is
  refused by `head_commit(...) != head` (`gp3-require-head-trailing-newline`).
- The three catch-alls (`_acceptance_registry_requirement`'s `except Exception as exc` with
  `str(exc)` in the detail, `_acceptance_functional`'s identity, `_evaluate_acceptance`'s
  `approval_is_current`, `_review_gate_inputs`' plan bundle id) catch every Rust error the same way.

### Key order

Every dict the slice builds keeps the Python's insertion order: the stored functional record
(`_FUNCTIONAL_FIELDS`, then `identity`, `recorded_at`), a fact (the derived keys, then
`identity_at_head`, `observed_at`, `ingest_seq`, `repository`, `queried_commit`, `provenance`,
`fact_id`; a key `derived` already had keeps its place), both provenance blocks, the ingest results,
`apply_invalidation`'s report, a requirement (`id, met, detail`), the acceptance evidence, and
`evaluate_gate`'s result (`gate, mode, source, policy_digest, satisfiable, obtainable, digests`, then
`requirements`, `bundle_id`, `evidence`, or the acceptance keys, `satisfiable` and `obtainable`
keeping their places). An existing flow id keeps its position in `gate_evidence.functional`.
`tests/gate_policy_evidence_git_calls.rs` compares them byte for byte with the live Python's
`json.dumps(indent=2, ensure_ascii=False)`; the parity frames sort keys, so the cases cannot.

### Out of the domain

- `_acceptance_functional` sorts `set(required_flows) - set(current)`. The policy is a validated
  resolved form, so `required_flows` holds flow-id `str`s only; a mix of types, whose `TypeError`
  text would follow the set's hash order, cannot reach it.
- Floats and lone surrogates in a state or payload are refused by the Rust reader (`DIV-FLOAT`,
  `DIV-LONE-SURROGATE`); no case holds one.

### Statements no public entry point reaches, and races

None. Every statement line of the 23 functions and of `approval_is_current` runs through a public
entry point, and no statement depends on a race.

### Cases, coverage and mutants

- **Cases.** 434 in the full set, committed before the trim in two commits of this branch (404,
  then 30 more that the first mutation run asked for, with the plan and technical gate cases
  re-recorded once their feedback file moved to the scoped `.ai-review/<id>/feedback/` path): 418
  `gp3-*` and 16 `ps-*-native*` / `ps-*-seam-null-*`. The trim kept 379 (363 `gp3-*`, all 16
  `ps-*`), and one `is_ancestor` case was dropped afterwards because its result depended on the git
  installation, so 378 remain (362 `gp3-*`). The trim kept: the first case (by id) of each group (rust op, exact recorded stdout, set of Python
  arcs), cases whose name marks a boundary value (`-null`, `-int`, `-true`, `-list`, `-empty`,
  `-unicode`, `-nul`, `-trailing-newline`, `-two-newlines`, `-64`, `-65`, `-upper`, `-short`,
  `-long`, `-str`, `-dict`, `-big`, `-unhashable`, `-equals-one`) at most three per
  op and output, and 13 cases kept only because they alone kill a mutant. Every case builds the
  same seven-commit repository (`main`: c0, c1 with the artifact declarations, c2 with a protected
  change, c3 with an excluded one; `twin` off c1 with c2's tree; `ahead` off c3 with another
  protected change; three cases add an adopting commit on `main`), so `equal`, `ahead`, `behind`
  and "equal but not descending" are all real.
- **Coverage.** A line and arc tracer (`sys.settrace`) over the Python side of every case: all 341
  statement lines of the 23 functions and `approval_is_current` run, and 560 line-to-line arcs are
  reached; the same 341 and 560 with the full set and with the kept set.
- **Mutants.** 189 hand-written mutants of `gate_policy_evidence_git.rs`, `approval_is_current` and
  the shim's seam choice: argument and check order, `py_truthy` against `is None`, Python's `==`
  against `serde_json`'s, the regex and its `$`, the argv of `merge-base` (swapped, extended,
  checked), the refusal codes and texts, `repr` against `str`, the key orders,
  the fact digest's excluded keys, slots and provenance, the cause and invalidation tables' order,
  the acceptance requirements, `obtainable` and `satisfiable_after_query`, the plan-bundle fallback,
  the ledger, the human gate.
  - 164 are killed by the full set, and the kept set kills the same 164.
  - 18 are killed only by `tests/gate_policy_evidence_git_calls.rs`: 15 key orders the frames cannot
    show, one that changes only the argv of `merge-base` (the test pins every argv), and
    `approval_is_current`'s two (its key order of evaluation, and `KeyError` against
    `False` for a record without `approved_review_content_id`), which `_evaluate_acceptance`'s
    catch-all hides from every case.
  - 7 are equivalent over the whole input domain:
    - `anchor_of` reading `technical_approval` with `serde_json`'s `get` (which answers `None` on a
      non-dict) instead of `py_get`: for a dict both read the same; for any other `work_item` the
      next line's `work_item.get("reviewed_implementation_head")` raises the same `AttributeError`
      on the same object that the Python's first `.get` raises.
    - `_build_fact` testing `head is not None` for `if head`: `_build_fact` is private and runs only
      after `_check_fact_head`, which lets through `None` or a head `_require_head` accepted, a
      40-hex `str`, which is truthy.
    - `ingest_pr_facts` storing `block["repository"]` for `repository`: the two are `==`-equal (checked
      just before). For two `str`s that means the same text; any other type reaches
      `parse_forge_raw`'s `_REPOSITORY_RE.match`, which raises before `_build_fact`.
    - `_acceptance_functional` comparing the identity with `serde_json`'s `==`: the identity is a `str`
      or `None`, and for those Python's `==` against any value is structural equality.
    - `_evaluate_acceptance` returning `obtainable` before `pending_query`: it is private, and
      `evaluate_gate` merges its keys into a result that already holds `obtainable`, whose position
      therefore does not move.
    - `assert_acceptance_evidence_current` raising only when the gate is not `satisfiable`: a `human`
      gate is never `satisfiable` (`evaluate_gate` returns before any requirement can be met).
    - `pr_approved_requirements` passing `require_ci=True`: `ci_green` is filtered out, and the only
      value it reads, `fact["checks"]["state"]`, has already been read by the objection test or its
      detail, so no new failure can appear.
  - The first run had 50 survivors, besides 2 mutants that did not compile and 5 whose pattern did
    not match after `rustfmt` (all rewritten). 17 were the key orders above. The others led to the 30
    cases of the second full-set commit: an absent repository (`_require_head` with a regex the
    head fails or passes, so the call to git shows), check-order pairs (an unknown item and a
    missing forge block, a missing base and a broken `gate_evidence`, a missing `repository` and a
    broken `pr_keys`), a falsy `identity_at_head` and an anchor without `commit`, a closed fact
    ahead or behind, changes requested with failed checks, a stored identity that disagrees with
    the recomputed one, a status other than `passed`/`failed`, a string PR number, pending checks
    ahead and off the anchor's line, an undecided review the policy does not require, a plan bundle
    under a technical gate, and an adopted policy without `require_ci`. They also showed that the
    first plan and technical gate cases wrote `REVIEW_FEEDBACK.md` where the scoped layout does not
    look; those cases were re-recorded with the file at `.ai-review/wi/feedback/`.
- **Gate.** See the pull request: `cargo fmt --check`, `clippy --workspace --all-targets -D
  warnings`, `cargo test --workspace`, parity `both` and `check` on `rust/parity/cases` (also with
  `TMPDIR` set to a long path under the worktree), and the harness self-tests.

## Forge (gh)

`workflow_forge.py` is ported in `src/forge.rs`; [FORGE.md](FORGE.md) is its full reference: the
fixed `gh pr list` argv, the `resolve_gh` rules in their order, the `GhRunner` seam (`DefaultRun`
mirrors `_default_run`'s spawn, timeout, decoding and error texts), the `fromisoformat` forms
`_check_time` accepts, and the out-of-domain notes. Its one git call, `_git`, uses this seam as
the table above says (`git <args>`, cwd a `Path`, inherited environment, text mode, no `check`);
`resolve_gh` runs `git worktree list --porcelain` and `origin_repository` runs
`git remote get-url origin` through it.
