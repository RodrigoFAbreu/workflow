# Fingerprint file IO: bundle and feedback layout, markers, relocation, withdrawal (step 2b-i)

Reference: `scripts/workflow_fingerprint.py` of Workflow 2.29.17 on CPython 3.14 (D-002), line numbers below. The 16 functions of the file that read or write files or the environment and reach no git. Rust: `src/fingerprint_io.rs` (the functions), `src/pyfmt/os.rs` and `src/pyfmt/shutil.rs` (the Python `os`, `pathlib` and `shutil` behaviours they use), `src/fingerprint_ops.rs` (the parity shim ops, `fingerprint.<function>`), `rust/parity/adapters/parity_wrappers.py` (the `fp_*` wrappers). Written like `STATE_IO.md`; the conventions there (pathlib normalisation through `py_join`, `OSError` texts through `pyfmt::os::oserror`, the `mkdir` algorithm, JSON only through `pyjson`) hold here too.

## Functions

| Python | line | Rust | cases (`fp-io-*`) |
|---|---|---|---|
| `literal_pathspec_env` | 723 | `literal_pathspec_env` | `pathspec-env-*` (7) |
| `_validate_repo_relative_file` | 930 | `validate_repo_relative_file` | `validate-file-*` (27) |
| `resolve_bundle_dir` | 2152 | `resolve_bundle_dir` | `bundle-dir-*` (49) |
| `_load_feedback_layout_work_items` | 2223 | `load_feedback_layout_work_items` | `load-work-items-*` (37) |
| `resolve_feedback_layout` | 2249 | `resolve_feedback_layout` | `feedback-layout-*` (41) |
| `resolve_feedback_dir` | 2287 | `resolve_feedback_dir` | `feedback-dir-{flat,scoped,legacy-scoped,bad-id}` |
| `ensure_feedback_dir` | 2304 | `ensure_feedback_dir` | `feedback-dir-ensure-*` |
| `resolve_feedback_path_contract` | 2316 | `resolve_feedback_path_contract` | `feedback-dir-contract-*` |
| `resolve_functional_review_consumed_marker_path` | 2334 | `resolve_functional_review_consumed_marker_path` | `feedback-dir-marker-*` |
| `_snapshot_directory_file_hashes` | 2403 | `snapshot_directory_file_hashes` | `snapshot-*` (25) |
| `verify_relocation_file_set_complete` | 2414 | `verify_relocation_file_set_complete` | `verify-reloc-*` (15) |
| `relocate_flat_bundle_to_scoped_layout` | 2439 | `relocate_flat_bundle_to_scoped_layout` | `relocate-*` (44) |
| `resolve_rejected_marker_path` | 2493 | `resolve_rejected_marker_path` | `rejected-path-*` (6) |
| `assert_bundle_not_rejected` | 2519 | `assert_bundle_not_rejected` | `not-rejected-*` (29) |
| `withdraw_bundle` | 2775 | `withdraw_bundle` | `withdraw-*` (34) |
| `clear_rejected_marker_if_present` | 2839 | `clear_rejected_marker_if_present` | `clear-rejected-*` (15) |

363 function cases in all (`feedback-dir-*` is 34, `snapshot-*` 25). Every Python branch has a case: absent, a directory where a file is expected, symlinks (final, intermediate, dangling, loop, to a directory, to outside), unreadable and unsearchable directories and files (`chmod`), the flat, scoped and legacy-scoped layouts, every `feedback_layout` shape (absent, `scoped`, and twelve wrong values and types), an undecidable state file (symlink, directory, not UTF-8, invalid JSON, wrong top-level and `work_items` types, an integer over the digit limit), an incomplete relocation, a marker present, empty, blank, not UTF-8, unreadable, a directory, a loop, and a withdrawal that fails at each of its three steps.

## Conventions this slice adds

