#!/usr/bin/env python3
"""Parity harness: run the Python Workflow and its Rust port on the same case
and compare byte for byte. Temporary tool, deleted at cutover. Stdlib only.

    parity.py list
    parity.py record <case|dir>   run Python, write expected/
    parity.py check  <case|dir>   run Rust, diff against expected/
    parity.py both   <case|dir>   run both, diff them against each other

See README.md for the case format and the hermetic environment.
"""
import argparse
import difflib
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent  # the Python Workflow tree (this repository)
CASES_DIR = HERE / "cases"
DEFECTS_FILE = HERE / "defects.toml"
DEFAULT_TIMEOUT = 120
ALLOWED_ENV_PREFIXES = ("WF_", "WORKFLOW_", "PARITY_")
SNAPSHOT_SKIP = {".git"}
FIXED_DATE = "2000-01-01T00:00:00+0000"


class HarnessError(Exception):
    pass


# --------------------------------------------------------------------- cases

class Case:
    def __init__(self, directory):
        self.dir = Path(directory).resolve()
        try:
            self.spec = json.loads((self.dir / "case.json").read_text("utf-8"))
        except (OSError, ValueError) as exc:
            raise HarnessError("%s: cannot read case.json: %s" % (self.dir, exc))
        s = self.spec
        self.id = s.get("id")
        if self.id != self.dir.name:
            raise HarnessError("%s: id %r must equal the directory name" % (self.dir, self.id))
        self.kind = s.get("kind")
        if self.kind not in ("cli", "function"):
            raise HarnessError("%s: kind must be cli or function" % self.id)
        self.cwd_tree = bool(s.get("cwd_tree", False))
        self.env = dict(s.get("env", {}))
        for k in self.env:
            if not k.startswith(ALLOWED_ENV_PREFIXES):
                raise HarnessError("%s: env %s not allowlisted (prefixes %s)" % (self.id, k, ALLOWED_ENV_PREFIXES))
        self.defect = s.get("defect")
        self.normalize = list(s.get("normalize", []))
        for n in self.normalize:
            if n not in NORMALIZERS:
                raise HarnessError("%s: unknown normalizer %r" % (self.id, n))
        self.timeout = float(s.get("timeout", DEFAULT_TIMEOUT))
        self.stdin = s.get("stdin", "")
        if self.defect is not None:
            check_defect(self.id, self.defect)

    @property
    def expected(self):
        return self.dir / "expected"

    def command(self, side):
        """Return (argv, stdin_bytes) for `side`, or None when the side is not
        configured. Placeholders are expanded by `expand`."""
        s = self.spec
        if self.kind == "cli":
            argv = s.get("argv", {}).get(side)
            if argv is None:
                return None
            return [expand(a) for a in argv], self.stdin.encode("utf-8")
        fn = s.get("function", {})
        body = {"args": s.get("args", []), "kwargs": s.get("kwargs", {})}
        if side == "python":
            argv = [expand("{PYTHON}"), str(HERE / "adapters" / "py_call.py"),
                    "--path", str(REPO / "scripts"), fn["python"]]
            return argv, json.dumps(body).encode("utf-8")
        shim = fn.get("rust_shim")
        if shim is None:
            return None
        body["op"] = fn["rust_op"]
        return [expand(a) for a in shim], json.dumps(body).encode("utf-8")


def expand(arg):
    return (arg.replace("{PYTHON}", sys.executable)
               .replace("{WF}", str(REPO))
               .replace("{PARITY}", str(HERE))
               .replace("{RUST_TARGET}", os.environ.get("PARITY_RUST_TARGET", str(REPO / "rust" / "target" / "debug"))))


def rust_available(cmd):
    if cmd is None:
        return False
    exe = cmd[0]
    return shutil.which(exe) is not None if os.sep not in exe else os.access(exe, os.X_OK)


