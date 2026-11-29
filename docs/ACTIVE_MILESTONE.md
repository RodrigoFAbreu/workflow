# Active Milestone

## Milestone

W65: `payload-polish-5` (`process`, governing version `2.2`), branch `milestone/payload-polish-5`, base
`4de6d4e8e3d324b1734ec66d68e105d34010433b`. Release Workflow 2.29.16, a `fix:` patch. Row 58 of `docs/ROADMAP.md`. Issues
RodrigoFAbreu/workflow#190 (points 1, 2 and 4; point 3 dropped by the owner) and #221. The plan is
`docs/ai-workflow/PAYLOAD_POLISH_5_PLAN.md` (revision 2).

## Goal

Three existing tests say exactly what they prove. No refusal order, command, exit code, message, command file or working path
changes; no line of `workflow_retention.py` changes.

## Progress

- CP1 (test hardening): complete (`d6d4b8b`). `no_write_proof` (`test_t12`, `RetentionRemove`) compares every survivor of a
  stopped delete with the entry that was there and compares the observed deleted entries with the entries gone from the disk;
  `observed_run` returns the observed names; the `unlink fails` subtest observes its deletions through `observed_run` and drops
  the `assertRegex` and the two `assertIn` that the exact message and next step imply (the `next_step` equality stays); T6 replaces
  its inferred count line with `set(rest) <= set(everything)`; T4 (`TestBundleRevisionSectionsDocumentedForm`) drops its two
  builder-only assertions and the constants `_SECTION_HEADING_RE` and `_ROUND_HEADING_RE`. Only the two test files change in
  `payload/` before the release checkpoint. Roadmap row 58 added (`Current`).
- CP2 (release 2.29.16): complete (`88d4bc1`). `WORKFLOW_RELEASE` and the protocol document's lines name 2.29.16 (protocol 1.5);
  the manifest carries the version, the posture and the five changed records' sentence, `sha256` and `size`; the history row and
  stamp, the `PayloadPolishFiveReleaseTest` class (the 2.29.15 class gives up the pins a newer release owns) and roadmap row 58
  (`Done`).
- Self-review (measured at `88d4bc1`, each mutation on its own copy of a stock `stage-conformance` fixture, never in the
  repository; "before" is the fixture with the two test files of `4de6d4e`):
  - unmutated: obligations 322 OK and integration 385 OK, before and after;
  - m1 (the `unlink` arm touches the entry it failed on): before, all 322 pass; after, only `test_t12` `the unlink fails`
    fails, at the value comparison of `no_write_proof`. Re-measured on the edited test (which counts only `dir_fd` unlinks):
    the failing third `unlink` is `a.txt`, a regular file;
  - m3 (`_stopped` gives the hint only when `deleted == 0`): `the unlink fails`, `a directory that cannot be removed` and
    `the folder itself cannot be removed` fail, before and after (after, `the unlink fails` fails at the kept `next_step`
    equality);
  - m4 (the `unlink` arm drops its errno text): only `the unlink fails` fails, before and after (after, at the `re.fullmatch`);
  - m2 (a second label line in `_documented_summary`): only T4 fails, at the label count, before and after;
  - F3 (T6's subset assertion): a scratch walk that leaves a new entry in `.removing/w00` when it stops fails only T6 (both
    subtests, at the subset assertion). Without the subset assertion T6 still fails, but at its final rerun, because the rerun's
    archive comparison refuses the new entry. Only when the walk also deletes the planted entry silently and the comparison
    ignores it does the whole suite pass without the assertion. So the assertion is the first and most direct guard, and the
    rerun is a second one;
  - both touched classes under the Manager's reaper: status 0; `RetentionRemove` orphans are 119 `[git]`, all `exited`; the
    revision-sections class has none.

## Functional review checklist

The milestone is at `AWAITING_FUNCTIONAL_REVIEW`. The item changes no behaviour. The review checks three things: that the three test pins say what they prove, that each pin fails under its stated mutation, and that the release-source change is exactly what the plan names. Nothing here needs a forge, the network or a real `claude`, `codex` or `ssh`.

