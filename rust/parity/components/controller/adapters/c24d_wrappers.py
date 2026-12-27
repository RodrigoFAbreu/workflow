#!/usr/bin/env python3
"""The questions of `guards_wrappers.py`, asked of a Workflow release older than 2.29.22 (`c24d-workflow-*`).

`c24d_wrappers.py RULE SCRIPTS -- COMMAND [ARG ...]`: see there. 2.7.0 has no `workflow_forge` and no `workflow_gate_policy`,
so a script for the Workflow starts here without them when the release has none; a rule that needs them then fails.
"""
import sys

import guards_wrappers

ALL = "import workflow_forge, workflow_gate_policy, workflow_protocol, workflow_state as ws\n"
THERE = r"""import workflow_protocol, workflow_state as ws
if (Path(sys.argv[1]) / "workflow_forge.py").exists():
    import workflow_forge, workflow_gate_policy
"""

if __name__ == "__main__":
    if guards_wrappers.START.count(ALL) != 1:
        raise SystemExit("guards_wrappers.py starts its scripts in another way now")
    guards_wrappers.START = guards_wrappers.START.replace(ALL, THERE)
    import scene_setup

    # 1 is that the rules differ, which is a result.
    scene_setup.run(guards_wrappers.main, sys.argv[1:], results=(0, 1))
