# Slice RT3 — retention apply and command line

Reference is frozen Workflow 2.29.22, `workflow_retention.py`, Step 7 plan
row 12. The archive, remove and prune commands use the same executable as
the report. Each defaults to preview and accepts `--apply`. The command
prints the selected text renderer or sorted ASCII JSON, and shares the
FG3 exception format for errors that escape the engine.

| Frozen Python function and line | Rust function or step | RT3 case prefix (count per family) |
| --- | --- | --- |
| `_refuse` 566, `_stray_message` 570, `_stray_io` 577 | `apply::{refuse, detail, stray, backstop}` | `archive` (93), `remove` (54), `prune` (28) |
| `_leave_step` 596, `_entry_error` 601, `_scan` 688 | `retention_archive::walk::{Walker::leave_step, Walker::unsupported, scan}` | `archive` (93), `remove` (54) |
| `_chain_parts` 920, <code>_un&#115;afe_component</code> 924, `_walk_chain` 932 | `apply::{walk_chain, component_error}` | `archive` (93), `remove` (54), `prune` (28) |
| `_lstat_raw` 965, `_lstat_at` 973, `_lstat_at_path` 1253, `_is_real_dir` 1262 | `apply::{lstat_raw, lstat_at, select_destination, is_real_dir}` | `archive` (93), `remove` (54), `prune` (28) |
| <code>_index_un&#115;afe</code> 985, `_index_ids` 991, `_open_index` 1018, `_judge_archive_side` 1057 | `apply::archive::{index_type_error, index_ids, open_index, judge_archive_side}` | `archive` (93), `remove` (54) |
| `_git_tracked` 1089, `_underneath` 1100, `_check_id` 1125, `_select_destination` 1130, `_select_finished` 1153 | `apply::{git_tracked, underneath, check_id, select_destination, select_finished}` | `archive` (93), `remove` (54), `prune` (28) |
| `_fsync` 1104, `_remove_quietly` 1112, `archive_item` 1197, `_apply` 1269, `_undo` 1368 | `apply::{sync, remove_quietly}`, `archive::{archive_item, Placement::apply, Placement::undo}` | `archive` (93) |
| `_same_device` 1411, `_bad_archive` 1415, `_mismatch` 1552 | Device comparison in `remove::select`, RT2 `retention_archive::{bad_archive, mismatch}` | `remove` (54) |
| `_stopped` 1564, `_remove_tree` 1570, `_drop_container` 1629, `_restore` 1640 | `remove::{stopped, remove_tree, Deletion::walk, drop_container, restore}` | `remove` (54) |
| `_open_removing` 1667, `_judge_removal_archive` 1689, `_leftover_note` 1712, `_before_the_rename` 1721, `_has_leftover` 1727, `_add_leftover_note` 1743 | `remove::{open_removing, judge_removal_archive, note, has_leftover}` | `remove` (54) |
| `_select_removal` 1751, `remove_item` 1808, `_flow` 1864 | `remove::{select, remove_item, flow}` | `remove` (54) |
| `_seen_by_report` 1990, `_prune_select` 1999, `_unchanged` 2048, `_unexaminable` 2053, `_check_unchanged` 2061, `_stop_after` 2074, `_prune_delete` 2078, `prune_archives` 2106 | `prune::{seen_by_report, select, fingerprint, unexaminable, Preview::check_unchanged, stop_after, Preview::delete, prune_archives}` | `prune` (28) |
| `render_archive_text` 2223, `render_remove_text` 2241, `render_prune_text` 2260 | Same names in `apply_text` | `archive` (93), `remove` (54), `prune` (28) |
| `_parse` 2280 and `main` 2318 | `cli::{subcommand_parser, retention_command}` and `workflow-core-retention-cli` | `cli` (44), `exec` (7) |

## Reuse and fixtures

RT3 borrows RT1's report and review directory, shares its descriptor path
helpers and reuses RT2's walk, record, zstd, tar and comparison code. Directory
operations use standard library paths derived from the held directory handles.
Durability calls use `File::sync_all`, and the directory lock uses
`File::try_lock` and `File::unlock`. The shared argument parser now supports
a required positional and a required positional list. The index reader uses
the existing Python JSON bytes decoder with floating-point values projected
to null, since index membership uses string IDs, and with a key given twice in
one object as an error.

The fixtures use real filesystem trees and a pinned clock. The parity shim
and Python wrapper substitute only the fixture working-directory path in the
command streams. They pin archive bytes, the exact index line, and the final
tree after preview, apply and injected failures. Archive placement cases use
RT2's zstd process seam. Removal cases exercise the device comparison and the
rename error mapping through fixtures that inject EXDEV. The available
fixture trees use one device. The apply cases cover undo of both pre-existing
and newly created indexes and preserve the frozen engine's output after an
index size read fails. The review fixtures pin the destination under HOME for
`~//archives`, the distinct post-rename recovery text for a whole moved folder
and an existing leftover, and the original archive refusal after an undo
warning. An index path replaced by a directory forces the undo unlink to fail
while the remaining actions still remove the placed archive. Archive and
remove also refuse a real FIFO during the stat-only scan. The fixture checks
that the FIFO survives before removing it for the regular-file tree snapshot.

## Divergences

`rust/parity/defects/rt3.toml` extends four existing entries.

| Entry | Pin | Difference |
| --- | --- | --- |
| `DIV-LONE-SURROGATE` | `rt3-archive-index-surrogate` | The Rust JSON reader refuses a lone surrogate escape in an index object. |
| `DIV-NESTING` | `rt3-archive-index-nesting` | The Rust JSON reader applies its depth limit to index objects. |
| `DIV-NONUTF8-PATH-STR` | `rt3-archive-dry-raw-path` | The Rust JSON result spells the path byte using the crate's literal surrogate escape convention. |
| `DIV-NONUTF8-ARGV` | `rt3-exec-archive-help-nonutf8` | Rust refuses raw byte 0xff before parsing and exits 2. Python handles `archive --help` first and exits 0. |

## Evidence

RT3 replaces RT1's temporary refusal of archive, remove and prune with the
implemented commands. The RT1 unit test asserting that refusal was removed;
RT3's command cases exercise those paths instead.

Both live and recorded parity runs covered 226 RT3 cases: 222 PASS and four registered
DIVERGED. RT1 had 169 PASS and seven DIVERGED; RT2 had 110 PASS and two
DIVERGED. The inherited reader selection had 2,247 PASS and 66 DIVERGED.
Formatting, strict workspace Clippy, workspace tests, parity layout checks and
the coverage ledger were checked as described in the RT3b report.

`tools/rt3/arcs.py` recorded 893 of 969 frozen Python body lines and 552 of
714 branch arcs over the 219 fixture calls. The remaining arcs include rare
descriptor failures, combinations of filesystem errors and the RT1 report
body within the shared command function.

`tools/rt3/mutants.py` killed all 23 hand-written Rust mutations and verified
the original bytes were restored after each replacement. The mutations cover selection,
archive placement and rollback, leftover handling, restoration, and prune's
age, fingerprint and progress checks.

## Later slices

S2 can replay retention apply against matched scratch trees. A2f can call
these retention operations for the archive and prune steps and carry their
refusal codes and next steps into the step output. Release integration still
needs to route the installed workflow entry point to this implementation.
