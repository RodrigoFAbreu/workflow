#!/usr/bin/env python3
"""Parity harness: run the Python Workflow and its Rust port on the same case
and compare byte for byte. Temporary tool, deleted at cutover. Stdlib only.

    parity.py list
    parity.py record <case|dir>   run Python, write expected/
    parity.py record-rust <case>  run Rust, write expected-rust/ (divergence cases only)
    parity.py check  <case|dir>   run Rust, diff against expected/
    parity.py both   <case|dir>   run both, diff them against each other

See README.md for the case format and the hermetic environment.
"""
import argparse
import difflib
import hashlib
import json
import os
import re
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
        self.normalize = [parse_use(self.id, u) for u in s.get("normalize", [])]
        self.runtime_exception = any(u["name"] == "py-runtime-exception" for u in self.normalize)
        if self.runtime_exception and not (s.get("defect") or s.get("runtime_exception_note")):
            raise HarnessError("%s: py-runtime-exception needs a defect id or runtime_exception_note" % self.id)
        self.timeout = float(s.get("timeout", DEFAULT_TIMEOUT))
        self.stdin = s.get("stdin", "")
        self.divergence = False
        if self.defect is not None:
            self.divergence = check_defect(self.id, self.defect)["kind"] == "divergence"
        self.note = s.get("note")
        self.chmod = parse_chmod(self.id, s.get("chmod", {}))
        if self.expected_rust.exists() and not self.divergence:
            raise HarnessError("%s: expected-rust/ exists but the case does not name a divergence id "
                               "(reproduce cases and plain cases have no expected-rust/)" % self.id)

    @property
    def expected(self):
        return self.dir / "expected"

    @property
    def expected_rust(self):
        return self.dir / "expected-rust"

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
                    "--path", str(REPO / "scripts"), "--path", str(HERE / "adapters"), fn["python"]]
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


def load_register():
    """The defect register as {id: entry}. Every entry has a kind (default
    "reproduce"); a "divergence" entry must cite a decision id (D-0nn)."""
    try:
        reg = tomllib.loads(DEFECTS_FILE.read_text("utf-8"))
    except (OSError, ValueError) as exc:
        raise HarnessError("cannot read defect register: %s" % exc)
    out = {}
    for d in reg.get("defect", []):
        d = dict(d)
        d.setdefault("kind", "reproduce")
        if d["kind"] not in ("reproduce", "divergence"):
            raise HarnessError("defects.toml: %s has unknown kind %r" % (d.get("id"), d["kind"]))
        if d["kind"] == "divergence" and not re.search(r"D-0\d\d", d.get("description", "")):
            raise HarnessError("defects.toml: divergence %s must cite a decision id (D-0nn) in its description"
                               % d.get("id"))
        out[d.get("id")] = d
    return out


def check_defect(case_id, defect_id):
    d = load_register().get(defect_id)
    if d is None:
        raise HarnessError("%s: defect %s is not in defects.toml" % (case_id, defect_id))
    if d.get("example"):
        raise HarnessError("%s: defect %s is an example entry" % (case_id, defect_id))
    if case_id not in d.get("cases", []):
        raise HarnessError("%s: defect %s does not list this case in defects.toml" % (case_id, defect_id))
    return d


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


def parse_chmod(case_id, spec):
    if not isinstance(spec, dict):
        raise HarnessError("%s: chmod must be an object {path: mode}" % case_id)
    out = {}
    for path, mode in spec.items():
        parts = Path(path).parts
        if not path or os.path.isabs(path) or ".." in parts:
            raise HarnessError("%s: chmod path %r must be relative and stay inside the cwd" % (case_id, path))
        if not isinstance(mode, str) or not re.fullmatch(r"0o[0-7]{1,4}", mode):
            raise HarnessError("%s: chmod mode %r must be an octal string like \"0o000\"" % (case_id, mode))
        out[Path(*parts).as_posix()] = int(mode, 8)
    return out


