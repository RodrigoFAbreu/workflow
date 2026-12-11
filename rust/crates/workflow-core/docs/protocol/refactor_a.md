# Refactor A: the domain-refusal mark at two more readers, and one `fb` accessor

**The mark.** Two more readers raise a refusal of the parity domain as the marked `ValueError`
(`WorkflowError::from_loads_error`, the mark slice P5f added): `state_io::loads_raw`
(`json.loads(raw)` of bytes, for the claim, lease, guard, witness and installation readers and
`_parse_state_bytes`) and `reconciliation::read_json_from_working_tree`
(`_read_json_from_working_tree`). Their classes and texts are unchanged. A float, a lone surrogate
(as an escape or as encoded bytes) and a document deeper than 1,000 levels are marked; the
integer digit limit and a syntax error are Python's own errors and are not. The mark is an
attribute that no frame, envelope or message renders; only the three acceptance sites of slice
P5f read it (`Error::is_parity_domain_refusal`). No case answer changes: the full corpus passes at
this head with every pin's `expected-rust/` as recorded.

**One `ctx.fb()`.** Slice P5e's rows read `Context::fb` and `Context::content_current`, P5c's
accessors, which P5b-2 and P5d already use; P5e's free copies are gone. Python reads the file
with `read_text()` under `except FileNotFoundError: text = None`. `FileNotFoundError` is every
`OSError` with `ENOENT`, raised by `open()` or by `read()`, so either is an absent file
(`feedback_text`); any other `OSError` and the `UnicodeDecodeError` are raised. A `None` id
reaches `resolve_feedback_dir` as it is and raises `InvalidWorkItemIdError(None)`
(`p5b2-steps-edge-domain-null-id-fb`, `p5d-steps-edge-domain-null-id`).

**The reconcile walk.** `reconcile_walks_every_pair_even_after_invalid_evidence` runs on a
repository whose one commit is the item's base, and holds that every (phase, version) pair
answers a result; no exception is allowed. The P6 section's sentence about a row's own exception
on the test's thin state describes the test before this change.

**Deferred: five sites that refuse where Python answers.** At each site below, Python's answer
comes from reading a value that a pinned reader refuses in Rust (a float, a lone surrogate or a
document deeper than 1,000 levels), so Rust cannot give Python's answer without accepting it. Each
Rust answer is the stricter one. None has a case pinning it yet; Part B of the refactor pins all
five as divergences, a precondition of that PR.

| Site | Refused reader | Python | Rust |
| --- | --- | --- | --- |
| `gate_reach.rs:139-155` | the committed registry | `null` (no blocker) | `registry_unresolvable` blocker; through `satisfy_acceptance_gate`, `AcceptancePreflightError` |
| `git_transitions_5g.rs:342-352` | the artifact declarations | `VERIFIER_UNAPPROVED` | `VERIFIER_UNRESOLVABLE` |
| `claims_io.rs:514-517` | `loads_raw` | state `valid` | state `undecidable` with the error text |
| `load_config` (library `decide` with no item; `git.load_config`) | the config | row 1 `plan_start`; the config as read | row 1a blocked `plan_start_not_tracked`; `default_config()` |
| `manual_verdict.rs:499-510` | the artifact declarations | baseline recorded (`7`) | `null`, with a `stage baseline not recorded` warning |

`load_config`'s two answers are reachable only as direct library calls: `next-action`, `reconcile`
and the CLI read the config first and refuse (slice P9c's `protocol-p9c-pin-*-config-*` pins).

**Mutants and DIVERGED pins.** `parity.py check` holds a divergence case to its `expected-rust/`
and reports FAIL when the Rust output changes (`judge_divergence`). Every slice's
`run_mutants.py` counts a FAIL as a kill, so a mutant that changes only a pin's Rust output is
killed. `loads-raw-refusal-text-changed` below is killed by DIVERGED pins alone.

Evidence (`rust/parity/tools/refactor_a/`):

- 13 mutants over the two readers and the accessor (`mutants.py`), each run against every case
  of `rust/parity/cases` under `check --require-rust` and the workflow-core unit tests: 13 killed,
  none equivalent. A changed refusal text is killed by DIVERGED pins alone (10 cases at
  `loads_raw`, `ps-read-json-from-working-tree-nan` at the other reader). The mark itself, and
  `ENOENT` from `read()`, are held by unit tests: no case of the corpus observes the mark at these
  two readers (their unmarked mutants change no case answer), and a parity case cannot make
  `read()` fail with `ENOENT`.
- `fuzz.py`, an exact-oracle fuzz of both readers (`_parse_state_bytes` for `loads_raw`):
  floats, `NaN`, lone and paired surrogate escapes, encoded surrogate bytes, duplicate keys,
  4,300- and 4,301-digit integers, BOMs, UTF-16, invalid UTF-8, truncated documents and depths of
  50, 120, 1,010 and 1,500 levels. Seeds 70101-70104, 3,000 documents each: 12,000 documents in 24,000 calls, 16,167
  equal frames, 7,833 refusals where Python reads a document outside the domain, 0 mismatches.

```sh
RA=rust/parity/tools/refactor_a
python3 "$RA/run_mutants.py" rust/parity/cases "$SCRATCH/mut" "$SCRATCH/mut.json"
python3 rust/parity/parity.py both rust/parity/cases --require-rust   # build the shim first
for seed in 70101 70102 70103 70104; do
  python3 -I "$RA/fuzz.py" rust/target/debug/workflow-core-parity-shim "$SCRATCH/fuzz/$seed" "$seed" 3000
done
```
