#!/usr/bin/env python3
"""Generate the full protocol-p5f-* corpus. Record with parity.py, then trim.

Usage: gen_cases.py OUTDIR
"""
import base64
import itertools
import pathlib
import sys

import fixture as f

PREFIX = "protocol-p5f-"
FUNCS = {
    "decide": ("p5a_decide", "protocol.decide"),
    "evaluate": ("p5a_evaluate_catalogue", "protocol.evaluate_catalogue"),
    "op-next-action": ("p5a_op_next_action", "protocol.op_next_action"),
}
CASES = []


def file_content(value):
    return {"base64": base64.b64encode(value).decode()} if isinstance(value, bytes) else value


def add(name, version="2.2", *, phase=f.AFR, registry="terminal", history="current", files=None,
        changes=None, disk=None, transform=None, acceptance=None, adopted=None, flow=None, stored=None,
        reported=None, applied=(), family="decide", chmod=None, state_file=True, expect=None):
    spec, state, labels = f.state_for(version, phase, registry, history)
    item = state["work_items"][f.WI]
    files = dict(files or {})
    if acceptance is not None:
        files[f.POLICY] = f.dumps(f.policy(**acceptance))
    if flow is not None:
        f.flow(item, labels, **flow)
    if stored is not None:
        fact = f.fact(item, labels, **stored)
        for cause in applied:
            f.evidence(item)["pr_keys"]["applied"].append(f.gp.cause_key(cause, fact))
    if reported is not None:
        f.fact(item, labels, reported=True, **reported)
    f.edit(item, changes or {})
    if transform:
        transform(item, labels)
    if adopted is not None:
        spec["commits"].append({"id": "policy", "message": "new policy\n",
                                "files": {f.POLICY: f.dumps(adopted)}})
        parent_state = state
        state = f.ws.record_gate_policy_adoption(
            state, policy=adopted, confirmation=f.gpt.confirmation_for(adopted), now=f.NOW,
            lowered=f.gp.adoption_lowering(None, None, adopted))
        spec["commits"][-1]["files"][f.STATE] = f.dumps(parent_state)
        spec["commits"].append({"id": "adoption", "message": "policy adoption\n\n"
                                f"{f.gp.ADOPTION_TRAILER}: {f.gp.policy_digest(adopted)}\n",
                                "files": {f.STATE: f.dumps(state)}})
    if state_file:
        if disk is None:
            files[f.STATE] = f.dumps(state)
        else:
            _, disk_state, _ = f.state_for(version, phase, registry, history)
            f.edit(disk_state["work_items"][f.WI], disk)
            files[f.STATE] = f.dumps(disk_state)
    committed = {path for commit in spec["commits"] for path in commit.get("files", {})}
    for path in sorted(committed & files.keys()):
        value = files.pop(path)
        spec.setdefault("unstaged", {})[path] = file_content(value)
    cid = f"{PREFIX}{family}-{name}"
    case = {"id": cid, "description": name, "cwd_tree": bool(files), "env": {},
            "repo": spec, "normalize": []}
    if family == "e2e":
        case.update(kind="cli", argv={
            "python": ["{PYTHON}", "{WF}/scripts/workflow_protocol.py", "next-action"],
            "rust": ["{RUST_TARGET}/workflow-core-protocol-cli", "next-action"]},
            normalize=[{"name": "workflow-release", "where": "stdout:$.workflow_release"}])
        if phase == f.DONE:
            for argv in case["argv"].values():
                argv.extend(("--work-item", f.WI))
    else:
        py, rs = FUNCS[family]
        args = [".", state, f.WI] if family != "op-next-action" else [".", f.WI, None]
        case.update(kind="function", function={"python": f"parity_wrappers.{py}", "rust_op": rs,
                    "rust_shim": ["{RUST_TARGET}/workflow-core-parity-shim"]}, args=args, kwargs={})
    if chmod:
        case["chmod"] = chmod
    CASES.append((case, files, expect))