def apply_chmod(case, cwd):
    """Apply the case's chmod map inside cwd (after input/ is copied). Every
    path must exist and resolve (symlinks included) to inside cwd. Deeper paths
    go first so a locked parent never hides a child."""
    base = Path(os.path.realpath(cwd))
    targets = []
    for rel, mode in case.chmod.items():
        full = Path(cwd) / rel
        if not os.path.lexists(full):
            raise HarnessError("%s: chmod path %r does not exist in the cwd tree" % (case.id, rel))
        real = Path(os.path.realpath(full))
        if real != base and base not in real.parents:
            raise HarnessError("%s: chmod path %r resolves outside the cwd" % (case.id, rel))
        targets.append((real, mode))
    for real, mode in sorted(targets, key=lambda t: -len(t[0].parts)):
        os.chmod(real, mode)


def restore_permissions(root):
    """Make everything under root removable again: 0o700 dirs, 0o600 files."""
    stack = [Path(root)]
    while stack:
        d = stack.pop()
        try:
            os.chmod(d, 0o700)
            names = os.listdir(d)
        except OSError:
            continue
        for n in names:
            f = d / n
            if f.is_symlink():
                continue
            if f.is_dir():
                stack.append(f)
            else:
                try:
                    os.chmod(f, 0o600)
                except OSError:
                    pass


def snapshot(root):
    """Map relative path -> entry for everything under root (skipping .git).

    A file or directory that is not readable (a chmod case) is recorded as
    {type, mode, unreadable: true} with no content, and an unreadable
    directory is not descended into, so the snapshot is deterministic and the
    permission state itself is part of the comparison."""
    snap = {}
    unreadable_dirs = []
    for dirpath, dirnames, filenames in os.walk(root):
        keep = []
        for d in sorted(x for x in dirnames if x not in SNAPSHOT_SKIP):
            full = Path(dirpath) / d
            if not full.is_symlink() and not os.access(full, os.R_OK | os.X_OK):
                rel = (Path(dirpath).relative_to(root) / d).as_posix()
                snap[rel] = {"type": "dir", "mode": oct(full.stat().st_mode & 0o777), "unreadable": True}
                unreadable_dirs.append(rel)
            else:
                keep.append(d)
        dirnames[:] = keep
        rel_dir = Path(dirpath).relative_to(root)
        for name in keep + sorted(filenames):
            full = Path(dirpath) / name
            rel = (rel_dir / name).as_posix()
            if full.is_symlink():
                snap[rel] = {"type": "symlink", "target": os.readlink(full)}
            elif full.is_dir():
                snap[rel] = {"type": "dir"}
            elif not os.access(full, os.R_OK):
                snap[rel] = {"type": "file", "mode": oct(full.stat().st_mode & 0o777), "unreadable": True}
            else:
                data = full.read_bytes()
                snap[rel] = {"type": "file", "sha256": hashlib.sha256(data).hexdigest(),
                             "exec": bool(full.stat().st_mode & 0o100), "data": data}
    snap_dirs = tuple(d + "/" for d in unreadable_dirs)
    return snap, snap_dirs


