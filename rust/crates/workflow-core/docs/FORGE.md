# Forge (gh)

`src/forge.rs` ports `scripts/workflow_forge.py` (Workflow 2.29.20): the Workflow's one
fixed GitHub query and the single parser of its output. Two generic Python behaviours it needs
live in `pyfmt` (D-012): `pyfmt/datetime.rs` ports `datetime.fromisoformat`, and
`pyfmt::shutil::which` ports `shutil.which`. `src/forge_ops.rs` holds the shim
ops (`forge.<function>`) of the parity cases `rust/parity/cases/forge-*`. Each Rust function
names its Python original and line. The git call is also listed in `GIT_INVOCATION.md`.

| Python | Rust |
|---|---|
| `gh_argv` (84) | `forge::gh_argv` |
| `owner_argv` (90) | `forge::owner_argv` |
| `parse_owner_raw` (95) | `forge::parse_owner_raw` |
| `_git` (113) | `forge::git_text` |
| `origin_repository` (123) | `forge::origin_repository` |
| `_under` (132) | `forge::under` |
| `_world_writable` (140) | `forge::world_writable` |
| `_temp_roots` (147) | `forge::temp_roots` |
| `_worktree_roots` (152) | `forge::worktree_roots` |
| `resolve_gh` (164), `shutil.which` | `forge::resolve_gh`, `pyfmt::shutil::which` (through `forge::which`) |
| `_default_run` (187) | `forge::DefaultRun` (`GhRunner`) |
| `_check_state` (199) | `forge::check_state` |
| `_check_time` (217) | `forge::check_time` over `pyfmt::datetime::fromisoformat` |
| `_check_identity` (232) | `forge::check_identity` |
| `_standing_state` (238) | `forge::standing_state` |
| `_checks` (261) | `forge::checks` |
| `_counted_reviews` (288) | `forge::counted_reviews` |
| `_derive` (311) | `forge::derive` |
| `parse_forge_raw` (354) | `forge::parse_forge_raw` |
| `query_forge_pr_facts` (389) | `forge::query_forge_pr_facts` |

The seven exception classes (`ForgeError` and its six subclasses, each with its `code`) are in
the generated exception table (`exception_table.rs`): `gen_workflow_state_tables.py` follows
an explicit list of sibling modules, `SIBLING_MODULES`, and `workflow_forge` is its third
entry, so `is_a(class, "ForgeError")` answers the `except ForgeError` of the callers.

## The gh argv

```
<resolved gh> pr list --repo <owner>/<name> --state all --search <queried_commit>
    --limit 200 --json number,url,state,headRefOid,reviewDecision,reviews,statusCheckRollup
```

No shell. The timeout is 30 seconds. `--limit 200` is explicit, and a full page (200 or more
records) is `forge_undecidable`. `<owner>/<name>` comes from `git remote get-url origin`,
which must be a `github.com` remote (`https://github.com/`, `git@github.com:` or
`ssh://git@github.com/`, an optional `.git` and `/`).

After it, `query_forge_pr_facts` runs a second fixed query with the same `gh`, no shell and
the same timeout, for the repository owner's type:

```
<resolved gh> repo view <owner>/<name> --json isInOrganization
```

`parse_owner_raw` reads its stdout: a JSON object with exactly the one key `isInOrganization`
holding `false` is `User`, holding `true` is `Organization`; anything else is `None`
(unknown). A `ForgeError` or a `ValueError` of this query (a nonzero exit, a timeout, stdout
that is not UTF-8) never fails the query: the owner type is then `None`. The answer adds
`owner_argv`, `owner_type` and `owner_raw_sha256` (null when the query failed) after
`gh_sha256`.

## The seams

- `Forge { git, temp, environ }`:
  - `git` is the `GitRunner` seam, with `_git`'s exact call: `git <args>`, `cwd` the
    repository as a `Path`, the inherited environment, text mode and no `check`. An `OSError`
    becomes `ForgeUnavailableError("git could not run: [Errno N] ...")`, with
    `PosixPath('<cwd>')` for a failing `chdir` and `'git'` for a failing exec. A nonzero
    status becomes `ForgeUnavailableError("git <args> failed: <stderr stripped>")`. A
    `UnicodeDecodeError` or a `ValueError` (a NUL) propagates unchanged.
  - `temp` is `TempRoot`; `root()` is `tempfile.gettempdir()`, which the Rust seam does not
    cache.
  - `environ` is `Environ`: `PATH` and `TMPDIR`, read from the process (`SystemEnviron`) or
    from a test's map (`MapEnviron`).