def matrix():
    """Each conditional row matches and falls through in each covering pair."""
    for version in f.VERSIONS:
        pass_cases = [
            ("37", dict(history="absent")),
            ("38", dict(files={f.REVIEW: f.REVIEW_TEXT})),
            ("38a", dict(changes={"registry_path": "missing.json"})),
            ("38b" if version == "1" else "38c", dict(registry="outstanding")),
            ("38d", dict(reported={})),
            ("38e", dict()),
            ("38f", dict(flow={}, stored={"checks": "pending"})),
            ("38g", dict(flow={}, stored={}, acceptance={"requires_pr_approved": True})),
            ("38h", dict(flow={}, stored={})),
            ("38i", dict(flow={"status": "failed"})),
            ("39", dict(acceptance={"human": True})),
        ]
        for row, opts in pass_cases:
            add(f"pair-afr-{version}-row-{row}", version, family="evaluate", expect=row, **opts)
        add(f"pair-complete-{version}-row-38d", version, phase=f.DONE, family="evaluate",
            reported={}, expect="38d")
        add(f"pair-complete-{version}-row-40", version, phase=f.DONE, family="evaluate", expect="40")
        add(f"pair-afr-{version}-human-pr", version, family="evaluate", stored={},
            acceptance={"human": True, "requires_pr_approved": True}, expect="38g")


def checklist_cases():
    for history in ("absent", "wrong-round", "other-item", "false-blob", "blank-blob",
                    "superseded", "duplicate", "side"):
        add(f"checklist-{history}", history=history)
    for name, changes in (
        ("base-absent", {"base_commit": f.ABSENT}), ("base-null", {"base_commit": None}),
        ("base-int", {"base_commit": 5}), ("base-list", {"base_commit": ["HEAD"]}),
        ("base-nul", {"base_commit": "\0"}), ("base-head", {"base_commit": "HEAD"}),
        ("base-trailing-space", {"base_commit": "HEAD "}),
        *[(f"revision-{name}", {"implementation_revision": value})
          for name, value in (("absent", f.ABSENT), ("null", None), ("true", True), ("false", False),
                              ("zero", 0), ("negative", -1), ("big", 10 ** 30), ("int", 2),
                              ("text-1", "1"), ("text-space", "1 "), ("list", [1]), ("dict", {"x": 1}))],
    ):
        add("checklist-" + name, changes=changes)
    for name, opts in (
        ("changed", dict(files={f.CHECKLIST: "worktree edit\n"})),
        ("empty", dict(files={f.CHECKLIST: ""})),
        ("crlf", dict(files={f.CHECKLIST: f.CHECKLIST_TEXT.replace("\n", "\r\n")})),
        ("invalid-utf8", dict(files={f.CHECKLIST: b"\xff"})),
        ("no-file", dict(history="absent")),
        ("hash-failure", dict(chmod={f.CHECKLIST: "0o000"})),
        ("filter-normalizes", dict(files={".gitattributes": f"{f.CHECKLIST} text eol=lf\n",
                                        f.CHECKLIST: f.CHECKLIST_TEXT.replace("\n", "\r\n")})),
    ):
        add("checklist-" + name, **opts)
    # A fixture deletion happens after its last commit.
    add("checklist-deleted", expect="37")
    CASES[-1][0]["repo"]["deleted"] = [f.CHECKLIST]


