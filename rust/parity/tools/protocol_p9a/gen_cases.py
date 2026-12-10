#!/usr/bin/env python3
"""Generate the full P9a corpus into a fresh output directory: the `reconcile` cases slice P6 left
for after slice P5f.

Each scenario is a pair of repository fixtures, the state before an action and the state after it
(or after its writer sequence). The generator takes the frozen Python's `next-action` decision on
the before state (or a decision built by slice P6's `decision()` where the before state is a thin
state of the Python test), reconciles it on the after state, and holds the answer to the class,
the next row and the invalid reasons the Python test asserts. It writes three cases per scenario:
`op` (`op_reconcile` with the decision file, a function case), `cli` (`reconcile --decision`) and,
once per distinct before state, `next` (`op_next_action` on it, the decision itself).

Fixtures are the repository builders of slices P5c, P5d, P5e and P5f, loaded from their
`fixture.py`; no bundle generator runs. The decision files of `functional.prepare`,
`acceptance.satisfy` and `pr.apply_review` are pinned against the inherited JSON domain by the
`*-divergence` cases.

Usage: gen_cases.py OUTDIR
"""

import argparse
import base64
import copy
import importlib.util
import json
from pathlib import Path
import sys

TOOLS = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(TOOLS / "protocol_p6"))

from common import STATE, decision, dumps, item, protocol, slug, state, ws  # noqa: E402  (slice P6's)

PREFIX = "protocol-p9a-"
SHIM = ["{RUST_TARGET}/workflow-core-parity-shim"]
CLI = ["{RUST_TARGET}/workflow-core-protocol-cli"]
WI = "wi"
# The decision file sits in the ignored `.ai-review/` directory of the fixtures: an untracked file
# elsewhere would be part of the plan-stage content id, and a bound publication would read as
# not bound.
DECISION = ".ai-review/decision.json"
SEEN = set()


