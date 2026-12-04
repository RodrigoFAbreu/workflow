# Pure state helpers (slice 3c-1)

Reference: `scripts/workflow_state.py` of Workflow 2.29.17 on CPython 3.14 (D-002); line numbers below. The 34 functions that steps 5c (28) and 5d (6) call and that the baseline classifies as pure. Rust: `src/pure_state/` (one module per mechanism), generic Python behaviour in `src/pyfmt/ops.rs` (`x.get`, `x[k]`, `iter`, set and dict hashing, `<` and `sorted()` on decoded JSON values, with CPython's exact `AttributeError`/`TypeError`/`KeyError` texts, D-011) and `src/pyfmt/relit.rs` (the `re.IGNORECASE` token pattern), parity shim ops in `src/pure_state_ops.rs` (prefix `pure_state.`), cases `ps-<function>-*` under `rust/parity/cases/`, Python wrappers `ps_*` in `rust/parity/adapters/parity_wrappers.py`.

Nothing here was already ported: `_primitive_held` (state_io.rs) is not in scope, and no function of the list existed in `plan_guard.rs`, `claims_io.rs` or `state_io.rs` (`plan_guard::release_authorization_literal` is the plan-approval literal, a different function). No visibility change to those modules was needed; `state_io::{loads_raw, sha256_hex}` (already `pub(crate)`) are reused.

## Inventory

| Python (line) | Rust | Notes |
|---|---|---|
| `_ambiguous_trailer_recovery_hint` (2122) | `literals::ambiguous_trailer_recovery_hint` | |
| `_build_verifier_driver` (13281) | `verifier::build_verifier_driver` | `str(Path)` and `repr` through `py_path_str` / `py_repr_str` |
| `_bundle_generation_record_role` (15432) | `bundle_generation::bundle_generation_record_role` | `set(trailers)`: dict keys, list items, str characters |
| `_census_module_names` (13248) | `verifier::census_module_names` | |
| `_close_plan_approval_owner_progress` (3968) | `paths::close_plan_approval_owner_progress` | `unlink(missing_ok=True)` (file IO, no git) |
| `_git_blob_sha1` (12650) | `verifier::git_blob_sha1` | own SHA-1 (no new dependency) |
| `_item_view` (8020) | `views::item_view` | returns `ItemView` |
| `_journal_holds_token` (8078) | `views::journal_holds_token` | reads the journal through `plan_guard::read_plan_approval_journal` (file read) |
| `_module_candidate_paths` (13159) | `verifier::module_candidate_paths` | |
| `_parse_review_subject_declarations` (11936) | `verifier::parse_review_subject_declarations` | regex done per line, no `re` |
| `_parse_state_bytes` (8010) | `views::parse_state_bytes` | `pyjson` through `state_io::loads_raw` |
| `_parse_state_writer_declarations` (11710) | `verifier::parse_state_writer_declarations` | |
| `_plain_command_state` (20445) | `views::plain_command_state` | file read through `state_reader::load_json` |
| `_require_state_revision_step` (19036) | `views::require_state_revision_step` | the `error` class is a workflow class name |
| `_validate_claim` (6006) | `views::validate_claim` | |
| `_worktree_item_view` (8053) | `views::worktree_item_view` | file read |
| `bundle_generation_recovered_role_legal_committed_phases` (15167) | `bundle_generation::..._legal_committed_phases` | fixed-order slice (a `frozenset` in Python; the op sorts) |
| `bundle_generation_target_phase` (15135) | `bundle_generation::bundle_generation_target_phase` | |
| `close_plan_approval_journal` (3400) | `paths::close_plan_approval_journal` | `unlink(missing_ok=True)` |
| `default_config` (10326) | `config::default_config` | |
| `gap_observation_id` (9771) | `literals::gap_observation_id` | the authorization digest; sort follows CPython's comparison order up to 64 entries |
| `identity_document_lock_path` (5454) | `paths::identity_document_lock_path` | |
| `identity_reference_gap_authorization_literal` (9796) | `literals::identity_reference_gap_authorization_literal` | |
| `ledger_status_path_for_work_item` (12153) | `paths::ledger_status_path_for_work_item` | |
| `plan_approval_journal_path` (3197) | `paths::plan_approval_journal_path` | |
| `validate_config` (10334) | `config::validate_config` | |
| `validate_user_only_confirmation` (14381) | `confirmation::validate_user_only_confirmation` | regex semantics in `pyfmt::relit` |
| `wf8c_evidence_path_for_work_item` (12162) | `paths::wf8c_evidence_path_for_work_item` | |
| `_validate_witness` (8176) | `views::validate_witness` | evidence `witness_path` kept |
| `claim_reference` (6579) | `literals::claim_reference` | |
| `guard_clearance_authorization_literal` (7021) | `literals::guard_clearance_authorization_literal` | |
| `guard_release_authorization_literal` (7367) | `literals::guard_release_authorization_literal` | |
| `validate_registry_mapping_coverage` (10446) | `registry::validate_registry_mapping_coverage` | |
| `validate_registry_topological_order` (10430) | `registry::validate_registry_topological_order` | |

Five of them touch the filesystem (the AST pass did not follow it as IO because the callees are ported helpers): `_close_plan_approval_owner_progress`, `close_plan_approval_journal` (unlink), `_journal_holds_token`, `_worktree_item_view`, `_plain_command_state` (plain reads). None reaches git.

## Differences and notes (no register id needed)

- **Set iteration order.** Python iterates a `set` in hash order; `validate_registry_mapping_coverage` sorts the unowned ids (deterministic for one type), and `validate_registry_topological_order` never iterates. Where `sorted()` meets unorderable ids the Python `TypeError` text depends on hash order and `PYTHONHASHSEED`; Rust uses insertion order. Not reachable through Workflow commands.
- **`sorted()` with more than 64 mixed-type keys** (`gap_observation_id`, coverage): up to 64 entries Rust reproduces CPython's comparison order, so the `TypeError` names the same two types; beyond that a merge sort is used and only that error text can differ. All-string commit ids (every real input) are unaffected.
- **Regex `re.IGNORECASE`** is reproduced for the one literal-token pattern: `_sre.unicode_tolower` on both sides plus `re._casefix._EXTRA_CASES` (generated from 3.14.10). An uncased pattern character is matched like a cased one (no observed difference).
- Floats and lone surrogates in a decoded document remain outside the parity domain (D-007, `DIV-FLOAT`, `DIV-LONE-SURROGATE`); no case contains one.
- **Register entries added by this slice.** `DIV-JSON-ENCODING` (D-007, D-011): `_parse_state_bytes` and `_journal_holds_token` on UTF-16/UTF-32 bytes; `pyjson::loads_bytes` refuses them by name, Python decodes them (12 pinned cases). `DIV-UNORDERED-SORT` (D-007): the hash-order and over-64-key `sorted()` notes above; no case. Existing `DIV-FLOAT` and `DIV-LONE-SURROGATE` gained one to two `_parse_state_bytes` cases each (`NaN`/`Infinity`, an encoded surrogate).
- **`pyfmt::os::py_join` fix.** A root base (`/`) produced `//x`; pathlib gives `/x`. Only `identity_document_lock_path("/")` and `plan_approval_journal_path("/")` showed it; the other callers pass a repository root that is never `/`.

## Verification

Cases: 1,430 `ps-*` function cases (every branch, each refusal with its class and text, wrong JSON types, boundaries, non-ASCII). Differential fuzz against CPython 3.14 (`rust-3c1-scratch/fuzz.py`, in-process Python against the shim, 20,000 inputs per family, seeds 7 and 11, 0 mismatches outside `DIV-UNORDERED-SORT`): literals and digests, registry and config, confirmation (Unicode case folding), views and paths, text parsers (declarations, state bytes, blob SHA-1).
