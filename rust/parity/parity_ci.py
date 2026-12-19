"""Run and verify parity shards and bytecode proofs."""
import argparse
import contextlib
import json
import os
import subprocess
import sys
import sysconfig
import tempfile
import time
import traceback
from datetime import datetime, timezone
from pathlib import Path

import fingerprint
import oracle
import parity
from recordings import (EMPTY, MANIFEST, SHA, audit_reason, case_digest, live_reasons,
                        load_manifest, matches, read_json, require, require_bytecode_proof)

GREEN = {"PASS", "DIVERGED"}
STATUSES = GREEN | {"FAIL", "ERROR", "SKIP"}


class ShardTimings:
    """Append independent JSON records without feeding them to verdict report readers."""

    def __init__(self, directory, shard):
        self.path = directory / f"timing-{shard[0]}.jsonl"
        self.shard = f"{shard[0]}/{shard[1]}"
        try:
            directory.mkdir(parents=True, exist_ok=True)
            self.path.write_text("", encoding="utf-8")
        except OSError as exc:
            print(f"WARNING: cannot initialize shard timings: {exc}", file=sys.stderr)

    def emit(self, record):
        record = {"shard": self.shard, **record}
        line = json.dumps(record, sort_keys=True)
        if record["type"] == "phase":
            print(f"parity-timing {line}", flush=True)
        try:
            with self.path.open("a", encoding="utf-8") as stream:
                stream.write(line + "\n")
        except OSError as exc:
            print(f"WARNING: cannot write shard timings: {exc}", file=sys.stderr)

    @contextlib.contextmanager
    def phase(self, name, **fields):
        start_utc = datetime.now(timezone.utc).isoformat()
        start = time.monotonic()
        try:
            yield
        finally:
            elapsed = time.monotonic() - start
            self.emit({"type": "phase", "phase": name, "start_utc": start_utc,
                       "end_utc": datetime.now(timezone.utc).isoformat(),
                       "elapsed_seconds": elapsed, **fields})

    @contextlib.contextmanager
    def capture_reports(self):
        original = parity.write_report

        def write(path, command, target, shard, rows, counts, code, seconds, metadata):
            with self.phase("report_writing", command=command,
                            bytecode=metadata.get("bytecode", False)):
                original(path, command, target, shard, rows, counts, code, seconds, metadata)
            try:
                with self.path.open("a", encoding="utf-8") as stream:
                    for case_id, _status, elapsed in rows:
                        record = {"type": "case", "shard": self.shard, "command": command,
                                  "bytecode": metadata.get("bytecode", False),
                                  "case_id": case_id, "elapsed_ms": round(elapsed * 1000)}
                        stream.write(json.dumps(record, sort_keys=True) + "\n")
            except OSError as exc:
                print(f"WARNING: cannot write case timings: {exc}", file=sys.stderr)

        parity.write_report = write
        try:
            yield
        finally:
            parity.write_report = original


def git(repo, *args):
    return fingerprint.output(["git", "-C", str(repo), *args])


def run_source(repo, env=os.environ):
    head = git(repo, "rev-parse", "HEAD")
    require(env.get("GITHUB_SHA", head) == head, "checked-out HEAD differs from GITHUB_SHA")
    return {"run_id": env.get("GITHUB_RUN_ID"), "head_sha": head,
            "event": env.get("GITHUB_EVENT_NAME"), "ref": env.get("GITHUB_REF")}


def is_full(event, force_full, proof):
    return event == "schedule" or force_full or proof


def diff_cases(target, cases, event):
    """Return case IDs from the event's diff, or None if the PR diff failed."""
    if event not in {"pull_request", "push"}:
        return set()
    try:
        if event == "pull_request":
            return parity.changed_own_cases(target, cases, "HEAD^1", "HEAD")
        _, reasons, ids, _ = parity.changed_cases(target, "HEAD^1", "HEAD")
        for reason in reasons:
            print(reason)
        return set(ids)
    except (OSError, ValueError, parity.HarnessError) as exc:
        print(f"WARNING: parity diff unavailable: {exc}", file=sys.stderr)
        if event == "pull_request":
            return None
        return {case.id for case in cases}


