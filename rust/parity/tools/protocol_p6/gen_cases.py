#!/usr/bin/env python3
"""Generate the full P6 corpus into a fresh output directory."""

import argparse
from copy import deepcopy
import importlib.util
from itertools import product
import json
from types import SimpleNamespace
from pathlib import Path
import tempfile

from common import (
    BASE, CONFIG, IDENTITY, LOCK, PENDING, PUBLISHED, REJECTED, REPO_FIXTURE, STATE, VERSIONS,
    config, decision, dumps, gp, harness, in_directory, item, pending_rows, protocol, put, slug, state, ws,
)

PREFIX = "protocol-p6-"
SHIM = ["{RUST_TARGET}/workflow-core-parity-shim"]
CLI = ["{RUST_TARGET}/workflow-core-protocol-cli"]
FUNCS = {
    "read-decision": ("parity_wrappers.p6_read_decision", "read_decision"),
    "validate": ("parity_wrappers.p6_validate_decision", "validate_decision"),
    "proof": ("workflow_protocol._same_phase_proof", "_same_phase_proof"),
    "result": ("workflow_protocol._reconcile_result", "_reconcile_result"),
    "reconcile": ("parity_wrappers.p6_reconcile", "reconcile"),
    "op": ("parity_wrappers.p6_op_reconcile", "op_reconcile"),
    "classify": ("parity_wrappers.p6_classify", "_reconcile_classify"),
}
MISSING = object()


def write(out, family, label, args, kwargs=None, *, files=None, repo=None, chmod=None, internal=False,
          defect=None):
    cid = PREFIX + family + "-" + label
    root = out / cid
    root.mkdir()
    spec = {"id": cid, "description": label, "cwd_tree": bool(files)}
    if family == "cli":
        spec.update(kind="cli", argv={
            "python": ["{PYTHON}", "{WF}/scripts/workflow_protocol.py", *args],
            "rust": [*CLI, *args],
        }, normalize=[{"name": "workflow-release", "where": "stdout:$.workflow_release"}])
        if internal:
            spec["normalize"].append({"name": "py-runtime-exception", "where": "stderr"})
            spec["runtime_exception_note"] = "D-005 traceback frames vary across runtimes"
    else:
        py, rs = FUNCS[family]
        spec.update(kind="function", function={"python": py, "rust_op": "protocol." + rs, "rust_shim": SHIM},
                    args=args, kwargs=kwargs or {})
    if repo is not None:
        spec["repo"] = repo
    if chmod:
        spec["chmod"] = chmod
    if defect:
        spec["defect"] = defect
    (root / "case.json").write_text(dumps(spec), encoding="utf-8")
    for rel, content in (files or {}).items():
        put(root / "input", rel, content)


def near(value):
    yield from (("missing", MISSING), ("null", None), ("empty", ""), ("true", True), ("false", False),
                ("zero", 0), ("int", 1), ("big", 10 ** 30), ("list", [value]), ("dict", {"value": value}))
    if isinstance(value, str):
        if value.lower() != value:
            yield "lower", value.lower()
        if value.upper() != value:
            yield "upper", value.upper()
        yield "leading-space", " " + value
        yield "trailing-space", value + " "
        yield "newline", value + "\n"
        yield "lookalike", "".join(chr(ord(c) + 0xFEE0) if 33 <= ord(c) <= 126 else c for c in value)
        yield "prefix", value[:-1]
        yield "suffix", value + "x"


def change(data, path, value):
    out = deepcopy(data)
    parent = out
    for part in path[:-1]:
        parent = parent[part]
    if value is MISSING:
        parent.pop(path[-1], None)
    else:
        parent[path[-1]] = value
    return out