- **Python predicates.** `Path.is_dir()`, `is_file()`, `is_symlink()` and `exists()` swallow every `OSError` (a loop, a permission error, a file in the middle of the path are all `False`): `pyfmt::os::py_is_dir`, `py_is_file`, `py_is_symlink`, `py_exists`. `assert_bundle_not_rejected` is the one caller that must tell absence from failure, so it calls `os.stat` and keeps the errno.
- **`repr(OSError)`.** `PermissionError(13, 'Permission denied')`: the errno and `strerror` only, never the filename (`pyfmt::os::oserror_repr`). `withdraw_bundle` and `assert_bundle_not_rejected` put it in their messages and in the failure marker.
- **`Path.resolve()`.** `os.path.realpath(strict=False)`, CPython 3.14's algorithm (`pyfmt::os::py_realpath`): component-wise `lstat`/`readlink`, an error or a link loop leaves the component as it is, `..` applies to the resolved prefix.
- **`Path.rglob("*")` and `sorted()`.** The globber lists every entry below the directory, links included but never followed into, and skips a directory it cannot list without an error (`py_rglob_star`). `sorted()` of `Path`s orders by the tuple of components, not by the string (`a/z` before `a.b`): `py_path_sort_key`. This decides which unreadable file `_snapshot_directory_file_hashes` fails on first.
- **`Path.read_text()` / `write_text()`.** Strict UTF-8, universal newlines on read; `0o666` less the umask, symlinks followed, on write; an open error names the path, a write error does not (`read_text`, `write_text`).
- **`shutil.move`.** `os.rename` first. A failed rename (a read-only parent or source directory) falls back to `copytree(symlinks=True)` with `copy2` and then `rmtree`; an existing destination directory makes the source nest inside it (`pyfmt::shutil::move_path`, also `rmtree` and the `copytree` error aggregation). `rmtree` names the directory it failed in, not the child (`err.filename = path` of the walk step); `shutil.Error` is a `WorkflowError::stdlib` class and its text is the list of `(src, dst, why)` tuples.
- **Work item ids.** `validate_work_item_id` runs first in every function, so the shim ops hand a non-string id to it and answer its `InvalidWorkItemIdError`; the Rust functions take `&str`. A `stage` that is not a string is refused by `unknown_bundle_stage` or, unhashable, `TypeError: cannot use 'list' as a set element (unhashable type: 'list')`, after the id.
- **`uuid.uuid4().hex`.** `withdraw_bundle` takes an `IdSource` (D-005): `SystemIds` in production, `SequenceIds` in the shim and, patched into `fp.uuid`, in the Python wrapper, so the quarantine name is `current.rejected-0000...01` on both sides.
- **Empty directories.** An input tree cannot hold one (git), so the `after_mkdir` wrapper and op create the listed directories and then run the named function; it only prepares the tree.

## Python oddities reproduced

- `resolve_bundle_dir` decides the layout from the item's root directory, not from `current/`; a withdrawn item stays scoped, so the marker path does not move mid-withdrawal.
- `resolve_feedback_layout` treats a `null` entry as no entry, a `null` `feedback_layout` as an unknown value, and a state file that is a symlink, a directory or unreadable as undecidable (`ENOENT` alone is "no state file": `docs` being a file is `NotADirectoryError`, so undecidable).
- `relocate_flat_bundle_to_scoped_layout` accepts an existing **empty** destination directory and then `shutil.move` nests the source inside it, so `current/current/...` is created and the verification fails with `BundleRelocationPartialMoveError`. Reproduced, not fixed.
- `assert_bundle_not_rejected` reads the marker as UTF-8: a marker that is not valid UTF-8 raises `UnicodeDecodeError` (it is a `ValueError`, not an `OSError`), while an unreadable one is shown as `<unreadable: PermissionError(13, 'Permission denied')>`.
- `withdraw_bundle` removes the archive and `MANIFEST.md` only when `exists()` (a dangling link is left); a failing step writes the failure marker and raises `BundleWithdrawalError`, but a failing marker write raises the raw `OSError`; the final `marker.unlink()` is strict.
- The `json.loads(bytes)` of the state file catches `ValueError` and `UnicodeDecodeError` alike, so an integer over 4300 digits is an undecidable state, not a raw `ValueError`.

## Differences and notes

No new divergence. The register's entries apply as everywhere the state is read through `pyjson` (D-011): a float, a lone surrogate escape or a document nested over 1000 levels in `WORKFLOW_STATE.json` is refused by the reader (`DIV-FLOAT`, `DIV-LONE-SURROGATE`, `DIV-NESTING`); no case reads one.