def select_live(cases, manifest, current, algorithm, changed, full, *, event, audit):
    if event == "pull_request" and not (full or audit):
        if changed is None:
            return {case.id: "diff-unavailable" for case in cases}
        return {case.id: "own-directory" for case in cases if case.id in changed}
    return live_reasons(cases, manifest, current, algorithm, touched=changed, force_full=full, audit=audit)


def load_for_selection(path):
    try:
        return load_manifest(path)
    except (OSError, ValueError, TypeError) as exc:
        print(f"WARNING: recording manifest unavailable: {exc}", file=sys.stderr)
        return EMPTY


def prepare_bytecode():
    require(sys.flags.optimize == 0, "parity Python runs at optimisation level zero")
    parent = Path(os.environ["RUNNER_TEMP"])
    prefix = Path(tempfile.mkdtemp(prefix="pycache-parity-", dir=parent)).resolve()
    env = dict(os.environ, PYTHONPYCACHEPREFIX=str(prefix), PYTHONDONTWRITEBYTECODE="1")
    subprocess.run(
        [sys.executable, "-m", "compileall", "-q", "-f", "--invalidation-mode", "checked-hash",
         "-o", "0", "-x", r"/(?:test|tests|site-packages|__pycache__)/",
         sysconfig.get_path("stdlib"), str(parity.python_scripts()),
         str(parity.HERE / "adapters")], env=env, check=True,
    )
    os.environ["PYTHONPYCACHEPREFIX"] = str(prefix)


def run_shard(args, cases, source, algorithm, changed, full, *, audit=None, output=None, timings=None):
    shard = args.shard
    timings = timings or ShardTimings(args.reports, shard)
    with timings.phase("live_selection"):
        cases = parity.select_shard(cases, shard)
        current = fingerprint.probe()
        manifest = load_for_selection(args.manifest)
        live = select_live(cases, manifest, current, algorithm, changed, full,
                           event=source["event"], audit=audit)
        selected = [case for case in cases if case.id in live]
    if output:
        with output.open("a", encoding="utf-8") as stream:
            print(f"full={str(len(selected) == len(cases)).lower()}", file=stream)
    bytecode = os.environ.get("PARITY_BYTECODE") == "1"
    if args.bytecode_proof:
        # Keep the control cold with respect to the bytecode cache.
        bytecode = False
        os.environ["PARITY_BYTECODE"] = "0"
    elif bytecode:
        require_bytecode_proof()
        prepare_bytecode()
    print("live selection:", parity._counts(live.values()), flush=True)
    metadata = {"source": source, "fingerprint": current}
    status = 0
    for command, chosen in (("both", selected), ("check", cases)):
        report = args.reports / f"{command}-{shard[0]}.json"
        info = {**metadata, "bytecode": bytecode}
        if command == "both":
            info["live"] = live
            if args.bytecode_proof:
                info["trees"] = {case.id: case_digest(case, algorithm) for case in chosen}
        start = time.monotonic()
        try:
            with timings.phase(command, bytecode=bytecode), timings.capture_reports():
                status |= parity.run_suite(command, str(args.target), chosen, shard, args.jobs, True,
                                           report, info, proof=args.bytecode_proof and command == "both")
        except Exception:
            # A command-level abort still leaves the other command to run.
            traceback.print_exc()
            status = 1
        print(f"parity.py {command}: {time.monotonic() - start:.1f} s", flush=True)
    if args.bytecode_proof:
        os.environ["PARITY_BYTECODE"] = "1"
        prepare_bytecode()
        report = args.reports / "bytecode" / f"both-{shard[0]}.json"
        with timings.phase("both", bytecode=True), timings.capture_reports():
            status |= parity.run_suite(
                "both", str(args.target), cases, shard, args.jobs, True, report,
                {**metadata, "live": live, "bytecode": True,
                 "trees": {case.id: case_digest(case, algorithm) for case in cases}}, proof=True,
            )
    return status


