# Slice P5f: functional review and completion

The reference is `scripts/workflow_protocol.py` rows 37, 38, 38a–38i, 39 and 40, and the
acceptance and policy accessors on `_Context`. The two phases are fully
answered across governing versions `"1"`, `"2.1"` and `"2.2"`. Row 38b is
specific to `"1"` and row 38c to `"2.1"` and `"2.2"`. At
`MILESTONE_COMPLETE`, row 38d precedes 40.

| Row | Disposition and reason | Condition and native callee |
| --- | --- | --- |
| 37 | Automatic, `functional_checklist_due` | `git_transitions_5d::discover_current_functional_checklist_evidence` finds the round's first-parent evidence. If present, compare its blob with text-mode `git hash-object -- docs/ACTIVE_MILESTONE.md` for a regular file. A missing file or nonzero hash exit gives no worktree blob. |
| 38 | Automatic, `functional_findings_to_apply` | `fingerprint_io::resolve_feedback_dir` reads the repo's layout. If its `FUNCTIONAL_REVIEW.md` is a regular file, `fingerprint_git::assert_functional_review_not_already_consumed` checks the marker. `FunctionalReviewAlreadyAppliedError` is a declared acceptance refusal and falls through. |
| 38a | Blocked, `plan_content_drifted` or `registry_unreadable` | `pure_state::completion::resolve_own_registry_completion_status` reads the item's registry and verifies plan-approval coverage. `StalePlanApprovalRegistryReadError` and `RegistryCoverageError` have their own reasons and remedies. |
| 38b and 38c | Blocked, `v1_state_not_advanced` or `registry_incomplete` | Reuse the memoized completion tuple. The first names the v1 limitation. The second offers user-only `implementation.resume` ahead of the functional alternatives. |
| 38d | Automatic, `pr_query_due` or `pr_review_actionable` | `gate_policy_evidence::is_retired_legacy_item` and `gate_evidence_of` guard the calls. `gate_policy_history::effective_policy` supplies the policy. `gate_policy_evidence::pr_query_trigger` takes precedence over `gate_policy_evidence_git::actionable_pr_keys`. The latter reports sorted, distinct causes. |
| 38e | External gate, `functional_evidence_needed` | Automatic acceptance with its base requirements met and functional evidence still obtainable. |
| 38f | External gate, `pr_evidence_needed` | Automatic acceptance with its base and functional requirements met, no query pending, and an obtainable missing or non-current PR fact or pending CI. |
| 38g | External gate, `pr_approval_needed` | `requires_pr_approved` and a stored fact with no newer report. The human branch calls `gate_policy_evidence_git::pr_approved_requirements`. The automatic branch checks the acceptance evaluation and PR obtainability. |
| 38h and 38i | Validation, `policy_satisfiable`, or blocked, `gate_evidence_unmet` | On automatic acceptance, use the evaluation's current and after-query satisfiability in 38h. Row 38i is the remaining automatic case and lists the unmet requirements in order. |
| 39 and 40 | Human gate, `functional_review_due`, or complete, `milestone_complete` | The unconditional fallbacks. Row 39 puts `milestone.accept` ahead of the two functional alternatives. |

The rows read the shared `_Context` accessors slice P5c ported (`Context::effective`,
`gate_mode`, `gate_evaluation`, `policy_object` and `resolver_id`): the acceptance rows evaluate
`gate_mode("acceptance")` and `gate_evaluation("acceptance")` (memoized under the key
`acceptance`), row 38d reads `effective()["policy"]` and `policy_object("pr_review",
"automatic")`, and row 38 resolves the feedback directory with the state key, as Python's
`ctx.work_item_id`. The policy object keeps the source, digest, gate, mode and any gate-lowering
event. A Workflow exception outside the row's declared classes becomes `condition_refused`. A
builtin or a subprocess exception propagates, including a failed Git history lookup in 37. The
acceptance evaluation rereads the policy; when that read returns a human evaluation after the
row's automatic-mode check, Python's lookup of a required requirement raises `KeyError`, and so
does the port. The registry memo is `resolve_own_registry_completion_status`, so
`snapshot.registry_complete` stays null as in Python. These rows read the working tree and Git
history. Their decisions can request a PR query, which the action performs.

