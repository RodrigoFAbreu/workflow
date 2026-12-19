# Protocol port (step 6)

Reference: Workflow 2.29.19, `scripts/workflow_protocol.py`. The Phase 0 inventory
of the module is the planning record for these slices.

Each slice's record is its own document here. Refactor B2 split the former
`PROTOCOL.md` into them; each section's text is unchanged apart from its
headings, one level up. In the order the slices were written:

- [Slice P0: constants](p0.md)
- [Slice P1: the catalogue tables and their lookups](p1.md)
- [Slice P2: the pure helpers and the exception domain](p2.md)
- [Slice P3: the state read and `verify`](p3.md)
- [Slice P4: `resolve-artifact`](p4.md)
- [Slice P8: the command line](p8.md)
- [Slice P7: `record-external-result`](p7.md)
- [Slice P5a: the `next-action` engine and its structural rows](p5a.md)
- [Slice P5b-1: the apply-review-feedback binding](p5b1.md)
- [Slice P5c: the two-stage plan-review rows 10 to 16](p5c.md)
- [Slice P5e: the implementing and 2.2 implementation-review rows 22 to 30](p5e.md)
- [Slice P6: `reconcile`](p6.md)
- [Slice P5b-2: the `REVISING_PLAN` rows of `next-action`](p5b2.md)
- [Slice P5d: the v1/2.1 external review and `APPLYING_REVIEW_FEEDBACK` rows of `next-action`](p5d.md)
- [Slice P5f: functional review and completion](p5f.md)
- [Slice P9b: the scenario matrix (single states of the lifecycle corpus)](p9b.md)
- [Slice P9a: the reconcile cases after P5f, and the pending rows retired](p9a.md)
- [Slice P9c: the lifecycle recorder and the human-gate histories](p9c.md)
- [Refactor A: the domain-refusal mark at two more readers, and one `fb` accessor](refactor_a.md)
- [Slice P9d: the automatic and mixed histories, and the deferred writer halves](p9d.md)
- [Refactor B1: the five deferred sites pinned, near misses at the acceptance evaluation, the ingest's feedback reader](refactor_b1.md)
- [Refactor B2: the shared files split per slice, and portable case paths](refactor_b2.md)
- [Slice A2a: the step framework, the reference-step oracle and two pilot steps](a2a.md), and the
  frozen [step conventions](step-conventions.md)
- [Slice FG1: the manifest writers, the closing check and the finalizers](fg1.md)
- [Slice FG2: the changes since review and the stage baseline reader](fg2.md)
- [Slice A2b-i: the plan authoring steps](a2b.md)
- [Slice FG3: the fingerprint command line, `workflow fingerprint`](fg3.md)
- [Slice A2b-ii: the plan review and amendment steps](a2bii.md)
- [Slice A2c: implementation lifecycle steps](a2c.md)
- [Slice BK1: pure backlog functions](bk1.md)
- [Slice A2b2: the plan-approval journal transaction](a2b2.md)
- [Slice G1: the generator Python helpers](g1.md)
- [Slice G2: review bundle generation](g2.md)
- [Slice RT1 — the read-only retention report](rt1.md)
- [Slice A2d: implementation review and technical approval](a2d.md)
- [Slice BK2: backlog IO and command line](bk2.md)
- [Slice A2e: functional review and acceptance steps](a2e.md)
- [Slice RT2: the retention tar writer and archive verification](rt2.md)
- [Slice RT3: retention apply and the retention command line](rt3.md)
- [Slice A2e: functional review and acceptance steps](a2e.md)
- [Slice A2f: PR review, policy adoption, retention and legacy retirement](a2f.md)

## Adding a slice

Since Refactor B2 every slice owns its files, so two slices can be written at
once without touching the same lines. A slice `<s>` (its id in lower case, `-` dropped and a space
written `_`: `p5b1`, `refactor_b1`) creates:

| What | File | Shared file it appends one line to |
| --- | --- | --- |
| Python wrappers for its function cases (a case names `parity_wrappers.<fn>`; `py_call.py` refuses a `wrappers.<s>.<fn>` name) | `rust/parity/adapters/wrappers/<s>.py` | `rust/parity/adapters/parity_wrappers.py` (`from wrappers.<s> import *`, at the end) |
| Its defect-register entries and cases | `rust/parity/defects/<s>.toml` | none |
| Its record | `rust/crates/workflow-core/docs/protocol/<s>.md` | this index's list, at the end |
| Its catalogue rows, if it ports `next-action` rows | `rust/crates/workflow-core/src/protocol_rows_<s>.rs` (`ROWS`) | `ROW_TABLES` in `protocol_rows.rs` |
| Its generators and analysis tools | `rust/parity/tools/<s>/` | none |
| Its cases | `rust/parity/cases/<s>-*/` (ids never change once recorded) | none |

G1 uses `adapters/g1/reference.py` for its extracted shell heredocs instead of
a function wrapper module.

The rule: a slice never edits another slice's files. It adds cases to an
entry another file defines only through an `[[extend]]` table in its own
`defects/<s>.toml` (`rust/parity/README.md`, "Defect register"); an entry it
introduces for several slices goes to `defects/_shared.toml`. A helper another
slice also needs moves to `adapters/wrappers/_common.py` in a pull request of
its own. `test_wrappers.py`, `test_defects.py` and `test_portable_paths.py`
under `rust/parity/` check the layout.

The boundary table (`tests/protocol_next_boundary.rs`, written by
`rust/parity/tools/protocol_p5a/boundary_table.py`) is one generated table:
the frozen Python's whole catalogue walk, since slice P5f ported the last row
and slice P9a retired the pending-row tables. No slice appends to it; it is
regenerated (`--check` tells when it is stale) only when the installed Python
changes. The row table was split per slice from P5a on (`ROW_TABLES`).

The files the next slices create:

| Slice | Wrapper module | Defects file | Record |
| --- | --- | --- | --- |
| FG1, FG2, FG3 | `wrappers/fg1.py`, `fg2.py`, `fg3.py` | `defects/fg1.toml`, `fg2.toml`, `fg3.toml` | `protocol/fg1.md`, `fg2.md`, `fg3.md` |
| BK1, BK2 | `wrappers/bk1.py`, `bk2.py` | `defects/bk1.toml`, `bk2.toml` | `protocol/bk1.md`, `bk2.md` |
| RT1, RT2, RT3 | `wrappers/rt1.py`, `rt2.py`, `rt3.py` | `defects/rt1.toml`, `rt2.toml`, `rt3.toml` | `protocol/rt1.md`, `rt2.md`, `rt3.md` |
| G1 | `adapters/g1/reference.py` | `defects/g1.toml` | `protocol/g1.md` |
| G2 | `wrappers/g2.py` | `defects/g2.toml` | `protocol/g2.md` |

The step slices of the `workflow` command line, each with its own three files
(the Manager's lane writes A2a to A2d, the Controller's lane A2e and A2f):

| Slice | Wrapper module | Defects file | Record |
| --- | --- | --- | --- |
| A2a | `wrappers/a2a.py` | `defects/a2a.toml` | `protocol/a2a.md`, and the frozen `protocol/step-conventions.md` |
| A2b (A2b-i; A2b-ii shares its defects file) | `wrappers/a2b.py` | `defects/a2b.toml` | `protocol/a2b.md` (A2b-i), `protocol/a2bii.md` (A2b-ii) |
| A2b2 | `wrappers/a2b2.py` | `defects/a2b2.toml` | `protocol/a2b2.md` |
| A2c | `wrappers/a2c.py` | `defects/a2c.toml` | `protocol/a2c.md` |
| A2d | `wrappers/a2d.py` | `defects/a2d.toml` | `protocol/a2d.md` |
| A2e | `wrappers/a2e.py` | `defects/a2e.toml` | `protocol/a2e.md` |
| A2f | `wrappers/a2f.py` | `defects/a2f.toml` | `protocol/a2f.md` |

A2a writes `protocol/step-conventions.md`, the step conventions A2b to A2f
cite; once A2a lands it is frozen (a change to it is a pull request of its
own). Slice A1's command-line cases (`wcli-*`) list their DIV-NONUTF8-ARGV
copies in `defects/a1.toml`, an `[[extend]]` of the entry in `_shared.toml`.
A slice that needs no wrapper or no defect entry creates no such file.

Case paths: a fixture name that Windows or macOS cannot check out is stored
encoded (`rust/parity/README.md`, "Portable case paths"); a generator writes
its trees with `parity.store_tree`, and `test_portable_paths.py` refuses a raw
one. Python and Rust always run on the original bytes in the materialised
working directory, so `pyfmt` and the walks and writers a slice ports (a
manifest writer, a retention walk) see the names as they are: the encoding
changes nothing for them and only the fixture writers use it.
