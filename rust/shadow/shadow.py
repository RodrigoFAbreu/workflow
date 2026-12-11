#!/usr/bin/env python3
"""Shadow history replay (slice S1): run the read-only operations of a target
repository's own installed Python Workflow and of the Rust front ends on the
same scratch checkout, and classify every pair. Temporary tool, deleted at
cutover. Stdlib only. Read-only on the target: it is cloned, never written.

    shadow.py pin --tree T --out DIR
        copy the release front ends of the clean tree T (built with
        `cargo build --release`) into DIR with a build.json naming T's commit
    shadow.py run --target REPO --rust DIR --scratch S [--last N | --range A..B] [--live]
                  [--items changed|all] [--ledger FILE]
        replay the last N commits touching the state file (or the range),
        and/or the target's HEAD plus a copy of its untracked .ai-review/
    shadow.py summary LEDGER... [--clock FILE] [--today YYYY-MM-DD]
        the counters of ledgers, overall and per clock surface
    shadow.py reset --ledger LEDGER --line N --surface S --reason TEXT [--date D] [--clock FILE]
        record that the DIFF on ledger line N is a port error: it restarts
        that surface's clock (a manual classification; the tool never resets)

See docs/rust-port/SHADOW.md.
"""
import argparse
import datetime
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "parity"))
import parity  # noqa: E402  (the closed normalizer set and the compare: imported, never re-implemented)

STATE_PATH = "docs/ai-workflow/WORKFLOW_STATE.json"
INSTALLATION_PATH = ".workflow-manager/installation.json"
PROTOCOL_SCRIPT = "scripts/workflow_protocol.py"
STATE_SCRIPT = "scripts/workflow_state.py"
RUST_BINARIES = {"protocol": "workflow-core-protocol-cli", "state": "workflow-core-state-cli"}
RUST_CONSTANTS = "rust/crates/workflow-core/src/protocol_constants.rs"
CALL_TIMEOUT = 120
REFERENCE_CPYTHON = (3, 14)  # D-002 addendum: the parity reference is CPython 3.14
LEDGER_SCHEMA = 1
COMPLETE = "MILESTONE_COMPLETE"
CLASSES = ("identical", "identical-after-normalizers", "python-version", "not-ported", "DIFF")
LEDGER_KEYS = ("schema", "run", "target", "mode", "commit", "installed_release", "rust_build_commit",
               "rust_release", "cpython", "item", "phase", "front_end", "op", "argv", "exit", "sha256",
               "class", "normalizers", "seconds", "detail")
CLOCK_FILE = HERE / "clock.json"
# The clock surfaces (owner decision Q-O4): a ledger row belongs to one by its front end, or, for a
# not-ported row, by the tool its op names.
SURFACE_OF_FRONT_END = {"protocol": "protocol", "state": "state-cli"}
SURFACE_OF_TOOL = {"backlog": "backlog", "retention": "retention", "fingerprint": "fingerprint-cli"}
CLONE_MARKER = "shadow-clone"  # a file in a scratch clone's git dir holding the clone's own path

# The normalizer uses per front end: names from parity.py's closed set, located as a case
# declares them, and validated by parity.parse_use (D-005, D-022).
NORMALIZER_USES = {
    "protocol": [parity.parse_use("shadow:protocol", u) for u in (
        {"name": "workflow-release", "where": "stdout:$.workflow_release"},
        {"name": "workflow-release", "where": "stdout:$.result.workflow_release"},
    )],
    "state": [],
}

# Read-only operations the Rust front ends do not serve yet (recorded, never run).
NOT_PORTED_PER_COMMIT = (
    ("backlog", ["status"]), ("backlog", ["next"]), ("backlog", ["check"]),
    ("retention", ["report", "--json"]),
)
NOT_PORTED_PER_ITEM = (("fingerprint", "--resolve-feedback-path"),)


class ShadowError(Exception):
    pass


# --------------------------------------------------------------------- git

def _git_read(repo, *args, check=True):
    """A git command that only reads (log, show, rev-parse); never used to write."""
    p = subprocess.run(["git", "-C", str(repo), *args], capture_output=True, timeout=CALL_TIMEOUT)
    if check and p.returncode != 0:
        raise ShadowError("git %s failed in %s: %s" % (" ".join(args), repo, p.stderr.decode("utf-8", "replace").strip()))
    return p


