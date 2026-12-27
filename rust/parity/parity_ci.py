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
from typing import NamedTuple

import components
import fingerprint
import live_plan
import oracle
import parity
from recordings import (EMPTY, SHA, case_digest, live_reasons,
                        load_manifest, matches, read_json, require, require_bytecode_proof, unique_object)

GREEN = {"PASS", "DIVERGED"}
STATUSES = GREEN | {"FAIL", "ERROR", "SKIP"}


class ShardTimings:
    """Append independent JSON records without feeding them to verdict report readers."""

    def __init__(self, directory, shard, component):
        self.path = directory / f"timing-{component.shard_id(shard[0])}.jsonl"
        self.shard = f"{shard[0]}/{shard[1]}"
        self.component = component.name
        try:
            directory.mkdir(parents=True, exist_ok=True)
            self.path.write_text("", encoding="utf-8")
        except OSError as exc:
            print(f"WARNING: cannot initialize shard timings: {exc}", file=sys.stderr)

    def emit(self, record):
        record = {"component": self.component, "shard": self.shard, **record}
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
                        record = {"type": "case", "component": self.component, "shard": self.shard, "command": command,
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


def printable(text):
    """One line of plain text: a changed path may hold a line break or bytes that are not UTF-8."""
    return "".join(c if c.isprintable() else c.encode("unicode_escape").decode("ascii") for c in text)


def announce_full_run(component, reasons):
    """Warn on the run page, without failing, that a pull request needs a full run to merge."""
    shown = [printable(reason) for reason in reasons[:10]]
    if len(reasons) > 10:
        shown.append(f"... {len(reasons) - 10} more")
    message = (f"{component.name}: a force_full run on the integrated candidate is needed before the merge. "
               "This pull request ran live only the cases whose own directory changed.")
    # "%" starts an escape in a workflow command.
    print("::warning title=Full parity run needed::" + (message + " " + "; ".join(shown)).replace("%", "%25"),
          flush=True)
    if os.getenv("GITHUB_STEP_SUMMARY"):
        try:
            with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as stream:
                print(f"**Full parity run needed.** {message}\n", file=stream)
                for reason in shown:
                    print("- `" + reason.replace("`", "'") + "`", file=stream)
                print(file=stream)
        except OSError as exc:
            print(f"WARNING: cannot write the job summary: {exc}", file=sys.stderr)


class Diff(NamedTuple):
    every: bool    # the change reaches what every case runs
    reasons: list
    ids: set       # every case that it can affect
    own: set       # the cases whose own directory changed


def fetch_commit(repo, sha, attempts=3):
    """Make a commit's tree available in a shallow checkout; its history is not needed for a diff."""
    if not matches(SHA, sha):
        raise parity.HarnessError(f"not a commit id: {sha!r}")
    command = ["git", "-C", str(repo)]
    for attempt in range(attempts + 1):
        found = subprocess.run([*command, "cat-file", "-e", sha + "^{commit}"], capture_output=True, timeout=60)
        if found.returncode == 0:
            return
        if attempt < attempts:
            fetched = subprocess.run([*command, "fetch", "--quiet", "--no-tags", "--depth=1", "origin", sha],
                                     stdin=subprocess.DEVNULL, capture_output=True, timeout=300)
            if fetched.returncode:
                print(printable(fetched.stderr.decode("utf-8", "replace").strip()), file=sys.stderr)
    raise parity.HarnessError(f"commit {sha} could not be fetched")


def read_diff(target, cases, event, base):
    """The Diff from the base tip of a pull request, or from a push's green `base`; None if it failed."""
    try:
        if event == "push":
            fetch_commit(Path(target).resolve(), base)
        else:
            base = "HEAD^1"
        every, reasons, ids, _ = parity.changed_cases(target, base, "HEAD")
        diff = Diff(every, reasons, set(ids), parity.changed_own_cases(target, cases, base, "HEAD"))
    except (OSError, ValueError, subprocess.SubprocessError, parity.HarnessError) as exc:
        print(f"WARNING: parity diff unavailable: {exc}", file=sys.stderr)
        return None
    for reason in reasons:
        print(printable(reason))
    return diff


def select_live(cases, manifest, current, algorithm, changed, whole):
    """{case id: reason} of the cases to run live. `whole` is the reason for every case, or None;
    `changed` is what the diff selects, or None when the recording stamps decide."""
    if whole:
        return {case.id: whole for case in cases}
    if changed is None:
        return live_reasons(cases, manifest, current, algorithm)
    return {case.id: changed[case.id] for case in cases if case.id in changed}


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


def run_shard(args, cases, source, algorithm, changed, whole, *, output=None, timings=None):
    shard, component = args.shard, cases[0].component
    timings = timings or ShardTimings(args.reports, shard, component)
    with timings.phase("live_selection"):
        cases = parity.select_shard(cases, shard)
        current = fingerprint.probe(component=component)
        manifest = load_for_selection(args.manifest)
        live = select_live(cases, manifest, current, algorithm, changed, whole)
        selected = [case for case in cases if case.id in live]
    if output:
        with output.open("a", encoding="utf-8") as stream:
            print(f"full={str(len(selected) == len(cases)).lower()}", file=stream)
    bytecode = os.environ.get("PARITY_BYTECODE") == "1"
    if not component.is_workflow:
        # The bytecode proof covers the Workflow alone, so nothing else runs precompiled.
        bytecode = False
        os.environ["PARITY_BYTECODE"] = "0"
    elif args.bytecode_proof:
        # Keep the control cold with respect to the bytecode cache.
        bytecode = False
        os.environ["PARITY_BYTECODE"] = "0"
    elif bytecode:
        require_bytecode_proof()
        prepare_bytecode()
    print("live selection:", parity._counts(live.values()), flush=True)
    metadata = {"component": component.name, "source": source, "fingerprint": current}
    status = 0
    for command, chosen in (("both", selected), ("check", cases)):
        report = args.reports / f"{command}-{component.shard_id(shard[0])}.json"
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


def read_reports(directory, shards, commands, source=None, *, ignore_check=False,
                 component=components.WORKFLOW, known=None):
    """Read a component's reports: exactly one per command and shard, internally consistent.

    A report without a component is the Workflow's. Another component's report is skipped, and
    refused when `known` is given and does not name it."""
    expected = {(command, f"{i}/{shards}") for command in commands for i in range(1, shards + 1)}
    reports = {}
    for path in sorted(directory.rglob("*.json")):
        if "bytecode" in path.relative_to(directory).parts[:-1]:
            continue
        report = read_json(path)
        require(isinstance(report, dict), f"{path}: not a shard report")
        name = report.get("component", components.WORKFLOW)
        require(isinstance(name, str) and (known is None or name in known), f"{path}: unknown component {name!r}")
        if name != component:
            continue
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
                           "audit-unavailable", "audit-stale", "own-directory", "changed-input",
                           "diff-unavailable", "no-green-base", "release"}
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


