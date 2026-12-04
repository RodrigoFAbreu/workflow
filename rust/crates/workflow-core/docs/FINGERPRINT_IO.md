# Fingerprint file IO (steps 2b-i and 2b-iii)

Two slices of `workflow_fingerprint.py`'s file IO that reaches no git: step 2b-i (bundle and feedback layout, markers, relocation, withdrawal; the first part of this page) and step 2b-iii (manifest readers and checks, the bundle identifiers; the last part, "Step 2b-iii").

## Step 2b-i: bundle and feedback layout, markers, relocation, withdrawal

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

## Step 2b-iii: manifest readers and checks, bundle identifiers

The 12 functions of `workflow_fingerprint.py` (Workflow 2.29.17, CPython 3.14) that read `MANIFEST.md`, the stage documents, a bundle directory or a bundle archive, and reach no git. Rust: `src/fingerprint_manifest.rs` (the functions), `src/pyfmt/gzip.rs` and `src/pyfmt/tarfile.rs` (what `compute_archived_bundle_id` reads with `tarfile`), `src/pyfmt/posixpath.rs` (`os.path` on bytes), `src/fingerprint.rs` (`bundle_entry` and `finish_bundle_id`, the two halves of the per-file work that `compute_bundle_id`'s walk needs one at a time), `src/fingerprint_ops.rs` (the shim ops, `fingerprint.<function>`), `rust/parity/adapters/parity_wrappers.py` (the `fp_*` wrappers). The Controller lane's slice 5f calls `compute_bundle_id`, `read_plan_stage_manifest_base_commit` and `read_plan_stage_manifest_protected_paths`.

| Python | line | Rust (`fingerprint_manifest::`) | cases (`fp-man-*`) |
|---|---|---|---|
| `read_manifest_generation_metadata` | 3846 | `read_manifest_generation_metadata` | `gen-meta-*` (41) |
| `assert_stage_completeness` | 3949 | `assert_stage_completeness` | `stage-*` (102) |
| `assert_test_results_consistent_with_plan_review_request` | 4014 | `assert_test_results_consistent_with_plan_review_request` | `test-results-*` (41) |
| `compute_bundle_id` | 4550 | `compute_bundle_id` | `bundle-id-*` (91) |
| `_read_manifest_binding_fields` | 4700 | `read_manifest_binding_fields` | `binding-fields-*` (34) |
| `_assert_manifest_binding_agrees` | 4718 | `assert_manifest_binding_agrees` | `binding-agrees-*` (21) |
| `read_manifest_identifiers` | 4750 | `read_manifest_identifiers` | `ids-*` (32) |
| `read_plan_stage_manifest_fields` | 4769 | `read_plan_stage_manifest_fields` | `plan-fields-*` (33) |
| `read_plan_stage_manifest_base_commit` | 4791 | `read_plan_stage_manifest_base_commit` | `base-commit-*` (11) |
| `read_plan_stage_manifest_protected_paths` | 4799 | `read_plan_stage_manifest_protected_paths` | `protected-*` (42) |
| `compute_archived_bundle_id` | 4820 | `compute_archived_bundle_id` | `archived-*` (187) |
| `assert_review_request_states_review_content_id` | 4838 | `assert_review_request_states_review_content_id` | `review-request-*` (31) |

666 function cases in all. `_collect_sections` is not called by any of the 12 (its callers, the two `CHANGES_SINCE_REVIEW.md` builders, print to stderr and take a git-backed section builder: step 2c), and `assert_local_generation_matches` and `_assert_strict_metadata_field` are git (2c).

Every Python branch has a case: absent file, a directory where a file is expected, a final or intermediate symlink (to a file, to a directory, dangling, a loop), an unreadable file and an unsearchable directory (`chmod`), non-UTF-8 text (`UnicodeDecodeError`), a BOM, CRLF and a bare CR (`read_text()` translates both), the line breaks `str.splitlines()` knows and a regular expression does not (U+000B, U+000C, U+001C to U+001E, U+0085, U+2028, U+2029), trailing and leading spaces, a missing, malformed, duplicated or out-of-order field, Unicode digits in a `\d+` capture, 4300 and 4301 digits (`int()`'s limit), integers beyond 64 bits, wrong JSON types for every argument (`stage`, the revisions, the work item id, the base commit, the generation head, the review content id: the exact repr or `str()` the message shows), and every refusal class with its text.

## Conventions this slice adds

- **No regex engine.** Each pattern is a line matcher: `re.MULTILINE`'s `^` and `$` are the ends of a line split at `\n` only (after `read_text()` no other `\n`-like break is left); `.` is any character, `\S` and `\d` are the Unicode classes of a `str` pattern; the search is leftmost, the first matching line wins. `PLAN_TITLE_REVISION_RE` is not line based (`(Revision N)` anywhere). `str.splitlines()` (`read_manifest_identifiers`, the protected paths) is `pyfmt::splitlines`.
- **`int(group)`** is `pyfmt::int_of_digits` (Unicode digits to ASCII, the 4300-digit `ValueError`); the message shows the raw digits, the comparison the integer. Revisions and ids that are not strings or integers compare as Python does: only an `int` or `bool` can equal an `int`, and a string never equals anything else.
- **`compute_bundle_id`** is one loop in Python's order: the walk is `sorted(rglob("*"))` by path parts, and each file is symlink-checked, read, normalised and checked before the next is looked at, so the first failing file decides the error (`bundle_entry` per file, then `finish_bundle_id`). The `manifest_content_override` replaces the read of `MANIFEST.md` (an unreadable manifest is not read). A directory that cannot be listed is skipped silently by the globber; a FIFO is `UnsupportedPathTypeError` (the cases make one at run time with the `after_mkfifo` wrapper and remove it again: the harness reads every file it snapshots).
- **`frozenset` results.** `read_plan_stage_manifest_protected_paths` returns a `frozenset` of `str`, which iterates in hash-seed order: the Rust function lists the entries in document order, each once (`DIV-HASH-SEED-ORDER`, the site is in its description), and the wrapper answers both sides sorted.
- **`tarfile.open(path)` and `extractall(filter="data")`** (`compute_archived_bundle_id`): see below.
- **Scratch directories.** `tempfile.TemporaryDirectory()` is the `TempRoot` seam (`make_dir("tmp")`); the wrapper patches `tempfile` so the name is `tmp00000001` under a directory it creates in the case's working directory and removes again, as `FixedRootTemp` does. A path in an error text is the run's own, which the declared `tmp-paths` normalizer replaces (`stdout:re:Error`): only the cases that print one declare it.

### `compute_archived_bundle_id`

Python's `tarfile.open(path)` (mode `r:*`) tries gzip, bzip2, lzma, zstd and then plain tar; each failure is a line of the final `ReadError("file could not be opened successfully:\n- method gz: ReadError('not a gzip file')...")`. The reader then runs `extractall(tmp, filter="data")` and the result is `compute_bundle_id(tmp / "current")`. The port is a faithful reader of what `tar -czf` writes and of the damage a hand edit can do:

- **gzip** (`pyfmt/gzip.rs`): an own inflater with zlib's error taxonomy and texts (`Error -3 while decompressing data: invalid block type`, `invalid stored block lengths`, `invalid distance too far back`, `too many length or distance symbols`, `invalid code lengths set`, ... and zlib's table rules: an incomplete code is accepted only for one code of length 1; a set with no code reads a code-length symbol as 0), the `_GzipReader` header (extra field, name, comment, header crc, unknown method), trailer (crc and size) and zero padding rules, concatenated members, and the **laziness**: Python reads as the caller asks, so a damaged trailer or tail is never seen by a reader that stops at the end-of-archive blocks (`GNU tar` pads to 10240 bytes). `Decoded` carries the bytes a reader gets and the failure it meets when it asks for more: a failure inside the deflate data loses the whole 128 KiB chunk `BufferedReader` asked for, a failure of the header, the trailer or an early end is met after all the bytes before it. Failures keep their class: `BadGzipFile` becomes `ReadError('not a gzip file')` only while the first header is read, `EOFError` passes through, `zlib.error` is `ReadError('zlib error: ...')` inside `TarFile.next()` and raw outside it.
- **tar** (`pyfmt/tarfile.rs`): `TarInfo._frombuf` (octal and base-256 numbers, both checksums, V7 directories, the ustar prefix), `_proc_gnulong` (long name and long link), `_proc_pax` (extended and global records: `path`, `linkpath`, `size`, the framing checks, non-UTF-8 values kept as bytes), `TarFile.next()` with its rules (a damaged header is `ReadError` at offset 0 and a silent end later, a header after a long name or pax header is `SubsequentHeaderError`, the seek past a member's data reports `unexpected end of data`), then the `data` filter (`_get_filtered_attrs`: the leading slashes stripped, `..` normalised, the target resolved with `os.path.realpath(strict=ALLOW_MISSING)` (`py_realpath_allow_missing`: a loop or a component that is not a directory raises), `OutsideDestinationError`, `SpecialFileError`, `AbsoluteLinkError`, `LinkOutsideDestinationError`, the permission and file-type rules) and `_extract_member` for regular files (`makefile`, `ReadError("unexpected end of data")`), directories, symbolic links (the unlink-then-symlink order, the fallback when it fails) and hard links (`os.link` of the resolved target after unlinking the link's own path, which is why a hard link to itself falls back; the fallback copies the earlier member named by the link, `LinkFallbackError` when the filter rejects it, `KeyError("linkname ... not found")` when there is none, an `ExtractError` that `errorlevel` 1 does not raise when the link itself failed). `chmod` is applied after every member except a symlink, so a hard link's mode lands on the shared inode.
- **Refused by name** (`DIV-TAR-SUBSET`, D-007, pinned by five cases): a bzip2, lzma or zstd stream, a GNU sparse member and a pax `GNU.sparse.*` record. None is written by the Workflow (`tar -czf`). Not reproduced and not pinned: an mtime beyond the platform `time_t` (Python raises `OverflowError` from `os.utime`), the final pass over directory attributes (it cannot fail a case: directory modes are `None` under the `data` filter), `chown` when the process is root, and the exact chunk at which a damaged deflate stream deeper than 128 KiB stops being readable when a seek, not a read, crosses it.
- **Non-UTF-8 names** (`DIV-NONUTF8-PATH-STR`, one case): a pax path that is not UTF-8 becomes a surrogate-escaped name in Python and the literal `\\udcXX` in the entry key in Rust, so the digest differs.

## Differences and notes

- `_validate_...`/`unreachable`: nothing new. The `DIV-LONE-SURROGATE`, `DIV-FLOAT` and `DIV-NESTING` entries apply to JSON only and no function of this slice reads JSON.
- **Stdlib exception classes** a case can show: `ReadError`, `BadGzipFile`, `EOFError`, `error` (`zlib.error`), `OutsideDestinationError`, `SpecialFileError`, `AbsoluteLinkError`, `LinkOutsideDestinationError`, `LinkFallbackError`, `KeyError` and the `OSError` family with Python's `[Errno N]` texts (the file name is the raw `os.path.join` text, not the `pathlib` one).
- `pyfmt/os.rs`'s `py_realpath` is unchanged for its callers; `py_realpath_allow_missing` shares its body (`realpath_impl`).
