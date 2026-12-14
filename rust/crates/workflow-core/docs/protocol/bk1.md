# Slice BK1 — Pure backlog functions

Reference is the frozen Workflow 2.29.22 `scripts/workflow_backlog.py`,
plan row 8 of Step 7. The port lives in `src/backlog.rs` and `src/backlog/`.
The parity shim is `src/backlog_bk1_ops.rs`, the wrappers are
`rust/parity/adapters/wrappers/bk1.py`, and the authoring and measurement tools
are in `rust/parity/tools/bk1/`.

## Functions

The table counts describe the original 287-case baseline, before the fix-round
probes. Helpers share the cases of their callers.

| Python | Line | Rust | Case prefix and count |
|---|---:|---|---|
| `BacklogError.__init__` | 68 | `BacklogError::new`, `From<BacklogError>` | `bk1-parse-and-validate-*`, `bk1-validate-*`, `bk1-select-*`, `bk1-edit-*`, `bk1-roadmap-*` (112) |
| `BacklogFormatError.__init__` | 79 | `BacklogFormatError::new`, `From<BacklogFormatError>` | `bk1-parse-*` excluding `bk1-parse-and-validate-*` (143) |
| `_bad_char`, `_char_name` | 90, 101 | `parser::{bad_char, char_name}` | parser (143) |
| `parse_backlog_bytes`, `parse_backlog` | 111, 262 | `parse_backlog_bytes`, `parse_backlog` | parser (143) |
| `_scan_quoted`, `_check_plain`, `_check_tail` | 122, 150, 179 | `parser::{scan_quoted, check_plain, check_tail}` | parser (143) |
| `_parse_scalar`, `_parse_int`, `_parse_flow_list`, `_split_key` | 187, 199, 209, 245 | `parser::{parse_scalar, parse_int, parse_flow_list, split_key}` | parser (143) |
| `path_problem` | 395 | `pure_state::backlog_decl::path_problem` | `bk1-path-*` (32) |
| `_detail_problem`, `_find_cycle` | 435, 459 | `validate::{detail_problem, find_cycle}` | `bk1-validate-*` (14), `bk1-parse-and-validate-*` (42) |
| `validate_backlog`, `parse_and_validate` | 491, 575 | `validate_backlog`, `parse_and_validate` | `bk1-validate-*` (14), `bk1-parse-and-validate-*` (42) |
| `_status_of`, `_waiting_on`, `_summary`, `select_next` | 599, 603, 607, 614 | `status_of`, `waiting_on`, `summary`, `select_next` | `bk1-select-*` (24) |
| `_value_span`, `set_status_text` | 647, 657 | `value_span`, `set_status_text` | `bk1-edit-*` (22) |
| `_escape_title`, `render_roadmap` | 713, 717 | `escape_title`, `render_roadmap` | `bk1-roadmap-*` (10) |

The shims normally compare the Python exception frame byte for byte. Attribute
cases compare the class, `str(exc)`, and `vars(exc)` together. The byte entry
point reads the harness's base64 argument. The text entry point also accepts
an array of code points so that a surrogate reaches the parser's character
check through the harness's JSON reader. The generated UCD 16.0 letter table
uses CPython 3.14's `str.isalpha` predicate.

## Reuse and behaviour

- `pure_state::backlog_decl` owns the path walk. Its boolean entry point calls
  the new diagnostic entry point. The declaration reader checks the file's
  type and path before the roadmap's type and path. Its existing
  `protected_conflicts` remains the conflict classifier. `conflict_error`
  builds the shared `BacklogError` with the original next step and attributes.
- `pyfmt` provides Python string and exception formatting, equality, dict
  keys, iteration, sorting, POSIX path operations and OS error text. The
  parser uses the workspace's insertion-ordered JSON maps for Python's data
  and source-line dictionaries.
- Text preflight runs over all lines before grammar checks. Byte decoding
  precedes text preflight and an initial BOM in the byte entry point precedes
  byte decoding. Unicode line length counts code points, while the file size
  limit counts encoded bytes.
- Validation retains every violation, sorts by line with stable tie order,
  and shows the first ten. The dependency walk is iterative and preserves
  document and edge order, including replacement of duplicate graph IDs.
  The corpus reaches a chain and a late cycle in 1,100 nodes.