def validation(out):
    normal, start = decision(), decision("1")
    add = lambda label, d: write(out, "validate", label, [d])
    for name, value in (("normal", normal), ("start", start), ("decision-null", None),
                        ("decision-list", []), ("decision-int", 1), ("decision-str", "wi"),
                        ("decision-true", True), ("decision-dict", {})):
        add(name, value)
    for name in ("gate", "human_gate", "external_gate", "blocked", "complete", "validation"):
        add("disposition-" + slug(name), dict(normal, disposition=name))
    for label, id_ in (("missing", {}), ("gate", {"id": "plan.approve"}), ("unknown", {"id": "x"})):
        add("action-id-" + label, dict(normal, action=id_))
    for label, ids in (("sorted", ["a", "z", "é"]), ("unsorted", ["z", "a"]),
                       ("duplicate", ["a", "a"]), ("embedded-int", ["a", 1]),
                       ("embedded-true", [True]), ("embedded-list", [[]]),
                       ("empty-string", [""]), ("case-space-newline", ["A", "a ", "a\n"])):
        add("start-work-item-ids-" + label, dict(start, snapshot={"work_item_ids": ids}))
    add("start-validation", dict(start, disposition="validation"))
    for name, raw in (("truncated", IDENTITY[:-1]), ("non-hex", "x" + IDENTITY[1:]),
                      ("one-upper", IDENTITY[:1].upper() + IDENTITY[1:]), ("hex-zero", "0" * 64)):
        add("basis-state-identity-" + name, change(normal, ["basis", "state_identity"], raw))
    for label, src, version in (("unknown", "UNKNOWN", "2.2"), ("different-known", "IMPLEMENTING", "2.2"),
                                 ("known-wrong-version", "PLANNING", "1")):
        d = change(normal, ["basis", "phase"], src)
        d["snapshot"].update(phase=src, governing_workflow_version=version)
        add("emission-" + label, d)

    for name, original in (("item", normal), ("start", start)):
        fields = {
            ("disposition",), ("action",), ("action", "id"), ("snapshot",), ("row",), ("basis",),
            ("action", "arguments"), ("action", "invocation"), ("action", "allowed_results"),
            ("action", "worker"), ("action", "worker", "role"), ("action", "worker", "fresh_session"),
            ("action", "worker", "independent_of"), ("action", "worker", "user_only"),
        }
        if name == "start":
            fields.add(("snapshot", "work_item_ids"))
        else:
            fields.update((group, key) for group in ("basis", "snapshot") for key in original[group])
            fields.update((("action", "arguments", "work_item_id"), ("reason",), ("satisfied_by",),
                           ("alternatives",), ("policy",)))
        for path in sorted(fields):
            value = original
            for key in path:
                value = value.get(key)
            for tag, miss in near(value):
                add("-".join((name, *(slug(p) for p in path), tag)), change(original, path, miss))
        add(name + "-action-extra-key", dict(original, action=dict(original["action"], extra=True)))
        add(name + "-arguments-extra-key", change(original, ["action", "arguments", "opaque"], {"x": [0, False]}))
        add(name + "-worker-extra-key", change(original, ["action", "worker", "opaque"], None))

    for row in protocol.CATALOGUE:
        if row.no_item or row.disposition not in ("automatic", "validation"):
            continue
        for phase, version in sorted(row.pairs):
            d = decision(row.row_id, phase, version)
            label = f"emission-row-{row.row_id}-{slug(phase)}-{slug(version)}"
            add(label, d)
        phase, version = sorted(row.pairs)[0]
        d = decision(row.row_id, phase, version)
        add(f"emission-row-{row.row_id}-opposite-disposition",
            dict(d, disposition="automatic" if row.disposition == "validation" else "validation"))
        add(f"emission-row-{row.row_id}-omitted-row", change(d, ["row"], MISSING))
    add("row-wrong-action", dict(normal, row="8"))
    add("row-wrong-pair", dict(decision("8", "REVISING_PLAN"), row="17"))
    add("row-wrong-disposition", dict(decision("14a", "AWAITING_PLAN_APPROVAL"), row="14b"))
    for tag, val in (("int-equals-true", 1), ("zero-equals-false", 0)):
        field = "fresh_session" if val == 1 else "user_only"
        add("worker-" + tag, change(normal, ["action", "worker", field], val))
    add("arguments-work-item-first-extra", change(normal, ["action", "arguments"],
                                                {"anything": {"n": 0}, "work_item_id": "wi"}))
    add("arguments-work-item-last-extra", change(normal, ["action", "arguments"],
                                               {"work_item_id": "wi", "anything": {"n": 0}}))