def is_scratch_clone(path, scratch):
    """True when path is a clone this tool made under scratch: inside the
    scratch root, with the marker naming the same path in its git dir."""
    try:
        path, scratch = Path(path).resolve(), Path(scratch).resolve()
        marker = path / ".git" / CLONE_MARKER
        return (scratch in path.parents and marker.is_file()
                and marker.read_text("utf-8").strip() == str(path))
    except OSError:
        return False


def _git_write(clone, scratch, *args):
    """Every git command that writes goes through here, and only into a scratch clone."""
    if not is_scratch_clone(clone, scratch):
        raise ShadowError("refused: %s is not a scratch clone under %s (git %s)" % (clone, scratch, " ".join(args)))
    p = subprocess.run(["git", "-C", str(clone), *args], capture_output=True, timeout=CALL_TIMEOUT)
    if p.returncode != 0:
        raise ShadowError("git %s failed in %s: %s" % (" ".join(args), clone, p.stderr.decode("utf-8", "replace").strip()))
    return p


def check_scratch(target, scratch):
    target, scratch = Path(target).resolve(), Path(scratch).resolve()
    if target == scratch or target in scratch.parents or scratch in target.parents:
        raise ShadowError("refused: the scratch dir %s and the target %s must not contain each other" % (scratch, target))


def make_clone(target, scratch, name):
    """Clone target into scratch/name (objects copied, no hardlinks); the target is only read."""
    check_scratch(target, scratch)
    scratch = Path(scratch).resolve()
    dest = scratch / name
    if dest.exists():
        if not is_scratch_clone(dest, scratch):
            raise ShadowError("refused: %s exists and is not a scratch clone" % dest)
        shutil.rmtree(dest)
    scratch.mkdir(parents=True, exist_ok=True)
    p = subprocess.run(["git", "clone", "-q", "--no-hardlinks", "--no-checkout", str(Path(target).resolve()), str(dest)],
                       capture_output=True, timeout=600)
    if p.returncode != 0:
        raise ShadowError("git clone failed: %s" % p.stderr.decode("utf-8", "replace").strip())
    (dest / ".git" / CLONE_MARKER).write_text(str(dest) + "\n", "utf-8")
    return dest


def checkout(clone, scratch, commit):
    _git_write(clone, scratch, "checkout", "-q", "--detach", commit)
    _git_write(clone, scratch, "clean", "-qffdx")


def copy_ai_review(target, clone, scratch):
    """Live mode: copy (never link) the target's .ai-review/ into the clone."""
    if not is_scratch_clone(clone, scratch):
        raise ShadowError("refused: %s is not a scratch clone" % clone)
    src = Path(target) / ".ai-review"
    if src.is_dir():
        shutil.copytree(src, Path(clone) / ".ai-review", symlinks=True, dirs_exist_ok=True)
        return True
    return False


def state_commits(clone, ref, last=None, rng=None):
    """The commits touching the state file, oldest first."""
    spec = [rng] if rng else ["-n", str(last), ref]
    out = _git_read(clone, "log", "--format=%H", *spec, "--", STATE_PATH).stdout.decode()
    return list(reversed(out.split()))


# ------------------------------------------------------------- the checkout

def read_json_text(data):
    try:
        return json.loads(data)
    except (ValueError, UnicodeDecodeError):
        return None


def work_items(state):
    w = state.get("work_items") if isinstance(state, dict) else None
    return w if isinstance(w, dict) else {}


def changed_items(state, parent_state):
    """Items whose entry differs from the parent commit's, plus the active one."""
    now, before = work_items(state), work_items(parent_state)
    ids = {i for i, v in now.items() if before.get(i) != v}
    active = state.get("active_work_item_id") if isinstance(state, dict) else None
    if isinstance(active, str) and active in now:
        ids.add(active)
    return sorted(ids)