- Editing works on value spans and reparses the result before returning it.
  The cases exercise quoted and unquoted status and release fields, comments,
  missing final LF, no-op edits, and refusal when reparsing changes other
  fields. Roadmap rows use the same stable Python ordering as selection.

## Parity and coverage

- The original 287 cases passed both parity modes. The fix round adds 38
  matching validation probes and ten registered divergence probes. Four further
  matching probes cover explicit null and NUL-root path ordering.
- `arcs.py` measured frozen CPython branch directions, line hits and raise
  sites on the original baseline. It recorded 1,192 observations, including 463 directions over 239
  branch sites. Every executable body line in the selected functions ran. The
  unlisted-name path branch is driven by a native Linux thread ID under
  `/proc`, which is available to `lstat` and omitted by directory listing.
  The case substitutes the thread ID after the call for a stable recording.
  Permission cases exercise both metadata and listing errors.
- The 15 one-way sites are exception tests whose protected calls only
  raise the caught class for these inputs, and guards the caller makes
  redundant. Splitting on LF always yields a row before the final-empty-row
  removal and keeps LF out of `_bad_char`. Preflight rejects trailing spaces
  before the checks for an empty dash body or a lone space after a colon.
  The path segment check rejects a trailing slash before the detail prefix's
  equal-length guard.
- `mutants.py` runs hand-written parser, validator, selector, editor, renderer,
  path and declaration mutants against named cases or unit tests. All 92 are killed, including the fix round validator and editor refusal
  mutants. Every original source fragment was verified after the run. The 5j path mutants exercise the new diagnostic outputs, including error text
  and check order. Dropping the reserved-name ASCII guard is equivalent
  because neither name can be the ASCII lowercase form of a non-ASCII string.
  Moving the roadmap type check before the file path check remains equivalent
  in `declared_paths` because both refusals return an empty list.
- The existing 5j declaration-classification cases recorded 267 PASS and seven
  existing DIVERGED results under `check`. The latter cover `DIV-FLOAT`,
  `DIV-LONE-SURROGATE` and `DIV-NESTING`.

## BK2 handoff

BK2 adds the declaration loader's public diagnostics and declaration conflict
check, file reads and writes, snapshots and restoration, the page generator
subprocess and page checks, the `cmd_*` entry points, and the CLI. Its callers
can use `BacklogInput::Bytes` with `parse_and_validate`, the JSON-shaped data
and line maps, the diagnostic path check, `select_next`, `set_status_text`,
`render_roadmap`, and the shared `BacklogError` attributes.

## Parser-shaped input boundary

`DIV-BK1-NONPARSER` (D-009) pins ten direct shim inputs that the parser cannot
produce: noninteger line numbers, non-list items, malformed dependencies, and
non-string roadmap fields. Python and Rust differ in their results or exception
class, text or order there. The 38 additional direct validation probes match, including order and ID boundaries.
This boundary does not assert parity for arbitrary JSON passed to these public
Rust functions.

The frozen production call graph supplies parser-shaped data as follows.
`parse_and_validate` calls `parse_backlog` or `parse_backlog_bytes`, then
`validate_backlog` with those data and line maps. `_read_backlog` reads bytes
and calls `parse_and_validate`. `cmd_next` passes its `_read_backlog` data to
`select_next`, which alone calls `_status_of`, `_waiting_on` and `_summary`.
`cmd_preflight_accept` and `cmd_accept` pass the raw text and the same parsed
data and lines to `set_status_text`; the latter reparses its result and
`cmd_accept` validates the new bytes before `_generate_page`. `cmd_generate`
passes `_read_backlog` data to `_generate_page`; `cmd_status` and `cmd_check`
pass it to `check_page`. Both page helpers call `render_roadmap`. CLI `main`
dispatches these `cmd_*` functions. `/milestone-plan` invokes `next`;
`/satisfy-gate acceptance` invokes preflight and `/accept-milestone` invokes
preflight and accept, then invokes `next` after acceptance. BK2 inherits these
CLI routes through `_read_backlog` or reparsing accepted bytes. A2b's
`plan_route` and `plan_sync_registry` call `generate_artifacts_declarations`,
which calls `classify_declared_backlog` and the declaration helpers
`declared_paths`, `protected_conflicts`, and `conflict_error`; these inspect
declarations and conflicts rather than the backlog data functions.
Parser grammar constructs list items, string scalars and dependencies, integer
fields and positive integer source lines; validation rejects invalid item fields
before selection, editing or rendering. Direct shim calls are the exception.
