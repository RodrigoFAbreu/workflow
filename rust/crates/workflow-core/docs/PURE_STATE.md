# Pure state helpers (slices 3c-1 and 3c-2)

Slice 3c-1 is the first half of this page (34 functions); slice 3c-2 (38 more, for step 5e) is the section "Slice 3c-2" at the end.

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

- **Set iteration order.** `validate_registry_mapping_coverage` sorts `checkpoint_ids - owned`, and Python iterates a set in slot order. For ids that are only int, bool or `None` (seed-independent hashes) `pyfmt::setorder` emulates CPython 3.14's table exactly (eight slots, linear probes and perturbation, growth, `set_merge` presizing, and `set_difference`'s copy-and-discard strategy), so the `TypeError` of unorderable ids names the same pair. With a str among the ids Python's order changes with `PYTHONHASHSEED`: Rust uses insertion order (`DIV-HASH-SEED-ORDER`, no case; unit tests pin Rust's order).
- **`sorted()` / `list.sort`.** `pyfmt::ops::py_sort_by_key` is CPython 3.14's sort exactly below 64 keys: `count_run` with its equal-element runs and the binary insertion of the rest. From 64 keys on CPython merges runs with galloping, which is not ported: a merge sort gives the same order for orderable keys and may name a different pair in the `TypeError` of unorderable ones (`gap_observation_id` sorts commits; real commits are strings). Its own entry `DIV-LIST-SORT-GALLOP`, pinned for n = 64, 65 and 70.
- **Regex `re.IGNORECASE`** is reproduced for the one literal-token pattern: `_sre.unicode_tolower` on both sides plus `re._casefix._EXTRA_CASES` (generated from 3.14.10). An uncased pattern character is matched like a cased one (no observed difference).
- Floats and lone surrogates in a decoded document remain outside the parity domain (D-007, `DIV-FLOAT`, `DIV-LONE-SURROGATE`); no case contains one.
- **Register entries.** `DIV-HASH-SEED-ORDER` (str hash seed, convention shared with the Controller lane, D-005 and D-007) and `DIV-LIST-SORT-GALLOP` (n >= 64) are new (above). `DIV-FLOAT` and `DIV-LONE-SURROGATE` gained one to two `_parse_state_bytes` cases each (`NaN`/`Infinity`, an encoded surrogate). `DIV-JSON-ENCODING`, added earlier in this slice, is retired: since #251 `pyjson::loads_bytes` reads UTF-16/32 like `json.loads(bytes)` and its 12 cases pass on `expected/`; NUL-filled and short NUL inputs (`b"\x00"*100`, `b"\x00a"`, `b"\xff\xfe{"`) are pinned through `_parse_state_bytes`, `_journal_holds_token` and `_worktree_item_view`.
- **`pyfmt::os::py_join` fix.** A root base (`/`) produced `//x`; pathlib gives `/x`. Only `identity_document_lock_path("/")` and `plan_approval_journal_path("/")` showed it; the other callers pass a repository root that is never `/`.

## Verification

Cases: 1,628 `ps-*` function cases (every branch, each refusal with its class and text, wrong JSON types, boundaries, non-ASCII, the sort-order, set-order and read-error branches). Differential fuzz against CPython 3.14 (`rust-3c1-scratch/fuzz.py`, in-process Python against the shim, 20,000 inputs per family, 0 mismatches outside the two entries above): literals and digests, registry and config, confirmation (Unicode case folding), views and paths, text parsers, and a `sorts` family (mixed-type commit lists and int/bool/None checkpoint ids; 18,106 inputs below 64 keys, 0 mismatches).

---

# Slice 3c-2: the helpers step 5e needs first

Reference: `scripts/workflow_state.py` of Workflow 2.29.17 on CPython 3.14 (D-002). The 38 functions the Controller lane's step-5 inventory tags "(first needed here)" in slice 5e and that 3c-1 did not port. All are module-level functions (none is nested). Rust: `src/pure_state/{amendment,authorization,checkpoint,reconciliation,dispositions,file_digests}.rs`; new generic Python behaviour in `src/pyfmt/conv.rs` (`int(str)`, `base64.b64decode`, `x[key]` on a decoded value, the NUL-path `ValueError`) and `src/pyfmt/relit.rs` (`prefix_token_search`); parity shim ops in `src/pure_state_ops2.rs` (prefix `pure_state.`, dispatched from `pure_state_ops.rs`), cases `ps-<function>-*`, Python wrappers `ps_*` in `rust/parity/adapters/parity_wrappers.py`.