def installed_release(clone):
    inst = read_json_text((Path(clone) / INSTALLATION_PATH).read_bytes()) if (Path(clone) / INSTALLATION_PATH).is_file() else None
    if isinstance(inst, dict) and isinstance(inst.get("workflow_version"), str):
        return inst["workflow_version"]
    script = Path(clone) / PROTOCOL_SCRIPT
    if script.is_file():
        m = re.search(r'^WORKFLOW_RELEASE = "([^"]+)"', script.read_text("utf-8", "replace"), re.M)
        if m:
            return m.group(1)
    return None


def release_key(text):
    if not isinstance(text, str) or not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", text):
        return None
    return tuple(int(x) for x in text.split("."))


# --------------------------------------------------------------- the calls

def call_env(home, tmp):
    """The one environment both sides get: no credentials, no system git config."""
    return {"PATH": os.environ.get("PATH", "/usr/bin:/bin"), "HOME": str(home), "TMPDIR": str(tmp),
            "LANG": "C.UTF-8", "GIT_CONFIG_NOSYSTEM": "1", "GIT_TERMINAL_PROMPT": "0",
            "PYTHONDONTWRITEBYTECODE": "1"}


def commands(front_end, argv, clone, python, rust_dir):
    """(python command, rust command): the same argv after each program."""
    script = PROTOCOL_SCRIPT if front_end == "protocol" else STATE_SCRIPT
    return ([python, "-B", str(Path(clone) / script), *argv], [str(Path(rust_dir) / RUST_BINARIES[front_end]), *argv])


def run_one(cmd, cwd, home, tmp):
    for d in (home, tmp):
        if Path(d).exists():
            shutil.rmtree(d)
        Path(d).mkdir(parents=True)
    t0 = time.monotonic()
    try:
        p = subprocess.run(cmd, cwd=str(cwd), env=call_env(home, tmp), capture_output=True, timeout=CALL_TIMEOUT)
        out, err, code = p.stdout, p.stderr, p.returncode
    except subprocess.TimeoutExpired as exc:
        out, err, code = exc.stdout or b"", exc.stderr or b"", None
    except OSError as exc:
        out, err, code = b"", ("%s: %s\n" % (type(exc).__name__, exc)).encode(), None
    return {"stdout": out, "stderr": err, "exit_code": code, "seconds": round(time.monotonic() - t0, 4)}


class _Case:
    def __init__(self, uses):
        self.normalize = uses


def _for_compare(res):
    code = res["exit_code"]
    return {"stdout": res["stdout"], "stderr": res["stderr"], "exit_code": -1 if code is None else code,
            "files": {}, "deleted": []}


def classify(py, rs, front_end, ctx):
    """(class, {normalizer: count}, detail). ctx: repo, root, installed_release,
    rust_release, cpython (a (major, minor) tuple). A DIFF is never explained
    here; python-version applies only to a pair that still differs after the
    normalizers and was produced by an older Python (release or interpreter)."""
    if rs is None:
        return "not-ported", {}, None
    if py["stdout"] == rs["stdout"] and py["stderr"] == rs["stderr"] and py["exit_code"] == rs["exit_code"] \
            and py["exit_code"] is not None:
        return "identical", {}, None
    case = _Case(NORMALIZER_USES[front_end])
    sides, used = [], {}
    for res in (py, rs):
        norm, counts = parity.normalize(case, {**_for_compare(res), "repo": ctx["repo"]}, ctx["root"])
        sides.append(norm)
        for name, n in parity.tally(case, counts).items():
            if n:
                used[name] = used.get(name, 0) + n
    mismatches = parity.compare(sides[0], sides[1], "python", "rust")
    if py["exit_code"] is None or rs["exit_code"] is None:
        mismatches.append("timeout or spawn failure: python %r, rust %r" % (py["exit_code"], rs["exit_code"]))
    if not mismatches:
        return "identical-after-normalizers", used, None
    detail = "\n".join(mismatches)[:4000]
    inst, ref = release_key(ctx.get("installed_release")), release_key(ctx.get("rust_release"))
    if (inst is not None and ref is not None and inst < ref) or tuple(ctx["cpython"]) < REFERENCE_CPYTHON:
        return "python-version", used, detail
    return "DIFF", used, detail