- `GhRunner::run(argv, timeout) -> stdout` is Python's `run` parameter. `argv` holds JSON
  values, because `gh_argv` puts the caller's `queried_commit` in unchecked.
- `DefaultRun` is `_default_run`, `run_program(argv, place=repo_root, capture_output=True,
  text=True, timeout=30)`:
  - stdin and the working directory are inherited. The environment is that of the repository
    (docs/rust-port/WORKFLOW_CLI.md); without a repository, that of the working directory.
    A folder that cannot be resolved is refused first: a deleted working directory as `gh could
    not run: [Errno 2] No such file or directory`, a NUL as `ValueError('lstat: embedded null
    character in path')`.
  - With a `/` in argv[0] it mirrors `os.posix_spawn`: a NUL in the path raises
    `ValueError('posix_spawn: embedded null character in path')`. Then each argument in turn
    raises `TypeError('expected str, bytes or os.PathLike object, not <type>')` or
    `ValueError('embedded null byte')`.
  - Without a `/` it mirrors `_fork_exec` over `os.get_exec_path()`. All type checks come
    first, then the NUL checks. The executable candidates are tried in order. The errno
    reported is the first one that is not ENOENT or ENOTDIR, else the last. Rust spawns one
    process per candidate, where Python loops in one child; no outcome differs.
  - An empty `PATH` entry yields the bare name, which Python's `execv` runs from the working
    directory under that name (a script sees it as `$0`). Rust hands that candidate to the
    standard library's `PATH` lookup (glibc `posix_spawnp`), which does the same at that
    entry. The entries before it fail again as they did, and the ones after it are the
    loop's remaining candidates.
  - An exec failure becomes `gh could not run: [Errno N] <strerror>: '<argv[0]>'`: 2 for a
    missing file or interpreter, 13 for a file that is not executable or a directory, 8 for
    a file without a `#!` line.
  - The timeout covers both pipes reaching EOF and the process exiting. On expiry the process
    is killed and reaped, but the pipes are not drained: a grandchild may still hold them,
    and their reader threads finish when it does. The error is `gh timed out after 30s`.
  - Both outputs are decoded (strict UTF-8, newlines translated, stdout first) before the
    status is checked. A nonzero status becomes `gh exited N: <stderr stripped, first 300
    code points>`, with `N` negative for a signal.
- `resolve: Option<&dyn Fn(&Path) -> Result<GhLocation, Error>>` replaces `resolve_gh` (the
  Python test seam). `GhLocation` holds `str` fields, where Python's dict may hold anything.

## resolve_gh

The checks run in Python's order, and the messages are Python's:

1. `shutil.which("gh")` (CPython 3.14) finds the candidate:
   - `PATH` comes from the environment. When it is unset, `CS_PATH` is used: glibc's
     `os.confstr("CS_PATH")`, `/bin:/usr/bin`, checked against Python by
     `tests/forge_python.rs`.
   - An empty `PATH` finds nothing, and an empty entry is the working directory.
   - Each directory spelling is tried once.
   - A candidate must exist (symlinks followed), pass `os.access(F_OK | X_OK)` and not be a
     directory.
   - `os.access` is plain `access(2)` with the real uid (`effective_ids=False`), in
     `src/sys_access.rs`, the one module with `unsafe` code (D-020); `unsafe_code` is
     denied at every crate root.
   - No candidate: `ForgeUnavailableError('gh is not installed (not found on PATH)')`.
2. The candidate is resolved with `os.path.realpath`, and its directory is the resolved
   path's parent.
3. The roots are built: `_worktree_roots` (the real repository root, the checkouts that
   `repository_folders` reads there, plus every `worktree ` line of
   `git worktree list --porcelain`, split with `str.splitlines()`; a `ForgeError` from git
   leaves out only these lines), then `_temp_roots` (the real paths of `gettempdir()`,
   `$TMPDIR` or `/tmp`, `/tmp`, `/var/tmp`, `/dev/shm`). Both lists are built before either
   is checked.
