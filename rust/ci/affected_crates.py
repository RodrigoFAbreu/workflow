#!/usr/bin/env python3
"""The workspace crates a change affects (standard library only).

`affected_crates.py --base <sha> --head <sha>` (or `--all`) prints
`{"crates": [...], "all": bool}`: the crates whose directory
(`rust/crates/<name>/`) changed plus every crate that depends on one of them
through a path dependency. A change to a workspace-wide file (`rust/Cargo.toml`,
`rust/Cargo.lock`, `rust/rust-toolchain.toml`, `rust/deny.toml`, `rust/ci/`, `rust/parity/`,
`.github/workflows/rust.yml`) affects every crate. Nothing under `rust/` and no
such file: no crate.
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
import tomllib
from pathlib import Path

CRATES_PREFIX = "rust/crates/"
WORKSPACE_FILES = (
    "rust/Cargo.toml",
    "rust/Cargo.lock",
    "rust/rust-toolchain.toml",
    "rust/deny.toml",
    ".github/workflows/rust.yml",
)
WORKSPACE_DIRS = ("rust/ci/", "rust/parity/")


def workspace_dependencies(crates_dir: Path) -> dict[str, set[str]]:
    """Each crate under `crates_dir` mapped to the workspace crates it depends on by path."""
    manifests = {}
    for manifest in sorted(crates_dir.glob("*/Cargo.toml")):
        data = tomllib.loads(manifest.read_text())
        manifests[data["package"]["name"]] = data
    deps: dict[str, set[str]] = {}
    for name, data in manifests.items():
        found = set()
        tables = [data.get(k, {}) for k in ("dependencies", "dev-dependencies", "build-dependencies")]
        for target in data.get("target", {}).values():
            tables += [target.get(k, {}) for k in ("dependencies", "dev-dependencies", "build-dependencies")]
        for table in tables:
            for dep, spec in table.items():
                if isinstance(spec, dict) and "path" in spec:
                    found.add(spec.get("package", dep))
        deps[name] = found & set(manifests)
    return deps


def affected(changed: list[str], deps: dict[str, set[str]], dirs: dict[str, str]) -> dict:
    """`dirs` maps a crate name to its directory name under rust/crates/."""
    if any(p in WORKSPACE_FILES or p.startswith(WORKSPACE_DIRS) for p in changed):
        return {"crates": sorted(deps), "all": True}
    by_dir = {d: n for n, d in dirs.items()}
    hit = {by_dir[p[len(CRATES_PREFIX):].split("/", 1)[0]] for p in changed
           if p.startswith(CRATES_PREFIX) and p[len(CRATES_PREFIX):].split("/", 1)[0] in by_dir}
    grew = True
    while grew:
        grew = False
        for name, needs in deps.items():
            if name not in hit and needs & hit:
                hit.add(name)
                grew = True
    return {"crates": sorted(hit), "all": False}


def crate_dirs(crates_dir: Path) -> dict[str, str]:
    return {tomllib.loads(m.read_text())["package"]["name"]: m.parent.name
            for m in sorted(crates_dir.glob("*/Cargo.toml"))}


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base")
    parser.add_argument("--head")
    parser.add_argument("--all", action="store_true")
    parser.add_argument("--root", default=str(Path(__file__).resolve().parents[2]))
    args = parser.parse_args(argv)
    root = Path(args.root)
    crates_dir = root / "rust" / "crates"
    deps = workspace_dependencies(crates_dir)
    if args.all:
        print(json.dumps({"crates": sorted(deps), "all": True}))
        return 0
    if not args.base or not args.head:
        parser.error("--base and --head are required without --all")
    out = subprocess.run(["git", "-C", str(root), "diff", "--name-only", args.base, args.head],
                         capture_output=True, text=True, check=True).stdout
    print(json.dumps(affected(out.splitlines(), deps, crate_dirs(crates_dir))))
    return 0


if __name__ == "__main__":
    sys.exit(main())
