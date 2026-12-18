# Slice RT1 — read-only retention report

Reference: the verified Workflow 2.29.22 tree from `oracle.frozen_scripts()`,
`scripts/workflow_retention.py`, Step 7 plan row 10. The implementation is
`src/retention.rs` with `retention/walk.rs` and `retention/cli.rs`. The
`workflow-core-retention-cli` binary exposes `report` with the production
seams. Its default repository is two path components above the resolved
executable, corresponding to the installed script's layout. The report
command also accepts that default from its caller.

## Functions

Case prefixes below omit `rt1-`. The counts are for the case families, which
exercise several functions together.

| Python name and line | Rust name under `retention` | Case family and count |
| --- | --- | --- |
| `RetentionError` 102 | `RetentionError` | `load-*` (17), `tracked-*` (7), `report-*` (41), `main-*` (58) |
| `_Parser.error` 113, `_parse` 2280 | `cli::usage`, parser in `report_command` | `main-*` (58), `cli-*` (7) |
| `_iso` 117 | `iso` | `iso-*` (5), `archive-*` (19), `report-*` (41) |
| `_load_state` 121 | `load_state` | `load-*` (17), `report-*` (41) |
| `_anchor` 143 | `anchor` | `anchor-*` (12), `report-*` (41) |
| `_tracked_counts` 156 | `tracked_counts` | `tracked-*` (7), `report-*` (41) |
| `_unreadable` 181, `_absent` 186 | `walk::{unreadable, absent}` | `archive-*` (19), `report-*` (41) |
| `_platform_ok` 190 | `platform_ok` and `ReportContext::platform_ok` | `report-*` (41), `main-*` (58) |
| `_open_review_root` 197 | `open_review_root` | `report-*` (41) |
| `_can_fail_walk` 217, `_is_link` 239 | `walk::pending_kind` | `report-*` (41) |
| `_guard_walk` 246, `_review_folder` 258 | `walk::Review::{walk, top_failed, walk_failed}`, `walk::review_folder` | `report-*` (41), `main-*` (58) |
| `_archive_fact` 352 | `archive_fact` | `archive-*` (19), `report-*` (41) |
| `_query` 371 | `query` | `query-*` (13), `report-*` (41) |
| `build_report` 386 | `build_report`, `classify` | `report-*` (41), `main-*` (58) |
| `_removing_ids` 474 | `walk::removing_ids` | `report-*` (41), `main-*` (58) |
| `_assemble` 499 | `Assembly::assemble` | `report-*` (41), `main-*` (58) |
| `_size` 2163 | `size` | `sizes-*` (1), `text-*` (1), `main-*` (58) |
| `render_text` 2172 | `render_text` | `text-*` (1), `main-*` (58) |
| `_ttl_of` 2273 | `cli::ttl_of` | `main-*` (58), `cli-*` (7) |
| `main` 2318, report path | `report_command` and binary output | `main-*` (58), `cli-*` (7) |

## Reuse and fixtures

- The report calls `forge::origin_repository` and `forge::query_forge_pr_facts`.
  Both use `GitRunner`, as does the byte-mode `git ls-files -z -- .ai-review`
  query. The parity shim supplies fixture Git and forge answers. The
  `real-index` case uses a local Git repository with an actual index.
- The report uses the crate's Python argument parser, clock formatting,
  UTF-8 and JSON reader, default sorted ASCII JSON writer, and path and errno
  formatting. The walk uses safe standard-library calls and keeps D-020's
  single exception in `sys_access.rs`. A caller can lend an existing review
  descriptor.
- Report traversal needs `/proc` mounted, as on a normal Linux installation.
  A missing descriptor path, such as in a minimal chroot without procfs,
  records an unreadable walk error and marks the report incomplete.
  `platform_ok` enables x86_64 Linux only because the hard-coded integer
  open flags can differ on other architectures.
- `read_dir` retains filesystem iteration order, like Python's `scandir`
  within `fwalk`. Relative order matters for associating same-name walk
  errors with their paths. Successful file counts and byte totals are sums,
  and the final diagnostic list is ordered by path.
- The fixtures use pinned UTC microseconds, archive mtimes and PR responses.
  They cover the classification order, retained items, file counts and sparse
  sizes, links and special files, inaccessible directories, interrupted
  removals, stale and future archives, the strict TTL cutoff, and user-facing
  text and JSON. CLI cases exercise the executable's streams and statuses.
  The socket case also ran in an environment permitting AF_UNIX creation.
- The Rust unit tests cover anchor precedence, UTC formatting, Git
  invocation order, a borrowed review descriptor after a rename, a missing
  descriptor path, single-component names, and the first-yield distinction
  for a disappearing item, an item root that vanishes before its first listing (`top_failed`: `ENOENT` leaves it absent and records nothing, other errors are recorded) and propagation of an injected nested scan failure.
