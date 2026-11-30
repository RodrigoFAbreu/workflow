# Active Milestone

## Milestone

**Complete** (accepted by policy; no release, a `test:` change). W66: `release-test-tidy-6` (`process`, governing version `2.2`), branch
`milestone/release-test-tidy-6`, base `a29c8da31c8149899908ee782c936fde6fde4026`. The plan is
`docs/ai-workflow/RELEASE_TEST_TIDY_6_PLAN.md` (revision 2). Issue RodrigoFAbreu/workflow#224 (both nits) and the
roadmap-row pins of the release tests; roadmap row 59. No release: the title is `test:` with impact `none`, and the
version stays 2.29.16. The previous item (`payload-polish-5`) is accepted; its narrative is in git history (`4fdf07b`
and earlier).

## Goal

The release tests say exactly what they prove and stop breaking on the acceptance step's wording. Only
`tools/release/release_test.py` and `docs/ROADMAP.md` (row 59) change. No shipped byte, manifest record, digest or
`docs/release-history.md` row changes.

## Progress

- CP1 (complete, `83ad192`, the only checkpoint): `roadmap_row`, `roadmap_row_is_done` and `assert_roadmap_row_done` next
  to `_sha`; the four roadmap-row tests (rows 55 to 58) each make one call; the new class `RoadmapRowPinTest` (6 tests);
  #224 point 1: `test_the_release_names_2_29_15_and_adds_no_record` is renamed `test_the_release_names_2_29_16_and_adds_no_record`;
  #224 point 2: the all-records digest loop of `PayloadPolishFourReleaseTest`'s sentence test is dropped (the current class
  pins the digests); roadmap row 59 added (`Done (a \`test:\` change, no release)`).
- Technical approval: `CURRENT`, at `83ad192`, recorded by policy.
- Since the reviewed commit, `HEAD` (`e29c198`) changes only `docs/ai-workflow/WORKFLOW_STATE.json`
  (`git diff --stat 83ad192 HEAD`), so the automated verification is not rerun for this checklist.

## Outcome

Accepted by policy at `83ad192`: functional flows 1 to 6 passed, pull request #226 has green checks and no
objection. The plan archive copy is `docs/milestones/completed/RELEASE_TEST_TIDY_6_PLAN.md`.

## Functional review checklist

### Setup

- Scratch work only. Every flow works in a scratch directory `$S` under `$TMPDIR`; no flow writes inside the product
  clone. Make scratch copies with `git clone --quiet <product clone> "$S/repo"` (a local read of the clone), and
  name the Python with `-B` so no bytecode is written.
- The `tools/release` suites need the pinned zlib-ng Python (`docs/RELEASING.md`, "Building locally"), here
  `PY=/home/rodrigo/.claude/projects/-home-rodrigo-Workspace-workflow-manager/orchestrator-files/runs-workflow/w0-ext-impl-r1/venv/bin/python`
  (Python 3.12). Never use the system Python for them. If that interpreter cannot import `zlib_ng`, flow 2 cannot run
  on this host.
- The base for the test-count comparison: `git clone --quiet <product clone> "$S/base" && git -C "$S/base" checkout --quiet a29c8da`.
- No flow needs a pull request, a forge call, `claude`, `codex`, `ssh` or a namespace. `check-title` is local.

### Test data

None. The subject is the committed tree at `HEAD`, which equals the reviewed content at `83ad192` for every file
except `WORKFLOW_STATE.json`.

### Flows

Run each from the scratch copy unless the flow says otherwise.

1. **Scope.** From the product clone: `git diff --name-only a29c8da -- payload fixtures templates manifest.json docs/release-history.md .claude scripts .workflow-manager .github CLAUDE.md`.
   Expect: no output.
2. **Release tests.** `cd "$S/repo" && "$PY" -B -m unittest discover -s tools/release -p '*_test.py'`.
   Expect: `OK`, with 6 more tests than in `$S/base` (run the same command there; compare the `Ran N tests` lines).
3. **Pins survive the wording change (m4).** `sed -i '/^| 5[5-8] |/s/accepted by policy; //' "$S/repo/docs/ROADMAP.md"`, then
   `"$PY" -B -m unittest discover -s tools/release -p 'release_test.py' -k test_the_roadmap_row_is_done`.
   Expect: 4 tests, `OK`.
4. **A wrong release number fails (m3).** In a fresh scratch copy: `sed -i '/^| 58 |/s/Workflow patch release 2.29.16/Workflow patch release 2.29.15/' "$S/repo/docs/ROADMAP.md"`,
   then the same command as flow 3.
   Expect: exactly one failure, `PayloadPolishFiveReleaseTest.test_the_roadmap_row_is_done`, with row 58 quoted in its message.
5. **Helper and clause use.** From the product clone:
   `grep -n 'endswith(.*Done' tools/release/release_test.py` and `grep -n 'accepted by policy' tools/release/release_test.py`.
   Expect: the first lists only lines inside `roadmap_row_is_done`; the second lists only lines inside `roadmap_row_is_done`
   and `RoadmapRowPinTest`. No release class pins the row ending directly.
6. **Payload suites, docs and manager block.** In `$S/repo`:
   `python3 tools/release/release.py stage-conformance --commit HEAD --out "$S/fixture"`, then run the nine suites from
   `$S/fixture/scripts` as `docs/RELEASING.md` gives them (`python3 -B`, one per name in the manifest's
   `manager.conformance.suites`, `</dev/null`). Then `python3 -m unittest discover -s tools/docs -p '*_test.py'`,
   `python3 tools/docs/check_docs.py`, `python3 tools/release/release.py check-manager-block --commit HEAD --manager-releases tools/release/manager-releases.json`,
   and `python3 tools/release/release.py check-title "test: make the release tests' roadmap-row pins robust to the acceptance wording and tidy two release-test nits" --agree --head 83ad192`.
   Expect: every command exits 0; `check-title` prints impact `none` and agrees with the unchanged manifest.

### Expected result of the whole checklist

Flows 1 to 6 all pass. Flows 3 and 4 use scratch copies only, so the product clone stays as it is.

### Known limitations and out of scope

- No shipped file changes, so there is no release, no manifest record, no digest and no release-history row.
- The other digest loops of `release_test.py` (the 2.18.1 class and the classes at T 4281, 4335, 4388 and 4447) are not named
  by the issue; each pins its own release, and they stay as they are.
- The roadmap-row helper hard-codes the `fix:` patch tail. A later minor-release row needs that tail as a parameter.
- Row 59 has no pin: there is no release class for a non-releasing item.
- Not run in the sandbox, and not part of this checklist: the reaper run under the Manager repository (a Manager-side
  file), `workflow-manager verify .` (needs the release cache) and the self-review mutations m1, m2 and m5, which the
  implementation bundle records.

### Where findings go

Findings go in `.ai-review/release-test-tidy-6/feedback/FUNCTIONAL_REVIEW.md`. Once testing is clean, `/accept-milestone`
is the only acceptance command, and it needs every checkpoint `COMPLETE` (CP1 is). If a finding needs a change,
`/apply-functional-review` routes it: the bounded branch for a same-scope fix, or a `release-test-tidy-6-remediation-<n>`
child item for new or wider scope.

## Next action

The next incomplete milestone in `docs/ROADMAP.md`, ready for `PLANNING`: run `/milestone-plan`. No backlog is declared and
no roadmap row beyond row 59 is waiting, so name the next item when planning.
