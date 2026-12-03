# Active Milestone

## Milestone

**Complete** (accepted by the owner with /accept-milestone; a `fix:` change, Workflow patch release 2.29.17 follows the merge). W68: `guard-and-nits-wf` (`process`, governing version `2.2`), branch `milestone/guard-and-nits-wf`, base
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

## Functional review checklist

This item changes no product behaviour: it is a test-guard fix and a patch release of the Workflow itself. Every flow below
checks a file, a test, or a release record. None writes inside the repository.

**Setup**

- Check out the reviewed commit with a clean tree. `git status --short` must print nothing.
- Python 3 (stdlib only) for the nine suites and `tools/docs`. `tools/release` needs Python 3.12 with the pinned `zlib_ng`
  1.0.0 wheel (see `docs/RELEASING.md`, "Building locally"); stock `zlib` is refused by design.
- Scratch work goes under a new directory from `mktemp -d` (`$S` below). Repeat-safe: each run makes a new `$S`.
- Offline only: no network, no `gh`, no `git push`, no real `claude`, `codex` or `ssh`. No flow needs a PID or user
  namespace: `reaper.py` tracks children through `/proc`, and no `unshare` appears here.
- Flow 5 needs the Manager checkout `~/Workspace/workflow-manager` (read only), for `reaper.py`. If it is absent, Flow 5 is
  blocked, not failed.

**Test data:** none. The flows use the committed sources, the staged fixture and the live `docs/ai-workflow/WORKFLOW_STATE.json`.
Flow 6 builds its own synthetic state text.

**Flows** (run each from the directory named; record passed, failed or blocked, with the output line)

1. **Flow 1: the changed payload is exactly four files.** From the repository root:
  `git diff --stat c0a2326 -- payload`. Expect four files: `payload/docs/ai-workflow/ORCHESTRATION_PROTOCOL.md`,
  `payload/scripts/workflow_protocol.py`, `payload/scripts/workflow_protocol_test.py`, `payload/scripts/workflow_state_test.py`
  (the last one is the only one CP1 changed). Then `git diff --name-only c0a2326 -- .claude scripts .workflow-manager .github CLAUDE.md`
  must print nothing: the installation is not edited by hand.
2. **Flow 2: the nine suites from a staged fixture.** `python3 tools/release/release.py stage-conformance --commit HEAD --out "$S/fixture"`,
  then the loop of `docs/RELEASING.md`, "The nine payload suites", run from `$S/fixture/scripts`. Expect nine `rc=0`, and
  `workflow_state_test.py` runs 1252 tests.
3. **Flow 3: the live-state guard and its two new tests.** From `$S/fixture/scripts`:
  `python3 -B workflow_state_test.py TestCanonicalStateSerialization`. Expect `OK`. Two of its tests are the new ones:
  `test_a_literal_backslash_u_in_recorded_text_is_not_an_escaped_sequence` and
  `test_ensure_ascii_true_output_of_non_ascii_content_is_still_caught`.
4. **Flow 4: the five mutations.** In a copy of `$S/fixture/scripts` for each mutation, edit only `workflow_state_test.py`, then run the
  whole S suite (`python3 -B workflow_state_test.py`). The originals must pass first.
  - m1: the helper searches the raw substrings `\u00` and `\u20` (the old rule). Expect both new tests to fail.
  - m2: the helper always returns `[]`. Expect only `test_ensure_ascii_true_output_of_non_ascii_content_is_still_caught` to fail.
  - m3: the helper has no code-point floor, so it flags every escape. Expect only `test_a_literal_backslash_u_in_recorded_text_is_not_an_escaped_sequence` to fail.
  - m4: the expression has no escape-pair alternative, so `\\u` followed by four hex digits also counts. Expect both new tests to fail.
  - m5: the live guard is reverted to its two old `assertNotIn` lines. Expect no test to fail.
5. **Flow 5: the reaper.** From `$S/fixture/scripts`:
  `python3 ~/Workspace/workflow-manager/tests/parallel/reaper.py --report "$S/R.json" --chunk-id guard -- python3 -B workflow_state_test.py TestCanonicalStateSerialization`.
  Expect status 0. In `R.json`, the only orphans are `[git]` processes, all with state `exited`.
6. **Flow 6: a literal backslash-u is accepted.** Run
  `python3 -B workflow_state_test.py TestCanonicalStateSerialization.test_a_literal_backslash_u_in_recorded_text_is_not_an_escaped_sequence`
  from `$S/fixture/scripts`. Expect `OK`. The first assertion reproduces the bug: the canonical text contains `\\u0000`, which the old
  substring rule rejects.
7. **Flow 7: the release metadata agrees.** From the repository root, with `$PY` the Python 3.12 zlib-ng interpreter:
  - `$PY -m unittest discover -s tools/release -p '*_test.py'`: expect `OK` (the 2.29.16 suite-count pin is re-pointed to 2.29.17).
  - `python3 -m unittest discover -s tools/docs -p '*_test.py'` and `python3 tools/docs/check_docs.py`: expect `OK` and exit 0.
  - `python3 tools/release/release.py check-manager-block --commit HEAD --manager-releases tools/release/manager-releases.json`:
    expect `ok: 2.29.17 carries a valid manager block that matches the measurement`.
  - `python3 tools/release/release.py check-title "fix: let the escaped-unicode guard accept a literal backslash-u in a recorded finding" --agree --head a5b348d`:
    expect `impact=patch` and `agrees`.
  - `python3 scripts/workflow_backlog.py check`: expect `"fresh": true`.
  - `workflow-manager verify .`: expect `installation matches workflow 2.29.16`. The installation stays on 2.29.16 until the
    Manager pull request follows the merge, so this is correct and not a failure.
8. **Flow 8: the #229 nits are already fixed.** `$PY tools/release/release_test.py` (the `tools/release` run in Flow 7) includes
  `RoadmapRowPinTest.test_an_escaped_pipe_in_the_title_still_yields_the_status_cell` and the `BacklogPageTest` scratch test. Both pass.
  Nothing changed for #229 in this item.

**Known limitations and out of scope**

- No pull request, merge, forge call, issue close, release publication or Manager lock/install happens here. These are
  orchestrator steps after the merge.
- The installed `scripts/workflow_state_test.py` (2.29.16) keeps the old substring guard until 2.29.17 is installed. That is
  expected, not a defect.
- The live-state tests read `docs/ai-workflow/WORKFLOW_STATE.json` beside `scripts/`. Run them from the staged fixture or the
  installed repository, not from `payload/scripts`, where the state file does not exist.
- Every other test, script, refusal, exit code and message is byte-identical to 2.29.16 (Flow 1 shows which files moved).

## Outcome

Accepted by the owner: functional flows 1 to 8 passed (flows 2, 5, 7 and 8 by the independent executor, the rest by the Controller's tester). The required `workflow-conformance` check of pull request #231 fails by design until 2.29.17 is installed, because the installed 2.29.16 guard rejects one recorded finding that quotes a literal backslash-u (workflow#230); the owner merges past that check. The plan archive copy is `docs/milestones/completed/GUARD_AND_NITS_WF_PLAN.md`.

## Next action

No item is ready in the backlog (`python3 scripts/workflow_backlog.py next` reports `no_ready_item`): set an item to `next`, then run `/milestone-plan`.
