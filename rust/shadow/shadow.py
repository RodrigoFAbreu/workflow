#!/usr/bin/env python3
"""Shadow history replay (slice S1): run the read-only operations of a target
repository's own installed Python Workflow and of the Rust front ends on the
same scratch checkout, and classify every pair. Temporary tool, deleted at
cutover. Stdlib only. Read-only on the target: it is cloned, never written.

    shadow.py pin --tree T --out DIR [--cargo CARGO]
        build the release front ends of the clean tree T (cargo build
        --release --locked --target-dir DIR/cargo-target, a fresh dir) and
        copy them into DIR with a build.json naming T's commit; `run` refuses
        a build.json without pin's marker or with mismatched digests
    shadow.py run --target REPO --rust DIR --scratch S --state-dir D
                  [--last N | --range A..B] [--branches N] [--live]
                  [--items changed|all] [--ledger FILE]
        replay the last N commits touching the state file (or the range),
        the last N such commits on the target's other branches, and/or the
        target's HEAD plus a copy of its untracked .ai-review/; every run is
        recorded in D's run index (a started line before its first row, a
        finished line after its last); prints the index's new head
    shadow.py run-writes --target REPO --rust BINARY --scratch S --state-dir D
                         --last N [--items changed|all] [--ledger FILE]
        replay synthetic S2a writes against independent historical checkouts
    shadow.py run-steps --target REPO --rust BINARY --build-commit C --scratch S --state-dir D
                        [--last N] [--branches N] [--ledger FILE]
        map each state commit to the A2 step that wrote it and replay that step on the parent
        with the Python reference step and the Rust binary (S3, evidence only)
    shadow.py summary --state-dir D [--clock FILE] [--expect-head SHA256]
    shadow.py summary LEDGER... [--clock FILE]
        the counters, overall and per clock surface; only the first form
        (every ledger of the run index, checked) can report a clean clock
    shadow.py decide --state-dir D --ledger LEDGER --line N --decision KIND --reason TEXT [--date D]
        record the decision on the DIFF on ledger line N: port-error
        (restarts its surface's clock), not-a-port-error or python-version
    shadow.py decide --state-dir D --abandon-run RUN --reason TEXT
        acknowledge a run that started and never finished (its rows stay)
    shadow.py reset --state-dir D --ledger LEDGER --line N --surface S --reason TEXT [--date D]
        the same as decide --decision port-error, naming the surface

See docs/rust-port/SHADOW.md.
"""
import argparse
import datetime
import fcntl
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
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
RUST_PACKAGE = "workflow-core"
RUST_CONSTANTS = "rust/crates/workflow-core/src/protocol_constants.rs"
BUILT_BY = "shadow.py pin"
CALL_TIMEOUT = 120
PANIC_EXIT = 101  # a Rust panic's exit code
REFERENCE_CPYTHON = (3, 14)  # D-002 addendum: the parity reference is CPython 3.14
LEDGER_SCHEMA = 3
INDEX_SCHEMA = 2
INDEX_EVENTS = ("started", "finished", "abandoned")
INDEX_NAME = "index.jsonl"
ITEMS_TARGET = 10
COMPLETE = "MILESTONE_COMPLETE"
CLASSES = ("identical", "identical-after-normalizers", "older-release", "not-ported", "DIFF")
DECISIONS = ("port-error", "not-a-port-error", "python-version")
LEDGER_KEYS = ("schema", "run", "target", "root_commits", "mode", "commit", "installed_release", "rust_build_commit",
               "rust_release", "cpython", "item", "phase", "front_end", "op", "argv", "exit", "sha256",
               "class", "normalizers", "seconds", "abnormal", "clone_changed", "live", "detail")
CLOCK_FILE = HERE / "clock.json"
# The clock surfaces (owner decision Q-O4): a ledger row belongs to one by its front end, or, for a
# not-ported row, by the tool its op names.
SURFACE_OF_FRONT_END = {"protocol": "protocol", "state": "state-cli", "backlog": "backlog"}
SURFACE_OF_TOOL = {"backlog": "backlog", "retention": "retention", "fingerprint": "fingerprint-cli"}
CLONE_MARKER = "shadow-clone"  # a file in a scratch clone's git dir holding the clone's own path

