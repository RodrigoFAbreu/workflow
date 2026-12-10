"""Run one function case of the corpus in process, as the harness runs its Python side (the
repository built by `parity.build_repo` in a private temp root, the hermetic environment, the
case's wrapper), with a hook around the call: arcs.py and trace_json.py."""
import contextlib
import json
import os
import pathlib
import tempfile

import recorder  # noqa: F401  (sys.path)
import parity as harness  # noqa: E402
import parity_wrappers as wrappers  # noqa: E402
import workflow_gate_policy as g  # noqa: E402
import workflow_protocol as wp  # noqa: E402


def function_of(case):
    name = case.spec["function"]["python"]
    module, attr = name.rsplit(".", 1)
    return getattr(wrappers if module == "parity_wrappers" else wp, attr)


def run(case, hook=contextlib.nullcontext):
    """Calls the case's Python function under `hook()`; returns its JSON text or the exception."""
    start, saved = pathlib.Path.cwd(), dict(os.environ)
    with tempfile.TemporaryDirectory(prefix="p9b-inproc-") as raw:
        tmp = pathlib.Path(raw)
        home, cwd = tmp / "home", tmp / "cwd"
        home.mkdir()
        cwd.mkdir()
        (home / "empty-gitconfig").touch()
        env = harness.hermetic_env(case, home, {"GIT_CEILING_DIRECTORIES": raw})
        labels = harness.sha_labels(harness.build_repo(case.id, case.repo, cwd, env))
        args = harness.substitute_shas(case.spec["args"], labels)
        kwargs = harness.substitute_shas(case.spec["kwargs"], labels)
        fn = function_of(case)
        os.environ.clear()
        os.environ.update(env)
        os.chdir(cwd)
        g.clear_caches()
        try:
            with hook():
                value = fn(*args, **kwargs)
            return json.dumps(value, sort_keys=True)
        except Exception as exc:  # noqa: BLE001
            return "#exception %s: %s" % (type(exc).__name__, exc)
        finally:
            os.chdir(start)
            os.environ.clear()
            os.environ.update(saved)


def function_cases(directory, prefix="protocol-p9b-"):
    return [case for case in map(harness.Case, sorted(pathlib.Path(directory).glob(prefix + "*")))
            if case.kind == "function"]
