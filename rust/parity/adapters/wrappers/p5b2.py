"""Parity wrappers: step 6, slice P5b-2: the REVISING_PLAN rows of next-action (p5b2_*).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import workflow_protocol as protocol
from wrappers._common import _p5b2_call


# --- step 6, slice P5b-2: the REVISING_PLAN rows of next-action (p5b2_*) --------------------------


def p5b2_decide(repo_root, state, work_item_id=None, expect_state_identity=None, *, setup_entries=None):
    return _p5b2_call(setup_entries, lambda: protocol.decide(
        Path(repo_root), state, work_item_id, expect_state_identity=expect_state_identity))


def p5b2_evaluate_catalogue(repo_root, state, work_item_id, *, setup_entries=None):
    def run():
        decision, ctx = protocol.evaluate_catalogue(Path(repo_root), state, work_item_id)
        return {"decision": decision, "reached": [list(pair) for pair in ctx.reached]}
    return _p5b2_call(setup_entries, run)


def _p5b2_binding_view(result):
    if result is None:
        return None
    return {"ok": result.ok, "value": result.value, "error": protocol.native_of(result.error), "kind": result.kind,
            "binding": getattr(result.error, "binding", "@unset"),
            "bundle_id": getattr(result.error, "bundle_id", "@unset")}


def _p5b2_steps_domain(work_item_id, steps):
    """`p5b2_row_steps`'s domain (the shim's `steps_domain`), checked before any step runs: outside
    it both sides raise this `ValueError`."""
    pre = "p5b2_row_steps domain:"
    if work_item_id is not None and not isinstance(work_item_id, str):
        raise ValueError(f"{pre} work_item_id is a string or null")
    if not isinstance(steps, list):
        raise ValueError(f"{pre} steps is a list")
    for n, step in enumerate(steps):
        if not isinstance(step, dict) or "row" not in step or "call" not in step:
            raise ValueError(f"{pre} step {n} is an object with a row and a call")
        if step["row"] is not None and not isinstance(step["row"], str):
            raise ValueError(f"{pre} step {n}: row is a string or null")
        if not isinstance(step["call"], str) or step["call"] not in ("fb", "round", "predicate"):
            raise ValueError(f"{pre} step {n}: call is fb, round or predicate")
        if step["call"] == "predicate" and step["row"] not in ("5", "6", "7", "7a", "8", "8a", "9"):
            raise ValueError(f"{pre} step {n}: a predicate names row 5, 6, 7, 7a, 8, 8a or 9")
        if step["call"] != "fb" and work_item_id is None:
            raise ValueError(f"{pre} step {n}: round and predicate need a work item id")


def p5b2_row_steps(repo_root, state, work_item_id, steps, *, setup_entries=None):
    memo_functions = (protocol._P, protocol._PARSER, "assert_apply_plan_review_feedback",
                      "assert_apply_review_feedback_binding")

    def run():
        _p5b2_steps_domain(work_item_id, steps)
        ctx = protocol._Context(Path(repo_root), state, work_item_id)
        out = []
        for step in steps:
            ctx.row_id = step["row"]
            try:
                if step["call"] == "fb":
                    entry = {"fb": ctx.fb()}
                elif step["call"] == "round":
                    o = protocol._apply_plan_round(ctx)
                    entry = {"fb": o["fb"], "mode": o["mode"], "binding": _p5b2_binding_view(o["binding"])}
                else:
                    entry = {"match": protocol.ROWS_BY_ID[step["row"]].predicate(ctx)}
            except protocol._ConditionRefused as refused:
                entry = {"refused": {"row_id": refused.row_id, "native": protocol.native_of(refused.exc),
                                     "str": str(refused)}}
            except Exception as exc:  # noqa: BLE001 -- the step's outcome is the comparison
                entry = {"raised": f"{type(exc).__name__}: {exc}"}
            out.append(entry)
        return {"steps": out, "reached": [list(pair) for pair in ctx.reached],
                "memo": {name: ctx.memo_value(name) for name in memo_functions}}
    return _p5b2_call(setup_entries, run)
