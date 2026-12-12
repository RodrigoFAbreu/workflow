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
| `src/step_txn.rs` | (the frozen `state_transaction` and the bodies' `git commit`) | the transaction runner and lock order, the commit writer, OQ2's restore and the pending-write recogniser |
| `src/step_a2a.rs` | `rust/parity/tools/steps/steps_a2a.py` | the six steps below |
| `state_io::acquire_state_lock` | `state_lock` | the state lock held by a guard (the runner holds it from the body's first write to the end of the step); `state_lock` now uses it, unchanged |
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
`None`, `commit_pending_gate_policy_floor`, as `--commit-gate-policy-floor` does, at every stage; at
`acceptance` it runs that command's two preflights first. The plan and acceptance stages of `gate
satisfy` are slices A2b2 and A2e.

`bundle generate` runs `./scripts/prepare-ai-review.sh <base> <stage> <id>` in the repository root,
as the bodies run it, until slice G2 ports the generator.

## Crash windows (OQ2)

| A2-INV section 6 | Python (the reference step) | Rust | register |
|---|---|---|---|
| row 8: the approval published, not committed | builds and writes the record again, then commits | commits the published record as it is (`recovered: true`) | `DIV-OQ2-PENDING-TECHNICAL-APPROVAL`: `a2a-gs-pending-staged`, `a2a-gs-pending-unstaged` |
| row 8 reached through a failed commit (`gate satisfy`) | the record stays published (staged when the staging ran) | the state file and its index entry restored | `DIV-OQ2-RESTORE-ON-FAILED-COMMIT`: `a2a-gs-commit-refused`, `a2a-gs-staging-refused` |
| row 9: the approval committed, validators not run | refused: the commit moved `HEAD` past the bundle's generation (`bundle_generation_mismatch`) | the same | none (`a2a-gs-already-committed`, parity) |
| row 10: a floor published, not committed | committed by `commit_pending_gate_policy_floor` | the same | none (`a2a-pf-recovered`, parity); a staged floor beside other residue: `DirtyIndexBeforeStagingError` both sides (`a2a-pf-pending-staged`) |
| row 10 reached through a failed floor commit | the floor stays published and staged | the state file and its index entry restored | `DIV-OQ2-RESTORE-ON-FAILED-COMMIT`: `a2a-pf-commit-refused` |

A published record that is not this step's write (`a2a-gs-pending-not-own`: another policy digest)
is written again on both sides.

## Cases

107 cases (`a2a-*`), written by `rust/parity/tools/a2a/gen_cases.py` from 13 lifecycle states of
slices P9c and P9d (`BASES`), all recorded with `env -u TMPDIR`:

| group | cases | what |
|---|---|---|
| `a2a-argv-*` | 21 | every parser refusal of the conventions' table, `--confirmation` on `gate satisfy`, two non-UTF-8 arguments, four malformed `--attribution` lines, a `--repo-root` that is not a directory |
| `a2a-item-*` | 13 | outside a repository, `--repo-root .`, a subdirectory, `--work-item`, `WorkItemRequired`, `UnknownWorkItem` (given and active), the three `StateMalformed` shapes, `StateMissing`, `CorruptJsonError`, a non-string active id |
| `a2a-bundle-*` | 12 | assert-not-rejected 3, inputs-context 6 (plan, implementation, post-fix, a human gate, a "1" item, an absent plan), generate 3 |
| `a2a-gc-*` | 22 | gate check: reachable at both stages and three versions, every unreachable cause the fixtures reach, the REJECTED refusal, three unsupported versions, the clock default |
| `a2a-gs-*` | 26 | gate satisfy: six successes (the active item, `--work-item`, attribution, scoped staging, a second round, the index as staged), three human gates, the pin (new and already recorded), six unreachable or unmet gates, the REJECTED refusal, an unsupported version, exit 4, and the six crash-window cases above |
| `a2a-pf-*` | 13 | floor-commit: committed at two stages, nothing to commit, recovered (two), the failed commit, the staged pending floor, a refused recovery, a dirty index, the three acceptance outcomes |

`parity.py both` over them: 102 PASS, 5 DIVERGED (the five cases above).

Not a case, and why:
- **`bundle generate`'s success**: the generator writes the worktree's absolute path into
  `MANIFEST.md`, so the bundle id it prints changes with the run's directory and no recording can
  hold it. Compared by hand instead: the Python reference step and the binary, each run at the same
  path on `protocol-p9d-auto-s25-r28-next`'s state, gave byte-identical output and the same 22
  bundle files (the archive's member times aside). Slice G2's generator cases cover it.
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
and the lock order (the lifecycle lock first, the state lock from the first write). `step_a2a`:
the pending-approval recogniser's every negative. `workflow::dispatch`: a noun past the global
options is a step call; a global option before a pass-through word or nothing keeps A1's usage
error.

## Notes for the later step slices

- The parity `changed` selection reads `rust/parity/tools/` as analysis tools, so a pull request
  that changes only `tools/steps/` selects no case for `both`; `check` still runs every case
  against the Rust side, and every `main` run runs `both` over everything.
- A1's unknown first word and its help stay as they were (the ten `wcli-top-*` cases unchanged):
  `workflow bogus` is A1's text usage error, and the help lists the pass-through words.
  `WORKFLOW_CLI.md` records this.