def _load(name, folder, path=None):
    """A slice's `fixture.py` under a module name of its own (each is `fixture`)."""
    spec = importlib.util.spec_from_file_location(name, path or TOOLS / folder / "fixture.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


C = _load("p9a_p5c_fixture", "protocol_p5c")
E = _load("p9a_p5e_fixture", "protocol_p5e")
F = _load("p9a_p5f_fixture", "protocol_p5f")
AFR, DONE = F.AFR, F.DONE
VERSIONS = ("1", "2.1", "2.2")


# ------------------------------------------------------------------ trees
def content(value):
    return {"base64": base64.b64encode(value).decode()} if isinstance(value, bytes) else value


def with_files(spec, files):
    """`spec` with `files` in the working tree: an unstaged change of a committed path, else
    untracked."""
    spec = copy.deepcopy(spec)
    committed = {path for commit in spec["commits"] for path in commit.get("files", {})}
    for rel, value in files.items():
        spec.setdefault("unstaged" if rel in committed else "untracked", {})[rel] = content(value)
    return spec


def functional(version, phase=AFR, *, history="current", flow=None, stored=None, reported=None,
               policy=None, changes=None):
    """A slice P5f item (`fixture.state_for`) at `phase` with the evidence named, as a tree: the
    state, and the gate policy file when `policy` is given, in the working tree."""
    spec, st, labels = F.state_for(version, phase, "terminal", history)
    it = st["work_items"][WI]
    if flow is not None:
        F.flow(it, labels, **flow)
    if stored is not None:
        F.fact(it, labels, **stored)
    if reported is not None:
        F.fact(it, labels, reported=True, **reported)
    F.edit(it, changes or {})
    if phase == DONE:
        st["active_work_item_id"] = None
    files = {STATE: dumps(st)}
    if policy is not None:
        files[F.POLICY] = dumps(policy)
    return with_files(spec, files)


def plan(phase, version="2.2", **kw):
    return C.plan_item(phase, version, **kw)[0]


def impl(phase, version="2.2", **kw):
    return E.item(phase, version, **kw)[0]


def thin(phase, version, **fields):
    """A thin state of the Python test (`minimal_item`) on slice P6's one-commit repository."""
    return with_files(json.loads(json.dumps(REPO_ONE)), {STATE: dumps(state(wi=item(phase, version, **fields)))})


ABSENT = object()
# The falsy snapshot revisions: absent, null, false and 0.
FALSY = (("absent", ABSENT), ("null", None), ("false", False), ("int-0", 0))


def snapshot_with(d, key, value):
    """The decision `d` with its snapshot's `key` set to `value` (removed for ABSENT)."""
    d = copy.deepcopy(d)
    if value is ABSENT:
        d["snapshot"].pop(key, None)
    else:
        d["snapshot"][key] = value
    return d


REPO_ONE = {"commits": [{"id": "base", "message": "base\n", "files": {"base.txt": "base\n"}}]}


# ------------------------------------------------------------------ the oracle
def decide_on(spec, wid=None):
    def call():
        return protocol.op_next_action(Path("."), argparse.Namespace(work_item=wid, expect_state_identity=None))
    return C.run_in(spec, call)


def reconcile_on(spec, text, wid=None):
    """`op_reconcile` as the `op` case runs it: the decision file in the tree built from `spec`."""
    def call():
        return protocol.op_reconcile(Path("."), argparse.Namespace(decision=DECISION, work_item=wid))
    return E.run_in(spec, call, inp={DECISION: text})


def write(out, family, label, *, repo, args, kwargs=None, files=None, defect=None):
    cid = PREFIX + family + "-" + label
    assert cid not in SEEN, cid
    SEEN.add(cid)
    root = out / cid
    root.mkdir()
    spec = {"id": cid, "description": label, "cwd_tree": bool(files), "repo": repo}
    if family == "cli":
        spec.update(kind="cli", argv={
            "python": ["{PYTHON}", "{WF}/scripts/workflow_protocol.py", *args],
            "rust": [*CLI, *args],
        }, normalize=[{"name": "workflow-release", "where": "stdout:$.workflow_release"}])
    else:
        py, rs = {"next": ("p5a_op_next_action", "op_next_action"), "op": ("p6_op_reconcile", "op_reconcile")}[family]
        spec.update(kind="function", function={"python": "parity_wrappers." + py, "rust_op": "protocol." + rs,
                                               "rust_shim": SHIM}, args=args, kwargs=kwargs or {})
    if defect:
        spec["defect"] = defect
    (root / "case.json").write_text(dumps(spec), encoding="utf-8")
    for rel, text in (files or {}).items():
        path = root / "input" / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")


class Scenarios:
    def __init__(self, out):
        self.out = out
        self.befores = {}  # before label -> (spec, decision)
        self.count = 0

    def before(self, label, spec, *, row, wid=None):
        """The frozen Python's decision on `spec` (row `row`), and its `next` case."""
        d = decide_on(spec, wid)
        assert d["row"] == row, (label, d["row"], d["reason"])
        write(self.out, "next", label, repo=spec, args=[".", wid, None])
        self.befores[label] = d
        return d

    def run(self, label, d, after, expect, next_row, *, codes=(), wid=None):
        files = {DECISION: dumps(d)}
        got = reconcile_on(after, files[DECISION], wid)
        assert got["class"] == expect, (label, got["class"], got["invalid_reasons"], got["next"])
        assert next_row is None or (got["next"] or {}).get("row") == next_row, (label, got["next"])
        assert [r["code"] for r in got["invalid_reasons"]][:len(codes)] == list(codes), (label, got["invalid_reasons"])
        if got["class"] != "invalid":
            assert got["class"] in protocol.EDGES[d["action"]["id"]]["allowed_results"], label
        kwargs = {"work_item_id": wid}
        args = ["reconcile", "--decision", DECISION] + (["--work-item", wid] if wid else [])
        write(self.out, "op", label, repo=after, args=[".", DECISION], kwargs=kwargs, files=files)
        write(self.out, "cli", label, repo=after, args=args, files=files)
        self.count += 1
        return got


# ------------------------------------------------------------------ the scenarios
def functional_prepare(s):
    """`functional.prepare` (row 37) at AWAITING_FUNCTIONAL_REVIEW: its one edge stays at the
    phase with no proof, so a gate next is `gate_reached`, any other row `no_progress`, and a phase
    change an illegal edge."""
    for v in VERSIONS:
        tag = slug(v)
        d = s.before(f"fp-{tag}-row-37", functional(v, history="absent"), row="37")
        s.run(f"fp-{tag}-unchanged", d, functional(v, history="absent"), "no_progress", "37")
        s.run(f"fp-{tag}-checklist-gate-38e", d, functional(v), "gate_reached", "38e")
        s.run(f"fp-{tag}-checklist-human-39", d, functional(v, flow={}, stored={}, policy=F.policy(human=True)),
              "gate_reached", "39")
        s.run(f"fp-{tag}-checklist-validation-38h", d, functional(v, flow={}, stored={}), "no_progress", "38h")
        s.run(f"fp-{tag}-checklist-blocked-38i", d, functional(v, flow={"status": "failed"}), "no_progress", "38i")
        s.run(f"fp-{tag}-to-complete-illegal", d, functional(v, DONE), "invalid", "40", codes=("illegal_edge",))
        s.run(f"fp-{tag}-to-fixing-illegal", d, functional(v, "FIXING_FUNCTIONAL_FINDINGS"), "invalid", None,
              codes=("illegal_edge",))


def acceptance(s):
    """`acceptance.satisfy` (row 38h, a validation row): the milestone-complete next decision
    (row 40, and 38d at MILESTONE_COMPLETE), and the refusal classes of
    `TestNewActionEdgesAndReconcile`."""
    for v in VERSIONS:
        tag = slug(v)
        ready = dict(flow={}, stored={})
        d = s.before(f"as-{tag}-row-38h", functional(v, **ready), row="38h")
        s.run(f"as-{tag}-forge-unavailable", d, functional(v, **ready), "no_progress", "38h")
        s.run(f"as-{tag}-pending-checks-38f", d, functional(v, flow={}, stored={"checks": "pending"}),
              "gate_reached", "38f")
        s.run(f"as-{tag}-toggle-human-39", d, functional(v, **ready, policy=F.policy(human=True)),
              "gate_reached", "39")
        s.run(f"as-{tag}-red-fact-38d", d, functional(v, flow={}, stored={"checks": "failure"},
                                                      policy={"schema_version": 1}), "no_progress", "38d")
        s.run(f"as-{tag}-complete-row-40", d, functional(v, DONE, **ready), "progress", "40")
        s.run(f"as-{tag}-complete-reported-38d", d, functional(v, DONE, reported={}),
              "progress", "38d")
        s.run(f"as-{tag}-complete-stored-red-38d", d, functional(v, DONE, flow={}, stored={"checks": "failure"}),
              "progress", "38d")
        s.run(f"as-{tag}-to-fixing-illegal", d, functional(v, "FIXING_FUNCTIONAL_FINDINGS"), "invalid", None,
              codes=("illegal_edge",))


def pr_apply_review(s):
    """`pr.apply_review` (row 38d) at a completed item, named by `--work-item`: a refusal leaves
    it complete (the unchanged edge), the reopen to AWAITING_FUNCTIONAL_REVIEW is progress."""
    for v in VERSIONS:
        tag = slug(v)
        red = dict(flow={}, stored={"checks": "failure"})
        d = s.before(f"pr-{tag}-complete-row-38d", functional(v, DONE, **red), row="38d", wid=WI)
        s.run(f"pr-{tag}-complete-unchanged", d, functional(v, DONE, **red), "no_progress", "38d", wid=WI)
        s.run(f"pr-{tag}-complete-reopened", d, functional(v, **red), "progress", "38d", wid=WI)
        s.run(f"pr-{tag}-complete-reopened-active", d, functional(v, **red), "progress", "38d")
        s.run(f"pr-{tag}-complete-to-fixing-illegal", d, functional(v, "FIXING_FUNCTIONAL_FINDINGS", **red),
              "invalid", None, codes=("illegal_edge",), wid=WI)
        d = s.before(f"pr-{tag}-afr-row-38d", functional(v, reported={}), row="38d")
        s.run(f"pr-{tag}-afr-unchanged", d, functional(v, reported={}), "no_progress", "38d")


def plan_rows(s):
    """The plan rows of `TestWriterSequencesEndOnLegalEdges` (2.1 and 2.2), the validation row
    14a of `TestNewActionEdgesAndReconcile`, and the illegal edges to IMPLEMENTING and to
    MILESTONE_COMPLETE of `TestReconcile`."""
    local, manual, approval = "AWAITING_LOCAL_PLAN_REVIEW", "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW", "AWAITING_PLAN_APPROVAL"

    def at_planning(root, st, ids):
        """The item before `plan.author`: PLANNING, unpublished, the plan docs settled."""
        st = copy.deepcopy(st)
        st["work_items"][WI] = C._item(ids["base"], st["work_items"][WI]["governing_workflow_version"])
        return st

    def recorded(status):
        def mutate(root, st, ids):
            return ws.record_local_plan_review(st, WI, verdict=status, bundle_id=ids["B"],
                                               review_content_id=ids["P"], round=1, now="t")
        return mutate

    def blocked(root, st, ids):
        text = C.verdict("BLOCK", rcid=ids["P"], bundle=ids["B"], base=ids["base"], role=C.LOCAL)
        C._write(root, f".ai-review/{WI}/feedback/REVIEW_FEEDBACK.md", text)

    def edited(**fields):
        def mutate(root, st, ids):
            st = copy.deepcopy(st)
            st["work_items"][WI].update(fields)
            if fields.get("phase") == DONE:
                st["active_work_item_id"] = None  # as complete_work_item leaves it
            return st
        return mutate

    def policy_file(policy):
        def mutate(root, st, ids):
            C._write(root, C.POLICY, json.dumps(policy) + "\n")
        return mutate

    for v in ("2.1", "2.2"):
        tag = slug(v)
        d = s.before(f"plan-{tag}-row-7", plan(local, v, mutate=at_planning), row="7")
        s.run(f"plan-{tag}-author-published", d, plan(local, v), "progress", "12")
        s.run(f"plan-{tag}-author-unchanged", d, plan(local, v, mutate=at_planning), "no_progress", "7")
        d = s.before(f"plan-{tag}-row-12", plan(local, v), row="12")
        s.run(f"plan-{tag}-local-approve", d, plan(local, v, mutate=recorded("APPROVE")), "gate_reached", "14")
        s.run(f"plan-{tag}-local-revise", d, plan(local, v, mutate=recorded("REVISE")), "progress", "9")
        if v == "2.2":
            # P6's `gate-row-11-same-phase` with the decision file under `.ai-review/`: a BLOCK verdict.
            s.run(f"plan-{tag}-local-block-gate-11", d, plan(local, v, mutate=blocked), "gate_reached", "11")
        s.run(f"plan-{tag}-local-to-implementing-illegal", d, plan(local, v, mutate=edited(phase="IMPLEMENTING")),
              "invalid", None, codes=("illegal_edge",))
        s.run(f"plan-{tag}-local-to-complete-illegal", d, plan(local, v, mutate=edited(phase=DONE)),
              "invalid", "40", codes=("illegal_edge",))
        d = s.before(f"plan-{tag}-row-14a", plan(approval, v, policy="default"), row="14a")
        s.run(f"plan-{tag}-validation-unchanged", d, plan(approval, v, policy="default"), "no_progress", "14a")
        s.run(f"plan-{tag}-validation-toggle-human", d,
              plan(approval, v, policy="default", mutate=policy_file(F.gpt.PLAN_HUMAN)), "gate_reached", "15")


def implementation_rows(s):
    """The implementation rows of `TestWriterSequencesEndOnLegalEdges`: row 23's writers, the
    self-review's generation record, the 2.2 local review's two verdicts, row 36's post-fix
    generation record (1, 2.1 and 2.2) and the external review's apply (1 and 2.1)."""
    one = [{"id": "C1", "depends_on": []}]
    declarations = f"docs/ai-workflow/registry/{WI}-artifacts.json"

    def classified(files):
        """`c1.txt`, the checkpoint's deliverable, excluded at the plan stage and protected at the
        implementation stage, as `seed_bundle_item` classifies `impl.txt`."""
        decl = json.loads(files[declarations])
        decl["plan_stage"]["excluded_paths"]["c1.txt"] = "the checkpoint's deliverable"
        decl["implementation_stage"]["protected_paths"]["c1.txt"] = "the checkpoint's deliverable"
        return dict(files, **{declarations: json.dumps(decl) + "\n"})

    def at(mutate=None):
        return impl("IMPLEMENTING", v, checkpoints=one, seed_edit=classified, mutate=mutate)

    def started(root, st, ids):
        return ws.transition_checkpoint_in_progress(st, WI, "C1", start_commit=ids["head"], now="t")

    def completed(root, st, ids):
        st = started(root, st, ids)
        registry = json.loads((root / f"docs/ai-workflow/registry/{WI}-registry.json").read_text())
        return ws.complete_checkpoint(st, WI, "C1", registry, now="t", repo_root=root)

    def committed(root, st, ids):
        st = completed(root, st, ids)
        E.write(root, E.STATE, E.dumps(st))
        E.write(root, "c1.txt", "checkpoint C1\n")
        E.commit(root, ids, f"checkpoint C1\n\nWorkflow-Checkpoint: C1\nWorkflow-Work-Item: {WI}", E.STATE, "c1.txt")
        return st

    def generated(root, st, ids):
        st = committed(root, st, ids)
        return ws.record_bundle_generation(st, WI, stage="implementation", head=E.git(root, "rev-parse", "HEAD")
                                           .decode().strip(), now="t")

    for v in ("2.1", "2.2"):
        tag = slug(v)
        d = s.before(f"impl-{tag}-row-23", at(), row="23")
        s.run(f"impl-{tag}-checkpoint-started", d, at(started), "no_progress", "23")
        s.run(f"impl-{tag}-checkpoint-completed-unproven", d, at(completed), "invalid", "24",
              codes=("checkpoint_completion_unproven",))
        s.run(f"impl-{tag}-checkpoint-committed", d, at(committed), "progress", "24")
        d = s.before(f"impl-{tag}-row-24", at(committed), row="24")
        s.run(f"impl-{tag}-self-review-generated", d, at(generated), "progress", "30a" if v == "2.1" else "25b")
        s.run(f"impl-{tag}-self-review-unchanged", d, at(committed), "no_progress", "24")

    def local(status):
        def mutate(root, st, ids):
            return ws.record_local_implementation_review(st, WI, verdict=status, bundle_id=ids["B"],
                                                         review_content_id=ids["I"], round=1, now="t")
        return mutate

    # P6's `gate-row-29-same-phase` with the decision file under `.ai-review/`: row 28a's decision on
    # the all-human tree, whose next decision is the technical gate.
    s.run("impl-2-2-validation-gate-29", decision("28a", E.EXTERNAL_PHASE, "2.2"), impl(E.EXTERNAL_PHASE),
          "gate_reached", "29")
    d = s.before("impl-2-2-row-26", impl(E.LOCAL_PHASE), row="26")
    s.run("impl-2-2-local-approve", d, impl(E.LOCAL_PHASE, mutate=local("APPROVE")), "gate_reached", "28")
    s.run("impl-2-2-local-revise", d, impl(E.LOCAL_PHASE, mutate=local("REVISE")), "progress", "35a")

    for v in VERSIONS:
        tag = slug(v)
        before = state(wi=item("APPLYING_REVIEW_FEEDBACK", v, implementation_revision=1))
        after = ws.record_bundle_generation(copy.deepcopy(before), WI, stage="post-fix", head="a" * 40, now="t")
        d = decision("36", "APPLYING_REVIEW_FEEDBACK", v)
        s.run(f"apply-{tag}-row-36-post-fix", d, with_files(REPO_ONE, {STATE: dumps(after)}), "progress", "25" if v == "2.2" else "30a")
        s.run(f"apply-{tag}-row-36-unchanged", d, with_files(REPO_ONE, {STATE: dumps(before)}), "no_progress", "35a")
        # The same-phase proof's default: a falsy snapshot revision counts as 0, so the item's 1 advanced.
        for label, value in FALSY:
            s.run(f"apply-{tag}-row-36-unchanged-snapshot-revision-{label}",
                  snapshot_with(d, "implementation_revision", value), with_files(REPO_ONE, {STATE: dumps(before)}),
                  "progress", "35a")
    for v in ("1", "2.1"):
        tag = slug(v)
        before = state(wi=item("AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW", v))
        after = ws.enter_applying_review_feedback(copy.deepcopy(before), WI, now="t")
        for row in ("31", "32"):
            d = decision(row, "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW", v)
            s.run(f"apply-{tag}-row-{row}-entered", d, with_files(REPO_ONE, {STATE: dumps(after)}), "progress", "35a")
            if v == "2.1":
                # The edge is judged at the after item's version: "2.2" has no such edge.
                moved = copy.deepcopy(after)
                moved["work_items"][WI]["governing_workflow_version"] = "2.2"
                s.run(f"apply-{tag}-row-{row}-entered-as-2-2", d, with_files(REPO_ONE, {STATE: dumps(moved)}),
                      "invalid", None, codes=("illegal_edge",))


def v1_plan_apply(s):
    """`TestReconcile.test_a_v1_plan_apply_needs_its_revision_advance`: a current REVISE of a
    `"1"` item at AWAITING_EXTERNAL_PLAN_REVIEW is `plan.apply_review` (row 18); unchanged it is
    `no_progress`, and with the plan revision advanced and the bundle regenerated the next decision
    is row 20 (`gate_reached`). The writer `publish_plan_revision` (`TestWriterSequencesEndOnLegalEdges`)
    on a thin state stays at the phase."""
    D = _load("p9a_p5d_gen_helpers", None, Path(__file__).resolve().parent / "p5d_plan.py")
    before = D.tree(plan_revision=1, bundle=D.PLAN_BUNDLE, fb=D.verdict("REVISE", rbid=D.PB, rbase=D.BASE))
    d = s.before("v1-plan-row-18", before, row="18")
    s.run("v1-plan-unchanged", d, before, "no_progress", "18")
    # The plan proof takes an int or a bool before and after (False is 0, True is 1); anything else
    # is no proof. The item's plan_revision is 1.
    for (label, value), expect in zip(FALSY, ("no_progress", "no_progress", "progress", "progress")):
        s.run(f"v1-plan-unchanged-snapshot-revision-{label}", snapshot_with(d, "plan_revision", value), before,
              expect, "18")
    for label, value, expect in (("true", True, "no_progress"), ("str-0", "0", "no_progress")):
        s.run(f"v1-plan-unchanged-snapshot-revision-{label}", snapshot_with(d, "plan_revision", value), before,
              expect, "18")
    s.run("v1-plan-revision-advanced", d,
          D.tree(plan_revision=2, bundle=D.PLAN_BUNDLE_2, fb=D.verdict("REVISE", rbid=D.PB, rbase=D.BASE)),
          "gate_reached", "20")
    s.run("v1-plan-revision-advanced-bundle-unchanged", d,
          D.tree(plan_revision=2, bundle=D.PLAN_BUNDLE, fb=D.verdict("REVISE", rbid=D.PB, rbase=D.BASE)),
          "progress", "18")
    s.run("v1-plan-bundle-regenerated-revision-unchanged", d,
          D.tree(plan_revision=1, bundle=D.PLAN_BUNDLE_2, fb=D.verdict("REVISE", rbid=D.PB, rbase=D.BASE)),
          "gate_reached", "20")
    thin_before = state(wi=item("AWAITING_EXTERNAL_PLAN_REVIEW", "1"))
    thin_after = ws.publish_plan_revision(copy.deepcopy(thin_before), WI, 2, "t")
    for row in ("17", "18"):
        d = decision(row, "AWAITING_EXTERNAL_PLAN_REVIEW", "1")
        s.run(f"v1-plan-row-{row}-published-thin", d, with_files(REPO_ONE, {STATE: dumps(thin_after)}),
              "progress", "16a")


def divergences(s):
    """The decision files of the actions these cases add, against the inherited JSON domain: a
    well-formed decision with one more key Python does not read reconciles in Python and is the
    unreadable decision file of the Rust reader."""
    for label, d in sorted(s.befores.items()):
        if label not in ("fp-2-2-row-37", "as-2-2-row-38h", "pr-2-2-complete-row-38d"):
            continue
        wid = WI if label.startswith("pr-") else None
        after = functional("2.2", DONE if label.startswith("pr-") else AFR,
                           **({"history": "absent"} if label.startswith("fp-") else
                              dict(flow={}, stored={"checks": "failure"}) if label.startswith("pr-") else
                              dict(flow={}, stored={})))
        action = slug(d["action"]["id"])
        for tag, extra, defect in (
            ("float", "1.5", "DIV-FLOAT"),
            ("lone-surrogate", '"\\ud800"', "DIV-LONE-SURROGATE"),
            ("nesting-object-3000-levels", '{"x":' * 3000 + "0" + "}" * 3000, "DIV-NESTING"),
        ):
            text = dumps(d).rstrip("\n")[:-1].rstrip() + ',\n  "opaque": ' + extra + "\n}\n"
            assert json.loads(text).keys() == d.keys() | {"opaque"}
            write(s.out, "op", f"{action}-decision-opaque-{tag}-divergence", repo=after, args=[".", DECISION],
                  kwargs={"work_item_id": wid}, files={DECISION: text}, defect=defect)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", type=Path)
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    s = Scenarios(args.out)
    for generate in (functional_prepare, acceptance, pr_apply_review, plan_rows, implementation_rows,
                     v1_plan_apply, divergences):
        generate(s)
    print(f"{len(SEEN)} cases: {s.count} reconciles, {len(s.befores)} decisions")


if __name__ == "__main__":
    main()
