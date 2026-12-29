#!/usr/bin/env python3
"""Which files of the repository each case of a component really opens, and whether the change
selection knows it (README.md, "Components").

    trace_uses.py record CASES --out FILE [--shard I/N] [--cases-from FILE] [--jobs N]
    trace_uses.py compare CASES FILE... [--partial]

`record` runs both sides of every case under strace and writes what they opened, and whether the
case still passed. `compare` reads the files of all shards. For each file that a case opened it asks
what the selection says about a change of that file; when the case is not selected, that is a fault
and the exit status is 1. So is a case that did not pass under strace, one that was not recorded
(without --partial). The rule and the cases are those of HEAD, which the working tree has to match.
`compare` refuses a record made with another tree of rust/parity; the commit itself may differ.

This needs strace 5.3 or newer. The programs are those of `parity.py both` (PARITY_RUST_TARGET).
"""
import argparse
import json
import re
import shutil
import subprocess
import sys
import tempfile
import time
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import component_uses  # noqa: E402
import components  # noqa: E402
import parity  # noqa: E402

STRACE = ["strace", "-ff", "--seccomp-bpf", "-qq", "-y", "-z", "-e", "trace=open,openat,openat2", "-e", "signal=none"]
#: The path that `-y` prints for the descriptor that a successful call returns.
OPENED_RX = re.compile(r"= \d+<(/.*?)>(?:\(deleted\))?$")
ESCAPE_RX = re.compile(r"\\([0-7]{1,3}|.)")
COMPILED_RX = re.compile(r"__pycache__/([^/]+?)\.[^/.]+(?:\.opt-\d)?\.pyc$")


def unescape(text):
    """strace's escapes in a path, undone."""
    plain = {"n": "\n", "t": "\t", "r": "\r", "v": "\v", "f": "\f"}
    raw = ESCAPE_RX.sub(lambda m: chr(int(m[1], 8)) if m[1].isdigit() else plain.get(m[1], m[1]), text)
    return raw.encode("latin-1", "replace").decode("utf-8", "surrogateescape")


def opened(folder, repo):
    """The repository files, relative to `repo`, that the traces in a folder show as opened."""
    found, top = set(), str(repo) + "/"
    for trace in Path(folder).iterdir():
        for line in trace.read_text("latin-1").split("\n"):
            match = OPENED_RX.search(line)
            path = unescape(match[1]) if match else ""
            if path.startswith(top):
                found.add(COMPILED_RX.sub(r"\1.py", path[len(top):]))
    return sorted(path for path in found
                  if not path.startswith(("rust/target/", ".git/")) and not (repo / path).is_dir())


def traced(case, repo):
    """The record of one case: {side: files}, and the status of the comparison."""
    record, plain, started = {"files": {}}, case.command, time.monotonic()
    with tempfile.TemporaryDirectory(prefix="trace-") as top:
        def command(side, shas=None):
            found = plain(side, shas)
            if found is None or (side == "rust" and not parity.rust_available(found[0])):
                return None
            folder = Path(top, side)
            folder.mkdir(exist_ok=True)
            return [*STRACE, "-o", str(folder / "t"), "--", *found[0]], found[1]

        case.command = command
        try:
            status, detail = parity.cmd_both(case)[:2]
        except parity.HarnessError as exc:
            status, detail = "ERROR", str(exc)
        for side in ("python", "rust"):
            if Path(top, side).is_dir():
                record["files"][side] = opened(Path(top, side), repo)
    record.update(status=status, seconds=round(time.monotonic() - started, 1))
    if status not in ("PASS", "DIVERGED"):
        record["detail"] = str(detail)[:2000]
    return record


def head(repo):
    """The commit at HEAD, and the tree of the harness in it."""
    changed = parity._git_out(repo, "status", "--porcelain", "--", "rust/parity")
    if changed:
        raise parity.HarnessError("the working tree differs from HEAD:\n" + changed.decode("utf-8", "replace"))
    return parity._git_out(repo, "rev-parse", "HEAD", "HEAD:" + components.HARNESS).decode("ascii").split()


def record(args):
    if shutil.which("strace") is None:
        raise parity.HarnessError("strace is not installed")
    cases = parity.discover(args.cases)
    if args.cases_from:
        cases = parity.select_listed(cases, parity.read_cases_from(args.cases_from), args.cases_from, args.cases)
    if args.shard:
        cases = parity.select_shard(cases, parity.parse_shard(args.shard))
    (revision, tree), component = head(parity.REPO), cases[0].component
    parity.python_tree(component)
    parity.run_root()
    with ThreadPoolExecutor(args.jobs) as pool:
        records = dict(zip([case.id for case in cases], pool.map(lambda case: traced(case, parity.REPO), cases)))
    Path(args.out).write_text(json.dumps(
        {"component": component.name, "revision": revision, "tree": tree, "cases": records}, indent=1) + "\n", "utf-8")
    print("%s: recorded %d case(s): %s" % (args.out, len(records), dict(Counter(r["status"] for r in records.values()))))
    return 0


