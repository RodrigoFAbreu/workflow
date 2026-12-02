# Active Milestone

## Milestone

**Complete** (accepted by policy; no release, a `docs:` change). W67: `backlog-declare-wf` (`process`, governing version `2.2`), branch
`milestone/backlog-declare-wf`, base `3c2b9f402a6d5822b056ac6fcd2e4a0ac9988149`. The plan is
`docs/ai-workflow/BACKLOG_DECLARE_WF_PLAN.md` (revision 2); an archive copy is in `docs/milestones/completed/`. This repository declares the structured backlog file the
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

## Next action

No item is ready: no item is `next` or `in-progress` in `docs/backlog.yaml`. Set an item to `next` (then run `python3 scripts/workflow_backlog.py generate`), then run `/milestone-plan` to plan it.