4. A resolved path under a worktree root (lexical, by component, as `PurePath.relative_to`)
   is refused with `... is inside the repository or a worktree`. Otherwise one under a temp
   root is refused with `... is inside the temporary directory`.
5. A world-writable directory or executable is refused with `... is world-writable or in a
   world-writable directory`. That is the `o+w` bit of `stat`, symlinks followed, and an
   `OSError` counts as world-writable.
6. Otherwise the answer is `{path, sha256}` of the resolved file. A read failure is the
   `OSError` of `Path.read_bytes()`, which names the path as a `str`.

## The parser

`parse_forge_raw(raw, repository, queried_commit, owner_type=None)` takes `&Value` arguments,
because callers pass reported JSON. It reproduces Python's behaviour for any JSON value, in this order:

1. The regular expressions run on `value or ""`. A truthy non-`str` is a `TypeError`. A
   falsy value fails the match, and the message shows its `repr`: `None`, `False`, `0`,
   `''`, `[]` or `{}`.
2. `$` also matches before a final `\n`, so `o/n\n` and a 40-hex commit with a final `\n`
   are accepted.
3. Then come `json.loads` (`pyjson::loads`), the list-of-objects check, the full page, the
   open records (more than one is undecidable, and the message shows `sorted()` of their
   numbers, whose `TypeError` for unorderable numbers propagates), no records
   (`NO_PULL_REQUEST`), and the largest `int` number (`bool` included, first of equals).

`_derive` reads `str()` of the state, the 40-hex head and an `int` number that is not a
`bool`. Its `reviews` are the record's value, or `[]` when falsy. The decision is
`reviewDecision or None`, checked against the set of the three decisions, so a list or a dict
is the `TypeError` of an unhashable set element.

Only counted reviews (`_counted_reviews`) are read: a pull-request review counts only when
its author has write access, the same reviewers GitHub's review decision counts. A review
counts when it is an object whose `author` is an object with a non-empty `str` `login` and
whose `authorAssociation` is `OWNER`, or, when `owner_type` is the string `User`,
`COLLABORATOR` or `MEMBER`. Any other review (a missing or unknown author or association) does
not count, and a record with 100 or more reviews (a full page of `gh`'s review list, which may
omit the newest) has none that count. The findings are the `body` of the last counted
`CHANGES_REQUESTED` review. The carrying review is the last counted review whose
`state == decision`, and only that one: with no decision (a missing or empty
`reviewDecision`), with `REVIEW_REQUIRED`, or with a decision no counted review carries there
is no carrying review, so `review_id` and `reviewed_head` stay `None` and the pull request is neither
approved nor objected to at any head. A review that does not count never sets `review_id`,
`reviewed_head` or `findings`. `review_decision` stays as GitHub reports it. `checks` is evaluated last.

`_check_state` uppercases with Python's full `str.upper()` (Unicode 16.0 tables in
`pytables.rs`, `py_upper`): `faılure` (dotless ı) is a failure, and `ſtale` (long s) is
stale. `_standing_state` and `_checks` follow the Python lists exactly: `max` keeps the first
of equals, the groups keep their insertion order, and `failing` is sorted and deduplicated.

### `datetime.fromisoformat` (`pyfmt/datetime.rs`)

This is a port of CPython 3.14's C parser, which works on the UTF-8 bytes with NUL
termination, so an embedded NUL behaves as it does there. `_check_time` turns a final `Z`
into `+00:00`. It keeps an aware value strictly after `0001-01-01T00:00:00Z` and not after
`9999-12-31T23:59:59.999999Z`, compared as UTC instants without conversion. Everything else
is `None`. The accepted forms (`T` stands for the separator, any one character, a multi-byte
one included, at byte 7, 8 or 10):

- date: `YYYY-MM-DD`, `YYYYMMDD`, `YYYY-Www`, `YYYYWww`, `YYYY-Www-D`, `YYYYWwwD` (ISO weeks,
  week 53 only in long years, result years 0001 to 9999);
- time: `HH`, `HH:MM`, `HH:MM:SS`, `HHMM`, `HHMMSS`, with an optional fraction:
  - the mark is `.` or `,`, followed by one or more digits;
  - digits past the sixth are dropped;
  - after a compact `HHMMSS`, the digits may follow with no mark;
- `24:00`, `24:00:00` and `24:00:00.0` are midnight of the next day. This applies even to a
  day 0, as in C; any other time at hour 24 is invalid;
