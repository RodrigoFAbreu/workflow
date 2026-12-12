# Slice FG1: the manifest writers, the closing check and the finalizers

Reference: `scripts/workflow_fingerprint.py` of Workflow 2.29.22 on CPython 3.14, plan row 5 of the
step 7 Phase 0 plan. Rust: `src/fingerprint_finalize.rs` (the functions),
`src/fingerprint_from_pin.rs` (the pin-sourced plan-stage id the pinned writer branch needs),
`src/fingerprint_fg1_ops.rs` (the shim ops, `fg1.<function>`). Python wrappers:
`rust/parity/adapters/wrappers/fg1.py`. Tools: `rust/parity/tools/fg1/` (`gen_cases.py` writes the
cases, `arcs.py` measures their Python branch coverage, `mutants.py` runs the hand-written Rust
mutants). Everything earlier steps ported is reused, never re-ported: the manifest readers and
`compute_bundle_id` (2b-iii), the pin, staging, promotion and discard (2b-ii), the withdrawal and the
marker (2b-i), the plan-stage resolver and the commit-source ids (2c-alpha, 2c-beta), the worktree
ids (2c-gamma), the tar reader (2b-iii's `compute_archived_bundle_id`).

## Functions

| Python | line | Rust (`fingerprint_finalize::`) | cases (`fg1-*`) |
|---|---|---|---|
| `write_manifest_with_verified_identifiers` | 4862 | `write_manifest_with_verified_identifiers` | `wm-*` (140) |
| `write_manifest_with_verified_identifiers_for_work_item` | 4998 | same name | `wfwi-*` (50) |
| `write_manifest_with_verified_identifiers_implementation_stage` | 5162 | same name | `wmi-*` (56) |
| `write_manifest_with_verified_identifiers_implementation_stage_for_work_item` | 5254 | same name | `wmifwi-*` (36) |
| `_closing_bundle_generation_check` | 2852 | `closing_bundle_generation_check` | `close-*` (76) |
| `finalize_bundle_generation` | 2947 | same name | `fin-*` (25) |
| `finalize_staged_plan_bundle_generation` | 3173 | same name | `staged-*` (37) |
| `_consumed_plan_review_content_ids_of` | 3240 | `consumed_plan_review_content_ids_of` | `consumed-*` (55) |

475 function cases in all. `render_manifest_md` (4615) is ported for the writer as
`render_plan_manifest`, over the values a loaded declaration holds (the existing
`fingerprint::render_manifest_md` takes `str` pairs only).

`_snapshot_pin`, `compute_review_content_manifest_plan_stage_from_pin` and
`compute_review_content_id_plan_stage_from_pin` (2661, 2678, 2694) are slice FG2's to case (plan row
6). The pinned branch of the plan-stage writer calls the last one, so it is ported here, in a file of
its own (`fingerprint_from_pin.rs`), and reached by FG1's cases through the writer only
(`wm-pin-*`, `wfwi-pin-*`, `wfwi-staged-*`). When FG2 lands, one copy stays.

## What the cases drive

The seams are git (the 4a `GitRunner`), the file system, the scratch directory of the closing check
(`tempfile.TemporaryDirectory()`, the `TempRoot` seam), the quarantine name of a withdrawal
(`uuid.uuid4().hex`, the `IdSource` seam) and the temporary manifest's name (`os.getpid()`, the `pid`
argument). In the cases:

- The repository is the harness's `repo` fixture: a base commit `v0`, a commit with the plan
  documents, the declaration and the state, and a commit adding the implementation's `src/a.py`.
  The bundle, the archive, the pins, the markers and the staging areas are untracked files under
  `.ai-review/`, which the declaration excludes by prefix.
- The bundles the closing-check and finalizer cases start from are made by the frozen writer: the
  generator builds the fixture in a scratch directory with the harness's builder and environment,
  runs the plan-stage and implementation-stage writers there, and takes the written bundle and a
  `tar -czf`-shaped archive of it (GNU format, mtime 0). A case whose stated `review_content_id`
  must be the one the writer computes for its very arguments (`probe=True` in the generator) reads
  it from the writer's own refusal of a wrong statement.
