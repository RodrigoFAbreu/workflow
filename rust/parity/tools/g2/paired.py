#!/usr/bin/env python3
"""Replay successful builds in one fixture path and compare raw archive bytes.

Use the same tar header timestamp on both sides, with GNU tar's normal traversal
order. Replays that cross the UTC second used in CHANGED_FILES.txt are retried.
Staging UUIDs in the console are the only output substitution.
"""

import argparse
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import time

from gen_cases import PARITY, SCOPED, edit_item, p7, repo, source_case

from parity import build_repo, hermetic_env, parse_repo, sha_labels, substitute_shas
from oracle import frozen_scripts

ROOT = PARITY.parents[1]
ADAPTER = PARITY / "adapters/g2/fixture.py"
TOKEN = re.compile(rb"(?<=staging-)[0-9a-f]{32}(?=/|$)", re.MULTILINE)


def fixture_cases():
    for stage in ("implementation", "post-fix", "functional-review"):
        fixture = repo()
        fixture["unstaged"] = {"script.sh": "#!/bin/sh\n"}
        fixture["untracked"] = {"new\udcff": "raw name\n"}
        yield f"{stage}-flat", fixture, ["{{sha:base}}", stage], {
            ".ai-review/current/stale.empty": None,
        }, 1, None
    fixture, base = p7("plan-2.2")
    yield "p7-plan-rerun", fixture, [base, "plan", "wi"], {}, 2, None
    fixture, base = p7("plan-2.1")
    yield "p7-plan-legacy", fixture, [base, "plan", "wi"], {}, 1, None
    fixture, base = p7("plan-2.2")
    edit_item(fixture, amendment_base_commit=base, amendment_history=[
        {"amendment_id": "a1", "resolved_at_plan_revision": None},
    ])
    yield "p7-plan-amendment", fixture, [base, "plan", "wi"], {}, 1, "AMENDMENT_DIFF.patch"
    fixture, base = p7("impl-2.2")
    yield "p7-implementation-rerun", fixture, [base, "implementation", "wi"], {}, 2, None
    fixture, base = p7("impl-2.2")
    yield "p7-post-fix-changes", fixture, [base, "post-fix", "wi"], {
        f"{SCOPED}/CHANGES_SINCE_REVIEW.md": "stage: implementation\nprior evidence\n",
    }, 1, "CHANGES_SINCE_REVIEW.md"
    fixture, base = p7("impl-2.2")
    yield "p7-functional-inherited-manifest", fixture, [base, "functional-review", "wi"], {}, 1, None
    for name, source, stage in [
        ("p9b-plan", "protocol-p9b-inflight-withdraw-plan-s3-published-next", "plan"),
        ("p9c-implementation", "protocol-p9c-cli-h22-s32-r26-next-launch", "implementation"),
        ("p9d-functional", "protocol-p9d-auto-s28-r28a-reconcile-progress", "functional-review"),
    ]:
        fixture = source_case(source)["repo"]
        bundle = f"{SCOPED}/current/MANIFEST.md"
        base = next(line.split(": ", 1)[1] for line in fixture["untracked"][bundle].splitlines()
                    if line.startswith("base_commit: "))
        yield name, fixture, [base, stage, "wi"], {}, 1, None


def metadata(cwd):
    entries = {}
    for path in cwd.rglob("*"):
        rel = path.relative_to(cwd)
        if rel.parts[0] == ".git":
            continue
        info = path.lstat()
        body = (os.readlink(path) if stat.S_ISLNK(info.st_mode) else
                path.read_bytes() if stat.S_ISREG(info.st_mode) else None)
        entries[str(rel)] = stat.S_IMODE(info.st_mode), stat.S_IFMT(info.st_mode), body
    return entries


def inspect(cwd, env):
    return [subprocess.check_output(["git", *args], cwd=cwd, env=env) for args in (
        ["status", "--short", "-z"], ["ls-files", "--stage", "-z"],
    )]


def replay(side, work, binary, script, args, env, trace, initial, live_mtime):
    cwd = work / "cwd"
    if cwd.exists():
        shutil.rmtree(cwd)
    shutil.copytree(initial, cwd, symlinks=True)
    env = env.copy()
    if not live_mtime:
        env["PARITY_G2_ARCHIVE_MTIME"] = "946684800"
    if side == "python" and trace is not None:
        env["PARITY_G2_TRACE"] = str(trace)
    rc = subprocess.run([sys.executable, ADAPTER, side, script, binary, *args], cwd=cwd,
                        env=env, capture_output=True, timeout=30)
    snapshot = rc.returncode, TOKEN.sub(b"<uuid-hex>", rc.stdout), rc.stderr, metadata(cwd), inspect(cwd, env)
    output = work / side
    if output.exists():
        shutil.rmtree(output)
    cwd.rename(output)
    return snapshot