- Unset `HOME` uses the standard library's account lookup. A present but
  empty `HOME` expands `~` to `/`, as Python does. The `report-home-empty`
  case pins this distinction.

## Divergences

`rust/parity/defects/rt1.toml` extends four existing entries and registers the
named-home lookup, procfs and non-UTF-8 text differences. Each affected case carries both the frozen
Python result and the expected Rust result.

| Entry | Case | Difference |
| --- | --- | --- |
| `DIV-FLOAT` (D-007) | `rt1-load-float` | The state reader rejects a JSON float with its domain refusal. |
| `DIV-LONE-SURROGATE` (D-006) | `rt1-load-lone-surrogate` | The state reader rejects a lone surrogate at decode. The Python function completes the read and its parity frame fails to encode the surrogate. |
| `DIV-NONUTF8-PATH-STR` (D-007) | `rt1-main-raw-archive-name`, `rt1-main-raw-name-order` | Python's ASCII JSON writer escapes native surrogate code points. Rust represents those path bytes with the existing literal surrogate escape spelling. Archive, `.removing` and `read_errors` order is by code point, as Python sorts the surrogate-escaped `str`, and `raw-name-order` pins it. |
| `DIV-RT1-NONUTF8-TEXT` (D-007) | `rt1-main-raw-name-text` | In text mode, Python raises `UnicodeEncodeError` (exit 1) under a UTF-8 locale and writes the raw byte under the C locale; Rust prints the literal escape text and exits 0, because the crate does not model the locale's stdout encoding. |
| `DIV-NONUTF8-ARGV` (D-007) | `rt1-cli-nonutf8-help` | Rust refuses the non-UTF-8 argument before parsing. Python prints help. |
| `DIV-RT1-PLATFORM` (D-020) | `rt1-report-unsupported-rust` | On other capable Unix targets Python can proceed while Rust refuses; the fixture simulates the Rust gate. |
| `DIV-RT1-PROCFS` (D-020) | `rt1-report-missing-proc` | Without procfs, Python walks the descriptor directly; Rust records an unreadable walk error. The fixture simulates the missing descriptor path. |
| `DIV-RT1-NSS-HOME` (D-020) | `rt1-report-home-nss` | `~user` uses `/etc/passwd`. Python can resolve names from other NSS sources. The pin supplies an NSS-only account and Rust reports that it could not determine the home directory. |

## Evidence

- 181 cases, including 174 function cases and seven executable cases. The
  synthetic archive timestamps pin Python 3.14 range errors and a rounded day boundary. The
  same-name walk fixtures inject sorted directory iteration on both sides to pin
  the order-dependent diagnostic paths. Production retains filesystem order.
- The pre-fix baseline from `tools/rt1/arcs.py` measures CPython's line and branch events over the 164
  function cases. It records 424 of 435 body lines, 124 observed branch sites
  taken both ways and 48 taken one way. The denominator excludes the bodies
  of the three writer dispatch branches in `main`. Untaken lines include
  rare filesystem error and timing paths, descriptor-close error suppression,
  the generic walk guard's error-return path, and the unreachable fallback
  after the GiB formatting branch. The Rust first-yield test also pins the
  disappearance distinction without requiring a scheduling race.
- `tools/rt1/mutants.py` checks 18 hand-written mutations using selected parity
  cases and a Rust unit test. All 18 are killed. The mutations cover
  approval and family classification, Git output, sorting and PR state,
  recent retention, TTL and age, opening a symlink root, requiring a directory root, stat without following links, unavailable descriptor paths, filtering file types, output and
  argument bounds.
  The mutations predate the review fix round and do not cover its items (the
  glued `-h<rest>` rule, code-point name order, the root-vanish walk path).
  `mutants.py` rewrites tracked source in place, so run it on a scratch copy.
- `cargo fmt --all --check`, clippy with warnings denied, both workflow-core
  test configurations, the parity layout checks and the coverage ledger pass.

## RT2 and RT3

RT2 supplies archive packing, tar metadata, zstd and verification. RT3 supplies
archive, remove and prune selection and mutation, apply and rollback, and their
command parsing and rendering. Until RT3, this binary refuses archive, remove and prune rather than running the frozen writer commands. The frozen report never reaches `_kind_of`,
`_walk_folder`, `_record`, `_readlink_at`, `_scan`, `_open_file` or
`_Hashing`. Those helpers belong with their first writer callers. The writer
slices can reuse this report, its error type, and its borrowed review descriptor
interface.