- `current_worktree_root_and_head` answers the root `/parity/worktree` on both sides (its git calls
  still run): the run's directory is temporary and `worktree_root:` is hashed into `bundle_id`. The
  wrapper patches the function; the op rewrites the output of `git rev-parse --show-toplevel`.
- `os.getpid()` is 4242 (the temporary manifest is `.MANIFEST.md.tmp-4242`), the scratch directory
  is `.fg1-tmp/tmp00000001` (made and removed again), the quarantine is
  `current.rejected-00000000000000000000000000000001`.
- `race` (a keyword of every op and wrapper) lists setup steps run once, just before the writer reads
  the root and `HEAD`: between the first `review_content_id` and its recompute. The wrapper runs them
  from a patched `current_worktree_root_and_head`, the op before the first
  `git rev-parse --show-toplevel`. `race-*` cases change a protected file, add an unclassified one,
  change a bundle file (the bundle is hashed after the race, so the write succeeds with it), and
  replace the implementation `HEAD` commit (`git replace`).
- Crash windows of the write: the temporary file cannot be written (a read-only bundle directory, a
  directory in its place), the replace fails (`MANIFEST.md` is a directory: the temporary file is
  left behind, as Python leaves it), a stale temporary file is replaced. Of the finalizers: every
  step of a withdrawal that fails (remove the archive, remove `MANIFEST.md`, quarantine `current/`,
  write the marker), a promotion that fails at its first rename, a discard that fails, a marker that
  cannot be cleared after a successful check or promotion.
- Byte layout: every success case records the written `MANIFEST.md` (and the returned identifiers);
  the layout cases vary the revision (`True`, `0`, `None`, a list, a dict, a large integer), the
  justifications (`None`, numbers, lists, dicts, Unicode, newlines, a line that is itself a
  `bundle_id:` field, which makes the final text fail `MalformedBundleIdFieldError`), the key types
  and orders, the empty sections (`(none)` only for the prefixes of the plan stage and for every
  section of the implementation stage), and the implementation stage's optional header lines.

## Conventions this slice adds

- **Arguments of any type.** `base`, `head`, the plan revision, the implementation revision and the
  reviewed head are the decoded values a caller or a state entry holds (`f"{base}^{{commit}}"`,
  `str()` in the manifest). `work_item_type` of the implementation-stage writer is the state entry's
  value; it is validated where the id computation validates it, after both commits are resolved and
  the binding is checked (`wmi-type-bogus-after-binding`).
- **`dict.get(key)` with a decoded key** (`active_work_item_id` of any type): a dict that is not a
  dict raises the `AttributeError` of `.get` first, a list or dict key the `TypeError` of the lookup
  (`cannot use 'list' as a dict key ...`), any other key that is not a `str` is not found.
- **Outcomes** are lists of `(key, value)` in the order Python builds the dict; the shim answers an
  object.
- **`except Exception`** of the staged finalizer: every exception of the closing check becomes the
  `"<Class>: <message>"` text of a `failed` outcome, except a refusal of the port's JSON domain,
  which Python never raises and which propagates (fails closed): `fg1-staged-state-float-pinned-divergence`.
- **The consumed ids** are a `set`; the function lists them in first-seen order and the wrapper and
  the op answer them sorted.

## Python behaviour reproduced

- The plan-stage writer computes the first `review_content_id` at the resolved base and the
  recompute at the base as the caller gave it (`tests/fingerprint_fg1_calls.rs`); the pinned branch
  reads the pin only for the first id, so a pin that differs from the working tree is
  `ReviewContentIdNotIdempotentError` (`wm-pin-plan-differs-probed`).
- The binding check runs before the id computation validates the work item id and type
  (`wm-binding-checked-before-id`); the base is resolved before the binding is checked
  (`wm-base-unknown-before-binding`).