def run_side(case, side):
    """Run one side in a fresh hermetic dir. Returns a result dict, or None when
    the side is not available."""
    cmd = case.command(side)
    if cmd is None or (side == "rust" and not rust_available(cmd[0])):
        return None
    argv, stdin = cmd
    tmp = Path(tempfile.mkdtemp(prefix="parity-"))
    try:
        home, cwd = tmp / "home", tmp / "cwd"
        home.mkdir()
        cwd.mkdir()
        (home / "empty-gitconfig").write_bytes(b"")
        if case.cwd_tree and (case.dir / "input").is_dir():
            shutil.copytree(case.dir / "input", cwd, symlinks=True, dirs_exist_ok=True)
        before = set(snapshot(cwd)[0])
        apply_chmod(case, cwd)
        env = hermetic_env(case, home, {"GIT_CEILING_DIRECTORIES": str(tmp)})
        try:
            proc = subprocess.run(argv, input=stdin, capture_output=True, cwd=cwd, env=env, timeout=case.timeout)
        except subprocess.TimeoutExpired:
            raise HarnessError("%s: %s side timed out after %ss" % (case.id, side, case.timeout))
        except OSError as exc:
            raise HarnessError("%s: cannot run %s side %s: %s" % (case.id, side, argv[0], exc))
        after, locked = snapshot(cwd)
        # paths inside an unreadable directory cannot be listed: not "deleted"
        gone = sorted(p for p in before - set(after) if not p.startswith(locked))
        res = {
            "stdout": proc.stdout, "stderr": proc.stderr, "exit_code": proc.returncode,
            "files": after, "deleted": gone,
        }
        res["root"], res["repo"] = str(tmp), str(REPO)
        return res
    finally:
        restore_permissions(tmp)
        shutil.rmtree(tmp, ignore_errors=True)


# -------------------------------------------------------------- normalizers
# D-005: a closed set of named normalizers. Each use in case.json is
# {"name": ..., "where": ...}. A value is replaced only at the declared
# location AND when it matches the normalizer's pattern; everywhere else it
# stays raw and a difference FAILs. Expected outputs are stored raw; both
# sides are normalized only inside the compare.

_PATTERNS = {
    "utc-now": r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?Z",
    "uuid-hex": r"(?<![0-9a-fA-F])[0-9a-f]{32}(?![0-9a-fA-F])",
    "pid": r"(?<!\d)\d+(?!\d)",
}
_PLACEHOLDER = {"utc-now": "<utc-now>", "uuid-hex": "<uuid-hex>", "pid": "<pid>",
                "tmp-paths": "<ROOT>", "abs-repo-root": "<REPO>"}
NORMALIZERS = set(_PLACEHOLDER) | {"py-runtime-exception"}
_WHERE = (re.compile(r"^(?P<t>stdout|stderr)(?::(?P<m>\$.*|re:.*))?$"),
          re.compile(r"^file:(?P<f>.+?):(?P<m>\$.*|re:.*)$"))


def parse_use(case_id, use):
    if not isinstance(use, dict) or set(use) != {"name", "where"}:
        raise HarnessError('%s: normalize entries are {"name", "where"} objects' % case_id)
    name, where = use["name"], use["where"]
    if name not in NORMALIZERS:
        raise HarnessError("%s: unknown normalizer %r" % (case_id, name))
    if name == "py-runtime-exception":
        if where != "stderr":
            raise HarnessError('%s: py-runtime-exception must be declared with where "stderr"' % case_id)
        return {"name": name, "where": where, "target": "stderr", "file": None, "mode": None}
    for rx in _WHERE:
        m = rx.match(where)
        if m and m.group("m"):
            d = m.groupdict()
            mode = d["m"]
            if mode.startswith("re:"):
                try:
                    re.compile(mode[3:])
                except re.error as exc:
                    raise HarnessError("%s: bad regex in %r: %s" % (case_id, where, exc))
            return {"name": name, "where": where, "target": d.get("t") or "file", "file": d.get("f"), "mode": mode}
    raise HarnessError("%s: bad where %r (use stdout:$.path, stderr:re:REGEX, file:PATH:$.path, file:PATH:re:REGEX)"
                       % (case_id, where))


def _ws(t, i):
    while i < len(t) and t[i] in " \t\r\n":
        i += 1
    return i