def review_cases():
    for name, opts in (
        ("new", dict(files={f.REVIEW: f.REVIEW_TEXT})),
        ("empty", dict(files={f.REVIEW: ""})),
        ("directory", dict(files={f.REVIEW + "/other": "findings\n"})),
        ("dangling", dict(files={f.REVIEW: ("symlink", "missing.md")})),
        ("symlink", dict(files={f.REVIEW: ("symlink", "target.md"),
                                f.REVIEW.rsplit("/", 1)[0] + "/target.md": f.REVIEW_TEXT})),
        ("invalid-utf8", dict(files={f.REVIEW: b"\xff"})),
        ("consumed", dict(files={f.REVIEW: f.REVIEW_TEXT, f.MARKER: f.blob(f.REVIEW_TEXT) + "\n"})),
        ("consumed-padding", dict(files={f.REVIEW: f.REVIEW_TEXT, f.MARKER: " \t" + f.blob(f.REVIEW_TEXT) + "\r\n"})),
        ("consumed-upper", dict(files={f.REVIEW: f.REVIEW_TEXT, f.MARKER: f.blob(f.REVIEW_TEXT).upper()})),
        ("consumed-prefix", dict(files={f.REVIEW: f.REVIEW_TEXT, f.MARKER: f.blob(f.REVIEW_TEXT)[:-1]})),
        ("consumed-empty", dict(files={f.REVIEW: f.REVIEW_TEXT, f.MARKER: " \n"})),
        ("marker-invalid-utf8", dict(files={f.REVIEW: f.REVIEW_TEXT, f.MARKER: b"\xff"})),
        ("marker-directory", dict(files={f.REVIEW: f.REVIEW_TEXT, f.MARKER + "/child": "x"})),
        ("marker-unreadable", dict(files={f.REVIEW: f.REVIEW_TEXT, f.MARKER: "x"}, chmod={f.MARKER: "0o000"})),
        ("review-unreadable", dict(files={f.REVIEW: f.REVIEW_TEXT, f.MARKER: "x"}, chmod={f.REVIEW: "0o000"})),
        ("layout-flat", dict(files={f.REVIEW.replace("/wi/", "/"): f.REVIEW_TEXT},
                             disk={"feedback_layout": f.ABSENT})),
        ("layout-legacy-scoped", dict(files={f.REVIEW: f.REVIEW_TEXT}, disk={"feedback_layout": f.ABSENT})),
        ("layout-no-item", dict(state_file=False, files={f.REVIEW: f.REVIEW_TEXT})),
        ("layout-unknown", dict(disk={"feedback_layout": "legacy-scoped"})),
        ("layout-int", dict(disk={"feedback_layout": 1})),
        ("layout-null", dict(disk={"feedback_layout": None})),
        ("layout-list", dict(disk={"feedback_layout": ["scoped"]})),
        ("layout-case", dict(disk={"feedback_layout": "Scoped"})),
        ("layout-space", dict(disk={"feedback_layout": "scoped "})),
    ):
        add("findings-" + name, acceptance={"human": True}, **opts)
    add("findings-review-before-registry", files={f.REVIEW: f.REVIEW_TEXT},
        changes={"registry_path": "missing.json"}, expect="38")
    add("findings-checklist-before-review", history="absent", files={f.REVIEW: f.REVIEW_TEXT}, expect="37")


def registry_cases():
    for version in f.VERSIONS:
        add(f"registry-less-{version}", version, registry="none", acceptance={"human": True}, expect="39")
        add(f"registry-blocked-{version}", version, registry="blocked")
        add(f"registry-plan-drift-{version}", version, files={f.PLAN: "changed\n"}, expect="38a")
    for name, path in (("absent", f.ABSENT), ("null", None), ("missing", "missing.json"), ("int", 11),
                       ("list", [f.REG]), ("dict", {}), ("false", False), ("empty", ""),
                       ("absolute", "/outside.json"), ("parent", "../registry.json"), ("nul", "x\0y"),
                       ("self", "docs/ai-workflow/registry/./wi-registry.json")):
        add("registry-path-" + name, changes={"registry_path": path}, acceptance={"human": True})
    for name, content in (
        ("wrong-item", f.dumps(f.h.base_registry("other"))), ("missing-item", "{}"),
        ("null", "null"), ("list", "[]"), ("invalid", "{bad"), ("invalid-utf8", b"\xff"),
        ("plan-revision-type", f.dumps(f.h.base_registry(plan_revision=[]))),
    ):
        # A tracked registry has this content before plan approval. To exercise
        # decoding and ownership failures, edit its bytes after the fixture's commits.
        add("registry-body-" + name)
        CASES[-1][0]["repo"]["unstaged"] = {f.REG: file_content(content)}
    for name, value in (
        ("absent", f.ABSENT), ("null", None), ("list", []), ("string", "CURRENT"), ("int", 1),
        ("stale", {"status": "STALE"}), ("status-case", {"status": "current"}),
        ("status-space", {"status": "CURRENT "}), ("manifest-absent", {"status": "CURRENT"}),
        ("manifest-false", {"status": "CURRENT", "review_content_manifest": False}),
        ("manifest-list", {"status": "CURRENT", "review_content_manifest": [None]}),
    ):
        add("registry-approval-" + name, changes={"plan_approval": value})
    for name, status in (("lower", "complete"), ("padded", "COMPLETE "), ("list", ["COMPLETE"]),
                         ("null", None), ("int", 1)):
        add("registry-status-" + name, changes={"checkpoints": {"C1": {"status": status}}})
    for name, checkpoints in (("absent", f.ABSENT), ("null", None), ("list", []),
                              ("int", 1), ("child-bool", {"C1": True}), ("child-null", {"C1": None})):
        add("registry-checkpoints-" + name, changes={"checkpoints": checkpoints})


