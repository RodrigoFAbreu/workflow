#!/usr/bin/env python3
"""The workspace crates a change affects (standard library plus `cargo metadata`).

`affected_crates.py --base <sha> --head <sha>` (or `--all`) prints
`{"crates": [...], "all": bool}`: the crates whose directory changed plus every
crate that depends on one of them through a path dependency. The crates, their
directories and their path dependencies come from
`cargo metadata --format-version 1 --no-deps --manifest-path rust/Cargo.toml`,
so a dependency inherited with `{ workspace = true }` is already resolved.

Any changed path under `rust/` that is inside no crate directory and is not
`rust/README.md`, `rust/.gitignore` or under `rust/docs/` affects every crate
(`Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `deny.toml`, `rustfmt.toml`,
`.cargo/config.toml`, `rust/ci/`, `rust/parity/`, ...), and so does
`.github/workflows/rust.yml`.

Outside `rust/`, a path in `EXTERNAL_INPUTS` (the Python Workflow trees the Rust
tests and the parity harness read: `payload/scripts/`, `scripts/` and
`docs/ai-workflow/WORKFLOW_STATE.json`) affects the crates it names, as if their
directory had changed, and so their path dependents too. Any crate affected runs
the whole parity corpus in CI (`.github/workflows/rust.yml`), so a change to the
installed `scripts/` always runs it. Nothing else: no crate.

The changed files are listed NUL-separated, unquoted and without rename
detection (a rename is a delete plus an add), so no path escapes a rule.
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
from pathlib import Path

WORKFLOW_FILE = ".github/workflows/rust.yml"
IGNORED_FILES = ("rust/README.md", "rust/.gitignore")
IGNORED_DIRS = ("rust/docs/",)

#: Inputs outside `rust/` that a crate's tests read, mapped to those crates: a key ending in
#: `/` is a directory prefix, any other an exact path. Keep it in step with the tests: a crate
#: whose sources reach out of `rust/` (`../../..` from its directory) must be named here
#: (affected_crates_test.py checks that), and a crate named here must exist (`affected`
#: refuses an unknown one, so a rename cannot silently select nothing).
EXTERNAL_INPUTS: dict[str, tuple[str, ...]] = {
    # rust/codegen's generators read the release source's Python (`--write`, `--verify`), and
    # workflow-core's table tests (python_tables.rs, fingerprint_tables.rs,
    # gate_policy_tables.rs) regenerate from it and compare with the committed tables;
    # gate_policy_history_calls.rs runs it.
    "payload/scripts/": ("workflow-core",),
    # The installed Python: workflow-core's cross-language tests (forge_*.rs,
    # git_python_equivalence.rs, state_io_cross_language.rs, gate_policy_evidence_git_calls.rs)
    # run it, and so do the parity harness's Python side ({WF}/scripts) and its own tests.
    "scripts/": ("workflow-core",),
    # json_golden.rs round-trips this repository's own state file through the Rust writer.
    "docs/ai-workflow/WORKFLOW_STATE.json": ("workflow-core",),
}


def external_readers(path: str) -> tuple[str, ...]:
    """The crates `EXTERNAL_INPUTS` names for `path` (none for any other path)."""
    return tuple(c for key, crates in EXTERNAL_INPUTS.items()
                 if (path.startswith(key) if key.endswith("/") else path == key)
                 for c in crates)


def load(root: Path) -> tuple[dict[str, set[str]], dict[str, str]]:
    """(dependencies, directories): each workspace crate mapped to the workspace crates it
    depends on by path, and to its directory relative to `root` (POSIX)."""
    out = subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--no-deps",
         "--manifest-path", str(root / "rust" / "Cargo.toml")],
        cwd=root, capture_output=True, text=True, check=True).stdout
    packages = json.loads(out)["packages"]
    names = {p["name"] for p in packages}
    dirs = {p["name"]: Path(os.path.relpath(Path(p["manifest_path"]).parent, root)).as_posix()
            for p in packages}
    deps = {p["name"]: {d["name"] for d in p["dependencies"] if d.get("path")} & names
            for p in packages}
    return deps, dirs


def affected(changed: list[str], deps: dict[str, set[str]], dirs: dict[str, str]) -> dict:
    """`dirs` maps a crate name to its directory relative to the repository root."""
    hit: set[str] = set()
    for path in changed:
        owner = next((n for n, d in dirs.items() if path.startswith(d + "/")), None)
        if owner:
            hit.add(owner)
        elif path == WORKFLOW_FILE or (
                path.startswith("rust/") and path not in IGNORED_FILES
                and not path.startswith(IGNORED_DIRS)):
            return {"crates": sorted(deps), "all": True}
        else:
            readers = external_readers(path)
            unknown = sorted(set(readers) - set(deps))
            if unknown:
                raise ValueError(f"EXTERNAL_INPUTS names {unknown} for {path}, "
                                 "which are not workspace crates")
            hit.update(readers)
    grew = True
    while grew:
        grew = False
        for name, needs in deps.items():
            if name not in hit and needs & hit:
                hit.add(name)
                grew = True
    return {"crates": sorted(hit), "all": False}


def changed_files(root: Path, base: str, head: str) -> list[str]:
    out = subprocess.run(
        ["git", "-C", str(root), "-c", "core.quotePath=false", "diff", "-z", "--name-only",
         "--no-renames", base, head],
        capture_output=True, check=True).stdout.decode("utf-8", "surrogateescape")
    return [p for p in out.split("\0") if p]


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base")
    parser.add_argument("--head")
    parser.add_argument("--all", action="store_true")
    parser.add_argument("--root", default=str(Path(__file__).resolve().parents[2]))
    args = parser.parse_args(argv)
    root = Path(args.root)
    deps, dirs = load(root)
    if args.all:
        print(json.dumps({"crates": sorted(deps), "all": True}))
        return 0
    if not args.base or not args.head:
        parser.error("--base and --head are required without --all")
    print(json.dumps(affected(changed_files(root, args.base, args.head), deps, dirs)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