def _json_spans(t, i=0):
    """Parse JSON text keeping byte spans: returns (node, end). A node is
    ("obj", start, end, [(key, node)]), ("arr", start, end, [node]) or
    ("val", start, end, value)."""
    i = _ws(t, i)
    start = i
    if t[i] == "{":
        i, items = _ws(t, i + 1), []
        if t[i] == "}":
            return ("obj", start, i + 1, items), i + 1
        while True:
            key, i = json.JSONDecoder().raw_decode(t, _ws(t, i))
            i = _ws(t, i)
            if t[i] != ":":
                raise ValueError("expected ':'")
            node, i = _json_spans(t, i + 1)
            items.append((key, node))
            i = _ws(t, i)
            if t[i] == ",":
                i += 1
            elif t[i] == "}":
                return ("obj", start, i + 1, items), i + 1
            else:
                raise ValueError("expected ',' or '}'")
    if t[i] == "[":
        i, items = _ws(t, i + 1), []
        if t[i] == "]":
            return ("arr", start, i + 1, items), i + 1
        while True:
            node, i = _json_spans(t, i)
            items.append(node)
            i = _ws(t, i)
            if t[i] == ",":
                i += 1
            elif t[i] == "]":
                return ("arr", start, i + 1, items), i + 1
            else:
                raise ValueError("expected ',' or ']'")
    val, end = json.JSONDecoder().raw_decode(t, i)
    return ("val", start, end, val), end


def _select(node, segs):
    if not segs:
        return [node]
    seg, rest, out = segs[0], segs[1:], []
    if node[0] == "obj":
        for k, child in node[3]:
            if seg == "*" or k == seg:
                out += _select(child, rest)
    elif node[0] == "arr":
        for n, child in enumerate(node[3]):
            if seg == "*" or seg == str(n):
                out += _select(child, rest)
    return out


def _leaf_sub(name, raw, value, ctx):
    """New raw text for a JSON leaf, or None when it does not match."""
    if name in ("tmp-paths", "abs-repo-root"):
        needle = ctx["root"] if name == "tmp-paths" else ctx["repo"]
        if isinstance(value, str) and needle in raw:
            return raw.replace(needle, _PLACEHOLDER[name]), raw.count(needle)
        return None
    if isinstance(value, bool) or not isinstance(value, (str, int)) or (isinstance(value, int) and name != "pid"):
        return None
    if re.fullmatch(_PATTERNS[name], str(value)):
        return json.dumps(_PLACEHOLDER[name]), 1
    return None


def _norm_json(name, data, path, ctx):
    try:
        text = data.decode("utf-8")
        root, _ = _json_spans(text)
    except (ValueError, IndexError):
        return data, 0
    segs = path.split(".")[1:] if path != "$" else []
    edits = []
    for node in _select(root, segs):
        if node[0] != "val":
            continue
        sub = _leaf_sub(name, text[node[1]:node[2]], node[3], ctx)
        if sub:
            edits.append((node[1], node[2], sub[0], sub[1]))
    for st, en, new, _ in sorted(edits, reverse=True):
        text = text[:st] + new + text[en:]
    return text.encode("utf-8"), sum(e[3] for e in edits)


def _norm_lines(name, data, line_re, ctx):
    text, n, out = data.decode("latin-1"), 0, []
    for line in text.splitlines(True):
        if re.search(line_re, line):
            if name in ("tmp-paths", "abs-repo-root"):
                needle = ctx["root"] if name == "tmp-paths" else ctx["repo"]
                k = line.count(needle)
                line, n = line.replace(needle, _PLACEHOLDER[name]), n + k
            else:
                line, k = re.subn(_PATTERNS[name], _PLACEHOLDER[name], line)
                n += k
        out.append(line)
    return "".join(out).encode("latin-1"), n


def normalize(case, res, root):
    """Apply the case's normalizers to a copy of a raw result. Returns
    (normalized result, counts) where counts[i] is the number of values the
    i-th declared use replaced (0 means the declaration is stale)."""
    ctx = {"root": root, "repo": res["repo"]}
    res = {**res, "files": {k: dict(v) for k, v in res["files"].items()}}
    counts = []
    for use in case.normalize:
        name = use["name"]
        if name == "py-runtime-exception":
            counts.append(1 if res["stderr"] else 0)
            continue
        if use["target"] == "file":
            ent = res["files"].get(use["file"])
            data = ent.get("data") if ent and ent["type"] == "file" else None
        else:
            data = res[use["target"]]
        if data is None:
            counts.append(0)
            continue
        mode = use["mode"]
        new, n = (_norm_json(name, data, mode, ctx) if mode.startswith("$")
                  else _norm_lines(name, data, mode[3:], ctx))
        if use["target"] == "file":
            res["files"][use["file"]]["data"] = new
        else:
            res[use["target"]] = new
        counts.append(n)
    return res, counts


