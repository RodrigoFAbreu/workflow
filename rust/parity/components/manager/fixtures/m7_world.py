#!/usr/bin/env python3
"""The Rust side of an m7-* case: the world of `m6_world.py`, and the advice helper named to the shim.

    m7_world.py ORACLE SHIM    stdin is the request; its kwargs.world, when there is one, is built here
"""
import contextlib
import json
import os
import subprocess
import sys
from pathlib import Path

sys.path.append(str(Path(__file__).resolve().parent))
import m6_world  # noqa: E402


def main(argv):
    oracle, shim = argv
    helper = [sys.executable, "-s", "-S", "-B", str(Path(__file__).resolve().parent / "m7_advice.py"), oracle]
    request = json.loads(sys.stdin.read())
    steps = request.get("kwargs", {}).pop("world", None)
    with contextlib.nullcontext() if steps is None else m6_world.world(steps) as root:
        if root is not None:
            request = m6_world.expand(request, root)
        done = subprocess.run([shim], input=json.dumps(request).encode("utf-8"), stdout=subprocess.PIPE,
                              env=os.environ | {"M7_ADVICE": json.dumps(helper)})
    sys.stdout.buffer.write(done.stdout)
    return done.returncode


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