def read_reports(directory, shards, commands, source=None, *, ignore_check=False):
    """Read exactly one report per command and shard, checking internal consistency."""
    expected = {(command, f"{i}/{shards}") for command in commands for i in range(1, shards + 1)}
    reports = {}
    for path in sorted(directory.rglob("*.json")):
        if "bytecode" in path.relative_to(directory).parts[:-1]:
            continue
        report = read_json(path)
        if ignore_check and report["command"] == "check":
            continue
        key = (report["command"], report["shard"])
        require(key in expected and key not in reports, f"{path}: unexpected or repeated shard report")
        if source is None:
            source = report["source"]
        require(isinstance(source, dict) and report["source"] == source, f"{path}: source run id, head, event or ref differs")
        fingerprint.reported_id(report["fingerprint"])
        require(type(report["bytecode"]) is bool, f"{path}: missing bytecode mode")
        rows = report["cases"]
        require(isinstance(rows, list) and all(
            isinstance(row, list) and len(row) == 3 and isinstance(row[0], str)
            and row[1] in STATUSES for row in rows
        ), f"{path}: invalid case rows")
        statuses = {cid: status for cid, status, _ in rows}
        require(len(statuses) == len(rows), f"{path}: a case ran more than once")
        summary = parity._counts(statuses.values())
        require(report["summary"] == summary, f"{path}: summary differs from case outcomes")
        code = report["exit_code"]
        require(type(code) is int and code == int(bool(summary.keys() & {"FAIL", "ERROR"})),
                f"{path}: inconsistent shard exit code")
        if key[0] == "both":
            live = report["live"]
            require(isinstance(live, dict) and live.keys() == statuses.keys() and all(
                reason in {"unstamped", "digest", "fingerprint", "touched", "forced-full", "audit-red",
                           "audit-unavailable", "own-directory", "diff-unavailable"}
                for reason in live.values()
            ), f"{path}: invalid live reasons")
        reports[key] = report, statuses
    require(reports.keys() == expected, f"missing parity reports: {sorted(expected - reports.keys())}")
    return reports


def require_coverage(statuses, cases, label, *, allow_red=False):
    want = {case.id: case for case in cases}
    require(len(want) == len(cases), f"{label}: case ids must be unique")
    require(statuses.keys() == want.keys(),
            f"{label}: missing {sorted(want.keys() - statuses.keys())[:10]}, "
            f"unexpected {sorted(statuses.keys() - want.keys())[:10]}")
    for cid, status in statuses.items():
        require(status != "SKIP" or parity.rust_argv(want[cid]) is None,
                f"{label}: ported case {cid} skipped")
        require(allow_red or status in GREEN | {"SKIP"}, f"{label}: {cid} is {status}")


def full_coverage(reports, cases, command, *, allow_red=False):
    combined = {}
    for (name, shard), (_, statuses) in reports.items():
        if name == command:
            require(not combined.keys() & statuses.keys(), f"{command} {shard}: repeated cases")
            combined.update(statuses)
    require_coverage(combined, cases, command, allow_red=allow_red)
    return combined


def verify_verdict(reports, cases, shards, manifest, algorithm, changed, full, *,
                   scripts_digest, event, audit=None):
    full_coverage(reports, cases, "check")
    count = 0
    for i in range(1, shards + 1):
        shard = f"{i}/{shards}"
        both, live_statuses = reports["both", shard]
        check, check_statuses = reports["check", shard]
        reported = both["fingerprint"]
        require(reported == check["fingerprint"], f"{shard}: fingerprints disagree")
        if reported is not None:
            require(reported["fields"]["oracle_scripts"] == scripts_digest,
                    f"{shard}: reported scripts digest differs from the verified Python tree")
        owned = parity.select_shard(cases, (i, shards))
        require_coverage(check_statuses, owned, f"check {shard}")
        live = select_live(owned, manifest, reported, algorithm, changed, full, event=event, audit=audit)
        require_coverage(live_statuses, [case for case in owned if case.id in live], f"both {shard}")
        require(both["live"] == live, f"{shard}: live reasons differ from selection")
        count += len(live)
    print(f"coverage: check ran all {len(cases)} cases, both ran exactly {count} selected cases")
    return count == len(cases)


def proof_outputs(reports, cases, bytecode):
    statuses = full_coverage(reports, cases, "both")
    outputs = {}
    for report, rows in reports.values():
        require(report["bytecode"] is bytecode, "incorrect bytecode proof mode")
        trees = report["trees"]
        require(isinstance(trees, dict) and trees.keys() == rows.keys() and all(
            matches(SHA, digest) for digest in trees.values()), "missing or invalid proof tree digests")
        evidence = report["outputs"]
        require(isinstance(evidence, dict) and evidence.keys() == rows.keys(),
                "output digests must cover every case")
        for cid, sides in evidence.items():
            require(isinstance(sides, dict) and sides.keys() == {"python", "rust"}
                    and fingerprint.is_sha256(sides["python"])
                    and (sides["rust"] is None if statuses[cid] == "SKIP"
                         else fingerprint.is_sha256(sides["rust"])),
                    f"{cid}: incomplete output digests")
        outputs.update({cid: (sides, trees[cid]) for cid, sides in evidence.items()})
    return statuses, outputs