No function of the list existed in `plan_guard.rs`, `claims_io.rs`, `state_io.rs` or the fingerprint modules (grepped by name before porting). Nothing reaches git. Plain file IO (through `pyfmt::os`, no new IO layer): `_parse_reconciliation_table_working_tree`, `_read_json_from_working_tree`, `_reconciliation_evidence_by_item`, `_state_file_digest`, `_path_marker`, `_unrecorded_local_amendment` (through the 3c-1 `worktree_item_view`), `read_finding_dispositions`, `finding_dispositions_report`, `render_finding_dispositions` (two reads) and `write_finding_dispositions_record` (`mkdir -p`, `write_text`).

## Inventory

| Python (line) | Rust | Notes |
|---|---|---|
| `_history` (8064) | `amendment::history` | an `ItemView` (3c-1) or `None` |
| `_entry` (8068) | `amendment::entry` | `seq` is an `int`; a `bool` counts |
| `_shows_resolved` (8073) | `amendment::shows_resolved` | a `null` entry is not resolved |
| `_journal_tokens` (8093) | `amendment::journal_tokens` | the `*` unpack: `TypeError: Value after * must be an iterable` |
| `_canonical_json_bytes` (7914) | `amendment::canonical_json_bytes` | is `json::compact_sorted_bytes`, checked: `sort_keys`, `(",", ":")`, `ensure_ascii=False`, UTF-8 |
| `amendment_request_projection_sha256` (7918) | `amendment::amendment_request_projection_sha256` | |
| `amendment_resolution_projection_sha256` (7931) | `amendment::amendment_resolution_projection_sha256` | |
| `_witness_template` (8164) | `amendment::witness_template` | the `**fields` are a map; a `work_item_id` among them is Python's repeated-keyword `TypeError` |
| `_none_witness` (8172) | `amendment::none_witness` | |
| `_resolved_witness_from` (8271) | `amendment::resolved_witness_from` | `base` is a validated witness; any other value is what `dict(base)` makes of it |
| `_pinned_resolution` (9015) | `amendment::pinned_resolution` | `base64.b64decode` of the journal's pinned states (`conv::py_b64decode`) |
| `_unrecorded_local_amendment` (8917) | `amendment::unrecorded_local_amendment` | reads the state file (3c-1 `worktree_item_view`) |
| `amendment_witness_clear_literal` (8469), `amendment_resolution_clear_literal` (8473) | `amendment::amendment_*_clear_literal` | |
| `_identity_repair_clause` (7278) | `authorization::identity_repair_clause` | |
| `takeover_authorization_literal` (7353) | `authorization::takeover_authorization_literal` | |
| `abandoned_guard_recovery_authorization_literal` (7498) | `authorization::abandoned_guard_recovery_authorization_literal` | |
| `checkpoint_start_release_confirmation` (6586) | `authorization::checkpoint_start_release_confirmation` | |
| `validate_checkpoint_start_release_confirmation` (6597) | `authorization::validate_checkpoint_start_release_confirmation` | `re.IGNORECASE` search with the id-alphabet boundary before the sentence only: `relit::prefix_token_search` |
| `select_next_checkpoint` (5120) | `checkpoint::select_next_checkpoint` | returns the registry's own id value; `NoCheckpointReadyError` |
| `_split_markdown_table_row` (11999) | `reconciliation::split_markdown_table_row` | |
| `_expand_reconciliation_items_cell` (12025) | `reconciliation::expand_reconciliation_items_cell` | `int()` of Unicode digits and underscores, 4300-digit limit, 200-character error text (`conv::py_int_from_str`) |
| `_resolve_reconciliation_status` (12044), `_resolve_reconciliation_owner` (12057) | `reconciliation::resolve_reconciliation_{status,owner}` | |
| `_parse_reconciliation_table_text` (12085) | `reconciliation::parse_reconciliation_table_text` | the table is a `Vec` in insertion order; the shim writes the int keys in numeric order as `json.dumps(sort_keys=True)` does |
| `_parse_reconciliation_table_working_tree` (12140) | `reconciliation::parse_reconciliation_table_working_tree` | file read; the default plan path is `DEFAULT_PLAN_PATH` |
| `_read_json_from_working_tree` (12174) | `reconciliation::read_json_from_working_tree` | file read; `{}` for a missing file and for `JSONDecodeError` only |
| `_reconciliation_evidence_by_item` (12188) | `reconciliation::reconciliation_evidence_by_item` | `dict[int, str]` that keeps the first key object (`True` and `1` are one key) |
| `finding_dispositions_path` (16670), `finding_dispositions_record_path` (16674) | `dispositions::finding_dispositions_{path,record_path}` | `pathlib` joining (`py_join`) of `f"{id}-..."` |
| `_finding_disposition_problems` (16678) | `dispositions::finding_disposition_problems` | `_FINDING_LINK_RE` by hand (`$` before one final newline, `\S` is not `str.isspace`) |
| `read_finding_dispositions` (16696) | `dispositions::read_finding_dispositions` | file read; every `ValueError` (`JSONDecodeError`, `UnicodeDecodeError`, the digit limit) and `OSError` becomes `InvalidFindingDispositionsError` |
| `finding_dispositions_report` (16726) | `dispositions::finding_dispositions_report` | `state["work_items"][work_item_id]` through `conv::py_getitem` |
| `_table_cell` (16778) | `dispositions::table_cell` | `str(value)` of any value |
| `render_finding_dispositions` (16782) | `dispositions::render_finding_dispositions` | reads the dispositions file twice, as Python does |
| `write_finding_dispositions_record` (16806) | `dispositions::write_finding_dispositions_record` | returns the relative paths |
| `_state_file_digest` (20507), `_path_marker` (20557) | `file_digests::{state_file_digest, path_marker}` | a NUL in the path is `ValueError: embedded null byte`, not an `OSError` |