def verify_verdict(reports, cases, shards, manifest, algorithm, changed, whole, *, scripts_digest):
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
        live = select_live(owned, manifest, reported, algorithm, changed, whole)
        if both["live"] == {case.id: "diff-unavailable" for case in owned}:
            live = both["live"]  # this shard could not read the diff and ran its whole slice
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


def component_audit(text, name):
    """A component's state in the audit job output, a JSON object keyed by component."""
    try:
        data = json.loads(text, object_pairs_hook=unique_object)
        value = data[name]
    except (ValueError, TypeError, KeyError):
        return "unavailable"
    return value if isinstance(value, str) else "unavailable"


def selection(args, component, cases, target, source, every_reasons=None):
    """What decides a component's live cases, the same for its shards and the verdict: (changed,
    whole, manifest) for `select_live`. `every_reasons` receives why a pull request needs a full run."""
    inputs = {"event": source["event"], "forced": args.force_full or args.bytecode_proof, "release": args.release,
              "audit": None if args.audit is None else component_audit(args.audit, component.name),
              "base": args.base, "workflow": component.is_workflow}
    which, whole = live_plan.decide(**inputs)
    diff = None
    if which == live_plan.CHANGED:
        diff = read_diff(target, cases, source["event"], args.base)
        which, whole = live_plan.decide(**inputs, every=diff and diff.every)
    changed = None
    if which in (live_plan.CHANGED, live_plan.OWN):
        changed = dict.fromkeys(diff.own, "own-directory")
        if which == live_plan.CHANGED:
            changed = {**dict.fromkeys(diff.ids, "changed-input"), **changed}
        else:
            print("every case is affected: this run covers live only the cases whose own directory changed, "
                  "and a force_full dispatch is needed before the merge")
            if every_reasons is not None:
                every_reasons.extend(diff.reasons)
    print(f"live: {which}" + (f" ({whole})" if whole else ""), flush=True)
    return changed, whole, load_for_selection(args.manifest or component.manifest)