- offset: `Z`, or `+`/`-` with the time shapes above, strictly within ±24 hours. The minutes
  and seconds of an offset are not range-checked, so `+00:99` is 99 minutes.

`tests/forge_python.rs` compares `fromisoformat` and `check_time` with Python 3.14 over
153,952 generated strings (all three outcomes, thousands each). It also compares `py_upper`
for every code point.

## Out of the parity domain

- A float, a lone surrogate escape or nesting deeper than 1000 levels in `raw` is read by
  Python and refused by the reader (`DIV-FLOAT`, `DIV-LONE-SURROGATE`, `DIV-NESTING`; four
  pinning cases).
- `_temp_roots` returns a list made from a set of `str`, so its order follows the hash seed
  (`DIV-HASH-SEED-ORDER`). `resolve_gh` only tests membership, and the parity wrapper answers
  the list sorted.
- A non-UTF-8 path byte prints as `\udcXX` in a plain `str()` message
  (`DIV-NONUTF8-PATH-STR`). `repr` is exact.
- Float timeouts: the shim refuses a float in a request, so the cases use integer timeouts.
  `Timeout::Float` prints as Python does (`30.0`).

## Branches only the cargo tests reach

Every parity case runs under the harness's temporary root, so a `gh` the case creates is
refused as "inside the temporary directory" before the world-writable check. The committed
fake in `rust/parity/fixtures/forge` cannot be made world-writable or unreadable either.
`tests/forge_calls.rs` therefore compares these with the live Python, in directories under
`target/`:

- the world-writable directory (also sticky) and the world-writable executable, directly and
  through a symlink;
- a clean location;
- an executable that cannot be read (its `PermissionError`).

The parity cases reach every other statement of the module: 156 of the 157 executable
statement lines. The one missing line is that world-writable `raise`.

## Mutation testing

135 hand-written mutants of `forge.rs`, `pyfmt/datetime.rs` and `pyfmt::shutil::which` were run
against the parity cases: 125 are killed by the full set and by the kept set alike. The 10
survivors are equivalent over the whole input domain:

1. `split_once('/')` against `rsplit_once('/')` in `repository_matches`. With one `/` both
   splits are the same. With two or more, one side always holds a `/`, which is not a
   repository character, so both refuse.
2. Dropping the empty-owner test of `remote_repo`. Its one caller (`origin_repository`) passes
   the result to `repository_matches`, which refuses an empty owner.
3. Dropping the final-`\n` alternative of `remote_repo`'s tail. The URL is `str.strip()`ped
   first, so it never ends with `\n`.
4. Dropping `remote_repo`'s stop at a `/` in the name. A longer name would hold a `/`, which
   `repository_matches` refuses, so the error is the same.
5. Hashing the found path rather than the resolved one in `resolve_gh`. `which` has
   `stat`ed the found path, so every component exists and is searchable. `realpath` then
   resolves it to the same file `open` follows: symlinks before `..`, and no loop is
   possible.
6. Not turning a final `Z` into `+00:00` in `check_time`. CPython 3.14's parser takes `Z`
   itself. The rewrite only lengthens the text, and `+00:00` parses either as the same UTC
   offset or (as the separator) as a naive time, where `Z` fails; both are `None`.
   1,500,000 random `...Z` strings agree under Python.
7. Dropping the one-entry shortcut of `standing_state`. One entry is its own unique latest
   run with no other run to check, so `states[0]` is the answer either way.
8. `>=` for `>` in `first_max`. Ties are equal values (the same state string, or the same
   instant), so the value returned is the same.
9. `commit is not null` for `commit` truthy in `derive`. The only falsy dict is `{}`, whose
   `oid` is null; any other falsy value is not a dict, so `reviewed_head` is null either way.
10. Counting bytes rather than code points against the 7-character minimum of `fromisoformat`.
   Every accepted string starts with at least 7 ASCII bytes (`YYYYWww`), which are 7
   characters, so a string under 7 characters fails the date parse anyway.

## No network

The parity cases never reach GitHub. They put only case-controlled directories on `PATH`.
The fake `gh` (`rust/parity/fixtures/forge/gh`) refuses to act without the case's behaviour
file. The harness environment has no `GH_*` variable. `rust/parity/README.md`, "Forge cases",
and `rust/parity/test_forge_guard.py` have the details and the guard.
