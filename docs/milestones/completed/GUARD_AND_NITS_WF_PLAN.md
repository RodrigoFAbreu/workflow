# W68: Workflow 2.29.17 — the escaped-unicode guard accepts a literal backslash-u (#230), and the backlog follow-up nits (#229) (Revision 2)

Pull request title: `fix: let the escaped-unicode guard accept a literal backslash-u in a recorded finding`
(a shipped test file changes, the behaviour of every working path does not: the version change is the next patch, so the title's impact must be patch; see D-Release).

- **Work item:** `guard-and-nits-wf` (`process`, automatic gates).
- **Requested by:** the Manager Super Orchestrator, owner standing order: a row of `docs/ROADMAP.md` (the backlog item `guard-and-nits-wf`, `in-progress` from this plan, `done` with its release from CP2, the last checkpoint).
- **Issues:** RodrigoFAbreu/workflow#230 and #229, each read with all its comments (neither has a comment).
  **Branch:** `milestone/guard-and-nits-wf` (bound by the Controller)
- **Base commit:** `c0a23269b63861f3bc8374f2b4dc28c5d2e92878` (main after #228: the release source is 2.29.16; the default gate version is 2.2; this repository declares its backlog, so the roadmap page is generated from `docs/backlog.yaml`).
- **Plan revision:** 1. One mechanism: the live-state guard reads escape sequences instead of searching bytes for a substring. Every checkpoint section carries its `<!-- CPn -->`/`<!-- /CPn -->` pair.

## 0. Phase 1, the investigation: every point on main at `c0a2326`

S is `payload/scripts/workflow_state_test.py`. Lines move: the code is found by name.

| Point | State on main (evidence) | Class |
| --- | --- | --- |
| #230: the guard rejects a legitimate state | S `TestCanonicalStateSerialization.test_live_workflow_state_has_no_escaped_unicode_sequences` (S 12519 to 12529) reads the raw text of `docs/ai-workflow/WORKFLOW_STATE.json` and asserts `assertNotIn("\\u00", text)` and `assertNotIn("\\u20", text)`. The canonical serializer (`ws._serialize_state`, `ensure_ascii=False`) writes a literal backslash as `\\`, so a recorded finding quoting a backslash-u is stored as `\\u0000`, which contains the searched substring `\u00` although no escape sequence is present. A scratch reproduction on a state holding the text `A\u0000B` reproduces it: the canonical bytes contain `\\u0000` and the old assertion fails on a canonical state. The guard also misses real escapes it was meant to catch: it looks only for the prefixes `\u00` and `\u20`, so `\u2192` (an arrow) and every astral pair (`\ud83d\ude00`) pass it. The neighbouring `test_live_workflow_state_bytes_equal_canonical_serialization_of_its_own_parsed_content` (S 12537) already makes the file equal to its own canonical form, but a state with no non-ASCII text satisfies both forms, and the issue asks that the escaped-output check stay | TRUE-FIX-NEEDED |
| #229 1: `roadmap_status_cell` splits on every `\|` | `tools/release/release_test.py` `_roadmap_row_cells` (line 65) locates the cells from the right (`rsplit("|", 3)`), `roadmap_status_cell` (line 80) and `roadmap_item_row` (line 86) use it, and `RoadmapRowPinTest.test_an_escaped_pipe_in_the_title_still_yields_the_status_cell` (line 5350) pins a title holding `A \| B`. Done by `c0a2326` (#228) | ALREADY-FIXED |
| #229 2: the backlog header says the Principles are kept verbatim | `docs/backlog.yaml` line 21 reads `# Principles (kept from the earlier roadmap, without its bold markers):`. Done by `c0a2326` | ALREADY-FIXED |
| #229 3: `BacklogPageTest.scratch` runs `git init` without `stdin` and `timeout` | `tools/release/release_test.py` lines 3180 and 3181: `subprocess.run(["git", "init", "-q", str(tmp)], check=True, stdin=subprocess.DEVNULL, timeout=120)`. Done by `c0a2326` | ALREADY-FIXED |

Findings recorded:

- **(F1)** The three #229 points were all fixed by #228 before this item started; the small-nits checkpoint the brief allows does not exist (two checkpoints, not three). Nothing in `tools/release/release_test.py` changes for #229. The issue stays open for the orchestrator to close with the merge of this item (outward-facing: this plan does not do it).
- **(F2)** The brief says the roadmap row's ending is pinned as `Done (accepted by policy; a `fix:` change, Workflow patch release 2.29.17 follows the merge)`. This repository's roadmap is generated from the backlog file, and the generator writes only `Done` or `Done (<release>)` (a `release` is 1 to 40 characters of `A-Za-z0-9._+-`), so that wording cannot appear on the page; it lives in `docs/ACTIVE_MILESTONE.md`. The pin is therefore `assert_item_done(self, "guard-and-nits-wf", "2.29.17")`, whose whole-cell comparison is the helper the earlier item made robust, and CP2 writes `status: done` and `release: "2.29.17"` in the backlog file itself, so acceptance (which regenerates an already-done item and changes nothing else) cannot change the cell.
- **(F3)** The old guard's two prefixes also reject a legitimate NUL or other control character in a recorded text (`\u0000` is the canonical form of a real control character). The new rule flags only escapes of a code point of 0x80 or more, which is what `ensure_ascii=True` produces and the canonical form never does.

## 1. Goal and scope

The live-state guard accepts every canonical state (a literal backslash-u, a real control character) and rejects every escaped non-ASCII character. Out of scope: every other test and script (byte-identical), every refusal, exit code and message, `tools/release/release_test.py`'s #229 helpers (already right), every documentation page other than the release-history row, the backlog file and the roadmap page. This repository's own installation (`.claude/`, `scripts/`, the managed documents of `docs/ai-workflow/`, `.workflow-manager/`, the managed blocks, the conformance workflow) stays untouched.

Open decisions: none; the plan finalizes no open decision row (this repository has no technical-decisions page).

## 2. Design

### D-Guard (CP1; S)

1. **The helper.** S gains `import re` (in sorted position) and, before `TestCanonicalStateSerialization`, a module-level `_ESCAPE_RE = re.compile(r"\\(?:u([0-9a-fA-F]{4})|[^u])")` and `_escaped_non_ascii_sequences(text)`, which returns the list of the matched `\uXXXX` sequences whose code point is 0x80 or more, in order. The expression consumes a backslash together with the one character after it, so the pair `\\` is one token and the `u0000` after it is plain text: only an escape whose backslash is itself unescaped is a sequence.
2. **The live guard.** `test_live_workflow_state_has_no_escaped_unicode_sequences` keeps its name and docstring (extended by one sentence) and asserts `assertEqual(_escaped_non_ascii_sequences(text), [])` instead of the two `assertNotIn`. The neighbouring bytes-equal-canonical test is untouched.
3. **Two new tests** in the same class (the suite count of S moves from 1250 to 1252; no other suite's count moves):
   - `test_a_literal_backslash_u_in_recorded_text_is_not_an_escaped_sequence`: a state whose notes hold `A\u0000B`, `\u00e9 \u2192` (literal backslash-u text, code points of 0x80 or more), a real NUL (`A\x00B`) and a real `é`; it is serialized with `ws._serialize_state`; it asserts the text contains the substring `\u00` (the reproduction: the old guard rejects this canonical state), that the helper returns `[]`, and that the text parses back to the state. Its docstring says why it holds a real NUL: the canonical serializer writes a real control character as a backslash-u-0000 escape, so the real NUL is the case that tells a literal backslash-u text apart from a canonical control-character escape (it is what makes m3 fail).
   - `test_ensure_ascii_true_output_of_non_ascii_content_is_still_caught`: for `é→—😀` serialized with `ensure_ascii=True` the helper returns exactly `\u00e9`, `\u2192`, `\u2014`, `\ud83d`, `\ude00`, and for the canonical serialization of the same content it returns `[]`; for `{"literal": "\\u00e9", "real": "é"}` in Python source terms (a literal backslash-u text and a real non-ASCII character) written with `ensure_ascii=True` it returns exactly one sequence (the real one), so the guard is precise both ways; and it applies the same mutation to the live state (the parsed `WORKFLOW_STATE.json` plus one note `→`, written with `ensure_ascii=True`): the helper returns a non-empty list while the live file's own text returns `[]`.

**Failure-only mutations**, each one edit of the staged fixture's copy of S in a scratch directory, never in the repository; each result is the set of failing tests over the whole S suite (1252 tests, all passing on the fixed tree before the edit): (m1) the helper searches the raw substring `\u00` or `\u20` instead (the old rule): both new tests fail (the literal-backslash test at its first helper assertion, the `ensure_ascii=True` test because the raw-substring helper cannot return the exact five-sequence list and finds two matches in the literal/real pair); (m2) the helper returns `[]` always: the `ensure_ascii=True` test alone fails; (m3) the helper flags every code point (no 0x80 floor): the literal-backslash test alone fails, at its real NUL; (m4) the expression has no escape-pair alternative (`\\u([0-9a-fA-F]{4})` anywhere): both new tests fail (the literal-backslash test at `\u00e9`, the `ensure_ascii=True` test because the literal in the pair is flagged too, so it returns two sequences, not one); (m5) the live guard reverted to the old two `assertNotIn` lines: no test fails (the new tests still pass and the live test passes on the live file, which is why the reproduction is the substring assertion inside the first new test, not the live test). The expected failing sets (m1 and m4: both new tests; m2: the `ensure_ascii=True` test only; m3: the literal-backslash test only; m5: none) are measured and recorded in the implementation record.

### D-Stop

If a new assertion fails on the fixed tree, if a mutation does not fail exactly what is stated above, or if any existing test changes its result, **stop**: a point that cannot be done without a behaviour change beyond a test is recorded as a finding (a separate item), excluded, and no further code is changed for it.

### D-Release

S is a manifest artifact (`distribution`, a conformance suite the installed repositories run). `docs/RELEASING.md` refuses a release-source change without a version change, and the required `Conventional Commit title` check requires the title's impact to equal the version change (`fix:` prints `impact=patch`). So the change is **a release, Workflow 2.29.17, a `fix:` patch**, the precedent of 2.29.7 to 2.29.16 (the previous release, 2.29.16, is the model: `git show` of its version-bump commit shows every file it moved).
`manifest.json` `workflow_version` 2.29.17; the four changed records (S, `workflow_protocol.py`, its test and `ORCHESTRATION_PROTOCOL.md`) take their sentence ("guard-and-nits-wf (workflow-2.29.17)", added to the rationale, which accumulates), `sha256` and `size`; counts of files and `distribution` (83 artifacts, 6 templates, 57 distribution) do not move; `manager.conformance.suites`: only `workflow_state_test.py` moves, 1250 to 1252; `workflow_gate_policy_test.py` stays 429, `workflow_integration_test.py` 385, `workflow_state_completion_obligations_test.py` 322 and `workflow_protocol_test.py` 344 (its pinned assertions change for `WORKFLOW_RELEASE`, its count does not) (`release.py manager-block --write` measures them and the release class pins them). `WORKFLOW_RELEASE` becomes 2.29.17 with its pinned assertions (`workflow_protocol_test.py`) and the protocol document's matching lines (protocol 1.5, no operation or flag changes: the list of releases that keep 1.5 and the constraint sentence gain 2.29.17 as 2.29.16's commit did for 2.29.16). The posture says the way back to 2.29.16 needs nothing undone (a test and the release constant only). `tools/release/release_test.py` gets a 2.29.17 class (`GuardAndNitsReleaseTest`: version, constant, counts, digests and sentences, posture, suite counts, the history page's `Last checked with` line, protocol lines, the history row, the roadmap row `assert_item_done(self, "guard-and-nits-wf", "2.29.17")`), and the 2.29.16 class gives up only the pins a newer release owns, the shape of the 2.29.15 and 2.29.16 classes: the version, the constant, the counts, the digest loop, the posture with the suite counts, the history page's `Last checked with` line and the protocol list line. It keeps its sentence test (`CHANGED`, `SENTENCE` and the `others == CHANGED` set check), the protocol document's constraint line, its roadmap row pin and the history row. `docs/release-history.md`: the 2.29.17 row and its stamp; it names the issues by number and not by an internal id (`check_docs`), and says it closes nothing by keyword. A pending version is frozen until published: no further release-source change may be added to this branch after its version bump. The release workflow publishes it; the Manager lock and install pull requests follow (orchestrator). The title in the header is checked with `python3 tools/release/release.py check-title "<that title>" --agree --head <the version-bump commit>`.

### D-Staging

CP1 changes a shipped file whose record moves only at CP2, so stock `stage-conformance` cannot stage it. It verifies in a disposable clone under `$TMPDIR` (a new empty directory outside the repository; procedure of `docs/milestones/completed/RETENTION_ARCHIVE_PLAN.md`, D-Staging): a scratch script, in the clone only, (a) recomputes `sha256` and `size` of every record whose file differs, (b) measures `manager.conformance.suites` with `release.py manager-block --release-dir <scratch> --write` (S must come out 1252, the others unchanged), (c) rewrites the pins in `tools/release/release_test.py` that read a changed digest or the S count (those pins are CP2's change in the real tree). Then the "Verification commands" of `docs/RELEASING.md` run from the clone: the nine suites from `stage-conformance`'s fixture, run from inside it, `tools/release` with the zlib-ng interpreter `/home/rodrigo/.claude/projects/-home-rodrigo-Workspace-workflow-manager/orchestrator-files/runs-workflow/w0-ext-impl-r1/venv/bin/python`, `tools/docs` and `check_docs.py`, `check-manager-block` with `--manager-releases`; the two new tests also run under the Manager's reaper (the orphan rule: `reaper.py --report R.json --chunk-id guard -- python3 -B workflow_state_test.py TestCanonicalStateSerialization`; `reaper.py` is the Manager repository's `tests/parallel/reaper.py`). Mutations m1 to m5 run in further copies of that fixture. Nothing runs an archive, remove or prune command against a real repository.

## 3. Checkpoints

| id | name | depends_on | complexity | session_target |
| --- | --- | --- | --- | --- |
| CP1 | The live-state guard reads escape sequences, with its tests and mutations | - | 1 | 1 |
| CP2 | Release 2.29.17 | CP1 | 2 | 1 |

<!-- CP1 -->
### CP1 — The live-state guard reads escape sequences, with its tests and mutations

**Files:** `payload/scripts/workflow_state_test.py`.

- D-Guard 1 to 3 as an edit of one existing test plus two new ones and a helper (`git diff c0a2326 -- payload` shows only S); m1 to m5 run in scratch copies and each result is recorded. The backlog row (`in-progress`) and the regenerated roadmap page were added with this plan.

**Verification:** D-Staging (nine suites from the staged fixture with S at 1252, `tools/docs`, `check_docs.py`, `check-manager-block`, `tools/release` in the zlib-ng interpreter); the two new tests under the reaper; m1 to m5 fail exactly what D-Guard says.
<!-- /CP1 -->

<!-- CP2 -->
### CP2 — Release 2.29.17

**Files:** `manifest.json`, `payload/scripts/workflow_protocol.py`, `payload/scripts/workflow_protocol_test.py`, `payload/docs/ai-workflow/ORCHESTRATION_PROTOCOL.md`, `docs/release-history.md`, `tools/release/release_test.py`, `docs/backlog.yaml`, `docs/ROADMAP.md`.

- `WORKFLOW_RELEASE` 2.29.17 with its pinned assertions and the document's matching lines (protocol 1.5); `manifest.json` per D-Release; the history row and stamp; the 2.29.17 class and the given-up pins of the 2.29.16 class (exactly: version, constant, counts, digest loop, posture and suite counts, the history page's `Last checked with` line, the protocol list line; kept: the sentence test, the protocol constraint line, the roadmap row, the history row); `docs/backlog.yaml` sets `guard-and-nits-wf` to `done` with `release: "2.29.17"` and `generate` rewrites `docs/ROADMAP.md` (the last checkpoint), with the release following the merge.
- The title is checked as D-Release says.

**Verification:** the nine suites pass in a stock `release.py stage-conformance --commit HEAD` fixture; `release.py build --commit HEAD --out "$(mktemp -d)"` succeeds; `check-manager-block` (with `--manager-releases`) and `tools/docs` are clean; the tools tests pass in the zlib-ng environment; `python3 scripts/workflow_backlog.py check` is fresh; `check-title` agrees; `workflow-manager verify .` is clean.
<!-- /CP2 -->

## 4. Functional review (for the later checklist)

Commands from `docs/RELEASING.md`, "Verification commands". Nothing runs against the real repository, the forge or the network. `$S` is a scratch directory under `$TMPDIR`.

| Flow | Do | Expect |
| --- | --- | --- |
| 1 | `git diff --stat c0a2326 -- payload` | S at CP1; CP2 adds the protocol script, its test and the protocol document |
| 2 | in a staged fixture, `python3 -B workflow_state_test.py TestCanonicalStateSerialization` | OK; the S count is 1252 |
| 3 | m1 to m5, each on its own scratch copy of the fixture, the whole S suite | exactly the stated tests fail; the originals pass |
| 4 | `reaper.py --report R.json --chunk-id guard -- python3 -B workflow_state_test.py TestCanonicalStateSerialization` | status 0; orphans: only `[git]`, all `exited` |
| 5 | (full environment) the nine payload suites from a staged fixture; the `tools/release` tests with the zlib-ng interpreter; `tools/docs` tests and checker; `check-manager-block` with `--manager-releases` | all pass; the manifest says 2.29.17; `check-title` agrees |
| 6 | a state whose finding quotes a literal backslash-u, as the Settle repository's | the guard passes (reproduction in the first new test) |
| 7 | `git diff --name-only c0a2326 -- .claude scripts .workflow-manager .github CLAUDE.md` | nothing |

## 5. Disposition of every item

| Item | What | Checkpoint | Note |
| --- | --- | --- | --- |
| #230 | D-Guard, m1 to m5 | CP1 | the guard reads escape sequences; the bytes-equal test is untouched |
| #229 1 | ALREADY-FIXED | - | `_roadmap_row_cells`, pinned by the escaped-pipe test |
| #229 2 | ALREADY-FIXED | - | `docs/backlog.yaml` line 21 |
| #229 3 | ALREADY-FIXED | - | `BacklogPageTest.scratch` has `stdin` and `timeout` |
| Release | 2.29.17, a `fix:` patch | CP2 | D-Release |

The artifact declaration `docs/ai-workflow/registry/guard-and-nits-wf-artifacts.json` is generated by `workflow_state.generate_artifacts_declarations` and extended by hand for `payload/`, `tools/`, `fixtures/`, `templates/`, `manifest.json` and `docs/release-history.md` (excluded at the plan stage, protected at the implementation stage); every path a checkpoint's **Files** paragraph names is classified at both stages. `docs/backlog.yaml` and `docs/ROADMAP.md` are excluded at both stages by the template (a repository that declares a backlog), so the backlog edit and the regenerated page are classified, unprotected changes.