**Reviewed content.** Implementation revision 1, reviewed head `ee8c37b` (`docs/ai-workflow/PAYLOAD_POLISH_5_PLAN.md`, revision 2). The nine suites ran at `88d4bc1`. Since then the tree has changed only in `docs/` and `docs/ai-workflow/WORKFLOW_STATE.json`, so the recorded results still stand. The checklist-evidence commit that pins this exact checklist is reported with the hand-off, not written here.

### Setup

- Check out `milestone/payload-polish-5`. Never run anything inside the clone except the read-only commands below (use `python3 -B`, so no bytecode is written into it).
- Tools: `git` and `python3`, standard library only.
- Scratch: `S=$(mktemp -d)`. Every fixture and every mutation copy goes under `$S`.
- Staged fixture: `python3 tools/release/release.py stage-conformance --commit HEAD --out "$S/fixture"`. Run every suite from inside it, as `( cd "$S/fixture/scripts" && python3 -B "$S/fixture/scripts/<suite>" </dev/null )`.
- Host-only inputs, for an operator on the host (not available in the sandbox): the zlib-ng interpreter `/home/rodrigo/.claude/projects/-home-rodrigo-Workspace-workflow-manager/orchestrator-files/runs-workflow/w0-ext-impl-r1/venv/bin/python` (the `tools/release` tests and `release.py build`), and the Manager's `reaper.py` (`tests/parallel/reaper.py` in the workflow-manager repository).

### Test data

Nothing to seed. The retention tests build their own scratch repositories inside each run, and the fixture comes from `stage-conformance`.

### Flows