def tally(case, counts):
    out = {}
    for use, n in zip(case.normalize, counts):
        out[use["name"]] = out.get(use["name"], 0) + n
    return out


def stale_report(case, counts_by_side):
    msgs = []
    for side, counts in counts_by_side:
        for use, n in zip(case.normalize, counts):
            if n == 0:
                msgs.append("stale normalizer: %s at %s matched nothing on the %s side" % (use["name"], use["where"], side))
    return msgs


def exception_category(stderr):
    lines = [l for l in stderr.decode("utf-8", "replace").splitlines() if l.strip()]
    if not lines:
        return None
    line = lines[-1] if lines[0].startswith("Traceback") else lines[0]
    return line.split(":", 1)[0].strip().rsplit(".", 1)[-1]


# -------------------------------------------------------------- expected I/O

def write_expected(case, res, exp=None):
    exp = exp or case.expected
    if exp.exists():
        shutil.rmtree(exp)
    (exp / "files").mkdir(parents=True)
    (exp / "meta.json").write_text(json.dumps({"root": res["root"], "repo": res["repo"]}) + "\n")
    (exp / "stdout").write_bytes(res["stdout"])
    (exp / "stderr").write_bytes(res["stderr"])
    (exp / "exit_code").write_text("%d\n" % res["exit_code"])
    entries = {}
    for rel, e in sorted(res["files"].items()):
        entries[rel] = {k: v for k, v in e.items() if k != "data"}
        if e["type"] == "file" and "data" in e:
            dest = exp / "files" / rel
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_bytes(e["data"])
    (exp / "files.json").write_text(
        json.dumps({"entries": entries, "deleted": res["deleted"]}, indent=2, sort_keys=True) + "\n")


def read_expected(case, exp=None):
    exp = exp or case.expected
    if not (exp / "exit_code").is_file():
        raise HarnessError("%s: %s not recorded; run `parity.py %s %s`" % (
            case.id, exp.name, "record-rust" if exp.name == "expected-rust" else "record", case.id))
    man = json.loads((exp / "files.json").read_text("utf-8"))
    files = {}
    for rel, e in man["entries"].items():
        e = dict(e)
        if e["type"] == "file" and not e.get("unreadable"):
            e["data"] = (exp / "files" / rel).read_bytes()
        files[rel] = e
    return {"stdout": (exp / "stdout").read_bytes(), "stderr": (exp / "stderr").read_bytes(),
            "exit_code": int((exp / "exit_code").read_text()), "files": files, "deleted": man["deleted"],
            **json.loads((exp / "meta.json").read_text())}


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


def _perm(e):
    return "unreadable mode %s" % e["mode"] if e.get("unreadable") else "readable"


def compare(want, got, wname, gname, exc_mode=False):
    """List of mismatch report strings; empty when identical."""
    out = []
    for key in ("stdout",) if exc_mode else ("stdout", "stderr"):
        if want[key] != got[key]:
            out.append("%s differs: %s\n%s" % (key, first_diff(want[key], got[key]),
                                              text_diff(want[key], got[key], wname + "/" + key, gname + "/" + key)))
    if want["exit_code"] != got["exit_code"]:
        out.append("exit code differs: %s %d vs %s %d" % (wname, want["exit_code"], gname, got["exit_code"]))
    if exc_mode:
        cw, cg = exception_category(want["stderr"]), exception_category(got["stderr"])
        if cw != cg:
            out.append("stderr exception category differs (py-runtime-exception): %s %r vs %s %r" % (wname, cw, gname, cg))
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
        elif a.get("unreadable") or b.get("unreadable"):
            if (a.get("unreadable"), a.get("mode")) != (b.get("unreadable"), b.get("mode")):
                out.append("files: %s permissions differ: %s vs %s" % (rel, _perm(a), _perm(b)))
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

