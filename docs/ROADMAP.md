# Roadmap

<!-- Generated from docs/backlog.yaml by scripts/workflow_backlog.py. Do not edit by hand: edit the backlog file and run `python3 scripts/workflow_backlog.py generate`. -->

| Order | Item | Status | Size | Depends on |
| --- | --- | --- | --- | --- |
| 1 | The second payload polish batch (W62) `payload-polish-2` | Done (2.29.13) | - | - |
| 2 | The third payload polish (W63) `payload-polish-3` | Done (2.29.14) | - | - |
| 3 | The fourth payload polish (W64) `payload-polish-4` | Done (2.29.15) | - | - |
| 4 | The fifth payload polish (W65) `payload-polish-5` | Done (2.29.16) | - | - |
| 5 | The sixth release-test tidy (W66), a \`test:\` change, no release `release-test-tidy-6` | Done | - | - |
| 6 | Declare this repository's backlog in docs/backlog.yaml and generate the roadmap page from it `backlog-declare-wf` | Done | 2 | - |
| 7 | Controller C10 (in the Controller's repository): the Controller satisfies the automatic gates itself; waiting on the Controller `controller-c10` | Idea | - | - |
| 8 | M3: the Controller's own loop drives workflow and workflow-manager; waiting on the Controller's C11 `m3-controller-loop` | Idea | - | - |
| 9 | Multi-worktree invariants, step 2 (tests), the rest: a shared harness and one test per row of docs/CONCURRENCY_INVARIANTS.md; trigger-driven `multi-worktree-tests` | Idea | - | - |
| 10 | Multi-worktree maturity, the rest: close the mixed-release worktree limitation; first define which state an older-release worktree may read `multi-worktree-closure` | Idea | - | multi-worktree-tests |
| 11 | Review-data simplification: one authoritative copy of each review fact, other views generated; first slice is a measuring script `review-data-simplification` | Idea | - | - |
| 12 | Correct an approved plan once implementation is over (issue #30 part 2); trigger-driven, plan it when a second case appears `plan-correction-after-implementation` | Idea | - | - |
| 13 | Longer-term evolution: stronger transactional publication, a deprecation policy for old governing versions, compatibility contracts; each with its own trigger `longer-term-evolution` | Idea | - | - |
| 14 | Functional validation evolution: strong automated evidence in place of repetitive manual testing, chosen and configured per repository `functional-validation-evolution` | Idea | - | - |
