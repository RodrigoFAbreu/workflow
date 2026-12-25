"""Wrappers for the transfers of `workflow_manager.source`; the rules are in `manager_wrappers.py`."""
import contextlib
import io
import json
import os
import sys
from pathlib import Path

sys.path.append(str(Path(__file__).resolve().parent.parent / "fixtures"))


def run(web, defaults, steps):
    """`source_wrappers.run` with the servers of `fixtures/web.py`, over the Manager's own transfers."""
    import py_call
    import source_wrappers
    from web import Servers
    from workflow_manager import source

    noted = io.StringIO()
    with Servers(web) as servers, contextlib.redirect_stderr(noted):
        os.environ.update(servers.env)
        source.FETCH_TIMEOUT_SECONDS = defaults.get("timeout", source.FETCH_TIMEOUT_SECONDS)
        results = source_wrappers.run_steps(*servers.filled([defaults, steps]))
    sys.stderr.write(servers.blanked(noted.getvalue()))
    shown = {"results": py_call.encode(results), "log": servers.log}
    return py_call.decode(json.loads(servers.blanked(json.dumps(shown, ensure_ascii=False))))
