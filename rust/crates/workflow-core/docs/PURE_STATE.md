# Pure state helpers (slices 3c-1, 3c-2, 3c-3, 3c-4a, GP-1, 3c-4b, 5i, 5j, 5k and 5m)

Slice 3c-1 is the first half of this page (34 functions); slice 3c-2 (38 more, for step 5e) is the section "Slice 3c-2"; slice 3c-3 (36 functions of the review-round, manual-verdict and review-stage group, for step 5g) is the section "Slice 3c-3". Slice 3c-4a is the section "Slice 3c-4a". The pure half of `workflow_gate_policy.py` (slice GP-1, 46 functions) is the section "Gate policy (GP-1)"; slice 3c-4b is the last section, "Slice 3c-4b".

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

---

# Slice 3b: `validate_state` and its closure

Reference: `scripts/workflow_state.py` of Workflow 2.29.17 on CPython 3.14 (D-002). The 20 functions of the "3b-scope set" of the Controller lane's step-5 inventory: `validate_state`, the write-time and harness backstop that has no production caller, and everything it calls inside the module. Rust: `src/pure_state/{validate_leaf,validate_ledgers,validate_item,validate_state,validate_gate}.rs`; parity shim ops in `src/pure_state_ops3.rs` (prefix `pure_state.`, dispatched from `pure_state_ops2`), cases `ps-<function>-*`, one Python wrapper `ps_validate_state` in `rust/parity/adapters/parity_wrappers.py` (a `repo_root` string becomes a `Path`).

Three of the functions are called by step 5g and are `pub` with the arguments Python takes (decoded JSON values): `validate_work_item_kind` (`route_work_item`), `describe_malformed_review_content_manifest_shape` (`_resolve_one_obligation`), `acceptance_satisfaction_errors` (`apply_acceptance_satisfaction`).

Every validator reproduces Python's exact error text and order for hand-edited state (D-011): which check runs first, which runs after an earlier one passes, and the raw `AttributeError`, `TypeError` and `KeyError` of a wrong JSON type. Reused, not re-ported: `fingerprint::{validate_work_item_id, validate_work_item_type}`, `git_fingerprint::validate_plan_stage_metadata_path` (with `fingerprint_io::validate_repo_relative_file` under it), `pyfmt::ops` (`py_get`, `py_items`, `py_iter`, `py_subscript`, `py_key`, `PySet`, `PyDict`, `py_contains_str`), `pyfmt::{py_eq, py_repr_value, py_str_value, py_strip, py_truthy}`, `pyfmt::os::{read_text, py_join}`, `pyjson::loads`, and the constants of `constants.rs` / `fingerprint_constants.rs` (generated tables).

## Inventory

| Python (line) | Rust | Notes |
|---|---|---|
| `validate_work_item_kind` (227) | `validate_leaf::validate_work_item_kind` | `pub`, step 5g |
| `_normalize_plan_review_stage_key` (13898), `_normalize_implementation_review_stage_key` (13980) | `validate_leaf::normalize_*_stage_key` | any JSON value; a `str` result is a `#str` frame |
| `normalize_plan_review_stages` (13910), `normalize_implementation_review_stages` (13991) | `validate_leaf::normalize_*_stages` | one shared `normalize_stages`; the result keeps insertion order; a duplicate compares with Python `==` (`True == 1`) |
| `validate_policy_satisfied_confirmation` (14475) | `validate_leaf::validate_policy_satisfied_confirmation` | the digest goes through `str()` |
| `_describe_malformed_review_content_manifest_shape` (14548) | `validate_leaf::describe_malformed_review_content_manifest_shape` | `pub`, step 5g |
| `validate_approval_record` (14582) | `validate_leaf::validate_approval_record` | `stage` and the three frozenset tests hash their operand (`TypeError: cannot use 'list' as a set element ...`) |
| `_validate_ledger_entry_audit` (16484) | `validate_leaf::validate_ledger_entry_audit` | `key in entry` on any type (`py_contains_str`); `^[0-9a-f]{64}$` with `re.match` accepts one trailing newline |
| `optional_findings_errors` (16613) | `validate_ledgers::optional_findings_errors` | infallible; the key regex `$` accepts one trailing newline (that key then fails the digest comparison); the text limit counts code points |
| `acceptance_satisfaction_errors` (21647) | `validate_ledgers::acceptance_satisfaction_errors` | `pub`, step 5g; infallible |
| `reopenings_errors` (21821) | `validate_ledgers::reopenings_errors` | raises where Python raises: `set(reopened_for)` of a non-iterable or an unhashable element, and `from_phase not in REOPENABLE_PHASES` of an unhashable value |
| `_validate_plan_review_stages` (19260), `_validate_implementation_review_stages` (19288) | `validate_item::validate_*_review_stages` | one shared tail (`check_stages`); `work_item['work_item_id']` is read eagerly where Python's f-string reads it |
| `_validate_technical_review_block_pins` (19328) | `validate_item::validate_technical_review_block_pins` | `seen` is a `PySet` (an unhashable `bundle_id` raises) |
| `_validate_plan_review_binding` (17124) | `validate_item::validate_plan_review_binding` | `_id_ok` uses `re.match` (a trailing newline passes), the consumed-id list uses `fullmatch` |
| `_validate_consumed_plan_review_content_ids` (17218) | `validate_item::validate_consumed_plan_review_content_ids` | "sorted, duplicate-free" is strictly increasing |
| `_validate_gate_policy_state_fields` (20832) | `validate_item::validate_gate_policy_state_fields` | calls the gate-policy seam (below) |
| `_validate_work_item` (19358) | `validate_item::validate_work_item` | the order of the 14 checks is Python's; calls the gate-policy seam for `gate_evidence` |
| `validate_state` (19445) | `validate_state::validate_state` | returns `wferr::Error` (git and file errors); `registry` and `repo_root` are optional |

## What reaches the file system and git

Only `validate_state` with `repo_root`: for every work item with a non-null `registry_path` it calls `_validate_plan_stage_metadata_path(repo_root, "registry_path", path, at_commit=None)` (the grammar, a symlink or missing-file check, and one `git --literal-pathspecs ls-files --error-unmatch -- <path>` through the `GitRunner` seam), then `repo_root / path` is read with `Path.read_text` and `json.loads`. A non-`str` `registry_path` is the grammar's `AttributeError: '<type>' object has no attribute 'startswith'`; an `InvalidPlanStageMetadataPathError` becomes `MissingRegistryForPlanRevisionMirrorCheckError`; an `OSError` of the read is that error too ("does not exist or is unreadable"); a `UnicodeDecodeError`, a `ValueError` (digit limit) and every other git error propagate raw. No other function of the slice touches either. The shim runs the real `git` for this op only.

## The gate-policy seam (D-015)

