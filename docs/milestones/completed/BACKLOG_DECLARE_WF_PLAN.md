# W67: declare this repository's structured backlog file and generate the roadmap page from it (Revision 2)

Pull request title: `docs: declare a structured backlog file and generate the roadmap page from it`
(no shipped file changes, so the version stays 2.29.16 and the title's impact must be none; see D-Release. The brief's
`fix:` title and release 2.29.18 are not used: `check-title` refuses a `fix:` title against an unchanged version, and
nothing under `payload/` needs to change. Recorded as finding F3.)

- **Work item:** `backlog-declare-wf` (`process`, automatic gates, default governing version).
- **Requested by:** the Manager Super Orchestrator: the Workflow's own backlog file, so a Controller or a lane picks the
  next item with `python3 scripts/workflow_backlog.py next` instead of reading prose. This plan adds row 60 to the prose
  roadmap (`Current`, in the style of its neighbours); CP1 replaces the page by the generated one, where the same item is
  `In progress`, and CP2, the last checkpoint, marks it done (`Done`).
- **Base commit:** `3c2b9f402a6d5822b056ac6fcd2e4a0ac9988149` (`main`; the release source is 2.29.16, this repository's
  installation is 2.29.16, no backlog declared). **Branch:** `milestone/backlog-declare-wf` (bound by the Controller).
- **Plan revision:** 2 (round 1 of the local review, `LPR-R1-001` to `-005`, applied; see the decisions in D-File, D-Pins, D-Stale-Page, D-Declaration, D-Mutations and section 4). Two checkpoints. Every checkpoint section carries its `<!-- CPn -->`/`<!-- /CPn -->` pair.

## 0. Phase 1, the investigation: current main at `3c2b9f4`

- `python3 scripts/workflow_backlog.py next` prints `{"declared": false}`: `WORKFLOW_CONFIG.json` has no `backlog` key.
- **The Controller repository** (read-only): `docs/backlog.yaml` (799 lines, one item per roadmap row, each with a `detail`
  page), a `docs/ROADMAP.md` that is the built-in generator's page (heading, generated-marker comment, table) and a
  `backlog` key with `file` and `roadmap` only. **The Manager repository** (`WORKFLOW_MANAGER_BACKLOG_DECLARE_PLAN.md`)
  carried only open items, put the orientation text and the principles in the file's comment header, added the config key
  and a stale-page test, and removed the tests that pinned prose. This item follows both, with one difference: the Manager
  has no release pins, this repository has (next bullets).
