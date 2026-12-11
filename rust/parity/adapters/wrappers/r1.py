"""Parity wrappers: step 6, slice R1: the gate-evidence recorders (ps17_*); step 6, slice R1, its wrappers again (psr1_*): the temp names in a private temp root.

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import workflow_state as ws
import tempfile as _tempfile
import json
import shutil
from wrappers._common import _g5c_fixed_temp, _gp2_setup


# --- step 6, slice R1: the gate-evidence recorders (ps17_*) ------------------------------------------
# Both wrappers run the `setup` steps (as `_gp2_setup`), then the call, then each further call of
# `then` (its own `setup` steps first; the work item id, the record or payload, `now` and
# `repository` default to the first call's), and answer one outcome per call: `{"result":
# json.dumps(returned dict, indent=2)}` (the key order Python built) or `{"raised": "Class:
# message"}`. Temp names are the fixed ones of 5c, as in every `g5f_*` wrapper.
def _ps17_outcome(call):
    import json
    try:
        return {"result": json.dumps(call(), indent=2)}
    except Exception as exc:  # noqa: BLE001
        return {"raised": "%s: %s" % (type(exc).__name__, exc)}


def _ps17_calls(repo_root, setup, then, first, key, run):
    _g5c_fixed_temp()
    _gp2_setup(setup)
    out = []
    for step in [{}] + list(then or []):
        _gp2_setup(step.get("setup"))
        args = {**first, **{k: v for k, v in step.items() if k != "setup"}}
        out.append(_ps17_outcome(lambda: run(Path(repo_root), args["work_item_id"], args[key], args)))
    return out


def ps17_record_functional_evidence(repo_root, work_item_id, record, *, now, setup=None, then=None):
    first = {"work_item_id": work_item_id, "record": record, "now": now}
    return _ps17_calls(repo_root, setup, then, first, "record", lambda root, wid, rec, a: ws.record_functional_evidence(
        root, wid, rec, now=a["now"]))


def ps17_record_pr_fact(repo_root, work_item_id, payload, *, now, repository=None, setup=None, then=None):
    first = {"work_item_id": work_item_id, "payload": payload, "now": now, "repository": repository}
    return _ps17_calls(repo_root, setup, then, first, "payload", lambda root, wid, pay, a: ws.record_pr_fact(
        root, wid, pay, now=a["now"], repository=a["repository"]))


# --- step 6, slice R1, its wrappers again (psr1_*): the temp names in a private temp root ---------
# `ps17_*` drew the pinned temp names (`_g5c_fixed_temp()`) in the shared temp directory, where a
# concurrent run holding the same fixed name moves the counter. These draw them as P7's `_p7_call`
# does: `_g5c_fixed_temp(root)` in a private `mkdtemp` root that `tempfile.tempdir` points at for
# the call, restored and removed afterwards. The names, and so every recording, are unchanged.
def _psr1_calls(repo_root, setup, then, first, key, run):
    saved_tempdir = _tempfile.tempdir
    root = _tempfile.mkdtemp(prefix="psr1-tmp-")
    _g5c_fixed_temp(root)
    try:
        _gp2_setup(setup)
        out = []
        for step in [{}] + list(then or []):
            _gp2_setup(step.get("setup"))
            args = {**first, **{k: v for k, v in step.items() if k != "setup"}}
            out.append(_ps17_outcome(lambda: run(Path(repo_root), args["work_item_id"], args[key], args)))
        return out
    finally:
        _tempfile.tempdir = saved_tempdir
        shutil.rmtree(root, ignore_errors=True)


def psr1_record_functional_evidence(repo_root, work_item_id, record, *, now, setup=None, then=None):
    first = {"work_item_id": work_item_id, "record": record, "now": now}
    return _psr1_calls(repo_root, setup, then, first, "record", lambda root, wid, rec, a: ws.record_functional_evidence(
        root, wid, rec, now=a["now"]))


def psr1_record_pr_fact(repo_root, work_item_id, payload, *, now, repository=None, setup=None, then=None):
    first = {"work_item_id": work_item_id, "payload": payload, "now": now, "repository": repository}
    return _psr1_calls(repo_root, setup, then, first, "payload", lambda root, wid, pay, a: ws.record_pr_fact(
        root, wid, pay, now=a["now"], repository=a["repository"]))