# The normalizer uses per front end: names from parity.py's closed set, located as a case
# declares them, and validated by parity.parse_use (D-005, D-022).
RELEASE_PATHS = (("workflow_release",), ("result", "workflow_release"))
NORMALIZER_USES = {
    "protocol": [parity.parse_use("shadow:protocol", {"name": "workflow-release", "where": "stdout:$." + ".".join(p)})
                 for p in RELEASE_PATHS],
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


class CloneConfigChanged(ShadowError):
    pass


def sha256(data):
    return hashlib.sha256(data if isinstance(data, bytes) else data.encode("utf-8")).hexdigest()


def utc_today():
    return datetime.datetime.now(datetime.timezone.utc).date()


# --------------------------------------------------------------------- git

def clone_config(clone):
    config = Path(clone) / ".git" / "config"
    if config.parent.is_symlink() or config.is_symlink() or not config.is_file():
        return None
    return config.read_bytes()


def restore_clone_config(clone, original):
    git_dir = Path(clone) / ".git"
    if git_dir.is_symlink() or not git_dir.is_dir():
        raise CloneConfigChanged("scratch clone Git directory changed")
    with tempfile.TemporaryDirectory(dir=git_dir) as tmp:
        saved = Path(tmp) / "config"
        saved.write_bytes(original)
        saved.replace(git_dir / "config")


def _clone_git_env():
    return {**os.environ, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}


CLONE_GIT_OPTIONS = ("-c", "core.fsmonitor=false", "-c", f"core.hooksPath={os.devnull}")


def _git_in_clone(clone, *args):
    before = clone_config(clone)
    if before is None:
        raise CloneConfigChanged("scratch clone Git configuration is unavailable")
    try:
        return subprocess.run(["git", *CLONE_GIT_OPTIONS, "-C", str(clone), *args],
                              env=_clone_git_env(), capture_output=True, timeout=CALL_TIMEOUT)
    finally:
        if clone_config(clone) != before:
            restore_clone_config(clone, before)
            raise CloneConfigChanged("scratch clone Git configuration changed")


def _git_read(repo, *args, check=True, scratch_clone=False):
    """A git command that only reads (log, show, rev-parse, status without
    optional locks); never used to write."""
    if scratch_clone:
        p = _git_in_clone(repo, *args)
    else:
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
    p = _git_in_clone(clone, *args)
    if p.returncode != 0:
        raise ShadowError("git %s failed in %s: %s" % (" ".join(args), clone, p.stderr.decode("utf-8", "replace").strip()))
    return p


def check_scratch(target, scratch):
    target, scratch = Path(target).resolve(), Path(scratch).resolve()
    if target == scratch or target in scratch.parents or scratch in target.parents:
        raise ShadowError("refused: the scratch dir %s and the target %s must not contain each other" % (scratch, target))


def check_outside(path, target, what):
    """Refuse a path the tool writes (a ledger, the state dir) inside the target."""
    path, target = Path(path).resolve(), Path(target).resolve()
    if path == target or target in path.parents:
        raise ShadowError("refused: the %s %s is inside the target %s" % (what, path, target))


def make_clone(target, scratch, name, *, origin=None):
    """Clone target into scratch/name (objects copied, no hardlinks); the target is only read."""
    check_scratch(target, scratch)
    scratch = Path(scratch).resolve()
    dest = scratch / name
    if dest.exists():
        if not is_scratch_clone(dest, scratch):
            raise ShadowError("refused: %s exists and is not a scratch clone" % dest)
        shutil.rmtree(dest)
    scratch.mkdir(parents=True, exist_ok=True)
    local = str(Path(target).resolve())
    options = ["-c", f"url.{local}.insteadOf={origin}"] if origin else []
    p = subprocess.run(["git", *CLONE_GIT_OPTIONS, *options, "clone", "-q", "--no-hardlinks",
                        "--no-checkout", "--config", f"core.hooksPath={os.devnull}", origin or local, str(dest)],
                       env={**_clone_git_env(), "GIT_ALLOW_PROTOCOL": "file"}, capture_output=True, timeout=600)
    if p.returncode != 0:
        raise ShadowError("git clone failed: %s" % p.stderr.decode("utf-8", "replace").strip())
    (dest / ".git" / CLONE_MARKER).write_text(str(dest) + "\n", "utf-8")
    return dest


def checkout(clone, scratch, commit, *, force=False):
    flags = ["--force"] if force else []
    _git_write(clone, scratch, "checkout", "-q", "--detach", *flags, commit)
    _git_write(clone, scratch, "clean", "-qffdx")


def copy_tree_no_links(src, dst):
    """Copy regular files and directories only; a symlink (or any other
    special file) is neither followed nor kept: its path is returned."""
    skipped = []
    src, dst = Path(src), Path(dst)
    for root, dirs, files in os.walk(src, followlinks=False):
        rel = Path(root).relative_to(src)
        (dst / rel).mkdir(parents=True, exist_ok=True)
        for name in sorted(dirs):
            if (Path(root) / name).is_symlink():
                skipped.append(str(rel / name))
                dirs.remove(name)
        for name in sorted(files):
            p = Path(root) / name
            if p.is_symlink() or not p.is_file():
                skipped.append(str(rel / name))
                continue
            shutil.copy2(p, dst / rel / name, follow_symlinks=False)
    return sorted(skipped)


def copy_ai_review(target, clone, scratch):
    """Live mode: copy (never link) the target's .ai-review/ into the clone.
    (copied, the skipped symlinks)."""
    if not is_scratch_clone(clone, scratch):
        raise ShadowError("refused: %s is not a scratch clone" % clone)
    src = Path(target) / ".ai-review"
    if src.is_symlink():
        return False, [".ai-review"]
    if src.is_dir():
        return True, [str(Path(".ai-review") / s) for s in copy_tree_no_links(src, Path(clone) / ".ai-review")]
    return False, []


def target_uncommitted(target):
    """Live mode: the target's uncommitted changes to tracked files (read
    without optional locks, so git does not refresh the target's index)."""
    out = _git_read(target, "--no-optional-locks", "status", "--porcelain=v1", "-z", "--untracked-files=no").stdout
    paths = [os.fsdecode(e[3:]) for e in out.split(b"\0") if len(e) > 3]
    return {"status_sha256": sha256(out), "tracked_modified": len(paths), "state_modified": STATE_PATH in paths}


def clone_snapshot(clone):
    """A digest of the clone's working tree as git sees it (every untracked and
    ignored file listed) plus each listed path's size and mtime."""
    out = _git_read(clone, "--no-optional-locks", "status", "--porcelain=v1", "-z", "--ignored",
                    "--untracked-files=all", scratch_clone=True).stdout
    h = hashlib.sha256(out)
    for e in out.split(b"\0"):
        if len(e) > 3:
            try:
                st = (Path(clone) / os.fsdecode(e[3:])).lstat()
                h.update(b"%d %d\0" % (st.st_size, st.st_mtime_ns))
            except OSError:
                h.update(b"-\0")
    return h.hexdigest()


def state_commits(clone, ref, last=None, rng=None):
    """The commits touching the state file, oldest first."""
    spec = [rng] if rng else ["-n", str(last), ref]
    out = _git_read(clone, "log", "--format=%H", *spec, "--", STATE_PATH, scratch_clone=True).stdout.decode()
    return list(reversed(out.split()))


def branch_commits(clone, head, last):
    """The last commits touching the state file on the target's other branches
    (the clone's origin/* refs), not reachable from its HEAD, oldest first."""
    out = _git_read(clone, "log", "--format=%H", "-n", str(last), "--remotes", "--not", head, "--",
                    STATE_PATH, scratch_clone=True).stdout.decode()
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


def rust_release_match(text):
    """The release the Rust build ports: the literal, or the default of the build-time override
    (`match option_env!("WORKFLOW_RELEASE_VERSION") { ..., None => "X" }`, slice A3a)."""
    return (re.search(r'^pub const WORKFLOW_RELEASE: &str = "([^"]+)";', text, re.M)
            or re.search(r'^pub const WORKFLOW_RELEASE: &str = match option_env!\("WORKFLOW_RELEASE_VERSION"\) \{'
                         r'\s*Some\(version\) => version,\s*None => "([^"]+)",\s*\};', text, re.M))


def release_key(text):
    if not isinstance(text, str) or not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", text):
        return None
    return tuple(int(x) for x in text.split("."))


def cpython_key(text):
    try:
        return tuple(int(x) for x in str(text).split(".")[:2])
    except ValueError:
        return None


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


def run_one(cmd, cwd, home, tmp, *, extra_env=None, stdin=None, pass_fds=()):
    for d in (home, tmp):
        if Path(d).exists():
            shutil.rmtree(d)
        Path(d).mkdir(parents=True)
    t0 = time.monotonic()
    failure = None
    try:
        p = subprocess.run(cmd, cwd=str(cwd), env={**call_env(home, tmp), **(extra_env or {})},
                           input=stdin, stdin=subprocess.DEVNULL if stdin is None else None,
                           pass_fds=pass_fds, capture_output=True, timeout=CALL_TIMEOUT)
        out, err, code = p.stdout, p.stderr, p.returncode
    except subprocess.TimeoutExpired as exc:
        out, err, code, failure = exc.stdout or b"", exc.stderr or b"", None, "timeout"
    except OSError as exc:
        out, err, code, failure = b"", ("%s: %s\n" % (type(exc).__name__, exc)).encode(), None, "spawn failure"
    return {"stdout": out, "stderr": err, "exit_code": code, "seconds": round(time.monotonic() - t0, 4),
            "failure": failure, "clone_changed": False}


def abnormal(res, side):
    """Why a side's result is not a normal answer: a timeout, a spawn failure,
    a signal, a Rust panic, or a write into the clone. Always a DIFF."""
    if res.get("failure"):
        return res["failure"]
    code = res["exit_code"]
    if code is None:
        return "no exit code"
    if code < 0:
        return "signal %d" % -code
    if side == "rust" and (code == PANIC_EXIT or b"panicked at" in res["stderr"]):
        return "panic (exit %d)" % code
    if res.get("clone_changed"):
        return "clone changed"
    return None


class _Case:
    def __init__(self, uses):
        self.normalize = uses
        self.component = parity.components.workflow()


def _for_compare(res):
    code = res["exit_code"]
    return {"stdout": res["stdout"], "stderr": res["stderr"], "exit_code": -1 if code is None else code,
            "files": {}, "deleted": []}


def release_values(stdout):
    """The values at the workflow-release normalizer's paths, where present."""
    body, vals = read_json_text(stdout), []
    for path in RELEASE_PATHS:
        node = body
        for key in path:
            node = node.get(key) if isinstance(node, dict) else None
        if node is not None:
            vals.append(node)
    return vals


def classify(py, rs, front_end, ctx):
    """(class, {normalizer: count}, detail). ctx: repo, root, installed_release,
    rust_release. A DIFF is never explained here. A timeout, a spawn failure, a
    signal, a Rust panic or a write into the clone is a DIFF whatever the
    release. older-release applies only to a pair that still differs after the
    normalizers while the target's installed release is older than the one the
    Rust build ports (evidence only, never counted)."""
    if rs is None:
        return "not-ported", {}, None
    fails = ["%s: %s" % (side, why) for side, res in (("python", py), ("rust", rs)) if (why := abnormal(res, side))]
    if not fails and py["stdout"] == rs["stdout"] and py["stderr"] == rs["stderr"] \
            and py["exit_code"] == rs["exit_code"]:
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
    if used.get("workflow-release"):
        # The normalizer hides the release value: each side must name its own release.
        for side, res, want in (("python", py, ctx["installed_release"]), ("rust", rs, ctx["rust_release"])):
            bad = [v for v in release_values(res["stdout"]) if v != want]
            if bad:
                mismatches.append("%s names release %s, expected %r" % (side, ", ".join(map(repr, bad)), want))
    if fails:
        return "DIFF", used, "\n".join(fails + mismatches)[:4000]
    if not mismatches:
        return "identical-after-normalizers", used, None
    detail = "\n".join(mismatches)[:4000]
    inst, ref = release_key(ctx.get("installed_release")), release_key(ctx.get("rust_release"))
    if inst is not None and ref is not None and inst < ref:
        return "older-release", used, detail
    return "DIFF", used, detail


def _digests(res):
    if res is None:
        return None
    return {"stdout": sha256(res["stdout"]), "stderr": sha256(res["stderr"])}


def make_record(meta, front_end, op, argv, item, phase, py, rs, cls, used, detail):
    def side(fn):
        return {"python": fn(py, "python") if py else None, "rust": fn(rs, "rust") if rs else None}
    rec = {
        "schema": LEDGER_SCHEMA, "run": meta["run"], "target": meta["target"],
        "root_commits": meta["root_commits"], "mode": meta["mode"],
        "commit": meta["commit"], "installed_release": meta["installed_release"],
        "rust_build_commit": meta["rust_build_commit"], "rust_release": meta["rust_release"],
        "cpython": meta["cpython"], "item": item, "phase": phase, "front_end": front_end, "op": op,
        "argv": list(argv),
        "exit": side(lambda r, s: r["exit_code"]),
        "sha256": {"python": _digests(py), "rust": _digests(rs)},
        "class": cls, "normalizers": dict(sorted(used.items())),
        "seconds": side(lambda r, s: r["seconds"]),
        "abnormal": side(abnormal),
        "clone_changed": side(lambda r, s: bool(r.get("clone_changed"))),
        "live": meta.get("live"),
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
           "rust_release": meta["rust_release"]}
    kinds, done = None, []
    pending = plan_calls(clone, items, [])
    snap = clone_snapshot(clone)
    while pending:
        front_end, op, argv, item = pending.pop(0)
        if front_end is None:
            py = rs = None
            cls, used, detail = "not-ported", {}, None
        else:
            pyc, rsc = commands(front_end, argv, clone, python, rust_dir)
            py = run_one(pyc, clone, home, tmp)
            after_py = clone_snapshot(clone)
            py["clone_changed"] = after_py != snap
            rs = run_one(rsc, clone, home, tmp)
            snap = clone_snapshot(clone)
            rs["clone_changed"] = snap != after_py
            cls, used, detail = classify(py, rs, front_end, ctx)
        rec = make_record(meta, front_end or "none", op, argv, item, phases.get(item), py, rs, cls, used, detail)
        done.append(append_record(ledger, diffs, rec, py, rs))
        if op == "describe" and kinds is None:
            kinds = artifact_kinds(py) or artifact_kinds(rs) or []
            # the per-item calls once the kinds are known
            pending = [c for c in pending if c[3] is None] + [c for c in plan_calls(clone, items, kinds) if c[3] is not None]
    return done


def append_record(ledger, diffs, rec, py, rs):
    line = json.dumps(rec, sort_keys=False)
    ledger.write(line + "\n")
    ledger.flush()
    if rec["class"] == "DIFF" and diffs is not None:
        # The row first, then its directory, written under a temporary name
        # outside every *-diffs dir and renamed into place: a directory is
        # complete or absent, and a stopped writer leaves at most its last
        # DIFF row without one.
        Path(diffs).mkdir(parents=True, exist_ok=True)
        name = "%s-%04d" % (rec["run"], len(list(Path(diffs).iterdir())))
        tmp = Path(diffs).parent / (".partial-" + name)
        if tmp.exists():
            shutil.rmtree(tmp)
        tmp.mkdir()
        (tmp / "record.json").write_text(json.dumps(rec, indent=1) + "\n")
        for side, res in (("python", py), ("rust", rs)):
            (tmp / (side + ".stdout")).write_bytes(res["stdout"])
            (tmp / (side + ".stderr")).write_bytes(res["stderr"])
        tmp.rename(Path(diffs) / name)
    return dict(rec, _sha=sha256(line))


def cpython_version(python):
    p = subprocess.run([python, "-P", "-c", "import sys; print('%d.%d.%d' % sys.version_info[:3])"],
                       capture_output=True, text=True, timeout=60, check=True)
    return p.stdout.strip()


def load_build(rust_dir):
    build = json.loads((Path(rust_dir) / "build.json").read_text("utf-8"))
    if build.get("built_by") != BUILT_BY:
        raise ShadowError("%s: not a pin made by `shadow.py pin` (which builds the binaries itself)" % rust_dir)
    for name in RUST_BINARIES.values():
        if sha256((Path(rust_dir) / name).read_bytes()) != build["sha256"][name]:
            raise ShadowError("%s does not match build.json (re-pin)" % name)
    return build


# ----------------------------------------------------------- the run index

def file_digest(path):
    """(sha256, rows) of a ledger; an absent file is empty."""
    data = Path(path).read_bytes() if Path(path).is_file() else b""
    return sha256(data), data.count(b"\n")


def ledger_lines(path):
    """A ledger's raw lines (bytes, each with its newline); an absent file has none."""
    if not Path(path).is_file():
        return []
    with open(path, "rb") as f:
        return list(f)


def state_dir_of(args, required=True):
    d = getattr(args, "state_dir", None) or os.environ.get("SHADOW_STATE_DIR")
    if not d and required:
        raise ShadowError("a shadow state dir is required (--state-dir or SHADOW_STATE_DIR)")
    return Path(d).resolve() if d else None


def parse_index(text):
    """(entries, problems, the sha256 of every line). Every line holds the
    sha256 of the line before it."""
    entries, problems, hashes, prev = [], [], [], None
    for n, raw in enumerate(text.splitlines(), 1):
        e = read_json_text(raw)
        if not isinstance(e, dict):
            problems.append("index line %d: not JSON" % n)
            e = None
        elif e.get("prev") != prev:
            problems.append("index line %d: hash chain broken" % n)
        if e is not None and (e.get("schema") != INDEX_SCHEMA or e.get("event") not in INDEX_EVENTS):
            problems.append("index line %d: not a schema-%d started, finished or abandoned line" % (n, INDEX_SCHEMA))
            e = None
        prev = sha256(raw)
        hashes.append(prev)
        if e is not None:
            entries.append(e)
    return entries, problems, hashes


def read_index(state_dir):
    path = Path(state_dir) / INDEX_NAME
    return parse_index(path.read_text("utf-8") if path.is_file() else "")


def ledger_status(entries):
    """({ledger: {sha256, rows, open}}, {ledger: [problems]}). A run writes a
    started line before its first row and a finished line after its last; a run
    that never finished stays open until `decide --abandon-run` acknowledges it.
    A ledger must be present, unchanged since its last run, appended to only by
    runs, by one run at a time, and have no open run."""
    led, problems = {}, {}

    def bad(ledger, text):
        problems.setdefault(ledger, []).append(text)
    for e in entries:
        ledger, run, event = e.get("ledger"), e.get("run"), e.get("event")
        s = led.setdefault(ledger, {"sha256": sha256(b""), "rows": 0, "open": {}})
        if event == "started":
            if s["open"]:
                bad(ledger, "%s: run %s started while run %s was still open" % (ledger, run, ", ".join(s["open"])))
            if (e.get("sha256_before"), e.get("rows_before")) != (s["sha256"], s["rows"]):
                bad(ledger, "%s: run %s started from a ledger the index does not record" % (ledger, run))
            s["open"][run] = e
            continue
        started = s["open"].pop(run, None)
        if started is None:
            bad(ledger, "%s: run %s %s without an open started line" % (ledger, run, event))
        elif (e.get("sha256_before"), e.get("rows_before")) != (started.get("sha256_before"),
                                                                started.get("rows_before")):
            bad(ledger, "%s: run %s %s from another ledger state than it started from" % (ledger, run, event))
        s["sha256"], s["rows"] = e.get("sha256_after"), e.get("rows_after")
    for ledger, s in led.items():
        for run in s["open"]:
            bad(ledger, "%s: run %s started and did not finish (its rows may hold DIFFs); acknowledge it with "
                        "`decide --abandon-run %s --reason ...`" % (ledger, run, run))
        if s["open"]:
            continue
        if not Path(ledger).is_file():
            bad(ledger, "%s: missing" % ledger)
            continue
        digest, rows = file_digest(ledger)
        if (digest, rows) != (s["sha256"], s["rows"]):
            bad(ledger, "%s: changed since its last run (%d rows, the index records %s)" % (ledger, rows, s["rows"]))
    return led, problems


def orphan_diff_dirs(state_dir, entries):
    """DIFF directories whose run the index has no started line for."""
    runs = {e.get("run") for e in entries if e.get("event") == "started"}
    out = []
    for d in sorted(Path(state_dir).glob("*-diffs")):
        if d.is_dir():
            out += ["%s: no run %s in the index" % (x, x.name.rsplit("-", 1)[0])
                    for x in sorted(d.iterdir()) if x.name.rsplit("-", 1)[0] not in runs]
    return out


def diff_dirs_by_run(state_dir):
    """{run: [diffs dir]} over every *-diffs directory of the state dir."""
    out = {}
    for d in sorted(Path(state_dir).glob("*-diffs")):
        if d.is_dir():
            for x in sorted(d.iterdir()):
                out.setdefault(x.name.rsplit("-", 1)[0], []).append(x)
    return out


def match_diff_dirs(run, ledger, first, lines, dirs, last_may_lack=False):
    """Cross-check a run's diffs dirs with its DIFF rows: lines are the run's
    raw ledger lines, the first at ledger line `first`. Every dir's
    record.json must equal a distinct DIFF row of the run, and every DIFF row
    must have its dir; with last_may_lack, the run's last row may be a DIFF
    without one (its writer stopped between the row and its dir).
    (problems, the DIFF lines, the DIFF lines without a dir)."""
    rows = {}
    for k, raw in enumerate(lines, first):
        rec = read_json_text(raw)
        if isinstance(rec, dict) and rec.get("class") == "DIFF":
            rows[k] = rec
    unmatched, problems = dict(rows), []
    for d in dirs:
        try:
            rec = json.loads((Path(d) / "record.json").read_text("utf-8"))
        except (OSError, ValueError):
            rec = None
        hit = next((k for k, r in unmatched.items() if r == rec), None)
        if hit is None:
            problems.append("%s: no DIFF row of run %s in %s matches it" % (d, run, ledger))
        else:
            del unmatched[hit]
    last = first + len(lines) - 1
    lacking = [k for k in sorted(unmatched) if last_may_lack and k == last]
    problems += ["%s line %d: a DIFF row of run %s without its diffs dir" % (ledger, k, run)
                 for k in sorted(unmatched) if k not in lacking]
    return problems, sorted(rows), lacking


def diff_evidence_problems(state_dir, entries):
    """Every finished or abandoned run's diffs dirs against its DIFF rows: a dir
    without its row, a row without its dir (an abandoned run's recorded last row
    aside), the DIFF lines the index records, and the dir count."""
    dirs, cache, problems = diff_dirs_by_run(state_dir), {}, []
    for e in entries:
        event, run, ledger = e.get("event"), e.get("run"), e.get("ledger")
        if event not in ("finished", "abandoned") or not isinstance(ledger, str) or not Path(ledger).is_file():
            continue
        if ledger not in cache:
            cache[ledger] = ledger_lines(ledger)
        rb, ra = e.get("rows_before"), e.get("rows_after")
        if not isinstance(rb, int) or not isinstance(ra, int):
            problems.append("%s: run %s %s without its row counts" % (ledger, run, event))
            continue
        mine = dirs.get(run, [])
        found, diff_lines, lacking = match_diff_dirs(run, ledger, rb + 1, cache[ledger][rb:ra], mine,
                                                     last_may_lack=event == "abandoned")
        problems += found
        if event == "abandoned" and lacking != e.get("diff_lines_without_dir", []):
            problems.append("%s: run %s: the DIFF lines without a dir are %s, the index records %s"
                            % (ledger, run, lacking, e.get("diff_lines_without_dir", [])))
        if diff_lines != e.get("diff_lines", []):
            problems.append("%s: run %s: DIFF rows at lines %s, the index records %s"
                            % (ledger, run, diff_lines, e.get("diff_lines", [])))
        if len(mine) != len(e.get("diff_lines", [])) - len(e.get("diff_lines_without_dir", [])):
            problems.append("%s: run %s has %d diffs dirs for %d recorded DIFF lines"
                            % (ledger, run, len(mine), len(e.get("diff_lines", []))))
    return problems


def append_index(state_dir, entry, check=None):
    """Append one line under a lock (runs of several targets may share the
    index); check(entries, problems), run under the lock, may refuse or
    return fields to add. The sha256 of the new line (the index's head)."""
    with open(Path(state_dir) / INDEX_NAME, "a+", encoding="utf-8") as f:
        fcntl.flock(f, fcntl.LOCK_EX)
        f.seek(0)
        text = f.read()
        entries, problems, hashes = parse_index(text)
        if check:
            entry = dict(entry, **(check(entries, problems) or {}))
        line = json.dumps(dict(entry, schema=INDEX_SCHEMA, prev=hashes[-1] if hashes else None), sort_keys=True)
        f.write(line + "\n")
        f.flush()
    return sha256(line)


def read_ledger(path):
    """The rows of a ledger, each with its line's sha256 under `_sha`, its line
    number under `_line` and the sha256 of the ledger through that line under
    `_ledger_sha`."""
    rows, h = [], hashlib.sha256()
    for n, raw in enumerate(ledger_lines(path), 1):
        h.update(raw)
        text = raw.decode("utf-8").rstrip("\n")
        if text.strip():
            rows.append(dict(json.loads(text), _sha=sha256(text), _line=n, _ledger_sha=h.hexdigest()))
    return rows


def root_commits(repo):
    """The repository's identity: the root commits of its HEAD."""
    return sorted(_git_read(repo, "rev-list", "--max-parents=0", "HEAD").stdout.decode().split())


# ------------------------------------------------------------------- run

def cmd_run(args, writes=None):
    target, scratch = Path(args.target).resolve(), Path(args.scratch).resolve()
    check_scratch(target, scratch)
    state_dir = state_dir_of(args)
    check_outside(state_dir, target, "state dir")
    build = writes.build if writes else load_build(args.rust)
    clock = load_clock(args.clock)
    python = args.python or shutil.which("python3")
    cpython = cpython_version(python)
    name = target.name
    roots = root_commits(target)
    ledger_path = Path(args.ledger).resolve() if args.ledger else state_dir / ("%s.jsonl" % name)
    check_outside(ledger_path, target, "ledger")
    state_dir.mkdir(parents=True, exist_ok=True)

    def ledger_check(entries, problems):
        led, lproblems = ledger_status(entries)
        if problems or lproblems.get(str(ledger_path)):
            raise ShadowError("refused: the run index or this ledger fails its check: %s"
                              % "; ".join(problems + lproblems.get(str(ledger_path), [])))
        sha_before, rows_before = file_digest(ledger_path)
        if str(ledger_path) not in led and rows_before:
            raise ShadowError("refused: %s has rows no run recorded in the index; use a new --ledger" % ledger_path)
        return {"sha256_before": sha_before, "rows_before": rows_before}
    ledger_check(*read_index(state_dir)[:2])          # fail before cloning; checked again under the lock
    diffs = state_dir / ("%s-diffs" % name)
    run_id = "%s-%s" % (time.strftime("%Y%m%dT%H%M%SZ", time.gmtime()), os.urandom(3).hex())
    head = _git_read(target, "rev-parse", "HEAD").stdout.decode().strip()
    records, t0 = [], time.monotonic()
    ledger_path.parent.mkdir(parents=True, exist_ok=True)
    clone = writes.python_clone if writes else make_clone(target, scratch, "clone-" + name)
    jobs = []
    if args.last or args.range:
        jobs += [("history", c) for c in state_commits(clone, head, args.last, args.range)]
    if args.branches:
        jobs += [("branch", c) for c in branch_commits(clone, head, args.branches)]
    if args.live:
        jobs.append(("live", head))
    common = {"run": run_id, "target": name, "root_commits": roots, "ledger": str(ledger_path),
              "rust_build_commit": build["commit"], "rust_release": build["rust_release"], "cpython": cpython}
    with open(ledger_path, "a", encoding="utf-8") as ledger:
        started = append_index(state_dir, dict(common, event="started", head=head), ledger_check)
        print("%s run %s started (index head %s)" % (name, run_id, started), flush=True)
        for n, (mode, commit) in enumerate(jobs, 1):
            checkout(clone, scratch, commit, force=bool(writes))
            live = None
            if mode == "live":
                _, skipped = copy_ai_review(target, clone, scratch)
                live = {"uncommitted": target_uncommitted(target), "skipped_links": skipped}
            state_file = clone / STATE_PATH
            state = read_json_text(state_file.read_bytes()) if state_file.is_file() else None
            parent = _git_read(clone, "show", "%s^:%s" % (commit, STATE_PATH), check=False, scratch_clone=True)
            parent_state = read_json_text(parent.stdout) if parent.returncode == 0 else None
            items = sorted(work_items(state)) if (mode == "live" or args.items == "all") else changed_items(state, parent_state)
            phases = {i: v.get("phase") if isinstance(v, dict) else None for i, v in work_items(state).items()}
            meta = {"run": run_id, "target": name, "root_commits": roots,
                    "mode": writes.mode if writes else mode, "selection": mode, "commit": commit,
                    "installed_release": installed_release(clone), "rust_build_commit": build["commit"],
                    "rust_release": build["rust_release"], "cpython": cpython, "live": live}
            if writes:
                recs = writes.replay(meta, state, items, python, ledger, diffs)
            else:
                recs = replay_checkout(meta, clone, scratch, items, phases, python, args.rust, ledger, diffs)
            records += recs
            print("%s %d/%d %s %s items=%d calls=%d" % (name, n, len(jobs), mode, commit[:10], len(items), len(recs)),
                  flush=True)
    sha_after, rows_after = file_digest(ledger_path)
    classes = {}
    for r in records:
        classes[r["class"]] = classes.get(r["class"], 0) + 1
    started_line = [e for e in read_index(state_dir)[0] if e.get("run") == run_id and e.get("event") == "started"][0]
    rows_before = started_line["rows_before"]
    index_head = append_index(state_dir, dict(
        common, event="finished", head=head, rows_before=rows_before, sha256_before=started_line["sha256_before"],
        rows_after=rows_after, sha256_after=sha_after, classes=classes,
        diff_lines=[rows_before + k + 1 for k, r in enumerate(records) if r["class"] == "DIFF"]))
    summary = summarize(records)
    summary["surfaces"] = surface_summary(records, clock, utc_today(), None)
    if writes:
        summary.update(writes.summary(records, len(jobs)))
    summary["wall_seconds"] = round(time.monotonic() - t0, 1)
    summary["ledger"] = str(ledger_path)
    summary["run"] = run_id
    summary["index_head"] = index_head
    out = json.dumps(summary, indent=1, sort_keys=True)
    (state_dir / ("%s-%s.summary.json" % (name, run_id))).write_text(out + "\n")
    print(out)
    print("index head after run %s: %s (record it outside the state dir; check it with summary --expect-head)"
          % (run_id, index_head), file=sys.stderr)
    if writes:
        return writes.exit_status(summary)
    return 1 if summary["classes"].get("DIFF") else 0


# --------------------------------------------------------------- counters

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
    repos = clock.get("clock_repositories")
    if not isinstance(repos, dict) or not all(
            isinstance(v, dict) and re.fullmatch(r"[0-9a-f]{40}", str(v.get("root_commit"))) for v in repos.values()):
        raise ShadowError("%s: clock_repositories must map each name to its root_commit" % (path or CLOCK_FILE))
    for surf in clock["surfaces"].values():
        if surf.get("started") is not None:
            _date(surf["started"])
        surf.setdefault("resets", [])
        surf.setdefault("decisions", [])
        for r in surf["resets"] + surf["decisions"]:
            _date(r["date"])
    return clock


def clock_start(surf):
    """The date the surface's counted rows run from: its start, or its last
    reset. An undecided DIFF is judged against the start, never a reset."""
    dates = [surf["started"]] + [r["date"] for r in surf.get("resets", [])] if surf.get("started") else []
    return max(dates, key=_date) if dates else None


def decision_key(entry):
    return (entry.get("ledger_sha256"), entry.get("line"), entry.get("row_sha256"))


def row_key(rec):
    """A ledger row's identity: the sha256 of its ledger through the row, its
    line and its own sha256 (as read_ledger records them)."""
    return (rec.get("_ledger_sha"), rec.get("_line"), rec.get("_sha"))


def decisions_by_row(clock):
    """{(ledger sha256 through the row, line, row sha256): decision} over every
    surface (a reset is a port-error decision)."""
    out = {}
    for surf in clock["surfaces"].values():
        for r in surf.get("resets", []):
            out[decision_key(r)] = dict(r, decision=r.get("decision", "port-error"))
        for r in surf.get("decisions", []):
            out[decision_key(r)] = r
    return out


def _run_date(rec):
    return datetime.date(int(rec["run"][:4]), int(rec["run"][4:6]), int(rec["run"][6:8]))


def evidence_reason(rec, clock_repos, start):
    """None when the row advances its surface's clock; else why it is evidence
    only. A row counts only from a clock repository, from a run on or after the
    clock start, with the target's installed release equal to the release the
    Rust build ports, and on the reference CPython. A clock repository is
    known by its name and its pinned root commit."""
    if rec["mode"] in ("synthetic-write", "step-replay"):
        return rec["mode"]
    if rec["target"] not in clock_repos:
        return "evidence-repository"
    if clock_repos[rec["target"]]["root_commit"] not in (rec.get("root_commits") or []):
        return "unknown-repository"
    if start is None:
        return "clock-not-started"
    if _run_date(rec) < _date(start):
        return "before-clock-start"
    inst, ref = release_key(rec["installed_release"]), release_key(rec["rust_release"])
    if inst is None or ref is None:
        return "unknown-release"
    if inst < ref:
        return "older-release"
    if inst > ref:
        return "newer-release"
    if cpython_key(rec["cpython"]) != REFERENCE_CPYTHON:
        return "cpython-%s" % rec["cpython"]
    return None


def shown_class(rec, decisions):
    """The class, with a decided DIFF shown with its decision."""
    if rec["class"] == "DIFF" and row_key(rec) in decisions:
        return "DIFF (%s)" % decisions[row_key(rec)]["decision"]
    classification = rec.get("write", {}).get("classification", "port-error")
    if rec["class"] == "DIFF" and classification != "port-error":
        return f"DIFF ({classification})"
    return rec["class"]


def surface_summary(records, clock, today, integrity):
    """Per clock surface: start, days since the (re)start, the counters of the
    rows that advance the clock (counted) and of the others (evidence only, per
    reason), per repository, the unexplained DIFFs and the clock's status.
    An undecided DIFF is unexplained when its row passes every rule against
    the surface's original start: a reset moves the counted rows' start but
    covers only the row it decides. integrity None: a single run's records
    (no clock status)."""
    decisions = decisions_by_row(clock)
    repos = clock.get("clock_repositories", {})
    out = {}
    for name, surf in sorted(clock["surfaces"].items()):
        start = clock_start(surf)
        counted, evidence, per_repo, live_days, held = [], {}, {}, {}, []
        for r in records:
            if surface_of(r) != name:
                continue
            reason = evidence_reason(r, repos, start)
            row = dict(r, **{"class": shown_class(r, decisions)})
            pr = per_repo.setdefault(r["target"], {"counted": 0, "evidence_only": {}, "first_counted_commit": None,
                                                   "installed_releases": set()})
            pr["installed_releases"].add(str(r["installed_release"]))
            if reason:
                if row["class"] == "DIFF" and evidence_reason(r, repos, surf.get("started")) is None:
                    held.append(row)               # undecided, before a reset only: still unexplained
                evidence.setdefault(reason, []).append(row)
                pr["evidence_only"][reason] = pr["evidence_only"].get(reason, 0) + 1
                continue
            counted.append(row)
            pr["counted"] += 1
            pr["first_counted_commit"] = pr["first_counted_commit"] or r["commit"]
            if r["mode"] == "live":
                live_days.setdefault(r["target"], set()).add(_run_date(r))
        sub = summarize(counted)
        unexplained = sum(1 for r in counted if r["class"] == "DIFF") + len(held)
        ev_unexplained = sum(1 for rows in evidence.values() for r in rows if r["class"] == "DIFF") - len(held)
        no_evidence = [repo for repo in repos if not per_repo.get(repo, {}).get("counted")] if start else []
        if start is None:
            status = "not-started"
        elif integrity is None:
            status = "single-run (the clock status comes from summary --state-dir)"
        elif not integrity["ok"]:
            status = "NOT CLEAN: the run index check failed"
        elif unexplained:
            status = "NOT CLEAN: %d unexplained DIFF" % unexplained
            if held:
                status += " (%d before the last reset)" % len(held)
        elif not counted:
            status = "no clock evidence"
        else:
            status = "clean"
        weeks = {}
        for repo, days in live_days.items():
            for d in days:
                key = "%d-W%02d" % d.isocalendar()[:2]
                weeks.setdefault(repo, {})[key] = weeks.setdefault(repo, {}).get(key, 0) + 1
        out[name] = {
            "started": surf.get("started"), "clock_start": start, "resets": len(surf.get("resets", [])),
            "decisions": len(surf.get("decisions", [])), "status": status, "unexplained_diffs": unexplained,
            "days_since_start": (today - _date(start)).days if start else None,
            "counted": {"calls": sub["calls"], "classes": sub["classes"], "items_seen": sub["items_seen"],
                        "items_through_complete": sub["items_through_complete"], "items_target": ITEMS_TARGET,
                        "unexplained_diffs": unexplained - len(held)},
            "unexplained_before_reset": [{"commit": r["commit"], "op": r["op"], "run": r["run"], "line": r.get("_line")}
                                         for r in held],
            "evidence_only": {"calls": sum(len(v) for v in evidence.values()),
                              "unexplained_diffs": ev_unexplained,
                              "reasons": {k: summarize(v)["classes"] for k, v in sorted(evidence.items())}},
            "repositories": {k: dict(v, installed_releases=sorted(v["installed_releases"]))
                             for k, v in sorted(per_repo.items())},
            "no_clock_evidence": ["%s adds no clock evidence: no row with the installed release equal to the "
                                  "ported release and CPython %d.%d (installed releases seen: %s)"
                                  % (repo, *REFERENCE_CPYTHON,
                                     ", ".join(sorted(per_repo.get(repo, {}).get("installed_releases", []))) or "none")
                                  for repo in no_evidence],
            "live_days_per_week": {k: dict(sorted(v.items())) for k, v in sorted(weeks.items())},
        }
    return out


def cmd_summary(args):
    if args.expect_head is not None and not re.fullmatch(r"[0-9a-f]{64}", args.expect_head):
        raise ShadowError("refused: --expect-head needs the 64 lowercase hex digits of a sha256, not %r"
                          % args.expect_head)
    clock = load_clock(args.clock)
    today = utc_today()
    if args.ledger:
        records = [r for path in args.ledger for r in read_ledger(path)]
        integrity = {"ok": False, "problems": ["ledgers given by path, not read through the run index"]}
    else:
        state_dir = state_dir_of(args)
        entries, problems, hashes = read_index(state_dir)
        led, lproblems = ledger_status(entries)
        problems += [p for ps in lproblems.values() for p in ps]
        problems += orphan_diff_dirs(state_dir, entries)
        problems += diff_evidence_problems(state_dir, entries)
        if not entries:
            problems.append("the run index %s has no run" % (state_dir / INDEX_NAME))
        if args.expect_head is not None and args.expect_head not in hashes:
            problems.append("the expected index head %s is not a line of the run index" % args.expect_head)
        records = [r for ledger in led if Path(ledger).is_file() for r in read_ledger(ledger)]
        integrity = {"ok": not problems, "problems": problems,
                     "runs": len({e.get("run") for e in entries}), "ledgers": sorted(led),
                     "open_runs": sorted(r for s in led.values() for r in s["open"]),
                     "abandoned_runs": sorted(e.get("run") for e in entries if e.get("event") == "abandoned"),
                     "index_last_line_sha256": hashes[-1] if hashes else None,
                     "expected_head": args.expect_head}
    summary = summarize(records)
    write_classes = {}
    for r in records:
        if "write" in r:
            key = r["write"]["classification"]
            write_classes[key] = write_classes.get(key, 0) + 1
    if write_classes:
        summary["write_classifications"] = write_classes
    summary["integrity"] = integrity
    summary["surfaces"] = surface_summary(records, clock, today, integrity)
    print(json.dumps(summary, indent=1, sort_keys=True))
    clean = integrity["ok"] and all(s["status"] == "clean" for s in summary["surfaces"].values() if s["started"])
    return 0 if clean else 1


# --------------------------------------------------------------- decisions

def cmd_decide(args, decision=None):
    """Record the decision on one DIFF row of an indexed, unchanged ledger."""
    if getattr(args, "abandon_run", None):
        if args.ledger or args.line is not None or args.decision or args.surface or args.date:
            raise ShadowError("refused: --abandon-run takes only --state-dir and --reason")
        return cmd_abandon(args)
    for opt in ("ledger", "line"):
        if getattr(args, opt) is None:
            raise ShadowError("--%s is required" % opt)
    decision = decision or args.decision
    if decision is None:
        raise ShadowError("--decision is required")
    clock = load_clock(args.clock)
    state_dir = state_dir_of(args)
    ledger = Path(args.ledger).resolve()
    entries, problems, _ = read_index(state_dir)
    led, lproblems = ledger_status(entries)
    if problems or str(ledger) not in led or lproblems.get(str(ledger)):
        raise ShadowError("refused: %s is not an unchanged ledger of the run index %s"
                          % (ledger, state_dir / INDEX_NAME))
    lines = ledger_lines(ledger)
    if not 1 <= args.line <= len(lines):
        raise ShadowError("refused: %s has no line %d" % (ledger, args.line))
    raw = lines[args.line - 1].decode("utf-8").rstrip("\n")
    ledger_sha = sha256(b"".join(lines[:args.line]))
    rec = json.loads(raw)
    if rec.get("class") != "DIFF":
        raise ShadowError("refused: line %d is %r, not a DIFF" % (args.line, rec.get("class")))
    surface = surface_of(rec)
    if getattr(args, "surface", None) and args.surface != surface:
        raise ShadowError("refused: line %d belongs to surface %r, not %r" % (args.line, surface, args.surface))
    if surface not in clock["surfaces"]:
        raise ShadowError("refused: %r is not a clock surface" % surface)
    if decision == "port-error" and clock["surfaces"][surface].get("started") is None:
        raise ShadowError("refused: %r is not a started clock surface" % surface)
    if decision == "python-version" and cpython_key(rec.get("cpython")) == REFERENCE_CPYTHON:
        raise ShadowError("refused: line %d ran on the reference CPython %s; python-version names an "
                          "interpreter difference" % (args.line, rec.get("cpython")))
    if not args.reason.strip():
        raise ShadowError("refused: a decision needs a reason")
    row_sha = sha256(raw)
    key = (ledger_sha, args.line, row_sha)
    if key in decisions_by_row(clock):
        raise ShadowError("refused: line %d already has a decision (%s)"
                          % (args.line, decisions_by_row(clock)[key]["decision"]))
    today = utc_today()
    date = _date(args.date) if args.date else today
    if date < _run_date(rec):
        raise ShadowError("refused: %s is before the row's run date %s" % (date, _run_date(rec)))
    if date > today:
        raise ShadowError("refused: %s is after today (%s)" % (date, today))
    entry = {"decision": decision, "date": date.isoformat(), "reason": args.reason, "ledger": ledger.name,
             "ledger_sha256": ledger_sha, "line": args.line, "row_sha256": row_sha,
             "row": {k: rec.get(k) for k in ("run", "target", "mode", "commit", "op", "argv", "item",
                                             "installed_release", "rust_build_commit", "cpython")}}
    surf = clock["surfaces"][surface]
    surf["resets" if decision == "port-error" else "decisions"].append(entry)
    Path(args.clock or CLOCK_FILE).write_text(json.dumps(clock, indent=1, ensure_ascii=False) + "\n", "utf-8")
    print(json.dumps(entry, sort_keys=True))
    return 0


def cmd_abandon(args):
    """Acknowledge a run that started and never finished: its rows stay in the
    ledger, read like any other (each DIFF needs its own decision)."""
    state_dir = state_dir_of(args)
    run = args.abandon_run
    if not args.reason.strip():
        raise ShadowError("refused: an abandoned run needs a reason")

    def check(entries, problems):
        if problems:
            raise ShadowError("refused: the run index fails its check: %s" % "; ".join(problems))
        started = [e for e in entries if e.get("run") == run and e.get("event") == "started"]
        if not started:
            raise ShadowError("refused: the run index has no started run %s" % run)
        st = started[0]
        led, _ = ledger_status(entries)
        if run not in led[st["ledger"]]["open"]:
            raise ShadowError("refused: run %s is not open (it finished or was abandoned)" % run)
        lines = ledger_lines(st["ledger"])
        n = st["rows_before"]
        if len(lines) < n or sha256(b"".join(lines[:n])) != st["sha256_before"]:
            raise ShadowError("refused: %s no longer starts with the ledger run %s started from" % (st["ledger"], run))
        if lines and not lines[-1].endswith(b"\n"):
            raise ShadowError("refused: %s ends in a partial row" % st["ledger"])
        classes, diff_lines = {}, []
        for k, raw in enumerate(lines[n:], n + 1):
            rec = read_json_text(raw)
            if not isinstance(rec, dict):
                raise ShadowError("refused: %s line %d is not a row" % (st["ledger"], k))
            classes[rec.get("class")] = classes.get(rec.get("class"), 0) + 1
            if rec.get("class") == "DIFF":
                diff_lines.append(k)
        # The rows must still hold the run's DIFF evidence: rows cut or deleted
        # below its diffs dirs are refused.
        found, _, lacking = match_diff_dirs(run, st["ledger"], n + 1, lines[n:],
                                            diff_dirs_by_run(state_dir).get(run, []), last_may_lack=True)
        if found:
            raise ShadowError("refused: the ledger and the diffs dirs of run %s disagree: %s" % (run, "; ".join(found)))
        return {k: st.get(k) for k in ("target", "root_commits", "ledger", "head", "rows_before", "sha256_before")} | {
            "rows_after": len(lines), "sha256_after": sha256(b"".join(lines)), "classes": classes,
            "diff_lines": diff_lines, "diff_lines_without_dir": lacking}
    head = append_index(state_dir, {"event": "abandoned", "run": run, "reason": args.reason,
                                    "date": utc_today().isoformat()}, check)
    print(json.dumps({"abandoned": run, "index_head": head}, sort_keys=True))
    return 0


def cmd_reset(args):
    """Record a DIFF classified as a port error; restarts the surface's clock."""
    return cmd_decide(args, "port-error")


# --------------------------------------------------------------------- pin

def cmd_pin(args):
    """Build the release front ends of a clean tree and copy them into a pinned dir."""
    tree, out = Path(args.tree).resolve(), Path(args.out).resolve()

    def dirty():
        return _git_read(tree, "status", "--porcelain", "--", "rust/crates", "rust/Cargo.toml",
                         "rust/Cargo.lock").stdout.strip()
    if dirty():
        raise ShadowError("refused: %s has uncommitted changes under rust/" % tree)
    commit = _git_read(tree, "rev-parse", "HEAD").stdout.decode().strip()
    # A fresh target dir of its own, passed explicitly: CARGO_TARGET_DIR or a
    # config build.target-dir cannot send the build elsewhere, and nothing left
    # from an earlier build can be copied.
    target_dir = out / "cargo-target"
    if target_dir.exists():
        shutil.rmtree(target_dir)
    out.mkdir(parents=True, exist_ok=True)
    (out / "build.json").unlink(missing_ok=True)
    cargo = [args.cargo, "build", "--release", "--locked", "--target-dir", str(target_dir), "-p", RUST_PACKAGE]
    for name in RUST_BINARIES.values():
        cargo += ["--bin", name]
    p = subprocess.run(cargo, cwd=str(tree / "rust"))
    if p.returncode != 0:
        raise ShadowError("%s failed (exit %d)" % (" ".join(cargo), p.returncode))
    if dirty() or _git_read(tree, "rev-parse", "HEAD").stdout.decode().strip() != commit:
        raise ShadowError("refused: %s changed during the build" % tree)
    m = rust_release_match((tree / RUST_CONSTANTS).read_text("utf-8"))
    sums = {}
    for name in RUST_BINARIES.values():
        src = target_dir / "release" / name
        if not src.is_file():
            raise ShadowError("%s missing after the build" % src)
        shutil.copy2(src, out / name)
        sums[name] = sha256((out / name).read_bytes())
    shutil.rmtree(target_dir)
    build = {"built_by": BUILT_BY, "cargo": cargo[1:], "commit": commit,
             "rust_release": m.group(1) if m else None, "sha256": sums}
    (out / "build.json").write_text(json.dumps(build, indent=1, sort_keys=True) + "\n")
    print(json.dumps(build, sort_keys=True))
    return 0


def main(argv=None):
    ap = argparse.ArgumentParser(prog="shadow.py", description=__doc__.split("\n\n")[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("pin")
    p.add_argument("--tree", required=True)
    p.add_argument("--out", required=True)
    p.add_argument("--cargo", default="cargo")
    p = sub.add_parser("run")
    p.add_argument("--target", required=True)
    p.add_argument("--rust", required=True, help="a pinned dir (shadow.py pin)")
    p.add_argument("--scratch", required=True)
    p.add_argument("--state-dir", default=None, help="the run index and ledgers (default: $SHADOW_STATE_DIR)")
    p.add_argument("--last", type=int, default=None)
    p.add_argument("--range", default=None, help="A..B, as git log takes it")
    p.add_argument("--branches", type=int, default=None, help="the last N state commits on the other branches")
    p.add_argument("--live", action="store_true")
    p.add_argument("--items", choices=("changed", "all"), default="changed")
    p.add_argument("--ledger", default=None)
    p.add_argument("--python", default=None, help="the interpreter (default: python3 on PATH)")
    p.add_argument("--clock", default=None, help="the clock file (default: rust/shadow/clock.json)")
    from shadow_writes import add_parser, cmd_run_writes
    import shadow_steps
    add_parser(sub)
    shadow_steps.add_parser(sub)
    p = sub.add_parser("summary")
    p.add_argument("ledger", nargs="*")
    p.add_argument("--state-dir", default=None)
    p.add_argument("--clock", default=None)
    p.add_argument("--expect-head", default=None,
                   help="the sha256 of an index line recorded outside the state dir: it must still be in the chain")
    for cmd in ("decide", "reset"):
        p = sub.add_parser(cmd)
        p.add_argument("--state-dir", default=None)
        p.add_argument("--ledger", required=cmd == "reset")
        p.add_argument("--line", type=int, required=cmd == "reset", help="1-based line of the DIFF row")
        if cmd == "decide":
            p.add_argument("--decision", default=None, choices=DECISIONS)
            p.add_argument("--surface", default=None)
            p.add_argument("--abandon-run", default=None, help="acknowledge a run that started and never finished")
        else:
            p.add_argument("--surface", required=True)
        p.add_argument("--reason", required=True)
        p.add_argument("--date", default=None, help="YYYY-MM-DD, UTC, not after today (default: today)")
        p.add_argument("--clock", default=None)
    args = ap.parse_args(argv)
    try:
        return {"pin": cmd_pin, "run": cmd_run, "run-writes": lambda a: cmd_run_writes(sys.modules[__name__], a),
                "run-steps": lambda a: shadow_steps.cmd_run_steps(sys.modules[__name__], a),
                "summary": cmd_summary, "decide": cmd_decide,
                "reset": cmd_reset}[args.cmd](args)
    except (ShadowError, parity.HarnessError, ValueError, KeyError) as exc:
        print("shadow.py: %s" % exc, file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