Three symbols of `workflow_gate_policy` are called: `gate_evidence_errors` (`_validate_work_item`, when the item has a `gate_evidence` key), and `adoption_record_errors` and `floor_record_errors` (`_validate_gate_policy_state_fields`, when the state has `gate_policy_adoption` or `gate_policy_floor`). The validators take a `validate_gate::GatePolicyChecks`; slice GP-1 (below, "Gate policy (GP-1)") implements it natively in `gate_policy::GatePolicy`, which the shim and the tests use. Before GP-1 a `NotPorted` stand-in answered `NotImplementedError`, so `validate_state` over a real state (63 of 66 items in workflow's own state carry `gate_evidence`) could not run; that gap is closed, and the slice's end-to-end cases (`ps-validate-state-gp1-*`, `ps-validate-work-item-gp1-*`, `ps-validate-gate-policy-state-fields-gp1-*`) run the native checks. `review_audit::ReviewGatePolicy` is native too for `gate_mode` and `reviewer_family`, and since slice GP-2 for `effective_policy` (`GatePolicy` now holds the caller's `&dyn GitRunner`; `docs/GIT_INVOCATION.md`, "Gate policy (GP-2)"). The three constants this slice once copied (`SOURCE_WORKFLOW_GH`, `CAUSES`, `REOPENABLE_PHASES`) now come from the generated `gate_policy_constants.rs`.

## Differences and notes (no register id needed)

- **Iteration order.** No output of the slice depends on a str-set order: key sets are compared for equality, the error lists sort their keys (`sorted(set(record) ^ FIELDS)`), `reopened_for` is only tested for membership, and `depends_on_by_id` is a dict looked up by key. `DIV-HASH-SEED-ORDER` gained no site.
- **`in` on a frozenset, set or dict hashes its operand**, so an unhashable value raises CPython 3.14's `TypeError` with the `set element` or `dict key` wording (probed: both).
- **Floats.** A registry file read by `validate_state(repo_root=...)` goes through the Rust reader, which refuses a float: `DIV-FLOAT` gained three pinning cases (`ps-validate-state-repo-json-nan`, `-json-float-revision`, `-json-float-anywhere`: any float in a registry file `validate_state` reads) and `DIV-LONE-SURROGATE` one (`ps-validate-state-repo-json-lone-surrogate`). Nothing else of the slice reads a float; no case argument contains one.
- **`implementation` normalisation never collides** (the key map is the identity and dict keys are unique), so its conflict branch is unreachable in Python and is ported for fidelity only.
- The shim op of `validate_state` takes `repo_root` as a string; a case uses `"."` with a `repo` fixture.

## Verification

Cases: 1,135 `ps-*` function cases for the 20 functions (the first set had 4,420 and was trimmed to keep the corpus affordable: one case per function, arc set and exact output text, at most three per output template, every boundary case and all git-backed cases kept; the Python tracer's 695 line-to-line arcs of the 20 functions were identical before and after, but arc coverage alone was not enough: the independent review of PR #287 found 12 of 49 mutants killed only by dropped cases, so 27 cases were restored and 12 added, guided by mutation testing. The reviewer's mutant runner is `runs-workflow/rev-287-scratch/mut.py` with `mutants.json` and `mutants2.json` (50 mutants); against the kept set only `r17_rcid` survives, an equivalent mutant: a `review_content_id` key needs no special case in `normalize_stages`, because the normaliser is the identity on it and dict keys cannot collide) (every Python branch and arc, each refusal with its class and text, the wrong-typed matrices of 15 JSON values per field, boundaries, non-ASCII, the trailing-newline regex quirks, the order of the checks, and 69 git-backed `validate_state(repo_root=".")` cases with committed, staged, untracked, deleted, unreadable, directory, bad-UTF-8 and invalid-JSON registry files); 4 of them are pinned divergence cases (`DIV-FLOAT`: a float in a registry file, anywhere in it, and as its `plan_revision`; `DIV-LONE-SURROGATE`: a lone-surrogate escape in a registry file). Line coverage of the 20 Python functions over the non-fixture cases was measured with a tracer: every statement is hit except the gate-policy branches (not ported), the implementation key collision (unreachable) and the `repo_root` block (covered by the fixture cases).

Differential fuzz against CPython 3.14 (`rust-3b-scratch/fuzz.py`, in-process Python against the shim, 20,000 inputs per family and seed, seeds 1 to 3 for four families and 1 to 2 for the fifth, 14 runs and 280,000 inputs): `leaf` (kind, key normalisers, stage normalisation, policy confirmation, manifest shape, approval records, ledger audit), `ledgers` (the three error-list validators), `item` (the six per-item checks and `_validate_work_item`), `state` (`validate_state` with and without a registry) and `staterepo` (`validate_state` over a scratch git repository of registry files: valid, wrong id, wrong revision, not JSON, empty, truncated, BOM, bad UTF-8, a float, untracked, symlink, directory, missing, absolute, `..`, empty and non-string paths). 0 mismatches; the 1,422 `staterepo` inputs that read the float registry file (`DIV-FLOAT`) are counted apart.

---

# Slice 3c-3: the review-round and manual-verdict helpers step 5g needs

Reference: `scripts/workflow_state.py` of Workflow 2.29.17 on CPython 3.14 (D-002). The 36 functions of the review-round / manual-verdict / review-stage group that the Controller lane's step-5 slice 5g needs and no earlier slice ported, plus five private helpers they call (`_join_advisories`, `_record_optional_findings`, `merge_optional_findings`, `_consumed_plan_review_content_ids`, `_registry_plan_revision_or_none`). All are module-level functions. Rust: `src/pure_state/{review_counts,review_stages,review_bundles,review_audit,manual_verdict}.rs`; parity shim ops in `src/pure_state_ops4.rs` (prefix `pure_state.`, dispatched from `pure_state_ops2` ahead of `pure_state_ops3`); cases `ps-<function>-*`; Python wrappers `ps3_*` in `rust/parity/adapters/parity_wrappers.py` (they convert `repo_root` to a `Path`, patch the seams, and answer the in-place writers' work item).

Each name was grepped (and its de-underscored form) in `workflow-core` before porting: none existed. Reused, not re-ported: from slice 3b `validate_leaf::{normalize_plan_review_stages, normalize_implementation_review_stages, normalize_plan_review_stage_key, in_frozenset, get, keys_are, repr_sorted}` and `validate_item::{validate_plan_review_stages, validate_implementation_review_stages, validate_plan_review_binding, validate_consumed_plan_review_content_ids}`; from the fingerprint layer `feedback::{parse_review_feedback_header, feedback_header_block, parse_optional_findings, parse_feedback_reviewer_model, assert_manual_feedback_names_work_item}`, `fingerprint_io::{resolve_bundle_dir, resolve_feedback_dir, assert_bundle_not_rejected}`, `fingerprint_manifest::{compute_bundle_id, compute_archived_bundle_id, read_plan_stage_manifest_fields}`, `fingerprint_git::{assert_local_generation_matches, resolve_plan_stage_metadata, load_implementation_stage_classification}`, `fingerprint_staging::{record_stage_baseline, remove_stage_baseline}`, `fingerprint::artifacts_path_for_work_item`, and `state_reader::load_json`. No visibility change to any existing module was needed.

## Inventory

| Python (line) | Rust | Notes |
|---|---|---|
| `initial_review_round_counts` (16537) | `review_counts::initial_review_round_counts` | an unhashable version is `TypeError` (`in` a `frozenset`) |
| `_is_count` (16554), `_stage_counts_well_formed` (16558), `review_round_counts_errors` (16565) | `review_counts::{is_count, stage_counts_well_formed, review_round_counts_errors}` | `bool` is not a count; the error texts carry `type(value).__name__` |
| `validate_review_round_counts` (2.29.19: 16583) | `review_counts::validate_review_round_counts` | ported with step 6, slice P3 (`protocol-p3-validate-review-round-counts-*`): its only caller is the protocol's `verify`; `state.get("work_items") or {}`, items that are not objects are skipped, the first item with a problem raises `InvalidReviewRoundCountsError` |
| `_count_review_round` (16595) | `review_counts::count_review_round` | mutates the work item in place; a well-formed pair only, big counts without overflow |
| `_ledger_entry` (16469) | `review_counts::ledger_entry` | key order is part of the state bytes (unit-tested); a `None` audit is the 2.7.0 entry |
| `_require_v2_1_plan_review` (16405), `_require_implementation_review_stage_version` (18118) | `review_stages::require_*` | the plan guard is a `frozenset` membership, the implementation guard an equality |
| `_stage_ledger_entries` (21411), `_local_approval_round` (18534) | `review_stages::{stage_ledger_entries, local_approval_round}` | `work_item.get(...) or {}` is Python truthiness; any stage but `"plan"` is the implementation stage |
| `check_manual_stage_bundle_id_advisory` (16934), `_plan_review_bundle_id_advisory` (17753) | `review_stages::*` | compared with Python `==` (`True == 1`) |
| `_plan_review_remedy_withdraw` (17067), `_not_plan_stage_message` (17079), `assert_plan_stage_non_ready_phase` (17089) | `review_stages::*` | an unhashable phase is `TypeError` at the allow-list test |
| `_plan_review_binding_record` (17184), `_write_consumed_plan_review_binding` (17276) | `review_stages::{plan_review_binding_record, write_consumed_plan_review_binding}` | the writer mutates in place; the history key is written only when non-empty |
| `_consumed_plan_review_content_ids` (17239) | `review_stages::consumed_plan_review_content_ids` | helper; has its own op |
| `merge_optional_findings` (16505), `_record_optional_findings` (16522) | `review_stages::{merge_optional_findings, record_optional_findings}` | helpers of the two writers; a hand-edited `optional_findings` ledger keeps CPython's `AttributeError`/`TypeError` texts |
| `validate_manual_plan_review_preconditions` (16877), `validate_manual_implementation_review_preconditions` (18208) | `review_stages::*` | `is not None` for the duplicate test, so `{}`, `0`, `""`, `false` count as recorded |
| `record_manual_plan_review` (16953), `record_manual_implementation_review` (18269) | `review_stages::*` (`ManualReview`) | deep copy, `BLOCK` returns the input state; `state_revision + 1` follows Python `+` (`str`, `list`, `None` are `TypeError`) |
| `_manual_verdict_row_is_two_stage` (18348), `select_manual_verdict_row` (18377) | `manual_verdict::*` | |
| `parse_manual_verdict` (18404), `require_manual_verdict_fields` (18416) | `manual_verdict::*` | `^Round:[ \t]*(.*?)[ \t]*$` by hand (a `\r` does not start a line); `int()` of the round through `conv::py_int_from_str` (4300-digit limit) |
| `_manual_verdict_bundle_advisory` (18483), `_join_advisories` (18489) | `manual_verdict::*` | |
| `_two_stage_manual_verdict_guards` (18494) | `manual_verdict::two_stage_manual_verdict_guards` (`GuardEnv`) | git through `assert_local_generation_matches`, files through the bundle readers |
| `_record_manual_stage_baseline` (18607) | `manual_verdict::record_manual_stage_baseline` | git through `resolve_plan_stage_metadata` and the classification loader; writes the baseline files; the warning goes to the `stderr` it is given |
| `read_review_feedback` (14171) | `review_bundles::read_review_feedback` | `FileNotFoundError` only is `None` |
| `compute_fresh_plan_review_content_id` (17518), `verify_plan_review_bundle` (17533), `verify_implementation_review_bundle` (18037) | `review_bundles::*` | `ReviewIo` carries the seam and the scratch root of the archive extraction |
| `plan_review_publication_status` (17624), `_registry_plan_revision_or_none` (17607) | `review_bundles::{plan_review_publication_status, registry_plan_revision_or_none}` | answers `PublicationStatus { fields, error }`: the private `_error` key is the `error` (and `[class, message]` in the shim's frame) |
| `assert_plan_review_bundle_bound` (17763) | `review_bundles::assert_plan_review_bundle_bound` | |
| `review_stage_gate_context` (21367), `review_stage_audit` (21384) | `review_audit::*` | the gate policy is a seam (below) |

## What reaches IO, git and the seams

- **File reads only** (no git): `read_review_feedback`, `compute_fresh_plan_review_content_id` (through the seam), `verify_plan_review_bundle` (manifest, bundle directory, archive extracted into a `TempRoot`, the `REJECTED` marker, the state file when none is given), `verify_implementation_review_bundle`, `plan_review_publication_status` (also the registry file), `assert_plan_review_bundle_bound`.
- **Git through already-ported functions**: `_two_stage_manual_verdict_guards` (`assert_local_generation_matches`) and `_record_manual_stage_baseline` (`resolve_plan_stage_metadata`, `load_implementation_stage_classification`; it also writes the baseline directory through `record_stage_baseline` / `remove_stage_baseline`). No unported git-layer function was needed *by those two*.
- **Two computations are taken through `review_bundles::ReviewContentSource`**: `workflow_fingerprint.compute_review_content_id_plan_stage_for_work_item` (the worktree plan-stage content id) and `workflow_state.approval_review_content_id(stage="implementation")` (a composition of ported functions that no slice listed). Step 2c-gamma ported the first and slice 3c-4a the second: `review_bundles::WorktreeContent { git }` answers both from the port (`approval::approval_review_content_id`), the stand-in `NotPorted` is gone, and the shim and the parity wrappers keep their canned answers for the bundle verifiers.
- **The gate policy (D-015)** is `review_audit::ReviewGatePolicy` (`effective_policy`, `gate_mode`). Its native implementation is `gate_policy::GatePolicy` (slice GP-1): `gate_mode` (and, since slice 3c-4a added it, `reviewer_family`) is ported, `effective_policy` reads the repository's history and file; it answered `NotImplementedError` until slice GP-2 made it native (`gate_policy_history::effective_policy` through the git runner `GatePolicy` holds, a fresh cache per call). `STAGE_GATE` comes from the generated `gate_policy_constants.rs`. The shim and the wrappers take the answers from a `seam` argument (`effective`, `mode`); without `mode` the native `gate_mode` answers on both sides (`ps-review-stage-gate-context-gp1-*`, `ps-review-stage-audit-gp1-*`).

## Differences and notes (no register id needed, except the one below)

- **`DIV-FLOAT` gained one site**: `plan_review_publication_status` reads the item's registry through `state_reader::load_json`, so a registry with `plan_revision: 1.5` or `NaN` is `CorruptJsonError: ... no valid plan_revision` in Python and the float refusal in Rust (two pinning cases, `*-registry-float-divergence` and `*-registry-nan-divergence`). The state file read when no state is given has the same site and no case of its own.
- **Typed arguments** (code-built, not hand-editable): `work_item_id`, `stage`, `role`, `now`, `action`, `current_review_content_id`, `feedback_role` and `feedback_review_content_id` are `&str`; `verdict_text` is a `str`; the verdict `fields` handed to the guards carry `str` for `reviewer_role` and `review_content_id` and `str` or `null` for `reviewed_bundle_id` (`NotImplementedError` otherwise); `_record_manual_stage_baseline` needs an `int` `state_revision` (always so after the writers' `+ 1`). The shim refuses another type; no case uses one. Hand-editable values are not typed: `reviewed_implementation_head` is written to `BASELINE.json` as it is (`StageBaseline` takes a `&Value`), and `_write_consumed_plan_review_binding`'s `review_content_id` is the raw `plan_approval.get("approved_review_content_id")` of `request_plan_amendment`: an `int` is kept (`[5]`), a list or dict is `TypeError` (unhashable); a mix of `str` and `int` ids reports the unorderable pair in Rust's insertion order (`DIV-HASH-SEED-ORDER`, no case). An empty `repo_root` is `.` in the shim, as `Path("")` is.
- **The `incomplete` branch of `verify_implementation_review_bundle`** (`MissingRequiredBundleFileError` after `MANIFEST.md` was seen as a file) cannot happen without a race and has no case; the Rust code is the literal translation. `raise AssertionError("unreachable")` of `_manual_verdict_row_is_two_stage` is likewise unreachable.
- **Key order of a state mutated in place** (insertion order: `plan_review_stages` keeps its slots, `optional_findings`, `consumed_plan_review_content_ids`, `plan_review_binding`, `last_transition` are appended): the frames are `sort_keys`, so Rust unit tests pin it (`review_stages::tests`, `review_counts::tests`).
- **Wrong types.** The state, work item, ledgers, registry, bundle and baseline files an agent can edit raise CPython's own exceptions (`AttributeError` for `.get`/`.items`/`.setdefault`/`.append` on the wrong type, `TypeError` for `x[k]`, `x in frozenset` of a list, `x + 1`, `iter(x)`, `KeyError`, `ValueError` for the 4300-digit `int()`); `True` equals `1` in every comparison.

## Verification

Cases: 761 `ps-*` function cases in `rust/parity/cases` (the full set before trimming was 1,156, committed first as `c541e868c` and `a2df4c4bf`; the kept set is the later trim commit). The kept set was chosen by arc: one case per (function, exact output, set of Python arcs) plus every boundary-value case (empty, `0`, `False`, `""`, `[]`, `True` against `1`, `null`, big integers, multibyte text, the 4300-digit limit and its neighbours), at most three non-boundary cases per output template and per arc set. A `sys.settrace` arc tracer over the Python side of every case (41 functions, 878 reachable arcs) shows the kept set reaches every arc the full set reaches; every statement of the 41 functions runs in the full set except the two unreachable ones above (and the one-line closures `_unverified`/`_row`, which the tracer counts under their own names). 61 Rust mutants (boundaries, falsy handling and `is None`, type checks, `and`/`or`, check order, `in` against a set, dedup, in-place against appended keys) are each killed by the full set and by the kept set; ten cases the first trim dropped were added back because only they killed a mutant.

Differential fuzz against CPython 3.14 (`rust-3c3-scratch/gen/fuzz.py`, in-process Python against the shim, 20,000 inputs per run): counts, ledgers, writers (two seeds), verdict, gate and audit (two seeds): 140,000 inputs, 0 mismatches. File and git families (`fuzz_io.py`, random trees run through `parity.py both`): `read_review_feedback` 5,000, the two bundle verifiers 5,000, publication status and the binding check 5,000, the guards 3,000, the baseline 1,500: 0 mismatches (45 guard cases fail as "stale normalizer": the fuzz declared a path normalizer for a refusal that an earlier guard preempted). The pure fuzz found one difference, in the test seam only (a `null` canned answer is "not canned"), fixed in the shim.



---

# Slice 3c-4a: the approval, registry, checkpoint and anchor helpers step 5g needs

Reference: `scripts/workflow_state.py` of Workflow 2.29.18 on CPython 3.14 (D-002). The 24 functions of the approval / registry / checkpoint / anchor group of the Controller lane's slice 5g that no earlier slice ported. Rust: `src/pure_state/{anchors,reconcile,plan_approval,approval,completion,defaults}.rs` plus additions to `amendment.rs` and `review_audit.rs`; parity shim ops in `src/pure_state_ops5.rs` (prefix `pure_state.`, dispatched from `pure_state_ops2` ahead of `pure_state_ops4`), Python wrappers `ps4_*` in `rust/parity/adapters/parity_wrappers.py`, cases `ps-<function>-*`.

Each name was grepped (and its de-underscored form) in `workflow-core` first. Already ported and reused, not re-ported: `_registry_plan_revision_or_none` (slice 3c-3, `review_bundles`), `select_next_checkpoint`, `validate_registry_topological_order`, `validate_approval_record`, `_describe_malformed_review_content_manifest_shape`, `validate_user_only_confirmation`, `initial_review_round_counts`, `review_stage_gate_context`, `_stage_ledger_entries`, `parse_feedback_reviewer_model`, and from the fingerprint layer `snapshot_commit`, `snapshot_worktree`, `load_implementation_stage_classification`, `compute_review_content_id_{plan,implementation}_stage_at_commit*`, `validate_plan_stage_metadata_path` and `artifacts_path_for_work_item`.

## Inventory

| Python (line) | Rust | Notes |
|---|---|---|
| `checkpoint_id_supports_anchor` (4558), `parse_checkpoint_anchor_spans` (4579), `checkpoint_content_hash` (4651) | `anchors::*` | `_CHECKPOINT_ANCHOR_RE` is matched by hand over code points (`\s`, `\d` are the `str` classes); spans are code-point offsets; `\Z` of the shape test is exact; a non-`str` id is `TypeError` (shape) or hashed (`spans.get`) |
| `validate_post_anchor_coverage` (4666), `_assert_post_registry_well_formed` (4705) | `anchors::*` | wrong-typed registries raise CPython's own exceptions (`in` of any container through `pyfmt::ops::py_in` / `py_contains_str`) |
| `reconcile_checkpoints_after_amendment` (5017) | `reconcile::*` | ids are any hashable (`PyDict`: `True` and `1` are one key); the outcome keys are `json.dumps`-coerced; `list.pop(k, None)` of a list map is `TypeError: pop expected at most 1 argument, got 2` |
| `apply_plan_approval` (14704) | `plan_approval::apply_plan_approval` | a modified copy; `amendment_history[-1]` of any truthy value (`KeyError: -1`, `AttributeError`, `TypeError`); `state_revision + 1` through `review_stages::py_plus_one` |
| `approval_review_content_id` (2423) | `approval::approval_review_content_id` | `&Value` stage, base, type and id; implementation order: declarations, id, type, base; completes `WorktreeContent::implementation_stage_id` |
| `verify_post_approval_manifest_match` (2548), `assert_committed_plan_approval_closure` (2976) | `approval::*` | git through the seam; a non-`str` path is `subprocess`'s `TypeError` |
| `incomplete_children` (11369), `registry_completion_status` (11382) | `completion::*` | an id of `None` reads as terminal; `NoCheckpointReadyError.checkpoint_id` keeps the raw id (`errors::no_checkpoint_ready_with_id`, `Attr::Json`) |
| `resolve_own_registry_completion_status` (11413), `_load_authoritative_registry_or_none` (11454), `_assert_registry_covered_by_current_plan_approval` (11531) | `completion::*` | file reads and git (`validate_plan_stage_metadata_path`, `hash-object`) through the seam; the registry is read through `pyjson::loads` |
| `_incomplete_own_checkpoints_route` (13689), `resume_implementation_state` (19113) | `completion::*` | |
| `validate_governing_version` (10377), `assert_default_admits_new_work_item` (10410), `default_work_item` (11072) | `defaults::*` | `in` of any container (`py_in(needle, container)`); the new item keeps the state file's 27-key order |
| `_sha256_canonical` (11678), `_witness_without_previous` (8267), `_release_start_next_step` (14866) | `amendment::{sha256_canonical, witness_without_previous, release_start_next_step}` | `json.dumps` with the default `ensure_ascii=True` (`dumps_compact_sorted`) |
| `assert_ingest_reviewer_model_admissible` (21419) | `review_audit::assert_ingest_reviewer_model_admissible` | gate-policy seam (below) |

## What reaches IO, git and the seams

- **Git through already-ported functions** (no unported git-layer function was needed): `approval_review_content_id`, `verify_post_approval_manifest_match`, `assert_committed_plan_approval_closure` (`ls-tree`, `rev-parse`, `diff`, `show`), and the registry group (`ls-files --error-unmatch`, `core.fileMode`, `hash-object`). **File reads**: the registry file (`_load_authoritative_registry_or_none`) and the worktree snapshots of the plan manifest.
- **The gate policy (D-015)**: `review_audit::ReviewGatePolicy` gained a third method, `reviewer_family` (`gate_policy.reviewer_family`, line 1198 of `workflow_gate_policy.py`), which `assert_ingest_reviewer_model_admissible` needs. `NotPorted` answers `NotImplementedError`; the shim's `CannedPolicy` carries a copy of the function (trim, lowercase, up to the first `/`, `:` or space) while the Python wrapper leaves the real one in place, so every case compares the two. The Controller lane replaces both when it ports `gate_policy.rs`. Nothing else of the gate policy is reached. Since slice GP-1 (below) `gate_policy::GatePolicy` answers `reviewer_family` natively, `NotPorted` is gone, and the shim's `CannedPolicy` delegates to the native function.
- `fingerprint_git::compute_review_content_id_plan_stage_at_commit_for_work_item_base` is the existing function with `base` any decoded value (the old signature calls it). `pub(crate)` changes: `review_stages::py_plus_one`, `validate_state::registry_path_text`, the helpers of `pure_state_ops4` that `pure_state_ops5` reuses.

## Differences and notes

- **`DIV-FLOAT` gained one site** (three pinning cases): `_load_authoritative_registry_or_none` reads the work item's registry through the Rust reader, so a registry with a float (`1.5`, `1e3`, `NaN`) anywhere is returned by Python and refused by Rust.
- **`DIV-NONSTR-KEYS` (register entry, one for slices 3c-4a and 3c-4b; its 3c-4b mechanism is in that slice's notes)**: hand-edited pre-amendment registry ids that are not `str` reach the keys of a reconciliation outcome. The pre registry's ids are never type-checked (`pre_rows = {entry["id"]: ...}`), and a dropped pre id lands in the outcome (`outcome[checkpoint_id] = "dropped"`), in `reconcile_checkpoints_after_amendment` and through `apply_plan_approval`. The port holds outcome keys as JSON text from the start (`json.dumps`' coercion: `1` to `"1"`, `None` to `"null"`, `True` to `"true"`).
  - (a) The harness frame (`py_call`'s `json.dumps(sort_keys=True)`) orders Python's keys by their original values and Rust's by their text. So `10` and `9`, or `2` and `True`, come out in different orders in the frame only. Three pinning cases cover this: `ps-reconcile-checkpoints-after-amendment-int-ids-sort-order-divergence`, `-bool-int-ids-sort-order-divergence` and `ps-apply-plan-approval-int-pre-ids-outcome-order-divergence`.
  - (b) Two pre ids that print the same (`1` and `"1"`), both dropped, are two keys in Python's outcome, so `_serialize_state` writes the key twice; a JSON object here holds it once. The file reads back to the same value. No case can pin (b), because every colliding pair mixes a `str` with a non-`str` key, and Python's frame raises `TypeError` in `json.dumps(sort_keys=True)` first.
  - A mixed `str`/non-`str` outcome without a collision is that same frame `TypeError` against Rust's object. It is a harness artefact and no kept case contains one; the fuzz treats that one frame error as equal.
  - On disk the state file is written by `_serialize_state`, which does not sort keys, so apart from (b) both sides write the same bytes, and every later digest reads parsed bytes, where all keys are `str`.
- **Typed arguments** (code-built): `repo_root`, `commit`, `head`, `artifacts_path`, `work_item_id` of `apply_plan_approval` and `resume_implementation_state`, `now`, the plan texts and `verdict`/`verdict_text` are `&str`; the state, work items, registries, records, manifests and configuration are `&Value`.
- **Key order of a state mutated in place** is pinned by Rust unit tests (the frames sort keys): `plan_approval` and the amendment entry's new keys at the end, `checkpoints` kept in place, a dropped checkpoint removed without reordering, `default_work_item`'s 27 keys.

## Verification

Cases: 799 `ps-*` function cases (3 of them `DIV-FLOAT` pins) plus the re-added `fg-wsnap-file-attr-ident`. The full set (1,253) is committed in `f6b902897` and `a0f73a9ba`; the trim commit keeps one case per (function, Python arc set, exact output), at most three per output template, every boundary value (empty, falsy, `True` against `1`, `null`, big integers, multibyte text), and 17 cases restored for mutants only dropped cases killed. A `sys.settrace` arc tracer over the Python side shows the kept set reaches all 652 arcs of the 24 functions that the full set reaches. 124 hand-written Rust mutants (boundaries, falsy handling, `py_eq` against `==`, type checks, `and`/`or`, check order, key order, messages) were run against the full set and against the kept set: no mutant is killed only by a dropped case; the seven survivors are equivalent for the shim (`amendment_history` truthiness, a `null` pin, the parent id comparison) or killed by Rust unit tests (key order of a dropped checkpoint, of `default_work_item` and of the witness, and a non-path refusal of the safe-path check).

Differential fuzz against CPython 3.14 (`rust-3c4a-scratch/gen/fuzz4.py`, in-process Python against the shim, 20,000 inputs per family and seed, two seeds, five families: anchors, apply, misc, registry, git; 200,000 inputs): 0 mismatches. The registry and git families run in a real repository (c0, c1, c2, tag v0) with mutated work items, manifests and arguments.

The first shim recording differed from Python in three places, all fixed in the port: `NoCheckpointReadyError.checkpoint_id` kept as text (an `int` id stays an `int`), `list.pop(k, None)` of a list checkpoint map, and a test-seam case Python cannot build.

---

# Gate policy (GP-1)

Reference: `scripts/workflow_gate_policy.py` of Workflow 2.29.17 on CPython 3.14 (D-002); line numbers below. Slice GP-1 ports every function of that module that runs no git, reads no file and reads no clock (46 functions); slice GP-2 is the history, provenance and effective-policy half (git and the working-tree file), slice GP-3 the evidence half that recomputes an identity at a commit (`identity_at`, `anchor_of`, `position_of`, the ingests, the acceptance evaluation, `evaluate_gate`). Rust: `src/gate_policy.rs` (schema, resolved form, digest, comparison, confirmation, the two record validators, the resolved-form helpers, the adoption's lowering, the byte parsers, and the native seams) and `src/gate_policy_evidence.rs` (`verify`'s unreferenced runs, `gate_mode`, the reviewer families, the review gate's requirements and the pure evidence helpers); parity shim ops in `src/gate_policy_ops.rs` (prefix `gate_policy.`, its own branch in `workflow-core-parity-shim`); cases `gp-<function>-*`; Python wrappers `gp_*` in `rust/parity/adapters/parity_wrappers.py` (bytes as Latin-1, `key_string`'s `*parts`, `_next_seq`'s in-place change). Every other function is called as `workflow_gate_policy.<name>` directly.

The constants come from the new generator `rust/codegen/gen_workflow_gate_policy_tables.py`, built on the state generator's AST evaluator like the fingerprint one: `src/gate_policy_constants.rs` (45 constants; `DEFAULT_RESOLVED` and `ALL_HUMAN_RESOLVED` are calls and are computed by `gate_policy::{default_resolved, all_human_resolved}`). `tests/gate_policy_tables.rs` regenerates it with `--print` and runs `--verify` against the live module, so a change to the Python constants fails the Rust tests. The copies slices 3b and 3c-3 made (`SOURCE_WORKFLOW_GH`, `CAUSES`, `REOPENABLE_PHASES` in `validate_gate.rs`, `STAGE_GATE` in `review_audit.rs`) and their `TODO(gate_policy.rs, D-015)` markers are gone.

## Inventory

| Python (line) | Rust | Notes |
|---|---|---|
| `_is_bool` (126), `_string_list` (130), `policy_errors` (148) | `gate_policy::policy_errors` (private `string_list`) | `FLOW_ID_RE.match` accepts one trailing `\n`; `sorted(allowed)` in the message |
| `validate_policy` (198), `resolve_policy` (205) | `gate_policy::{validate_policy, resolve_policy}` | `InvalidGatePolicyError` keeps `errors` (`WorkflowError::invalid_gate_policy`) |
| `resolved_errors` (235) | `gate_policy::resolved_errors` | the unknown-key loop iterates a str set (below) |
| `canonical_bytes` (263), `policy_digest` (267) | `gate_policy::{canonical_bytes, policy_digest}` | the D-008 compact sorted writer |
| `_field_stricter` (278), `_field_looser` (284), `stricter` (291), `loosened_fields` (299), `tightened_fields` (307) | `gate_policy::*` | `set(x)` through `setorder::frozenset_of`, `sorted` through `py_sorted` |
| `validate_gate_policy_confirmation` (318) | `gate_policy::validate_gate_policy_confirmation` | `text` and `digest` are `&Value`; `digest[:12]` follows Python's slicing (`py_prefix`) |
| `adoption_record_errors` (341), `floor_record_errors` (391) | `gate_policy::*` | `GatePolicyChecks` |
| `_parse_gp` (484), `_parse_policy_bytes` (916) | `gate_policy::{parse_gp, parse_policy_bytes}` | `pyjson::loads` on the strictly decoded text (the BOM refusal of a `str`) |
| `_adopted_resolved` (595), `_floor_resolved` (603), `_base_resolved` (609), `_effective_floor_of` (613) | `gate_policy::*` | |
| `adoption_lowering` (832) | `gate_policy::adoption_lowering` | pure: the earlier adoption and floor are arguments |
| `adoption_merge_notice` (758) | `gate_policy::adoption_merge_notice` | |
| `unreferenced_runs` (1087) | `gate_policy_evidence::unreferenced_runs` | `(state or {})`, `... or {}` truthiness |
| `gate_mode` (1184) | `gate_policy_evidence::gate_mode` | `ReviewGatePolicy::gate_mode`; the version is hashed (`in frozenset`) |
| `reviewer_family` (1198), `distinct_reviewer_models` (1212) | `gate_policy_evidence::*` | `str.strip().lower()` through `py_strip`/`py_lower` (final sigma, `İ`) |
| `ledger_entry_sha256` (1227) | `gate_policy_evidence::ledger_entry_sha256` | |
| `_review_gate_requirements` (1269), `_req` (1852), `requires_pr_approved` (2034) | `gate_policy_evidence::{review_gate_requirements, req, requires_pr_approved}` | pure over the inputs `_review_gate_inputs` (GP-3) gathers |
| `is_retired_legacy_item` (1364), `empty_gate_evidence` (1394), `gate_evidence_of` (1399) | `gate_policy_evidence::*` | |
| `_fact_errors` (1408), `gate_evidence_errors` (1436) | `gate_policy_evidence::{fact_errors, gate_evidence_errors}` | `GatePolicyChecks` |
| `key_string` (1468) | `gate_policy_evidence::key_string` | `json::compact_bytes`: insertion order, no `sort_keys` |
| `_work_item` (1536), `_with_evidence` (1543), `_next_seq` (1549) | `gate_policy_evidence::{work_item, with_evidence, next_seq}` | `x[k] = v` and `x += 1` with CPython's texts |
| `cause_key` (1667), `evidential_causes` (1682), `pr_key_actionable` (1700), `_fact_signature` (1745), `pr_query_trigger` (1750) | `gate_policy_evidence::*` | `a > b` through `py_gt` (`'>' not supported ...`), `x in y` through `pyfmt::ops::py_in` (needle first, shared with #304) |

The exception constructors `WorkflowError::{invalid_gate_policy, gate_policy_fields_changed}` reproduce the two classes with their own `__init__` (`errors`, `failures`); the second is raised by GP-2's `assert_gate_policy_fields_unchanged_or_tightened` and is unit-tested only.

## The native seams

`gate_policy::GatePolicy` implements `validate_gate::GatePolicyChecks` (all three methods) and all three methods of `review_audit::ReviewGatePolicy`. Its `gate_mode` and `reviewer_family` (the third method, added by slice 3c-4a) are native; its `effective_policy` was `NotImplementedError: workflow_gate_policy.effective_policy is not ported (slice GP-2)` (marker `TODO(gate_policy.rs GP-2)`), because `effective_policy` reads the history, the provenance and the working-tree file; slice GP-2 made it native and removed the marker (`GatePolicy { git }`, see `docs/GIT_INVOCATION.md`). The two `NotPorted` stand-ins of `validate_gate.rs` and `review_audit.rs` are removed: the shim of slice 3b (`pure_state_ops3`) and the unit tests use `GatePolicy`. Slice 3c-3's `CannedPolicy` keeps its canned `effective` and `mode`; without `mode` it answers with the native `gate_mode`, and the Python wrapper `_ps3_seam` leaves the real `gate_mode` in place in the same case, so the end-to-end cases `ps-review-stage-gate-context-gp1-*` and `ps-review-stage-audit-gp1-*` run the native function on both sides. No case cans `reviewer_family`: `CannedPolicy` delegates to the native one, and the Python wrapper leaves the real function in place (slice 3c-4a's shim carried a copy of it until this slice).

## Domain notes

- **Arguments are `&Value`** wherever Python takes JSON or any value, including the code-built ones a wrong-typed caller could still pass (`digest`, `gate_id`, `cause`, `position`, `work_item_id`): each reaches Python's own failure at Python's point (`'int' object is not subscriptable` for `5[:12]`, `KeyError: slice(None, 12, None)` for a dict, `'in <string>' requires string as left operand, not list`, `cannot use 'list' as a dict key (unhashable type: 'list')`). Only `_fact_errors`' `label` and `source` are `&str` (Python formats and compares them; no caller passes another type).
- **Hash-seed order (`DIV-HASH-SEED-ORDER`, no case).** `resolved_errors` reports unknown keys per section while iterating `expected & set(resolved)`, a str set: Rust follows the order of `resolved`'s keys. Only a resolved form with unknown keys in two sections shows it; a unit test pins Rust's order. `gate_evidence_of` iterates `GATE_EVIDENCE_KEYS & set(stored)`, but every key it assigns already exists in the result and every failure it can raise has one text, so no output depends on the order. `stricter` sorts `set(a) | set(b)`: a mix of str and another type raises a `TypeError` whose operand order follows the seed (no case); an int/bool/`None` mix follows CPython's slot order exactly (`setorder`, cases `gp-stricter-set-leaf-int-none`, `-bool-int`).
- **Floats and lone surrogates.** Only the two byte parsers read JSON: `_parse_gp` and `_parse_policy_bytes` return what Python reads, while the Rust reader refuses a float or a lone-surrogate escape (`ValueError` with the reader's text). Four pinned divergence cases: `gp-parse-gp-float-pinned-divergence` and `gp-parse-policy-bytes-float-pinned-divergence` (`DIV-FLOAT`), `gp-parse-gp-lone-surrogate-pinned-divergence` and `gp-parse-policy-bytes-lone-surrogate-pinned-divergence` (`DIV-LONE-SURROGATE`). No other case argument holds either.
- **Nesting (`DIV-NESTING`, no case).** `canonical_bytes`, `policy_digest`, `ledger_entry_sha256` and `key_string` write through the D-008 writers, which refuse more than 127 levels; Python writes up to its recursion limit. A policy or ledger entry never nests that deep.
- **Race-only statements.** None: the slice has no IO.

## Verification

Cases: 784 in `rust/parity/cases`: 750 `gp-*` function cases, 30 end-to-end cases through the native seams (`ps-validate-state-gp1-*` 12, `ps-validate-work-item-gp1-*` 6, `ps-validate-gate-policy-state-fields-gp1-*` 6, `ps-review-stage-gate-context-gp1-*` 8, `ps-review-stage-audit-gp1-*` 2; the four pinned divergences above are among the `gp-*` cases). The full set had 1,136 cases. It was committed before the trim, in two parts: 1,115 cases, then 21 more that the first mutation run asked for. The kept set holds one case per (function, exact output, set of Python arcs), plus boundary values (empty, `0`, `False`, `""`, `[]`, `True` against `1`, `null`, limits ±1 such as 64/65-character flow ids, 4300/4301-digit integers and 11/12 digest characters, multibyte text, the trailing-newline regex quirk) at no more than three per output, plus every case that alone kills a mutant. The Manager lane's review of #303 then found 2 mutants not equivalent, as first claimed, and added 4 cases. A `sys.settrace` tracer over the Python side of every case shows the same coverage before and after the trim: every one of the 398 statement lines of the 46 functions runs, and 667 line-to-line arcs are reached.

Mutants: 118 hand-written Rust mutants (boundaries and limits, the regexes, falsy handling, `is None` against truthiness, type checks, `and`/`or`, evaluation order of two failing operands, check order, early returns, set and sort steps, slicing, in-place updates). 113 are killed by both the full set and the kept set and 2 do not compile. The 3 that survive are equivalent:
- a reversal before `sorted_symmetric`'s final sort;
- the early return after `adoption_record_errors`' policy problems (the next `if errors: return` fires);
- `reviewer_family` without its empty check (`"".split(...)[0]` is empty too).

The first run had 15 survivors and 9 mutants killed only by the full set. They led to 21 more cases and to keeping their killers. The Manager lane's review of #303 showed that two survivors I had called equivalent are not:
- `str::to_lowercase` for `py_lower`. Rust 1.100.1's std carries Unicode 18.0.0 and CPython 3.14 carries 16.0.0, and 48 code points lowercase differently (U+A7CE has no lowercase in 16.0, U+A7CF in 18.0). Cases `gp-reviewer-family-unicode-16-a7ce`, `-a7ce-sigma` and `gp-distinct-reviewer-models-unicode-16-a7ce` kill the mutant. `pyfmt::py_lower` uses tables generated from Python's 16.0 and is right.
- `_parse_gp`'s marker shortened to `gate_policy`. A key spelled with a JSON escape (`"gate_policy\u005fadoption"`) decodes to `gate_policy_adoption`, although the raw bytes never contain `gate_policy_`. Python answers `(None, None)`; the mutant reads the record. Case `gp-parse-gp-escaped-marker` kills it.

The differential check against CPython 3.14 (in-process Python against the shim, every candidate input of the generator, `PYTHONHASHSEED=0`) found 0 mismatches over the 1,132 plain inputs.


# Slice 3c-4b: the acceptance, finding, reopen and gate-reachability helpers step 5g needs

Reference: `scripts/workflow_state.py` of Workflow 2.29.18 on CPython 3.14 (D-002). The 18 functions of the acceptance / findings / reopen / gate-reachability group of the Controller lane's slice 5g that no earlier slice ported. Rust: `src/pure_state/{gate_reach,findings,acceptance,adoption,reopen,gate_policy_seam}.rs`; parity shim ops in `src/pure_state_ops6.rs` (prefix `pure_state.`, dispatched from `pure_state_ops5`), Python wrappers `ps6_*` in `rust/parity/adapters/parity_wrappers.py`, cases `ps-<function>-*`.

Already ported and reused, not re-ported: `merge_optional_findings` and `_record_optional_findings` (slice 3c-3, `review_stages`), `_join_advisories` (slice 3c-3, `manual_verdict`), `finding_dispositions_report`, `finding_dispositions_path`, `read_finding_dispositions` (slice 3c-2, `dispositions`), `_plain_command_state` (`views::plain_command_state`), `resolve_own_registry_completion_status`, `incomplete_children` and `normalize_implementation_review_stages`.

## Inventory

| Python (line) | Rust | Notes |
|---|---|---|
| `milestone_complete_gate_reachable` (11402), `approval_gate_reachable` (14027), `technical_approval_gate_reachable` (14036), `_gate_status` (14181), `is_technical_review_block_pinned` (14658) | `gate_reach::*` | `is_terminal and phase in (...)` answers a falsy `is_terminal` as it is (a `str` frame); `in` of a tuple compares, it never hashes (an unhashable phase is `False`); `any(...)` stops at the first matching pin |
| `_acceptance_reachability_blocker` (20321) | `gate_reach::acceptance_reachability_blocker` | git and file reads through `resolve_own_registry_completion_status`; every exception of it is an answer: the two registry classes by their text, any other as `Class: text` |
| `_finding_label` (16740), `assert_finding_dispositions_recorded` (16752), `finding_dispositions_skeleton` (16770), `_finding_dispositions_cli` (20288) | `findings::*` | the label cuts at 240 code points (239 plus `…`); the CLI answers `(exit code, stdout)`: `json.dumps(sort_keys=True, indent=2)` or a one-line `{"error": ..., "message": ...}` |
| `build_acceptance_satisfaction` (21678), `acceptance_satisfied_by_trailer` (21696) | `acceptance::*` | `dict(r)` of any iterable of pairs (`py_dict_of`); `record["policy_digest"][:12]` of a `str` or a `list` (printed); `workflow_protocol.WORKFLOW_RELEASE` is an argument |
| `gate_policy_adoption_lowering` (20846), `assert_gate_policy_fields_unchanged_or_tightened` (20820), `record_gate_policy_adoption` (20854), `open_bundles_staled_by_adoption` (21246) | `adoption::*` | the first two are full delegations; `record_gate_policy_adoption` keeps the `except InvalidGatePolicyError` re-raise and the call order exactly; `open_bundles_staled_by_adoption` makes no gate-policy call |
| `reopen_work_item` (21855), `reopen_for_stored_fact` (21947) | `reopen::*` | refusals are `EvidenceRefusedError(code, message)` (`WorkflowError::evidence_refused`, text `code: message`, attribute `code`); `reopen_for_stored_fact` turns one into the `refused` code of its outcome |

## What reaches IO, git and the seams

- **Git and files** only through already-ported functions: `_acceptance_reachability_blocker` (registry resolution: `ls-files`, `core.fileMode`, `hash-object`, the registry read), `assert_finding_dispositions_recorded` and `_finding_dispositions_cli` (the dispositions and state files), `reopen_work_item` (`Path.is_file()` of `plan_path` for a `MILESTONE_COMPLETE` item). No unported git-layer function was needed.
- **The gate policy (D-015) is Plan A, with GP-2 wired**: GP-1 (`gate_policy`, `gate_policy_evidence`, `gate_policy_constants`) and GP-2 (`gate_policy_history`) are on `main`, so the helpers call their functions directly: the eleven pure ones (`validate_policy`, `resolve_policy`, `policy_digest`, `validate_gate_policy_confirmation`, `adoption_record_errors`, `adoption_lowering`, `is_retired_legacy_item`, `gate_evidence_of`, `cause_key`, `evidential_causes`, `pr_key_actionable`) and the two git-reading ones (`gate_policy_history::effective_policy` and `assert_gate_policy_fields_unchanged_or_tightened`, which take the caller's `Gp { git, cache }`; the shim builds a `SystemGit` and a `GpCache` per call). They import `SOURCE_WORKFLOW_GH`, `REOPENABLE_PHASES`, `GATE_EVIDENCE_KEY` and `ACCEPTANCE_TRUST` (`.to_value()`) from `gate_policy_constants`. `reopen_work_item`, `reopen_for_stored_fact` and `assert_gate_policy_fields_unchanged_or_tightened` return `wferr::Error` because the git reads can fail. `GatePolicySeam` (`gate_policy_seam.rs`) holds the two calls that went through a seam until slice GP-3, with the Python argument order and `&Value` wherever Python takes JSON: `reopen_candidate` and `position_of`. GP-3 made them native (`gate_policy_evidence_git::NativeGatePolicy`), removed `NotPorted` and changed the methods' error type to `wferr::Error` (`docs/GIT_INVOCATION.md`, "Gate policy (GP-3)"). Errors: `InvalidGatePolicyError` of the native `validate_policy` is caught and re-raised by `record_gate_policy_adoption` as `InvalidGatePolicyAdoptionError("the policy is invalid: ...")`; GP-1 has no `EvidenceRefusedError` constructor, so `WorkflowError::evidence_refused` (and `evidence_refused_text` for the shim's raw text; new in `errors.rs`, attribute `code`) stays.
- The shim's `CannedSeam` answers only those two methods, from a `seam` argument, and mirrors the Python wrapper's `_ps6_answer` exactly, malformed cases included (`ValueError: seam <key>: malformed spec`, an unknown class is a `ValueError`, `expect` is compared with Python equality and a non-list `expect` never matches, a canned `EvidenceRefusedError` keeps the raw text, nothing panics). A spec is `{"ret": v}`, `{"raise": [class, text]}` or `{"ret_by_arg": {...}}`, optionally with `expect` (the arguments a call must pass, `repo_root` aside, else `NotImplementedError: <name>: unexpected arguments`). The Python wrappers patch those two in `workflow_gate_policy`; everything else runs for real on both sides, so a case carries real policies, digests, confirmations, evidence, facts and, for the policy in effect, a real repository (an adopted `pr_review` policy committed with its trailer; the default policy needs none). GP-3 replaced the trait impl, not a case: the canned cases keep their `seam`, and a case without a `seam` argument runs the native functions on both sides (`ps-*-native-*`).
- **`pub(crate)` changes**: none to the Controller-lane modules. `errors.rs` gained `WorkflowError::evidence_refused`; `pure_state_ops5` falls through to `pure_state_ops6`.

## Differences and notes

- **`DIV-NONSTR-KEYS`** (the one register entry of slices 3c-4a and 3c-4b, with eight pinning cases: three are 3c-4a's reconciliation-outcome keys, three pin `finding_dispositions_skeleton` and two pin the `dict(r)` pair keys of `build_acceptance_satisfaction`): a dict key that is not a `str` is held as its `json.dumps` text. Reached by a hand-built report row in `finding_dispositions_skeleton` and by a pair key in `dict(r)` of `build_acceptance_satisfaction`; no real report holds one.
- **`workflow_protocol.WORKFLOW_RELEASE`** changes with every Workflow release; `build_acceptance_satisfaction` takes it as an argument and the shim wrapper patches it, so no case pins a release number.
- **Key order of a state written in place** is pinned by the `key_order_of_*` ops (the frames sort keys): `record_gate_policy_adoption` keeps an existing key's position and appends new ones, `reopen_work_item` keeps `phase` in place and appends `reopenings` and `last_transition`.

## Verification

Cases: 487 `ps-*` function cases (the pins of `DIV-NONSTR-KEYS` among them). The full sets are committed before each trim: `52f4466ed` (816 cases, the Plan A set before GP-2, regenerated byte-identically from the generators) and `97ce65be3` (805 cases, with GP-2's native `effective_policy` and assert: the set the arc tracer and the mutants of this section ran on); the trims are `7ecfd72a8` and `4a74b5cf0`. A trim keeps one case per (function, Python arc set, exact output), at most three per output template, every boundary value (empty, falsy, `True` against `1`, `null`, big integers, multibyte text), the cross-review cases and the pins, and 18 cases restored because only a dropped case killed a mutant. A `sys.settrace` arc tracer over the Python side shows every statement of the 18 functions is executed by the kept set, and that the kept set reaches the same 315 arcs as the full set. 162 hand-written Rust mutants (boundaries, falsy handling, `py_eq` against `==`, type checks, `and`/`or`, check order, the arguments handed to the gate policy, key order, messages) were run against both committed sets: no mutant is killed only by a dropped case, and the same ten survive in both. They are equivalent: `not is_terminal and` after the reachability test, a disposition that is never falsy, two hashing checks that raise the same `TypeError` a line later, `ACCEPTANCE_TRUST` copied with `dict(...)` (a constant), the two `except InvalidGatePolicyError` mutants (the native `validate_policy` raises nothing else), `""` in `evidential_causes` (the native never answers one), and `pr_review.enabled` read as truthy against `True` (the native answers a `bool`). The Controller lane's review of #311 showed that the two mutants of GP-2's `effective_policy` call first counted here are not equivalent: a `state` of `null` drops a valid `gate_policy_floor`, which `_virtual_floor` merges in through `stricter()`, and `ignore_file` true drops a valid working `GATE_POLICY.json`, which resolves `pr_review` enabled. `ps-reopen-work-item-state-floor-reenables-pr-review` and `ps-reopen-work-item-working-policy-file-reenables-pr-review` kill them.

Differential fuzz against CPython 3.14 (`rust-3c4b-scratch/gen/fuzz5.py`, in-process Python against the shim, 20,000 inputs per family and seed, two seeds, four families: reach, accept, adopt, reopen; 160,000 inputs): 0 mismatches. The adoption inputs are real policies (valid, loosening, invalid) with real and wrong confirmations; the reopen inputs are mutated work items, evidence and facts with canned answers only for the four seam methods.


# Slice 5i: the marker and narrative parser, the sweeps and the early plan checks

Reference: `scripts/workflow_state.py` of Workflow 2.29.19 on CPython 3.14 (D-002). 33 functions (D-023): the review-material-lifecycle marker and the Markdown unit parser (lines 19713 to 20009), the two document sweeps (20009 to 20290) and the early plan checks (4755 to 5012, and `plan_size_advisory` at 16450), with the private helpers they need (`_files_paragraph_path`, `MarkdownUnit`, the finding records). Nothing in the list was ported before. Rust: `src/pure_state/{markers,marker_sweeps,plan_checks,rescan}.rs`; shim ops in `src/pure_state_ops7.rs` (prefix `pure_state.`, the tail of the `pure_state_ops3` dispatch chain); Python wrappers `ps7_*` in `rust/parity/adapters/parity_wrappers.py`; cases `ps5i-<function>-*`; tools in `rust/parity/tools/markers_5i/`.

## Inventory

| Python (line) | Rust | Notes |
|---|---|---|
| `render_marker` (19713), `parse_marker` (19731) | `markers::{render_marker, parse_marker}` | `findall` counts non-overlapping matches; exactly one is a marker |
| `MarkdownUnit`, `parse_markdown_units` (19784), `document_level_unit` (19828), `_first_nonblank_line` (19860), `unit_state` (19867), `find_named_top_level_units` (19892) | `markers::*` | units share their children (`Rc`); `names` is any decoded value (a `str` iterates characters, a dict its keys, a non-`str` member is `AttributeError` on `lstrip`) |
| `check_marker_presence_whole_document` (19913), `check_marker_presence_plan_sections` (19923), `find_forbidden_narrative` (19950), `check_narrative_content` (19959), `mark_missing_units_current` (19986) | `markers::*` | the narrative pattern is matched with its two bounded gaps tried longest first, as `re` backtracks |
| `_line_number_at` (20069), `_is_allowlisted_occurrence` (20073), `_historical_spans` (20077), `find_governing_version_occurrences` (20105), `sweep_governing_version_enumeration` (20141) | `marker_sweeps::*` | offsets, windows (200, 40) and snippets are code points; `basename in allowlist` is `in` on any value; a `list` as text of `_line_number_at` is `list.count()`'s `TypeError` |
| `_strip_markdown_emphasis` (20167), `find_applying_review_feedback_version_claims` (20239), `sweep_applying_review_feedback_version_claims` (20276) | `marker_sweeps::*` | `window.lower()` is `pyfmt::py_lower`; offsets are in the stripped text |
| `_plan_early_check_work_item` (4755), `assert_plan_checkpoint_anchors` (4776), `assert_plan_governing_version_sweep` (4850), `assert_plan_artifact_declaration_coverage` (4954) | `plan_checks::*` | through `resolve_plan_stage_metadata`, `load_implementation_stage_classification`, `classify_path*`, `plan_review_binding_record` and `anchors::*` (all ported); file reads are `Path.read_text` with Python's exceptions |
| `_files_paragraph_path` (4895), `plan_named_paths` (4912), `plan_files_advisory` (4941), `plan_size_advisory` (16450) | `plan_checks::*` | `str.strip` and `\s`, `\d`, `\w` are the Python classes (`pyfmt`) |

## How the patterns are matched

`re` is not a dependency (D-008). Each pattern is matched by hand over code points in `rescan.rs` (`lit`, `lit_ci`, `boundary`, `run`, `finditer`), trying branches and greedy lengths in the order the engine does, so the match, its end and the next scan position are Python's. `lit_ci` is `pyfmt::relit`'s `literal_matches` (`re.IGNORECASE`: `sre_lower` of both sides plus the `_casefix` extras). Unit tests check, over every code point, `\w`, `\s` and `\d` against CPython's by digest, and that `re.IGNORECASE` folds only `i` to U+0130 and U+0131, `k` to U+212A and `s` to U+017F.

## Differences and notes

- **A wrong-typed text** is the exception Python raises first: `AttributeError` (`splitlines`, `count`, `lstrip`, `strip`) or `TypeError` (a pattern's `findall`, `finditer`, `sub`), by `markers::need_method` and `need_regex_text` in the ops layer. `_is_allowlisted_occurrence` and `_line_number_at` take ints derived from text positions; their wrong-typed offsets and spans (a string, a float) are outside the domain (they are not hand-written JSON); a magnitude beyond `i64` in `_is_allowlisted_occurrence` is refused as a bad argument.
- **`DIV-FLOAT`**: a registry or a state file with a float or `NaN` is read by Python and refused by the Rust reader (five pinning cases, `ps5i-*-pin-registry-float`, `-nan` and `plan-early-check-work-item-loaded-float`).
- **Key order**: `find_named_top_level_units` and `plan_named_paths` answer dicts; their key order (frames sort keys) is pinned by the `key_order_of_*` ops.

## Verification

Cases: 1,212 `ps5i-*` function cases (5 `DIV-FLOAT` pins; the Manager lane's review of #345 added the two `sweep-path-ddmd`/`-dddmd` cases, where 3.14's `PurePath.suffix` skips a name's leading dots, killing `sweep-suffix-lead-dots`). The full set was committed before the trim: 3,009 cases (commit "record the full pre-trim parity case set of slice 5i"), then 238 more for the first mutant survivors, 3,247 in all; the trim keeps every divergence, wrong-type and limit case, the first case of each (function, Python arc set, output template) group and the first killer of every mutant the kept set would otherwise lose, and two cases restored because only a dropped case killed a mutant. A `sys.monitoring` tracer (`arcs.py`: branch directions, lines, raise sites by class and message template, and the `json.dumps` outcome) over the 29 Python functions shows 817 arcs in the full set and the same 817 in the kept set. Every executed line of the 33 functions is hit except the unreachable `return None` of `parse_marker` (the nested `walk` of `check_narrative_content` is not traced; the narrative document cases run it).

Mutants: 240 hand-written Rust mutants (`mutants.py`: boundaries and limits of every pattern, greedy order, case folding, Unicode versus ASCII classes, falsy handling, check order, messages, windows) run with `parity.py check` on the full set and on the kept set. The kept set kills 219; the 21 survivors are equivalent mutants, each proven below (`prove_equivalent.py` for those that range over the code points or over short strings).

| mutant | why it changes no output |
|---|---|
| `path-empty-text-kept` | the empty text passes every test and reaches the final empty-path test, which answers None |
| `line-big-digits-wider` | no text has 10^18 characters: a 19-digit magnitude parses or not, and either way clamps to the end (positive) or to 0 (negative) |
| `hist-implicit-explicit-only` | `unit_state` answers `HISTORICAL` only with `explicit` true |
| `hist-own-start-fallback` | `line_offsets` holds `lines + 1` entries and `start_line < lines`, so `get(start_line + 1)` is always `Some` |
| `enum-and-start-boundary-dropped` | the character before `and`/`or` is a quote or a space character, never a word character |
| `enum-and-end-boundary-dropped` | the separator is followed by `\s*"`: the next character is a space or a quote, never a word character |
| `arf-qualifier-ascii-lower` | the five cues are ASCII without `k` and ending in no `i`: no non-ASCII character lowercases into a cue match |
| `arf-qualifier-rust-lower` | same argument: the only characters whose lowercase holds ASCII are U+0130 and U+212A (checked for both CPython and Rust) |
| `version-nonempty-dropped` | on the empty text `any` is false, so the digit requirement already refuses it |
| `named-span-newline-allowed` | `splitlines` leaves no `\n` inside a line |
| `named-keepends` | the line terminator is never inside a backtick span and a blank test strips it |
| `parse-marker-overlap` | a marker holds one `<`, at its start, so no second marker starts inside it |
| `mark-ties-reversed` | tied insertions carry the same marker text, so their order is unobservable |
| `heading-rest-unspaced` | the heading text is `.strip()`ed, which removes the same whitespace `\s+` consumed |
| `ctx-record-dropped` | `/record-manual-plan-review` holds `plan-review`, which the first branch matches |
| `ctx-const-exact-case` | `TWO_STAGE_PLAN_REVIEW_VERSIONS` holds `PLAN_REVIEW`, which the first branch matches in either case |
| `annotation-rightmost` | at most one start matches through the end of the span (checked over all short strings) |
| `sweep-path-unnormalised` | the plan-stage path grammar already refuses `.`, `..` and empty components, so `plan_path` is normal |
| `sweep-suffix-end` | a trailing dot gives the empty suffix instead of `.`, and neither equals `.md` |
| `cov-plan-error-other` | `classify_path` raises only `UnclassifiedPathError` |
| `rescan-slice-clamp` | every call passes a start no greater than the text length |

Proofs run over the full domain by `prove_equivalent.py`: no code point is both `\s` and `\w` (1,112,064 checked), so a word boundary next to a space or a quote always holds; only U+0130 and U+212A lowercase into ASCII, and no version-claim cue holds a `k` or ends in `i`; no string of up to seven characters over `:#L-1a` has two annotation starts that match through its end; `splitlines` leaves no `\n` inside a line and the backtick spans and blank tests agree with and without terminators on every five-character text over six characters; the literals the dropped context branches match all hold `plan[\s_-]*review`.

Differential fuzz against CPython 3.14 (`fuzz.py`, in-process Python against the shim, 20,000 inputs per family, seed 20261207; families doc, narrative, gov, arf, plan, span, chars: 140,000 inputs): 0 mismatches. The document families draw headings of every level and spacing, markers, narrative sentences with gaps at the limits, version lists at the window limits, plan anchors and Files paragraphs, and Unicode spaces, line breaks and case-fold characters.

`parity.py check` over the whole corpus: 21,368 PASS, 102 DIVERGED, 2 SKIP (`backlog-help`, `protocol-verify-fixture`, `rust-missing`, not this slice); `both` over the slice: 1,205 PASS, 5 DIVERGED; `coverage` over `both` and `check` reports: every case ran exactly once.

# Slice 5j: the config transforms, the registry generators and the artifact-declaration template

Reference: `scripts/workflow_state.py` of Workflow 2.29.19 on CPython 3.14 (D-002). Eight functions of the planning commands: the two config transforms (`WF-Activate` and its rollback, lines 10250 to 10320), the registry and mapping generators (10464 to 10510) and the default `<work_item_id>-artifacts.json` template (10760 to 11080), with the part of `scripts/workflow_backlog.py` that the template's backlog classification calls (`declared_paths`, `load_declaration`, `_config_backlog`, `path_problem`, `protected_conflicts`, `_conflict_error`, lines 395 to 860; no other function of that module is ported here). Rust: `src/pure_state/{generators,declarations,backlog_decl}.rs`; shim ops in `src/pure_state_ops8.rs` (prefix `pure_state.`, the tail of the `pure_state_ops7` dispatch chain; each dict-returning function has a second op `ordered_<function>` that answers `json.dumps(result, indent=2)` so a case shows the key order); Python wrappers `ps8_*` in `rust/parity/adapters/parity_wrappers.py`; cases `ps5j-<function>-*`; tools in `rust/parity/tools/generators_5j/`.

## Inventory

| Python (line) | Rust | Notes |
|---|---|---|
| `build_activated_config` (10250), `build_rolled_back_config` (10287) | `generators::{build_activated_config, build_rolled_back_config}` | `target_version` is any decoded value: an unhashable one is the dict lookup's `TypeError`; `config.get` on a non-dict is `AttributeError`; `list(supported_versions)` follows Python's `list()` (a `str` gives its characters, a dict its keys, an int or `None` a `TypeError`); `{**config, ...}` keeps the position of a key that is already there |
| `render_registry_markdown` (10464) | `generators::render_registry_markdown` | `", ".join(depends_on)` is evaluated before the four `entry[...]` reads: a non-iterable is `can only join an iterable`, a non-`str` member `sequence item N: expected str instance, T found`; the cells are `str(value)` |
| `generate_registry` (10479), `generate_mapping` (10494) | `generators::{generate_registry, generate_mapping}` | `validate_work_item_id`, `validate_registry_topological_order` and `validate_registry_mapping_coverage` are the ported ones (slices 3c-1 and 2c); `registry` is keyword-only |
| `_implementation_stage_default` (10760) | `declarations::implementation_stage_default` | the constant tables come from `crate::constants` (generated from the Python, so their order is Python's); a key set twice keeps its first position and takes the last value, `setdefault` never replaces |
| `_classify_declared_backlog` (10905) | `declarations::classify_declared_backlog` | `import workflow_backlog` cannot fail here; its error is `declarations::backlog_script_unavailable`, which only the parity ops raise (see below); the declarations are edited in place in Python and returned: here they are taken by value |
| `generate_artifacts_declarations` (10937) | `declarations::generate_artifacts_declarations` | the three artifact paths are set elements and dict keys; see `DIV-NONSTR-KEYS` below |
| `declared_paths` (814), `load_declaration` (781), `_config_backlog` (768), `path_problem` (395) of `workflow_backlog.py` | `backlog_decl::{declared_paths, path_has_problem}` | `declared_paths` answers `[file, roadmap]` of a valid declaration and `[]` for everything else, so the text of a problem never reaches a caller and only whether there is one is ported (a partial port: the module header lists what a later caller has to add); `load_declaration` is folded into `declared_paths`; `os.lstat` and `os.listdir` are `fs::symlink_metadata` and `fs::read_dir`, and only `ENOENT` of the lstat is `FileNotFoundError` |
| `protected_conflicts` (824), `_conflict_error` (850) of `workflow_backlog.py` | `backlog_decl::{protected_conflicts, conflict_error}` | `set(...)` and `tuple(...)` of the declaration's lists; `sorted(exact)` meets the set in CPython's slot order when no member is a `str` and in document order when one is (`DIV-HASH-SEED-ORDER`), which decides the operands of its `TypeError`; `conflict_error` has no `next_step`, which no frame shows; `path.startswith(tuple)` tries each member in order, so a non-`str` member reached before a match is a `TypeError`; `BacklogError` is not a `workflow_state.py` class and is built with `WorkflowError::stdlib` |

## What reaches IO

Only the backlog classification: `declared_paths` reads `docs/ai-workflow/WORKFLOW_CONFIG.json` of `repo_root` (`Path.read_text`, strict UTF-8 and universal newlines, then the one JSON reader `pyjson`, D-011) and, for the two declared paths, `lstat`s each component and lists its directory. Every failure on the way (no file, a directory, no permission, not UTF-8, not JSON, an integer over 4300 digits, not an object, no `backlog` key, an invalid declaration, a path that is a symbolic link) is `[]`, as in Python, where `declared_paths` catches `Exception`. A `repo_root` that is not a `str` is `Path()`'s `TypeError` inside that `try`, so it is `[]` too.

## Differences and notes

- **`DIV-FLOAT`, `DIV-LONE-SURROGATE`, `DIV-NESTING`**: a config file that Python reads and the Rust reader refuses (a float or `NaN` anywhere, even next to an invalid `backlog`; a lone-surrogate escape; nesting over 1000 levels) is a `ValueError` with the reader's text where Python goes on (eight pinning cases: `ps5j-classify-declared-backlog-config-pin-*` and `ps5j-generate-artifacts-declarations-repo-config-float-pin`). The frame writer's 127-level limit applies to a result that nests deeper (six pinning cases, `ps5j-build-*-config-*nesting-128` and `-200`).
- **`DIV-NONSTR-KEYS`**: `plan_path`, `registry_path`, `mapping_path` and the declarations file's own path are dict keys and set elements. A hashable value that is not a `str` (`None`, an int, a bool) makes Python build a dict with a non-`str` key, and `sorted()` of the set either works (all alike) or fails with a `TypeError` whose operand order follows the `str` hash seed; no Workflow command passes one (the planning commands pass literal `str` paths). Rust refuses it with a `TypeError` that names the register id, in `generate_artifacts_declarations` and in `_implementation_stage_default`; an unhashable value is Python's own `TypeError` in both, at the same place (ordinary cases).
- **The import of `workflow_backlog`**: in the Rust program the code is part of the crate, so `import workflow_backlog` cannot fail and the production functions have no argument for it. So that the parity cases reach `BacklogScriptUnavailableError`, the ops of `pure_state_ops8` raise it themselves (`declarations::backlog_script_unavailable`, parity only) where Python reaches the import: first in `_classify_declared_backlog`, and in `generate_artifacts_declarations` only for a `repo_root`, after the template is built (a refusal of the arguments comes first). The Python wrappers do it by mapping the module to `None` in `sys.modules` (`block_import`), which gives `import of workflow_backlog halted; None in sys.modules`.
- **Case-insensitive file systems**: `path_problem` has a branch for a name that `lstat` finds and the directory listing does not hold (line 430, "differs in case from the name on disk"). No parity case reaches it. Two Rust unit tests do: `a_name_lstat_finds_and_the_listing_lacks_is_a_problem` (on Linux, `/proc/<tid>` of a thread that is not the process's leader exists for `lstat` and is not listed in `/proc`) and `a_listed_name_matches_only_byte_for_byte` (the name comparison, a pure function). The branch was also measured on both sides on a case-insensitive tmpfs (`unshare -rm`, `mount -t tmpfs -o casefold`, `chattr +F`): 17 probes (a file and a directory that differ in case, NFC against NFD, sharp s against `SS`, the Kelvin sign, a symbolic link reached under another case, a config stored under another case, ...), 17 identical.
- **Frames**: the plain op of a function that returns a `str` (an unchanged `declarations` that is a string) is a `#str` frame, as `py_call` answers it; the `ordered_` ops answer `json.dumps(result, indent=2)`, the text of the dict in the order Python built it.

## Tools

`rust/parity/tools/generators_5j/`, in the order they are used: `gen_cases.py` writes the cases (`case.json` and any `input/`; `parity.py record` writes `expected/`, `record-rust` the `expected-rust/` of the pins) and a pins file that `register_pins.py` lists in `defects.toml`; `arcs.py` traces the Python arcs per case; `mutants.py` holds the 247 mutants and `run_mutants.py` runs them; `trim.py` picks the kept set; `prove_equivalent.py` checks the claims behind the equivalent mutants; `fuzz.py` is the differential fuzz.

## Verification

Cases: 767 `ps5j-*` function cases (27 pins: `DIV-FLOAT` 6, `DIV-LONE-SURROGATE` 1, `DIV-NESTING` 7, `DIV-NONSTR-KEYS` 13). The full set was committed before the trim: 1,461 cases (commit "record the full pre-trim parity case set of slice 5j"), then 33 more for the first mutant survivors (1,494 in all, and one more later for the last survivor; a second missing key of a registry row, a protected-path list next to a bad prefix list, `block_import: null`, a null `repo_root` next to a blocked import, a config 128 and 200 levels deep, the plain frame of a `str` result); the trim keeps every wrong-type and boundary case, the first case of each (function, Python arc set, output template) group and the first killer of every mutant the kept set would otherwise lose (17 restored). A `sys.monitoring` tracer (`arcs.py`: branch directions, lines, raise sites by class and message template, and the `json.dumps` outcome) over the 8 functions and the 6 functions of `workflow_backlog.py` shows 658 arcs in the full set and the same 658 in the kept set. Every executed line is hit except the `return` of `path_problem`'s case-difference branch (line 430), which no parity case reaches (see "Case-insensitive file systems" above for its unit tests and measurement). The review added two cases after the trim, `ps5j-classify-declared-backlog-decl-protected-paths-int-none` and `-true-none`: a protected-path set without a `str` that `sorted` meets in slot order, not in the list's order. The branch directions that stay one-sided are `except` clauses that catch whatever the `try` can raise (`except Exception` of `declared_paths`, `except OSError` of `path_problem`), the `isinstance(rel, str)` of a path the caller has already type-checked, the test `path in PLAN_STAGE_PROTECTED` of a product path (the two tables are disjoint, `prove_equivalent.py`) and `if under_pages` (the one caller always probes `docs/items/x.md`).

Mutants: 248 hand-written Rust mutants (`mutants.py`: boundaries of the path rule, the order of checks and of dict keys, `setdefault` against `insert`, falsy handling, which stage a refusal names, argument positions and defaults of the ops, messages) run with `parity.py check`, each against the cases of its source file's group and, if it survived, against all of them. The first run, on the full set of 1,461 cases, killed 216 of 248 (31 survivors and one mutant that did not build); the survivors that are not equivalent asked for the 33 added cases and one more (a protected-path list out of order), a no-op mutant was dropped, and the kept set kills 223 of the 247. The review's fixes added `conf-exact-items-insertion-order` (the set iterated in insertion order), which the two `-none` cases kill: the kept set kills 224 of the 248. The 24 survivors are listed below; four of them (`path-unlisted-allowed`, `path-listing-compare-lossy`, `conf-under-pages-always`, `err-code`) are killed by a Rust unit test, and the other 20 are equivalent mutants, each argued (`prove_equivalent.py` for those that range over the code points or the constant tables).

| mutant | why it changes no output |
|---|---|
| `act-already-null-counts` | `target_version` is `"2.1"` or `"2.2"` at that point (the first test), never null, so a missing key never equals it |
| `act-supported-exact-str` | the target is a `str`, and a decoded value equals a `str` only when it is a `str` with the same text |
| `impl-other-prefixes-setdefault` | the other type's deliverable prefixes meet none of the machinery prefixes (`prove_equivalent.py`), so `insert` and `setdefault` agree |
| `impl-shared-prefixes-overrides` | the shared repository prefixes meet no earlier key of the implementation-stage half (`prove_equivalent.py`) |
| `impl-workflow-docs-prefix-overrides` | `docs/ai-workflow/` is no earlier key of the implementation-stage half (`prove_equivalent.py`) |
| `impl-manager-prefix-overrides` | `.workflow-manager/` is no earlier key of the implementation-stage half (`prove_equivalent.py`) |
| `gen-plan-docs-prefix-overrides` | `docs/ai-workflow/` is not among the inherited plan-stage excluded prefixes (`prove_equivalent.py`) |
| `gen-plan-manager-prefix-overrides` | `.workflow-manager/` is not among the inherited plan-stage excluded prefixes (`prove_equivalent.py`) |
| `gen-plan-protected-overrides` | no plan-stage protected document is an inherited excluded path (`prove_equivalent.py`) |
| `gen-product-protected-not-skipped` | no product deliverable path is a plan-stage protected document (`prove_equivalent.py`), so the second test of the skip never holds |
| `cls-entry-error-text` | the arm is `unreachable!`: `py_subscript` answers a present key only for a dict |
| `path-empty-allowed` | the empty path splits into one empty segment, which the segment test refuses (`prove_equivalent.py`) |
| `path-absolute-allowed` | a path with a leading `/` splits into an empty first segment, which the segment test refuses (`prove_equivalent.py`) |
| `path-git-ascii-guard-dropped` | `to_ascii_lowercase` leaves a non-ASCII character alone and none folds into the two names (`prove_equivalent.py`, every code point) |
| `path-unlisted-allowed` | no parity case reaches Python's line 430 (a name `lstat` finds and the listing lacks); the unit test `a_name_lstat_finds_and_the_listing_lacks_is_a_problem` kills it |
| `path-listing-compare-lossy` | no parity case lists a name that differs from the part only in case or in a non-UTF-8 byte; the unit test `a_listed_name_matches_only_byte_for_byte` kills it |
| `cfg-read-error-is-error` | an unreadable config and an empty object (`{}`) both have no `backlog` key, and both give `[]` |
| `cfg-first-duplicate` | a `backlog` that is not an object and no `backlog` both give `[]` (`prove_equivalent.py`, run against `declared_paths`) |
| `conf-under-pages-always` | `_classify_declared_backlog`, the only caller in the parity domain, always probes `docs/items/x.md`, so the item-page branch always runs there; the unit test `item_pages_are_looked_for_only_when_a_probed_path_is_under_the_prefix` kills it |
| `conf-prefix-checked-when-direct` | `(direct \| nonempty) && (direct \|\| p)` is `direct \|\| (nonempty && p)` |
| `err-code` | the `code` attribute of the `BacklogError` is not part of a frame; the unit test `conflicts_name_the_protected_declared_paths` kills it |
| `ops-markdown-ordered` | no case and no Python wrapper calls `ordered_render_registry_markdown` |
| `ops-generate-type-index` | `work_item_type` is keyword-only in Python and in the `ps8_*` wrappers, so no case passes it by position |
| `ops-mapping-registry-index` | `registry` is keyword-only in Python and in the `ps8_*` wrappers, so no case passes it by position |

Differential fuzz against CPython 3.14 (`fuzz.py`, in-process Python against the shim, 20,000 inputs per family, seed 20261207; families cfg, md, reg, map, decl, backlog: 120,000 inputs; then 10,000 per family with a tenth of the mistyped values, `FUZZ_MISTYPE=0.1`, seed 20261208, for cfg, md, reg, map, decl): 0 mismatches. A `sorted()` of a set that mixes `str` with another type is compared by error class only (`DIV-HASH-SEED-ORDER`), and only when both sides name a `str` operand: a set without a `str` must name the same pair. With that narrower mask the `backlog` and `decl` families were run again (20,000 inputs each, seed 20261207): 0 mismatches. The `backlog` family writes a random `WORKFLOW_CONFIG.json` (valid and invalid declarations, bad paths, symbolic links, a file with the case of another) into a fixed working tree and runs both sides there.

`parity.py check` over the whole corpus: 23,674 PASS, 131 DIVERGED, 2 SKIP (`backlog-help`, `protocol-verify-fixture`, `rust-missing`, not this slice; before the two `-none` cases were added); `both` over the slice: 740 PASS, 27 DIVERGED; `coverage` over the `both` and `check` reports: every case ran exactly once.

# Slice 5k: the checkpoint transitions

Reference: `scripts/workflow_state.py` of Workflow 2.29.19 on CPython 3.14 (D-002). Four functions: `_primitive_held` (line 1799), `transition_checkpoint_in_progress` (5245), `complete_checkpoint` (5276) and `enter_self_reviewing_implementation` (5352), with the `_PRE_CHECKPOINT_COMPLETION_PRE_FLIGHT` table (12303) that `complete_checkpoint` dispatches on. Rust: `src/pure_state/checkpoint_transitions.rs`; `_primitive_held` was ported with the lock primitives (slice 3d) as `state_io::PrimitiveHeld` and is reused, not copied. Shim ops in `src/pure_state_ops9.rs` (prefix `pure_state.`, chained from `pure_state_ops8`), Python wrappers `ps9_*` in `rust/parity/adapters/parity_wrappers.py`, cases `ps5k-<function>-*`, tools in `rust/parity/tools/checkpoints_5k/`.

## Inventory

| Python (line) | Rust | Notes |
|---|---|---|
| `_primitive_held` (1799), with `_note_primitive_acquired` (1787) and `_note_primitive_released` (1791) | `state_io::{PrimitiveHeld, note_primitive_acquired, note_primitive_released}` (slice 3d) | see "Lock state" below |
| `transition_checkpoint_in_progress` (5245) | `checkpoint_transitions::transition_checkpoint_in_progress` | the phase is a `frozenset` member (an unhashable phase is `TypeError`); `checkpoints[checkpoint_id] = {...}` replaces an entry in its place, on a dict only |
| `complete_checkpoint` (5276), `_PRE_CHECKPOINT_COMPLETION_PRE_FLIGHT` (12303) | `checkpoint_transitions::{complete_checkpoint, PRE_CHECKPOINT_COMPLETION_PRE_FLIGHT, CompletionPreFlight, SystemPreFlight}` | the registry entry is found lazily (an entry after the match is not read), the id list of the all-complete test eagerly; the obligation dict keeps Python's key identity (`True` and `1` are one key, the first spelling stays); the pre-flight is a seam |
| `enter_self_reviewing_implementation` (5352) | `checkpoint_transitions::enter_self_reviewing_implementation` | the no-op answers the input itself (`Cow::Borrowed`); `registry_completion_status` is the ported one (slice 3c-4a) |

## Lock state

`_held_primitives` is one process-wide list in Python, not thread-local; the Rust held-set is the `static Mutex` registry of `state_io.rs` that every ported lock (`lifecycle_lock`, the guards, the claims) already records into (`STATE_IO.md`). No second representation is added: `PrimitiveHeld::new` notes the pair when the `with` block is entered, and its `Drop` releases the first equal pair, silently when there is none (the `except ValueError: pass`), on every way out of the block: a normal end, an error propagated with `?` and a panic unwinding, as Python's `finally` does for any exception. Python accepts any objects as the primitive and the identity; every caller passes a primitive literal and a path text, so the Rust guard takes `(str, str)` and the op refuses anything else as a bad request: all six `with _primitive_held` sites (lines 1925, 3701, 5492, 5947, 7891, 9848) pass a literal and `str(path)`, and a value of another type can reach only `_note_primitive_released` (3902, 7097), never the context manager. The `ps5k-primitive-held-*` cases are the first parity cases of the context manager itself: they run scripts of nested and sequential holds, raises inside and after a hold, a release of the pair inside its own hold (the exit then finds nothing), a release of a pair never held, duplicates (the first match goes) and identities that differ by a prefix or by case, and compare the held-set at each step and after.

## What reaches IO

Only `complete_checkpoint`, and only for a registry entry that declares a truthy `completion_obligations`: `Path(repo_root).resolve()` (`pyfmt::os::py_realpath`, so a NUL in the root is the `ValueError` of `lstat`) and, for `WFO-LEDGER-COVERAGE`, `_pre_flight_wfo_ledger_coverage` (slice 5e: the plan's reconciliation table and the ledger files read from the working tree, each evidence test run by the evidence driver in a temp root). In the module that call is the `CompletionPreFlight` seam, which is called only for an id the table holds; `SystemPreFlight` is the production pre-flight (the 5e function with a `python` runner and a temp root) and the unit tests use a fixed one. Everything else reads and writes only the decoded state and registry.

## Differences and notes

- **Arguments**: the state and the registry are any decoded value (a hand edit), and every wrong type raises CPython's exception at the same point (`pyfmt::ops`, the `set_item`/`setdefault`/`subscript_mut` of slice 5g). The work item id, the checkpoint id, the start commit, the time and `repo_root` come from the commands and are `str`; the ops refuse another type as a bad request. `checkpoint_id` is a `&str`, as in `claim_checkpoint` (slice 5e): a registry id of another type can reach these functions in Python through `select_next_checkpoint`; the Rust signature takes a `&str`, as `claim_checkpoint` (slice 5e) does.
- **`DIV-NESTING`**: a state nested deeper than the writer's 127 levels is returned by Python and refused by the Rust writer when the result is dumped (pinned at 200 levels, `ps5k-*-pin-deep*`; the cases that raise before the dump agree at that depth). Above the depth `copy.deepcopy` can copy, between 400 and 600 levels (measured: 300 and 400 agree with the 200-level pins, 600 and 990 do not), Python raises `RecursionError` at the `copy.deepcopy` of the state (lines 5261, 5338 and 5419: in `transition_checkpoint_in_progress` it runs before the phase check), so a refused phase is `RecursionError` in Python and `IllegalCheckpointStartPhaseError` in Rust, and an accepted phase is `RecursionError` in Python and the returned state in Rust (the shim's dump then refuses it as `ValueError: the state nests deeper than 127 levels`); four more pins at 600 levels, `ps5k-*-pin-deepcopy-*`. `enter_self_reviewing_implementation` in a refusing phase makes no copy and agrees at every depth. Both sides end in a refusal, and a caller that persists through the canonical writer cannot tell them apart.
- **Frames**: a returned state is `json.dumps(state, indent=2)`, so the key order Python built is compared. `complete_checkpoint` runs in a private temp root like the 5e ops (`{result|raised, tmp}`); `enter_self_reviewing_implementation` answers `{same, state}`, `same` being `result is state`, or `{raised, outstanding_checkpoint_id}` for `IncompleteCheckpointsForSelfReviewError`, whose attribute keeps the registry's id as written (`WorkflowError::incomplete_checkpoints_for_self_review_with_id`; an int stays an int).
- **Python branch directions that stay one-sided**: the `except ValueError` of `_note_primitive_released` always matches (`list.remove` raises nothing else), and CPython 3.14 guards its inlined `all(...)` of `complete_checkpoint` with a test that `all` is still the builtin.

## Tools

`rust/parity/tools/checkpoints_5k/`, in the order they are used: `gen_cases.py` writes the cases (`case.json` and any `input/`; `parity.py record` writes `expected/`, `record-rust` the `expected-rust/` of the pins) and a pins file that `register_pins.py` lists in `defects.toml`; `arcs.py` traces the Python arcs per case; `mutants.py` holds the mutants and `run_mutants.py` runs them; `trim.py` picks the kept set; `fuzz.py` is the differential fuzz.

## Verification

Cases: 458 `ps5k-*` function cases (`primitive-held` 24, `transition` 121, `complete` 186, `enter` 127; 8 `DIV-NESTING` pins: four at 200 levels and four at 600, above what `copy.deepcopy` copies). The review fixes added six after the trim: two for the eager id list (a malformed registry entry after an incomplete id, `ps5k-complete-wrong-registry-entry-after-incomplete-*`) and the four 600-level pins. The full set was committed before the trim: 739 cases (commit "record the full pre-trim parity case set of slice 5k"), then 2 more for the first mutant survivor (a repository root holding a NUL, with and without a declared obligation: Python resolves the root only for an obligation), 741 in all; the trim keeps every wrong-type and boundary case, the first case of each (function, Python arc set, output template) group and the first killer of every mutant the kept set would otherwise lose (8 restored). A `sys.monitoring` tracer (`arcs.py`: branch directions, lines, raise sites by class and message template, and the `json.dumps` outcome) over the six functions (`_primitive_held` and its two helpers, the three transitions, and their generator expressions) shows 233 arcs in the full set and the same 233 in the kept set. Every executed line is hit; the two one-sided branch directions are the ones named above.

Mutants: 98 hand-written Rust mutants (`mutants.py`: the revision step and its default, the phase checks and whether they hash, the order of writes and of dict keys, `setdefault` against a fresh entry, the lazy registry lookup against the eager id list (`complete-ids-merged-loop` reads each `id` inside the all-complete loop and is killed only by the two cases of a bad entry after an incomplete id), falsy handling of the obligations, the obligation dict's key identity, the root resolution, messages and classes, and nine mutants of the `state_io.rs` held-set: noting, releasing the first, the last or every match, matching on one half of the pair, order) run with `parity.py check`, each against the cases of its source file's group and, if it survived, against all of them. The first run, on the full set of 739 cases, killed 88 of 97 (7 survivors, two mutants that did not build and were rewritten); the one survivor that is not equivalent (`obl-root-resolved-early`) asked for the two NUL-root cases, and the kept set kills 91 of the 97; the review's `complete-ids-merged-loop` (the 98th) is killed by the two new cases, so 92 of 98. The 6 survivors are equivalent mutants, each argued below; one of them (`put-first-value`) is killed by a Rust unit test instead.

| mutant | why it changes no output |
|---|---|
| `start-message-unsorted` | `CHECKPOINT_START_LEGAL_PHASES` has one member, so its sorted list is its list |
| `start-entry-after-current` | the work item is a dict by then (its `.get` succeeded), so writing `current_checkpoint_id` cannot fail, and the two writes go to different dicts |
| `spec-match-exact-str` | the checkpoint id is a `str`, and a decoded value equals a `str` only when it is a `str` with the same text |
| `obl-empty-root-kept` | `realpath` of the empty path and of `.` both start at the working directory and have no component to resolve |
| `complete-ids-lazy` | the loop already ends at the first incomplete id (`break`), so stopping the iteration there too changes nothing |
| `put-first-value` | equal keys of the obligation dict always carry equal values (an unbound id the one-element list, the only bound id the same pre-flight over the same tree); the unit test `an_equal_obligation_key_keeps_its_first_spelling_and_takes_the_last_value` kills it with a pre-flight that answers differently on each call |

Differential fuzz against CPython 3.14 (`fuzz.py`, in-process Python against the shim, 20,000 inputs per family, seed 20261207; families start, complete, enter, held: 80,000 inputs): 0 mismatches. The state and registry families draw work items with shuffled keys, statuses, revisions, dependencies and obligation lists, each value mistyped at a rate; the held family draws nested scripts of holds, notes, releases and raises.

`parity.py both` over the slice: 450 PASS, 8 DIVERGED; `check` over the whole corpus, after the merge of main (slice 5j) and the review fixes: 24,126 PASS, 139 DIVERGED, 2 SKIP (`backlog-help` and `protocol-verify-fixture`, `rust-missing`, not this slice); `coverage` over the slice's `both` and `check` reports: every case ran exactly once.

# Slice 5m: the approval basis and the technical-approval transitions

Reference: `scripts/workflow_state.py` of Workflow 2.29.19 on CPython 3.14 (D-002). Six functions: `validate_user_confirmation` (line 14347), `resolve_approval_basis` (14417), `resolve_policy_approval_basis` (14485), `record_technical_review_block_pin` (14668), `apply_technical_approval` (14843) and `mark_technical_approval_stale` (15111). Every helper they call was already ported: `validate_approval_record` (`validate_leaf`), `is_technical_review_block_pinned` (`gate_reach`), the revision step (`review_stages::py_plus_one`) and the dict writes of slice 5g; `build_approval_record` is not called by any of them. Rust: `src/pure_state/approval_basis.rs`. Shim ops in `src/pure_state_ops11.rs` (prefix `pure_state.`, chained from `pure_state_ops9`), Python wrappers `ps11_*` in `rust/parity/adapters/parity_wrappers.py`, cases `ps5m-<function>-*`, tools in `rust/parity/tools/approval_5m/`.

## Inventory

| Python (line) | Rust | Notes |
|---|---|---|
| `validate_user_confirmation` (14347) | `approval_basis::validate_user_confirmation` | the three arguments are any decoded value; see "What a confirmation must say" |
| `resolve_approval_basis` (14417) | `approval_basis::{resolve_approval_basis, ApprovalBasisInputs}` | keyword-only in Python, a struct here; every argument is any decoded value, `pinned_block` defaults to `False` |
| `resolve_policy_approval_basis` (14485) | `approval_basis::resolve_policy_approval_basis` | the stage is a dict key (an unhashable one is that `TypeError`); the pins are read lazily, the unmet requirements eagerly |
| `record_technical_review_block_pin` (14668) | `approval_basis::record_technical_review_block_pin` | a repeat pin answers the input itself (`Cow::Borrowed`), as Python returns the same object |
| `apply_technical_approval` (14843) | `approval_basis::apply_technical_approval` | the record is validated before the state is read |
| `mark_technical_approval_stale` (15111) | `approval_basis::mark_technical_approval_stale` | an absent and a `null` record are the same refusal |

## What a confirmation must say

This is the second control of the user-only guard (D2), and the port keeps it exactly as weak as Python's. In order:

1. The stage must be one of `plan`, `implementation`, `acceptance`, compared as the exact `str` (no case folding, no trimming): anything else is `InvalidApprovalRecordError: unknown approval stage: <repr>`, an unhashable stage the `frozenset` `TypeError` (`cannot use 'list' as a set element ...`). This runs before the text is looked at, so a bad stage with an empty text is the stage error.
2. A falsy text of any type (`None`, `""`, `0`, `False`, `[]`, `{}`) and a `str` that `str.strip()` empties (Python's whitespace: the ASCII whitespace, `\x1c` to `\x1f`, `\x85`, `\xa0` and the Unicode spaces, `pyfmt::py_strip`) are `UserConfirmationRejectedError: user_confirmation is empty -- must name work_item_id <repr> and stage <repr> explicitly`. A zero-width space, a BOM, `᠎` or `\x00` is not whitespace, so such a text is not empty and fails the id test instead. A truthy text that is not a `str` is `AttributeError: '<type>' object has no attribute 'strip'`.
3. The work item id must occur in the text as a substring (`work_item_id in text`, code-point exact, case-sensitive, no normalisation): `milestone-80`, `xmilestone-8x` and `implementationmilestone-8` all name `milestone-8`, the empty id is in every text, and `MILESTONE-8`, a lookalike hyphen or letter, a zero-width or soft hyphen inside the id, or the other Unicode normal form are not it. A non-`str` id is `TypeError: 'in <string>' requires string as left operand, not <type>`. The refusal is `... does not name work_item_id <repr>: <repr of text>`.
4. The stage must occur in the text as a substring in the same way, anywhere (before the id, inside the id, inside another word: `implementations`, `reimplementationed`, `legacy-plan` for `plan`); the refusal is `... does not name stage <repr>: <repr of text>`.

The two refusals are checked id first, so a text missing both names the id. The id and the stage may be the same characters (`plan` and `plan`). Rust's `str::contains` on UTF-8 matches exactly the code-point substrings of Python's `in` (UTF-8 is self-synchronising, and a lone surrogate cannot reach a Rust `String`, `DIV-LONE-SURROGATE`).

`resolve_approval_basis` decides in this order: a truthy `pinned_block` (any truthy value, not only `True`) is `BlockCannotApproveError` naming `<str(id)>/<str(stage)>` and the current bundle's repr, before anything else is read, even a bad stage or a missing confirmation; then a status equal to the exact `str` `"BLOCK"` (not `block`, not `" BLOCK"`, not `["BLOCK"]`) is the other `BlockCannotApproveError`; then `user_confirmation or ""` is validated as above for every basis; then `EXTERNAL_APPROVE` when the status is exactly `"APPROVE"`, the feedback bundle id is not `None` and it is `==` the current one (Python equality: `1 == True`, equal lists and dicts in any key order, `"" == ""`), else `USER_OVERRIDE`. `resolve_policy_approval_basis`: the stage selects the gate (`plan` -> `plan_approval`, `implementation` -> `technical_approval`; `acceptance` is refused), the work item is subscripted for both stages, an implementation-stage pin whose `bundle_id` equals (`==`, so two missing bundle ids match as `None == None`) the evaluation's is `BlockCannotApproveError`, then an evaluation of another gate, then one whose `mode` is not exactly `"automatic"` or whose `satisfiable` is falsy, is `GateNotSatisfiableError`; only then `POLICY_SATISFIED`.

## What reaches IO

Nothing: the six functions read and write only the decoded values they are given.

## Differences and notes

- **Arguments**: the work item id of the four state functions, the pin's bundle and content ids and the time come from the commands and are `str`; the ops refuse another type as a bad request. Everything else is any decoded value and raises CPython's exception at the same point (D-011).
- **`DIV-NESTING`**: a work item nested 128 to 1000 levels is returned by the three transitions in both and refused by the Rust writer when the shim dumps it (pinned at 200 levels, `ps5m-{pin,apply,stale}-pin-deep`). At 600 levels Python's `copy.deepcopy` raises `RecursionError` where Rust returns the state for the writer to refuse (`ps5m-*-pin-deepcopy-600`). A repeat pin makes no copy, so Python dumps the 600-level state it returns and the Rust writer refuses it (`ps5m-pin-pin-already-pinned-deep-600`). Every refusal raised before the copy (an invalid record, no record to stale, a malformed pin list) agrees at 600 levels; `resolve_policy_approval_basis` copies nothing and agrees too.
- **Frames**: a returned state is `json.dumps(state, indent=2)`, so the key order Python built is compared (an existing `technical_approval`, `phase` or `status` keeps its place, a new key goes last). `record_technical_review_block_pin` answers `{same, state}`, `same` being `result is state`.
- **`apply_technical_approval`** stores the record object itself in the new state in Python (not a copy); nothing can observe the sharing through the returned value.

## Tools

`rust/parity/tools/approval_5m/`, as in slice 5k: `gen_cases.py` writes the cases and a pins file for `register_pins.py`; `arcs.py` traces the Python arcs per case; `mutants.py` holds the mutants and `run_mutants.py` runs them; `trim.py` picks the kept set (it also keeps every `validate_user_confirmation` case); `fuzz.py` is the differential fuzz.

## Verification

Cases: 667 `ps5m-*` function cases (`confirm` 191, `basis` 67, `policy` 200, `pin` 71, `apply` 74, `stale` 64; 7 `DIV-NESTING` pins). The full set of 817 was committed first (commit "record the full pre-trim parity case set of slice 5m"), then 7 more for the first mutant survivors (an id with a leading or trailing space, the plan stage on a broken state, a malformed pin read before a malformed evaluation), 824 in all. The trim keeps every wrong-type and boundary case, the whole adversarial confirmation set (near misses of the id and the stage, case variants, whitespace of every kind and characters that are not whitespace, Unicode lookalikes, normal forms and ligatures, other ids and stages, the id inside a longer id, wrong types), the first case of each (function, Python arc set, output template) group and the first killer of every mutant (10 restored). A `sys.monitoring` tracer (`arcs.py`) over the six functions shows 295 arcs in the full set and the same 295 in the kept set; every line is hit and every branch goes both ways.

Mutants: 105 hand-written Rust mutants (`mutants.py`: the stage check and its order, case folding, trimming and token matching of the id and the stage, `strip` against Rust's and ASCII trimming, the falsy test, the order and texts of every refusal, the pin and `BLOCK` order and truthiness, the `or ""`, strict against Python equality of the bundle ids, the `None` test, the gate map, the lazy pins and the eager requirements, the read order of a pin and the evaluation, `setdefault`, the pin's key order, the revision step, the phase and status texts, the record check's order, and two in the ops). On the full set of 817, 100 of 105 were killed; the 7 added cases kill three more, and one survivor was a mutant that changed nothing and was rewritten (`confirm-stage-check-after-text` now raises the empty refusal before the stage check, and is killed). Every mutant was rerun against the kept set, which kills 104 of the 105; the one survivor is equivalent:

| mutant | why it changes no output |
|---|---|
| `basis-confirmation-not-or-empty` | it passes a falsy non-`None` confirmation (`False`, `0`, `[]`, `{}`) to `validate_user_confirmation` instead of `""`; that function refuses every falsy text with the same empty refusal, whose message names only the id and the stage, never the text |

Differential fuzz against CPython 3.14 (`fuzz.py`, in-process Python against the shim, 20,000 inputs per family, seed 20261207; families confirm, basis, policy, transitions: 80,000 inputs): 0 mismatches. The confirm family assembles texts from the id, the stage, near misses (case, lookalikes, dropped, doubled and inserted characters, random code points), 21 whitespace and 19 non-whitespace characters, other ids and stages, with wrong types at a rate (20,000: 8,450 accepted, 8,219 `UserConfirmationRejectedError`, 1,984 `InvalidApprovalRecordError`, 1,033 `TypeError`, 314 `AttributeError`); the basis family draws statuses, bundle ids, pins and confirmations the same way (388 `EXTERNAL_APPROVE`, 5,311 `USER_OVERRIDE`, 4,837 `BlockCannotApproveError`); the policy and transitions families draw states, pins, evaluations and records with each value mistyped at a rate.

`parity.py both` over the slice: 660 PASS, 7 DIVERGED, and `check` the same; `check` over the whole corpus, after the merge of main (slice P3): 25,202 PASS, 152 DIVERGED, 2 SKIP (`backlog-help` and `protocol-verify-fixture`, `rust-missing`, not this slice); `coverage`: every case ran exactly once.