| # | Run where | Steps | Expected result |
| --- | --- | --- | --- |
| F1 | sandbox | `git diff --stat 4de6d4e -- payload` | Five files: `payload/docs/ai-workflow/ORCHESTRATION_PROTOCOL.md`, `payload/scripts/workflow_integration_test.py`, `payload/scripts/workflow_protocol.py`, `payload/scripts/workflow_protocol_test.py`, `payload/scripts/workflow_state_completion_obligations_test.py`. `workflow_retention.py` and the command files are absent. |
| F2 | sandbox | `git diff 4de6d4e -- payload/scripts/workflow_retention.py payload/.claude/commands` | No output. |
| F3 | sandbox | In the fixture: `workflow_state_completion_obligations_test.py RetentionRemove`, then `workflow_integration_test.py TestBundleRevisionSectionsDocumentedForm`, each run as in Setup. | Both OK (the class runs; the whole-suite counts are checked in F6). |
| F4 | sandbox | Four mutations, each on its own copy of the fixture under `$S` (edit only that copy's `scripts/`). **m1:** in `workflow_retention.py`, the `unlink` arm also touches the entry it failed on (`os.utime(name, ns=(1, 1), dir_fd=dirfd, follow_symlinks=False)` in its `except`); run the whole obligations suite. **m3:** `_stopped` gives the hint only when `deleted == 0`; whole obligations suite. **m4:** the `unlink` arm drops its errno text; whole obligations suite. **m2:** a second `implementation_revision:` label line in `_documented_summary` of the integration test; whole integration suite. Run each once with the two test files as they are now, and once with them taken from `4de6d4e` (`git show 4de6d4e:<path>`). | m1: before, 322 pass; after, only `RetentionRemove.test_t12 [the unlink fails]` fails, at the value comparison. m3: before and after, `the unlink fails`, `a directory that cannot be removed` and `the folder itself cannot be removed` fail (after the edit, `the unlink fails` fails at the kept `next_step` equality). m4: before and after, only `the unlink fails` fails, at the `re.fullmatch`. m2: before and after, only `TestBundleRevisionSectionsDocumentedForm.test_no_heading_matches_the_label_line_and_the_summary_has_one` fails, at its label count. |
| F5 | host only | `reaper.py --report "$S/R.json" --chunk-id polish5 -- python3 -B workflow_state_completion_obligations_test.py RetentionRemove`, then the same for `workflow_integration_test.py TestBundleRevisionSectionsDocumentedForm`, both in a fixture copy | Status 0 for both. Recorded at implementation: `RetentionRemove` 25 OK with 119 orphans, all `[git]` and `exited`; the revision-sections class 2 OK with no orphans. |
| F6 | sandbox (the nine suites, `tools/docs`, the checker, the manager block, the title); host only (`tools/release`, `build`) | (a) Each of the nine suites, from inside the fixture. (b) `python3 -B -m unittest discover -s tools/docs -p '*_test.py'` and `python3 -B tools/docs/check_docs.py`. (c) `python3 -B tools/release/release.py check-manager-block --commit HEAD --manager-releases tools/release/manager-releases.json`. (d) `python3 -B tools/release/release.py check-title "fix: compare the remove flow's leftover values, observe its deleted entries and drop a vacuous test assertion" --agree --head 88d4bc1`. (e) Host: `<zlib-ng venv>/bin/python -m unittest discover -s tools/release -p '*_test.py'`, and `<zlib-ng venv>/bin/python tools/release/release.py build --commit HEAD --out "$S/build"`. | (a) `workflow_acceptance_matrix_test.py` 453 OK, 20 skipped; `workflow_protocol_test.py` 344 OK, 19 skipped; `workflow_state_test.py` 1250 OK, 1 skipped; `workflow_gate_policy_test.py` 429 OK; `workflow_fingerprint_generalization_test.py` 151 OK; `workflow_state_completion_obligations_test.py` 322 OK; `workflow_integration_test.py` 385 OK; `workflow_fingerprint_test.py` 283 OK; `workflow_test_harness_test.py` 27 OK. (b) 34 OK; checker exit 0. (c) `ok: 2.29.16 carries a valid manager block that matches the measurement`. (d) `impact=patch`, and the version change `2.29.15 -> 2.29.16 (patch)` agrees with the title. (e) 407 OK; the build writes `workflow-2.29.16.tar.gz` with `archive_sha256=d44fc770feb9b27453a675b332e264d81ce2981e9eca6713e44533777ad08f71`. |
| F7 | sandbox | `git diff --name-only 4de6d4e -- .claude scripts .workflow-manager .github CLAUDE.md` | No output. |
| F8 | sandbox (reading) | Read `git diff 4de6d4e -- payload/scripts/workflow_state_completion_obligations_test.py payload/scripts/workflow_integration_test.py` against `PAYLOAD_POLISH_5_PLAN.md` section 2, D-Pins 1 to 6. | Only the named edits: T4 loses its last two assertions and the two constants; `no_write_proof` takes the list of observed deletions and asserts value equality and the observed names; the unlink subtest observes through `observed_run` and drops the three checks the exact ones imply; the other three subtests pass the list; T6 replaces its count line with the subset assertion. Nothing else changes. |

### Known limitations

- No product behaviour changed. No message, exit code, refusal order, command file or working path changed. A clean review shows the pins are right, not that the product is.
- The observed-names comparison (D-Pins 3) and T6's subset assertion have no failure-only mutation of their own. Their pin is the exact assertion itself (plan F3). Only the scratch walk recorded at implementation exercises the subset assertion.
- The unlink subtest counts only `unlink` calls made with a `dir_fd`. The entry it fails on is a regular file under today's walk order. A change to that order can move the failing entry, which is why m1 was re-measured on the edited test.
- Not taken: #190 point 3 (owner decision, 2026-11-28).
- Nothing is published. Release 2.29.16 becomes a published release only after the merge, through the release workflow. The `workflow-manager` pin and the installation follow it. This review does not cover publication.
- F5 needs the Manager's reaper, which lives outside this repository, so it cannot run in the sandbox.

## Next action

The milestone is at `AWAITING_FUNCTIONAL_REVIEW`. The functional-review checklist is in the section above. Findings go to `.ai-review/payload-polish-5/feedback/FUNCTIONAL_REVIEW.md`. Nothing is pushed, merged or published.
