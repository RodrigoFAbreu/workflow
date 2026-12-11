"""Refresh recording stamps from downloaded main parity reports, or check them."""
import argparse
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

import parity
from fingerprint import reported_id
from parity_ci import GREEN, full_coverage, git, read_reports
from recordings import (MANIFEST, case_digest, load_manifest, require,
                        validate_manifest, validate_source)


def committed_cases(repo, target, head):
    """Read the exact case tree IDs from HEAD, including nested case directories."""
    relative = target.resolve().relative_to(repo.resolve()).as_posix()
    entries = subprocess.check_output(
        ["git", "-C", str(repo), "ls-tree", "-r", "-t", "-z", head, "--", relative],
        timeout=120,
    )
    trees = {}
    paths = []
    for entry in entries.split(b"\0"):
        if not entry:
            continue
        meta, raw = entry.split(b"\t", 1)
        _, kind, digest = meta.split()
        name = os.fsdecode(raw)
        if kind == b"tree":
            trees[name] = digest.decode("ascii")
        elif name.endswith("/case.json"):
            paths.append(name.rsplit("/", 1)[0])
    return {repo / path: trees[path] for path in paths}


def check_manifest(manifest, cases, algorithm):
    by_id = {case.id: case for case in cases}
    require(len(by_id) == len(cases), "duplicate case id")
    stale = []
    for cid, stamp in manifest["stamps"].items():
        if cid not in by_id or case_digest(by_id[cid], algorithm) != stamp["digest"]:
            stale.append(cid)
    require(not stale, f"{len(stale)} stale recording stamp(s): {stale[:20]}")
    print(f"recording manifest: {len(manifest['stamps'])} current stamps")


def write_manifest(path, data):
    validate_manifest(data)
    if path.exists() and load_manifest(path) == data:
        return
    with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", dir=path.parent, delete=False) as tmp:
        pending = Path(tmp.name)
        try:
            json.dump(data, tmp, indent=2, sort_keys=True)
            tmp.write("\n")
            tmp.close()
            pending.chmod(0o644)
            pending.replace(path)
        finally:
            pending.unlink(missing_ok=True)


def stamp(args, manifest, cases, algorithm):
    require(all((args.reports, args.run_id, args.head_sha, args.event, args.ref)),
            "stamping requires reports, --run-id, --head-sha, --event and --ref")
    source = {"run_id": args.run_id, "head_sha": args.head_sha, "event": args.event, "ref": args.ref}
    validate_source(source)
    require(source["head_sha"] == git(args.worktree, "rev-parse", "HEAD"),
            "source head SHA differs from worktree HEAD")
    reports = read_reports(args.reports, args.shards, ("both", "check"), source)
    both = full_coverage(reports, cases, "both", allow_red=True)
    check = full_coverage(reports, cases, "check", allow_red=True)
    committed = committed_cases(args.worktree, args.target, source["head_sha"])
    require(committed.keys() == {case.dir for case in cases}, "worktree corpus differs from HEAD")
    for case in cases:
        require(committed[case.dir] == case_digest(case, algorithm),
                f"{case.id}: worktree case digest differs from HEAD")
    red = {cid for results in (both, check) for cid, status in results.items()
           if status in {"FAIL", "ERROR"}}
    if red:
        previous = manifest["stamps"]
        manifest["stamps"] = {cid: stamp for cid, stamp in previous.items() if cid not in red}
        write_manifest(args.manifest, manifest)
        raise ValueError(f"source run is red; removed {len(red & previous.keys())} stamp(s), issued none")
    table, stamps = {}, {}
    by_id = {case.id: case for case in cases}
    for i in range(1, args.shards + 1):
        shard = f"{i}/{args.shards}"
        both_report, statuses = reports["both", shard]
        check_report, other = reports["check", shard]
        require(both_report["fingerprint"] == check_report["fingerprint"] and statuses == other,
                f"{shard}: both and check disagree on fingerprints or case outcomes")
        recorded = both_report["fingerprint"]
        fid = reported_id(recorded)
        require(fid is not None, f"{shard}: missing CI fingerprint")
        table[fid] = recorded["fields"]
        for cid, status in statuses.items():
            if status in GREEN:
                stamps[cid] = {"fingerprint": fid, "digest": committed[by_id[cid].dir]}
    write_manifest(args.manifest, {"source": source, "fingerprints": table, "stamps": stamps})
    print(f"recording manifest: stamped {len(stamps)} green cases from run {source['run_id']}")
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reports", type=Path, nargs="?")
    parser.add_argument("--worktree", type=Path, default=parity.REPO)
    parser.add_argument("--run-id")
    parser.add_argument("--head-sha")
    parser.add_argument("--event")
    parser.add_argument("--ref")
    parser.add_argument("--shards", type=parity.positive_int, default=2)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args(argv)
    try:
        args.worktree = args.worktree.resolve()
        args.manifest = args.worktree / MANIFEST.relative_to(parity.REPO)
        args.target = args.worktree / parity.CASES_DIR.relative_to(parity.REPO)
        manifest = load_manifest(args.manifest)
        if args.check and not manifest["stamps"]:
            print("recording manifest: 0 current stamps")
            return 0
        cases = parity.discover(str(args.target))
        algorithm = git(args.worktree, "rev-parse", "--show-object-format")
        if args.check:
            check_manifest(manifest, cases, algorithm)
            return 0
        return stamp(args, manifest, cases, algorithm)
    except (OSError, ValueError, TypeError, KeyError, subprocess.SubprocessError, parity.HarnessError) as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