def root_skip(case):
    if case.chmod and os.geteuid() == 0:
        return "SKIP", "root-bypasses-permissions", {}
    return None


def cmd_record(case):
    if root_skip(case):
        return root_skip(case)
    first, second = run_side(case, "python"), run_side(case, "python")
    if first is None:
        raise HarnessError("%s: no python command" % case.id)
    n1, c1 = normalize(case, first, first["root"])
    n2, c2 = normalize(case, second, second["root"])
    stale = stale_report(case, [("python run 1", c1), ("python run 2", c2)])
    if stale:
        return "ERROR", "\n".join(stale), {}
    drift = compare(n1, n2, "run1", "run2", exc_mode=case.runtime_exception)
    if drift:
        return "ERROR", ("python side is not deterministic outside the declared normalizer locations:\n"
                         + "\n".join(drift)), {}
    write_expected(case, first)
    return "RECORDED", "exit %d, stdout %d B, stderr %d B, %d files" % (
        first["exit_code"], len(first["stdout"]), len(first["stderr"]), len(first["files"])), tally(case, c1)


def with_defect(case, status, detail, counts):
    if case.defect:
        detail = "[defect %s] %s" % (case.defect, detail)
    return status, detail, counts


def diff_pair(case, want, got, wname, gname):
    """(problems, counts): stale declarations and differences between two raw
    results after the case's normalizers are applied to both."""
    nw, cw = normalize(case, want, want["root"])
    ng, cg = normalize(case, got, got["root"])
    stale = stale_report(case, [(wname, cw), (gname, cg)])
    diffs = []
    if case.runtime_exception:
        # allowed only when stdout and the exit code are byte-identical
        if nw["stdout"] != ng["stdout"] or nw["exit_code"] != ng["exit_code"]:
            diffs.append("py-runtime-exception requires identical stdout and exit code")
    diffs += compare(nw, ng, wname, gname, exc_mode=case.runtime_exception)
    return stale + diffs, tally(case, cw)


def judge(case, want, got, wname, gname, ok_detail):
    problems, counts = diff_pair(case, want, got, wname, gname)
    if problems:
        return with_defect(case, "FAIL", "\n".join(problems), counts)
    return with_defect(case, "PASS", ok_detail, counts)


def judge_divergence(case, py, rs):
    """Python live vs expected/ (the frozen Python is still watched), Rust live
    vs the committed expected-rust/. Never PASS: a match is DIVERGED."""
    if not case.expected_rust.is_dir():
        return "ERROR", ("divergence case has no expected-rust/ and a Rust binary exists; "
                         "run `parity.py record-rust %s`" % case.id), {}
    p1, c1 = diff_pair(case, read_expected(case), py, "python-expected", "python-live")
    p2, c2 = diff_pair(case, read_expected(case, case.expected_rust), rs, "expected-rust", "rust")
    counts = {k: c1.get(k, 0) + c2.get(k, 0) for k in set(c1) | set(c2)}
    if p1 or p2:
        return with_defect(case, "FAIL", "\n".join(
            (["python side no longer matches expected/:"] + p1 if p1 else [])
            + (["rust side does not match expected-rust/:"] + p2 if p2 else [])), counts)
    return "DIVERGED", "%s (kind=divergence; Rust matches expected-rust/)" % case.defect, counts


def cmd_check(case):
    if root_skip(case):
        return root_skip(case)
    if case.divergence:
        rs = run_side(case, "rust")
        if rs is None:
            return "SKIP", "rust-missing", {}
        return judge_divergence(case, run_side(case, "python"), rs)
    want = read_expected(case)
    got = run_side(case, "rust")
    if got is None:
        return "SKIP", "rust-missing", {}
    return judge(case, want, got, "python-expected", "rust",
                 "Rust reproduces the recorded Python behaviour" if case.defect else "")