def _digests(res):
    if res is None:
        return None
    return {"stdout": hashlib.sha256(res["stdout"]).hexdigest(), "stderr": hashlib.sha256(res["stderr"]).hexdigest()}


def make_record(meta, front_end, op, argv, item, phase, py, rs, cls, used, detail):
    rec = {
        "schema": LEDGER_SCHEMA, "run": meta["run"], "target": meta["target"], "mode": meta["mode"],
        "commit": meta["commit"], "installed_release": meta["installed_release"],
        "rust_build_commit": meta["rust_build_commit"], "rust_release": meta["rust_release"],
        "cpython": meta["cpython"], "item": item, "phase": phase, "front_end": front_end, "op": op,
        "argv": list(argv),
        "exit": {"python": py["exit_code"] if py else None, "rust": rs["exit_code"] if rs else None},
        "sha256": {"python": _digests(py), "rust": _digests(rs)},
        "class": cls, "normalizers": dict(sorted(used.items())),
        "seconds": {"python": py["seconds"] if py else None, "rust": rs["seconds"] if rs else None},
        "detail": detail,
    }
    assert tuple(rec) == LEDGER_KEYS and cls in CLASSES
    return rec


def plan_calls(clone, items, kinds):
    """[(front_end, op, argv, item)] for one checkout; front_end None = not ported."""
    g = ["--protocol-major", "1", "--repo-root", str(clone)]
    calls = [("protocol", "describe", g + ["describe"], None), ("protocol", "verify", g + ["verify"], None),
             ("protocol", "next-action", g + ["next-action"], None)]
    for tool, argv in NOT_PORTED_PER_COMMIT:
        calls.append((None, "%s %s" % (tool, argv[0]), argv, None))
    for i in items:
        calls.append(("protocol", "next-action --work-item", g + ["next-action", "--work-item", i], i))
        for k in kinds:
            calls.append(("protocol", "resolve-artifact %s" % k, g + ["resolve-artifact", "--work-item", i, "--kind", k], i))
        for opt in ("--plan-review-publication-status", "--finding-dispositions", "--acceptance-gate"):
            calls.append(("state", opt, [opt, i], i))
        for tool, opt in NOT_PORTED_PER_ITEM:
            calls.append((None, "%s %s" % (tool, opt), [opt, i], i))
    return calls


def artifact_kinds(res):
    body = read_json_text(res["stdout"]) if res and res["exit_code"] == 0 else None
    try:
        kinds = body["result"]["capabilities"]["artifact_kinds"]
    except (TypeError, KeyError):
        return None
    return [k for k in kinds if isinstance(k, str)] if isinstance(kinds, list) else None


def replay_checkout(meta, clone, scratch, items, phases, python, rust_dir, ledger, diffs):
    home, tmp = Path(scratch) / "call" / "home", Path(scratch) / "call" / "tmp"
    ctx = {"repo": str(clone), "root": str(tmp), "installed_release": meta["installed_release"],
           "rust_release": meta["rust_release"], "cpython": meta["cpython_key"]}
    kinds, done = None, []
    pending = plan_calls(clone, items, [])
    while pending:
        front_end, op, argv, item = pending.pop(0)
        if front_end is None:
            py = rs = None
            cls, used, detail = "not-ported", {}, None
        else:
            pyc, rsc = commands(front_end, argv, clone, python, rust_dir)
            py = run_one(pyc, clone, home, tmp)
            rs = run_one(rsc, clone, home, tmp)
            cls, used, detail = classify(py, rs, front_end, ctx)
        rec = make_record(meta, front_end or "none", op, argv, item, phases.get(item), py, rs, cls, used, detail)
        ledger.write(json.dumps(rec, sort_keys=False) + "\n")
        ledger.flush()
        done.append(rec)
        if cls == "DIFF" and diffs is not None:
            Path(diffs).mkdir(parents=True, exist_ok=True)
            d = Path(diffs) / ("%04d" % len(list(Path(diffs).iterdir())))
            d.mkdir()
            (d / "record.json").write_text(json.dumps(rec, indent=1) + "\n")
            for side, res in (("python", py), ("rust", rs)):
                (d / (side + ".stdout")).write_bytes(res["stdout"])
                (d / (side + ".stderr")).write_bytes(res["stderr"])
        if op == "describe" and kinds is None:
            kinds = artifact_kinds(py) or artifact_kinds(rs) or []
            # the per-item calls once the kinds are known
            pending = [c for c in pending if c[3] is None] + [c for c in plan_calls(clone, items, kinds) if c[3] is not None]
    return done


