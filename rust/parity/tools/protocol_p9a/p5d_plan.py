"""The `"1"` plan-review tree of slice P5d (`external_review_p5d/gen_cases.py`'s `plan_s`), as a
`repo` spec: one commit, then the state, a scoped plan bundle and the feedback in the working tree.

`PLAN_BUNDLE` is P5d's bundle; `PLAN_BUNDLE_2` the same bundle regenerated after an applied
finding (another request text, so another `bundle_id`)."""
import json
import pathlib
import shutil
import tempfile

import workflow_fingerprint as fp
import workflow_test_harness as h

WID = "wi"
STATE = "docs/ai-workflow/WORKFLOW_STATE.json"
PHASE = "AWAITING_EXTERNAL_PLAN_REVIEW"
LIGHT_REPO = {"commits": [{"id": "base", "message": "commit\n", "files": {"f-base": "base\n"}}]}
SCOPED_FB = ".ai-review/%s/feedback/REVIEW_FEEDBACK.md" % WID
SCOPED_BUNDLE = ".ai-review/%s/current" % WID
PLACEHOLDER = "0" * 64
C64 = "c" * 64


def _base():
    import os
    import types
    import parity
    tmp = pathlib.Path(tempfile.mkdtemp(prefix="p9a-base-"))
    try:
        home, cwd = tmp / "home", tmp / "cwd"
        home.mkdir()
        cwd.mkdir()
        (home / "empty-gitconfig").write_bytes(b"")
        env = parity.hermetic_env(types.SimpleNamespace(env={}), home, {"GIT_CEILING_DIRECTORIES": str(tmp)})
        return parity.build_repo("gen", parity.parse_repo("gen", LIGHT_REPO), cwd, env)["head"]
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


BASE = _base()


def verdict(status, rbid=None, rbase=None, wi=WID):
    lines = ["# Review Decision", "", "Status: " + status, ""]
    if rbid is not None:
        lines.append("Reviewed bundle ID: " + rbid)
    if rbase is not None:
        lines.append("Reviewed base commit: " + rbase)
    if wi is not None:
        lines.append("Work item: " + wi)
    lines += ["", "## Blocking findings", "", "- a finding", ""]
    return "\n".join(lines)


def _bundle(request):
    inner = {"REVIEW_REQUEST.md": request,
             "MANIFEST.md": "# Review bundle manifest\n\nstage: plan\nwork_item_id: %s\nbase_commit: %s\n"
                            "bundle_id: %s\nreview_content_id: %s\n" % (WID, BASE, PLACEHOLDER, C64)}
    tmp = pathlib.Path(tempfile.mkdtemp(prefix="p9a-bid-"))
    try:
        for rel, text in inner.items():
            (tmp / rel).write_text(text)
        bid = fp.compute_bundle_id(tmp)[0]
    finally:
        shutil.rmtree(tmp, ignore_errors=True)
    inner["MANIFEST.md"] = inner["MANIFEST.md"].replace(PLACEHOLDER, bid)
    return {SCOPED_BUNDLE + "/" + rel: text for rel, text in inner.items()}, bid


PLAN_BUNDLE, PB = _bundle("# Review request\n")
PLAN_BUNDLE_2, PB2 = _bundle("# Review request\n\nthe applied finding\n")
assert PB != PB2


def tree(*, plan_revision, bundle, fb):
    it = h.base_work_item(phase=PHASE, governing_workflow_version="1", state_revision=1, base_commit=BASE,
                          work_item_id=WID)
    it["feedback_layout"] = "scoped"
    it["plan_revision"] = plan_revision
    st = {"schema_version": h.SCHEMA_VERSION, "active_work_item_id": WID, "work_items": {WID: it}}
    files = dict(bundle, **{SCOPED_FB: fb, STATE: json.dumps(st, indent=2) + "\n"})
    return dict(json.loads(json.dumps(LIGHT_REPO)), untracked=files)
