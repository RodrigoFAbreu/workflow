# Slice RT2: retention tar writer and archive verification

Reference: frozen `workflow_retention.py` from Workflow 2.29.22. The writer uses PAX format, `tar_writer.rs` and shared `tar_header.rs`. `retention_archive.rs` and its `walk` and `process` modules port the retention functions; `retention_rt2_ops.rs` supplies parity operations. The process seam runs external zstd (version 1.6.0 in the evidence run); compression uses `-q -T1 -c` and decompression `-dc`. The existing tar reader gains a forward-only stream path.

| Python (line) | Rust | Case prefix (count) |
| --- | --- | --- |
| `_Hashing` (719) | `Hashing` | `hashing` (3) |
| `_tarinfo` (738) | `walk::tarinfo` | `header` (15) |
| `_pack` (753) | `pack` | `pack` (14) |
| `_expected_name` (797), `_comparable` (801) | `expected_name`, `comparable` | `verify` (25), `comparable` (1) |
| `_reap` (807), `_stderr_of` (821), `_stderr_of_dead` (853) | `process::Process`, `stderr_text` | `stderr` (4), `pack_to` (8) |
| `_pack_to` (828) | `pack_to` | `pack_to` (8) |
| `_verify` (858) | `verify` | `verify` (25) |
| `_bad_archive` (1415), `_archive_table` (1420) | `bad_archive`, `archive_table` | `archive_table` (24) |
| `_hash_folder` (1478) | `hash_folder` | `hash_folder` (11) |
| `_differences` (1519), `_incomplete_note` (1547), `_mismatch` (1552) | `differences`, `incomplete_note`, `mismatch` | `differences` (9) |

114 cases cover tar bytes, names, metadata, refusal paths, zstd pipes, verification and comparison. The verification and table cases include an octal field with an underscore after its prefix; a bounded verification case exercises a refusal while a zstd descendant holds stderr open. `DIV-TAR-SUBSET` is extended to two sparse archive cases; the existing reader does not support those formats. The pre-refactor and final reader both/check runs each covered 2,322 cases: 2,255 PASS and 67 existing DIVERGED, with no re-recording.

`tools/rt2/arcs.py` recorded 251/269 retention body lines and 157/200 branch arcs from cases; 22 fault probes raised this to 269/269 lines and 174/200 arcs. The remaining arcs include exception, context-manager and synthetic annotation paths; tarfile writer coverage with probes was 159/175 lines and 70/94 arcs. RT3 must add archive/remove/prune orchestration, selection, apply, undo, index, notes and CLI commands.

The 22 hand-written mutants in `tools/rt2/mutants.py` were all killed by their targeted cases. They predate the fix-round items (stderr detach, `abort()` flush, octal prefix, ascii_replace, directory trailing slash) and do not cover them; those rest on their parity cases. `mutants.py` rewrites tracked source in place, so run it on a scratch copy. The tests exercise the shared reader and writer, not a separate tar dependency.

RT2 `both` and `check`: 112 PASS and 2 DIVERGED each. The parity layout tests and `rust/coverage/ledger.py --check` pass.

Refusal messages and recovery instructions retain filesystem bytes. The pack, hash-folder, verify and archive-table raw-refusal cases compare message bytes directly with the frozen oracle, and an archive-table case compares the recovery instruction with a non-UTF-8 item name.

The stderr reader thread of `pack_to` is detached and lives until the zstd descendant process exits and closes its stderr. That is harmless in the parity shim, which exits soon after; RT3's long-lived CLI should keep it in mind.