- **UTF-16 and UTF-32 state files.** `_load_feedback_layout_work_items` calls `json.loads(raw)` on bytes, so `pyjson::loads_bytes` (`json.detect_encoding`, then the UTF-8-sig, UTF-16 or UTF-32 decode with `surrogatepass`) reads them as Python does, and `LoadsBytesError::Codec` (`'utf-16-le' codec can't decode byte 0x7d in position 104: truncated data`) is caught like the UTF-8 error: an undecidable state. Cases: `load-work-items-utf16-*`, `utf32-*`, `zero-filled*` (a zero-filled file is detected as UTF-32 and fails as `Expecting value`), `ff-fe-*`, and two through `resolve_feedback_layout`. A lone surrogate in such a file is `DIV-LONE-SURROGATE` (case `git-checkpoint-entry-bytes-utf32-le-nobom-surrogate`, through `git.checkpoint_entry_at`). No other function of this step reads JSON bytes.
- **`copystat` extended attributes** (register entry `DIV-COPYTREE-METADATA`, no case: the harness cannot observe it). The copy fallback of `shutil.move` keeps content, mode and access/modification times, like `copystat`, but not extended attributes (no `libc`; the fallback is reached only when the rename fails, which on one filesystem means a read-only directory, and bundle files carry none). `st_flags` does not exist on Linux.
- **Copied symlinks keep "now" as their times** (register entry `DIV-COPYTREE-METADATA`). In the fallback, Python's `copystat(follow_symlinks=False)` copies a link's access and modification times; std has no no-follow `utime` (`File::set_times` follows the link and `libc` is not a dependency), so the recreated link keeps the time of its creation. Only the fallback path reaches it and nothing reads a link's times.
- **Non-UTF-8 names.** Snapshot keys are the code points of Python's surrogate-escaped `str` (`Snapshot`, `str_units`), so `sorted()` order and `repr` match (`missing=['a', '\udcff']`); `py_path_sort_key` already used the same code points, so its only caller (the snapshot read order) was right. The shim's JSON output of such a name is the `DIV-NONUTF8-PATH-STR` area; no parity case carries a raw-byte name, a unit test pins the text.
- **Unreachable.** The "resolves outside the repository root" branch of `_validate_repo_relative_file` needs a path with no symlink component that still resolves outside the resolved root, which only a mount can make; it is ported and not exercised. `shutil.Error` "Destination path already exists" and "Cannot move a directory into itself" are ported and unit-tested only (the callers guard both).
- **`_hash_object`** (line 762, `git hash-object -- <path>`, stripped; `check=True`, text) is ported in `git_fingerprint.rs` through the 4a `GitRunner` seam as `hash_object`, shim op `git.fingerprint_hash_object`, cases `git-hash-object-path-*` (text, nested, empty, binary, CRLF, space, dash, non-ASCII, untracked, modified worktree, absent, directory, outside the repository, empty path, not a repository). A non-UTF-8 file name cannot be carried by the `repo` fixture (JSON paths). The slice 5b caller `_working_tree_diverges_from_commit` uses it.
- **Not in this step.** `assert_functional_review_not_already_consumed` and `mark_functional_review_consumed`, the two callers of `_hash_object`, stay in 2c. The 16 functions above call no git.

## Evidence

- 379 `fp-io-*` function cases (363 for the layout, markers, relocation and withdrawal, 16 more for UTF-16/32 and zero-filled state files) and 15 `git-hash-object-path-*` cases, all `PASS` in `both`; one divergence case, `git-checkpoint-entry-bytes-utf32-le-nobom-surrogate` (`DIV-LONE-SURROGATE`). A full `parity.py both rust/parity/cases`: 15 DIVERGED, 1830 PASS, 2 SKIP, 0 FAIL (before this step: 12 DIVERGED, 1426 PASS, 2 SKIP, 0 FAIL).
- A bounded differential (20,000 random layouts and file states over the 16 functions, Python in process against the shim, comparing the frame and the resulting tree with modes) found no difference; the same differential with a one-word mutation of a message found it in 14 of 3000 inputs.
- Unit tests: `pyfmt::os`, `pyfmt::shutil` (the fallback, `rmtree` including the errno-less `OSError` of a symlink, `_basename`, the error aggregation) and `fingerprint_io`. Path assertions that pin text compare `as_os_str()` bytes, because `Path ==` ignores `//`.
- `py_realpath` returns the `FileNotFoundError` of `os.getcwd()` for a relative path when the working directory is gone (no case: a harness run cannot delete its own cwd).