- `write_manifest_with_verified_identifiers_for_work_item` checks the four generation files before
  anything else, in sorted order, all of them named; it joins `work_item_id` into the path before
  validating it (`wfwi-traversal-id`, `wfwi-bad-id-*`). A staged generation checks the live
  `current/MANIFEST.md`'s binding and then, in the writer, the staging bundle's own.
- `finalize_bundle_generation` withdraws the item's own bundle (`withdraw_bundle` resolves it), not
  the directory it was given (`fin-withdraw-resolves-own-bundle`, `fin-withdraw-flat-layout`).
- `_closing_bundle_generation_check` returns no recorded id before it reads the archive; a missing
  `current/` in the archive is `MissingRequiredBundleFileError: ['MANIFEST.md']`; only
  `PlanStageDocumentStaleError`, `TestResultsStaleError` and `StageCompletenessError` become the
  mismatch, every other error propagates (`close-plan-test-results-not-utf8`,
  `close-impl-summary-digits-over-limit`); a falsy state entry gives no revision, a truthy one that
  is not a dict raises.

## Differences and notes

- **`DIV-FLOAT`** (`defects/fg1.toml`, an `[[extend]]`): two pins, `fg1-consumed-state-float-pinned-divergence`
  and `fg1-staged-state-float-pinned-divergence`. The state reader refuses a float; the staged
  finalizer lets the refusal through instead of turning it into a `failed` outcome, so the staging
  area stays as it was. No other divergence.
- **Unreachable: `BundleIdNotIdempotentError`** (4975-4976 and 5237-5238). The two bundle identifiers
  are computed from the same directory walk with the placeholder text `P` and the final text `F` as
  `MANIFEST.md`. `F` is `P` with one line, `bundle_id: <64 hex>`, inserted after `stage:`, and no
  other change. `compute_bundle_id` strips the one `bundle_id:` line of `MANIFEST.md`
  (`_strip_manifest_self_reference`): when `P` holds no such line, both normalise to `P`; when `P`
  holds one (a header value or a justification with a newline), `F` holds two and the second
  computation raises `MalformedBundleIdFieldError` (`wm-excluded-reason-bundle-id-line`); when `P`
  holds two or more, the first computation raises it. Between the two walks the function runs no
  git and reads nothing, so the other files differ only if another process writes the bundle
  directory in that window. The check is ported; no case reaches it. The arc tool shows it as the
  only line of either writer no case runs.
- **The staged finalizer's `except Exception`** catches everything a case can raise in the check, so
  its exception-class test never fails; the `with` exit of the scratch directory never suppresses.
  These are the remaining one-way branch sites of `arcs.py`.
- `REQUIRED_GENERATION_FILES` is a constant of this file, in sorted order (Python sorts it at each
  use).

## Evidence

- 475 `fg1-*` cases: `both` and `check` give 473 PASS and 2 DIVERGED (the `DIV-FLOAT` pins), 0
  FAIL.
- `tools/fg1/arcs.py` (Python `sys.monitoring` over the 8 functions and the pin trio): every line of
  every function runs except the two unreachable raises above; every branch site is taken both ways
  except the idempotence checks, the `with` exit and the catch-all.
- `tools/fg1/mutants.py`: 28 hand-written mutants of the Rust port (the binding check, the pin
  branch, the header lines, the `(none)` marker, the recompute, the temporary name, the missing-file
  list, the staged binding, the validation order, the null entry, the closing check's pin, caught
  classes, active item, truthiness, scratch cleanup and three-way comparison, the withdrawal, the
  marker, the domain refusal, the failed-outcome text, the consumed ids, `core.fileMode`, the fixed
  root and the race): all 28 are killed by the `fg1-*` cases (from 1 to 128 cases each).
- Unit tests: `tests/fingerprint_fg1_calls.rs` (the writer's git call order, the temporary file left
  by a failed replace, the manifest text over declared values, the consumed ids' order).