def reads(out):
    text = dumps(decision())
    root = {"d.json": text}
    for label, path, files, chmod in (
        ("raw", "d.json", root, None),
        ("relative-normalized", "./sub//.././d.json", root | {"sub/keep": "keep"}, None),
        ("relative-file-trailing-slash", "d.json/", root, None),
        ("missing", "./missing.json", root, None),
        ("empty-path", "", {}, None),
        ("nul-path", "d\0.json", root, None),
        ("directory", "dir", {"dir/keep": "keep"}, None),
        ("parent-file", "d.json/child", root, None),
        ("permission", "d.json", root, {"d.json": "0o000"}),
        ("symlink", "link", root | {"link": ("d.json",)}, None),
        ("symlink-dangling", "link", {"link": ("missing",)}, None),
        ("symlink-loop", "link", {"link": ("link",)}, None),
        ("multibyte-path", "決定.json", {"決定.json": text}, None),
        ("quote-path", "it's.json", {}, None),
    ):
        write(out, "read-decision", label, [path], files=files, chmod=chmod)
    newline_path = "d\n.json"
    write(out, "read-decision", "newline-path", [newline_path], {
        "setup_entries": [{"path_hex": newline_path.encode("utf-8").hex(), "content": text}],
    })
    for tag, miss in near("d.json"):
        if tag != "missing":
            write(out, "read-decision", "path-" + tag, [miss], files=root)
    payloads = {
        "empty": b"", "space": " \r\n\t", "utf8-bom": b"\xef\xbb\xbf{}",
        "utf8-invalid-byte": b'{"a":"\xff"}', "utf8-truncated": b'{"a":"\xe2\x82',
        "utf16-le": "{}".encode("utf-16"), "crlf-malformed": "{\r\n   \r\n 'a': 1\r\n}",
        "cr-malformed": "{\r an}", "crlf-valid": text.replace("\n", "\r\n"),
        "int-digit-limit": '{"a": ' + "1" * 4301 + "}", "trailing-data": "{}{}",
        "trailing-comma": '{"a": 1,}', "duplicate": '{"a": 1, "a": 2}', "control": '{"a": "\n"}',
        "multibyte-error-column": '{"雪": 1, bad}', "top-dict": "{}", "top-list": "[]",
        "top-null": "null", "top-int": "1", "top-true": "true", "top-str": '"text"',
        "envelope": dumps({"operation": "next-action", "ok": True, "result": decision()}),
        "envelope-ok-false": dumps({"operation": "next-action", "ok": False, "result": decision()}),
        "envelope-no-result": dumps({"operation": "next-action", "error": {"code": "refused"}}),
        "envelope-result-list": dumps({"operation": "next-action", "result": []}),
        "envelope-result-null": dumps({"operation": "next-action", "result": None}),
        "envelope-result-int": dumps({"operation": "next-action", "result": 1}),
        "envelope-result-true": dumps({"operation": "next-action", "result": True}),
        "envelope-result-empty": dumps({"operation": "next-action", "result": ""}),
        "envelope-result-dict": dumps({"operation": "next-action", "result": {}}),
    }
    for tag, miss in near("next-action"):
        envelope = {"result": decision()}
        if miss is not MISSING:
            envelope["operation"] = miss
        payloads["envelope-operation-" + tag] = dumps(envelope)
    for label, payload in payloads.items():
        write(out, "read-decision", label, ["d.json"], files={"d.json": payload})
    divergences(out)


def divergences(out):
    """The inherited JSON domain: Python reads each document, the Rust reader refuses it as
    `invalid_request`. Each case names its defect id and has an `expected-rust/` recording."""
    def nested(opening, closing, levels, leaf="0"):
        return opening * levels + leaf + closing * levels

    for label, payload, defect in (
        ("float", '{"x":1.5}', "DIV-FLOAT"),
        ("infinity", "[Infinity]", "DIV-FLOAT"),
        ("lone-surrogate", '{"x":"\\ud800"}', "DIV-LONE-SURROGATE"),
        ("nesting-list-1001-levels", nested("[", "]", 1001), "DIV-NESTING"),
        ("nesting-object-3000-levels", nested('{"x":', "}", 3000), "DIV-NESTING"),
    ):
        write(out, "read-decision", label + "-divergence", ["d.json"], files={"d.json": payload}, defect=defect)
    # At 200,000 levels Python's answer depends on the stack size of the process (RecursionError
    # with 8 MiB, the object refusal with 32 MiB), so a Rust unit test pins that depth instead.
    # A well-formed decision keeps opaque keys, so Python reconciles what the Rust reader refuses.
    tree = {STATE: dumps(state(wi=item()))}
    for label, extra, defect in (
        ("float", "1.5", "DIV-FLOAT"),
        ("lone-surrogate", '"\\ud800"', "DIV-LONE-SURROGATE"),
        ("nesting-object-3000-levels", nested('{"x":', "}", 3000), "DIV-NESTING"),
    ):
        text = dumps(decision()).rstrip("\n")[:-1].rstrip() + ',\n  "opaque": ' + extra + "\n}\n"
        assert json.loads(text).keys() == decision().keys() | {"opaque"}
        write(out, "op", "decision-opaque-" + label + "-divergence", [".", "d.json"],
              files=tree | {"d.json": text}, defect=defect)


def proofs(out):
    def add(label, proof, snap=None, wi=None, completed=None, *, raw=MISSING):
        write(out, "proof", label, [proof, {"snapshot": snap or {}} if raw is MISSING else raw,
                                    wi or {}, [] if completed is None else completed])
    add("no-proof", None)
    add("snapshot-missing-before-proof", None, raw={})
    add("snapshot-int-before-proof", "checkpoint_completed", raw=1)
    add("checkpoint-ignores-snapshot-type", "checkpoint_completed", raw={"snapshot": []})
    for tag, miss in near("plan_revision_advanced"):
        if miss is not MISSING:
            add("proof-id-" + tag, miss, {"plan_revision": 1}, item(version="1", plan_revision=2))
    values = (("null", None), ("zero", 0), ("one", 1), ("two", 2), ("negative", -1), ("big", 10 ** 30),
              ("true", True), ("false", False), ("str", "2"), ("str-other", "10"),
              ("empty", ""), ("list", [1]), ("dict", {"x": 1}), ("empty-list", []), ("empty-dict", {}))
    for (before_tag, before), (after_tag, after) in product(values, repeat=2):
        add(f"plan-before-{before_tag}-after-{after_tag}", "plan_revision_advanced",
            {"plan_revision": before}, item(version="1", plan_revision=after))
        add(f"implementation-before-{before_tag}-after-{after_tag}", "implementation_revision_advanced",
            {"implementation_revision": before}, {"implementation_revision": after})
    for tag, miss in near("1"):
        if miss is not MISSING:
            add("plan-version-" + tag, "plan_revision_advanced", {"plan_revision": 1},
                item(version=miss, plan_revision=2))
    for tag, last in (("hit", "C1"), ("lower", "c1"), ("space", "C1 "), ("newline", "C1\n"),
                      ("null", None), ("list", ["C1"]), ("int", 1), ("true", True), ("empty", "")):
        for observed in ([], ["C1"], ["C2", "C1"], ["C2"]):
            observed_tag = "-".join(x.lower() for x in observed) or "empty"
            add(f"checkpoint-last-{tag}-completed-{observed_tag}", "checkpoint_completed",
                wi={"last_completed_checkpoint_id": last}, completed=observed)
    add("implementation-both-missing", "implementation_revision_advanced")
    add("implementation-before-missing", "implementation_revision_advanced", wi={"implementation_revision": 1})
    add("implementation-after-missing", "implementation_revision_advanced", {"implementation_revision": -1})


