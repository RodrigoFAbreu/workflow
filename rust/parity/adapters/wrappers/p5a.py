"""Parity wrappers: workflow_protocol (port step 6, slice P5a): the next-action engine (p5a_*).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import types as _types
import workflow_protocol as protocol
import argparse as _argparse
from wrappers._common import _exception_of, _protocol_call


# --- workflow_protocol (port step 6, slice P5a): the next-action engine (p5a_*) -----------------
# `repo_root` is `Path(repo_root)`; a raised ProtocolError is P2's JSON view. A condition call's
# thunk answers a step's canned `{"value": v}` or raises its `{"raise": <P2 exception spec>}`.


def p5a_decide(repo_root, state, work_item_id=None, expect_state_identity=None):
    return _protocol_call(lambda: protocol.decide(Path(repo_root), state, work_item_id,
                                                  expect_state_identity=expect_state_identity))


def p5a_op_next_action(repo_root, work_item=None, expect_state_identity=None):
    return _protocol_call(protocol.op_next_action, Path(repo_root),
                          _argparse.Namespace(work_item=work_item, expect_state_identity=expect_state_identity))


def p5a_evaluate_catalogue(repo_root, state, work_item_id):
    decision, ctx = protocol.evaluate_catalogue(Path(repo_root), state, work_item_id)
    return {"decision": decision, "reached": [list(pair) for pair in ctx.reached]}


def p5a_context_call(repo_root, state, work_item_id, steps):
    """`_Context.call` over a sequence of steps: `{"row", "function", "key"?, "answer"}` (the
    row's id is set, then the call is made with a thunk answering the canned value or raising),
    or `{"memo_value": function, "key"?}`. Each call step reports its result, a refusal or the
    exception it raised, and how many times its thunk ran."""
    ctx = protocol._Context(Path(repo_root), state, work_item_id)
    out = []
    for step in steps:
        if "memo_value" in step:
            out.append({"memo_value": ctx.memo_value(step["memo_value"], step.get("key"))})
            continue
        ctx.row_id = step["row"]
        ran = []

        def thunk(answer=step["answer"]):
            ran.append(1)
            if "raise" in answer:
                raise _exception_of(answer["raise"])
            return answer["value"]

        try:
            result = ctx.call(step["function"], thunk, key=step.get("key"))
            entry = {"ok": result.ok, "value": result.value, "error": protocol.native_of(result.error),
                     "kind": result.kind}
        except protocol._ConditionRefused as refused:
            entry = {"refused": {"row_id": refused.row_id, "native": protocol.native_of(refused.exc),
                                 "str": str(refused)}}
        except Exception as exc:  # noqa: BLE001 -- the step's outcome is the comparison
            entry = {"raised": f"{type(exc).__name__}: {exc}"}
        entry["ran"] = len(ran)
        out.append(entry)
    return {"steps": out, "reached": [list(pair) for pair in ctx.reached], "in_call": ctx.in_call,
            "row_id": ctx.row_id}


def p5a_context_method(repo_root, state, work_item_id, method):
    """One `_Context` accessor of the core: `base_commit` (a property), `registry()` or
    `regenerate_implementation_command()`."""
    ctx = protocol._Context(Path(repo_root), state, work_item_id)
    if method == "base_commit":
        return ctx.base_commit
    return getattr(ctx, method)()


def p5a_condition_function_modules():
    return {name: module.__name__ for name, module in protocol._CONDITION_FUNCTION_MODULES.items()}


def p5a_gate_blocked(gate, **kwargs):
    """`_gate_blocked(ctx, gate, **kwargs)` (the context is not read); `alternatives` are given as
    `[action_id, extra]` pairs and passed as `_alt(action_id, **extra)`."""
    if "alternatives" in kwargs:
        kwargs["alternatives"] = [protocol._alt(a, **extra) for a, extra in kwargs["alternatives"]]
    return protocol._gate_blocked(None, gate, **kwargs)


def p5a_decision(work_item_id, row_id, code, text="", **kwargs):
    """`_decision(ctx, ROWS_BY_ID[row_id], _match(code, text, **kwargs))`; the context is read for
    its `work_item_id` only, and `alternatives` are `[action_id, extra]` pairs, as for
    `p5a_gate_blocked`."""
    if "alternatives" in kwargs:
        kwargs["alternatives"] = [protocol._alt(a, **extra) for a, extra in kwargs["alternatives"]]
    ctx = _types.SimpleNamespace(work_item_id=work_item_id)
    return protocol._decision(ctx, protocol.ROWS_BY_ID[row_id], protocol._match(code, text, **kwargs))