def cpython_version(python):
    p = subprocess.run([python, "-c", "import sys; print('%d.%d.%d' % sys.version_info[:3])"],
                       capture_output=True, text=True, timeout=60, check=True)
    text = p.stdout.strip()
    return text, tuple(int(x) for x in text.split(".")[:2])


def load_build(rust_dir):
    build = json.loads((Path(rust_dir) / "build.json").read_text("utf-8"))
    for name in RUST_BINARIES.values():
        data = (Path(rust_dir) / name).read_bytes()
        if hashlib.sha256(data).hexdigest() != build["sha256"][name]:
            raise ShadowError("%s does not match build.json (rebuild and re-pin)" % name)
    return build


def cmd_run(args):
    target, scratch = Path(args.target).resolve(), Path(args.scratch).resolve()
    check_scratch(target, scratch)
    build = load_build(args.rust)
    python = args.python or shutil.which("python3")
    cpython, cpython_key = cpython_version(python)
    name = target.name
    ledger_path = Path(args.ledger or (scratch / ("%s.jsonl" % name)))
    diffs = scratch / ("%s-diffs" % name)
    run_id = time.strftime("%Y%m%dT%H%M%S")
    head = _git_read(target, "rev-parse", "HEAD").stdout.decode().strip()
    records, t0 = [], time.monotonic()
    ledger_path.parent.mkdir(parents=True, exist_ok=True)
    with open(ledger_path, "a", encoding="utf-8") as ledger:
        clone = make_clone(target, scratch, "clone-" + name)
        jobs = []
        if args.last or args.range:
            jobs += [("history", c) for c in state_commits(clone, head, args.last, args.range)]
        if args.live:
            jobs.append(("live", head))
        for n, (mode, commit) in enumerate(jobs, 1):
            checkout(clone, scratch, commit)
            if mode == "live":
                copy_ai_review(target, clone, scratch)
            state_file = clone / STATE_PATH
            state = read_json_text(state_file.read_bytes()) if state_file.is_file() else None
            parent = _git_read(clone, "show", "%s^:%s" % (commit, STATE_PATH), check=False)
            parent_state = read_json_text(parent.stdout) if parent.returncode == 0 else None
            items = sorted(work_items(state)) if (mode == "live" or args.items == "all") else changed_items(state, parent_state)
            phases = {i: v.get("phase") if isinstance(v, dict) else None for i, v in work_items(state).items()}
            meta = {"run": run_id, "target": name, "mode": mode, "commit": commit,
                    "installed_release": installed_release(clone), "rust_build_commit": build["commit"],
                    "rust_release": build["rust_release"], "cpython": cpython, "cpython_key": cpython_key}
            recs = replay_checkout(meta, clone, scratch, items, phases, python, args.rust, ledger, diffs)
            records += recs
            print("%s %d/%d %s %s items=%d calls=%d" % (name, n, len(jobs), mode, commit[:10], len(items), len(recs)),
                  flush=True)
    summary = summarize(records)
    summary["surfaces"] = surface_summary(records, load_clock(args.clock), datetime.date.today())
    summary["wall_seconds"] = round(time.monotonic() - t0, 1)
    summary["ledger"] = str(ledger_path)
    out = json.dumps(summary, indent=1, sort_keys=True)
    Path(str(ledger_path) + ".summary.json").write_text(out + "\n")
    print(out)
    return 1 if summary["classes"].get("DIFF") else 0