def acceptance_cases():
    for family, opts in (
        ("functional-await", {}), ("functional-failed", {"flow": {"status": "failed"}}),
        ("flow-unrecognized-case", {"flow": {"status": "PASSED"}}),
        ("functional-no-anchor", {"changes": {"technical_approval": None, "reviewed_implementation_head": None}}),
        ("functional-stale-anchor", {"changes": {"technical_approval": None}}),
        ("functional-stale-flow", {"flow": {"head": "base"}}),
        ("functional-extra-required", {"flow": {}, "acceptance": {"required_flows": ["main", "second"]}}),
        ("no-pr", {"flow": {}}), ("fresh-pr", {"flow": {}, "stored": {}}),
        ("no-open-pr", {"flow": {}, "stored": {"state": "NONE"}}),
        ("ci-pending", {"flow": {}, "stored": {"checks": "pending"}}),
        ("ci-failed", {"flow": {}, "stored": {"checks": "failure"}}),
        ("standing-objection", {"flow": {}, "stored": {"decision": "CHANGES_REQUESTED"}}),
        ("both-causes", {"flow": {}, "stored": {"checks": "failure", "decision": "CHANGES_REQUESTED"}}),
        ("applied-key", {"flow": {}, "stored": {"checks": "failure"}, "applied": ("checks_failed",)}),
        ("closed-pr", {"flow": {}, "stored": {"state": "CLOSED"}}),
        ("merged-pr", {"flow": {}, "stored": {"state": "MERGED"}}),
        ("approved", {"flow": {}, "stored": {"decision": "APPROVED"}, "acceptance": {"requires_pr_approved": True}}),
        ("pending-approval", {"flow": {}, "stored": {}, "acceptance": {"requires_pr_approved": True}}),
        ("closed-pr-needs-approval", {"flow": {}, "stored": {"state": "CLOSED"},
                                      "acceptance": {"requires_pr_approved": True}}),
        ("ci-pending-needs-approval", {"flow": {}, "stored": {"checks": "pending"},
                                       "acceptance": {"requires_pr_approved": True}}),
        ("failed-flow-needs-approval", {"flow": {"status": "failed"}, "stored": {},
                                       "acceptance": {"requires_pr_approved": True}}),
        ("stale-technical-needs-approval", {"flow": {}, "stored": {}, "changes": {"technical_approval": None},
                                           "acceptance": {"requires_pr_approved": True}}),
    ):
        add("acceptance-" + family, **opts)
    for name, stored, reported in (
        ("report-only", None, {}), ("no-report", {}, None),
        ("same-signature-newer", {}, {"seq": 2}), ("other-number-newer", {}, {"seq": 2, "number": 11}),
        ("other-number-equal", {}, {"seq": 1, "number": 11}),
        ("other-number-older", {"seq": 2}, {"seq": 1, "number": 11}),
        ("red-stored-and-newer-report", {"checks": "failure"}, {"seq": 2}),
    ):
        for phase in (f.AFR, f.DONE):
            add("pr-" + name + ("-complete" if phase == f.DONE else ""),
                phase=phase, flow={}, stored=stored, reported=reported)
    off = {"schema_version": 1, "pr_review": {"enabled": False}}
    add("pr-adopted-disabled-red", adopted=off, flow={}, stored={"checks": "failure"}, expect="38i")
    add("pr-adopted-disabled-report-only", adopted=off, flow={}, reported={}, expect="38h")
    add("pr-adopted-disabled-report-newer", adopted=off, flow={}, stored={"checks": "pending"},
        reported={"seq": 2}, expect="38h")
    add("pr-adopted-enabled", adopted={"schema_version": 1}, flow={},
        stored={"checks": "failure"}, expect="38d")
    add("acceptance-human-no-setting-with-pr", acceptance={"human": True}, stored={}, expect="39")
    add("acceptance-failed-with-pending-checks", flow={"status": "failed"},
        stored={"checks": "pending"}, expect="38i")
    add("acceptance-pending-checks-ci-disabled", flow={}, stored={"checks": "pending"},
        adopted=f.policy(require_ci=False), expect="38h")
    add("acceptance-missing-pr-ci-disabled", flow={}, stored={"state": "NONE"},
        adopted=f.policy(require_ci=False), expect="38f")

    def positioned(item, labels, position):
        stored = f.evidence(item)["pr"]
        if position == "behind":
            stored.update(head=labels["base"], identity_at_head=None)
        else:
            stored.update(head=labels["HEAD"], identity_at_head="d" * 64)

    add("acceptance-behind", flow={}, stored={}, transform=lambda item, labels: positioned(item, labels, "behind"),
        expect="38f")
    add("pr-content-changed", flow={}, stored={}, transform=lambda item, labels: positioned(item, labels, "ahead"),
        expect="38d")
    add("pr-retired-v1", "1", phase=f.DONE, reported={}, changes={"technical_approval": {"basis": "LEGACY_V1"}},
        expect="40")
    add("pr-retired-basis-case", "1", phase=f.DONE, reported={}, changes={"technical_approval": {"basis": "legacy_v1"}},
        expect="38d")
    add("pr-retired-basis-version", "2.1", phase=f.DONE, reported={},
        changes={"technical_approval": {"basis": "LEGACY_V1"}}, expect="38d")
    for name, opts in (
        ("no-stored", {}), ("fresh", {"stored": {}}), ("closed", {"stored": {"state": "CLOSED"}}),
        ("approved", {"stored": {"decision": "APPROVED"}}),
        ("newer-same", {"stored": {}, "reported": {"seq": 2}}),
        ("same-seq", {"stored": {}, "reported": {}}),
    ):
        add("acceptance-human-" + name, acceptance={"human": True, "requires_pr_approved": True}, **opts)


