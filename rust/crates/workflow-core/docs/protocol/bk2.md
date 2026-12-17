# Slice BK2

The reference is frozen Workflow 2.29.22, `scripts/workflow_backlog.py`, plan row 9.
The CLI is `workflow backlog`. Its grammar and exit statuses are documented in
[WORKFLOW_CLI.md](../../../../../docs/rust-port/WORKFLOW_CLI.md#slice-bk2).
The function adapters are `rust/parity/adapters/wrappers/bk2.py` and
`src/backlog_bk2_ops.rs`. `rust/parity/tools/bk2/gen_cases.py` generates the
real repository CLI fixtures and the function fixtures.

## Functions

The prefix column omits `bk2-`. Counts are the number of cases that enter the
Python function, measured by `tools/bk2/arcs.py`. A case can reach several
functions. The snapshot row counts the two constructor helpers’ call sites.

| Python | Line | Rust | Case prefixes | Cases |
| --- | ---: | --- | --- | ---: |
| `_declaration_error` | 764 | `backlog_decl::declaration_error` | `declaration-*` / `cli-*` | 57 |
| `_config_backlog` | 768 | `backlog_decl::config_backlog` | `declaration-*` / `cli-*` | 262 |
| `load_declaration` | 781 | `backlog_decl::load_declaration` | `declaration-*` / `cli-*` | 262 |
| `check_declaration_conflict` | 860 | `backlog_decl::check_declaration_conflict` | `conflict-*` / `cli-*` | 81 |
| `_conflict_error` | 850 | `backlog_decl::conflict_error` | `conflict-*` / `cli-*` | 6 |
| `_sha` | 885 | `pyfmt::digest::sha256_hex` | `bytes-*` / `generator-*` / `cli-*` | 58 |
| `_abs` | 889 | `backlog_io::abs` | `read-*` / `generator-*` / `cli-*` | 177 |
| `_read_backlog` | 893 | `backlog_io::read_backlog` | `read-*` / `generator-*` / `cli-*` | 175 |
| `_publish_mode` | 908 | `backlog_io::publish_mode` | `file-*` / `cli-*` | 46 |
| `_Snapshot` | 922 | `backlog_io::Snapshot` | `file-*` / `cli-*` | 85 |
| `_write_atomic` | 927 | `backlog_io::write_atomic` | `file-*` / `cli-*` | 53 |
| `_snapshot` | 945 | `backlog_io::snapshot` | `file-*` / `cli-*` | 83 |
| `_file_snapshot` | 958 | `backlog_io::file_snapshot` | `file-*` / `cli-*` | 70 |
| `_clear` | 963 | `backlog_io::clear` | `file-*` / `cli-*` | 44 |
| `_restore` | 974 | `backlog_io::restore` | `file-*` / `cli-*` | 51 |
| `_split_lines` | 991 | `backlog_io::split_lines` | `bytes-*` / `cli-*` | 40 |
| `_marker_lines` | 1001 | `backlog_io::marker_lines` | `bytes-*` / `cli-*` | 38 |
| `_page_state` | 1013 | `backlog_io::page_state` | `cli-*` | 93 |
| `_builtin_replaceable` | 1026 | `backlog_io::builtin_replaceable` | `cli-*` | 38 |
| `_generator_failed` | 1038 | `backlog_io::generator_failed` | `generator-*` / `cli-*` | 42 |
| `_run_declared_generator` | 1045 | `backlog_io::run_declared_generator` | `generator-*` / `cli-*` | 49 |
| `_stale` | 1107 | `backlog_io::stale` | `cli-*` | 34 |
| `check_page` | 1111 | `backlog_io::check_page` | `cli-*` | 42 |
| `_generate_page` | 1095 | `backlog_commands::generate_page` | `cli-*` | 66 |
| `_item` | 1151 | `backlog_commands::item` | `cli-*` | 66 |
| `_acceptable` | 1161 | `backlog_commands::acceptable` | `cli-*` | 66 |
| `_generator_resolvable` | 1169 | `backlog_commands::generator_resolvable` | `cli-*` | 8 |
| `cmd_status` | 1180 | `backlog_commands::cmd_status` | `cli-*` | 49 |
| `cmd_next` | 1207 | `backlog_commands::cmd_next` | `cli-*` | 26 |
| `cmd_preflight_accept` | 1215 | `backlog_commands::cmd_preflight_accept` | `cli-*` | 32 |
| `_with_recovery` | 1236 | `backlog_commands::with_recovery` | `cli-*` | 25 |
| `cmd_accept` | 1243 | `backlog_commands::cmd_accept` | `cli-*` | 42 |
| `cmd_generate` | 1279 | `backlog_commands::cmd_generate` | `cli-*` | 39 |
| `cmd_check` | 1296 | `backlog_commands::cmd_check` | `cli-*` | 25 |
| `_Parser.error` | 1311 | `pyargparse::ArgumentParser::error` | `cli-*` | 14 |
| `_release_arg` | 1317 | `backlog_cli::release_arg` | `cli-*` | 7 |
| `build_parser` | 1323 | `backlog_cli::build_parser` | `cli-*` | 239 |
| `_default_root` | 1340 | `backlog_cli::default_root` | `cli-*` | 205 |
| `main` | 1356 | `backlog_cli::backlog_cli` | `cli-*` | 239 |

## Reuse and behavior

- `pure_state::backlog_decl` uses the 5j config reader and protected-path
  predicate. BK2 adds the typed declaration, public diagnostics and work item
  registry check. The classifier calls the same loader and converts backlog
  refusals to an empty classification while propagating JSON domain refusals.
  The other BK1 change makes `backlog::valid_release` available to the CLI.
  Parsing, validation, selection, text editing and rendering use BK1 directly.
- File IO uses the Python path, error, digest and atomic replace helpers and
  the `TempRoot` seam. Publication uses the existing regular file’s permission
  bits or the process default for a new file. Linux exposes the umask in
  `/proc/self/status`, with a shell builtin fallback when unavailable. The
  production implementation reads it without changing the process mask.
- The generator uses the existing `SystemGit` process seam with the declared
  program and argv, explicit working directory, captured streams, inherited
  environment plus `WORKFLOW_BACKLOG_SHA256`, and a 120-second deadline.
  The shared runner names the actual program in spawn errors and keeps the
  deadline active while waiting for captured streams to close.
  Preflight checks availability with the existing access and `which` helpers.
- The CLI uses `pyargparse`, extended for formatted subparsers, required
  positionals, string conversion checks and the backlog usage prefix. JSON
  uses the sorted Python writer. The frozen launcher and the Rust CLI compare
  the exception class and message after the traceback heading.

## Writes and rollback

`status`, `next`, `preflight-accept` and `check` are read-only. Preflight
inspects generator availability and page replaceability. Freshness checking verifies the stamped file digest and page digest from the saved bytes.

`accept` validates the proposed backlog bytes before taking the snapshots.
It writes the backlog only if its bytes changed, then publishes the roadmap.
`generate` snapshots both paths before page generation. Both commands restore the backlog first and then the roadmap, following Python’s rollback order. A Rust unit test and the
`tools/bk2/mutants.py` restore-order mutations pin that order; no parity case does.
Snapshots capture bytes and permission bits. Equal bytes keep the existing
file and restore its mode if necessary. A missing original page is restored by
clearing the path. Temporary siblings use the `.backlog-` prefix and are
cleaned up after a failed publication. A failing restore can supersede the
original error.

The backlog and roadmap replacements occur separately. The declared generator
runs in the repository and can make additional changes. The rollback covers the
two snapshotted paths. A generator may change the backlog mode on success while
retaining its bytes. The roadmap stamp hashes the bytes outside the marker line,
and publication keeps the marker’s original LF or EOF terminator. The parity fixtures compare the resulting bytes and permission bits as well as output and exit status.

The shared process runner (`SystemGit`) starts a bare program name the way
CPython's `subprocess` does. It tries each `PATH` entry in order, moves on after
any exec error, and reports the first error other than ENOENT and ENOTDIR (else
the last entry's). The cases `generate-gen-path-*` pin skipping an entry that
fails with EACCES, ENOEXEC or ELOOP, and the first-error report.

The runner omits filenames for resource errnos 11, 12, 23 and 24, which
originate in the parent in Python's own reports. A child-side exec error with
one of these errnos names the program in Python; Rust cannot tell the two apart.
`DIV-SPAWN-PARENT-FILENAME` records that ambiguity for every caller, and
`DIV-SPAWN-INHERITED-FDS` records that Rust leaves inherited descriptors 3 and
above open in the child where Python closes them.

Temporary names are drawn at random in both implementations. The seam fixes the
draw for the cases, so the names and paths in error text are identical; this is
not a divergence.

SIGINT while the generator runs: Python restores both files and exits 130; Rust
has no signal handler, so it ends at once. `DIV-NO-SIGNAL-HANDLERS` records it.
The cases `generate-gen-sigint` and `accept-gen-sigint` have the generator send
SIGINT to its parent, which makes the delivery deterministic.

## Registered divergences

| ID | BK2 cases | Difference |
| --- | --- | --- |
| `DIV-FLOAT` | `cli-declaration-float`, `cli-conflict-float` | The Rust JSON reader refuses a float before declaration inspection. |
| `DIV-LONE-SURROGATE` | `cli-declaration-surrogate` | The Rust JSON reader refuses a lone surrogate before declaration inspection. |
| `DIV-NESTING` | `cli-declaration-nesting` | The Rust JSON reader returns its explicit depth refusal. |
| `DIV-NONUTF8-ARGV` | `cli-nonutf8-argv` | Rust refuses the argument before parsing. |
| `DIV-SPAWN-PARENT-FILENAME` | `generator-child-spawn-error` | A child-side exec error with errno 11, 12, 23 or 24 loses the filename because the spawn API does not expose its origin. Shared with every `SystemGit` caller. |
| `DIV-SPAWN-INHERITED-FDS` | `cli-generate-gen-inherited-fd` | Rust leaves inherited descriptors 3 and above open in the generator; Python closes them. Shared. |
| `DIV-NO-SIGNAL-HANDLERS` | `cli-generate-gen-sigint`, `cli-accept-gen-sigint` | After SIGINT Python restores the files and exits 130 with `KeyboardInterrupt`; Rust exits 130 at once, leaving the accepted item `done`. Shared. |

## Evidence

- 332 cases, including 247 CLI cases. `both` and `check` each report 323 PASS,
  9 DIVERGED and 0 FAIL. The filesystem cases include publication modes, denied
  reads and directory creation, wrong entry types, and injected write,
  rename and temporary-cleanup failures.
- CPython 3.14 monitoring covers 399 of 399 function body lines and 245 of
  266 branch directions. The missing directions include unmatched exception
  filters, context-manager and generator-expression branches, and unpinned
  filesystem errors between validation and later IO. The report lists them by
  Python function and line.
- `tools/bk2/mutants.py` killed all 23 variants, including independent accept and generate restore-order mutations. The BK1 rerun killed all 30
  path and conflict variants. The BK2 set reapplies the four declaration
  mutants to the refactored loader, and adds the diagnostic ordering mutant.
- Rust unit tests pin mode-only restoration without replacing the inode,
  rollback of both snapshots on a timeout, backlog-first failure ordering for both commands, absolute temporary-file error paths, and the shared process deadline
  while a descendant retains a capture pipe.