def check_defect(case_id, defect_id):
    try:
        reg = tomllib.loads(DEFECTS_FILE.read_text("utf-8"))
    except (OSError, ValueError) as exc:
        raise HarnessError("cannot read defect register: %s" % exc)
    for d in reg.get("defect", []):
        if d.get("id") == defect_id:
            if d.get("example"):
                raise HarnessError("%s: defect %s is an example entry" % (case_id, defect_id))
            if case_id not in d.get("cases", []):
                raise HarnessError("%s: defect %s does not list this case in defects.toml" % (case_id, defect_id))
            return
    raise HarnessError("%s: defect %s is not in defects.toml" % (case_id, defect_id))


def discover(target):
    """A case dir, a bare case id under cases/, or a dir containing cases."""
    p = Path(target)
    if not p.exists() and (CASES_DIR / target).exists():
        p = CASES_DIR / target
    if not p.exists():
        raise HarnessError("no such case or directory: %s" % target)
    if (p / "case.json").is_file():
        return [Case(p)]
    found = sorted(c.parent for c in p.rglob("case.json"))
    if not found:
        raise HarnessError("no case.json under %s" % p)
    return [Case(d) for d in found]


# ----------------------------------------------------------------- execution

def hermetic_env(case, home, extra=None):
    env = {
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "HOME": str(home),
        "LANG": "C.UTF-8", "LC_ALL": "C.UTF-8", "TZ": "UTC",
        "PYTHONHASHSEED": "0", "PYTHONDONTWRITEBYTECODE": "1",
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": str(Path(home) / "empty-gitconfig"),
        "GIT_AUTHOR_NAME": "Parity", "GIT_AUTHOR_EMAIL": "parity@example.invalid",
        "GIT_COMMITTER_NAME": "Parity", "GIT_COMMITTER_EMAIL": "parity@example.invalid",
        "GIT_AUTHOR_DATE": FIXED_DATE, "GIT_COMMITTER_DATE": FIXED_DATE,
        "GIT_TERMINAL_PROMPT": "0",
    }
    env.update(case.env)
    if extra:
        env.update(extra)
    return env


def snapshot(root):
    """Map relative path -> entry for everything under root (skipping .git)."""
    snap = {}
    for dirpath, dirnames, filenames in os.walk(root):
        dirnames[:] = sorted(d for d in dirnames if d not in SNAPSHOT_SKIP)
        rel_dir = Path(dirpath).relative_to(root)
        for name in dirnames + sorted(filenames):
            full = Path(dirpath) / name
            rel = (rel_dir / name).as_posix()
            if full.is_symlink():
                snap[rel] = {"type": "symlink", "target": os.readlink(full)}
            elif full.is_dir():
                snap[rel] = {"type": "dir"}
            else:
                data = full.read_bytes()
                snap[rel] = {"type": "file", "sha256": hashlib.sha256(data).hexdigest(),
                             "exec": bool(full.stat().st_mode & 0o100), "data": data}
    return snap


def run_side(case, side):
    """Run one side in a fresh hermetic dir. Returns a result dict, or None when
    the side is not available."""
    cmd = case.command(side)
    if cmd is None or (side == "rust" and not rust_available(cmd[0])):
        return None
    argv, stdin = cmd
    with tempfile.TemporaryDirectory(prefix="parity-") as tmp:
        tmp = Path(tmp)
        home, cwd = tmp / "home", tmp / "cwd"
        home.mkdir()
        cwd.mkdir()
        (home / "empty-gitconfig").write_bytes(b"")
        if case.cwd_tree and (case.dir / "input").is_dir():
            shutil.copytree(case.dir / "input", cwd, symlinks=True, dirs_exist_ok=True)
        before = set(snapshot(cwd))
        env = hermetic_env(case, home, {"GIT_CEILING_DIRECTORIES": str(tmp)})
        try:
            proc = subprocess.run(argv, input=stdin, capture_output=True, cwd=cwd, env=env, timeout=case.timeout)
        except subprocess.TimeoutExpired:
            raise HarnessError("%s: %s side timed out after %ss" % (case.id, side, case.timeout))
        except OSError as exc:
            raise HarnessError("%s: cannot run %s side %s: %s" % (case.id, side, argv[0], exc))
        after = snapshot(cwd)
        res = {
            "stdout": proc.stdout, "stderr": proc.stderr, "exit_code": proc.returncode,
            "files": after, "deleted": sorted(before - set(after)),
        }
        return normalize(case, res, {str(cwd): "<CWD>", str(home): "<HOME>", str(tmp): "<TMP>"})