def cmd_both(case):
    if root_skip(case):
        return root_skip(case)
    py = run_side(case, "python")
    rs = run_side(case, "rust")
    if rs is None:
        return "SKIP", "rust-missing", {}
    if case.divergence:
        return judge_divergence(case, py, rs)
    return judge(case, py, rs, "python", "rust", "")


def cmd_record_rust(case):
    """Record expected-rust/ from the Rust side; divergence cases only."""
    if root_skip(case):
        return root_skip(case)
    if not case.divergence:
        raise HarnessError("%s: record-rust is only for divergence cases" % case.id)
    py = read_expected(case)
    first, second = run_side(case, "rust"), run_side(case, "rust")
    if first is None:
        raise HarnessError("%s: rust side is missing; build it first" % case.id)
    n1, c1 = normalize(case, first, first["root"])
    n2, c2 = normalize(case, second, second["root"])
    stale = stale_report(case, [("rust run 1", c1), ("rust run 2", c2)])
    drift = compare(n1, n2, "run1", "run2", exc_mode=case.runtime_exception)
    if stale or drift:
        return "ERROR", "\n".join(stale + drift), {}
    problems, _ = diff_pair(case, py, first, "python-expected", "rust")
    if not problems:
        return "ERROR", "rust output equals the Python output: this is not a divergence; nothing written", {}
    write_expected(case, first, case.expected_rust)
    return "RECORDED", "expected-rust/ written; differences from the Python side:\n" + "\n".join(problems), {}


def cmd_list(_args):
    for c in discover(str(CASES_DIR)) if CASES_DIR.is_dir() else []:
        cmd = c.command("rust")
        rust = "rust-ready" if rust_available(cmd[0] if cmd else None) else "rust-missing"
        rec = "recorded" if (c.expected / "exit_code").is_file() else "unrecorded"
        tag = ("  %s=%s" % ("divergence" if c.divergence else "defect", c.defect)) if c.defect else ""
        print("%-40s %-8s %-10s %-12s%s" % (c.id, c.kind, rec, rust, tag))
    return 0


def main(argv=None):
    ap = argparse.ArgumentParser(prog="parity.py", description=__doc__.split("\n")[0])
    sub = ap.add_subparsers(dest="command", required=True)
    sub.add_parser("list")
    for name in ("record", "record-rust", "check", "both"):
        sub.add_parser(name).add_argument("target")
    args = ap.parse_args(argv)
    if args.command == "list":
        try:
            return cmd_list(args)
        except HarnessError as exc:
            print("ERROR: %s" % exc, file=sys.stderr)
            return 2
    fn = {"record": cmd_record, "record-rust": cmd_record_rust, "check": cmd_check, "both": cmd_both}[args.command]
    bad, counts, norms = False, {}, {}
    try:
        cases = discover(args.target)
    except HarnessError as exc:
        print("ERROR: %s" % exc, file=sys.stderr)
        return 2
    for case in cases:
        try:
            status, detail, used = fn(case)
        except HarnessError as exc:
            status, detail, used = "ERROR", str(exc), {}
        counts[status] = counts.get(status, 0) + 1
        for k, v in used.items():
            norms[k] = norms.get(k, 0) + v
        if used:
            detail = (detail + "\n" if detail else "") + "normalizers: " + ", ".join(
                "%s=%d" % kv for kv in sorted(used.items()))
        print("%-8s %s%s" % (status, case.id, (": " + detail) if detail else ""))
        bad |= status in ("FAIL", "ERROR")
    print("summary: " + ", ".join("%d %s" % (v, k) for k, v in sorted(counts.items())))
    if counts.get("DIVERGED"):
        print("diverged: %d case(s) differ from Python on purpose (a divergence is never a pass)" % counts["DIVERGED"])
    if norms:
        print("normalizer uses: " + ", ".join("%s=%d" % kv for kv in sorted(norms.items())))
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