def verdict(args, found, source, algorithm):
    """Verify every component's reports; returns whether all of them ran in full."""
    complete = True
    for component in found.values():
        print(f"component {component.name}:", flush=True)
        target = args.target or component.cases
        cases = parity.discover(str(target))
        tree = parity.python_tree(component)
        every_reasons = []
        changed, whole, manifest = selection(args, component, cases, target, source, every_reasons)
        if every_reasons:
            announce_full_run(component, every_reasons)
        shards = args.shards or component.shards
        reports = read_reports(args.reports, shards, ("both", "check"), source,
                               component=component.name, known=found)
        complete &= verify_verdict(reports, cases, shards, manifest, algorithm, changed, whole,
                                   scripts_digest=oracle.scripts_digest(
                                       tree, ignore_bytecode=component.is_workflow
                                       and oracle.python_tree_mode() == "repo"))
        if args.bytecode_proof and component.is_workflow:
            require(args.warmed is not None, "bytecode proof requires --warmed")
            control = {key: value for key, value in reports.items() if key[0] == "both"}
            compare_proof(control, read_reports(args.warmed, shards, ("both",), source, known=found), cases)
    return complete


def compare(args, component):
    require(args.warmed is not None, "compare requires --warmed")
    cases = parity.discover(str(args.target or component.cases))
    shards = args.shards or component.shards
    compare_proof(read_reports(args.reports, shards, ("both",), ignore_check=True),
                  read_reports(args.warmed, shards, ("both",)), cases)
    return 0


def shard(args, component, output):
    require(args.shard is not None, "shard requires --shard I/N")
    timings = ShardTimings(args.reports, args.shard, component)
    args.target = args.target or component.cases
    with timings.phase("setup_oracle"):
        cases = parity.discover(str(args.target))
        parity.python_tree(component)
        source = run_source(parity.REPO)
        algorithm = git(parity.REPO, "rev-parse", "--show-object-format")
    with timings.phase("selection_inputs"):
        changed, whole, _ = selection(args, component, cases, args.target, source)
    args.manifest = args.manifest or component.manifest
    args.bytecode_proof = args.bytecode_proof and component.is_workflow
    return run_shard(args, cases, source, algorithm, changed, whole, output=output, timings=timings)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=("shard", "verdict", "compare"))
    parser.add_argument("reports", type=Path)
    parser.add_argument("--component", help="shard: its component (default workflow); the verdict covers them all")
    parser.add_argument("--target", type=Path,
                        help="cases directory (default: the component's); the run then has this one component")
    parser.add_argument("--manifest", type=Path, help="recording manifest (default: the component's)")
    parser.add_argument("--shard", type=parity.parse_shard)
    parser.add_argument("--shards", type=parity.positive_int, help="shard count (default: the component's)")
    parser.add_argument("--jobs", type=parity.positive_int, default=1)
    parser.add_argument("--audit", help="the state of main's full live runs, a JSON object keyed by component")
    parser.add_argument("--base", help="a push: the last commit of main whose run ended green (default: none)")
    parser.add_argument("--release", action="store_true", help="this commit will publish a release")
    parser.add_argument("--force-full", action="store_true")
    parser.add_argument("--bytecode-proof", action="store_true")
    parser.add_argument("--warmed", type=Path, help="bytecode reports for compare")
    args = parser.parse_args(argv)
    try:
        found = components.discover()
        require(args.command == "shard" or args.component is None, "--component is only for shard")
        name = args.component or components.WORKFLOW
        require(name in found, f"unknown component: {name}")
        output = Path(os.environ["GITHUB_OUTPUT"]) if os.getenv("GITHUB_OUTPUT") else None
        if args.command == "shard":
            return shard(args, found[name], output)
        if args.command == "compare":
            return compare(args, found[name])
        if args.target is not None:
            found = {name: found[name]}
        source = run_source(parity.REPO)
        algorithm = git(parity.REPO, "rev-parse", "--show-object-format")
        complete = verdict(args, found, source, algorithm)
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
