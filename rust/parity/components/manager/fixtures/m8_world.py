#!/usr/bin/env python3
"""The world of an m8-* coverage case: the world of `m6_world.py`, with releases and a cache.

    m8_world.py ORACLE SHIM    the Rust side: stdin is the request; its kwargs.world is built here

Two more steps: ["package", FOLDER, VERSION, MANAGER] writes a release package under
`FOLDER/VERSION/` whose manifest has the block MANAGER (none for null), and ["cache", VERSION,
FOLDER] stores it in `cache/` as the published Manager does.
"""
import contextlib
import hashlib
import io
import json
import sys
from pathlib import Path

sys.path.append(str(Path(__file__).resolve().parent))
import generate  # noqa: E402
import m6_world  # noqa: E402

PINS = {"schema_version": 1, "repository": "parity/synthetic", "releases": {}}


def package(folder, version, manager):
    like = "90.1.0"
    generate.FILES[version], generate.TEMPLATES[version] = generate.FILES[like], generate.TEMPLATES[like]
    generate.BLOCKS[version] = generate.BLOCKS[like]
    files = generate.tree(version)
    manifest = json.loads(files["manifest.json"][0])
    del manifest["manager"]
    if manager is not None:
        manifest["manager"] = manager
    files["manifest.json"] = ((json.dumps(manifest, indent=1) + "\n").encode(), False)
    names = {f"workflow-{version}.tar.gz": generate.archive(version, files),
             f"workflow-{version}.manifest.json": files["manifest.json"][0]}
    sums = "".join(f"{hashlib.sha256(data).hexdigest()}  {name}\n" for name, data in sorted(names.items()))
    for name, data in {**names, "SHA256SUMS": sums.encode()}.items():
        m6_world.write(f"{folder}/{version}/{name}", data)


def cache(version, folder):
    from workflow_manager import source

    m6_world.write("world-pins.json", json.dumps(PINS))
    pins = source.load_pins(Path("world-pins.json"))
    with contextlib.redirect_stderr(io.StringIO()):
        source.ReleaseCache("cache", source.ReleaseSource(folder), pins, discover=True).ensure(version)


_step = m6_world.step


def step(kind, *args):
    if kind == "package":
        package(*args)
    elif kind == "cache":
        cache(*args)
    else:
        _step(kind, *args)


m6_world.step = step


def main(argv):
    oracle, shim = argv
    sys.path.insert(0, oracle)
    return m6_world.main([shim])


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
