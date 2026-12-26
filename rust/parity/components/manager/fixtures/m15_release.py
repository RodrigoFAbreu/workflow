"""Write one synthetic release with a chosen `manager` block into a source folder.

    m15_release.py SOURCE VERSION BLOCK [cached]

BLOCK is JSON: `null` leaves the manifest without a block, an object replaces those items of the
block of the synthetic 90.1.0. With `cached`, the release cache holds it too, as a run of a
Manager that accepts it leaves it.
"""
import hashlib
import json
import sys
from pathlib import Path

import generate
import run_case


def main(source, version, changes, cached=None):
    like = "90.1.0"
    generate.FILES[version], generate.TEMPLATES[version] = generate.FILES[like], generate.TEMPLATES[like]
    generate.BLOCKS[version] = generate.BLOCKS[like]
    built = generate.tree(version)
    manifest = json.loads(built["manifest.json"][0])
    changes = json.loads(changes)
    if changes is None:
        del manifest["manager"]
    else:
        manifest["manager"].update(changes)
    built["manifest.json"] = ((json.dumps(manifest, indent=1) + "\n").encode(), False)
    names = {f"workflow-{version}.tar.gz": generate.archive(version, built),
             f"workflow-{version}.manifest.json": built["manifest.json"][0]}
    sums = "".join(f"{hashlib.sha256(data).hexdigest()}  {name}\n" for name, data in sorted(names.items()))
    folder = Path(source) / version
    folder.mkdir(parents=True, exist_ok=True)
    for name, data in {**names, "SHA256SUMS": sums.encode()}.items():
        (folder / name).write_bytes(data)
        (folder / name).chmod(0o644)
    if cached:
        run_case.package = lambda _: folder
        run_case.cache(version, Path.cwd())


if __name__ == "__main__":
    main(*sys.argv[1:])
