# State file IO: locks, atomic publish, journals, claims and guards (slice 3d)

Reference: `scripts/workflow_state.py` of Workflow 2.29.17 on CPython 3.14 (D-002), line numbers below. The 37 functions the baseline classifies as "file IO without git" (`state_layers.json`, key `io`). Rust: `src/state_io.rs` (locks, state publish, `state_transaction`), `src/plan_guard.rs` (plan-approval guard, owner progress, journal), `src/claims_io.rs` (claims, observations, identity document, gap authorizations, feedback, gate evidence), `src/pyfmt/os.rs` and `src/pyfmt/dumps.rs` (Python `os`/`pathlib`/`json.dumps` behaviour), `src/state_io_ops.rs` (the parity shim op).

Conventions that hold for every function:

- **Paths.** `repo_root / path` is `pyfmt::os::py_join` (pathlib's normalisation: `.` and empty parts dropped), `Path.parent` is `py_parent`, `Path.name` is `py_name`; every message shows `str(Path)` (non-UTF-8 bytes as `\udcXX`), every filename inside an `OSError` text is `repr(str(path))`.
- **`OSError` texts.** `pyfmt::os::oserror` builds the errno subclass (`FileNotFoundError`, `PermissionError`, `FileExistsError`, `IsADirectoryError`, `NotADirectoryError`, `BlockingIOError`, ...) and `[Errno N] strerror: 'file' [-> 'file2']`. `os.link`, `os.rename` and `os.replace` name both paths; `flock` and `fsync` name none; a read error (`FileIO.read`) names none while an `open` error does; `fdopen` of a directory fails as `[Errno 21] Is a directory: <fd number>`.
- **`mkdir(parents=True, exist_ok=True)`** is CPython 3.14's algorithm (`mkdir_parents_exist_ok`): `os.mkdir`; on `FileNotFoundError` the parent first, then the path again without `parents`; on any other `OSError` it passes only if the path already is a directory (symlinks followed). A file in the way is `FileExistsError: [Errno 17] File exists: 'a'`, a file as an ancestor is `NotADirectoryError`.
- **Temp files.** `tempfile.mkstemp(dir=, prefix=, suffix=)` is `TempRoot::make_file` (the 4a seam): `0600`, `O_EXCL|O_NOFOLLOW`, name `prefix + 8 characters + suffix`, absolute path returned. CPython names the file it tried in a failed `mkstemp`; `temp::last_attempt()` (new in this slice, a thread-local the two implementations set) gives the same text. Parity cases replace Python's random names with a counter (`00000001`, ...) the way `FixedRootTemp` counts.
- **JSON bytes.** The state file: `json::canonical_state_bytes` (`indent=2, ensure_ascii=False`, insertion order, trailing newline; D-008). Journals, guards, claims, owner progress, the identity document and the gap authorizations: `json.dumps(obj, indent=2, sort_keys=True) + "\n"` with the default `ensure_ascii=True` (`pyfmt::dumps::dumps_indent2_sorted`: sorted, then the D-008 writer, then every character outside `0x20..0x7e` as `\uXXXX`, DEL included). Observation ids hash `json.dumps(d, sort_keys=True, separators=(",", ":"))` (`dumps_compact_sorted`). All writes are UTF-8 (the Python text-mode writes are ASCII or UTF-8 under `LC_ALL=C.UTF-8`).
- **JSON reads.** `pyjson::loads_bytes` (D-011); `json.loads(bytes)` failures keep their class: `UnicodeDecodeError`, `JSONDecodeError`, `ValueError` (digit limit). Each reader catches exactly the classes the Python `except` names.
- **Reading the state** is `state_reader::load_json`; **writing it** is `json::canonical_state_bytes`.
- **Process state** (`_state_lock_held`, `_held_primitives`, `_guard_holder_locks`) is one `static Mutex` registry, not thread-local, as in Python. `os.register_at_fork(_forget_inherited_guard_locks)` has no Rust counterpart: Rust code does not `fork`, and every descriptor is opened `O_CLOEXEC` (as `os.open` does), so no child process inherits a lock.
- **`flock`.** `std::fs::File::lock`, `lock_shared`, `try_lock` and `try_lock_shared` (stable since Rust 1.89; they call `flock(2)` on Linux). No `extern` block and no `libc` dependency was needed. A blocking call interrupted by a signal is retried (`EINTR`), as CPython does (PEP 475); contention on a `try_` call is reported as errno 11 (`BlockingIOError`). `LOCK_UN` is `File::unlock`. flock locks belong to the open file description, so Python and Rust processes on the same file exclude each other (tested in `tests/state_io_cross_language.rs`).
- **Context managers** become functions taking a closure; the lock is released on every exit (`Err`, panic) in the order of the Python `finally` blocks.

## Inventory

`Effects` lists the filesystem operations in order. `Cases` are parity case-id prefixes under `rust/parity/cases/` (all `kind: cli`, run through `cases/_sio/runner.py` and the shim op `stateio.script`).

| # | Python (line) | Rust | Effects | Cases |
|---|---|---|---|---|
| 1 | `_lock_guard_inode` (1851) | `plan_guard::lock_guard_inode` | `flock(LOCK_EX\|LOCK_NB)` on a staged inode; `OSError` becomes the named class: `cannot take the holder lock on the staged guard for {guard} ({exc}) -- publishing nothing` | through #6, #20 (`sio-guard-acquire-*`, `sio-claim-exclusive-lease*`); the contention text: unit test `the_staged_inode_lock_refuses_with_the_named_class` |
| 2 | `_guard_held_by_another_process` (1861) | `plan_guard::guard_held_by_another_process` | own lease: `False`; `open(O_RDONLY\|O_NOFOLLOW)` (absent: `False`); `flock(LOCK_SH\|LOCK_NB)` (contention: `True`); close | `sio-guard-probe-*` (6), `sio-guard-acquire-leftover-own-dead-holder`; live holder: cross-language tests |
| 3 | `state_lock` (1902) | `state_io::state_lock` | reentrancy check; `mkdir(parents)`; `open(O_RDWR\|O_CREAT\|O_NOFOLLOW, 0600)`; key noted; `flock(LOCK_EX)` blocking; primitive `"2"`; body; `LOCK_UN`; close; key forgotten | `sio-state-lock-*` (10), `sio-sequence-lock-then-transaction`; cross-language tests |
| 4 | `_publish_state_file` (1966) | `state_io::publish_state_file` | `mkdir(parents)`; `mkstemp(".<name>-", ".tmp")`; serialise, write, flush, `fsync`; `os.replace`; on failure unlink the temp | `sio-publish-state-*` (5) |
| 5 | `state_transaction` (2036) | `state_io::state_transaction` | `state_lock`; `_load_json(path) or {}`; mutator; pin-ledger check; `before_publish`; publish; on failure `on_failure` (errors suppressed) | `sio-tx-*` (20), `sio-sequence-lock-then-transaction` |
| 6 | `_publish_plan_approval_guard` (3661) | `plan_guard::publish_plan_approval_guard` | `mkdir(parents)`; `mkstemp(".plan-approval-guard-", ".tmp")`; write, flush, `fsync`; #1; `os.link(tmp, guard)`; keep the descriptor as the lease's holder lock (or close it); unlink the temp; primitive `"1"` | `sio-guard-publish-*` (3), `sio-guard-acquire-*` |
| 7 | `_plan_approval_guard_lock` (3687) | `plan_guard::plan_approval_guard_lock` | `mkdir(parents)`; `open(O_RDWR\|O_CREAT, 0600)` (no `O_NOFOLLOW`); `flock(LOCK_EX)`; primitive `"7"`; close | `sio-guard-acquire-guardlock-unreadable`, `-runtime-unwritable`, every acquire and release case |
| 8 | `acquire_plan_approval_guard` (3707) | `plan_guard::acquire_plan_approval_guard` | classify the step; mint the lease id (seam `IdSource`); #7 around #9 | `sio-guard-acquire-*` (27) |
| 9 | `_acquire_plan_approval_guard_locked` (3768) | private `acquire_locked` | #6; on `FileExistsError` read the guard and the journal, decide (superseded epoch, takeover guard, own leftover with the #2 probe, takeover role), `_release_..._locked`, #6 again | `sio-guard-acquire-*` |
| 10 | `release_plan_approval_guard` (3894) | `plan_guard::release_plan_approval_guard` | #7 around compare-and-delete (`unlink`), then always drop the holder lock and primitive `"1"` | `sio-guard-release-*` (7), `sio-guard-acquire-own-lease-reclaimed` |
| 11 | `_advance_plan_approval_owner_progress` (3935) | `plan_guard::advance_plan_approval_owner_progress` | read the previous record; `mkdir(parents)`; `mkstemp(".plan-approval-owner-", ".tmp")`; write, flush, `fsync`; `os.replace`; on failure unlink the temp | `sio-progress-*` (5), `sio-guarded-*` |
| 12 | `plan_approval_guarded_mutation` (3975) | `plan_guard::plan_approval_guarded_mutation` | acquire; assert the journal owner; body; #11; release in `finally` (a failing release replaces an earlier failure) | `sio-guarded-*` (5) |
| 13 | `_replace_plan_approval_journal` (4191) | `plan_guard::replace_plan_approval_journal` | serialise; `mkstemp(".plan-approval-journal-", ".tmp")` (no `mkdir`); write, flush, `fsync`; `os.replace`; `fsync` the directory; unlink the temp | `sio-journal-*` (4) |
| 14 | `identity_document_lock` (5459) | `claims_io::identity_document_lock` | `mkdir(parents)`; `open(O_RDWR\|O_CREAT\|O_NOFOLLOW, 0600)`; `flock(LOCK_EX)`; primitive `"3"`; close | `sio-identity-lock-*` (3) |
| 15 | `_publish_worktree_identity` (5498) | `claims_io::publish_worktree_identity` | like #4 with sorted ASCII JSON | `sio-identity-publish-*` (3) |
| 16 | `_read_claim_bytes` (5976) | `claims_io::read_claim_bytes` | `lstat` parent and path (symlink refused); `open(O_RDONLY\|O_NOFOLLOW)`; `fdopen` + `read` | `sio-claim-read-*` (9) |
| 17 | `describe_unreadable_record` (6042) | `claims_io::describe_unreadable_record` | `lstat`; `readlink`; `open(O_RDONLY\|O_NOFOLLOW)` probe | `sio-describe-*` (9) |
| 18 | `_stage_claim_payload` (6160) | `claims_io::stage_claim_payload` | serialise; two symlink checks; `mkdir(parents)`; `mkstemp(".claim-", ".tmp")`; write, flush, `fsync`; `OSError` becomes `CheckpointOwnershipUnavailableError` | `sio-claim-stage-*` (6) |
| 19 | `_publish_claim_replacing` (6199) | `claims_io::publish_claim_replacing` | #18; `os.rename(tmp, path)`; on failure unlink the temp | `sio-claim-replacing-*` (5) |
| 20 | `_publish_claim_exclusive` (6216) | `claims_io::publish_claim_exclusive` | #18 (keeping the descriptor with a lease); #1; `os.link`; keep or close the descriptor; unlink the temp | `sio-claim-exclusive-*` (6) |
| 21 | `_guard_observation_id` (7026) | `claims_io::guard_observation_id` | #16, else #17 and the domain-tagged id | `sio-guard-observation-*` (6) |
| 22 | `local_identity_observation` (7198) | `claims_io::local_identity_observation` | #16; `json.loads`; `validate_worktree_identity` | `sio-identity-obs-*` (21) |
| 23 | `_stage_identity_gap_authorization_payload` (9854) | `claims_io::stage_identity_gap_authorization_payload` | like #18 with `.gap-`, error class `IdentityGapAuthorizationUnavailableError` | `sio-gap-stage-*` (3) |
| 24 | `_publish_identity_gap_authorization_exclusive` (9872) | `claims_io::publish_identity_gap_authorization_exclusive` | #23; `os.link`; unlink the temp | `sio-gap-exclusive-*` (3) |
| 25 | `_read_identity_gap_authorization` (9889) | `claims_io::read_identity_gap_authorization` | two symlink checks; `open(O_RDONLY\|O_NOFOLLOW)`; `fdopen` + `read`; `json.loads` | `sio-gap-read-*` (11) |
| 26 | `_remove_pinned_worktree` (12908) | `claims_io::remove_pinned_worktree` | `shutil.rmtree(ignore_errors=True)` | `sio-rmtree-*` (7) |
| 27 | `_write_review_feedback_atomically` (18453) | `claims_io::write_review_feedback_atomically` | like #4 for text | `sio-feedback-*` (5) |
| 28 | `_store_manual_verdict` (18470) | `claims_io::store_manual_verdict` | `read_text`; equal text is a no-op; ownership assertion; #27 | Rust unit test only (see "Not ported") |
| 29 | `_record_gate_evidence` (21576) | `claims_io::record_gate_evidence` | `state_transaction` around a writer | `sio-gate-evidence-*` (2) |

## Not ported in this slice (8 of the 37)

`ingest_manual_review_verdict` (18541), `_ingest_two_stage_manual_verdict` (18649), `_ingest_feedback_only_verdict` (18702), `record_functional_evidence` (21588), `record_pr_fact` (21596), `query_and_store_pr_fact` (21605), `assert_human_acceptance_pr_approved` (21780) and `begin_pr_review` (21976). Their file IO is one `state_lock` or `state_transaction` call (ported, #3 and #5) around callees that belong to other slices and modules: `workflow_gate_policy` (`ingest_functional_evidence`, `ingest_pr_facts`, `store_workflow_pr_fact`, `reopen_candidate`, ...), `workflow_forge`, `workflow_fingerprint` (`resolve_bundle_dir`, `compute_bundle_id`, `assert_*`), and the pure transitions and validators of 3b/3c (`record_manual_plan_review`, `reopen_work_item`, `parse_manual_verdict`, ...), none of which exists in Rust yet. They are ported with those callees; the transaction shape they need is `state_transaction` with `before_publish` and `on_failure` (the two-stage ingest) or `state_lock` (the feedback-only ingest). `_store_manual_verdict` is ported with its two `workflow_fingerprint` calls (`resolve_feedback_dir`, `assert_feedback_not_owned_by_other_work_item`) as parameters; it has no parity case because the Python side needs a work item with a resolvable feedback directory.

Helpers the 37 call that the baseline classifies `pure` (slice 3c) are private ports here, with the Python text, so the slice stands alone and no 3c merge is needed first: `read_plan_approval_guard` (3636), `read_plan_approval_journal` (3352), `assert_plan_approval_journal_owner` (3408), `read_plan_approval_owner_progress` (3909), `plan_approval_step_class` (3622), `_release_plan_approval_guard_locked` (3860), `_assert_technical_review_block_pins_monotonic` (1990), `_assert_not_symlink` (5959), `observation_id`, `unreadable_observation_id`, `validate_worktree_identity` (19672), `_live_holder_message`. The 3c slice may re-export them; the signatures are small and the cases pin their behaviour.

## Crash safety

All atomic publishes mirror the Python operation order, so a crash (SIGKILL, power loss) at any step leaves the same observable state:

| Publish | Before the final step | The final step | After |
|---|---|---|---|
| state file (#4), identity document (#15), owner progress (#11), feedback (#27) | the old target (or none) plus `.<name>-XXXXXXXX.tmp`; the temp is fsynced before the rename, so a rename never exposes unwritten data | `rename(tmp, target)`, atomic | the new file; no directory `fsync` (the rename may roll back after a power loss, the old file then stays) |
| journal replace (#13) | the old journal plus a temp | `rename`, then `fsync(dir)` | the new journal, durable |
| guard (#6), claim exclusive (#20), gap authorization (#24) | a temp file (guard: also locked); the name is absent | `link(tmp, name)`: complete content and create-if-absent in one step | the temp name is unlinked afterwards; a crash between link and unlink leaves a second name for the same inode, never a torn target |
| claim replace (#19) | the old claim in force | `rename`, never leaves the name absent | the new claim |

A failed publish unlinks its temp file (a failed write in `_stage_claim_payload` and `_stage_identity_gap_authorization_payload` leaves it, as the Python does). A crashed lock holder holds nothing: the kernel drops `flock` with the descriptor, so a leftover guard whose holder died probes as not held and is reclaimed.

## Python oddities reproduced

- `state_transaction` hands the mutator the very dict the pin check later compares against, so a mutator that edits in place and returns the same object passes the check trivially (`sio-tx-pin-inplace-passes`). The Rust mutator takes `&mut Value` for the same reason.
- `_load_json(path) or {}`: a falsy state (`null`, `0`, `""`, `[]`, `false`) is read as `{}`.
- A mutator that returns a list is published as is; the pin check then fails with `AttributeError: 'list' object has no attribute 'get'`.
- `os.fdopen` of a directory fails with `Is a directory: <fd number>` (the descriptor, not the path): `_read_claim_bytes` and `_read_identity_gap_authorization` show it (`3`).
- `_read_claim_bytes` is also used for the identity document, so a symlinked `.ai-review/runtime` reads as `claims directory ... is a symbolic link`.
- `_stage_claim_payload` and `_stage_identity_gap_authorization_payload` leak their temp file when the write fails after `mkstemp`.
- `schema_version != 1` accepts `true` (`True == 1`).
- `shutil.rmtree(ignore_errors=True)` leaves a symlink and a regular file alone but removes a symlink inside the tree without following it, and keeps going after an unremovable entry.
- `validate_worktree_identity` calls `set(entry)`: a list entry `["path", "sha256"]` passes, a string entry reports `unexpected keys: 'path'`, an int entry is `TypeError: 'int' object is not iterable`, a nested list is `TypeError: cannot use 'list' as a set element (unhashable type: 'list')` (3.14 wording).
- The set `set(prev_work_items) | set(new_work_items)` in the pin check iterates in hash order, which changes with `PYTHONHASHSEED` in every process: **Python is itself nondeterministic, Rust uses pre-state order** (pre-state ids first, then new ones). It only shows when two work items break the rule in one write. Register entry `DIV-PIN-LEDGER-ORDER` (D-007); no case, since none can be recorded.

## Differences (none outside D-007)

- A float in a state passed to `publish_state_file` or `state_transaction` is written by Python and refused by the D-008 writer (`ValueError`, DIV-FLOAT); an integer of more than 4300 digits is refused by both. Not reachable through Workflow commands.
- A non-UTF-8 symlink target in `describe_unreadable_record` is shown lossily (a lone surrogate cannot be held in a JSON value).
- `mkstemp` failure texts name the file the attempt tried; with the system temp root that is a random name in both implementations, so only the fixed-name seams can be compared byte for byte (the parity cases do).