## Rebuilt on main

The slice was built before slices P5b-2, P5c, P5d, P5e and P6 landed and was merged with main
afterwards. Its table is the last of `ROW_TABLES`, and `PENDING_ROWS` is empty: every catalogue
row is ported (`protocol_rows`' `every_catalogue_row_is_ported`; a row id outside the catalogue
still names no slice, `a_row_outside_the_catalogue_names_no_slice`). The boundary generator
accepts an empty `PENDING_ROWS`, and its fixture uses its actual base commit in Python and Rust so
row 37 can walk `base..HEAD`: against main, twelve entries of the 120-entry table change, both
marker states at every version answering row 37 at `AWAITING_FUNCTIONAL_REVIEW` and row 40 at
`MILESTONE_COMPLETE`, and no entry is a `NotImplementedError` any more. The P5a sentinel case
`protocol-p5a-op-next-action-unported-row-p5f` now runs the Rust side (row 40); the P5a
generator says so, and its two P5d sentinel lines now match the committed cases, which already
ran the Rust side. The slice adds no shim op (its cases run P5a's `decide`,
`evaluate_catalogue` and `op_next_action`): `an_unknown_protocol_op_still_fails_as_before` lists
`protocol.p5f_*` names among the unknown ops.

## Divergences

No new divergence class; the three registered ones at the JSON files these rows are the first of
`next-action` to read at their phases. The list is complete in files and in encodings: it was
found by tracing every `json.loads` of the frozen Python while the full corpus ran, by row, with
the type of its argument. Rows 1 to 6 read none of these files at `AWAITING_FUNCTIONAL_REVIEW` or
`MILESTONE_COMPLETE` (the state read of `op_next_action`, slice P3's, comes before any row). The
checklist, the findings file and the consumed marker are read as text or hashed (no JSON), and
the requirements mapping is not read by any row of this slice. Two of the files are read as
bytes, the state file (row 38's layout read) and the artifact declarations: there Python decodes
an encoded surrogate (the bytes `ED A0 80` in a string or a key) with `surrogatepass`. The Rust
readers refuse what Python's `json.loads` reads: a float (`DIV-FLOAT`, D-007), a lone surrogate,
as an escape or as encoded bytes (`DIV-LONE-SURROGATE`, D-006), and more than 1,000 levels
(`DIV-NESTING`, D-011); the canonical writer behind the policy digest refuses 128 levels (D-008).
In every pin the Rust side fails closed (an exception frame at `decide` and at the other
callers' operations, `internal_error` with exit 1 at the CLI, `state_unreadable` through
`op_next_action`); it never answers a decision where Python answers one.

| site | first read | Python | Rust |
|---|---|---|---|
| the state file on disk (the argument clean), escape or bytes | row 38's `resolve_feedback_dir` (the layout read) | row 39 | `ValueError`: an exception frame at `decide` |
| a state file that is `1.5` or `"\ud800"`, or whose layout is `1.0` | the same | `condition_refused` at row 38 | the reader's `ValueError` |
| the state file read as the state (`op_next_action`, root `.`) | slice P3's state read, before any row | row 39 or 40 | `ProtocolError` `state_unreadable` |
| the item's registry, committed and covered by the plan approval | row 38a's `resolve_own_registry_completion_status` | row 39 | `ValueError` at `decide`, `internal_error` at the CLI |
| the working-tree `GATE_POLICY.json` | `effective_policy`: row 38e's `gate_mode`, or row 38d's with a pull-request fact (either phase) | row 38e or 38d; `UnicodeEncodeError` for a lone surrogate inside an object (the digest) | the same |
| a committed version of `GATE_POLICY.json` | `effective_policy`'s virtual floor (`observed_file_versions`) | row 38h | the same |
| the committed state blobs of an adoption's history | `effective_policy`'s history (`_parse_gp`) | row 38h | the same |
| the artifact declarations, committed and covered by the technical approval (escape, float, nesting) | the acceptance evaluation's `approval_is_current` (row 38e), row 38g's `pr_approved_requirements` (a human acceptance), row 38d's `actionable_pr_keys` | row 38e, 38g or 40 | the same |
| the working-tree artifact declarations with an encoded surrogate in a value or a key (the technical approval stays current: Python hashes the classification, not the file) | the same | row 38e, 38h or 38g | the same |
| the registry and the declarations, through the acceptance evaluation's other callers | `gate_policy.evaluate_gate("acceptance")`, `acceptance_gate_report` | the evaluation, the report | `ValueError` (the report: `{"raised": "ValueError: ..."}`) |

Python's acceptance evaluation catches any exception of `approval_is_current`, of the registry
requirement and of a functional record's identity (`except Exception`) and reads it as an unmet
requirement. The port's refusal of its JSON domain is no Python exception, so those three sites
of `gate_policy_evidence_git.rs` let it through. The check is typed, not textual: the readers
these sites reach (of text and of bytes) and the canonical writers mark the `ValueError` of a
refusal where they raise it (`WorkflowError::domain_refusal`, the `__parity_domain_refusal__`
attribute; through `From<LoadsError>` and `WorkflowError::from_json_error`), and
`Error::is_parity_domain_refusal` reads the mark. Two conversions elsewhere still raise a refusal
as an unmarked `ValueError`: `state_io.rs`'s `loads_raw` (the bytes path of the claims, leases,
guards and views) and `pure_state/reconciliation.rs`'s `read_json_from_working_tree`; neither is
reached from the three sites, and moving them to the marked conversion is left to the post-port
refactor. What Python also raises is still swallowed as Python swallows it, and the controls hold
that at `decide`, `evaluate-gate` and `agr`: an embedded NUL (`flow-head-nul`,
`base-commit-nul`), and `control-*`, declarations that are invalid JSON, hold a 4,301-digit
integer, are not UTF-8 (a `UnicodeDecodeError` that carries an attribute) or are UTF-16, a
registry with a 4,301-digit integer or encoded surrogate bytes (not UTF-8 to the text reader), and
an unknown flow head or base commit. Without the re-raise the declarations pins answered row 38i
instead of failing closed. The D-008 writer refusal cannot be reached at these sites (the
identity's canonical projection has a fixed depth); the check covers it anyway.

The identity site is reached by a refusal `approval_is_current` did not raise when the item's
`work_item_id` field differs from its state key: `approval_is_current` reads the declarations of
the field's id, a functional record's `identity_at` those of the key. With the field's
declarations clean (the approval current) and a refusal in the key's, Python answers with the
approval current and the flow stale (row 38e at `decide`); Rust raises at the identity site. This
is pinned at `decide`, `evaluate-gate` and `agr` (`protocol-p5f-*-identity-site-*-divergence`,
with the clean `identity-site-clean` passing). The CLI never gets there: its state validation
refuses a field that differs from the key (`state_invalid`) on both sides.

The re-raise is not specific to `next-action`. Every caller of the acceptance evaluation now
raises the refusal where it answered with an unmet requirement before, and where Python answers:
`gate_policy.evaluate_gate("acceptance")`, `acceptance_gate_report` (its frame holds the raised
error), `assert_acceptance_evidence_current` and, through it, `apply_acceptance_satisfaction` and
`/satisfy-gate acceptance`, and the acceptance stage of `build_policy_approval_record` and
`assert_policy_still_satisfied`. The first two are pinned (`protocol-p5f-evaluate-gate-*` and
`protocol-p5f-agr-*`: the registry with a float and with 1,001 levels, which is the only way to
reach the registry site, since row 38a refuses first in `next-action`; the declarations with a
float and with an encoded surrogate); the others call the same evaluation.

The state file's divergence through the CLI is pinned by `op` cases, not CLI cases: the Rust
CLI's `state_unreadable` names the file by its absolute path. The other sites are CLI cases too:
neither side's output holds an absolute path there. Both sides agree at 900 and 128 levels in the
state file, at 128 in the registry and the declarations and at 127 in the policy, and on an
integer member of the state file read by `op_next_action` (the boundary cases that pass).

Pinned by 73 cases with `expected-rust/`:

- `DIV-FLOAT` (30): `protocol-p5f-decide-state-file-{float,nan,exponent,top-level-float,
  layout-float}-divergence`, `protocol-p5f-op-next-action-state-file-float{,-complete}-divergence`,
  `protocol-p5f-{decide,e2e}-registry-float-divergence`, `protocol-p5f-decide-policy-{float,nan,
  exponent,float-pr-query,float-complete}-divergence`, `protocol-p5f-e2e-policy-float-divergence`,
  `protocol-p5f-{decide,e2e}-policy-committed-version-float-divergence`,
  `protocol-p5f-{decide,e2e}-policy-history-state-float-divergence`,
  `protocol-p5f-{decide,e2e}-artifacts-float-divergence`,
  `protocol-p5f-decide-artifacts-float-{human-pr,complete}-divergence`,
  `protocol-p5f-{evaluate-gate,agr}-{registry,artifacts}-float-divergence`,
  `protocol-p5f-{decide,evaluate-gate,agr}-identity-site-float-divergence`.
- `DIV-LONE-SURROGATE` (29): `protocol-p5f-decide-state-file-{lone-surrogate,lone-surrogate-key,
  top-level-lone-surrogate,bytes-surrogate}-divergence`,
  `protocol-p5f-{decide,e2e}-registry-lone-surrogate-divergence`,
  `protocol-p5f-decide-policy-lone-surrogate-divergence`,
  `protocol-p5f-{decide,e2e}-policy-lone-surrogate-top-level-string-divergence`,
  `protocol-p5f-{decide,e2e}-artifacts-lone-surrogate-divergence`,
  `protocol-p5f-{decide,e2e}-artifacts-bytes-surrogate{,-flow,-flow-stored,-key,-human-pr}-divergence`,
  `protocol-p5f-{evaluate-gate,agr}-artifacts-bytes-surrogate-divergence`,
  `protocol-p5f-{decide,evaluate-gate,agr}-identity-site-{lone,bytes}-surrogate-divergence`.
- `DIV-NESTING` (14): `protocol-p5f-decide-state-file-nesting-1001-levels-divergence`,
  `protocol-p5f-{decide,e2e}-registry-nesting-1001-levels-divergence`,
  `protocol-p5f-{decide,e2e}-policy-nesting-{128,1001}-levels-divergence`,
  `protocol-p5f-{decide,e2e}-artifacts-nesting-1001-levels-divergence`,
  `protocol-p5f-{evaluate-gate,agr}-registry-nesting-1001-levels-divergence`,
  `protocol-p5f-{decide,evaluate-gate,agr}-identity-site-nesting-1001-levels-divergence`.

The acceptance helpers also have branches for other gates and non-production injected values.
With a stable repository, 38a–38c guard the checkpoint requirement before the acceptance
evaluation, and the same effective policy that enables automatic 38g also creates its
`pr_approved` requirement. The branch audit reached both directions of every other predicate and
local helper condition.

The cases mirror the P5f decisions of `TestFixedRows`, `TestFunctionalRows`,
`TestRaisingConditions`, `TestDeclaredCalls`, `TestAcceptanceRows`,
`TestAllHumanEquivalence` and the row 38c envelope of
`TestUnaware1_1Consumer`. The file-tree snapshots cover P5f's part of
`TestNeverWrites`. The cases use repository-backed conditions and stored PR
facts. Command execution and guard agreement in `TestCommandAgreement` and
`TestRemedyCommands`, query and remedy execution in
`TestTriggerAndRemedyRuns`, reconciliation in
`TestNewActionEdgesAndReconcile`, consumer behavior in `TestUnawareConsumer`,
and writer and lifecycle sequences in `TestWriterSequencesEndOnLegalEdges`,
`TestLifecycleEndToEnd2_2`, `TestLifecycleEndToEndV1`,
`TestAutomaticLifecycle`, `TestMixedLifecycle` and `TestAllHumanLifecycle`
remain outside this slice's decision corpus. That includes the promotion
writer exercised by `TestFunctionalRows`.

## P5f parity evidence

The full generated corpus has 453 cases: 380 PASS and the 73 pins DIVERGED. The trim keeps 351
(237 decide, 42 catalogue evaluations, nine state-file reads, 23 CLI runs, 20
`evaluate_gate("acceptance")` and 20 `acceptance_gate_report` cases). By rule it keeps the pair
matrix, the CLI, `op`, `evaluate-gate` and `agr` cases, every pin, every case with a chmod map or
an input that is a symbolic link, empty, not UTF-8 or a directory where a file is expected
(`findings-directory`), and every case whose label carries a value-level token (`flat`,
`lowercase`, `uppercase`, `crlf`, `cr`, `bom`, `empty`, `int`, `null`, `absent`, `padded`,
`space`, `prefix`, `nul`); then the first case of each output template, the cases the measured
arcs need and a witness for every killed mutant. `checklist-filter-normalizes` gives the
checklist the `ident` attribute through a `.gitattributes` committed in its repository spec: the
working-tree file holds the expanded `$Id: <blob> $`, which `git hash-object` collapses to the
committed blob. Its recorded copy of the file round-trips through the same attribute in this
repository (the `$Id$` stored here expands to the blob it was collapsed from), so the case is
kept. The full and kept sets each reach the same 1,233 arcs across the predicates, accessors and
condition functions (546 line, 408 branch, 279 exception).

The exact-oracle run compared 25,000 inputs at seed 20261209 with zero mismatches; 21,182 were in
the two P5f phases, and the inputs vary the marker (CRLF, CR, a BOM, upper case), the checklist
(CR, a BOM) and the layout's case. With no pending row the oracle is the original catalogue.

Both case sets kill the same 95 of the 107 Rust mutants (`mutants.py`): this slice's 58 and the
49 of the cross-review. The value-level ones (`val-*`) also edit the callees and shared code the
rows read: the consumed marker's match (empty, case-folded, by prefix, unstripped, a BOM
stripped), the checkpoint status (case-folded, trimmed), an empty checklist or findings file
taken for none, the id taken from the item's `work_item_id` field instead of the state key (the
argument's item, and the item of the state file on disk the layout is read from), the snapshot
reading this slice's registry memo, row 38d yielding to completion, and the checklist blob and
revision compared loosely; another mutant drops the lowering from slice P5c's `policy_object`,
which these rows share. The cross-review's mutants edit the typed matcher (never, any
`ValueError`, any class, the readers' or the writers' mark dropped, the attribute test
replaced by the message), the three re-raise sites (dropped, raising everything, a fail-open
value: the registry "met", the approval "current", the identity the anchor's) and the rows (the
checklist test following no symlink, `hash-object --no-filters`, `exists` for `is_file`, the
remedies' id from the item field at rows 38c, 38g and 38i, and the texts). The id-field cases
(`id-field-other-row-38c` with a registry that declares the field's id, `-row-38g-human`,
`-row-38i`), `checklist-symlink`, `checklist-filter-normalizes`, `findings-directory`, the
identity-site pins and the `flow-head-nul`/`base-commit-nul` controls kill them. Three more test
the mark's over-catch: a `JSONDecodeError` or the integer digit limit's `ValueError` marked, and
any attribute taken for the mark (the `UnicodeDecodeError` carries one); the `control-*` cases
kill them.

Eleven are equivalent (`mutants.py`, `EQUIVALENT`):
- `functional-ignore-base`, `base-ok-or`, `functional-ignore-already-passed`: the registry guard
  has established terminality before 38e, and the evaluator makes functional evidence obtainable
  only with a current technical approval and an unmet functional requirement.
- `val-acceptance-missing-requirement-unmet`: `evaluate_gate` and `gate_mode` read the same
  working tree, history and state argument, so they agree on the mode, and an automatic
  acceptance evaluation always carries `checkpoints_complete`, `technical_approval_current` and
  `functional_flows_passed`.
- `wf-json-unmarked`, `wf-drop-d008`: the three re-raise sites reach the readers only, and the
  identity's canonical projection has a fixed depth, so no writer refusal reaches them.
- `r38d-causes-unsorted`: the actionable causes arrive distinct and sorted.
- `req-first-not-last`: requirement ids are unique in an evaluation.
- `met-truthy-strict`: `met` is always a `bool`.
- `r38h-after-query-only-if-pending`: `satisfiable_after_query` implies `pending_query`.
- `pr-remedy-id-from-field`: rows 38f and 38g automatic, which name this remedy, need
  `functional_flows_passed` met. With the item's field another id than its state key, a flow is
  current only if its identity under the key equals the anchor's, while a current approval needs
  the identity under the field; the two projections differ in `work_item_id`, so both cannot hold
  (`id-field-other-pr-pending` and `-pr-approval` answer 38i), and with the field equal to the key
  the mutant changes nothing.

One survivor is not equivalent and is accepted (`ACCEPTED`): `rr-registry-after-approval` reports
the declarations' refusal instead of the registry's when both files refuse with different texts
(a registry float and declarations nested 1,001 levels, say). Both answers fail closed where
Python answers, and the order matters only between two refusals of the port's domain, so it is
not pinned. `rr-identity-dropped` and `rr-identity-anchor` (the latter fail-open: the refusal
would count a stale flow as passed) are killed by the identity-site pins.

Run the evidence from the repo root with `CARGO_BUILD_JOBS=4`, `TMPDIR` set to a private
directory under the scratch directory, and the parity shim and CLI built with
`cargo build --locked`.

```sh
P5F=rust/parity/tools/protocol_p5f
python3 "$P5F/gen_cases.py" "$SCRATCH/full"
python3 rust/parity/parity.py record "$SCRATCH/full" --jobs 4
grep -l '"defect"' "$SCRATCH"/full/*/case.json | xargs -n1 dirname | xargs -n1 basename > "$SCRATCH/pins"
python3 rust/parity/parity.py record-rust "$SCRATCH/full" --cases-from "$SCRATCH/pins"
python3 "$P5F/gen_cases.py" "$SCRATCH/full" --check
python3 rust/parity/parity.py check "$SCRATCH/full" --jobs 4 --require-rust
python3 "$P5F/arcs.py" "$SCRATCH/full" "$SCRATCH/arcs-full.json"
python3 "$P5F/run_mutants.py" "$SCRATCH/full" "$SCRATCH/mutation" "$SCRATCH/mutants-full.json"
python3 "$P5F/trim.py" "$SCRATCH/full" "$SCRATCH/arcs-full.json" "$SCRATCH/mutants-full.json" "$SCRATCH/kept.json"
mkdir -p "$SCRATCH/kept"
cp -a rust/parity/cases/protocol-p5f-* "$SCRATCH/kept/"
python3 "$P5F/arcs.py" "$SCRATCH/kept" "$SCRATCH/arcs-kept.json"
python3 "$P5F/run_mutants.py" "$SCRATCH/kept" "$SCRATCH/mutation" "$SCRATCH/mutants-kept.json"
python3 "$P5F/fuzz.py" 25000 20261209
python3 rust/parity/tools/protocol_p5a/boundary_table.py --check
```