def compare_proof(control, warmed, cases):
    old_status, old_outputs = proof_outputs(control, cases, False)
    new_status, new_outputs = proof_outputs(warmed, cases, True)
    for key, (report, _) in control.items():
        other, _ = warmed[key]
        require(report["source"] == other["source"], f"{key}: bytecode proof source differs")
        require(report["fingerprint"] is not None and report["fingerprint"] == other["fingerprint"],
                f"{key}: bytecode proof fingerprint missing or different")
    differences = sorted(cid for cid in old_status
                         if old_status[cid] != new_status[cid] or old_outputs[cid] != new_outputs[cid])
    require(not differences, f"bytecode differs for {len(differences)} case(s): {differences[:20]}")
    print(f"bytecode proof: identical verdicts and normalised output digests for {len(cases)} cases")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=("shard", "verdict", "compare"))
    parser.add_argument("reports", type=Path)
    parser.add_argument("--target", type=Path, default=parity.CASES_DIR)
    parser.add_argument("--manifest", type=Path, default=MANIFEST)
    parser.add_argument("--shard", type=parity.parse_shard)
    parser.add_argument("--shards", type=parity.positive_int, default=2)
    parser.add_argument("--jobs", type=parity.positive_int, default=1)
    parser.add_argument("--audit", help="shared completed audit watermark")
    parser.add_argument("--force-full", action="store_true")
    parser.add_argument("--bytecode-proof", action="store_true")
    parser.add_argument("--warmed", type=Path, help="bytecode reports for compare")
    args = parser.parse_args(argv)
    timings = ShardTimings(args.reports, args.shard) if args.command == "shard" and args.shard else None
    try:
        with timings.phase("setup_oracle") if timings else contextlib.nullcontext():
            cases = parity.discover(str(args.target))
            if args.command != "compare":
                scripts = parity.python_scripts()
                source = run_source(parity.REPO)
                algorithm = git(parity.REPO, "rev-parse", "--show-object-format")
        if args.command == "compare":
            require(args.warmed is not None, "compare requires --warmed")
            compare_proof(read_reports(args.reports, args.shards, ("both",), ignore_check=True),
                          read_reports(args.warmed, args.shards, ("both",)), cases)
            return 0
        with timings.phase("selection_inputs") if timings else contextlib.nullcontext():
            full = is_full(source["event"], args.force_full, args.bytecode_proof)
            changed = set() if full else diff_cases(args.target, cases, source["event"])
            manifest = load_for_selection(args.manifest)
            audit = audit_reason(args.audit, manifest)
        output = Path(os.environ["GITHUB_OUTPUT"]) if os.getenv("GITHUB_OUTPUT") else None
        if args.command == "shard":
            require(args.shard is not None, "shard requires --shard I/N")
            return run_shard(args, cases, source, algorithm, changed, full, audit=audit, output=output, timings=timings)
        reports = read_reports(args.reports, args.shards, ("both", "check"), source)
        complete = verify_verdict(reports, cases, args.shards, manifest, algorithm, changed, full,
                                  event=source["event"], audit=audit, scripts_digest=oracle.scripts_digest(
                                      scripts, ignore_bytecode=oracle.python_tree_mode() == "repo"))
        if args.bytecode_proof:
            require(args.warmed is not None, "bytecode proof requires --warmed")
            control = {key: value for key, value in reports.items() if key[0] == "both"}
            compare_proof(control, read_reports(args.warmed, args.shards, ("both",), source), cases)
        if output:
            with output.open("a", encoding="utf-8") as stream:
                print(f"full={str(complete).lower()}", file=stream)
                print(f"proof={str(args.bytecode_proof).lower()}", file=stream)
        return 0
    except (OSError, ValueError, TypeError, KeyError, subprocess.SubprocessError, parity.HarnessError) as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