def _norm_paths(data, repl):
    for k, v in repl.items():
        data = data.replace(k.encode(), v.encode())
    return data


NORMALIZERS = {
    # Replace the random temp root, cwd and home paths in stdout and stderr.
    "tmp-paths": lambda res, repl: {**res, "stdout": _norm_paths(res["stdout"], repl),
                                    "stderr": _norm_paths(res["stderr"], repl)},
}


def normalize(case, res, repl):
    for n in case.normalize:
        res = NORMALIZERS[n](res, repl)
    return res


# -------------------------------------------------------------- expected I/O

def write_expected(case, res):
    exp = case.expected
    if exp.exists():
        shutil.rmtree(exp)
    (exp / "files").mkdir(parents=True)
    (exp / "stdout").write_bytes(res["stdout"])
    (exp / "stderr").write_bytes(res["stderr"])
    (exp / "exit_code").write_text("%d\n" % res["exit_code"])
    entries = {}
    for rel, e in sorted(res["files"].items()):
        entries[rel] = {k: v for k, v in e.items() if k != "data"}
        if e["type"] == "file":
            dest = exp / "files" / rel
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_bytes(e["data"])
    (exp / "files.json").write_text(
        json.dumps({"entries": entries, "deleted": res["deleted"]}, indent=2, sort_keys=True) + "\n")


def read_expected(case):
    exp = case.expected
    if not (exp / "exit_code").is_file():
        raise HarnessError("%s: not recorded; run `parity.py record %s`" % (case.id, case.id))
    man = json.loads((exp / "files.json").read_text("utf-8"))
    files = {}
    for rel, e in man["entries"].items():
        e = dict(e)
        if e["type"] == "file":
            e["data"] = (exp / "files" / rel).read_bytes()
        files[rel] = e
    return {"stdout": (exp / "stdout").read_bytes(), "stderr": (exp / "stderr").read_bytes(),
            "exit_code": int((exp / "exit_code").read_text()), "files": files, "deleted": man["deleted"]}


# ----------------------------------------------------------------- comparing

def first_diff(a, b):
    n = min(len(a), len(b))
    i = next((k for k in range(n) if a[k] != b[k]), n)
    lo = max(0, i - 8)
    return "first difference at byte %d (lengths %d vs %d): %r vs %r" % (
        i, len(a), len(b), a[lo:i + 16], b[lo:i + 16])


def text_diff(a, b, na, nb):
    try:
        ta, tb = a.decode("utf-8"), b.decode("utf-8")
    except UnicodeDecodeError:
        return ""
    return "".join(difflib.unified_diff(ta.splitlines(True), tb.splitlines(True), na, nb, n=2))


def compare(want, got, wname, gname):
    """List of mismatch report strings; empty when identical."""
    out = []
    for key in ("stdout", "stderr"):
        if want[key] != got[key]:
            out.append("%s differs: %s\n%s" % (key, first_diff(want[key], got[key]),
                                              text_diff(want[key], got[key], wname + "/" + key, gname + "/" + key)))
    if want["exit_code"] != got["exit_code"]:
        out.append("exit code differs: %s %d vs %s %d" % (wname, want["exit_code"], gname, got["exit_code"]))
    wf, gf = want["files"], got["files"]
    for rel in sorted(set(wf) | set(gf)):
        a, b = wf.get(rel), gf.get(rel)
        if a is None:
            out.append("files: %s only in %s" % (rel, gname))
        elif b is None:
            out.append("files: %s only in %s" % (rel, wname))
        elif a["type"] != b["type"]:
            out.append("files: %s type %s vs %s" % (rel, a["type"], b["type"]))
        elif a["type"] == "symlink" and a["target"] != b["target"]:
            out.append("files: %s symlink target %r vs %r" % (rel, a["target"], b["target"]))
        elif a["type"] == "file":
            if a["data"] != b["data"]:
                out.append("files: %s content differs: %s\n%s" % (
                    rel, first_diff(a["data"], b["data"]), text_diff(a["data"], b["data"], wname + "/" + rel, gname + "/" + rel)))
            elif a["exec"] != b["exec"]:
                out.append("files: %s exec bit %s vs %s" % (rel, a["exec"], b["exec"]))
    if want["deleted"] != got["deleted"]:
        out.append("files: deleted set differs: %s vs %s" % (want["deleted"], got["deleted"]))
    return out


