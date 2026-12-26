# A2c implementation lifecycle steps

The slice ports inventory rows 24–34 using the [step conventions](step-conventions.md). The Rust
commands live in `src/step_a2c.rs` and its submodules. The reference steps in
`rust/parity/tools/steps/steps_a2c.py` compose the frozen Workflow 2.29.22 functions. The cases
compare the envelope, stderr, status, files, and Git commit evidence.

## Subcommands

| Step | Options besides `--work-item` | Outcomes and effects |
|---|---|---|
| `impl entry-check` | | Returns the implementing entry status and its cause. |
| `checkpoint start` | | Returns `FRESH`, `CONTINUE_CLAIM`, `RESUME`, or `NO_CHECKPOINT`, with the checkpoint, owner token, and start commit when available. Reports claim adoption and automatic release. |
| `checkpoint complete` | `--checkpoint`, `--owner-token`, repeatable `--stage-path` and `--attribution` | Commits the whole state file and the named paths with checkpoint and item trailers. Checks gate policy and releases the claim only after reading durable completion at HEAD. |
| `checkpoint takeover` | `--checkpoint`, `--authorization`, optional `--guard-release-authorization` | Rotates the claim after checking the evidence-bound literal. An ordinary guard needs its own literal. A destructive guard refuses takeover. |
| `checkpoint observe-start` | `--checkpoint` | Returns the entry or baseline observation, guard liveness, and the claim-bound confirmation sentence. The terminal observation reports an already released start. |
| `checkpoint release-start` | `--checkpoint`, `--confirmation` | Restores the checkpoint to its committed baseline, then unlinks the claim. An already released start returns successfully. |
| `impl enter-self-review` | Repeatable `--attribution` | Writes the self-review phase once the registry is complete. Commits the whole state file with the item trailer. A pending phase transition can also be committed. |
| `bundle record-generation` | `--stage implementation\|post-fix`, optional `--applied-pr-key`, repeatable `--attribution` | Records an ordinary round or a same-content supersession and validates the item-scoped commit. The PR remediation form records an ordinary round and marks the key in the same transaction. An item without a state entry is skipped. |
| `impl resume` | `--confirmation`, repeatable `--attribution` | Commits the return to `IMPLEMENTING` and the stale technical approval. The message carries the one-line `Resume-Confirmation:` body, a separate attribution paragraph when supplied, and the final item trailer. |
| `impl provenance-diagnose` | | Reports the superseded record and the first-parent interval with commit subjects. Reports a stale manifest after a committed recovery. |
| `impl provenance-recover` | `--superseded`, `--confirmation`, repeatable `--attribution` | Writes an item-scoped supersession commit that retains the implementation revision and reviewed head. Bundle generation is a separate step. |

Takeover, checkpoint observation and release, resume, and provenance recovery require an explicit
item. The writing steps check the supplied literals with the frozen validators. Resume matches the
item as a token and the stage word `resumption`. Provenance recovery retains the frozen substring
test for the item and requires the full superseded commit in the text. As in Python, the check
establishes what the argument says. The caller supplies the user's message.

## Locks and commits

A fresh start writes worktree identity, publishes the claim under the lifecycle lock, and enters the
destructive owner's guard after the lifecycle operation finishes. The state transition runs inside
that guard. Release-start takes the lifecycle lock before its guard and state write. Resume takes the
lifecycle lock before checking amendment state and publishing the transition. Provenance recovery
reads the generation record again under the state lock.

Checkpoint completion keeps the owner's guard across state publication, staging, the commit, and
its gate-policy check. The state lock is free while the commit hook runs. The live-guard and commit
hook cases exercise both lock scopes. A Rust test calls checkpoint start while the caller already
holds the lifecycle lock and verifies that the command refuses before it publishes a claim. The guarded refusal leaves the claim available for the owning
session to retry. The commit validator cases also pin the exit-4 envelope when a commit has landed.

Scoped commits use the existing state staging helper. Every case that writes a commit records its
SHA, tree, subject, final trailer paragraph, changed paths, and index status. The file snapshot also
captures the working state and, for claim cases, the remaining claim. Fixture normalizers cover
temporary paths and freshly minted identifiers.

## Cases

| Group | Cases | Coverage |
|---|---:|---|
| `a2c-entry-*` | 4 | Reachable entry and all three refusal causes. |
| `a2c-start-*` | 23 | Four outcomes, adoption, durable completion release, blocked selection, identity and claim disagreements, lifecycle refusals. |
| `a2c-complete-*` | 18 | Last and non-last checkpoint, full state staging, fenced commit, approval-policy validation, obligations, durability, failed hooks, pending completion, and a committed state that is not JSON. |
| `a2c-takeover-*` | 9 | Absent and foreign claims, accepted and refused literals, ordinary and destructive guards. |
| `a2c-observe-*` | 9 | Entry, baseline, already released, live guard, and conflicting state and claim observations. |
| `a2c-release-*` | 10 | Both baselines, repeated release, missing and stale confirmations, live guard, foreign claim, and a commit after start. |
| `a2c-self-review-*` | 10 | Transition, no-op, pending transition, outstanding checkpoint, wrong phase, commit and validator failures, a missing `last_transition`, and a committed state that is not JSON. |
| `a2c-generation-*` | 31 | Both stages, legacy version, PR key, ordinary and same-content rounds, scoped staging, source and interval refusals, both retry windows, a committed state that is not JSON, a missing base commit, a duplicated record trailer, and a repeated call after a recorded round, with and without later commits (`tools/a2c/gen_cases.py`). |
| `a2c-resume-*` | 18 | Confirmations, lifecycle and registry refusals, stale approval, scoped commit, pending resume, and rollback. |
| `a2c-diagnose-*` | 17 | Reachable phases, excluded history, missing record, protected content, merge, ambiguous record, stale recovered bundle, and a recovery commit that changes another path. |
| `a2c-recover-*` | 12 | Confirmations, scoped supersession, pending state, commit and staging failures, and superseded record values. |

Both parity modes match 145 cases byte for byte after fixture normalization and match the pinned
outputs for 16 registered divergences.

## Registered differences

| Register | Cases | Observed difference |
|---|---:|---|
| `DIV-OQ2-RESTORE-ON-FAILED-COMMIT` | 7 | The step restores the state file and its index entry after a pre-commit failure. Python leaves the write published. |
| `DIV-OQ2-PENDING-CHECKPOINT-COMPLETION` | 2 | The step commits the recognized pending completion. Python bumps the revision again. |
| `DIV-OQ2-PENDING-SELF-REVIEW` | 1 | The step commits the pending phase change. Python returns a no-op. |
| `DIV-OQ2-PENDING-BUNDLE-GENERATION` | 1 | The step commits the pending generation record. Python refuses the advanced phase. |
| `DIV-OQ2-ALREADY-RECORDED-GENERATION` | 3 | The step returns the durable generation record while it is `HEAD`, by the rule of `verify_implementation_provenance_interval`. Python refuses the advanced phase, as the step does once another commit follows the record. |
| `DIV-OQ2-PENDING-IMPLEMENTATION-RESUME` | 1 | The step commits the pending resume with the supplied confirmation. Python refuses the advanced phase. |
| `DIV-OQ2-RECOVERED-BUNDLE-STALE` | 1 | Diagnosis reports the need to regenerate the bundle. Python reports that there is nothing to recover. |

The mutation check builds in a temporary scratch copy. Six cases reject six independent changes
to release confirmation, checkpoint durability, the supersession trailer, the resume confirmation
body, provenance recovery, and the place of a recorded generation. Run it with
`python3 rust/parity/tools/a2c/mutants.py <scratch-directory>`.