def judge(records, uses, folder, shadowed=()):
    """(faults, outside): the faults of the records as lines, and {file: number of cases} of the
    opened files that belong neither to the component nor to the shared harness."""
    faults, outside, rule = [], Counter(), {}
    harness = components.HARNESS + "/"

    def selected(path):
        inside = path[len(folder):]
        if inside.startswith("cases/"):
            ids = {part for part in inside.split("/")[1:-1] if part in uses.ids}
            return ids.union(*(uses.readers(case) for case in ids)) if ids else uses.cases
        if inside.startswith(component_uses.FOLDERS):
            cases, _ = parity.helper_selection(inside, None, b"", uses, shadowed)
            return uses.cases if cases is None else cases
        if inside == "README.md" or parity.HARNESS_INERT_RX.fullmatch(inside) or inside.startswith("defects/"):
            return set()
        return uses.cases

    for case, entry in sorted(records.items()):
        if entry["status"] not in ("PASS", "DIVERGED") or set(entry["files"]) != {"python", "rust"}:
            faults.append("%s: no complete run (%s): %s" % (case, entry["status"], entry.get("detail", "a side is missing")))
        elsewhere = set()
        for side, files in sorted(entry["files"].items()):
            for path in files:
                if path.startswith(folder):
                    if path not in rule:
                        rule[path] = selected(path)
                    if case not in rule[path]:
                        faults.append("%s: its %s side opened %s, which does not select it" % (case, side, path))
                elif components.path_owner(path, components.known_at(parity.REPO, ("HEAD",)) if path.startswith(
                        harness + components.FOLDER) else (), harness) is not None:
                    faults.append("%s: its %s side opened %s of another component" % (case, side, path))
                elif not path.startswith(harness):
                    elsewhere.add(path)
        outside.update(elsewhere)
    return faults, outside


def compare(args):
    component = parity.owner(Path(args.cases).resolve())
    if component.is_workflow:
        raise parity.HarnessError("the Workflow's selection does not go by component_uses")
    (revision, tree), records = head(parity.REPO), {}
    for name in args.files:
        part = json.loads(Path(name).read_text("utf-8"))
        if (part["component"], part.get("tree")) != (component.name, tree):
            raise parity.HarnessError("%s records %s with the tree %s of %s, not %s with %s" % (
                name, part["component"], part.get("tree"), components.HARNESS, component.name, tree))
        records.update(part["cases"])
    folder = component.rel + "/"
    uses = component_uses.read(parity.REPO, revision, folder)
    shadowed = {entry.name.split(".")[0] for entry in parity.python_tree(component).iterdir()}
    faults, outside = judge(records, uses, folder, shadowed)
    missing = sorted(uses.cases - set(records))
    if missing and not args.partial:
        faults.append("%d case(s) were not recorded: %s ..." % (len(missing), ", ".join(missing[:5])))
    used = {path[len(folder):] for entry in records.values() for files in entry["files"].values() for path in files
            if path.startswith(folder)}
    helpers = [path for path in uses.named if not path.startswith("tools/")]
    print("%d of %d case(s) recorded; %d of %d adapters and fixtures were opened by a case" % (
        len(records), len(uses.cases), len(used & set(helpers)), len(helpers)))
    opened_by = Counter(path[len(folder):] for entry in records.values()
                        for path in set().union(*entry["files"].values()) if path.startswith(folder))
    for path in sorted(helpers):
        print("  %-60s opened by %5d, selects %5d" % (path, opened_by[path], len(uses.users(path) & set(records))))
    for path, count in sorted(outside.items()):
        print("  outside the harness, selects nothing: %s, opened by %d" % (path, count))
    for fault in faults:
        print("FAULT " + fault)
    print("%d fault(s)" % len(faults))
    return 1 if faults else 0


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    one = commands.add_parser("record")
    one.add_argument("cases")
    one.add_argument("--out", required=True)
    one.add_argument("--shard")
    one.add_argument("--cases-from")
    one.add_argument("--jobs", type=parity.positive_int, default=1)
    two = commands.add_parser("compare")
    two.add_argument("cases")
    two.add_argument("files", nargs="+")
    two.add_argument("--partial", action="store_true")
    args = parser.parse_args(argv)
    try:
        return record(args) if args.command == "record" else compare(args)
    except (parity.HarnessError, component_uses.Unreadable, ValueError, OSError, subprocess.SubprocessError) as exc:
        print("trace_uses: %s" % exc, file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