def result_and_classifier(out):
    for class_ in ("no_progress", "progress", "gate_reached", "invalid"):
        write(out, "result", slug(class_), [class_],
              dict(source={"phase": None, "state_identity": IDENTITY},
                   target={"phase": "PLANNING", "state_identity": "0" * 64},
                   evidence={"completed_checkpoints": ["C1"], "started_checkpoints": ["C2"], "recorded_stage": None},
                   invalid_reasons=[{"code": "invalid", "text": "text"}] if class_ == "invalid" else [],
                   result_basis={"state_identity": "0" * 64}, next_result={"row": "7"}))
    d = decision()
    for disposition, progress, allowed in product(
        ("automatic", "human_gate", "external_gate", "blocked", "validation", "HUMAN_GATE", "external_gate\n", "", None),
        (True, False), (protocol.EDGES["plan.author"]["allowed_results"], ["progress"], [])
    ):
        label = slug('null' if disposition is None else disposition) or 'empty'
        label = label.replace("\n", "-newline")
        if disposition == "HUMAN_GATE":
            label += "-upper"
        write(out, "classify", f"{label}-proof-{str(progress).lower()}-allowed-{len(allowed)}",
              [".", d], dict(action_id="plan.author", allowed=allowed, disposition=disposition,
                             progress=progress, reasons=[]), files={STATE: dumps(state(wi=item()))})
    write(out, "classify", "invalid-before-gate-and-proof", [".", decision(phase="AMENDING_PLAN")],
          dict(action_id="plan.author", allowed=[], disposition="human_gate", progress=True,
               reasons=[{"code": "illegal_edge", "text": "plan.author has no legal edge AMENDING_PLAN -> PLANNING at '2.2'"}]),
          files={STATE: dumps(state(wi=item()))})


