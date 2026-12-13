#!/usr/bin/env python3
"""Targeted attempts at a `None` fresh plan-stage id (`ctx.P()`) where `content_current` runs:
rows 11, 11a and 13 of slice P5c, at the three ready plan phases and both two-stage versions,
through the library `decide` and `op_next_action`, on slice P5c's fixtures. Each state aims at a
publication status that answers no fresh id, with a `REVIEW_FEEDBACK.md` present that carries
no `Review content ID` (status BLOCK at the review phases, APPROVE at the approval phase, the
manual role). Writes `case.json` files into OUTDIR; `parity.py both` gives each side's answer and
a probe build of the shim (`content_current` panicking on a null id) shows whether any reaches it.

Usage: null_current.py WT OUTDIR"""
import copy
import json
import pathlib
import sys

WT = pathlib.Path(sys.argv[1]).resolve()
sys.path.append(str(WT / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
OUT = pathlib.Path(sys.argv[2])
HERE = pathlib.Path(__file__).resolve().parent
sys.path[:0] = [str(frozen_scripts()), str(WT / "rust/parity"), str(WT / "rust/parity/adapters"),
                str(HERE.parent / "protocol_p5c")]
sys.dont_write_bytecode = True
import fixture as F  # noqa: E402

WI = F.WI
FB = ".ai-review/%s/feedback/REVIEW_FEEDBACK.md" % WI
CUR = ".ai-review/%s/current" % WI
PLAN_DOC = "docs/ai-workflow/WORKFLOW_V2_PLAN.md"
PHASES = {"local": "AWAITING_LOCAL_PLAN_REVIEW", "manual": "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW",
          "approval": "AWAITING_PLAN_APPROVAL"}
FUNCS = {"decide": ("p5a_decide", "protocol.decide"), "op-next-action": ("p5a_op_next_action", "protocol.op_next_action")}


def feedback(phase):
    status, role = ("APPROVE", F.MANUAL) if phase == "approval" else ("BLOCK", F.MANUAL)
    text = F.verdict(status, role=role)

    def m(root, state, ids):
        path = root / FB
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
    return m


def remove(rel):
    def m(root, state, ids):
        target = root / rel
        if target.is_dir():
            import shutil
            shutil.rmtree(target)
        else:
            target.unlink()
    return m


def manifest_line(new):
    """Replace the manifest's `review_content_id:` line (`new` None drops it)."""
    def m(root, state, ids):
        path = root / CUR / "MANIFEST.md"
        lines = [ln if not ln.startswith("review_content_id:") else new for ln in path.read_text().split("\n")]
        path.write_text("\n".join(ln for ln in lines if ln is not None))
    return m


def binding(value):
    def m(root, state, ids):
        state = copy.deepcopy(state)
        item = state["work_items"][WI]
        if value == "ABSENT":
            item.pop("plan_review_binding", None)
        elif value == "BOUND-ID-NULL":
            item["plan_review_binding"]["bound"]["review_content_id"] = None
        else:
            item["plan_review_binding"] = value
        return state
    return m


def chain(*ms):
    def m(root, state, ids):
        current = state
        for one in ms:
            new = one(root, current, ids)
            if new is not None:
                current = new
        return current
    return m


ATTEMPTS = [
    ("manifest-missing", [remove(CUR + "/MANIFEST.md")]),
    ("bundle-missing", [remove(CUR), remove(".ai-review/%s/review-bundle.tar.gz" % WI)]),
    ("manifest-content-id-absent", [manifest_line(None)]),
    ("manifest-content-id-empty", [manifest_line("review_content_id: ")]),
    ("manifest-content-id-none-text", [manifest_line("review_content_id: None")]),
    ("binding-absent", [binding("ABSENT")]),
    ("binding-absent-manifest-content-id-absent", [binding("ABSENT"), manifest_line(None)]),
    ("binding-bound-id-null", [binding("BOUND-ID-NULL")]),
    ("plan-file-missing", [remove(PLAN_DOC)]),
    ("binding-absent-plan-file-missing", [binding("ABSENT"), remove(PLAN_DOC)]),
    ("binding-string", [binding("BOUND")]),
    ("binding-list", [binding([])]),
    ("binding-int", [binding(1)]),
    ("binding-empty-dict", [binding({})]),
    ("binding-no-bound", [binding({"status": "BOUND"})]),
]


def main():
    n = 0
    for version in ("2.1", "2.2"):
        for short, phase in PHASES.items():
            for name, steps in ATTEMPTS:
                spec, state, _ = F.plan_item(phase, version, mutate=chain(feedback(short), *steps))
                if "plan-file-missing" in name:
                    # the fixture's spec lists the working tree's files, not a committed file's removal
                    spec["deleted"] = [PLAN_DOC]
                for family, (py, rs) in FUNCS.items():
                    cid = "b1-null-current-%s-%s-%s-%s" % (family, short, version.replace(".", ""), name)
                    args = [".", state] if family == "decide" else [".", None, None]
                    case = {"id": cid, "kind": "function", "description": name,
                            "function": {"python": "parity_wrappers." + py, "rust_op": rs,
                                         "rust_shim": ["{RUST_TARGET}/workflow-core-parity-shim"]},
                            "args": args, "kwargs": {}, "env": {}, "normalize": [], "cwd_tree": False,
                            "repo": copy.deepcopy(spec)}
                    (OUT / cid).mkdir(parents=True)
                    (OUT / cid / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=False) + "\n")
                    n += 1
    print(n, "cases")


main()
