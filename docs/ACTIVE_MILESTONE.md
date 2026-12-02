# Active Milestone

## Milestone

**Awaiting functional review** (every checkpoint `COMPLETE`; technical approval `CURRENT`). W67: `backlog-declare-wf` (`process`, governing version `2.2`), branch
`milestone/backlog-declare-wf`, base `3c2b9f402a6d5822b056ac6fcd2e4a0ac9988149`. The plan is
`docs/ai-workflow/BACKLOG_DECLARE_WF_PLAN.md` (revision 2). This repository declares the structured backlog file the
Workflow ships (`docs/backlog.yaml`), and its roadmap page is generated from it. No release: the title is `docs:` with
impact `none`, and the version stays 2.29.16. The previous item (`release-test-tidy-6`) is accepted; its narrative is in
git history (`e14d631` and earlier).

## Goal

`python3 scripts/workflow_backlog.py next` names the next item, and `docs/ROADMAP.md` is the page the built-in generator
writes. Only `docs/backlog.yaml`, `docs/ai-workflow/WORKFLOW_CONFIG.json` (the `backlog` key), `docs/ROADMAP.md` and
`tools/release/release_test.py` change. No shipped byte, manifest record, digest or `docs/release-history.md` row changes.

## Progress

- CP1 (complete once committed, see `git log --grep 'Workflow-Checkpoint: CP1'`): `docs/backlog.yaml` (13 items, header with
  the orientation text and the ten principles); the `backlog` key in `WORKFLOW_CONFIG.json`; the prose roadmap replaced by
  `generate --replace`; `RoadmapTest` deleted; the three row helpers replaced by `roadmap_item_row`, `roadmap_status_cell`,
  `roadmap_status_is_done` and `assert_item_done`; the four row tests call it; `RoadmapRowPinTest` rewritten (10 string
  tests). Verified: `check` exit 0 and fresh, `next` names this item, `preflight-accept backlog-declare-wf` `ok: true`;
  `tools/release` 413 tests OK (zlib-ng interpreter); `tools/docs` 34 tests OK; `check_docs.py` OK; `check-title` impact
  `none`, agrees; `git diff 3c2b9f4` over the shipped and installed paths is empty. m4 (one release number changed in a
  scratch copy, page regenerated): exactly `PayloadPolishFourReleaseTest.test_the_roadmap_row_is_done` fails among the
  backlog tests.
- CP2 (complete once committed, see `git log --grep 'Workflow-Checkpoint: CP2'`): `BacklogPageTest` (6 tests: the
  repository's `check`/`status`, the stale-page and unknown-item-key and unknown-declaration-key failure paths each with a
  no-write proof on a scratch copy built from a config the test writes, the file's ids and size, and this item's own pin
  `assert_item_done(self, "backlog-declare-wf", None)`); `docs/backlog.yaml` sets this item `done` and `generate --replace`
  rewrote the page (one row changed, `In progress` to `Done`). Verified: `BacklogPageTest` 6 tests OK; `check` exit 0 and
  fresh; `tools/docs` 34 tests OK; `check_docs.py` OK; `check-manager-block` ok; `git diff 3c2b9f4` over
  `payload fixtures templates manifest.json docs/release-history.md` is empty. The full `tools/release` run on the system
  Python (no `zlib_ng`) has 15 failures and 27 errors, all in the reproduction, publication and updated-repository tests
  that need the pinned runtime; none is a backlog test.

## Functional review checklist

Item `backlog-declare-wf`, implementation revision 4. Review the committed checklist: the evidence commit that carries
the `Workflow-Functional-Checklist` trailer for this round, not the working file. Every flow runs offline on a scratch
export of that commit, makes no `gh` or forge call and needs no PID or user namespace.

### Setup

1. Check out `milestone/backlog-declare-wf` at the evidence commit with a clean tree. No build, install or feature flag.
2. The backlog script is stdlib-only Python 3. Run tests with `python3 -B`, so no bytecode lands in the product clone.
3. For the flows in B, export a scratch copy and work only there:
   `S=$(mktemp -d) && git archive <evidence-commit> | tar -x -C "$S" && cd "$S"`.
4. C2 needs the pinned zlib-ng 1.0.0 runtime (`tools/release/deflate-requirements.txt`), installed once from the network.
   Without it, C2 is `failed` with `reason` `environment`. C1 needs no runtime.

### Test data

The committed `docs/backlog.yaml` holds 14 items: 6 `done` (`payload-polish-2` to `-5` with releases 2.29.13 to 2.29.16,
`release-test-tidy-6` with no release, and `backlog-declare-wf`), 8 `idea`, and none `next` or `in-progress`. Faults for
the B flows are seeded in the scratch copy only.

### A. Read-only, repository root

- **A1.** `python3 scripts/workflow_backlog.py status`: exit 0. JSON has `"declared": true`, `"items": 14`,
  `"valid": true`, `"roadmap_fresh": true`, and counts `done` 6, `idea` 8, `next` 0, `in-progress` 0.