def summarize(records):
    """Counters: commits, items seen, items seen through MILESTONE_COMPLETE (an
    item exercised in another phase and later in MILESTONE_COMPLETE), ops per
    class, time per side."""
    commits, classes, per_op, phases = set(), {}, {}, {}
    secs = {"python": 0.0, "rust": 0.0}
    for r in records:
        commits.add((r["target"], r["mode"], r["commit"]))
        classes[r["class"]] = classes.get(r["class"], 0) + 1
        per_op.setdefault(r["op"], {}).setdefault(r["class"], 0)
        per_op[r["op"]][r["class"]] += 1
        for side in secs:
            secs[side] += r["seconds"][side] or 0.0
        if r["item"] is not None:
            phases.setdefault((r["target"], r["item"]), []).append(r["phase"])
    through = 0
    for seen in phases.values():
        first_complete = next((k for k, p in enumerate(seen) if p == COMPLETE), None)
        if first_complete is not None and any(p != COMPLETE for p in seen[:first_complete]):
            through += 1
    return {"commits": len(commits), "calls": len(records), "items_seen": len(phases),
            "items_through_complete": through, "classes": classes, "ops": per_op,
            "seconds": {k: round(v, 1) for k, v in secs.items()}}


def surface_of(rec):
    if rec["front_end"] in SURFACE_OF_FRONT_END:
        return SURFACE_OF_FRONT_END[rec["front_end"]]
    return SURFACE_OF_TOOL.get(rec["op"].split(" ", 1)[0])


def _date(text):
    return datetime.date.fromisoformat(text)


def load_clock(path=None):
    clock = json.loads(Path(path or CLOCK_FILE).read_text("utf-8"))
    if clock.get("schema") != 1 or not isinstance(clock.get("surfaces"), dict):
        raise ShadowError("%s: not a schema-1 clock file" % (path or CLOCK_FILE))
    for name, surf in clock["surfaces"].items():
        if surf.get("started") is not None:
            _date(surf["started"])
        for r in surf.get("resets", []):
            _date(r["date"])
    return clock


def clock_start(surf):
    """The date the surface's clock runs from: its start, or its last reset."""
    dates = [surf["started"]] + [r["date"] for r in surf.get("resets", [])] if surf.get("started") else []
    return max(dates, key=_date) if dates else None


def _run_date(rec):
    return datetime.date(int(rec["run"][:4]), int(rec["run"][4:6]), int(rec["run"][6:8]))


def surface_summary(records, clock, today):
    """Per clock surface: start, days since the (re)start, and the counters of the
    rows that count for it (a clock repository, a run on or after the start)."""
    out = {}
    counting = set(clock.get("clock_repositories", []))
    for name, surf in sorted(clock["surfaces"].items()):
        start = clock_start(surf)
        entry = {"started": surf.get("started"), "clock_start": start, "resets": len(surf.get("resets", [])),
                 "days_since_start": (today - _date(start)).days if start else None}
        rows = [r for r in records if surface_of(r) == name and r["target"] in counting
                and start is not None and _run_date(r) >= _date(start)]
        sub = summarize(rows)
        entry.update({"calls": sub["calls"], "classes": sub["classes"], "items_seen": sub["items_seen"],
                      "items_through_complete": sub["items_through_complete"]})
        out[name] = entry
    return out


def cmd_reset(args):
    """Record a DIFF the operator classified as a port error; restarts the surface's clock."""
    clock = load_clock(args.clock)
    if args.surface not in clock["surfaces"] or clock["surfaces"][args.surface].get("started") is None:
        raise ShadowError("refused: %r is not a started clock surface" % args.surface)
    lines = Path(args.ledger).read_text("utf-8").splitlines()
    if not 1 <= args.line <= len(lines):
        raise ShadowError("refused: %s has no line %d" % (args.ledger, args.line))
    raw = lines[args.line - 1]
    rec = json.loads(raw)
    if rec.get("class") != "DIFF":
        raise ShadowError("refused: line %d is %r, not a DIFF" % (args.line, rec.get("class")))
    if surface_of(rec) != args.surface:
        raise ShadowError("refused: line %d belongs to surface %r, not %r" % (args.line, surface_of(rec), args.surface))
    if not args.reason.strip():
        raise ShadowError("refused: a reset needs a reason")
    date = args.date or datetime.date.today().isoformat()
    _date(date)
    reset = {"date": date, "reason": args.reason, "ledger": Path(args.ledger).name, "line": args.line,
             "row_sha256": hashlib.sha256(raw.encode("utf-8")).hexdigest(),
             "row": {k: rec.get(k) for k in ("run", "target", "mode", "commit", "op", "argv", "item",
                                             "installed_release", "rust_build_commit")}}
    clock["surfaces"][args.surface].setdefault("resets", []).append(reset)
    Path(args.clock or CLOCK_FILE).write_text(json.dumps(clock, indent=1, ensure_ascii=False) + "\n", "utf-8")
    print(json.dumps(reset, sort_keys=True))
    return 0