def reconcile_cases(out):
    normal, start = decision(), decision("1")

    def add(label, d=normal, st=None, *, wid=None, files=None, repo=None, root="."):
        files = {} if files is None else dict(files)
        if st is not None:
            files[(root + "/" if root != "." else "") + STATE] = dumps(st)
        write(out, "reconcile", label, [root, d], dict(work_item_id=wid), files=files, repo=repo)

    planning = state(wi=item())
    for i, gov in enumerate(VERSIONS):
        for phase in ("PLANNING", "AMENDING_PLAN"):
            add(f"plan-start-new-{slug(phase)}-{i}", start, state(wi=item(phase, gov)))
    for version in VERSIONS:
        add("plan-start-empty-" + slug(version), start, state(None), files={CONFIG: config(version)}, repo=REPO_FIXTURE)
    old = item("MILESTONE_COMPLETE", work_item_id="old")
    add("plan-start-existing-terminal", decision("1") | {"snapshot": {"work_item_ids": ["old"]}},
        state(None, old=old), files={CONFIG: config()}, repo=REPO_FIXTURE)
    add("plan-start-new-over-old", decision("1") | {"snapshot": {"work_item_ids": ["old"]}},
        state(wi=item(), old=old), wid="ignored")
    add("plan-start-single-inactive", start, state(None, old=old))
    add("plan-start-multiple-sorted", start, state(wi=item(), old=old))
    add("plan-start-old-active", decision("1") | {"snapshot": {"work_item_ids": ["wi"]}}, planning)
    add("plan-start-new-active-different", decision("1") | {"snapshot": {"work_item_ids": ["wi"]}},
        state(wi=item(), old=old))
    add("same-phase-changed-identity", normal, planning)
    old_basis = normal["basis"] | {"state_identity": protocol.state_identity("wi", planning)}
    add("same-phase-identical-identity", normal | {"basis": old_basis}, planning, repo=REPO_FIXTURE)
    add("same-phase-different-active", normal, state("other", wi=item(), other=item(work_item_id="other")))
    add("same-phase-no-active", normal, state(None, wi=item()))
    add("same-phase-subdir", normal, planning, root="sub")
    add("same-phase-valid-but-unused-config", normal, planning, files={CONFIG: "{}"})
    add("same-phase-lock-existing", normal, planning, files={LOCK: "read only\n"})
    add("unknown-item", decision(wid="nobody"), planning)
    add("unknown-item-after-state-validation", decision(wid="nobody"), {"schema_version": "wrong"})
    add("invalid-decision-before-state", dict(normal, disposition="external_gate"))
    add("wrong-work-item-before-state", normal, wid="another")
    for tag, val in [("match", "wi"), *near("wi")]:
        if val is not MISSING:
            add("work-item-" + tag, normal, planning, wid=val)
    add("state-missing")
    add("state-bad-schema", normal, {"schema_version": 999})
    add("state-bad-phase", normal, state(wi=item("PLANNING ")))
    add("state-phase-list", normal, state(wi=item([])))
    add("state-work-items-list", normal, {"schema_version": ws.SCHEMA_VERSION, "work_items": []})
    add("state-work-items-missing", start, {"schema_version": ws.SCHEMA_VERSION}, files={CONFIG: config()}, repo=REPO_FIXTURE)
    for path, label in ((STATE, "state"), (CONFIG, "config")):
        for tag, data in (("list", "[]"), ("null", "null"), ("invalid-json", "{bad"), ("utf8", b"\xff")):
            files = {path: data}
            if path == CONFIG:
                files[STATE] = dumps(planning)
            add(f"{label}-{tag}", files=files)
    add("lock-symlink", normal, planning, files={LOCK: ("missing",)})
    add("unsupported-version-next-refusal", normal, state(wi=item(version="9.9")))
    add("unsupported-version-list-next-refusal", normal, state(wi=item(version=["2.2"])))
    add("next-configuration-git-refusal", start, state(None))
    add("started-checkpoint", normal, state(wi=item(checkpoints={"C1": {"status": "IN_PROGRESS"}})))
    add("started-checkpoint-already-present", change(normal, ["basis", "checkpoints", "C1"], "IN_PROGRESS"),
        state(wi=item(checkpoints={"C1": {"status": "IN_PROGRESS"}})))
    add("proof-implementation-advanced", decision("36", "APPLYING_REVIEW_FEEDBACK"),
        state(wi=item("APPLYING_REVIEW_FEEDBACK", implementation_revision=2)), files=REJECTED)
    add("proof-implementation-unchanged", decision("36", "APPLYING_REVIEW_FEEDBACK"),
        state(wi=item("APPLYING_REVIEW_FEEDBACK", implementation_revision=1)), files=REJECTED)
    add("proof-implementation-type-error", decision("36", "APPLYING_REVIEW_FEEDBACK"),
        state(wi=item("APPLYING_REVIEW_FEEDBACK", implementation_revision="2")), files=REJECTED)
    add("bundle-rejected-nonplan", normal, state(wi=item("AWAITING_LOCAL_IMPLEMENTATION_REVIEW")), files=REJECTED)
    # read_text of the marker raises UnicodeDecodeError, which is not a BundleRejectedError. At
    # the version 1 pair row 4 is the next decision, which does not read the marker again.
    for tag, version in (("", "2.2"), ("-next-row-4", "1")):
        add("bundle-marker-not-utf8" + tag, normal, state(wi=item("AWAITING_LOCAL_IMPLEMENTATION_REVIEW", version)),
            files={".ai-review/wi/REJECTED": b"\xff"})
    # The publication check reads MANIFEST.md; UnicodeDecodeError is not a Workflow exception.
    add("publication-manifest-not-utf8", normal, state(wi=item("AWAITING_LOCAL_PLAN_REVIEW")),
        files={".ai-review/wi/current/MANIFEST.md": b"\xff"})
    add("recorded-stage-unchanged", decision("12", "AWAITING_LOCAL_PLAN_REVIEW"),
        state(wi=item("AWAITING_LOCAL_PLAN_REVIEW")), files=REJECTED)
    for row, source, target in (
        ("12", "AWAITING_LOCAL_PLAN_REVIEW", "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW"),
        ("13", "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW", "AWAITING_PLAN_APPROVAL"),
        ("26", "AWAITING_LOCAL_IMPLEMENTATION_REVIEW", "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW"),
        ("27", "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW", "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW"),
    ):
        add("recorded-stage-row-" + row, decision(row, source), state(wi=item(target)), files=REJECTED)
    add("publication-refused", normal, state(wi=item("AWAITING_LOCAL_PLAN_REVIEW", plan_review_binding=PUBLISHED)))
    add("publication-legacy-unverified", normal, state(wi=item("AWAITING_LOCAL_PLAN_REVIEW")), files=REJECTED)
    add("all-reasons-ordered", normal,
        state(wi=item("AWAITING_PLAN_APPROVAL", checkpoints={"C1": {"status": "COMPLETE"}})), files=REJECTED)
    add("validation-input", decision("14a", "AWAITING_PLAN_APPROVAL"),
        state(wi=item("AWAITING_PLAN_APPROVAL", plan_review_binding=PUBLISHED)))
    add("validation-input-wrong-disposition", decision("14a", "AWAITING_PLAN_APPROVAL") | {"disposition": "automatic"})

    # Probe current real row chains, including guard 6. Every successful extension is emitted under
    # a stable id when a previously pending chain becomes runnable. Marker and clean variants are
    # both kept so a row landing does not remove a guard-path case.
    with tempfile.TemporaryDirectory(prefix="p6-pairs-") as tmp:
        root = Path(tmp)
        for marker in (False, True):
            if marker:
                for rel, content in REJECTED.items():
                    put(root, rel, content)
            for phase, version in product(sorted(ws.KNOWN_PHASES), VERSIONS):
                st = state(wi=item(phase, version))
                put(root, STATE, dumps(st))
                gp.clear_caches()
                with in_directory(root), pending_rows():
                    try:
                        protocol.decide(Path("."), st, "wi")
                    except NotImplementedError as e:
                        if "is not ported (step 6, slice" not in str(e):
                            raise
                        continue
                    except Exception:
                        # Some landed rows require richer fixtures. A refusal here still has a
                        # parity case when reconcile reaches it on this structurally valid state.
                        pass
                tag = "marker" if marker else "clean"
                add(f"pair-{slug(phase)}-{slug(version)}-{tag}", normal, st, files=REJECTED if marker else None)
                for row in protocol.CATALOGUE:
                    if row.action_id not in protocol.EDGES or row.no_item or not row.covers(phase, version):
                        continue
                    add(f"pair-{slug(phase)}-{slug(version)}-{tag}-same-row-{row.row_id}",
                        decision(row.row_id, phase, version), st, files=REJECTED if marker else None)

    checkpoints(out, add)