- **The current page** `docs/ROADMAP.md` (145 lines): a header with a stamp, "How to read this roadmap", a 59-row table
  "What's next" (rows 1 to 59; 24 is replaced by 24b and 24c), "Done" (releases 2.3.1 to 2.9.1), "Later (open items)",
  "Open defects" and ten "Principles". Open rows: 12 and 13 (waiting on the Controller), 26c and 27 (Later, unscheduled);
  the open defect list has one open entry (#30 part 2). Every other row is Done.
- **What pins the page** (`T` is `tools/release/release_test.py`; lines move, code is found by name):
  1. class `RoadmapTest` (T 3055 to 3092): four tests that read the prose headings, row text ("small Workflow fix
     release", "Controller C10", "M3"), "**Workflow 2.8.0**" and the open-defect row. The generated page has none of it.
  2. the helpers `roadmap_row`, `roadmap_row_is_done`, `assert_roadmap_row_done` (T 65 to 89) and the four
     `test_the_roadmap_row_is_done` methods of `PayloadPolishTwoReleaseTest` to `PayloadPolishFiveReleaseTest` (rows 55
     to 58): a row starts `| N |` and ends `| Done (<accepted by policy; >a \`fix:\` change, Workflow patch release V follows
     the merge) |`. The generated page numbers rows by `order`, not by the old row numbers, and its status cell is
     `Done (<release>)` or `Done`; it has no such prose. Class `RoadmapRowPinTest` tests the string helper.
  3. `test_a_change_elsewhere_is_unchanged` (T 6170) names `docs/ROADMAP.md` in a list of paths: a path list, unaffected.
  4. `BacklogReleaseTest` runs the shipped script from a scratch `scripts/`: unaffected.
  A full run of `tools/release` on a scratch copy with the new file, config key and generated page fails exactly these
  eight tests (4 errors in `RoadmapTest`, 4 failures in the row pins) and nothing else; `tools/docs` (34 tests) and
  `check_docs.py` pass.
- `tools/docs/check_docs.py` excludes `docs/ROADMAP.md` (`EXCLUDED`) and checks only `docs/*.md`, so neither the header
  stamp nor the internal-id rule reads the page, and `docs/backlog.yaml` is not a page. The `check_docs_test.py` use
  (line 108) writes a synthetic tree.
- Where the roadmap is referenced: `CLAUDE.md` ("The roadmap is `docs/ROADMAP.md`", still true), `README.md` line 62 (a
  step for a new repository, still true for one that declares nothing), `docs/RETENTION.md`, `docs/ACTIVE_MILESTONE.md`
  (excluded; its closing "Next action" names the prose roadmap and the workflow commands rewrite it), the commands and
  `docs/ai-workflow/` documents (the installation: untouched) and finished plans. None needs an edit.
- `docs/ai-workflow/WORKFLOW_CONFIG.json` is **not protected**: `.workflow-manager/installation.json` lists it as
  `generated` (source `template`), never `managed`; this item's own declaration excludes it at both stages; the Manager's
  item and the Controller both declare through it; `BACKLOG_FILE.md`, "Setup" step 1, says to edit it. Nothing was found
  that stops the item (no protected path is edited).
- `workflow_backlog.py generate --replace`, `check`, `next` and `preflight-accept backlog-declare-wf` were run in a scratch
  clone with the file of D-File: they print `{"declared": true, "generated": "docs/ROADMAP.md", "generator": "built-in"}`,
  `fresh: true`, the item, and `ok: true`.

Findings recorded: **(F1)** the 51 older done rows and the prose "Done" list are not carried (D-File). **(F2)** acceptance
edits `status` (and `release`) only and regenerates the page, so no wording is rewritten by acceptance and the old
`accepted by policy; ` pin problem cannot occur: the pins read the status cell (D-Pins). **(F3)** the brief's two
statements about a release conflict: the opening one says docs and tests only with no release unless a shipped file
changes, and the later one asks for a `fix:` title and release 2.29.18. No shipped file needs to change (INV-1: nothing
under `payload/`, `templates/`, `fixtures/` or `manifest.json` moves), a `fix:` title cannot agree with an unchanged
version, and 2.29.17 is the next patch number anyway; so this plan takes the first statement. If a release is wanted, it
needs a shipped change that is not part of this item.

## 1. Goal and scope

**Deliverable:** this repository declares the backlog file the Workflow ships. A new `docs/backlog.yaml` holds every open
item, this item, and the done items whose release numbers the release tests pin; `docs/ai-workflow/WORKFLOW_CONFIG.json`
gains the `backlog` key; the prose `docs/ROADMAP.md` is replaced, once, by the page the built-in generator writes
(`generate --replace`; the old page stays in git history); the release tests that pinned prose now pin the file and the
generated page, and a new class fails on a stale page.

Out of scope: every shipped file and every installed file (`payload/`, `templates/`, `fixtures/`, `manifest.json`,
`docs/release-history.md`, `.claude/`, `scripts/`, `.workflow-manager/`, the managed documents of `docs/ai-workflow/`);
the Workflow commands' wording; a `generator` of our own; `detail` pages (`docs/items/` is not created); a CI workflow step
(the new test runs in the existing `tools/release` selection, which `tests.yml` already runs).

Open decisions: none (this repository has no technical-decisions page). Nothing runs an archive, remove or prune command
against a real repository.

## 2. Design

### D-File (CP1)

`docs/backlog.yaml`: a comment header, `version: 1`, `items:`, then 13 items. **What it holds:** every open item (five
`idea` items condensed from rows 12, 13, 26c and 27 and the open defect; two more from the "Later" prose: the longer-term
list and functional validation), the done items of rows 55 to 58 (the ones the release tests pin, each with its `release`),
row 59 (`release-test-tidy-6`, done, no release), and this item. **What it does not hold:** rows 1 to 54 and the prose
"Done" list: no test reads them, the format does not require done items (nothing `depends_on` them), and 54 shortened
titles without their context would be a worse record than the page's git history, which the header names with a link to
`3c2b9f4`. Titles are at most 200 characters (the format's limit; the longest is under 190).

The items, in order (the file's `items:` block, exactly; ids are work item ids; `order` is unique):

| order | id | status | release / size | title (as quoted in the file) |
| --- | --- | --- | --- | --- |
| 1 | `payload-polish-2` | done | `"2.29.13"` | The second payload polish batch (W62) |
| 2 | `payload-polish-3` | done | `"2.29.14"` | The third payload polish (W63) |
| 3 | `payload-polish-4` | done | `"2.29.15"` | The fourth payload polish (W64) |
| 4 | `payload-polish-5` | done | `"2.29.16"` | The fifth payload polish (W65) |
| 5 | `release-test-tidy-6` | done | none | The sixth release-test tidy (W66), a `test:` change, no release |
| 6 | `backlog-declare-wf` | in-progress (done in CP2) | size 2 | Declare this repository's backlog in docs/backlog.yaml and generate the roadmap page from it |
| 7 to 13 | `controller-c10`, `m3-controller-loop`, `multi-worktree-tests`, `review-data-simplification`, `plan-correction-after-implementation`, `longer-term-evolution`, `functional-validation-evolution` | idea | none | one line each, from the prose rows and "Later" paragraphs |

A `release` value is quoted (`"2.29.13"`: a plain value must start with a letter). Every title that is not a valid plain value (BACKLOG_FILE.md, "The accepted form"; `_check_plain` in the script: it must start with a letter and contain none of `: `, ` #`, `,`, `[`, `]`, `{`, `}`) is double-quoted: item 5's title has a comma, and every title with a backquoted `test:` or a colon is quoted. When in doubt the file quotes the title, and `check` proves every line parses (LPR-R1-003).

**The orientation text** goes into the file's leading comment block (the built-in generator has no slot for prose, `check`
compares the page byte for byte, and a declared generator would be a second mechanism the Controller does not use): what
the file is and where its format is documented; the four status words as the format defines them; that the page is
generated and the file is edited; where the earlier prose roadmap is; that the Controller's and the Manager's plans live in
their own repositories; and the ten Principles **verbatim** (the size rule, principle 10, is cited by the lane). The
page's header stamp disappears with the prose page: `docs/ROADMAP.md` is not a user page for the checker.

### D-Config (CP1)

The key is added after `supported_versions`, in the Controller's shape, with `roadmap` spelled out:

```json
"backlog": {
  "file": "docs/backlog.yaml",
  "roadmap": "docs/ROADMAP.md"
}
```

No `generator`. The file had no final newline and the edit keeps that: a `git diff` shows the key's lines and the comma
after `]` only. No other key, order or indent changes. The same exact path is moved from excluded to **protected** at the
implementation stage (D-Declaration): no command writes this file during an item, and the key is the item's deliverable.

### D-Page (CP1)

`python3 scripts/workflow_backlog.py generate --replace` replaces the prose page once; from then on `generate` rewrites it
and acceptance regenerates it in the completion commit. The generated page is not edited by hand.

### D-Pins (CP1)

1. `RoadmapTest` is deleted (its four tests pinned prose the generated page does not carry).
2. New module-level helpers, next to `_sha`, replace the three row helpers:
   `roadmap_item_row(item)` returns the line of `docs/ROADMAP.md` whose second cell ends with `` `<item>` `` (or `None`);
   `roadmap_status_cell(row)` returns the status cell of a row, located from the right (the row's last three cells are `Status`, `Size` and `Depends on`), never by a plain split on `|` from the left: the generator escapes a `|` in a title as `\|` (`_escape_title`), which a left split would count as a cell boundary (LPR-R1-004); `assert_item_done(test, item, release)` finds the row (a
   missing row is a clear failure), and asserts that the status cell is exactly `Done (<release>)`, or exactly `Done` when
   `release` is `None`. The cell is compared whole, so `Done (2.29.130)`, `Done (2.29.13` and `In progress` all fail.
3. The four `test_the_roadmap_row_is_done` methods become one call each: `assert_item_done(self, "payload-polish-2",
   "2.29.13")` and its three neighbours (`-3`/`2.29.14`, `-4`/`2.29.15`, `-5`/`2.29.16`). The row numbers are no longer
   used: ids are stable, numbers are not.
4. `RoadmapRowPinTest` is rewritten to test the string helpers (`roadmap_status_cell` and the cell comparison) on strings:
   the right release passes; a wrong release (the neighbour's, and `2.29.130`) fails; a release expected but the cell
   reading `Done` fails; `Done` expected but the cell carrying a release fails; `In progress` and `Idea` fail; another
   item's row fails; trailing text after the cell closes fails; a row whose item cell contains an escaped pipe (`\|`) still yields the right status cell; a missing row is a clear failure.
5. **The wording rule of the brief:** acceptance rewrites a prose row to `Done (accepted by policy; ...)`; with a backlog
   it edits only the `status` (and `release`) lines and regenerates the page, so there is no such wording and nothing for
   a pin to trip on. The pin for this item (CP2) therefore asserts the whole status cell `Done`, which the acceptance's
   regeneration leaves byte for byte (it accepts a done item as a no-op on the file and regenerates the same page).

### D-Stale-Page (CP2)

A new class `BacklogPageTest` in `T` (the `tools/release` selection runs in every gate and in CI; no workflow file is
edited). It runs `scripts/workflow_backlog.py` (this repository's installed copy) with `sys.executable -I`, no network,
every process waited for, nothing left behind:

1. on this repository (`--repo-root` the repository), `check` exits 0, and its JSON is `declared: true`, `fresh: true`,
   `roadmap: docs/ROADMAP.md`; `status` reports `valid: true` and `roadmap_fresh: true`.
   Tests 2 to 4 build their scratch copy from the script, a **config the test writes itself** (the repository's config
   with the `backlog` key, or, for test 4, with an unknown key added inside it; never a copy of the repository's own
   config file, so dropping the key from the repository's config, m3, does not reach them), the file and the page in a
   temporary directory (LPR-R1-001):
2. on a scratch copy whose page has one line
   changed, `check` exits 1, stderr names `roadmap_stale`, and the three files are byte for byte unchanged afterwards (the
   no-write proof of this failure path).
3. on a scratch copy whose file has an unknown item key, `check` exits 2, stderr names `backlog_invalid`, and the three files
   are unchanged (the no-write proof of the second failure path).
4. on a scratch copy whose config has an unknown key inside `backlog`, `check` exits 2, stderr names
   `declaration_invalid`, and the files are unchanged.
5. the declared file holds this item, with a size, and every id of the pinned done items; the file has no item whose id
   fails the id rule (the script's own `status` reports `valid: true`, so this is read from that JSON).
6. this item's own pin (CP2): `assert_item_done(self, "backlog-declare-wf", None)`, in a new test of this class, so it
   exists from the checkpoint that makes the row `Done`.

### D-Declaration

`docs/ai-workflow/registry/backlog-declare-wf-artifacts.json` is generated by `workflow_state.generate_artifacts_declarations`
(`work_item_type` `process`) and extended: **plan stage**, `docs/backlog.yaml` is added to `excluded_paths` (the generator
wrote this declaration before the backlog was declared, so it does not classify the file: the "items in flight at adoption"
repair of `BACKLOG_FILE.md`); **implementation stage**, `docs/backlog.yaml` is added to `excluded_paths` (acceptance edits
it after the approval, and `preflight-accept` refuses a protected backlog path; `docs/ROADMAP.md` is already excluded at
both stages), `docs/ai-workflow/WORKFLOW_CONFIG.json` moves from `excluded_paths` to `protected_paths`, and `tools/`,
`payload/`, `fixtures/`, `templates/`, `manifest.json` and `docs/release-history.md` stay protected (the template
protects them; nothing under them but `tools/release/release_test.py` changes). `WORKFLOW_CONFIG.json` is protected here with no precedent in this repository's other declarations, and
`/approve-review`'s remark that its dirtiness never blocks no longer holds for this item: nothing in the item rewrites
it between CP1 and acceptance (no Workflow command does), but a `workflow-manager update` that regenerates it and is
merged from `main` during the item would stale the technical approval. The item takes no concurrent installation change
(LPR-R1-005). The item's own plan, registry and mapping
are plan-stage protected; its own declaration file is implementation-stage protected. So the deliverable is protected
wherever acceptance does not write it: the config key and the tests are protected, the file and the page are excluded
and guarded by the tests of D-Pins and D-Stale-Page. Every path in a checkpoint's **Files** paragraph is classified at
both stages by this declaration; the early check at the publication point verifies it.

### D-Release

No shipped byte, manifest record, digest or `docs/release-history.md` row changes; the version stays 2.29.16 and the
release count and suite counts of `T` are unchanged except for the tests this item adds and removes. The title is `docs:`
with impact `none`: `python3 tools/release/release.py check-title "docs: declare a structured backlog file and generate
the roadmap page from it" --agree --head <the head>` prints impact none and agrees. INV-1 holds for consumers: the
shipped script and document are untouched, and a repository without a `backlog` key behaves as before.

### D-Staging

No shipped file changes, so `python3 tools/release/release.py stage-conformance --commit HEAD --out "$TMPDIR/fixture"`
stages from the tree as it is. The commands are those of `docs/RELEASING.md`, "Verification commands": the nine payload
suites run from inside the fixture (`python3 -B`, one per name in the manifest's `manager.conformance.suites`,
`</dev/null`); `tools/release` with the zlib-ng interpreter
`/home/rodrigo/.claude/projects/-home-rodrigo-Workspace-workflow-manager/orchestrator-files/runs-workflow/w0-ext-impl-r1/venv/bin/python`
(`-m unittest discover -s tools/release -p '*_test.py'`); `python3 -m unittest discover -s tools/docs -p '*_test.py'`;
`python3 tools/docs/check_docs.py`; `python3 tools/release/release.py check-manager-block --commit HEAD --manager-releases
tools/release/manager-releases.json`; and `workflow-manager verify .` where the release cache has the installed release
(CI runs it; the config key must not make it report drift because the file is a `generated` entry). The new and touched
tests also run under the Manager's reaper (the orphan rule): `reaper.py --report R.json --chunk-id backlog-declare-wf --
<zlib-ng python> -m unittest` restricted by name to `BacklogPageTest`, `RoadmapRowPinTest` and the four release classes
(`reaper.py` is the Manager repository's `tests/parallel/reaper.py`; orphans: none or only `[git]`, all `exited`).

### D-Mutations

Each is one edit in a scratch clone under `$TMPDIR` (never in the repository); its failing tests are recorded.

- m1 (stale page): the heading line of the generated `docs/ROADMAP.md` changed (a line no row pin reads): exactly
  `BacklogPageTest`'s first test fails (tests 2 to 4 use their own copies; the row pins read rows only).
- m2 (the check ignores staleness): in the scratch copy of the script that D-Stale-Page 2 runs, `check` made to report
  fresh: only that test fails (the live test passes, so this is failure-only).
- m3 (the key is dropped): the `backlog` key removed from the scratch clone's config: exactly `BacklogPageTest`'s first
  and fifth tests fail (`declared: false`); tests 2 to 4 write their own config and test 6 reads the page, so they pass.
- m4 (a release number): `release: "2.29.15"` changed to `"2.29.14"` in the scratch file and the page regenerated: exactly
  `PayloadPolishFourReleaseTest`'s row test fails, with the row quoted.
- m5 (the acceptance's own edit): on the scratch clone `accept backlog-declare-wf` run after CP2: the file and page are
  byte for byte unchanged (the item is done already), `check` still exits 0, and `BacklogPageTest` and the pins pass; with
  the item reset to `in-progress`, `accept` changes only that item's `status` line and the page, and this item's pin
  passes again. This is the proof that acceptance cannot trip a pin.
- m6 (INV-1): `git diff 3c2b9f4 --name-only` lists only `docs/backlog.yaml`, `docs/ROADMAP.md`,
  `docs/ai-workflow/WORKFLOW_CONFIG.json`, `tools/release/release_test.py`, this item's plan, registry, mapping,
  declaration, and the workflow's own bookkeeping files; `git diff 3c2b9f4 -- payload fixtures templates manifest.json
  docs/release-history.md .claude scripts .workflow-manager .github CLAUDE.md` is empty.

## 3. Checkpoints

| id | name | depends_on | complexity | session_target |
| --- | --- | --- | --- | --- |
| CP1 | Declare the backlog: the file, the config key, the generated page and the pins that move with them | - | 2 | 1 |
| CP2 | The stale-page check, this item's own pin, and the item marked done | CP1 | 1 | 1 |

<!-- CP1 -->
### CP1 — Declare the backlog: the file, the config key, the generated page and the pins that move with them

**Files:** `docs/backlog.yaml`, `docs/ai-workflow/WORKFLOW_CONFIG.json`, `docs/ROADMAP.md`, `tools/release/release_test.py`.

- D-File: write `docs/backlog.yaml` (the header, the 13 items, this item `in-progress`). D-Config: the key. D-Page:
  `python3 scripts/workflow_backlog.py generate --replace`, then `check` (exit 0), `next` (this item) and
  `preflight-accept backlog-declare-wf` (`ok: true`).
- D-Pins: delete `RoadmapTest`; replace the three row helpers by `roadmap_item_row`, `roadmap_status_cell` and
  `assert_item_done`; the four row tests call it; rewrite `RoadmapRowPinTest`. After this checkpoint the `tools/release`
  run is green with the same count as before minus the four deleted `RoadmapTest` tests plus the new string tests.
- The checkpoint is one unit because the page, the config and the pins that read the page must move together to keep the
  gate green.

**Verification:** D-Staging; m4 and m6; `check-title` prints impact `none`.
<!-- /CP1 -->

<!-- CP2 -->
### CP2 — The stale-page check, this item's own pin, and the item marked done

**Files:** `tools/release/release_test.py`, `docs/backlog.yaml`, `docs/ROADMAP.md`.

- D-Stale-Page: the class `BacklogPageTest` with its tests 1 to 5 and its two failure-path no-write proofs.
- This item: `docs/backlog.yaml` sets `backlog-declare-wf` to `status: done` (no `release`), `generate` rewrites the
  page, and test 6 pins the whole status cell `Done`. The acceptance then runs `accept` on a done item: a no-op on the
  file, the same page (m5).
- `git diff 3c2b9f4 -- payload fixtures templates manifest.json docs/release-history.md` is empty.

**Verification:** D-Staging (the full run, with the reaper run); m1, m2, m3 and m5 fail or pass as D-Mutations says;
`check-title` prints impact `none` and agrees with the unchanged manifest.
<!-- /CP2 -->

## 4. Functional review (for the later checklist)

Commands from `docs/RELEASING.md`, "Verification commands". Nothing runs against the real repository, the forge or the
network; `$S` is a scratch directory under `$TMPDIR` and every flow works on `git clone` copies.

| Flow | Do | Expect |
| --- | --- | --- |
| 1 | from the clone: `python3 scripts/workflow_backlog.py next`, `check`, `status` | `next` before CP2 answers this item; from CP2 on it exits 2 with `no_ready_item` on stderr (the file holds only `done` and `idea` items), which is the expected result and not a defect; `check` exits 0 with `fresh: true`, `status` says `valid: true` |
| 2 | `git diff --name-only 3c2b9f4 -- payload fixtures templates manifest.json docs/release-history.md .claude scripts .workflow-manager .github CLAUDE.md` | nothing |
| 3 | `tools/release` tests, zlib-ng interpreter | all pass |
| 4 | m1: edit one line of the page in a scratch copy and run `check` | exit 1, `roadmap_stale`, nothing written |
| 5 | m4: change one release in the scratch file, regenerate, run the four row tests | exactly one fails |
| 6 | the nine payload suites from a staged fixture; `tools/docs` tests and checker; `check-manager-block`; `check-title` | all exit 0; impact `none`, agrees |

## 5. Disposition of every item

| Item | What | Checkpoint | Note |
| --- | --- | --- | --- |
| The backlog file | `docs/backlog.yaml`, 13 items | CP1 | D-File |
| The config key | `backlog` in `WORKFLOW_CONFIG.json` | CP1 | D-Config; not protected before this item |
| The generated page | `generate --replace` | CP1 | D-Page |
| Prose pins | deleted or moved to ids and the status cell | CP1 | D-Pins; F2 |
| Stale-page check | `BacklogPageTest` | CP2 | D-Stale-Page; two failure paths with no-write proofs |
| Roadmap row for this item | prose row 60 `Current` from this plan; generated row `In progress` from CP1; `Done` from CP2 | CP1, CP2 | D-Pins 5 |
| Release | none | none | D-Release; F3 |
