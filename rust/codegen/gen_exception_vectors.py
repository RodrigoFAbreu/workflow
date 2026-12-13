#!/usr/bin/env python3
"""Golden vectors for the exception model of workflow_state.py (port slice 3a).

Imports the real `workflow_state`, builds every custom-method exception class
with sample arguments and records `str(exc)` and the structured attributes,
plus the real ancestry (`__mro__`, up to BaseException) of every exception class in the table. Output
is JSON on stdout; the committed copy is
rust/crates/workflow-core/tests/exception_vectors.json and a Rust test
regenerates and compares it. Python standard library only.

Reads the frozen `scripts/` (`oracle.frozen_scripts()`), the tree the parity harness runs (rust/parity/README.md,
"Which Python tree").
"""
import json
import pathlib
import sys

REPO = pathlib.Path(__file__).resolve().parents[2]
sys.dont_write_bytecode = True
sys.path.append(str(REPO / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402

sys.path.insert(0, str(frozen_scripts()))
import workflow_state as ws  # noqa: E402

TRICKY = 'line one\nline "two" \\ back\té 中 \U0001f600 {braces} %s'
EVIDENCE = [None, {}, {"route": "r", "n": 3, "nested": {"a": [1, 2, "é"]}, "z": None, "b": True}]
LIFECYCLE = ["LifecycleRefusalError"] + [
    n for n, c in vars(ws).items()
    if isinstance(c, type) and c is not ws.LifecycleRefusalError and issubclass(c, ws.LifecycleRefusalError)]


def attrs(exc, names):
    return {n: getattr(exc, n) for n in names}


def vec(ctor, cls, args, kwargs, names):
    exc = getattr(ws, cls)(*args, **kwargs)
    return {"ctor": ctor, "class": cls, "args": list(args) + [kwargs[k] for k in sorted(kwargs)],
            "str": str(exc), "attrs": attrs(exc, names)}


def main():
    out = []
    for m in ("plain", "", TRICKY):
        out.append(vec("no_checkpoint_ready", "NoCheckpointReadyError", (m, "cp-" + m[:3]), {}, ["checkpoint_id"]))
    for m, o in (("m", None), (TRICKY, "cp-2"), ("", "")):
        out.append(vec("incomplete_checkpoints_for_self_review", "IncompleteCheckpointsForSelfReviewError",
                       (m, o), {}, ["outstanding_checkpoint_id"]))
    exc = ws.IncompleteCheckpointsForSelfReviewError("m")
    out.append({"ctor": "incomplete_checkpoints_for_self_review", "class": exc.__class__.__name__, "args": ["m"],
                "str": str(exc), "attrs": {"outstanding_checkpoint_id": None}})
    for ev in EVIDENCE[1:]:
        out.append(vec("checkpoint_origination_unprovable", "CheckpointOriginationUnprovableError",
                       (TRICKY,), {"evidence": ev}, ["evidence"]))
        out.append(vec("identity_reference_undecidable", "IdentityReferenceUndecidableError",
                       ("msg",), {"evidence": ev}, ["evidence"]))
    for cls in LIFECYCLE:
        for ev in EVIDENCE:
            out.append(vec("lifecycle_refusal", cls, (cls + " refused",), {"evidence": ev}, ["evidence"]))
        exc = getattr(ws, cls)("no evidence")
        out.append({"ctor": "lifecycle_refusal", "class": cls, "args": ["no evidence", None],
                    "str": str(exc), "attrs": {"evidence": exc.evidence}})
    out.append(vec("backlog_script_unavailable", "BacklogScriptUnavailableError", (TRICKY,), {}, ["code"]))
    for ctor, cls in (("completion_phase_not_reachable", "CompletionPhaseNotReachableError"),
                      ("acceptance_preflight", "AcceptancePreflightError"),
                      ("findings_record_preflight", "FindingsRecordPreflightError"),
                      ("floor_commit_preflight", "FloorCommitPreflightError"),
                      ("floor_recovery_refused", "FloorRecoveryRefusedError")):
        out.append(vec(ctor, cls, ("work_item_terminal", TRICKY), {}, ["code"]))
        out.append(vec(ctor, cls, ("", ""), {}, ["code"]))
    out.append(vec("acceptance_cli_refusal", "_AcceptanceCliRefusal", ("SomeError", TRICKY), {}, ["name"]))
    for cls in ("GatePolicyFileInvalidError", "GatePolicyFileUncommittedError"):
        for errs in ([], ["a", TRICKY]):
            out.append(vec("gate_policy_file_invalid", cls, ("msg " + cls, errs), {}, ["errors"]))
    sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
    import gen_workflow_state_tables as tables
    wf_rows, builtin_rows = tables.exception_tables()

    def mro(row):
        cls = getattr(sys.modules[row[2]], row[0])
        return {"class": row[0], "module": row[2], "parent": row[1],
                "ancestry": [b.__name__ for b in cls.__mro__ if b is not object]}

    bare = [mro(r) for r in wf_rows]
    builtin = [mro(r) for r in builtin_rows]

    def lines(rows):
        return "[\n" + ",\n".join(" " + json.dumps(r, ensure_ascii=False) for r in rows) + "\n]"

    print('{"constructors": %s,\n"classes": %s,\n"builtin_classes": %s,\n"empty_exception_str": %s}'
          % (lines(out), lines(bare), lines(builtin), json.dumps(str(Exception()))))


if __name__ == "__main__":
    main()