def generated(tree):
    return [entry[2].split(b"generated: ", 1)[1].splitlines()[0]
            for name, entry in sorted(tree.items())
            if name.endswith("/CHANGED_FILES.txt") and isinstance(entry[2], bytes)
            and b"generated: " in entry[2]]


def compare(name, fixture, argv, extras, rounds, archive_member, opt, script):
    with tempfile.TemporaryDirectory(prefix=f"g2-{name}-", dir=opt.scratch) as root:
        work = Path(root)
        src = work / "baseline"
        home = work / "home"
        src.mkdir()
        home.mkdir()
        (home / "empty-gitconfig").touch()
        env = hermetic_env(argparse.Namespace(env={}), home, {"GIT_CEILING_DIRECTORIES": str(work)})
        built = build_repo(name, parse_repo(name, fixture), src, env)
        argv = substitute_shas(argv, sha_labels(built))
        for filename, contents in extras.items():
            dest = src / filename
            if contents is None:
                dest.mkdir(parents=True, exist_ok=True)
            else:
                dest.parent.mkdir(parents=True, exist_ok=True)
                dest.write_text(contents)
        if (src / "script.sh").exists():
            (src / "script.sh").chmod(0o751)
        trace = opt.trace_dir / f"{name}.trace" if opt.trace_dir else None
        py, rs = [], []
        for n in range(rounds):
            if n:
                # Replay each side over its own preceding generation in the original path.
                for side in ("python", "rust"):
                    initial = work / f"{side}-previous"
                    if initial.exists():
                        shutil.rmtree(initial)
                    (work / side).rename(initial)
            for _ in range(5):
                time.sleep(1.015 - time.time() % 1)
                a, b = [replay(side, work, opt.binary, script, argv, env, trace,
                               work / f"{side}-previous" if n else src, opt.live_mtime)
                        for side in ("python", "rust")]
                if a == b or a[:3] != b[:3] or generated(a[3]) == generated(b[3]):
                    break
            py.append(a)
            rs.append(b)
            if a != b or a[0]:
                break
        for n, (a, b) in enumerate(zip(py, rs), 1):
            if a[:3] != b[:3]:
                for label, item in (("Python", a), ("Rust", b)):
                    print(f"{label} run {n}: {item[:3]!r}")
            if a[3] != b[3]:
                for path in sorted(a[3].keys() | b[3].keys()):
                    if a[3].get(path) != b[3].get(path):
                        print(f"run {n}: tree differs at {path!r}")
            if a[4] != b[4]:
                print(f"run {n}: Git status or index entries differ")
        if py != rs or len(py) != rounds or any(a[0] for a in py):
            print(f"FAIL {name}", flush=True)
            return False
        root = work / "rust" / (SCOPED if len(argv) == 3 else ".ai-review")
        archive = root / "review-bundle.tar.gz"
        names = subprocess.check_output(["tar", "-tzf", archive], env=env).splitlines()
        assert b"current/" in names
        if archive_member:
            assert archive_member.encode() in names
        print(f"PASS {name} ({rounds} generations, {archive.stat().st_size} archive bytes)", flush=True)
        return True


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--scratch", type=Path, required=True)
    parser.add_argument("--binary", type=Path, default=ROOT / "rust/target/debug/workflow")
    parser.add_argument("--trace-dir", type=Path)
    parser.add_argument("--only", action="append")
    parser.add_argument("--live-mtime", action="store_true", help="use tar timestamps from the fixture, without TAR_OPTIONS")
    opt = parser.parse_args()
    opt.scratch = opt.scratch.resolve()
    opt.scratch.mkdir(parents=True, exist_ok=True)
    opt.binary = opt.binary.resolve()
    if opt.trace_dir:
        opt.trace_dir = opt.trace_dir.resolve()
        opt.trace_dir.mkdir(parents=True, exist_ok=True)
    script = frozen_scripts() / "prepare-ai-review.sh"
    results = [compare(*case, opt, script) for case in fixture_cases()
               if opt.only is None or case[0] in opt.only]
    print(f"{sum(results)}/{len(results)} paired fixtures passed")
    return int(not results or not all(results))


if __name__ == "__main__":
    sys.exit(main())
