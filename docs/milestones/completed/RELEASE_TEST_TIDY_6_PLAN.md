# W66: release-test tidy 6 — the two nits of #224 and the brittle roadmap-row pins of the release tests (Revision 2)

Pull request title: `test: make the release tests' roadmap-row pins robust to the acceptance wording and tidy two release-test nits`
(only `tools/release/release_test.py` changes, which is not part of any release: the version does not change, so the title's impact must be none; see D-Release).

- **Work item:** `release-test-tidy-6` (`process`, automatic gates).
- **Requested by:** the Manager Super Orchestrator, owner standing order: a row of `docs/ROADMAP.md` (`Current` from this plan, `Done` from CP1, the last and only checkpoint).
- **Issue:** RodrigoFAbreu/workflow#224, read with all its comments (the issue has no comment), plus one new point named by the brief (the roadmap-row pins).
  **Branch:** `milestone/release-test-tidy-6` (bound by the Controller)
- **Base commit:** `a29c8da31c8149899908ee782c936fde6fde4026` (main after #225: the release source is 2.29.16; default gate version, no backlog file, so the prose roadmap applies)
- **Plan revision:** 2. One mechanism: make the release tests say exactly what they prove, change no shipped byte. Every checkpoint section carries its `<!-- CPn -->`/`<!-- /CPn -->` pair.

## 0. Phase 1, the investigation: every point on main at `a29c8da`

T is `tools/release/release_test.py`. Lines move: the code is found by name.

| Point | State on main (evidence) | Class |
| --- | --- | --- |
| #224 1: `PayloadPolishFiveReleaseTest.test_the_release_names_2_29_15_and_adds_no_record` | T line 5104: the method is named for 2.29.15 and its first assertion is `workflow_version == "2.29.16"` (T 5105); no code refers to the name (grep over the code finds only its definition); two historical finding records quote it (`docs/milestones/completed/payload-polish-5-findings.md` line 9 and a recorded finding in `docs/ai-workflow/WORKFLOW_STATE.json`) and stay as written | TRUE-FIX-NEEDED: rename to `test_the_release_names_2_29_16_and_adds_no_record` |
| #224 2: `PayloadPolishFourReleaseTest.test_every_record_changed_by_the_release_carries_its_sentence` starts with the all-records digest loop | T 5050 to 5054: the loop `for section in ("artifacts", "templates")` re-hashes every record's file; the 2.29.14 class's sentence test (T 4991) has no loop and is the model; the current class (2.29.16, T 5121 to 5125) carries the identical loop over the same tree, so the loop of the 2.29.15 class can never fail alone | TRUE-FIX-NEEDED: drop the loop (the digests stay pinned by the current class) |
| New: the roadmap-row pins end with `\| Done (accepted by policy; a \`fix:\` change, ... follows the merge) \|` | T 4957, 5018, 5073 and 5168: four copies in the classes of releases 2.29.13 to 2.29.16 (rows 55 to 58), each `row.rstrip().endswith(...)` of the whole ending. The roadmap's other Done rows show the acceptance step writing the wording `accepted by policy; ` and sometimes not (row for 2.29.11 reads `Done (a \`fix:\` change, ...`), so a pin of one wording breaks CI when the other is written. The grep `endswith("\| Done` and `accepted by policy` finds exactly those four and no other pin (`RoadmapTest` at T 3028 pins structure, not row endings) | TRUE-FIX-NEEDED: one shared helper |

Findings recorded:

- **(F1)** The other digest loops of T (the classes at T 4281, 4335, 4388 and 4447, and the 2.18.1 class) are not named by the issue and each is that class's own pin of its release's digests; they stay (KEEP) and are not touched.
- **(F2)** The new helper is a pure function plus a thin assertion wrapper. The ending pinned is exactly one of two strings, so nothing is weakened: the row starts with its number, names its work item, and ends with `| Done (` then the optional `accepted by policy; ` then `a \`fix:\` change, Workflow patch release <N> follows the merge) |`. A wrong release number, a missing Done, another type clause or trailing text still fails.

## 1. Goal and scope

The release tests stop breaking on the acceptance step's wording, and two misleading spots are tidied. Out of scope: every shipped file (`payload/`, `fixtures/`, `templates/`, `manifest.json` stay byte-identical, so every manifest digest, every count and `docs/release-history.md` are untouched), every other test of T, this repository's own installation (`.claude/`, `scripts/`, the managed documents of `docs/ai-workflow/`, `.workflow-manager/`, the managed blocks, the conformance workflow).

Open decisions: none; the plan finalizes no open decision row (this repository has no technical-decisions page).
The judgments made: the helper is a module-level function of T, not a method of a base class (four unrelated classes use it, and a function is testable on strings); this item's own roadmap row gets no pin (there is no release class for a non-releasing item); the older classes keep their roadmap tests, now one line each.

## 2. Design

### D-Helper (CP1)

Next to `_sha`, T gets:

1. `roadmap_row(number)`: the line of `docs/ROADMAP.md` that starts with `| <number> |`, or `None`.
2. `roadmap_row_is_done(row, number, item, release)`: true exactly when, after `rstrip`, the row starts with `| <number> | `, contains `item`, and ends with `| Done (a \`fix:\` change, Workflow patch release <release> follows the merge) |` or with the same text that has `accepted by policy; ` right after `Done (`. Both endings are built from one tail string, and the helper holds the only `endswith` call that contains `Done`, in the single form `row.endswith("| Done (" + clause + tail)` over the two clauses (`""` and `"accepted by policy; "`), so the two wordings cannot drift. The helper hard-codes the `fix:` patch-release tail, which is all the four rows need.
3. `assert_roadmap_row_done(test, number, item, release)`: finds the row (a missing row is a clear failure, not a `StopIteration`) and asserts `roadmap_row_is_done`, with the row in the failure message.

The four tests `test_the_roadmap_row_is_done` become one call each (`55`/`payload-polish-2`/`2.29.13`, `56`/`payload-polish-3`/`2.29.14`, `57`/`payload-polish-4`/`2.29.15`, `58`/`payload-polish-5`/`2.29.16`); the `assertIn(item, row)` they carried moves into the helper.

### D-Helper-Tests (CP1)

A new class `RoadmapRowPinTest`, after the 2.29.16 class, tests `roadmap_row_is_done` on strings: the row with the clause, the row without it, trailing whitespace (both pass); and the failure-only cases, each of which must be False: a wrong release number (the neighbour's, and `2.29.160`), a missing Done (`Current`, `Done` without parentheses, `Doing (`), another row number, another work item, another type clause (`a \`feat:\` change`), a missing type clause, trailing text after the closing `|`, and a clause other than `accepted by policy; `. The methods are six, and each case above lives in exactly one: (1) both wordings accepted, with trailing whitespace; (2) a wrong release number (the neighbour's and `2.29.160`); (3) a missing Done (`Current`, `Done` without parentheses, `Doing (`); (4) another row number, and another work item; (5) another clause or trailing text (a clause other than `accepted by policy; `, another type clause `a \`feat:\` change`, a missing type clause, and trailing text after the closing `|`); (6) `assert_roadmap_row_done` failing (an assertion error) for an absent row. The rename and the dropped loop add no method, so the class adds exactly 6 tests.

### D-Mutations (CP1)

Each is one scratch edit, in a scratch copy of the repository under `$TMPDIR` (never in the repository), and its failing tests are recorded:

- m1: `roadmap_row_is_done` ignores its `release` argument (the endings are built with the text `Workflow patch release ` followed by any version, the rest of the tail kept and still anchored at the end of the row): exactly one test fails, `RoadmapRowPinTest`'s wrong-release-number method (2); the four classes' roadmap tests still pass, because their rows carry the right release.
- m2: in a scratch copy of `docs/ROADMAP.md`, row 58's `Done` replaced by `Current`: the 2.29.16 class's roadmap test fails, and the three older rows pass.
- m3: in a scratch copy, row 58's release `2.29.16` replaced by `2.29.15`: the 2.29.16 class's roadmap test fails.
- m4: in a scratch copy, the clause `accepted by policy; ` removed from rows 55 to 58: all four roadmap tests still pass (the robustness the item exists for); with the clause present they pass too.
- m5: the digest of one record changed in a scratch copy of `manifest.json`: the failing set is **at least** `PayloadPolishFiveReleaseTest`'s sentence test and the sentence tests of the four classes F1 keeps (`AcceptanceFloorCommitReleaseTest`, `AcceptancePhaseGuardReleaseTest`, `PlainCommandMalformedStateReleaseTest`, `WordingPassPlainCommandsReleaseTest`), and `PayloadPolishFourReleaseTest`'s sentence test **passes** (it cannot fail, by design: it has no loop, the digests of this release are pinned by the current class). Other tests that hash the manifest's records may fail too; they are recorded, not a stop.

### D-Stop

If a pin fails on the fixed tree, if a mutation (m1 to m4: exactly the tests stated; m5: the "at least" set, with the stated test passing) does not fail what is stated, or if any existing test changes its result, **stop**: a point that cannot be done without a change outside T is recorded as a finding and excluded.

### D-Release

`docs/RELEASING.md` ("How a release happens", "Titles") ties a version change to a change of the release source that ships: the package is built from `manifest.json` and `payload/` (with `fixtures/` and `templates/`), and the maintainer tooling under `tools/` is not part of the installed release. The same page says a fix to `tools/release/` is `ci:`, `chore:`, `docs:` or `test:`, never an impact title, and that the title's impact must equal the manifest's version change (`none` when the version is unchanged). Only `tools/release/release_test.py` and the roadmap row change, so **there is no release**: no version change, no manifest record, no digest, no `docs/release-history.md` row, no protocol constant, no suite or class count that the manifest holds. The title is `test:` and impact `none`; there is no release checkpoint. The brief's release shape (three checkpoints, release 2.29.17) is therefore not used, and the brief's "if it does not, a non-releasing title" applies.

The roadmap row 59 is not pinned by any test (there is no release class for this item); CP1 writes it as `Done (a \`test:\` change, no release)`, without the `accepted by policy; ` clause, which the acceptance adds and nothing reads. A later item that pins the row of a `fix:` patch release uses `assert_roadmap_row_done`; a minor release row would need the tail as a parameter, which this item does not add.

### D-Staging

No shipped file changes, so stock `release.py stage-conformance --commit HEAD` stages from the tree as it is; the "Verification commands" of `docs/RELEASING.md` run as written: the nine payload suites from the staged fixture, run from inside it; `tools/release` with the zlib-ng interpreter `/home/rodrigo/.claude/projects/-home-rodrigo-Workspace-workflow-manager/orchestrator-files/runs-workflow/w0-ext-impl-r1/venv/bin/python` (the count rises by the 6 new methods only); `tools/docs` tests and `check_docs.py`; `check-manager-block` with `--manager-releases`. The new and touched tests also run under the Manager's reaper (the orphan rule): `reaper.py --report R.json --chunk-id tidy6 -- <zlib-ng python> -m unittest tools/release/release_test.py` restricted by name to `RoadmapRowPinTest` and the four release classes (`reaper.py` is the Manager repository's `tests/parallel/reaper.py`; orphans: only `[git]`, all `exited`). Mutations m1 to m5 run in scratch copies. Nothing runs an archive, remove or prune command against a real repository.

## 3. Checkpoints

| id | name | depends_on | complexity | session_target |
| --- | --- | --- | --- | --- |
| CP1 | Release-test tidy: the roadmap-row helper with its tests, the renamed method and the dropped duplicate loop | - | 1 | 1 |

<!-- CP1 -->
### CP1 — Release-test tidy: the roadmap-row helper with its tests, the renamed method and the dropped duplicate loop

**Files:** `tools/release/release_test.py`, `docs/ROADMAP.md`.

- D-Helper: the three functions next to `_sha`; the four roadmap tests become one call each. D-Helper-Tests: `RoadmapRowPinTest`. #224 point 1: the method is renamed `test_the_release_names_2_29_16_and_adds_no_record`. #224 point 2: the digest loop of `PayloadPolishFourReleaseTest.test_every_record_changed_by_the_release_carries_its_sentence` is dropped, with a docstring sentence on the class saying the digests are pinned by the current release's class. m1 to m5 run in scratch copies and each result is recorded.
- `docs/ROADMAP.md` carries the new row 59 (`Current` from this plan, in the style of its neighbours) and this checkpoint marks it `Done (a \`test:\` change, no release)` (the acceptance adds `accepted by policy; `). No other line of it changes.
- `git diff --stat a29c8da` shows only `tools/release/release_test.py`, `docs/ROADMAP.md` and this item's plan, registry, mapping and declaration; `git diff a29c8da -- payload fixtures templates manifest.json docs/release-history.md` shows nothing.

**Verification:** D-Staging (nine suites from the stock staged fixture, `tools/docs`, `check_docs.py`, `check-manager-block`, `tools/release` in the zlib-ng interpreter, the reaper run); m1 to m5 fail what D-Mutations says (m1 to m4 exactly, m5 at least, its stated test passing); `check-title "<the title>" --agree --head <the commit>` prints impact `none` and agrees with the unchanged manifest.
<!-- /CP1 -->

## 4. Functional review (for the later checklist)

Commands from `docs/RELEASING.md`, "Verification commands". Nothing runs against the real repository, the forge or the network. `$S` is a scratch directory under `$TMPDIR`.

| Flow | Do | Expect |
| --- | --- | --- |
| 1 | `git diff --name-only a29c8da -- payload fixtures templates manifest.json docs/release-history.md .claude scripts .workflow-manager .github CLAUDE.md` | nothing |
| 2 | `tools/release` tests, zlib-ng interpreter | all pass; 6 more tests than on `a29c8da` |
| 3 | in a scratch copy, remove `accepted by policy; ` from rows 55 to 58 of `docs/ROADMAP.md`, run the four roadmap tests | pass (m4) |
| 4 | in a scratch copy, change row 58's release number, run the 2.29.16 class | the roadmap test fails (m3) |
| 5 | `grep -n 'endswith(.*Done' tools/release/release_test.py` and `grep -n 'accepted by policy' tools/release/release_test.py` | the first hits only lines inside `roadmap_row_is_done` (none outside it); the second hits only lines inside `roadmap_row_is_done` and `RoadmapRowPinTest`; no release class pins the ending directly |
| 6 | the nine payload suites from a staged fixture; `tools/docs` tests and checker; `check-manager-block` with `--manager-releases`; `check-title` | all pass; impact `none`, agrees |

## 5. Disposition of every item

| Item | What | Checkpoint | Note |
| --- | --- | --- | --- |
| #224 1 | TRUE-FIX-NEEDED, renamed | CP1 | |
| #224 2 | TRUE-FIX-NEEDED, loop dropped | CP1 | digests stay pinned by the current class (m5) |
| Roadmap-row pins | TRUE-FIX-NEEDED, one helper | CP1 | D-Helper, D-Helper-Tests, m1 to m4 |
| Other digest loops of T | KEEP | - | not named, each pins its own release (F1) |
| Release | none | - | D-Release |

The artifact declaration `docs/ai-workflow/registry/release-test-tidy-6-artifacts.json` is generated by `workflow_state.generate_artifacts_declarations` and extended by hand: `tools/`, `payload/`, `fixtures/`, `templates/`, `manifest.json` and `docs/release-history.md` are classified at both stages (excluded at the plan stage, protected at the implementation stage), and every path the checkpoint's **Files** paragraph names is classified at both stages. `docs/ROADMAP.md` stays excluded at both stages, so the roadmap row is a classified, unprotected change (the acceptance rewrites it, and a protected row would stale the approval).
