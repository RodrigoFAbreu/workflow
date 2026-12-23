"""Refresh stamps from authenticated main parity reports, or record a bytecode proof.

Each component has its own manifest: a refresh stamps one, --check validates all.

Offline --check checks self-consistency only. CI also authenticates the source
run, and PR/push selection independently runs live for changed stamp entries.
"""
import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

import components
import parity
import recordings
from actions_runs import Actions, ActionsUnavailable, FULL_MARKER, PROOF_MARKER
from fingerprint import reported_id
from parity_ci import GREEN, compare_proof, full_coverage, git, read_reports
from recordings import (PROOF, case_digest, load_manifest, read_json, require,
                        validate_manifest, validate_proof, validate_source, write_manifest)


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


def write_json(path, data):
    if path.exists() and read_json(path) == data:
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


def repository(worktree):
    if os.getenv("GITHUB_REPOSITORY"):
        return os.environ["GITHUB_REPOSITORY"]
    origin = git(worktree, "remote", "get-url", "origin")
    match = re.fullmatch(r"(?:git@github\.com:|(?:https|ssh)://(?:git@)?github\.com/)([^/]+/[^/]+)", origin)
    require(match is not None, "origin must identify the GitHub repository")
    return match[1].removesuffix(".git")


def require_verified(actions, source, marker, component):
    run, actual = actions.source_run(source["run_id"])
    require(source == actual, "recorded source head SHA, event or ref differs from Actions")
    require(run["conclusion"] == "success", "recorded source run did not succeed")
    jobs = actions.jobs(run)
    verified = actions.has_marker(jobs, "verdict", marker)
    if not verified and marker == FULL_MARKER:
        verified = actions.reported_full(run, jobs, component)
    require(verified, f"source run has no evidence of {marker.lower()}")
    require(component.is_workflow or actions.ran_full(jobs, component),
            f"source run has no full shards of {component.name}")


def check(args, manifest, cases, algorithm):
    """Validate one component's stamps, and the Workflow's bytecode proof with its own."""
    component = args.component
    label = "recording manifest" + ("" if component.is_workflow else f" ({component.name})")
    check_manifest(manifest, cases, algorithm)
    proof = validate_proof(read_json(args.proof_path)) if component.is_workflow and args.proof_path.exists() else None
    # On GitHub Actions a cited source run (or proof) must be verified: an unavailable API or a
    # missing token is an error there, never a fall back to the offline self-consistency check.
    strict = os.getenv("GITHUB_ACTIONS") == "true" and bool(manifest["source"] or proof)
    if strict and not (os.getenv("GITHUB_TOKEN") or os.getenv("GH_TOKEN")):
        raise ActionsUnavailable("on GitHub Actions the cited source run must be verified, but no token is set")
    if os.getenv("GITHUB_TOKEN") or os.getenv("GH_TOKEN"):
        try:
            actions = Actions(repository(args.worktree))
            if manifest["source"]:
                require_verified(actions, manifest["source"], FULL_MARKER, component)
            if proof:
                require_verified(actions, proof, PROOF_MARKER, component)
            print(f"{label}: {len(manifest['stamps'])} current stamps (Actions sources verified)")
            return 0
        except ActionsUnavailable as exc:
            if proof or strict:
                raise
            print(f"WARNING: {exc}", file=sys.stderr)
    print(f"{label}: {len(manifest['stamps'])} current stamps (offline: self-consistency only)")
    return 0


def report_set(args, directory, source, cases, algorithm, *, keep_live=()):
    reports = read_reports(directory, args.shards, ("both", "check"), source,
                           component=args.component.name, known=args.known)
    both = full_coverage(reports, cases, "both", allow_red=True)
    check = full_coverage(reports, cases, "check", allow_red=True)
    committed = committed_cases(args.worktree, args.target, source["head_sha"])
    require(committed.keys() == {case.dir for case in cases}, "worktree corpus differs from HEAD")
    unknown = set(keep_live) - both.keys()
    require(not unknown, f"unknown --keep-live case(s): {sorted(unknown)}")
    for case in cases:
        if case.id not in keep_live:
            if committed[case.dir] != case_digest(case, algorithm):
                files = sorted(path.relative_to(args.worktree).as_posix()
                               for path in case.dir.rglob("*") if path.is_file() or path.is_symlink())
                attributes = git(args.worktree, "check-attr", "ident", "--", *files)
                ident_files = [line.removesuffix(": ident: set")
                               for line in attributes.splitlines() if line.endswith(": ident: set")]
                message = f"{case.id}: worktree case digest differs from HEAD"
                if ident_files:
                    message += (f"; checkout expanded $Id$ through the ident attribute in: "
                                f"{', '.join(ident_files)}; suggest --keep-live {case.id}")
                require(False, message)
    red = {cid for results in (both, check) for cid, status in results.items()
           if status in {"FAIL", "ERROR"}}
    return reports, committed, red


def stamp(args, manifest, cases, algorithm, directory, source, conclusion):
    keep_live = set(args.keep_live)
    reports, committed, red = report_set(args, directory, source, cases, algorithm, keep_live=keep_live)
    if red or conclusion != "success":
        previous = manifest["stamps"]
        stamps = {cid: stamp for cid, stamp in previous.items() if cid not in red}
        used = {stamp["fingerprint"] for stamp in stamps.values()}
        data = {**manifest, "stamps": stamps,
                "fingerprints": {fid: manifest["fingerprints"][fid] for fid in used}}
        if not stamps:
            data = recordings.EMPTY
        write_manifest(args.manifest, validate_manifest(data))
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
        for cid, status in statuses.items():
            if status in GREEN and cid not in keep_live:
                table[fid] = recorded["fields"]
                stamps[cid] = {"fingerprint": fid, "digest": committed[by_id[cid].dir]}
    data = {"source": source, "fingerprints": table, "stamps": stamps}
    write_manifest(args.manifest, validate_manifest(data))
    print(f"recording manifest: stamped {len(stamps)} green cases from run {source['run_id']}")
    if keep_live:
        print(f"recording manifest: left unstamped at operator request: {', '.join(sorted(keep_live))}")
    return 0


