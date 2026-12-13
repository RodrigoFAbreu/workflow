#!/usr/bin/env python3
"""Write the `protocol-p4-*` function cases of slice P4 (`case.json` and, where a case reads a tree,
its `input/`) into OUTDIR, the full set before the trim; `parity.py record OUTDIR` writes `expected/`.
Deterministic. WT is the checkout whose frozen `scripts/` the cases are built against.

Usage: gen_cases.py WT OUTDIR
"""
import base64
import json
import os
import pathlib
import sys

WT = pathlib.Path(sys.argv[1]).resolve()
sys.path.append(str(WT / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
OUT = pathlib.Path(sys.argv[2])
sys.path[:0] = [str(frozen_scripts()), str(WT / "rust/parity")]
sys.dont_write_bytecode = True
import workflow_state as ws  # noqa: E402
import workflow_test_harness as h  # noqa: E402

W = "parity_wrappers."
FUNCS = {
    "feedback-file": (W + "protocol_feedback_file", "protocol._feedback_file"),
    "review-bundle": (W + "protocol_review_bundle", "protocol._review_bundle"),
    "plan-review-inputs": (W + "protocol_plan_review_inputs", "protocol._plan_review_inputs"),
    "plan-document": (W + "protocol_plan_document", "protocol._plan_document"),
    "functional-checklist": (W + "protocol_functional_checklist", "protocol._functional_checklist"),
    "artifact-kinds": (W + "protocol_artifact_kinds", "protocol.ARTIFACT_KINDS"),
    "op-resolve-artifact": (W + "protocol_op_resolve_artifact", "protocol.op_resolve_artifact"),
}
cases = []
seen = set()


def add(fn, name, args, kwargs=None, **extra):
    cid = "protocol-p4-%s-%s" % (fn, name)
    assert cid not in seen, cid
    seen.add(cid)
    cases.append((cid, fn, args, kwargs or {}, name, extra))


STATE = ws.DEFAULT_STATE_PATH.as_posix()
BIG = 10 ** 30
J = json.dumps


def dumps(v):
    return json.dumps(v, indent=2) + "\n"


def item(**kw):
    return h.base_work_item(state_revision=1, **kw)


def state(**items):
    return h.base_state(**items)


def b64(raw):
    return {"base64": base64.b64encode(raw).decode()}


GOOD = state(wi=item())
KEEP = {"keep": ""}
PLAN_PHASES = ["AMENDING_PLAN", "AWAITING_EXTERNAL_PLAN_REVIEW", "AWAITING_LOCAL_PLAN_REVIEW",
               "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW", "AWAITING_PLAN_APPROVAL", "PLANNING",
               "REVISING_PLAN", "SELF_REVIEWING_PLAN"]
OTHER_PHASES = ["IMPLEMENTING", "MILESTONE_COMPLETE", "AWAITING_USER_ACCEPTANCE", "AWAITING_FUNCTIONAL_REVIEW",
                "APPLYING_REVIEW_FEEDBACK", "SELF_REVIEWING_IMPLEMENTATION", "AWAITING_LOCAL_IMPLEMENTATION_REVIEW",
                "AWAITING_TECHNICAL_APPROVAL", "LEGACY_READY", "FIXING_FUNCTIONAL_FINDINGS",
                "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW", "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW"]

# ------------------------------------------------------------------ _feedback_file
F = "feedback-file"
RV, FR = "REVIEW_FEEDBACK.md", "FUNCTIONAL_REVIEW.md"
WI = {"phase": "IMPLEMENTING"}


def fb(name, args_tail, **extra):
    add(F, name, args_tail, **extra)


def scoped(**kw):
    return {STATE: dumps(state(wi=item(feedback_layout="scoped", **kw)))}


add(F, "no-state-review", [RV, ".", "wi", WI], input=KEEP)
add(F, "no-state-functional", [FR, ".", "wi", WI], input=KEEP)
add(F, "state-no-item-review", [RV, ".", "wi", WI], input={STATE: dumps(state())})
add(F, "state-item-no-layout-review", [RV, ".", "wi", WI], input={STATE: dumps(GOOD)})
add(F, "scoped-review", [RV, ".", "wi", WI], input=scoped())
add(F, "scoped-functional", [FR, ".", "wi", WI], input=scoped())
add(F, "scoped-other-id", [RV, ".", "other", WI], input=scoped())
add(F, "legacy-scoped-dir-review", [RV, ".", "wi", WI], input={".ai-review/wi/feedback/keep": ""})
add(F, "legacy-scoped-dir-functional", [FR, ".", "wi", WI], input={".ai-review/wi/feedback/keep": ""})
add(F, "legacy-scoped-dir-with-state", [RV, ".", "wi", WI], input={STATE: dumps(GOOD), ".ai-review/wi/feedback/keep": ""})
add(F, "feedback-is-file-flat", [RV, ".", "wi", WI], input={".ai-review/wi/feedback": ""})
add(F, "feedback-dir-symlink-scoped", [RV, ".", "wi", WI],
    input={".ai-review/wi/real/keep": "", ".ai-review/wi/feedback": ("symlink", "real")})
add(F, "feedback-dangling-symlink-flat", [RV, ".", "wi", WI], input={".ai-review/wi/feedback": ("symlink", "nowhere")})
add(F, "item-dir-only-flat", [RV, ".", "wi", WI], input={".ai-review/wi/keep": ""})
add(F, "flat-dir-exists", [RV, ".", "wi", WI], input={".ai-review/feedback/keep": ""})
# layout values
for tag, val in (("legacy-flat", "legacy-flat"), ("empty", ""), ("null", None), ("capital", "Scoped"),
                 ("trailing-space", "scoped "), ("int", 1), ("true", True), ("false", False), ("list", ["scoped"]),
                 ("dict", {}), ("multibyte", "scopéd"), ("zero", 0), ("big", BIG)):
    add(F, "layout-" + tag, [RV, ".", "wi", WI], input={STATE: dumps(state(wi=item(feedback_layout=val)))})
# state damage seen by the layout loader
add(F, "state-corrupt", [RV, ".", "wi", WI], input={STATE: "{bad"})
add(F, "state-empty", [RV, ".", "wi", WI], input={STATE: ""})
add(F, "state-list", [RV, ".", "wi", WI], input={STATE: "[]"})
add(F, "state-null", [RV, ".", "wi", WI], input={STATE: "null"})
add(F, "state-not-utf8", [RV, ".", "wi", WI], input={STATE: b64(b"\xff{}")})
add(F, "state-bom", [RV, ".", "wi", WI], input={STATE: "﻿{}"})
add(F, "state-big-digits", [RV, ".", "wi", WI], input={STATE: '{"n": %s}' % ("1" * 4301)})
add(F, "state-symlink", [RV, ".", "wi", WI], input={"real.json": dumps(GOOD), STATE: ("symlink", "../../real.json")})
add(F, "state-dangling-symlink", [RV, ".", "wi", WI], input={STATE: ("symlink", "nowhere")})
add(F, "state-directory", [RV, ".", "wi", WI], input={STATE + "/x": ""})
add(F, "state-unreadable", [RV, ".", "wi", WI], input={STATE: dumps(GOOD)}, chmod={STATE: "0o000"})
add(F, "state-work-items-list", [RV, ".", "wi", WI], input={STATE: '{"work_items": []}'})
add(F, "state-work-items-null", [RV, ".", "wi", WI], input={STATE: '{"work_items": null}'})
add(F, "state-work-items-absent", [RV, ".", "wi", WI], input={STATE: "{}"})
add(F, "state-entry-list", [RV, ".", "wi", WI], input={STATE: '{"work_items": {"wi": []}}'})
add(F, "state-entry-str", [RV, ".", "wi", WI], input={STATE: '{"work_items": {"wi": "x"}}'})
add(F, "state-entry-null", [RV, ".", "wi", WI], input={STATE: '{"work_items": {"wi": null}}'})
add(F, "state-entry-empty", [RV, ".", "wi", WI], input={STATE: '{"work_items": {"wi": {}}}'})
# work item ids
for tag, val in (("none", None), ("int", 7), ("zero", 0), ("true", True), ("list", []), ("dict", {}),
                 ("empty", ""), ("upper", "A"), ("space", "a b"), ("dash-first", "-a"), ("slash", "a/b"),
                 ("dots", ".."), ("multibyte", "é"), ("long-65", "a" * 65), ("newline-end", "wi\n"),
                 ("newline-mid", "w\ni"), ("big", BIG)):
    add(F, "id-" + tag, [RV, ".", val, WI], input=KEEP)
add(F, "id-long-64", [RV, ".", "a" * 64, WI], input=KEEP)
add(F, "id-digit-first", [RV, ".", "9a_-b", WI], input=KEEP)
add(F, "id-newline-end-scoped", [RV, ".", "wi\n", WI], input={".ai-review/wi\n/feedback/keep": ""})
# file names (the only two the table uses are RV and FR; the rest pins py_join)
for tag, name in (("empty", ""), ("nested", "x/y"), ("absolute", "/abs"), ("double-absolute", "//abs"),
                  ("triple-absolute", "///abs"), ("double-slash", "a//b"), ("dot", "./x"), ("dotdot", "../x"),
                  ("dot-only", "."), ("multibyte", "é.md"), ("nul", "a\u0000b"), ("trailing-slash", "x/")):
    add(F, "name-" + tag, [name, ".", "wi", WI], input=scoped())
# the work item is not read
for tag, val in (("list", [1]), ("none", None), ("str", "x"), ("int", 5)):
    add(F, "work-item-ignored-" + tag, [RV, ".", "wi", val], input=KEEP)
add(F, "kwargs", [], {"name": RV, "repo_root": ".", "work_item_id": "wi", "work_item": WI}, input=KEEP)
add(F, "root-subdir", [RV, "sub", "wi", WI], input={"sub/" + STATE: dumps(scoped()[STATE] and state(wi=item(feedback_layout="scoped")))})
add(F, "root-missing", [RV, "missing", "wi", WI], input=KEEP)
add(F, "root-absolute-slash-slash", [RV, "./", "wi", WI], input={".ai-review/wi/feedback/keep": ""})

# ------------------------------------------------------------------ _review_bundle
B = "review-bundle"


def bw(**kw):
    return dict({"phase": "IMPLEMENTING"}, **kw)


for ph in PLAN_PHASES:
    add(B, "plan-phase-" + ph.lower().replace("_", "-"), [".", "wi", {"phase": ph}], input=KEEP)
add(B, "plan-phase-ignores-dir", [".", "wi", {"phase": "PLANNING"}], input={".ai-review/wi/keep": ""})
add(B, "plan-phase-ignores-flat", [".", "wi", {"phase": "PLANNING"}], input={".ai-review/current/keep": ""})
for ph in OTHER_PHASES:
    add(B, "other-phase-" + ph.lower().replace("_", "-"), [".", "wi", {"phase": ph}], input=KEEP)
for tag, val in (("empty", ""), ("null", None), ("lower", "planning"), ("trailing-space", "PLANNING "),
                 ("fullwidth", "ＰLANNING"), ("multibyte", "é"), ("int", 1), ("zero", 0), ("true", True),
                 ("false", False), ("big", BIG), ("negative", -1), ("newline-end", "PLANNING\n")):
    add(B, "phase-" + tag, [".", "wi", {"phase": val}], input=KEEP)
add(B, "phase-leading-space", [".", "wi", {"phase": " PLANNING"}], input=KEEP)
add(B, "phase-prefix-of-member", [".", "wi", {"phase": "PLAN"}], input=KEEP)
add(B, "phase-ends-with-member", [".", "wi", {"phase": "XPLANNING"}], input=KEEP)
add(B, "phase-trailing-nul", [".", "wi", {"phase": "PLANNING\u0000"}], input=KEEP)
add(B, "phase-missing", [".", "wi", {}], input=KEEP)
add(B, "phase-list-raises", [".", "wi", {"phase": []}], input=KEEP)
add(B, "phase-list-nonempty-raises", [".", "wi", {"phase": ["PLANNING"]}], input=KEEP)
add(B, "phase-dict-raises", [".", "wi", {"phase": {}}], input=KEEP)
add(B, "phase-list-bad-id", [".", 7, {"phase": []}], input=KEEP)
add(B, "phase-int-bad-id", [".", 7, {"phase": 1}], input=KEEP)
add(B, "phase-plan-bad-id", [".", "A", {"phase": "PLANNING"}], input=KEEP)
for tag, val in (("list", [1]), ("empty-list", []), ("none", None), ("str", "PLANNING"), ("int", 3), ("true", True),
                 ("empty-str", "")):
    add(B, "work-item-" + tag, [".", "wi", val], input=KEEP)
add(B, "work-item-list-bad-id", [".", None, []], input=KEEP)
# the compatibility rule for a non-plan phase: the item's own directory decides
add(B, "dir-scoped", [".", "wi", bw()], input={".ai-review/wi/keep": ""})
add(B, "dir-scoped-current", [".", "wi", bw()], input={".ai-review/wi/current/keep": ""})
add(B, "dir-flat-only", [".", "wi", bw()], input={".ai-review/current/keep": ""})
add(B, "dir-is-file", [".", "wi", bw()], input={".ai-review/wi": ""})
add(B, "dir-symlink", [".", "wi", bw()], input={".ai-review/real/keep": "", ".ai-review/wi": ("symlink", "real")})
add(B, "dir-dangling-symlink", [".", "wi", bw()], input={".ai-review/wi": ("symlink", "nowhere")})
add(B, "dir-symlink-to-file", [".", "wi", bw()], input={".ai-review/f": "", ".ai-review/wi": ("symlink", "f")})
add(B, "dir-other-item", [".", "wi", bw()], input={".ai-review/other/keep": ""})
add(B, "dir-unsearchable", [".", "wi", bw()], input={".ai-review/wi/keep": ""}, chmod={".ai-review": "0o000"})
add(B, "dir-multibyte-id-invalid", [".", "é", bw()], input={".ai-review/é/keep": ""})
add(B, "dir-newline-id", [".", "wi\n", bw()], input={".ai-review/wi\n/keep": ""})
add(B, "dir-newline-id-flat", [".", "wi\n", bw()], input=KEEP)
for tag, val in (("none", None), ("int", 7), ("true", True), ("list", []), ("dict", {}), ("empty", ""), ("upper", "A"),
                 ("space", "a b"), ("long-65", "a" * 65)):
    add(B, "id-" + tag, [".", val, bw()], input=KEEP)
add(B, "id-long-64", [".", "a" * 64, bw()], input={".ai-review/" + "a" * 64 + "/keep": ""})
add(B, "root-subdir", ["sub", "wi", bw()], input={"sub/.ai-review/wi/keep": ""})
add(B, "root-missing", ["missing", "wi", bw()], input=KEEP)
add(B, "kwargs", [], {"repo_root": ".", "work_item_id": "wi", "work_item": bw()}, input=KEEP)

# ------------------------------------------------------------------ _plan_review_inputs
P = "plan-review-inputs"
add(P, "ok", [".", "wi", {}], input=KEEP)
add(P, "ok-with-dir", [".", "wi", {}], input={".ai-review/wi/plan-inputs/keep": ""})
add(P, "ok-digit", [".", "9a_-b", {}], input=KEEP)
add(P, "ok-long-64", [".", "a" * 64, {}], input=KEEP)
add(P, "ok-newline-end", [".", "wi\n", {}], input=KEEP)
add(P, "ok-any-work-item", [".", "wi", [1, 2]], input=KEEP)
add(P, "ok-root-missing", ["missing", "wi", None], input=KEEP)
add(P, "ok-root-subdir", ["a/b", "wi", {}], input=KEEP)
for tag, val in (("none", None), ("int", 7), ("zero", 0), ("true", True), ("false", False), ("list", []), ("dict", {}),
                 ("empty", ""), ("upper", "A"), ("space", "a b"), ("slash", "a/b"), ("dots", ".."),
                 ("multibyte", "é"), ("long-65", "a" * 65), ("newline-mid", "w\ni"), ("big", BIG), ("dash-first", "-a")):
    add(P, "id-" + tag, [".", val, {}], input=KEEP)
add(P, "kwargs", [], {"repo_root": ".", "work_item_id": "wi", "work_item": {}}, input=KEEP)

# ------------------------------------------------------------------ _plan_document
D = "plan-document"
for tag, val in (("plain", "docs/plan.md"), ("dir", "docs/"), ("dot", "."), ("dot-slash", "./docs/plan.md"),
                 ("double-slash", "a//b/./c/"), ("trailing-slash", "docs/plan.md/"), ("dotdot", "../plan.md"),
                 ("dotdot-mid", "a/../b"), ("root", "/"), ("double-root", "//"), ("triple-root", "///"),
                 ("absolute", "/etc/plan.md"), ("double-absolute", "//a/b"), ("triple-absolute", "///a"),
                 ("multibyte", "dõcs/plän.md"), ("space", " "), ("padded", " docs/plan.md "), ("newline", "a\nb"),
                 ("nul", "a\u0000b"), ("backslash", "a\\b"), ("long", "x/" * 600), ("tilde", "~/plan.md"),
                 ("url", "http://x/y"), ("emoji", "a/\U0001f600"), ("hidden", ".plan"), ("dot-dot-only", "..")):
    add(D, "path-" + tag, [".", "wi", {"plan_path": val}])
for tag, val in (("empty", ""), ("null", None), ("zero", 0), ("one", 1), ("true", True), ("false", False),
                 ("list", ["a"]), ("empty-list", []), ("dict", {"a": 1}), ("empty-dict", {}), ("big", BIG),
                 ("negative", -1)):
    add(D, "not-a-path-" + tag, [".", "wi", {"plan_path": val}])
add(D, "path-zero-text", [".", "wi", {"plan_path": "0"}])
add(D, "missing-key", [".", "wi", {}])
add(D, "other-keys-only", [".", "wi", {"plan_revision": 1, "phase": "PLANNING"}])
for tag, val in (("list", []), ("list-nonempty", ["plan_path"]), ("none", None), ("str", "plan_path"),
                 ("int", 1), ("true", True), ("empty-str", "")):
    add(D, "work-item-" + tag, [".", "wi", val])
add(D, "id-ignored-int", [".", 7, {"plan_path": "p.md"}])
add(D, "id-ignored-none", [".", None, {"plan_path": "p.md"}])
add(D, "id-ignored-invalid-str", [".", "A b", {"plan_path": "p.md"}])
add(D, "root-ignored", ["missing", "wi", {"plan_path": "p.md"}])
add(D, "kwargs", [], {"repo_root": ".", "work_item_id": "wi", "work_item": {"plan_path": "p.md"}})

# ------------------------------------------------------------------ _functional_checklist
C = "functional-checklist"
add(C, "ok", [".", "wi", {}])
add(C, "everything-ignored", [".", None, None])
add(C, "everything-ignored-lists", ["missing", [], []])
add(C, "kwargs", [], {"repo_root": ".", "work_item_id": "wi", "work_item": {}})

# ------------------------------------------------------------------ ARTIFACT_KINDS
add("artifact-kinds", "keys", [])

# ------------------------------------------------------------------ op_resolve_artifact
O = "op-resolve-artifact"
KINDS = ["review_feedback", "functional_review", "review_bundle", "plan_review_inputs", "plan_document",
         "functional_checklist"]
BASE_REPO = {"commits": [{"id": "base", "message": "commit\n", "files": {"f-base": "base\n"}}]}


def st_file(**items):
    return {STATE: dumps(state(**items))}


def ov(name, work_item="wi", kind="review_feedback", root=".", repo=None, **extra):
    add(O, name, [root, work_item, kind], repo=repo, **extra)


# every kind, default item, nothing on disk
for k in KINDS:
    ov("nothing-on-disk-" + k.replace("_", "-"), kind=k, input=st_file(wi=item(plan_path="docs/plan.md")))
# every kind with its artifact on disk (exists true)
DISK = {".ai-review/wi/feedback/REVIEW_FEEDBACK.md": "x\n", ".ai-review/wi/feedback/FUNCTIONAL_REVIEW.md": "x\n",
        ".ai-review/wi/current/keep": "", ".ai-review/wi/plan-inputs/keep": "", "docs/plan.md": "plan\n",
        "docs/ACTIVE_MILESTONE.md": "checklist\n"}
for k in KINDS:
    ov("on-disk-" + k.replace("_", "-"), kind=k, input=dict(DISK, **st_file(wi=item(plan_path="docs/plan.md", feedback_layout="scoped"))))
# a directory is something that exists
ov("exists-directory-plan", kind="plan_document", input=dict({"docs/plan.md/keep": ""}, **st_file(wi=item(plan_path="docs/plan.md"))))
# layouts of feedback
for k in ("review_feedback", "functional_review"):
    t = k.replace("_", "-")
    ov("legacy-flat-%s" % t, kind=k, input=st_file(wi=item()))
    ov("legacy-flat-existing-%s" % t, kind=k, input=dict({".ai-review/feedback/REVIEW_FEEDBACK.md": "x\n", ".ai-review/feedback/FUNCTIONAL_REVIEW.md": "x\n"}, **st_file(wi=item())))
    ov("legacy-scoped-%s" % t, kind=k, input=dict({".ai-review/wi/feedback/keep": ""}, **st_file(wi=item())))
    ov("scoped-%s" % t, kind=k, input=st_file(wi=item(feedback_layout="scoped")))
# bundle by phase
for ph in PLAN_PHASES:
    ov("bundle-" + ph.lower().replace("_", "-"), kind="review_bundle", input=dict({".ai-review/current/keep": ""}, **st_file(wi=item(phase=ph))))
for ph in ("IMPLEMENTING", "MILESTONE_COMPLETE", "AWAITING_USER_ACCEPTANCE"):
    ov("bundle-flat-" + ph.lower().replace("_", "-"), kind="review_bundle", input=dict({".ai-review/current/keep": ""}, **st_file(wi=item(phase=ph))))
    ov("bundle-scoped-" + ph.lower().replace("_", "-"), kind="review_bundle", input=dict({".ai-review/wi/current/keep": ""}, **st_file(wi=item(phase=ph))))
ov("bundle-flat-no-dir", kind="review_bundle", input=st_file(wi=item()))
ov("bundle-dir-without-current", kind="review_bundle", input=dict({".ai-review/wi/keep": ""}, **st_file(wi=item())))
ov("bundle-dir-without-current-plan", kind="review_bundle", input=dict({".ai-review/wi/keep": ""}, **st_file(wi=item(phase="PLANNING"))))
ov("bundle-symlink-dir", kind="review_bundle", input=dict({".ai-review/real/current/keep": "", ".ai-review/wi": ("symlink", "real")}, **st_file(wi=item())))
ov("bundle-file-not-dir", kind="review_bundle", input=dict({".ai-review/wi": ""}, **st_file(wi=item())))
# plan_path variants
PP = (("plain", "docs/plan.md"), ("empty", ""), ("null", None), ("int", 1), ("list", ["a"]), ("dict", {"a": 1}),
      ("true", True), ("false", False), ("zero", 0), ("dot", "."), ("dot-slash", "./docs/plan.md"),
      ("double-slash", "docs//plan.md"), ("trailing-slash", "docs/plan.md/"), ("dotdot", "../x"),
      ("root", "/"), ("double-root", "//"), ("absolute-missing", "/nonexistent-p4-artifact"),
      ("absolute-dev-null", "/dev/null"), ("triple-absolute", "///dev/null"), ("multibyte", "dõcs/plän.md"),
      ("space", " "), ("padded", " docs/plan.md "), ("newline", "docs/plan.md\n"), ("nul", "docs/p\u0000lan.md"),
      ("long", "x" * 5000), ("long-dirs", "x/" * 3000), ("tilde", "~"))
for tag, val in PP:
    ov("plan-path-" + tag, kind="plan_document", input=dict({"docs/plan.md": "p\n", "dõcs/plän.md": "p\n", " docs/plan.md ": "p\n"}, **st_file(wi=item(plan_path=val))))
ov("plan-path-dotdot-after-missing", kind="plan_document", input=dict({"docs/plan.md": "p\n"}, **st_file(wi=item(plan_path="missing/../docs/plan.md"))))
ov("plan-path-unreadable-file", kind="plan_document", input=dict({"docs/plan.md": "p\n"}, **st_file(wi=item(plan_path="docs/plan.md"))), chmod={"docs/plan.md": "0o000"})
ov("plan-path-symlink-to-outside-root", kind="plan_document", input=dict({"out": ("symlink", "/dev/null")}, **st_file(wi=item(plan_path="out"))))
ov("plan-path-missing-key", kind="plan_document", input=st_file(wi=item()))
ov("plan-path-symlink-file", kind="plan_document", input=dict({"real.md": "x\n", "docs/plan.md": ("symlink", "../real.md")}, **st_file(wi=item(plan_path="docs/plan.md"))))
ov("plan-path-symlink-dangling", kind="plan_document", input=dict({"docs/plan.md": ("symlink", "nowhere.md")}, **st_file(wi=item(plan_path="docs/plan.md"))))
ov("plan-path-symlink-loop", kind="plan_document", input=dict({"docs/plan.md": ("symlink", "plan.md")}, **st_file(wi=item(plan_path="docs/plan.md"))))
ov("plan-path-symlink-dir", kind="plan_document", input=dict({"real/keep": "", "plans": ("symlink", "real")}, **st_file(wi=item(plan_path="plans"))))
ov("plan-path-parent-is-file", kind="plan_document", input=dict({"plans": ""}, **st_file(wi=item(plan_path="plans/plan.md"))))
ov("plan-path-unsearchable-dir", kind="plan_document", input=dict({"plans/plan.md": "x\n"}, **st_file(wi=item(plan_path="plans/plan.md"))), chmod={"plans": "0o000"})
ov("plan-path-in-subdir-root", kind="plan_document", root="sub", input={"sub/" + STATE: dumps(state(wi=item(plan_path="p.md"))), "sub/p.md": "x\n"})
ov("plan-path-outside-root", kind="plan_document", root="sub", input={"sub/" + STATE: dumps(state(wi=item(plan_path="../p.md"))), "p.md": "x\n"})
ov("plan-path-dotdot-kept", kind="plan_document", input=dict({"a/b": ""}, **st_file(wi=item(plan_path="a/../a/b"))))
# checklist file
ov("checklist-exists", kind="functional_checklist", input=dict({"docs/ACTIVE_MILESTONE.md": "x\n"}, **st_file(wi=item())))
ov("checklist-is-symlink-dangling", kind="functional_checklist", input=dict({"docs/ACTIVE_MILESTONE.md": ("symlink", "nowhere")}, **st_file(wi=item())))
ov("checklist-is-directory", kind="functional_checklist", input=dict({"docs/ACTIVE_MILESTONE.md/keep": ""}, **st_file(wi=item())))
# an unknown kind is refused before the state is read
for tag, val in (("str", "bogus"), ("empty", ""), ("capital", "Review_Feedback"), ("trailing-space", "review_feedback "),
                 ("prefix", "review"), ("multibyte", "révue"), ("newline", "review_feedback\n"), ("quote", "it's"),
                 ("none", None), ("int", 1), ("zero", 0), ("true", True), ("false", False), ("big", BIG), ("negative", -1),
                 ("list", []), ("list-str", ["review_feedback"]), ("dict", {}), ("dict-str", {"review_feedback": 1}),
                 ("nul", "a\u0000b"), ("long", "k" * 300)):
    ov("kind-" + tag, kind=val, input=KEEP)
ov("kind-leading-space", kind=" plan_document", input=KEEP)
ov("kind-trailing-nul", kind="plan_document\u0000", input=KEEP)
ov("kind-unknown-with-valid-state", kind="bogus", input=st_file(wi=item()))
ov("kind-unknown-with-corrupt-state", kind="bogus", input={STATE: "{bad"})
ov("kind-valid-with-no-state", kind="review_feedback", input=KEEP)
# state read and validation
ov("state-corrupt", input={STATE: "{bad"})
ov("state-empty", input={STATE: ""})
ov("state-list", input={STATE: "[]"})
ov("state-null", input={STATE: "null"})
ov("state-scalar", input={STATE: "7"})
ov("state-not-utf8", input={STATE: b64(b"\xff{}")})
ov("state-directory", input={STATE + "/x": ""})
ov("state-unreadable", input=st_file(wi=item()), chmod={STATE: "0o000"})
ov("state-schema-version", input={STATE: dumps(dict(state(wi=item()), schema_version=99))})
ov("state-schema-missing", input={STATE: dumps({"work_items": {}})})
ov("state-invalid-item-phase", input={STATE: dumps(state(wi=item(phase="BOGUS")))})
ov("state-invalid-item-type", input={STATE: dumps(state(wi=item(work_item_type="x")))})
ov("state-plan-path-int-gives-null-path", kind="plan_document", input={STATE: dumps(state(wi=item(plan_path=5)))})
ov("state-invalid-layout", kind="review_feedback", input={STATE: dumps(state(wi=item(feedback_layout="bogus")))})
ov("state-invalid-layout-other-kind", kind="plan_document", input={STATE: dumps(state(wi=item(feedback_layout="bogus")))})
ov("state-symlink-review-feedback", kind="review_feedback", input={"real.json": dumps(GOOD), STATE: ("symlink", "../../real.json")})
ov("state-symlink-plan-document", kind="plan_document", input={"real.json": dumps(GOOD), STATE: ("symlink", "../../real.json")})
ov("state-symlink-review-bundle", kind="review_bundle", input={"real.json": dumps(GOOD), STATE: ("symlink", "../../real.json")})
ov("state-symlink-functional-review", kind="functional_review", input={"real.json": dumps(GOOD), STATE: ("symlink", "../../real.json")})
ov("state-symlink-plan-inputs", kind="plan_review_inputs", input={"real.json": dumps(GOOD), STATE: ("symlink", "../../real.json")})
ov("state-symlink-checklist", kind="functional_checklist", input={"real.json": dumps(GOOD), STATE: ("symlink", "../../real.json")})
ov("state-work-items-empty", input={STATE: dumps(state())})
ov("state-work-items-null", input={STATE: dumps(dict(state(), work_items=None))})
ov("state-work-items-absent", input={STATE: dumps({"schema_version": ws.SCHEMA_VERSION, "active_work_item_id": None})})
# the work item id
for tag, val in (("unknown", "nope"), ("empty", ""), ("none", None), ("int", 1), ("zero", 0), ("true", True),
                 ("false", False), ("big", BIG), ("capital", "WI"), ("multibyte", "wï"), ("quote", "w'i"),
                 ("newline", "wi\n"), ("list", []), ("dict", {}), ("list-id", ["wi"]), ("long", "w" * 300),
                 ("backslash", "w\\i")):
    ov("work-item-" + tag, work_item=val, input=st_file(wi=item()))
ov("work-item-unknown-empty-state", work_item="wi", input={STATE: dumps(state())})
ov("work-item-unknown-null-items", work_item="wi", input={STATE: dumps(dict(state(), work_items=None))})
# other items in the state
ov("two-items-first", work_item="a", kind="plan_document", input=st_file(a=item(work_item_id="a", plan_path="a.md"), b=item(work_item_id="b", plan_path="b.md")))
ov("two-items-second", work_item="b", kind="plan_document", input=dict({"b.md": "x\n"}, **st_file(a=item(work_item_id="a", plan_path="a.md"), b=item(work_item_id="b", plan_path="b.md"))))
ov("item-multibyte-id-invalid-layout", work_item="é", kind="review_feedback", input=st_file(**{"é": item(work_item_id="é")}))
ov("item-id-newline", work_item="wi\n", kind="review_feedback", input=st_file(**{"wi\n": item(work_item_id="wi\n")}))
ov("item-id-newline-bundle", work_item="wi\n", kind="review_bundle", input=st_file(**{"wi\n": item(work_item_id="wi\n")}))
ov("item-id-newline-inputs", work_item="wi\n", kind="plan_review_inputs", input=st_file(**{"wi\n": item(work_item_id="wi\n")}))
ov("item-id-newline-plan-document", work_item="wi\n", kind="plan_document", input=st_file(**{"wi\n": item(work_item_id="wi\n", plan_path="p.md")}))
ov("item-id-long-64", work_item="a" * 64, kind="plan_review_inputs", input=st_file(**{"a" * 64: item(work_item_id="a" * 64)}))
ov("item-id-long-65-state-invalid", work_item="a" * 65, kind="plan_review_inputs", input=st_file(**{"a" * 65: item(work_item_id="a" * 65)}))
ov("item-id-slash-state-invalid", work_item="a/b", kind="plan_review_inputs", input=st_file(**{"a/b": item(work_item_id="a/b")}))
# the basis carries the item's identity, revision, phase and checkpoints
ov("basis-checkpoints", kind="plan_document", input=st_file(wi=item(plan_path="p.md", checkpoints={"CP2": {"status": "COMPLETE"}, "CP1": {"status": "IN_PROGRESS"}})))
ov("basis-phase-multibyte-invalid", kind="plan_document", input=st_file(wi=item(phase="ÉX")))
# git head
ov("head-repo-plan-document", kind="plan_document", repo=BASE_REPO, input=st_file(wi=item(plan_path="f-base")))
ov("head-repo-review-feedback", kind="review_feedback", repo=BASE_REPO, input=st_file(wi=item()))
ov("head-repo-checklist", kind="functional_checklist", repo=BASE_REPO, input=st_file(wi=item()))
ov("head-empty-repo", kind="functional_checklist", repo={"commits": []}, input=st_file(wi=item()))
ov("head-repo-bundle-scoped", kind="review_bundle", repo=BASE_REPO, input=dict({".ai-review/wi/keep": ""}, **st_file(wi=item())))
# roots
ov("root-subdir", root="sub", input={"sub/" + STATE: dumps(GOOD)})
ov("root-subdir-slash", root="sub/", input={"sub/" + STATE: dumps(GOOD)})
ov("root-dot-slash", root="./", input=st_file(wi=item()))
ov("root-missing", root="missing", input=KEEP)
ov("root-file", root="f", input={"f": "x\n"})
ov("root-file-slash", root="f/", input={"f": "x\n"})
ov("root-file-double-slash", root="f//", input={"f": "x\n"})
ov("root-missing-dotdot", root="a/../missing/", input=KEEP)
ov("root-subdir-double-slash", root="sub//", input={"sub/" + STATE: dumps(GOOD)})
ov("state-float-divergence", kind="plan_document", input={STATE: dumps(state(wi=item(plan_path="p.md"))).replace('"schema_version": 1,', '"schema_version": 1.0,')}, defect="DIV-FLOAT")
add(F, "state-float-divergence", [RV, ".", "wi", WI], input={STATE: '{"work_items": {}, "x": 1.5}\n'}, defect="DIV-FLOAT")
add(O, "kwargs", [], {"repo_root": ".", "work_item": "wi", "kind": "plan_document"}, input=st_file(wi=item(plan_path="p.md")))
add(O, "kwargs-kind-first", [], {"kind": "bogus", "work_item": "wi", "repo_root": "."}, input=KEEP)


def _stored(rel):
    """`rel` with each component in its portable stored form (README.md, "Portable case paths")."""
    import os as _os
    import sys as _sys
    _sys.path.insert(0, _os.path.dirname(_os.path.dirname(_os.path.dirname(_os.path.abspath(__file__)))))
    import parity as _parity
    return "/".join(_os.fsdecode(_parity.encode_component(_os.fsencode(c))) for c in str(rel).split("/"))


def put(base, rel, content):
    p = base / _stored(rel)
    p.parent.mkdir(parents=True, exist_ok=True)
    if isinstance(content, tuple) and content[0] == "symlink":
        os.symlink(content[1], p)
    elif isinstance(content, dict):
        p.write_bytes(base64.b64decode(content["base64"]))
    elif isinstance(content, bytes):
        p.write_bytes(content)
    else:
        p.write_text(content, encoding="utf-8")


def write(out):
    for cid, fn, args, kwargs, desc, extra in cases:
        d = out / cid
        d.mkdir(parents=True, exist_ok=False)
        py, rs = FUNCS[fn]
        inp = extra.get("input")
        case = {
            "id": cid, "kind": "function", "description": desc,
            "function": {"python": py, "rust_op": rs, "rust_shim": ["{RUST_TARGET}/workflow-core-parity-shim"]},
            "args": args, "kwargs": kwargs, "env": {}, "normalize": [], "cwd_tree": bool(inp),
        }
        if extra.get("repo"):
            case["repo"] = extra["repo"]
            if inp:
                # a repository fixture and an input tree: the input is untracked live content
                case["repo"] = dict(extra["repo"])
        if extra.get("chmod"):
            case["chmod"] = extra["chmod"]
        if extra.get("defect"):
            case["defect"] = extra["defect"]
        for rel, content in (inp or {}).items():
            put(d / "input", rel, content)
        (d / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


if __name__ == "__main__":
    write(OUT)
    by = {}
    for c in cases:
        by[c[1]] = by.get(c[1], 0) + 1
    print(len(cases), by)