- **A2.** `python3 scripts/workflow_backlog.py check`: exit 0, `{"declared": true, "fresh": true, "roadmap": "docs/ROADMAP.md"}`.
- **A3.** `python3 scripts/workflow_backlog.py next`: exit 2, `error: no_ready_item`, with a next step to set an item to
  `next`. This refusal is correct: nothing is ready, because this item is already `done`.
- **A4.** `python3 scripts/workflow_backlog.py preflight-accept backlog-declare-wf`: exit 0, `"ok": true`,
  `"status": "done"`, paths `docs/backlog.yaml` and `docs/ROADMAP.md`.
- **A5.** `docs/ROADMAP.md` is the generated page only: a heading, a line that says it is generated from
  `docs/backlog.yaml` and must not be edited by hand, and one table. Row 6 is `backlog-declare-wf`, status `Done`, size `2`.
- **A6.** `git diff --stat 3c2b9f4 -- payload fixtures templates manifest.json docs/release-history.md .claude scripts .workflow-manager`
  prints nothing. `git diff 3c2b9f4 -- docs/ai-workflow/WORKFLOW_CONFIG.json` adds only the `backlog` object with `file`
  and `roadmap`, and no `generator` key.

### B. Failure paths and acceptance, scratch copy

- **B1. Stale page.** Append any line to `docs/ROADMAP.md`, then run `check`. Expected: exit 1, `roadmap_stale`, naming the
  first differing line and the `generate` next step. The appended line is still there afterwards, because `check` writes nothing.
- **B2. Unknown item key.** Add `flavour: x` under `backlog-declare-wf` in `docs/backlog.yaml`, then run `check`.
  Expected: exit 2, `backlog_invalid`, naming the line and `flavour`. Nothing is written.
- **B3. Unknown declaration key.** Add `"colour": "x"` inside the `backlog` object of
  `docs/ai-workflow/WORKFLOW_CONFIG.json`, then run `check`. Expected: exit 2, `declaration_invalid`, naming `colour`.
- **B4. Select, generate and accept.** In `docs/backlog.yaml`, change `controller-c10` from `status: idea` to `status: next`.
  - `next`: exit 0, and `item` is `controller-c10` with `"status": "next"`.
  - `check`: exit 1, `roadmap_stale`. The page has not been regenerated yet, which is expected.
  - `generate`: exit 0. Then `check`: exit 0, `"fresh": true`.
  - `accept controller-c10 --release 2.29.17`: exit 0, `"status": "done"`, `"release": "2.29.17"`. The page row reads
    `Done (2.29.17)`, and `check` is exit 0 again.

### C. Release and docs tests, repository root, `python3 -B`

- **C1.** `(cd tools/release && python3 -B -m unittest release_test.BacklogReleaseTest release_test.BacklogPageTest release_test.RoadmapRowPinTest)`:
  21 tests OK, on the system Python.
- **C2.** Under Python 3.12 with zlib-ng 1.0.0 installed: `python3 -B -m unittest discover -s tools/release -p '*_test.py'`:
  420 tests OK (about two minutes).
- **C3.** `python3 -B -m unittest discover -s tools/docs -p '*_test.py'`: 34 tests OK. Then
  `python3 tools/docs/check_docs.py`: exit 0.
- **C4.** `python3 tools/release/release.py check-manager-block --commit HEAD --manager-releases tools/release/manager-releases.json`:
  exit 0, `ok: 2.29.16 carries a valid manager block ...`.
- **C5.** `workflow-manager verify .`: exit 0, `installation matches workflow 2.29.16`. Offline it needs the release assets
  in the cache (`--release-cache`, or `$WORKFLOW_MANAGER_RELEASE_CACHE`). With an empty cache and no network it is
  `failed` with `reason` `environment`.

### Known limits (intended, not defects)

- No release. The version stays 2.29.16, and the pull-request title is `docs:` with impact `none`.
- `docs/ROADMAP.md` no longer holds rows 1 to 54 or the prose "Done" list. The full earlier page is in git history at
  `3c2b9f4` (plan F1).
- The plan's inventory lists 13 items. The file holds 14: `multi-worktree-closure` was added in `3c9f2a3` during
  implementation review and is also an open `idea`. The file is what the tests and this checklist cover.
- `/milestone-plan` with no argument and `/accept-milestone` need the agent and a forge (pull request, merge). They are
  not covered by these flows and are run by an operator on the host.

### Findings and next steps

- Place findings at `.ai-review/backlog-declare-wf/feedback/FUNCTIONAL_REVIEW.md`.
- If testing is clean, run `/accept-milestone`. Every checkpoint in this item's registry is `COMPLETE`.
- For findings, run `/apply-functional-review`. A same-scope fix takes its bounded branch. New or wider scope takes its
  broad branch, which creates a `backlog-declare-wf-remediation-<n>` child item.

## Next action

Manual functional testing of the checklist above, by the user. The gate stays closed until the user acts on it.
