# Active Milestone

## Milestone

**In progress.** W68: `guard-and-nits-wf` (`process`, governing version `2.2`), branch `milestone/guard-and-nits-wf`, base
`c0a23269b63861f3bc8374f2b4dc28c5d2e92878`. The plan is `docs/ai-workflow/GUARD_AND_NITS_WF_PLAN.md` (revision 2). The
live-state guard of `workflow_state_test.py` accepts a literal backslash-u and still rejects every escaped non-ASCII
character; the backlog follow-up nits (#229) are already fixed. A `fix:` change, Workflow patch release 2.29.17 (CP2). The
previous item (`backlog-declare-wf`) is accepted; its narrative is in git history (`c0a2326` and earlier).

## Goal

`test_live_workflow_state_has_no_escaped_unicode_sequences` reads escape sequences (`_escaped_non_ascii_sequences`), not the
substrings `\u00` and `\u20`, so a canonical state that quotes a literal backslash-u is accepted.

## Progress

- CP1 (complete once committed, see `git log --grep 'Workflow-Checkpoint: CP1'`): only `payload/scripts/workflow_state_test.py`
  changes: the helper, the live guard on it, and two new tests (S 1250 to 1252). Verified in a scratch clone with the S record
  adjusted: the nine suites pass from the staged fixture (S 1252, protocol 344, gate-policy 429, integration 385,
  completion-obligations 322, fingerprint 283, fingerprint-generalization 151, harness 27, acceptance-matrix 453); the two new
  tests pass under the Manager's reaper (status 0, orphan `[git]` exited); `manager-block` measures only S moving, 1250 to 1252;
  `tools/docs` 34 tests and `check_docs.py` OK; `tools/release` 420 tests, one failure: the 2.29.16-era suite-count pin
  (1250), which CP2 re-points. Mutations over `TestCanonicalStateSerialization`: m1 and m4 fail both new tests, m2 the
  `ensure_ascii=True` test only, m3 the literal-backslash test only, m5 none, as D-Guard states.
- CP2 (complete once committed, see `git log --grep 'Workflow-Checkpoint: CP2'`): Workflow 2.29.17. `WORKFLOW_RELEASE` and its two
  pinned assertions, the protocol document's matching lines (protocol 1.5), `manifest.json` (version, the four records' sentence,
  `sha256` and `size`, the posture, S 1252), the release-history row and stamp, the `GuardAndNitsReleaseTest` class and the
  2.29.16 class's given-up pins, and `docs/backlog.yaml` `done` with `release: "2.29.17"` plus the regenerated roadmap page.
