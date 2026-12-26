#!/usr/bin/env python3
"""The world of an m13-* function case: that of `m12_world.py`, whose engine also has `prune`.

    m13_world.py SHIM    the Rust side: stdin is the request; its kwargs.world is built here

A repository has a retention script of its own, which nothing starts, and one more key: "archives" names the
files in FOLDER/archives. A first argument
{"generate": NAME} stands for `m13_plans.calls(NAME)`, and its result is recorded in brief.
"""
import sys
from pathlib import Path

sys.path.append(str(Path(__file__).resolve().parent))
import m12_world  # noqa: E402
import m13_engine  # noqa: E402
import m13_plans  # noqa: E402
import m6_world  # noqa: E402

_repository = m12_world.repository


def repository(folder, options):
    m6_world.write(f"{folder}/t/scripts/workflow_retention.py", "# the repository's own copy\n")
    _repository(folder, options)
    m6_world.write(f"{folder}/engine.py", m13_engine.text())
    for item in options.get("archives", ()):
        m6_world.write(f"{folder}/archives/{item}", "an archive\n")


m12_world.repository, m12_world.m12_plans = repository, m13_plans
world = m12_world.world

if __name__ == "__main__":
    sys.exit(m12_world.main(sys.argv[1:]))
