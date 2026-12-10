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
    # the acceptance evaluation's other callers (B2 of the cross-review: the re-raise reaches them)
    "evaluate-gate": ("gp3_evaluate_gate", "gate_policy.evaluate_gate"),
    "agr": ("g5g3_acceptance_gate_report", "git.acceptance_gate_report"),
}
CASES = []


def file_content(value):
    return {"base64": base64.b64encode(value).decode()} if isinstance(value, bytes) else value


def add(name, version="2.2", *, phase=f.AFR, registry="terminal", history="current", files=None,
        changes=None, disk=None, transform=None, acceptance=None, adopted=None, flow=None, stored=None,
        reported=None, applied=(), family="decide", chmod=None, state_file=True, expect=None,
        registry_key=None, declarations_key=None, disk_text=None, defect=None, registry_item=f.WI):
    keys = dict(registry_key=registry_key, declarations_key=declarations_key, registry_item=registry_item)
    spec, state, labels = f.state_for(version, phase, registry, history, **keys)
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
            _, disk_state, _ = f.state_for(version, phase, registry, history, **keys)
            f.edit(disk_state["work_items"][f.WI], disk)
            files[f.STATE] = f.dumps(disk_state)
        if disk_text is not None:
            files[f.STATE] = disk_text(files[f.STATE])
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
        if family == "evaluate-gate":
            args.append("acceptance")
        case.update(kind="function", function={"python": f"parity_wrappers.{py}", "rust_op": rs,
                    "rust_shim": ["{RUST_TARGET}/workflow-core-parity-shim"]}, args=args, kwargs={})
    if chmod:
        case["chmod"] = chmod
    if defect:
        case["defect"] = defect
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
        ("cr", dict(files={f.CHECKLIST: f.CHECKLIST_TEXT.replace("\n", "\r")})),
        ("bom", dict(files={f.CHECKLIST: "\ufeff" + f.CHECKLIST_TEXT})),
        # the committed checklist is empty: an empty working-tree file is its blob
        ("empty-committed", dict(history="committed-empty", acceptance={"human": True})),
        ("invalid-utf8", dict(files={f.CHECKLIST: b"\xff"})),
        ("no-file", dict(history="absent")),
        ("hash-failure", dict(chmod={f.CHECKLIST: "0o000"})),
    ):
        add("checklist-" + name, **opts)
    # `git hash-object` runs the checkout filters: a committed `.gitattributes` gives the checklist
    # the `ident` attribute, and the working-tree file holds the expanded `$Id: <blob> $` that the
    # filter collapses back to the committed blob. The attribute travels in the case's repository
    # spec, and the recorded copy of the file round-trips through the same attribute in this
    # repository (its `$Id$` expands to the blob it was collapsed from).
    ident = f.CHECKLIST_TEXT + "\n<!-- $Id$ -->\n"
    add("checklist-filter-normalizes", acceptance={"human": True}, expect="39")
    spec = CASES[-1][0]["repo"]
    spec["commits"] += [f.checklist(text=ident) | {"id": "checklist-ident"},
                        {"message": "attributes\n", "files": {".gitattributes": f"{f.CHECKLIST} ident\n"}}]
    spec.setdefault("unstaged", {})[f.CHECKLIST] = ident.replace("$Id$", f"$Id: {f.blob(ident)} $")
    # the checklist a symbolic link to a regular file with the committed text (`is_file` follows it)
    add("checklist-symlink", acceptance={"human": True}, expect="39")
    case, files, _ = CASES[-1]
    files[f.CHECKLIST] = ("symlink", "COPY.md")
    case["cwd_tree"] = True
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
        ("consumed-uppercase", dict(files={f.REVIEW: f.REVIEW_TEXT, f.MARKER: f.blob(f.REVIEW_TEXT).upper()})),
        ("consumed-crlf", dict(files={f.REVIEW: f.REVIEW_TEXT, f.MARKER: f.blob(f.REVIEW_TEXT) + "\r\n"})),
        ("consumed-cr", dict(files={f.REVIEW: f.REVIEW_TEXT, f.MARKER: f.blob(f.REVIEW_TEXT) + "\r"})),
        ("consumed-bom", dict(files={f.REVIEW: f.REVIEW_TEXT, f.MARKER: "\ufeff" + f.blob(f.REVIEW_TEXT)})),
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
        ("layout-uppercase", dict(disk={"feedback_layout": "SCOPED"})),
        # the state file on disk: a BOM, CRLF line ends, an item whose `work_item_id` field names
        # another item (the layout is read under the state key)
        ("state-file-bom", dict(disk_text=lambda text: "\ufeff" + text)),
        ("state-file-crlf", dict(disk_text=lambda text: text.replace("\n", "\r\n"))),
        ("disk-id-field-other", dict(disk={"work_item_id": "other", "feedback_layout": "legacy"})),
        # the argument's item names another item in its `work_item_id` field: the feedback
        # directory is resolved from the state key
        ("item-id-field-other", dict(files={f.REVIEW: f.REVIEW_TEXT}, changes={"work_item_id": "other"})),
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
    for name, status in (("lowercase", "complete"), ("padded", "COMPLETE "), ("list", ["COMPLETE"]),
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
    for name, value in (("bad-json", "{bad"), ("list", "[]"), ("int", f.dumps(1)), ("null", "null\n"),
                        ("empty", ""), ("bom", "\ufeff" + f.dumps(f.policy(human=True))),
                        ("crlf", f.dumps(f.policy(human=True)).replace("\n", "\r\n")),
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
    add("complete-item-id-field-other", phase=f.DONE, changes={"work_item_id": "other"}, expect="40")
    add("rejected-marker-functional", files={f.REJECTED: "rejected\n"}, history="absent", expect="37")
    add("rejected-marker-complete", phase=f.DONE, files={f.REJECTED: "rejected\n"}, expect="40")


FLOAT, NESTING, SURROGATE = "DIV-FLOAT", "DIV-NESTING", "DIV-LONE-SURROGATE"


def lists(n):
    return "[" * n + "]" * n


def pin(label, defect):
    return label + ("-divergence" if defect else "")


def keyed(lit):
    return lambda text: f.with_key(text, lit)


def divergence_cases():
    """The registered divergences at every JSON file these rows read first (rows 1 to 6 read none
    of them at these phases). Python reads each with `json.loads`; the Rust readers refuse a float
    (DIV-FLOAT), a lone surrogate escape (DIV-LONE-SURROGATE) and more than 1,000 levels
    (DIV-NESTING); the canonical writer behind the policy digest refuses 128 levels (D-008).
    `expect` is Python's answer (None where Python raises)."""
    human = {"human": True}
    # the state file on disk: row 38's `resolve_feedback_dir` (the argument is clean)
    for label, edit, defect, expect in (
        ("float", keyed("1.5"), FLOAT, "39"), ("nan", keyed("NaN"), FLOAT, "39"),
        ("exponent", keyed("1e3"), FLOAT, "39"), ("lone-surrogate", keyed('"\\ud800"'), SURROGATE, "39"),
        ("lone-surrogate-key", lambda text: text.replace("{\n", '{\n  "\\ud800": 1,\n', 1), SURROGATE, "39"),
        ("nesting-1001-levels", keyed(lists(1000)), NESTING, "39"),
        ("nesting-900-levels", keyed(lists(899)), None, "39"), ("nesting-128-levels", keyed(lists(127)), None, "39"),
        # Python refuses these itself (`condition_refused` at row 38)
        ("top-level-float", lambda text: "1.5\n", FLOAT, "38"),
        ("top-level-lone-surrogate", lambda text: '"\\ud800"\n', SURROGATE, "38"),
        ("layout-float", lambda text: text.replace('"feedback_layout": "scoped"', '"feedback_layout": 1.0'), FLOAT, "38"),
    ):
        add(pin("state-file-" + label, defect), acceptance=human, disk_text=edit, defect=defect, expect=expect)
    # through the operation the CLI runs: slice P3's state read refuses first in Rust
    # (`state_unreadable`, the file named by its relative path); at the CLI that answer names the
    # file by its absolute path, so these are `op` cases
    add("state-file-float-divergence", family="op-next-action", acceptance=human, disk_text=keyed("1.5"),
        defect=FLOAT, expect="39")
    add("state-file-float-complete-divergence", family="op-next-action", phase=f.DONE, disk_text=keyed("1.5"),
        defect=FLOAT, expect="40")
    add("state-file-int-member", family="op-next-action", acceptance=human, disk_text=keyed("1"), expect="39")
    # the item's registry (row 38a's `resolve_own_registry_completion_status`), committed and
    # covered by the plan approval
    for label, lit, defect in (("float", "1.5", FLOAT), ("lone-surrogate", '"\\ud800"', SURROGATE),
                               ("nesting-1001-levels", lists(1000), NESTING), ("nesting-128-levels", lists(127), None)):
        add(pin("registry-" + label, defect), acceptance=human, registry_key=lit, defect=defect, expect="39")
        if defect:
            add(pin("registry-" + label, defect), family="e2e", acceptance=human, registry_key=lit, defect=defect,
                expect="39")
    # the working-tree GATE_POLICY.json (`effective_policy`): row 38e's `gate_mode` at
    # AWAITING_FUNCTIONAL_REVIEW, row 38d's with a pull-request fact at either phase
    for label, text, defect, expect, e2e in (
        ("float", '{"schema_version": 1.0}', FLOAT, "38e", True),
        ("nan", '{"schema_version": 1, "x": NaN}', FLOAT, "38e", False),
        ("exponent", '{"schema_version": 1, "x": 1e3}', FLOAT, "38e", False),
        ("nesting-127-levels", '{"schema_version": 1, "x": %s}' % lists(126), None, "38e", False),
        ("nesting-128-levels", '{"schema_version": 1, "x": %s}' % lists(127), NESTING, "38e", True),
        ("nesting-1001-levels", '{"schema_version": 1, "x": %s}' % lists(1000), NESTING, "38e", True),
        # inside an object Python's digest cannot encode it; a top-level string is hashed as bytes
        ("lone-surrogate", '{"schema_version": 1, "x": "\\ud800"}', SURROGATE, None, False),
        ("lone-surrogate-top-level-string", '"\\ud800"', SURROGATE, "38e", True),
    ):
        add(pin("policy-" + label, defect), files={f.POLICY: text}, defect=defect, expect=expect)
        if e2e:
            add(pin("policy-" + label, defect), family="e2e", files={f.POLICY: text}, defect=defect, expect=expect)
    add("policy-float-pr-query-divergence", files={f.POLICY: '{"schema_version": 1.0}'}, reported={},
        defect=FLOAT, expect="38d")
    add("policy-float-complete-divergence", phase=f.DONE, files={f.POLICY: '{"schema_version": 1.0}'},
        reported={}, defect=FLOAT, expect="38d")
    # a committed version of the file (the virtual floor reads the history; the working tree holds none)
    for family in ("decide", "e2e"):
        add("policy-committed-version-float-divergence", family=family, flow={}, stored={}, defect=FLOAT,
            expect="38h")
        spec = CASES[-1][0]["repo"]
        spec["commits"].append({"message": "policy\n", "files": {f.POLICY: '{"schema_version": 1.0}\n'}})
        spec["deleted"] = [f.POLICY]
    # a committed state blob of an adoption's history (the working-tree state holds no float)
    for family in ("decide", "e2e"):
        add("policy-history-state-float-divergence", family=family, adopted={"schema_version": 1}, flow={},
            stored={}, defect=FLOAT, expect="38h")
        case, files, _ = CASES[-1]
        clean = case["repo"]["unstaged"][f.STATE]
        case["repo"]["commits"] += [{"message": "state edit\n", "files": {f.STATE: f.with_key(clean, "1.5")}},
                                    {"message": "state restore\n", "files": {f.STATE: clean}}]
    # the artifact declarations, committed and covered by the technical approval: the acceptance
    # evaluation's `approval_is_current` (row 38e)
    for label, lit, defect in (("float", "1.5", FLOAT), ("lone-surrogate", '"\\ud800"', SURROGATE),
                               ("nesting-1001-levels", lists(1000), NESTING), ("nesting-128-levels", lists(127), None)):
        add(pin("artifacts-" + label, defect), declarations_key=lit, defect=defect, expect="38e")
        if defect:
            add(pin("artifacts-" + label, defect), family="e2e", declarations_key=lit, defect=defect, expect="38e")

    # a human acceptance that requires an approved pull request: row 38g's `pr_approved_requirements`
    add("artifacts-float-human-pr-divergence", stored={}, acceptance={"human": True, "requires_pr_approved": True},
        declarations_key="1.5", defect=FLOAT, expect="38g")
    # at MILESTONE_COMPLETE, row 38d's `actionable_pr_keys`: a stored fact behind the anchor is
    # positioned through the identity at its head (Python then answers row 40)
    def behind(item, labels):
        f.evidence(item)["pr"].update(head=labels["base"], identity_at_head=None)

    add("artifacts-float-complete-divergence", phase=f.DONE, stored={"checks": "failure"}, transform=behind,
        declarations_key="1.5", defect=FLOAT, expect="40")


SURROGATE_BYTES = b"\xed\xa0\x80"


def fix_round_cases():
    """The bytes form of D-006 (an encoded surrogate in a file read as bytes), the acceptance
    evaluation's other callers, and the item id field at the remedies of rows 38c, 38f, 38g, 38i."""
    spec, _, _ = f.fixture()
    declarations = {c["id"]: c for c in spec["commits"]}["base"]["files"][f.DECLARATIONS]
    enc = f.with_key_bytes(declarations, SURROGATE_BYTES)
    enc_key = f.with_key(declarations, '"@"').encode().replace(b'"x": "@"', b'"' + SURROGATE_BYTES + b'": 1')
    human_pr = {"human": True, "requires_pr_approved": True}
    for family in ("decide", "e2e"):
        add("artifacts-bytes-surrogate-divergence", family=family, files={f.DECLARATIONS: enc},
            defect=SURROGATE, expect="38e")
        add("artifacts-bytes-surrogate-flow-divergence", family=family, files={f.DECLARATIONS: enc}, flow={},
            defect=SURROGATE, expect="38h")
        add("artifacts-bytes-surrogate-flow-stored-divergence", family=family, files={f.DECLARATIONS: enc},
            flow={}, stored={}, defect=SURROGATE, expect="38h")
        add("artifacts-bytes-surrogate-key-divergence", family=family, files={f.DECLARATIONS: enc_key},
            defect=SURROGATE, expect="38e")
        add("artifacts-bytes-surrogate-human-pr-divergence", family=family, files={f.DECLARATIONS: enc},
            stored={}, acceptance=human_pr, defect=SURROGATE, expect="38g")
    add("state-file-bytes-surrogate-divergence", acceptance={"human": True},
        disk_text=lambda text: f.with_key_bytes(text, SURROGATE_BYTES), defect=SURROGATE, expect="39")

    def head_nul(item, labels):
        f.evidence(item)["functional"]["main"]["head"] = "abc\0def"

    # the other callers of the acceptance evaluation, with a refusal (the pins) and with an
    # exception Python's `except Exception` swallows on both sides (the controls)
    for family in ("evaluate-gate", "agr"):
        add("registry-float-divergence", family=family, flow={}, registry_key="1.5", defect=FLOAT)
        add("registry-nesting-1001-levels-divergence", family=family, flow={}, registry_key=lists(1000),
            defect=NESTING)
        add("artifacts-float-divergence", family=family, flow={}, declarations_key="1.5", defect=FLOAT)
        add("artifacts-bytes-surrogate-divergence", family=family, flow={}, files={f.DECLARATIONS: enc},
            defect=SURROGATE)
        add("flow-head-nul", family=family, flow={}, transform=head_nul)
        add("base-commit-nul", family=family, flow={}, changes={"base_commit": "abc\0def"})
        add("registry-missing", family=family, flow={}, changes={"registry_path": "missing.json"})
    add("flow-head-nul", flow={}, transform=head_nul, expect="38e")
    add("base-commit-nul", flow={}, changes={"base_commit": "abc\0def"})
    # the remedies name the state key, not the item's `work_item_id` field
    other = {"work_item_id": "other"}
    add("id-field-other-row-38c", registry="outstanding", registry_item="other", changes=other, expect="38c")
    # with the field another id the technical approval is not current, so the automatic rows 38f
    # and 38g are not reached: these inputs answer 38i
    add("id-field-other-pr-pending", registry="none", flow={}, stored={"checks": "pending"}, changes=other,
        expect="38i")
    add("id-field-other-pr-approval", registry="none", flow={}, stored={}, acceptance={"requires_pr_approved": True},
        changes=other, expect="38i")
    add("id-field-other-row-38g-human", registry="none", stored={}, acceptance=human_pr, changes=other,
        expect="38g")
    add("id-field-other-row-38i", registry="none", flow={"status": "failed"}, changes=other, expect="38i")


def identity_site_cases():
    """The identity site of the acceptance evaluation reached by a refusal `approval_is_current`
    did not raise: the item's `work_item_id` field ("other") differs from its state key ("wi").
    `approval_is_current` reads the field's declarations (clean, the stored approved id computed
    for "other"); a functional record's `identity_at` reads the key's declarations, which hold the
    refusal. Python answers with the approval CURRENT and the flow stale. The CLI never gets here:
    its state validation refuses a field that differs from the key (`state_invalid`)."""
    import tempfile
    from types import SimpleNamespace

    spec, _, labels = f.fixture(registry="none")
    declarations = {c["id"]: c for c in spec["commits"]}["base"]["files"][f.DECLARATIONS]
    other_path = f.fp.artifacts_path_for_work_item("other").as_posix()
    _, state, _ = f.state_for("2.2", f.AFR, "none", "current")
    item = dict(state["work_items"][f.WI], work_item_id="other")
    with tempfile.TemporaryDirectory(prefix="p5f-identity-") as raw:
        root = pathlib.Path(raw)
        home, cwd = root / "home", root / "repo"
        home.mkdir()
        cwd.mkdir()
        (home / "empty-gitconfig").touch()
        env = f.harness.hermetic_env(SimpleNamespace(env={}), home, {"GIT_CEILING_DIRECTORIES": raw})
        f.harness.build_repo("identity", f.harness.parse_repo("identity", spec), cwd, env)
        f.put(cwd, other_path, declarations)
        identity_other = f.gp.identity_at(cwd, "other", item, labels["anchor"])

    def field_other(item, labels):
        item["work_item_id"] = "other"
        item["technical_approval"]["approved_review_content_id"] = identity_other

    for name, key_declarations, defect in (
        ("clean", declarations, None),
        ("float", f.with_key(declarations, "1.5"), FLOAT),
        ("lone-surrogate", f.with_key(declarations, '"\\ud800"'), SURROGATE),
        ("bytes-surrogate", f.with_key_bytes(declarations, SURROGATE_BYTES), SURROGATE),
        ("nesting-1001-levels", f.with_key(declarations, lists(1000)), NESTING),
    ):
        for family in ("decide", "evaluate-gate", "agr"):
            add(pin("identity-site-" + name, defect), family=family, registry="none", flow={},
                transform=field_other, files={other_path: declarations, f.DECLARATIONS: key_declarations},
                defect=defect, expect="38e" if family == "decide" else None)


def over_catch_controls():
    """Exceptions Python's `except Exception` swallows at the three acceptance sites, which the
    port's mark must not catch: `JSONDecodeError`, the integer digit limit's `ValueError`, a
    `UnicodeDecodeError` (it carries an attribute), a UTF-16 file and git errors."""
    spec, _, _ = f.fixture()
    by_id = {c["id"]: c for c in spec["commits"]}
    declarations = by_id["base"]["files"][f.DECLARATIONS]
    registry = by_id["base"]["files"][f.REG]
    big = "1" * 4301

    def head_unknown(item, labels):
        f.evidence(item)["functional"]["main"]["head"] = "f" * 40

    for family in ("decide", "evaluate-gate", "agr"):
        add("control-artifacts-invalid-json", family=family, flow={}, files={f.DECLARATIONS: declarations + "x"})
        add("control-artifacts-int-4301-digits", family=family, flow={},
            files={f.DECLARATIONS: f.with_key(declarations, big)})
        add("control-artifacts-invalid-utf8", family=family, flow={},
            files={f.DECLARATIONS: f.with_key_bytes(declarations, b"\xff")})
        add("control-artifacts-utf16-bom", family=family, flow={},
            files={f.DECLARATIONS: b"\xff\xfe" + declarations.encode("utf-16-le")})
        add("control-flow-head-unknown", family=family, flow={}, transform=head_unknown)
        add("control-base-commit-unknown", family=family, flow={}, changes={"base_commit": "f" * 40})
        add("control-registry-int-4301-digits", family=family, flow={}, registry_key=big)
        add("control-registry-bytes-surrogate", family=family, flow={},
            files={f.REG: f.with_key_bytes(registry, SURROGATE_BYTES)})


def check_recordings(out):
    import json
    from collections import Counter

    matched, wrong = Counter(), []
    for case, _, expected in CASES:
        if expected is None:
            continue
        path = out / case["id"] / "expected/stdout"
        text = path.read_text()
        body = json.loads(text if case["kind"] == "cli" else text.split("\n", 1)[1])
        decision = body.get("result") or body.get("decision") or body
        if decision.get("row") != expected:
            wrong.append((case["id"], expected, decision.get("row"), decision.get("reason")))
        matched[expected] += 1
    assert not wrong, "\n".join(map(repr, wrong))
    print("asserted rows:", dict(sorted(matched.items())))


def generate(out, check=False):
    for group in (matrix, checklist_cases, review_cases, registry_cases, acceptance_cases,
                  policy_source_cases, malformed_evidence_cases, end_to_end, divergence_cases,
                  fix_round_cases, identity_site_cases, over_catch_controls):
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
