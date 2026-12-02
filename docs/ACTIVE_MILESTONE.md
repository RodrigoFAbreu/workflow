# Active Milestone

## Milestone

**In progress** (implementing). W67: `backlog-declare-wf` (`process`, governing version `2.2`), branch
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
- CP2 (not started): `BacklogPageTest`, this item's own pin, and the item marked `done`.

## Next action

Run `/milestone-implement backlog-declare-wf` again for CP2.
