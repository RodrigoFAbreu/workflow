# Active Milestone

## Milestone

**Complete** (accepted by policy; the release follows the merge). W65: `payload-polish-5` (`process`, governing version `2.2`), branch `milestone/payload-polish-5`, base
`4de6d4e8e3d324b1734ec66d68e105d34010433b`. Release Workflow 2.29.16, a `fix:` patch. Row 58 of `docs/ROADMAP.md`. Issues
RodrigoFAbreu/workflow#190 (points 1, 2 and 4; point 3 dropped by the owner) and #221. The plan is
`docs/ai-workflow/PAYLOAD_POLISH_5_PLAN.md` (revision 2); an archive copy is in `docs/milestones/completed/`.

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

## Outcome

- CP1 and CP2 are complete; the technical approval was recorded by policy. Functional flows 1 to 8 are recorded passed.
  The recorded Optional findings are dispositioned; see `docs/milestones/completed/payload-polish-5-findings.md`.

## Next action

No roadmap item is ready for `/milestone-plan`: the open rows are waiting on the Controller or are unscheduled. Release 2.29.16
follows the merge of the pull request (#223).