def record_proof(args, cases, algorithm, directory, source, conclusion):
    data = {"source": source, "result": conclusion}
    validate_proof(data)
    reports, committed, red = report_set(args, directory, source, cases, algorithm)
    require(not red, "bytecode proof contains red cases")
    control = {key: value for key, value in reports.items() if key[0] == "both"}
    warmed_dirs = sorted(p for p in directory.rglob("bytecode") if p.is_dir())
    with tempfile.TemporaryDirectory() as tmp:
        warmed = Path(tmp)
        for i, folder in enumerate(warmed_dirs):
            shard = warmed / str(i)
            shard.mkdir()
            for report in folder.glob("*.json"):
                (shard / report.name).write_bytes(report.read_bytes())
        compare_proof(control, read_reports(warmed, args.shards, ("both",), source, known=args.known), cases)
    trees = {case.id: committed[case.dir] for case in cases}
    require(all(trees[cid] == digest for report, _ in control.values()
                for cid, digest in report["trees"].items()), "bytecode proof case trees differ from HEAD")
    write_json(args.proof_path, data)
    print(f"recorded green bytecode proof from run {source['run_id']}")
    return 0


def refresh(args, manifest, cases, algorithm):
    head = git(args.worktree, "rev-parse", "HEAD")
    if args.offline_reports:
        require(not args.record_bytecode_proof, "bytecode proof recording requires authenticated reports")
        source = {"run_id": args.run_id, "head_sha": args.head_sha, "event": args.event, "ref": args.ref}
        validate_source(source)
        require(source["head_sha"] == head, "source head SHA differs from worktree HEAD")
        ensure_new_enough(manifest, source)
        return stamp(args, manifest, cases, algorithm, args.offline_reports, source, "success")
    require(not any((args.head_sha, args.event, args.ref)),
            "--head-sha, --event and --ref are only for --offline-reports tests")
    actions = Actions(repository(args.worktree))
    run, source = actions.source_run(args.run_id)
    require(source["head_sha"] == head, "source head SHA differs from worktree HEAD")
    if args.record_bytecode_proof:
        require_verified(actions, source, PROOF_MARKER, args.component)
    else:
        ensure_new_enough(manifest, source)
        require(not actions.latest_red(int(source["run_id"]), stamping=True, component=args.component),
                "a later red full main run supersedes the source run")
    with tempfile.TemporaryDirectory() as tmp:
        directory = Path(tmp)
        actions.download_reports(args.run_id, directory)
        if args.record_bytecode_proof:
            return record_proof(args, cases, algorithm, directory, source, run["conclusion"])
        return stamp(args, manifest, cases, algorithm, directory, source, run["conclusion"])


def ensure_new_enough(manifest, source):
    previous = manifest["source"]
    require(previous is None or int(source["run_id"]) >= int(previous["run_id"]),
            "source run is older than the manifest's source run")


def inputs(args):
    """The manifest and cases of `args.component` in the worktree."""
    args.manifest, args.target = args.component.manifest, args.component.cases
    manifest = load_manifest(args.manifest)
    cases = (parity.discover(str(args.target), None if args.component.is_workflow else args.component)
             if manifest["stamps"] or not args.check else [])
    return manifest, cases


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--offline-reports", type=Path, help="test fixtures only, never for real stamping")
    parser.add_argument("--worktree", type=Path, default=parity.REPO)
    parser.add_argument("--run-id")
    parser.add_argument("--head-sha")
    parser.add_argument("--event")
    parser.add_argument("--ref")
    parser.add_argument("--component", help="the component to refresh (default workflow); --check covers every one")
    parser.add_argument("--shards", type=parity.positive_int, help="default: the component's shard count")
    parser.add_argument("--keep-live", action="append", default=[], metavar="CASE_ID",
                        help="leave a case unstamped while still requiring full green reports (repeatable)")
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--check", action="store_true")
    modes.add_argument("--record-bytecode-proof", action="store_true")
    args = parser.parse_args(argv)
    try:
        require(not args.keep_live or not (args.check or args.record_bytecode_proof),
                "--keep-live is only for stamp refreshes")
        require(not args.check or args.component is None, "--check covers every component")
        args.worktree = args.worktree.resolve()
        args.proof_path = args.worktree / PROOF.relative_to(parity.REPO)
        algorithm = git(args.worktree, "rev-parse", "--show-object-format")
        found = components.discover(args.worktree / components.HARNESS)
        args.known = found.keys()
        name = args.component or components.WORKFLOW
        require(name in found, f"unknown component: {name}")
        require(name == components.WORKFLOW or not args.record_bytecode_proof,
                "the bytecode proof is the workflow's")
        if args.check:
            require(args.offline_reports is None, "--check does not accept report fixtures")
            for args.component in found.values():
                check(args, *inputs(args), algorithm)
            return 0
        args.component = found[name]
        args.shards = args.shards or args.component.shards
        return refresh(args, *inputs(args), algorithm)
    except (OSError, ValueError, TypeError, KeyError, subprocess.SubprocessError, parity.HarnessError) as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