def read_ledger(path):
    with open(path, encoding="utf-8") as f:
        return [json.loads(line) for line in f if line.strip()]


def cmd_summary(args):
    records = [r for path in args.ledger for r in read_ledger(path)]
    summary = summarize(records)
    today = _date(args.today) if args.today else datetime.date.today()
    summary["surfaces"] = surface_summary(records, load_clock(args.clock), today)
    print(json.dumps(summary, indent=1, sort_keys=True))
    return 0


def cmd_pin(args):
    """Copy the release front ends of a clean tree into a pinned dir."""
    tree, out = Path(args.tree).resolve(), Path(args.out).resolve()
    dirty = _git_read(tree, "status", "--porcelain", "--", "rust/crates", "rust/Cargo.toml", "rust/Cargo.lock").stdout
    if dirty.strip():
        raise ShadowError("refused: %s has uncommitted changes under rust/" % tree)
    commit = _git_read(tree, "rev-parse", "HEAD").stdout.decode().strip()
    m = re.search(r'WORKFLOW_RELEASE: &str = "([^"]+)"', (tree / RUST_CONSTANTS).read_text("utf-8"))
    out.mkdir(parents=True, exist_ok=True)
    sums = {}
    for name in RUST_BINARIES.values():
        src = tree / "rust" / "target" / "release" / name
        if not src.is_file():
            raise ShadowError("%s missing: run cargo build --release first" % src)
        shutil.copy2(src, out / name)
        sums[name] = hashlib.sha256((out / name).read_bytes()).hexdigest()
    build = {"commit": commit, "rust_release": m.group(1) if m else None, "sha256": sums}
    (out / "build.json").write_text(json.dumps(build, indent=1, sort_keys=True) + "\n")
    print(json.dumps(build, sort_keys=True))
    return 0


def main(argv=None):
    ap = argparse.ArgumentParser(prog="shadow.py", description=__doc__.split("\n\n")[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("pin")
    p.add_argument("--tree", required=True)
    p.add_argument("--out", required=True)
    p = sub.add_parser("run")
    p.add_argument("--target", required=True)
    p.add_argument("--rust", required=True, help="a pinned dir (shadow.py pin)")
    p.add_argument("--scratch", required=True)
    p.add_argument("--last", type=int, default=None)
    p.add_argument("--range", default=None, help="A..B, as git log takes it")
    p.add_argument("--live", action="store_true")
    p.add_argument("--items", choices=("changed", "all"), default="changed")
    p.add_argument("--ledger", default=None)
    p.add_argument("--python", default=None, help="the interpreter (default: python3 on PATH)")
    p.add_argument("--clock", default=None, help="the clock file (default: rust/shadow/clock.json)")
    p = sub.add_parser("summary")
    p.add_argument("ledger", nargs="+")
    p.add_argument("--clock", default=None)
    p.add_argument("--today", default=None)
    p = sub.add_parser("reset")
    p.add_argument("--ledger", required=True)
    p.add_argument("--line", type=int, required=True, help="1-based line of the DIFF row")
    p.add_argument("--surface", required=True)
    p.add_argument("--reason", required=True)
    p.add_argument("--date", default=None, help="YYYY-MM-DD (default: today)")
    p.add_argument("--clock", default=None)
    args = ap.parse_args(argv)
    try:
        return {"pin": cmd_pin, "run": cmd_run, "summary": cmd_summary, "reset": cmd_reset}[args.cmd](args)
    except (ShadowError, ValueError, KeyError) as exc:
        print("shadow.py: %s" % exc, file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