## Differences and notes

- **Python-exact helpers added to `pyfmt`** (new files, no change to `ops.rs`, `setorder.rs`, `os.rs`, `text.rs`): `py_int_from_str` (`int(str)`: `_PyUnicode_TransformDecimalAndSpaceToASCII`, one sign, single underscores, 4300 digits, the repr cut to 200 characters), `py_b64decode` (the 3.14 non-strict `binascii.a2b_base64`: every `=` and non-alphabet character is skipped, the data decodes as one stream, `Incorrect padding` unless the pads after the last data character complete the quad, found by differential fuzzing), `py_getitem`, `refuse_nul_path`, `PyInt`. `relit::prefix_token_search` is the lookbehind-only variant of the 3c-1 token search.
- **Iteration order.** No site of this slice puts a str set's iteration order into an output: `select_next_checkpoint` and the projections only test membership, `render_finding_dispositions` sorts the set difference. `DIV-HASH-SEED-ORDER` gained no site (its description says so).
- **`NoCheckpointReadyError.checkpoint_id`** is stored as `str(id)` (the error table holds the attribute as a string); the id is only ever a string in a registry that passes `validate_state`, and the attribute is not part of the frame text.
- **Item numbers** are `PyInt` (sign and decimal digits); a table key is never negative. An `Items` range of more than `MAX_RANGE_ITEMS` (5,000,000) items is `MemoryError` where CPython would build the list until it ran out of memory: `DIV-RECON-RANGE`, unit-tested, no case.
- **Floats and deep nesting.** `_read_json_from_working_tree` of a document with a float (`NaN`) and `_canonical_json_bytes` of a value nested over 127 levels follow the existing `DIV-FLOAT` and `DIV-NESTING` entries (one pinned case each).
- **Wrong types.** Arguments that an agent can edit (state, registry, dispositions, journal, witness, evidence, ledger and evidence files) raise CPython's own `AttributeError`, `TypeError`, `KeyError`, `IndexError` and `ValueError` texts. Arguments that only code builds (a table line, a status cell, the view of `_entry`) are typed: the shim refuses another type (exit 2) and no case uses one. `_resolved_witness_from(base)` accepts any `base` (`dict(base)`) except a list of pairs with a non-string key (`NotImplementedError`: no frame can show such a dict).

## Verification

Cases: 2,218 `ps-*` function cases for the 38 functions (every branch, each refusal with its class and text, the wrong-typed matrices of 15 JSON values per argument, boundaries, non-ASCII, file trees with chmod, symlinks, directories, NUL paths and bad UTF-8); 2 of them are pinned divergence cases (`DIV-FLOAT`: `NaN` in a working-tree JSON read; `DIV-NESTING`: the canonical writer at 128 levels). Differential fuzz against CPython 3.14 (`rust-3c2-scratch/fuzz.py`, in-process Python against the shim, 20,000 inputs per family, 17 families: text cells, table text, checkpoint selection, amendment projections and witnesses, authorization literals and the release sentence, disposition problems and paths, pinned resolutions with mutated base64, and ten file families run in a scratch directory per side with the resulting files compared; a second seed for nine of them): 0 mismatches. The fuzz found three differences that are fixed and now cases: the 3.14 base64 padding rule (an `=` never ends the stream), `dict(x)` of a non-iterable element (`object is not iterable`) and a `null` entry in `_shows_resolved`. An exhaustive sweep of `int()` over all 760 `Nd` code points, all 29 `isspace` code points and 3,000 sampled others (9,127 inputs) matches too. The one input class that differs is the huge item range (`DIV-RECON-RANGE`, above).