def checkpoints(out, add):
    def trailer(label, checkpoint="C1", wid="wi", claimed=True):
        committed = state(wi=item(checkpoints={checkpoint: {"status": "COMPLETE"}} if claimed else {}))
        return {"id": label, "message": f"{label}\n\nWorkflow-Checkpoint: {checkpoint}\nWorkflow-Work-Item: {wid}\n",
                "files": {STATE: dumps(committed), "proof.txt": label + "\n"}}

    old, new = trailer("old"), trailer("new")
    start = {"id": "start", "message": "start\n", "files": {"start.txt": "started\n"}}
    for label, tail, start_ref, prior in (
        ("single-trailer", [new], "base", {}),
        ("single-without-committed-completion", [trailer("new", claimed=False)], "base", {}),
        ("no-trailer", [start], "base", {}),
        ("wrong-work-item", [trailer("new", wid="other")], "base", {}),
        ("wrong-checkpoint", [trailer("new", checkpoint="C2")], "base", {}),
        ("equal-start", [new], "new", {}),
        ("revalidated", [old, start, new], "start", {}),
        ("reopened-with-old-trailer", [old, start], "start", {}),
        ("two-genuine-candidates", [old, new], "base", {}),
        ("two-unclaimed-candidates", [trailer("old", claimed=False), trailer("new", claimed=False)], "base", {}),
        ("already-complete-no-trailer", [start], "base", {"C1": "COMPLETE"}),
        ("before-object-is-not-status", [new], "base", {"C1": {"status": "COMPLETE"}}),
        ("before-newline-is-not-status", [new], "base", {"C1": "COMPLETE\n"}),
    ):
        fixture = {"commits": [BASE, *tail]}
        st = state(wi=item(base_commit="{{sha:base}}", checkpoints={
            "C1": {"status": "COMPLETE", "start_commit": "{{sha:" + start_ref + "}}"},
            "C2": {"status": "IN_PROGRESS"},
        }))
        with tempfile.TemporaryDirectory(prefix="p6-git-") as tmp:
            root = Path(tmp)
            env = harness.hermetic_env(SimpleNamespace(env={}), root)
            labels = harness.sha_labels(harness.build_repo(label, harness.parse_repo(label, fixture), root, env))
        st = harness.substitute_shas(st, labels)
        fixture = dict(fixture, unstaged={STATE: dumps(st)})
        add("checkpoint-" + label, change(decision(), ["basis", "checkpoints"], prior), repo=fixture)
    # The tie-break between two candidates reads each commit's own state. A document json.loads
    # refuses or a shape `.get` fails on raises an exception that is not a check refusal.
    for label, committed in (("malformed-json", "{bad"), ("work-items-list", '{"work_items": []}'),
                             ("work-item-null", '{"work_items": {"wi": null}}')):
        older = dict(old, files=old["files"] | {STATE: committed})
        st = state(wi=item(base_commit="HEAD~2", checkpoints={"C1": {"status": "COMPLETE"}}))
        add("checkpoint-committed-state-" + label, repo={"commits": [BASE, older, new], "unstaged": {STATE: dumps(st)}})
    multi = [trailer("one", "C1"), trailer("two", "C2")]
    st = state(wi=item(base_commit="HEAD~2", checkpoints={"C2": {"status": "COMPLETE"}, "C1": {"status": "COMPLETE"},
                                                         "C3": {"status": "IN_PROGRESS"}}))
    add("checkpoint-sorted-multiple", repo={"commits": [BASE, *multi], "unstaged": {STATE: dumps(st)}})
    add("checkpoint-malformed-base", st=state(wi=item(base_commit=["x"], checkpoints={"C1": {"status": "COMPLETE"}})),
        repo=REPO_FIXTURE)
    missing_base = item(checkpoints={"C1": {"status": "COMPLETE"}})
    del missing_base["base_commit"]
    add("checkpoint-base-missing", st=state(wi=missing_base))
    add("checkpoint-only-new", change(decision(), ["basis", "checkpoints", "C0"], "COMPLETE"),
        repo={"commits": [BASE, new], "unstaged": {STATE: dumps(state(wi=item(
            base_commit="HEAD~1", checkpoints={"C0": {"status": "COMPLETE"}, "C1": {"status": "COMPLETE"}})))}})


