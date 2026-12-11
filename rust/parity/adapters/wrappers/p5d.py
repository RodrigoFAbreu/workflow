"""Parity wrappers: step 6, slice P5d: the v1/2.1 external review and APPLYING_REVIEW_FEEDBACK rows (p5d_*).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import workflow_protocol as protocol
from wrappers._common import _p5b2_call
from wrappers.p5b2 import p5b2_decide, p5b2_evaluate_catalogue


# --- step 6, slice P5d: the v1/2.1 external review and APPLYING_REVIEW_FEEDBACK rows (p5d_*) ------
# `p5d_decide` and `p5d_evaluate_catalogue` are P5b-2's wrappers under this slice's names (a private
# temp root, `setup_entries`). `p5d_row_steps`: one `_Context` over steps `{"row", "call", "stage"}`,
# `call` one of `fb`, `B` (`ctx.B(stage)` as `{ok, value, error, kind}`), `accepts`
# (`bundle_binding_accepts(stage)`), `plan_fb`/`impl_fb` (`_v1_plan_fb`/`_v1_implementation_fb` as
# `{fb, current}`), `applied_revise` (`_v1_applied_revise` over the plan pair at stage "plan", else
# the implementation pair), `pinned` (`_v1_pinned`), `tgate` (`ctx.technical_gate()`) and
# `predicate`; then `reached` and the memo. A sequence outside its domain (the shim's
# `steps_domain`) raises a `ValueError` before any step runs. Every helper is local to a function
# (no module-level assignment).
def p5d_decide(repo_root, state, work_item_id=None, expect_state_identity=None, *, setup_entries=None):
    return p5b2_decide(repo_root, state, work_item_id, expect_state_identity, setup_entries=setup_entries)


def p5d_evaluate_catalogue(repo_root, state, work_item_id, *, setup_entries=None):
    return p5b2_evaluate_catalogue(repo_root, state, work_item_id, setup_entries=setup_entries)


def p5d_row_steps(repo_root, state, work_item_id, steps, *, setup_entries=None):
    memo = ((protocol._PARSER, protocol._PARSER, None), ("compute_bundle_id:plan", protocol._B, "plan"),
            ("compute_bundle_id:implementation", protocol._B, "implementation"),
            ("assert_feedback_matches_bundle", "assert_feedback_matches_bundle", None),
            ("is_technical_review_block_pinned", "is_technical_review_block_pinned", None),
            ("plan_approval_gate_status", "plan_approval_gate_status", None),
            ("technical_approval_gate_status", "technical_approval_gate_status", None),
            ("assert_apply_review_feedback_binding", "assert_apply_review_feedback_binding", None))
    calls = ("fb", "B", "accepts", "plan_fb", "impl_fb", "applied_revise", "pinned", "tgate", "predicate")
    rows = ("16a", "17", "18", "19", "20", "20a", "21", "30a", "31", "31a", "32", "33", "34", "35", "35a", "36")
    pre = "p5d_row_steps domain:"
    if work_item_id is not None and not isinstance(work_item_id, str):
        raise ValueError(f"{pre} work_item_id is a string or null")
    if not isinstance(steps, list):
        raise ValueError(f"{pre} steps is a list")
    for n, step in enumerate(steps):
        if not isinstance(step, dict) or "row" not in step or "call" not in step:
            raise ValueError(f"{pre} step {n} is an object with a row and a call")
        if step["row"] is not None and not isinstance(step["row"], str):
            raise ValueError(f"{pre} step {n}: row is a string or null")
        if not isinstance(step["call"], str) or step["call"] not in calls:
            raise ValueError(f"{pre} step {n}: call is one of {', '.join(calls)}")
        if "stage" in step and not isinstance(step["stage"], str):
            raise ValueError(f"{pre} step {n}: stage is a string")
        if step["call"] == "predicate" and step["row"] not in rows:
            raise ValueError(f"{pre} step {n}: a predicate names a row of slice P5d")

    def one(ctx, step):
        call, stage = step["call"], step.get("stage", "")
        if call == "fb":
            return {"fb": ctx.fb()}
        if call == "B":
            r = ctx.B(stage)
            return {"B": {"ok": r.ok, "value": r.value, "error": protocol.native_of(r.error), "kind": r.kind}}
        if call == "accepts":
            return {"accepts": ctx.bundle_binding_accepts(stage)}
        if call in ("plan_fb", "impl_fb"):
            fb, current = (protocol._v1_plan_fb if call == "plan_fb" else protocol._v1_implementation_fb)(ctx)
            return {"fb": fb, "current": current}
        if call == "applied_revise":
            pair = protocol._v1_plan_fb(ctx) if stage == "plan" else protocol._v1_implementation_fb(ctx)
            return {"applied_revise": protocol._v1_applied_revise(*pair)}
        if call == "pinned":
            return {"pinned": protocol._v1_pinned(ctx)}
        if call == "tgate":
            return {"tgate": ctx.technical_gate()}
        return {"match": protocol.ROWS_BY_ID[step["row"]].predicate(ctx)}

    def run():
        ctx = protocol._Context(Path(repo_root), state, work_item_id)
        out = []
        for step in steps:
            ctx.row_id = step["row"]
            try:
                entry = one(ctx, step)
            except protocol._ConditionRefused as refused:
                entry = {"refused": {"row_id": refused.row_id, "native": protocol.native_of(refused.exc),
                                     "str": str(refused)}}
            except Exception as exc:  # noqa: BLE001 -- the step's outcome is the comparison
                entry = {"raised": f"{type(exc).__name__}: {exc}"}
            out.append(entry)
        return {"steps": out, "reached": [list(pair) for pair in ctx.reached],
                "memo": {label: ctx.memo_value(name, key) for label, name, key in memo}}
    return _p5b2_call(setup_entries, run)