def policy_source_cases():
    add("policy-committed-floor", flow={}, stored={}, expect="38g")
    spec = CASES[-1][0]["repo"]
    spec["commits"].append({"message": "stricter policy\n",
                            "files": {f.POLICY: f.dumps(f.policy(requires_pr_approved=True))}})
    spec["deleted"] = [f.POLICY]

    add("policy-loosening-ignored", flow={}, stored={"checks": "pending"}, acceptance={"require_ci": False},
        expect="38f")

    add("policy-provenance-failed", flow={}, stored={}, expect="39")
    case, files, _ = CASES[-1]
    disk_state = case["args"][1] | {f.gp.ADOPTION_KEY: {"policy": {"schema_version": 1}}}
    case["repo"]["commits"].append({"message": "policy record\n", "files": {f.STATE: f.dumps(disk_state)}})
    del files[f.STATE]
    case["cwd_tree"] = bool(files)

    def unnamed_pr(item, labels):
        f.evidence(item)["pr"]["pr"].pop("number")

    add("pr-cause-without-number", phase=f.DONE, stored={"checks": "failure"}, transform=unnamed_pr, expect="40")


def malformed_evidence_cases():
    for slot in ("pr", "pr_reported", "functional", "pr_keys"):
        for name, value in (("null", None), ("false", False), ("int", 1), ("string", "value"),
                            ("empty-list", []), ("list", [1]), ("dict", {})):
            def replace(item, labels, slot=slot, value=value):
                f.evidence(item)[slot] = value
            add(f"evidence-{slot.replace('_', '-')}-{name}", flow={}, stored={"checks": "failure"} if slot == "pr_keys"
                else None if slot == "pr_reported" else {}, transform=replace)
    for name, value in (("int", 7), ("list", ["pr"]), ("unhashable-list", [[]]), ("string", "pr"),
                        ("float-looking-string", "1.0"), ("bool", True), ("null", None)):
        add("evidence-container-" + name, changes={"gate_evidence": value})
    for slot, key in itertools.product(("pr", "pr_reported"), ("ingest_seq", "state", "checks", "pr", "head")):
        for name, value in (("absent", f.ABSENT), ("list", ["x"]), ("null", None), ("str", "1"), ("bool", True)):
            def replace(item, labels, slot=slot, key=key, value=value):
                f.edit(f.evidence(item)[slot], {key: value})
            add(f"fact-{slot.replace('_', '-')}-{key.replace('_', '-')}-{name}",
                flow={}, stored={}, reported={"seq": 2}, transform=replace)
    for name, value in (("bad-json", "{bad"), ("list", "[]"), ("int", f.dumps(1)),
                        ("mixed-mode", f.dumps(f.policy(human="true"))),
                        ("invalid-utf8", b"\xff")):
        add("policy-" + name, files={f.POLICY: value}, flow={}, stored={})


