# Slice A2a: the step framework, the reference-step oracle and two pilot steps

Step 7's first agent-facing slice (A2-INV section 4, row A2a). It adds the `workflow <noun> <verb>`
subcommands to the `workflow` binary, the conventions every later step follows
([`step-conventions.md`](step-conventions.md), frozen once this slice lands), the Python
reference-step oracle, four shared read-only steps and two committing pilots. Reference: Workflow
2.29.22's installed `scripts/` and command bodies.

## What is ported

| Rust | Python reference | What |
|---|---|---|
| `src/step_cli.rs` | `rust/parity/tools/steps/step.py` | the grammar, the repository root and clock, the work item, the envelope, exit statuses 0 to 4 |
| `src/step_txn.rs` | (the frozen `state_transaction` and the bodies' `git commit`) | the transaction runner and lock order, the commit writer, OQ2's restore and the pending-write recogniser (the working item rebuilt like the frozen step builds it) |
| `src/step_a2a.rs` | `rust/parity/tools/steps/steps_a2a.py` | the six steps below |
| `state_io::acquire_state_lock` | `state_lock` | the state lock held by a guard (the runner holds it for each write only, as `state_transaction` does); `state_lock` now uses it, unchanged |
| `rust/crates/workflow/src/{dispatch,steps}.rs` | | a step call when a noun follows the global options; A1's dispatch otherwise, byte for byte |

Every frozen function the steps run was already ported by an earlier slice; A2a adds glue only.
Its cases are command-line cases, so it has no wrapper module (`index.md`: a slice that needs no
wrapper creates none); its register entries are `defects/a2a.toml`.
`resolve_repo_root` of the protocol command line is shared (now `pub(crate)`).

## The steps

| step | options | results | refusals (besides section 2 of the conventions) |
|---|---|---|---|
| `bundle assert-not-rejected` | `--work-item` | `not_rejected` (`marker`) | `BundleRejectedError` |
| `bundle generate` | `--work-item`, `--stage plan\|implementation\|post-fix`, `--base` (default the item's `base_commit`) | `generated` (`stage`, `base`, `bundle_dir`, `generator`: the script's status, stdout and stderr) | `GeneratorFailed` (the script's last stderr line; evidence: its output); a script that cannot be started is `internal_error` |
| `bundle inputs-context` | `--work-item`, `--stage plan\|implementation\|post-fix` | `context` (`review_content_id` from REVIEW_PROTOCOL.md's entry point of the stage, `head`, `plan_revision` or `implementation_revision`, `inputs_dir`, `gate`: `review_stage_gate_context`) | the entry point's own (`InvalidPlanStageMetadataPathError`, ...) |
| `gate check` | `--work-item`, `--stage plan\|implementation` | `reachable` (`bundle_id`, `review_content_id`) or `unreachable` (`detail`: on `implementation_provenance_stale`, the verifier's own message); both carry `cause`, `inputs` (the wrapper's), `feedback` (the binding fields) | `UnsupportedGoverningVersion`, `BundleRejectedError` (reachable only) |
| `gate satisfy` | `--work-item`, `--stage implementation`, `--attribution` (repeatable) | `satisfied` (`phase`, `record`, `pin_recorded`, `recovered`) | `UnsupportedGoverningVersion`; `GateNotSatisfiableError` (`code`: the wrapper's cause, `human_gate` or `requirement_unmet`; `evidence`); `BundleRejectedError`; the transaction's and staging's own; exit 4: `MalformedTechnicalApprovalCommitError`, `MissingApprovalRecordError`, `PostApprovalManifestMismatchError` |
| `policy floor-commit` | `--work-item`, `--stage plan\|implementation\|acceptance` | `committed`, `recovered` or `nothing_to_commit` (`recovered`) | `FloorCommitPreflightError` (acceptance: `work_item_not_complete`, `completion_not_committed`), `DirtyIndexBeforeStagingError`, `FloorRecoveryRefusedError`; exit 4: `MalformedGatePolicyFloorCommitError` |

`gate satisfy --stage implementation` is satisfy-gate's implementation stage: approve-review's
step 0 (the governing-version branch), step 1 (a `BLOCK` feedback records the durable pin first,
then the one gate call on the re-read state; the pin is the refusal's state change), step 2's first
REJECTED-bundle refusal, the policy evaluation (`evaluate_gate`: human or not satisfiable writes
nothing), then one transaction (`apply_technical_approval(build_policy_approval_record(...))` on
the state re-read under the lock), the item-scoped staging, one commit (`Workflow-Technical-
Approval`, `Workflow-Work-Item`, `Workflow-Gate-Satisfied-By` as the final paragraph) and both
post-commit validators. `policy floor-commit` calls `commit_gate_policy_floor` and, when it answers
`None`, `commit_pending_gate_policy_floor` (the one body `commit_gate_policy_floor_with` serves the
ported function and the step) at every stage; at `acceptance` it runs the two preflights of
`--commit-gate-policy-floor` first. This is an inventory choice (A2-INV row 6) and departs from the
command body at the plan and implementation stages: `satisfy-gate.md` (lines 274-275) keeps only
`commit_gate_policy_floor` there, so a floor already waiting in the working state is committed by
this step where the body leaves it. The reference step makes the same two calls, so parity does not
distinguish them; the departure is recorded here instead. The plan and acceptance stages of `gate
satisfy` are slices A2b2 and A2e.

`bundle generate` runs `./scripts/prepare-ai-review.sh <base> <stage> <id>` in the repository root,
as the bodies run it, until slice G2 ports the generator.

## Crash windows (OQ2)

| A2-INV section 6 | Python (the reference step) | Rust | register |
|---|---|---|---|
| row 8: the approval published, not committed | builds and writes the record again, then commits | rebuilds the record like Python does, from `HEAD`'s approval and phase (the revision one below the published one) with the published record's `recorded_at` as its clock, and only when the published `state_revision` is an integer above `HEAD`'s; when the result equals the published item, commits it as it is (`recovered: true`) | `DIV-OQ2-PENDING-TECHNICAL-APPROVAL`: `a2a-gs-pending-staged`, `a2a-gs-pending-unstaged` |
| row 8 reached through a failed commit (`gate satisfy`) | the record stays published (staged when the staging ran) | the state file and its index entry restored | `DIV-OQ2-RESTORE-ON-FAILED-COMMIT`: `a2a-gs-commit-refused`, `a2a-gs-staging-refused` |
| row 9: the approval committed, validators not run | refused: the commit moved `HEAD` past the bundle's generation (`bundle_generation_mismatch`) | the same | none (`a2a-gs-already-committed`, parity) |
| row 10: a floor published, not committed | committed by `commit_pending_gate_policy_floor` | the same | none (`a2a-pf-recovered`, parity); a staged floor beside other residue: `DirtyIndexBeforeStagingError` both sides (`a2a-pf-pending-staged`) |
| row 10 reached through a failed floor commit | the floor stays published and staged | the state file and its index entry restored | `DIV-OQ2-RESTORE-ON-FAILED-COMMIT`: `a2a-pf-commit-refused` |

A published record that is not this step's write (`a2a-gs-pending-not-own`: another policy digest;
`a2a-gs-pending-other-fields`: other `waived_guarantees`, `user_confirmation` and `policy_evidence.trust`)
is written again on both sides. A commit that git reports as failed after it moved `HEAD`
(`a2a-gs-commit-landed-nonzero`: a `git` that commits and then exits 128) is a landed commit on both
sides: nothing is restored, and the envelope reports the commit.

## Lock scope

The state lock is held for each `state_transaction`-equivalent only (`Txn::publish`), and released
before the scoped staging, `git commit` (and the hooks it runs) and the post-commit validators, as
in Python. `a2a-gs-hook-probes-lock`: a `pre-commit` hook that probes the lock with `flock -n` finds
it free on both sides. A refusal before the first write creates no lock file
(`a2a-gs-refusal-no-lock-file`). The conventions freeze the rule that nothing else is acquired while
the state lock is held.

## Cases

114 cases (`a2a-*`), written by `rust/parity/tools/a2a/gen_cases.py` from 13 lifecycle states of
slices P9c and P9d (`BASES`), all recorded with `env -u TMPDIR`:

| group | cases | what |
|---|---|---|
| `a2a-argv-*` | 21 | every parser refusal of the conventions' table, `--confirmation` on `gate satisfy`, two non-UTF-8 arguments, four malformed `--attribution` lines, a `--repo-root` that is not a directory |
| `a2a-item-*` | 13 | outside a repository, `--repo-root .`, a subdirectory, `--work-item`, `WorkItemRequired`, `UnknownWorkItem` (given and active), the three `StateMalformed` shapes, `StateMissing`, `CorruptJsonError`, a non-string active id |
| `a2a-bundle-*` | 13 | assert-not-rejected 3, inputs-context 6 (plan, implementation, post-fix, a human gate, a "1" item, an absent plan), generate 4 (the success included) |
| `a2a-gc-*` | 22 | gate check: reachable at both stages and three versions, every unreachable cause the fixtures reach, the REJECTED refusal, three unsupported versions, the clock default |
| `a2a-gs-*` | 32 | gate satisfy: six successes (the active item, `--work-item`, attribution, scoped staging, a second round, the index as staged), three human gates, the pin (new and already recorded), six unreachable or unmet gates, the REJECTED refusal, an unsupported version, exit 4, the six crash-window cases above, a commit that lands before git fails, a hook that probes the lock, a refusal with no lock file, and a published record with other fields than the step builds, and two with a revision not above HEAD's (`a2a-gs-pending-revision-*`) |
| `a2a-pf-*` | 13 | floor-commit: committed at two stages, nothing to commit, recovered (two), the failed commit, the staged pending floor, a refused recovery, a dirty index, the three acceptance outcomes |

`parity.py both` over them: 109 PASS, 5 DIVERGED (the five cases above).

`bundle generate`'s success (`a2a-bundle-gen-success`) runs the frozen generator for real. The
generator writes the worktree's absolute path into `MANIFEST.md`, so the bundle id it prints changes
with the run's directory: the case's wrapper passes the envelope through a `{PYTHON}` projection that
drops the generator's `wrote:` line and bundle id, lists the files the run wrote (and the archive's
members, sorted), and removes the bundle directory before the files snapshot.

Not a case, and why:
- **`bundle_unverified`**: the only required bundle file is `MANIFEST.md`, whose absence fails the
  generation check first; a removed bundle file reaches the gate (`a2a-gc-impl-bundle-file-removed`)
  and leaves a requirement unmet at satisfy (`a2a-gs-bundle-file-removed`).
- **A refusal of `verify_post_approval_manifest_match` or `validate_gate_policy_floor_commit`
  after the step's commit**: no fixture was built on which they refuse the step's own commit. Exit
  4 is pinned through `validate_technical_approval_commit` (`a2a-gs-validator-refuses`); the
  mapping to exit 4 is one rule for every class (`HEAD` moved and a named refusal,
  `step_cli::run`).

## Unit tests

`step_cli`: the grammar's refusals, the non-UTF-8 position, the attribution shape, the exit
classification. `step_txn`: the commit layout, the field diff, the pending field set, the restore
(state bytes and index entry), no restore of a write not committed by design or after the commit,
the lock order (the lifecycle lock first, the state lock for one write only) and the debug
assertion that no other primitive is acquired under the state lock. `workflow::dispatch`: a noun past the global
options is a step call; a global option before a pass-through word or nothing keeps A1's usage
error.

## Notes for the later step slices

- The parity `changed` selection runs `both` over the cases whose Python argv names
  `{PARITY}/tools/steps/` when a file under `tools/steps/` changes (the live Python side of every
  step case); the rest of `tools/` stays analysis tools that select nothing.
- A1's unknown first word and its help stay as they were (the ten `wcli-top-*` cases unchanged):
  `workflow bogus` is A1's text usage error, and the help lists the pass-through words.
  `WORKFLOW_CLI.md` records this.
