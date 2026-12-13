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
| `RetentionError` 102 | `RetentionError` | `load-*` (17), `tracked-*` (7), `report-*` (37), `main-*` (56) |
| `_Parser.error` 113, `_parse` 2280 | `cli::usage`, parser in `report_command` | `main-*` (56), `cli-*` (4) |
| `_iso` 117 | `iso` | `iso-*` (5), `archive-*` (13), `report-*` (37) |
| `_load_state` 121 | `load_state` | `load-*` (17), `report-*` (37) |
| `_anchor` 143 | `anchor` | `anchor-*` (12), `report-*` (37) |
| `_tracked_counts` 156 | `tracked_counts` | `tracked-*` (7), `report-*` (37) |
| `_unreadable` 181, `_absent` 186 | `walk::{unreadable, absent}` | `archive-*` (13), `report-*` (37) |
| `_platform_ok` 190 | `platform_ok` and `ReportContext::platform_ok` | `report-*` (37), `main-*` (56) |
| `_open_review_root` 197 | `open_review_root` | `report-*` (37) |
| `_can_fail_walk` 217, `_is_link` 239 | `walk::pending_kind` | `report-*` (37) |
| `_guard_walk` 246, `_review_folder` 258 | `walk::Review::{walk, top_failed, walk_failed}`, `walk::review_folder` | `report-*` (37), `main-*` (56) |
| `_archive_fact` 352 | `archive_fact` | `archive-*` (13), `report-*` (37) |
| `_query` 371 | `query` | `query-*` (13), `report-*` (37) |
| `build_report` 386 | `build_report`, `classify` | `report-*` (37), `main-*` (56) |
| `_removing_ids` 474 | `walk::removing_ids` | `report-*` (37), `main-*` (56) |
| `_assemble` 499 | `Assembly::assemble` | `report-*` (37), `main-*` (56) |
| `_size` 2163 | `size` | `sizes-*` (1), `text-*` (1), `main-*` (56) |
| `render_text` 2172 | `render_text` | `text-*` (1), `main-*` (56) |
| `_ttl_of` 2273 | `cli::ttl_of` | `main-*` (56), `cli-*` (4) |
| `main` 2318, report path | `report_command` and binary output | `main-*` (56), `cli-*` (4) |

## Reuse and fixtures

- The report calls `forge::origin_repository` and `forge::query_forge_pr_facts`.
  Both use `GitRunner`, as does the byte-mode `git ls-files -z -- .ai-review`
  query. The parity shim supplies fixture Git and forge answers. The
  `real-index` case uses a local Git repository with an actual index.
- The report uses the crate's Python argument parser, clock formatting,
  UTF-8 and JSON reader, default sorted ASCII JSON writer, and path and errno
  formatting. The Linux x86_64 crate had no descriptor-relative helper.
  The walk wraps the OS directory operations locally and uses owned
  descriptors for cleanup. A caller can lend an existing review descriptor.
- The fixtures use pinned UTC microseconds, archive mtimes and PR responses.
  They cover the classification order, retained items, file counts and sparse
  sizes, links and special files, inaccessible directories, interrupted
  removals, stale and future archives, the strict TTL cutoff, and user-facing
  text and JSON. CLI cases exercise the executable's streams and statuses.
  The socket case also ran in an environment permitting AF_UNIX creation.
- The five Rust unit tests cover anchor precedence, UTC formatting, Git
  invocation order, an already opened review descriptor after a rename, and
  the first-yield distinction when a traversal encounters a missing path.

## Divergences

`rust/parity/defects/rt1.toml` extends four existing entries. Each affected
case carries both the frozen Python result and the expected Rust result.

| Entry | Case | Difference |
| --- | --- | --- |
| `DIV-FLOAT` (D-007) | `rt1-load-float` | The state reader rejects a JSON float with its domain refusal. |
| `DIV-LONE-SURROGATE` (D-006) | `rt1-load-lone-surrogate` | The state reader rejects a lone surrogate at decode. The Python function completes the read and its parity frame fails to encode the surrogate. |
| `DIV-NONUTF8-PATH-STR` (D-007) | `rt1-main-raw-archive-name` | Python's ASCII JSON writer escapes native surrogate code points. Rust represents those path bytes with the existing literal surrogate escape spelling. |
| `DIV-NONUTF8-ARGV` (D-007) | `rt1-cli-nonutf8-help` | Rust refuses the non-UTF-8 argument before parsing. Python prints help. |

## Evidence

- 166 cases, including 162 function cases and four executable cases. Both
  `parity.py both` and `parity.py check` give 162 PASS and four registered
  DIVERGED.
- `tools/rt1/arcs.py` measures CPython's line and branch events over the 162
  function cases. It records 424 of 435 body lines, 124 observed branch sites
  taken both ways and 48 taken one way. The denominator excludes the bodies
  of the three writer dispatch branches in `main`. Untaken lines include
  rare filesystem error and timing paths, descriptor-close error suppression,
  the generic walk guard's error-return path, and the unreachable fallback
  after the GiB formatting branch. The Rust first-yield test also pins the
  disappearance distinction without requiring a scheduling race.
- `tools/rt1/mutants.py` checks 15 hand-written mutations using the cases
  selected for each mutation. All 15 are killed. The mutations cover
  approval and family classification, Git output, sorting and PR state,
  recent retention, TTL and age, entry types, output and argument bounds.
- `cargo fmt --all --check`, clippy with warnings denied, both workflow-core
  test configurations, the parity layout checks and the coverage ledger pass.

## RT2 and RT3

RT2 supplies archive packing, tar metadata, zstd and verification. RT3 supplies
archive, remove and prune selection and mutation, apply and rollback, and their
command parsing and rendering. The frozen report never reaches `_kind_of`,
`_walk_folder`, `_record`, `_readlink_at`, `_scan`, `_open_file` or
`_Hashing`. Those helpers belong with their first writer callers. The writer
slices can reuse this report, its error type, and its borrowed review descriptor
interface.