def end_to_end():
    for name, opts in (("prepare", {"history": "absent"}), ("validation", {"flow": {}, "stored": {}}),
                       ("blocked", {"flow": {"status": "failed"}}), ("human", {"acceptance": {"human": True}}),
                       ("complete", {"phase": f.DONE}), ("completed-pr", {"phase": f.DONE, "reported": {}})):
        row = {"prepare": "37", "validation": "38h", "blocked": "38i", "human": "39",
               "complete": "40", "completed-pr": "38d"}[name]
        for family in ("op-next-action", "e2e"):
            add(name, family=family, expect=row, **opts)
    add("rejected-marker-functional", files={f.REJECTED: "rejected\n"}, history="absent", expect="37")
    add("rejected-marker-complete", phase=f.DONE, files={f.REJECTED: "rejected\n"}, expect="40")


def check_recordings(out):
    import json
    from collections import Counter

    matched = Counter()
    for case, _, expected in CASES:
        if expected is None:
            continue
        path = out / case["id"] / "expected/stdout"
        text = path.read_text()
        body = json.loads(text if case["kind"] == "cli" else text.split("\n", 1)[1])
        decision = body.get("result") or body.get("decision") or body
        assert decision.get("row") == expected, (case["id"], expected, decision)
        matched[expected] += 1
    print("asserted rows:", dict(sorted(matched.items())))


def generate(out, check=False):
    for group in (matrix, checklist_cases, review_cases, registry_cases, acceptance_cases,
                  policy_source_cases, malformed_evidence_cases, end_to_end):
        group()
    if check:
        check_recordings(out)
        return
    for case, files, _ in CASES:
        dest = out / case["id"]
        dest.mkdir(parents=True)
        for rel, content in files.items():
            f.put(dest / "input", rel, content)
        (dest / "case.json").write_text(f.dumps(case), encoding="utf-8")
    print(len(CASES), "cases")


if __name__ == "__main__":
    generate(pathlib.Path(sys.argv[1]), check="--check" in sys.argv[2:])