# ------------------------------------------------------------------ commands

def cmd_record(case):
    first = run_side(case, "python")
    if first is None:
        raise HarnessError("%s: no python command" % case.id)
    second = run_side(case, "python")
    drift = compare(first, second, "run1", "run2")
    if drift:
        return "ERROR", "python side is not deterministic under the hermetic environment:\n" + "\n".join(drift)
    write_expected(case, first)
    return "RECORDED", "exit %d, stdout %d B, stderr %d B, %d files" % (
        first["exit_code"], len(first["stdout"]), len(first["stderr"]), len(first["files"]))


def with_defect(case, status, detail):
    if case.defect:
        return status, "[defect %s] %s" % (case.defect, detail)
    return status, detail


def cmd_check(case):
    want = read_expected(case)
    got = run_side(case, "rust")
    if got is None:
        return "SKIP", "rust-missing"
    diffs = compare(want, got, "python-expected", "rust")
    if diffs:
        return with_defect(case, "FAIL", "\n".join(diffs))
    return with_defect(case, "PASS", "Rust reproduces the recorded Python behaviour" if case.defect else "")


def cmd_both(case):
    py = run_side(case, "python")
    rs = run_side(case, "rust")
    if rs is None:
        return "SKIP", "rust-missing"
    diffs = compare(py, rs, "python", "rust")
    if diffs:
        return with_defect(case, "FAIL", "\n".join(diffs))
    return with_defect(case, "PASS", "")


def cmd_list(_args):
    for c in discover(str(CASES_DIR)) if CASES_DIR.is_dir() else []:
        cmd = c.command("rust")
        rust = "rust-ready" if rust_available(cmd[0] if cmd else None) else "rust-missing"
        rec = "recorded" if (c.expected / "exit_code").is_file() else "unrecorded"
        print("%-40s %-8s %-10s %-12s%s" % (c.id, c.kind, rec, rust, "  defect=" + c.defect if c.defect else ""))
    return 0


def main(argv=None):
    ap = argparse.ArgumentParser(prog="parity.py", description=__doc__.split("\n")[0])
    sub = ap.add_subparsers(dest="command", required=True)
    sub.add_parser("list")
    for name in ("record", "check", "both"):
        sub.add_parser(name).add_argument("target")
    args = ap.parse_args(argv)
    if args.command == "list":
        try:
            return cmd_list(args)
        except HarnessError as exc:
            print("ERROR: %s" % exc, file=sys.stderr)
            return 2
    fn = {"record": cmd_record, "check": cmd_check, "both": cmd_both}[args.command]
    bad, counts = False, {}
    try:
        cases = discover(args.target)
    except HarnessError as exc:
        print("ERROR: %s" % exc, file=sys.stderr)
        return 2
    for case in cases:
        try:
            status, detail = fn(case)
        except HarnessError as exc:
            status, detail = "ERROR", str(exc)
        counts[status] = counts.get(status, 0) + 1
        print("%-8s %s%s" % (status, case.id, (": " + detail) if detail else ""))
        bad |= status in ("FAIL", "ERROR")
    print("summary: " + ", ".join("%d %s" % (v, k) for k, v in sorted(counts.items())))
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