def _fixture(name):
    """The `fixture.py` of slice P5c or P5e, loaded under a name of its own (both are `fixture`)."""
    path = Path(__file__).resolve().parent.parent / name / "fixture.py"
    spec = importlib.util.spec_from_file_location(name + "_fixture", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def gates_and_wiring(out):
    """The classifier's wiring through `reconcile`, on the landed rows of slices P5c and P5e: the
    next decision's disposition (a gate row), the action's allowed results and the same-phase proof
    of the newly completed checkpoints. Each case runs as a function case and as a CLI case, and the
    generator holds the frozen Python's answer to the class and next row it is for."""
    C, E = _fixture("protocol_p5c"), _fixture("protocol_p5e")
    plan_local, plan_manual, plan_approval = (
        "AWAITING_LOCAL_PLAN_REVIEW", "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW", "AWAITING_PLAN_APPROVAL")
    impl_local, impl_manual, impl_external = E.LOCAL_PHASE, E.MANUAL_PHASE, E.EXTERNAL_PHASE

    def block(module, fb, rcid):
        def mutate(root, state, ids):
            text = module.verdict("BLOCK", rcid=ids[rcid], bundle=ids["B"], base=ids["base"], role=module.LOCAL)
            (module._write if module is C else module.write)(root, fb, text)
        return mutate

    plan_block = block(C, f".ai-review/{C.WI}/feedback/REVIEW_FEEDBACK.md", "P")
    impl_block = block(E, E.FB, "I")

    def plan(phase, **kw):
        return lambda: C.plan_item(phase, **kw)

    def impl(phase, version="2.2", **kw):
        return lambda: E.item(phase, version, **kw)

    def checkpoint_progress(last):
        """C1 newly COMPLETE, proven by its trailer commit, and C2 newly IN_PROGRESS."""
        def mutate(root, state, ids):
            state = deepcopy(state)
            entry = state["work_items"][E.WI]
            entry["checkpoints"] = {"C1": {"status": "COMPLETE"}}
            E.write(root, E.STATE, E.dumps(state))
            E.write(root, "c1.txt", "checkpoint C1\n")
            E.commit(root, ids, f"checkpoint C1\n\nWorkflow-Checkpoint: C1\nWorkflow-Work-Item: {E.WI}", E.STATE, "c1.txt")
            entry["checkpoints"] = {"C1": {"status": "COMPLETE"}, "C2": {"status": "IN_PROGRESS"}}
            entry["last_completed_checkpoint_id"] = last
            return state
        return mutate

    def runs(label, built, d, expect, next_row, *, recorded=None):
        spec, _state, _ids = built()
        got = C.run_in(spec, lambda: protocol.reconcile(Path("."), d))
        assert got["class"] == expect and next_row in (None, got["next"]["row"]), (label, got["class"], got["next"])
        assert got["evidence"]["recorded_stage"] == recorded, (label, got["evidence"])
        if expect == "invalid":
            assert [r["code"] for r in got["invalid_reasons"]] == ["illegal_edge"], (label, got["invalid_reasons"])
        write(out, "reconcile", label, [".", d], dict(work_item_id=None), repo=spec)
        write(out, "cli", label, ["reconcile", "--decision", "d.json"], files={"d.json": dumps(d)}, repo=spec)

    stages = protocol._RECORDED_STAGES
    targets = (
        # (gate row, same-phase decision and target, phase-change decision and target)
        ("11", ("12", plan_local, plan(plan_local, mutate=plan_block)),
               ("12", plan_local, plan(plan_manual, mutate=plan_block))),
        ("14", ("13", plan_manual, plan(plan_manual)), ("12", plan_local, plan(plan_manual))),
        ("15", ("14a", plan_approval, plan(plan_approval)), ("13", plan_manual, plan(plan_approval))),
        ("25", ("26", impl_local, impl(impl_local, mutate=impl_block)),
               ("26", impl_local, impl(impl_manual, mutate=impl_block))),
        ("28", ("27", impl_manual, impl(impl_manual)), ("26", impl_local, impl(impl_manual))),
        ("29", ("28a", impl_external, impl(impl_external)), ("27", impl_manual, impl(impl_external))),
    )
    for gate, (same_row, same_phase, same_target), (change_row, change_phase, change_target) in targets:
        runs(f"gate-row-{gate}-same-phase", same_target, decision(same_row, same_phase), "gate_reached", gate)
        action = protocol.ROWS_BY_ID[change_row].action_id
        runs(f"gate-row-{gate}-phase-change", change_target, decision(change_row, change_phase), "gate_reached",
             gate, recorded=stages.get(action))
        # implementation.checkpoint at IMPLEMENTING has no edge to the target: the earlier invalid
        # reason wins. It allows progress and no_progress only, and no row at the targets of its
        # edges (IMPLEMENTING, SELF_REVIEWING_IMPLEMENTATION) is a gate, so a gate after it (row 25
        # here) is always an illegal edge first and never `result_not_allowed`.
        runs(f"gate-row-{gate}-after-illegal-edge", same_target, decision("23", "IMPLEMENTING"), "invalid", gate)
    # A bound two-stage publication with a phase change, the next decision automatic: progress.
    runs("recorded-stage-plan-progress", plan(plan_approval, policy="default"),
         decision("13", plan_manual), "progress", "14a", recorded=stages["plan.record_external"])
    runs("recorded-stage-implementation-progress", impl(impl_external, policy="default"),
         decision("27", impl_manual), "progress", "28a", recorded=stages["implementation.record_external"])
    # Row 23 on the same phase: the proof is of the newly completed checkpoint, not the started one.
    for version in ("2.1", "2.2"):
        for last, expect in (("C1", "progress"), ("C2", "no_progress")):
            built = impl("IMPLEMENTING", version, checkpoints=E.CHECKPOINTS, mutate=checkpoint_progress(last))
            runs(f"checkpoint-row-23-{slug(version)}-last-{last.lower()}", built,
                 decision("23", "IMPLEMENTING", version), expect, None)


def cli_and_op(out):
    normal = decision()
    tree = {STATE: dumps(state(wi=item())), "d.json": dumps(normal)}
    for label, args, files, internal in (
        ("raw", ["reconcile", "--decision", "d.json"], tree, False),
        ("envelope-repeat", ["reconcile", "--dec", "wrong", "--decision", "wrapped.json", "--work", "wrong", "--work-item", "wi"],
         tree | {"wrapped.json": dumps({"operation": "next-action", "result": normal})}, False),
        ("cwd-relative", ["--repo-root", "sub", "reconcile", "--decision", "d.json"],
         {"sub/" + STATE: tree[STATE], "d.json": tree["d.json"]}, False),
        ("invalid-result", ["reconcile", "--decision", "d.json"],
         tree | {STATE: dumps(state(wi=item("LEGACY_READY")))}, False),
        ("invalid-request", ["reconcile", "--decision", "missing"], tree, False),
        ("work-item-mismatch", ["reconcile", "--decision", "d.json", "--work-item", "other"], tree, False),
        ("state-unreadable", ["reconcile", "--decision", "d.json"], {"d.json": tree["d.json"]}, False),
        ("next-not-applicable", ["reconcile", "--decision", "d.json"],
         tree | {STATE: dumps(state(wi=item(version="9.9")))}, False),
        ("internal-error", ["reconcile", "--decision", "d.json"], tree | {STATE: b"\xff"}, True),
    ):
        write(out, "cli", label, args, files=files, internal=internal)
    write(out, "op", "envelope", [".", "d.json"],
          files=tree | {"d.json": dumps({"operation": "next-action", "result": normal})})
    write(out, "op", "wrong-item", [".", "d.json"], dict(work_item_id="other"), files=tree)
    write(out, "op", "read-before-invalid-state", [".", "missing"])


def portable_tracebacks(out):
    for case in out.glob(PREFIX + "cli-*/case.json"):
        spec = json.loads(case.read_text())
        if not any(n["name"] == "py-runtime-exception" for n in spec["normalize"]):
            continue
        path = case.parent / "expected/stderr"
        lines = path.read_bytes().splitlines()
        assert len(lines) >= 2 and lines[0].startswith(b"Traceback") and lines[-1]
        path.write_bytes(lines[0] + b"\n" + lines[-1] + b"\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", type=Path)
    parser.add_argument("--finalize", action="store_true", help="keep the traceback header and exception line after recording")
    args = parser.parse_args()
    out = args.out
    if args.finalize:
        portable_tracebacks(out)
        return
    out.mkdir(parents=True, exist_ok=True)
    for generate in (validation, reads, proofs, result_and_classifier, reconcile_cases, gates_and_wiring, cli_and_op):
        generate(out)
    print(f"{len(list(out.glob(PREFIX + '*')))} cases; {len(PENDING)} pending rows")


if __name__ == "__main__":
    main()
