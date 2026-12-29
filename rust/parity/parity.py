#!/usr/bin/env python3
"""Parity harness: run the Python Workflow and its Rust port on the same case
and compare byte for byte. Temporary tool, deleted at cutover. Stdlib only.

    parity.py list [<dir>] [--names] [--shard I/N]
    parity.py scrub-meta <dir>    strip absolute paths from recorded meta.json files
    parity.py record <case|dir>   run Python, write expected/
    parity.py record-rust <case>  run Rust, write expected-rust/ (divergence cases only)
    parity.py check  <case|dir>   run Rust, diff against expected/
    parity.py both   <case|dir>   run both, diff them against each other
    parity.py binaries [<dir>]    the {RUST_TARGET}/ binaries the cases run
    parity.py coverage <reports-dir> [<dir>] [--cases-from FILE]
                                  the shards' reports cover every case (or every
                                  listed one) once
    parity.py changed <base> <head> [<dir>] --out FILE
                                  the cases `both` must run for a change: every
                                  case, or the changed ones (README.md, Sharding)

record, record-rust, check and both take --shard I/N (a duration-weighted
slice of the cases), --jobs P (P cases at once), --report FILE (the
cases run and their statuses, as JSON), --require-rust (only a case with
"rust": null may SKIP) and --cases-from FILE (only the listed cases).

See README.md for the case format and the hermetic environment.
"""
import argparse
import ast
import base64
import atexit
import concurrent.futures
import difflib
import functools
import hashlib
import heapq
import json
import multiprocessing
import os
import re
import shutil
import subprocess
import sys
import sysconfig
import tarfile
import tempfile
import time
import tomllib
import unicodedata
from pathlib import Path
from statistics import median

import component_uses
import components
import fingerprint
import oracle

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
CASES_DIR = HERE / "cases"
DEFECTS_DIR = HERE / "defects"  # the defect register, one file per slice (README.md, "Defect register")
DEFECTS_FILE = None  # a single register file to read instead of DEFECTS_DIR (the self-tests use one)
DEFAULT_TIMEOUT = 120
ALLOWED_ENV_PREFIXES = ("WF_", "WORKFLOW_", "PARITY_")
SNAPSHOT_SKIP = {".git"}
FIXED_DATE = "2000-01-01T00:00:00+0000"


class HarnessError(Exception):
    pass


def python_scripts():
    """The Python side's `scripts/`: `oracle.frozen_scripts()`, with its errors as HarnessError."""
    try:
        return oracle.frozen_scripts()
    except (OSError, ValueError, tarfile.TarError) as exc:
        raise HarnessError(f"parity oracle: {exc}") from exc


def python_tree(component):
    """The verified Python tree a component's cases run (`{ORACLE}`)."""
    if component.is_workflow:
        return python_scripts()
    try:
        return oracle.component_tree(component)
    except (OSError, ValueError, tarfile.TarError) as exc:
        raise HarnessError(f"parity oracle ({component.name}): {exc}") from exc


def component_folder(component):
    """`{COMPONENT}`: the folder holding the component's cases, adapters and fixtures."""
    return HERE if component.is_workflow else component.root


def owner(directory):
    """`components.owner`, with its errors as HarnessError."""
    try:
        return components.owner(directory)
    except (OSError, ValueError) as exc:
        raise HarnessError(f"parity components: {exc}") from exc


# --------------------------------------------------------------------- cases

class Case:
    def __init__(self, directory, component=None):
        self.dir = Path(directory).resolve()
        self.component = component or owner(self.dir)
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
        self.normalize = [parse_use(self.id, u, self.component) for u in s.get("normalize", [])]
        self.runtime_exception = any(u["name"] == "py-runtime-exception" for u in self.normalize)
        if self.runtime_exception and not (s.get("defect") or s.get("runtime_exception_note")):
            raise HarnessError("%s: py-runtime-exception needs a defect id or runtime_exception_note" % self.id)
        self.timeout = float(s.get("timeout", DEFAULT_TIMEOUT))
        self.stdin = s.get("stdin", "")
        self.divergence = False
        if self.defect is not None:
            self.divergence = check_defect(self.id, self.defect, self.component)["kind"] == "divergence"
        self.note = s.get("note")
        self.chmod = parse_chmod(self.id, s.get("chmod", {}))
        self.repo = parse_repo(self.id, s.get("repo"))
        check_placeholders(self.id, s, self.repo)
        self.expand_parity = s.get("expand_parity", False)
        if self.expand_parity not in (True, False) or (self.expand_parity and self.kind != "function"):
            raise HarnessError("%s: expand_parity must be true or false, and true only in a function case" % self.id)
        if not self.component.is_workflow:
            self.check_self_contained()
        if self.expected_rust.exists() and not self.divergence:
            raise HarnessError("%s: expected-rust/ exists but the case does not name a divergence id "
                               "(reproduce cases and plain cases have no expected-rust/)" % self.id)

    def check_self_contained(self):
        """A component's case may not read the Workflow's own files: neither its fingerprint nor
        the change selection of the component covers them."""
        s, fn = self.spec, self.spec.get("function") or {}
        texts = [s.get("argv"), fn.get("rust_shim")] + ([s.get("args"), s.get("kwargs")] if self.expand_parity else [])
        for placeholder in ("{PARITY}", "{WF}"):
            if placeholder in json.dumps(texts):
                raise HarnessError("%s: %s names the Workflow's files; use {COMPONENT} or {ORACLE}"
                                   % (self.id, placeholder))
        if self.kind == "function" and not (self.component.adapters / "py_call.py").is_file():
            raise HarnessError("%s: a function case needs the component's own adapters/py_call.py" % self.id)

    @property
    def expected(self):
        return self.dir / "expected"

    @property
    def expected_rust(self):
        return self.dir / "expected-rust"

    def command(self, side, shas=None):
        """Return (argv, stdin_bytes) for `side`, or None when the side is not
        configured. Placeholders are expanded by `expand`; with `shas` (the
        repo fixture's labels, known only after the build) `{{sha:label}}`
        placeholders are substituted too."""
        s = self.spec
        if self.kind == "cli":
            argv = s.get("argv", {}).get(side)
            if argv is None:
                return None
            return substitute_shas([expand(a, side=side, component=self.component) for a in argv], shas), substitute_shas(self.stdin, shas).encode("utf-8")
        fn = s.get("function", {})
        body = {"args": substitute_shas(s.get("args", []), shas),
                "kwargs": substitute_shas(s.get("kwargs", {}), shas)}
        if self.expand_parity:
            body = expand_parity(body, self.component)
        if side == "python":
            adapters = component_folder(self.component) / "adapters"
            argv = [expand("{PYTHON}"), str(adapters / "py_call.py"),
                    "--path", str(python_tree(self.component)), "--path", str(adapters), fn["python"]]
            return argv, json.dumps(body).encode("utf-8")
        shim = fn.get("rust_shim")
        if shim is None:
            return None
        body["op"] = fn["rust_op"]
        return [expand(a, component=self.component) for a in shim], json.dumps(body).encode("utf-8")


# ------------------------------------------------------------ repo fixtures
# An optional `repo` object in case.json builds a real git repository in the
# run's cwd before every run (Python, Rust, each record run). Commits are made
# with `git commit-tree`, so no hook, template or editor is involved and the
# SHAs depend only on trees, messages, parents and the fixed dates.

REPO_EPOCH = 946684800      # 2000-01-01T00:00:00Z
REPO_STEP = 60              # seconds between consecutive commits
_SHA_RX = re.compile(r"\{\{sha:([^{}]+)\}\}")
_STATE_KEYS = ("staged", "unstaged", "untracked", "deleted", "intent_to_add")
_REPO_KEYS = {"default_branch", "commits", "checkout"} | set(_STATE_KEYS)
_COMMIT_KEYS = {"files", "message", "branch", "parents", "id", "tag"}


def _rel_path(case_id, path):
    parts = Path(path).parts if isinstance(path, str) else ()
    if not parts or os.path.isabs(path) or ".." in parts or parts[0] == ".git":
        raise HarnessError("%s: repo path %r must be relative, stay inside the cwd and not touch .git" % (case_id, path))
    return Path(*parts).as_posix()


def _files_map(case_id, files, what):
    if not isinstance(files, dict):
        raise HarnessError("%s: repo %s must be an object {path: content}" % (case_id, what))
    out = {}
    for path, content in files.items():
        rel = _rel_path(case_id, path)
        if not (content is None or isinstance(content, str)
                or (isinstance(content, dict) and set(content) == {"base64"} and isinstance(content["base64"], str))):
            raise HarnessError("%s: repo %s %r: content is text, {\"base64\": ...} or null" % (case_id, what, path))
        if isinstance(content, dict):
            try:
                content = {"bytes": base64.b64decode(content["base64"], validate=True)}
            except ValueError:
                raise HarnessError("%s: repo %s %r: bad base64" % (case_id, what, path))
        out[rel] = content
    return out


def _paths_list(case_id, paths, what):
    if not isinstance(paths, list):
        raise HarnessError("%s: repo %s must be a list of paths" % (case_id, what))
    return [_rel_path(case_id, p) for p in paths]


def parse_repo(case_id, spec):
    """Validate the `repo` object (None when absent). Refuses unknown keys,
    unsafe paths, unknown or forward parent labels and duplicate labels."""
    if spec is None:
        return None
    if not isinstance(spec, dict) or set(spec) - _REPO_KEYS:
        raise HarnessError("%s: repo must be an object with keys from %s" % (case_id, sorted(_REPO_KEYS)))
    branch = spec.get("default_branch", "main")
    if not isinstance(branch, str) or not branch:
        raise HarnessError("%s: repo default_branch must be a non-empty string" % case_id)
    commits, ids, tags, branches = [], set(), set(), {branch}
    if not isinstance(spec.get("commits", []), list):
        raise HarnessError("%s: repo commits must be a list" % case_id)
    for n, c in enumerate(spec.get("commits", [])):
        if not isinstance(c, dict) or set(c) - _COMMIT_KEYS or not isinstance(c.get("message"), str):
            raise HarnessError("%s: repo commit %d must be an object with a message and keys from %s"
                               % (case_id, n, sorted(_COMMIT_KEYS)))
        parents = c.get("parents", [])
        if not isinstance(parents, list):
            raise HarnessError("%s: repo commit %d: parents must be a list of ids" % (case_id, n))
        for p in parents:
            if p not in ids:
                raise HarnessError("%s: repo commit %d: unknown parent label %r (must be the id of an earlier commit)"
                                   % (case_id, n, p))
        for key, bag in (("id", ids), ("tag", tags)):
            if key in c:
                if not isinstance(c[key], str) or not c[key] or c[key] in ids | tags:
                    raise HarnessError("%s: repo commit %d: %s %r is empty or duplicates a label" % (case_id, n, key, c[key]))
                bag.add(c[key])
        if "branch" in c:
            if not isinstance(c["branch"], str) or not c["branch"]:
                raise HarnessError("%s: repo commit %d: branch must be a non-empty string" % (case_id, n))
            branches.add(c["branch"])
        commits.append({"files": _files_map(case_id, c.get("files", {}), "commit %d files" % n),
                        "message": c["message"], "branch": c.get("branch"), "parents": parents,
                        "id": c.get("id"), "tag": c.get("tag")})
    checkout = spec.get("checkout")
    if checkout is not None and checkout not in branches and checkout not in ids:
        raise HarnessError("%s: repo checkout %r is neither a branch nor a commit id" % (case_id, checkout))
    out = {"default_branch": branch, "commits": commits, "checkout": checkout}
    for key in ("staged", "unstaged", "untracked"):
        out[key] = _files_map(case_id, spec.get(key, {}), key)
    out["deleted"] = _paths_list(case_id, spec.get("deleted", []), "deleted")
    out["intent_to_add"] = _paths_list(case_id, spec.get("intent_to_add", []), "intent_to_add")
    out["labels"] = ids | tags | {"HEAD"} | {"branch:" + b for b in branches}
    return out


def check_placeholders(case_id, spec, repo):
    """Every {{sha:label}} in the case must name a label of the fixture."""
    found = set(_SHA_RX.findall(json.dumps({k: spec.get(k) for k in ("argv", "args", "kwargs", "stdin")})))
    if found and repo is None:
        raise HarnessError("%s: {{sha:...}} placeholders need a repo fixture" % case_id)
    for label in sorted(found - (repo["labels"] if repo else set())):
        raise HarnessError("%s: placeholder {{sha:%s}} names no commit id, tag, HEAD or branch:NAME of the fixture"
                           % (case_id, label))


def substitute_shas(obj, shas):
    """Replace {{sha:label}} inside every string of obj (None: leave as is)."""
    if shas is None:
        return obj
    if isinstance(obj, str):
        return _SHA_RX.sub(lambda m: shas[m.group(1)], obj)
    if isinstance(obj, list):
        return [substitute_shas(x, shas) for x in obj]
    if isinstance(obj, dict):
        return {k: substitute_shas(v, shas) for k, v in obj.items()}
    return obj


def expand_parity(obj, component=None):
    """Replace `{PARITY}` (this directory, absolute), and for a component other than the Workflow
    `{COMPONENT}` and `{ORACLE}`, inside every string of obj: the args and kwargs of a function
    case that sets `expand_parity`. Other cases keep the text as it is."""
    if isinstance(obj, str):
        if component is not None and not component.is_workflow:
            return expand_component(obj, component)
        return obj.replace("{PARITY}", str(HERE))
    if isinstance(obj, list):
        return [expand_parity(x, component) for x in obj]
    if isinstance(obj, dict):
        return {k: expand_parity(v, component) for k, v in obj.items()}
    return obj


def _git(case_id, cwd, env, *args, stdin=None):
    proc = subprocess.run(["git", *args], cwd=cwd, env=env, input=stdin, capture_output=True)
    if proc.returncode != 0:
        raise HarnessError("%s: repo fixture: git %s failed: %s" % (
            case_id, " ".join(args), proc.stderr.decode("utf-8", "replace").strip()))
    return proc.stdout.decode("utf-8", "replace").strip()


def _write(cwd, rel, content):
    """Write (or, for None, delete) cwd/rel; refuses a path that resolves outside cwd."""
    full = Path(cwd) / rel
    base = Path(os.path.realpath(cwd))
    real = Path(os.path.realpath(full.parent))
    if real != base and base not in real.parents:
        raise HarnessError("repo fixture path %r resolves outside the cwd" % rel)
    if content is None:
        if os.path.lexists(full):
            full.unlink()
        return
    full.parent.mkdir(parents=True, exist_ok=True)
    full.write_bytes(content["bytes"] if isinstance(content, dict) else content.encode("utf-8"))


def build_repo(case_id, repo, cwd, env):
    """Build the fixture in cwd; returns {"commits", "tags", "heads", "head"}."""
    def git(*a, stdin=None, env=env):
        return _git(case_id, cwd, env, *a, stdin=stdin)
    git("init", "-q")
    git("symbolic-ref", "HEAD", "refs/heads/" + repo["default_branch"])
    ids, tags, current = {}, {}, repo["default_branch"]
    for n, c in enumerate(repo["commits"]):
        if c["branch"] and c["branch"] != current:
            exists = subprocess.run(["git", "rev-parse", "-q", "--verify", "refs/heads/" + c["branch"]],
                                    cwd=cwd, env=env, capture_output=True).returncode == 0
            has_head = subprocess.run(["git", "rev-parse", "-q", "--verify", "HEAD"],
                                      cwd=cwd, env=env, capture_output=True).returncode == 0
            if not has_head:
                git("symbolic-ref", "HEAD", "refs/heads/" + c["branch"])
            elif exists:
                git("checkout", "-q", c["branch"])
            else:
                git("checkout", "-q", "-b", c["branch"])
            current = c["branch"]
        for rel, content in c["files"].items():
            _write(cwd, rel, content)
            git("add", "-A", "--", rel)
        cenv = dict(env)
        stamp = "@%d +0000" % (REPO_EPOCH + n * REPO_STEP)
        cenv["GIT_AUTHOR_DATE"] = cenv["GIT_COMMITTER_DATE"] = stamp
        tree = git("write-tree")
        parents = []
        if subprocess.run(["git", "rev-parse", "-q", "--verify", "HEAD"], cwd=cwd, env=env,
                          capture_output=True).returncode == 0:
            parents.append(git("rev-parse", "HEAD"))
        parents += [ids[p] for p in c["parents"]]
        argv = ["commit-tree", tree]
        for p in parents:
            argv += ["-p", p]
        sha = _git(case_id, cwd, cenv, *argv, stdin=c["message"].encode("utf-8"))
        git("update-ref", "HEAD", sha)
        if c["id"]:
            ids[c["id"]] = sha
        if c["tag"]:
            git("tag", c["tag"], sha)
            tags[c["tag"]] = sha
    if repo["checkout"]:
        if repo["checkout"] in ids:
            git("checkout", "-q", "--detach", ids[repo["checkout"]])
        else:
            git("checkout", "-q", repo["checkout"])
    # uncommitted state, in this order: staged, unstaged, untracked, deleted, intent_to_add
    for rel, content in repo["staged"].items():
        _write(cwd, rel, content)
        git("add", "-A", "--", rel)
    for key in ("unstaged", "untracked"):
        for rel, content in repo[key].items():
            _write(cwd, rel, content)
    for rel in repo["deleted"]:
        _write(cwd, rel, None)
    for rel in repo["intent_to_add"]:
        git("add", "-N", "--", rel)
    refs = git("for-each-ref", "--format=%(refname:short) %(objectname)", "refs/heads")
    heads = dict(line.split(" ") for line in refs.splitlines())
    head = git("rev-parse", "-q", "--verify", "HEAD") if heads else None
    return {"commits": ids, "tags": tags, "heads": heads, "head": head}


def sha_labels(built):
    labels = dict(built["commits"])
    labels.update(built["tags"])
    labels.update({"branch:" + b: s for b, s in built["heads"].items()})
    if built["head"]:
        labels["HEAD"] = built["head"]
    return labels


def expand_component(arg, component):
    if "{ORACLE}" in arg:
        arg = arg.replace("{ORACLE}", str(python_tree(component)))
    return arg.replace("{COMPONENT}", str(component_folder(component)))


def expand(arg, *, side="rust", component=None):
    arg = expand_component(arg, component or components.workflow())
    if "{WF}" in arg:
        # {WF}/scripts is the frozen Python on both sides: a Rust case that symlinks or copies it
        # must not pick up the installed tree, which moves with each Workflow install.
        arg = arg.replace("{WF}", str(python_scripts().parent))
    return (arg.replace("{PYTHON}", sys.executable)
               .replace("{PARITY}", str(HERE))
               .replace("{RUST_TARGET}", os.environ.get("PARITY_RUST_TARGET", str(REPO / "rust" / "target" / "debug"))))


def rust_available(cmd):
    if cmd is None:
        return False
    exe = cmd[0]
    return shutil.which(exe) is not None if os.sep not in exe else os.access(exe, os.X_OK)


_BIN_RX = re.compile(r"\{RUST_TARGET\}/([^/\s\"']*)")


def rust_argv(case):
    """The case's Rust command as written in case.json (None: not ported, the
    one kind of case that may SKIP in CI)."""
    s = case.spec
    if case.kind == "cli":
        return (s.get("argv") or {}).get("rust")
    return (s.get("function") or {}).get("rust_shim")


def referenced_binaries(cases):
    """The names of the binaries the cases run as {RUST_TARGET}/<name>, sorted."""
    names = set()
    for case in cases:
        for arg in rust_argv(case) or []:
            for name in _BIN_RX.findall(arg):
                if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_-]*", name):
                    raise HarnessError("%s: {RUST_TARGET}/%s is not a binary name" % (case.id, name))
                names.add(name)
    return sorted(names)


def merge_register(files):
    """The merged view of a register split over files (README.md, "Defect register"):
    `files` is [(name, text)]; each holds `[[defect]]` entries and `[[extend]]` tables
    (`id`, `cases`) that add cases to an entry another file (or the same one) defines.
    Returns {"defect": [entries in file order]}, each entry's `cases` its own plus every
    extension's, sorted. Refused: a file that does not parse or holds another table, an
    entry without a string id, an id defined twice, an `[[extend]]` of an id no file
    defines or of an example entry, an `[[extend]]` with keys other than id and cases,
    a `cases` that is not a list of strings, and a case listed twice (under two ids, or
    twice under one)."""
    entries, extends = {}, []
    def case_list(name, what, cases):
        if not isinstance(cases, list) or not all(isinstance(c, str) for c in cases):
            raise HarnessError("%s: %s: cases must be a list of case ids" % (name, what))
        return list(cases)
    for name, text in files:
        try:
            reg = tomllib.loads(text)
        except ValueError as exc:
            raise HarnessError("cannot read defect register %s: %s" % (name, exc))
        other = sorted(set(reg) - {"defect", "extend"})
        if other:
            raise HarnessError("%s: %s is not a [[defect]] or [[extend]] table" % (name, ", ".join(other)))
        for d in reg.get("defect", []):
            i = d.get("id") if isinstance(d, dict) else None
            if not isinstance(i, str) or not i:
                raise HarnessError("%s: a [[defect]] entry without an id" % name)
            if i in entries:
                raise HarnessError("%s: defect %s is already defined in %s" % (name, i, entries[i][0]))
            d = dict(d)
            d["cases"] = case_list(name, i, d.get("cases", []))
            entries[i] = (name, d)
        for e in reg.get("extend", []):
            if not isinstance(e, dict) or set(e) != {"id", "cases"}:
                raise HarnessError("%s: an [[extend]] table holds exactly id and cases" % name)
            if not isinstance(e["id"], str):
                raise HarnessError("%s: the id of an [[extend]] table is a string" % name)
            extends.append((name, e))
    for name, e in extends:
        if e["id"] not in entries:
            raise HarnessError("%s: [[extend]] of %s, which no [[defect]] entry defines" % (name, e["id"]))
        if entries[e["id"]][1].get("example"):
            raise HarnessError("%s: [[extend]] of %s, an example entry" % (name, e["id"]))
        entries[e["id"]][1]["cases"] += case_list(name, "[[extend]] of %s" % e["id"], e["cases"])
    listed = {}
    for i, (name, d) in entries.items():
        for c in d["cases"]:
            if c in listed:
                raise HarnessError("defect register: case %s is listed under %s and %s" % (c, listed[c], i)
                                   if listed[c] != i else "defect register: case %s is listed twice under %s" % (c, i))
            listed[c] = i
        d["cases"] = sorted(d["cases"])
    return {"defect": [d for _, d in entries.values()]}


def register_files(component=None):
    """[(name, text)] of a component's defect register (default: the Workflow's): DEFECTS_FILE
    when it is set, else every `defects/*.toml` in name order. A `defects.toml` beside the
    directory is refused (the register moved to defects/ in Refactor B2)."""
    try:
        if component is not None and not component.is_workflow:
            files = sorted(component.defects.glob("*.toml"))
            if not files:
                raise HarnessError("no defect register under %s" % component.defects)
            return [("defects/" + p.name, p.read_text("utf-8")) for p in files]
        if DEFECTS_FILE is not None:
            return [(Path(DEFECTS_FILE).name, Path(DEFECTS_FILE).read_text("utf-8"))]
        if (HERE / "defects.toml").exists():
            raise HarnessError("defects.toml: the register is defects/<slice>.toml (README.md, \"Defect register\")")
        files = sorted(DEFECTS_DIR.glob("*.toml"))
        if not files:
            raise HarnessError("no defect register under %s" % DEFECTS_DIR)
        return [("defects/" + p.name, p.read_text("utf-8")) for p in files]
    except (OSError, UnicodeDecodeError) as exc:
        raise HarnessError("cannot read defect register: %s" % exc)


def load_register(component=None):
    """A component's defect register as {id: entry}, the merged view of its files
    (`merge_register`). Every entry has a kind (default "reproduce"); a "divergence"
    entry must cite a decision id (D-0nn)."""
    out = {}
    for d in merge_register(register_files(component))["defect"]:
        d.setdefault("kind", "reproduce")
        if d["kind"] not in ("reproduce", "divergence"):
            raise HarnessError("defect register: %s has unknown kind %r" % (d.get("id"), d["kind"]))
        if d["kind"] == "divergence" and not re.search(r"D-0\d\d", d.get("description", "")):
            raise HarnessError("defect register: divergence %s must cite a decision id (D-0nn) in its description"
                               % d.get("id"))
        out[d.get("id")] = d
    return out


def check_defect(case_id, defect_id, component=None):
    d = load_register(component).get(defect_id)
    if d is None:
        raise HarnessError("%s: defect %s is not in the defect register" % (case_id, defect_id))
    if d.get("example"):
        raise HarnessError("%s: defect %s is an example entry" % (case_id, defect_id))
    if case_id not in d.get("cases", []):
        raise HarnessError("%s: defect %s does not list this case in the defect register" % (case_id, defect_id))
    return d


def discover(target, component=None):
    """The cases of one component: a case dir, a bare case id under cases/, or a dir containing
    cases. `component` names their owner when they are in another work tree."""
    p = Path(target)
    if not p.exists() and (CASES_DIR / target).exists():
        p = CASES_DIR / target
    if not p.exists():
        raise HarnessError("no such case or directory: %s" % target)
    if (p / "case.json").is_file():
        return [Case(p, component)]
    found = sorted(c.parent for c in p.rglob("case.json"))
    if not found:
        raise HarnessError("no case.json under %s" % p)
    cases = [Case(d, component) for d in found]
    if len({c.component.name for c in cases}) > 1:
        raise HarnessError("%s holds the cases of several components; name one cases directory" % p)
    return cases


# ------------------------------------------------------- portable case paths
# A case's file trees (`input/`, `expected*/files/`) may hold names that Windows or macOS
# cannot check out: the fixtures test odd paths on purpose. The repository stores each such
# path component in a portable encoding (README.md, "Portable case paths"), and the harness
# gives Python and Rust the original bytes: `materialise_tree` decodes `input/` into the run's
# cwd (the one place names are decoded), and the recorded `expected*/files/` are written and
# read through `stored_paths`.

#: The prefix of an encoded component. The rest is the name with each unsafe byte, and every
#: `%`, written `%XX` (two upper-case hex digits); a name that starts with the prefix is itself
#: encoded, so an encoded name and a plain one never collide.
PORTABLE_MARK = b"%%"
#: The checkout prefix a Windows path also carries (`C:\Users\<20 chars>\src\workflow\`), and
#: the length a path must stay within.
CHECKOUT_PREFIX, MAX_PATH = 43, 260
_WINDOWS_CHARS = frozenset(b'<>:"|?*\\')
_WINDOWS_RESERVED = re.compile(r"(?i)(con|prn|aux|nul|conin\$|conout\$|com[0-9\u00b9\u00b2\u00b3]|"
                               r"lpt[0-9\u00b9\u00b2\u00b3])")


def _reserved(text):
    return _WINDOWS_RESERVED.fullmatch(text.split(".")[0].rstrip(" ")) is not None


def portable_classes(name):
    """The portability classes one path component (bytes) falls into by itself: `non-utf8`,
    `control` (a byte below 0x20), `windows-char` (one of <>:"|?*\\), `trailing-dot-space`,
    `reserved` (CON, PRN, AUX, NUL, COM0-9, LPT0-9, CONIN$, CONOUT$, with any extension), and
    `git-attributes` (.gitattributes in any case, which git would apply to its siblings)."""
    out = []
    try:
        text = name.decode("utf-8")
    except UnicodeDecodeError:
        out.append("non-utf8")
        text = name.decode("utf-8", "surrogateescape")
    if any(b < 0x20 for b in name):
        out.append("control")
    if any(b in _WINDOWS_CHARS for b in name):
        out.append("windows-char")
    if name[-1:] in (b".", b" "):
        out.append("trailing-dot-space")
    if _reserved(text):
        out.append("reserved")
    if name.lower() == b".gitattributes":
        out.append("git-attributes")
    return out


def _fold_key(name):
    return unicodedata.normalize("NFC", name.decode("utf-8", "surrogateescape")).casefold()


def encode_component(name, fold=False):
    """The stored form of one path component (bytes). A name that is safe by itself (no
    `portable_classes`) and does not start with PORTABLE_MARK stays as it is. Otherwise it is
    PORTABLE_MARK plus the name with these characters written as the `%XX` escapes of their
    bytes: `%`, a control byte, one of <>:"|?*\\, a byte that is not UTF-8, a trailing dot or
    space (the last character), and the first character of a reserved name or .gitattributes.
    `fold` (the name collides with a sibling when case and Unicode normalization are ignored) also
    escapes every character that is not ASCII or that case folding changes."""
    text = name.decode("utf-8", "surrogateescape")
    escape_first = _reserved(text) or name.lower() == b".gitattributes"
    body = []
    for i, ch in enumerate(text):
        o = ord(ch)
        escape = (ch == "%" or o < 0x20 or ch in '<>:"|?*\\' or 0xDC80 <= o <= 0xDCFF
                  or (i == len(text) - 1 and ch in ". ") or (i == 0 and escape_first)
                  or (fold and (o > 0x7F or ch.casefold() != ch)))
        body.append("".join("%%%02X" % b for b in ch.encode("utf-8", "surrogateescape")) if escape else ch)
    escaped = "".join(body)
    if not portable_classes(name) and not name.startswith(PORTABLE_MARK) and escaped == text.replace("%", "%25"):
        return name
    return PORTABLE_MARK + escaped.encode("utf-8")


def decode_component(name):
    """The original bytes of a stored path component (bytes): `encode_component` reversed."""
    if not name.startswith(PORTABLE_MARK):
        return name
    body, out, i = name[len(PORTABLE_MARK):], bytearray(), 0
    while i < len(body):
        if body[i] == 0x25:  # "%"
            digits = body[i + 1:i + 3]
            if len(digits) != 2 or any(c not in b"0123456789ABCDEF" for c in digits):
                raise HarnessError("bad portable path component %r" % name)
            out.append(int(digits, 16))
            i += 3
        else:
            out.append(body[i])
            i += 1
    if not out or out in (b".", b"..") or b"/" in out or b"\0" in out:
        raise HarnessError("portable path component %r does not decode to one name" % name)
    return bytes(out)


def stored_paths(paths):
    """{path: stored path} for a tree's relative POSIX paths (str or bytes, as given): each
    component encoded (`encode_component`), with `fold` for the components that collide with a
    sibling (the same name once case and Unicode normalization are ignored). The answer depends
    on the whole set, so the writer and the readers of a tree pass the same set: every file of
    an `input/` tree, or every stored file a `files.json` lists."""
    raw = {p: (p if isinstance(p, bytes) else os.fsencode(p)) for p in paths}
    children = {}
    for b in raw.values():
        parts = b.split(b"/")
        for i in range(len(parts)):
            children.setdefault(b"/".join(parts[:i]), set()).add(parts[i])
    folded = set()
    for parent, names in children.items():
        groups = {}
        for n in names:
            groups.setdefault(_fold_key(n), []).append(n)
        folded |= {(parent, n) for group in groups.values() if len(group) > 1 for n in group}
    out = {}
    for p, b in raw.items():
        parts, stored = b.split(b"/"), []
        for i, n in enumerate(parts):
            stored.append(encode_component(n, (b"/".join(parts[:i]), n) in folded))
        joined = b"/".join(stored)
        out[p] = joined if isinstance(p, bytes) else os.fsdecode(joined)
    return out


def materialise_tree(src, dst):
    """Copy the stored tree `src` into `dst` as `shutil.copytree(src, dst, symlinks=True,
    dirs_exist_ok=True)` does (modes and times included, symlinks as links), with every name
    decoded (`decode_component`): the one place a stored name becomes the original bytes."""
    src, dst = os.fsencode(src), os.fsencode(dst)
    with os.scandir(src) as it:
        entries = list(it)
    os.makedirs(dst, exist_ok=True)
    seen = set()
    for entry in entries:
        name = decode_component(entry.name)
        if name in seen:
            raise HarnessError("stored names in %r decode to the same name %r" % (src, name))
        seen.add(name)
        target = os.path.join(dst, name)
        if entry.is_symlink():
            os.symlink(os.readlink(entry.path), target)
            shutil.copystat(entry.path, target, follow_symlinks=False)
        elif entry.is_dir():
            materialise_tree(entry.path, target)
        else:
            shutil.copy2(entry.path, target)
    shutil.copystat(src, dst)


def store_tree(root, files):
    """Write a case's file tree for a generator: `files` maps relative POSIX paths (str or
    bytes) to bytes, str or {"symlink": target}; the names are stored encoded (`stored_paths`)."""
    for rel, stored in stored_paths(files).items():
        path = os.path.join(os.fsencode(root), os.fsencode(stored))
        os.makedirs(os.path.dirname(path), exist_ok=True)
        content = files[rel]
        if isinstance(content, dict):
            os.symlink(content["symlink"], path)
        else:
            with open(path, "wb") as f:
                f.write(content if isinstance(content, bytes) else content.encode("utf-8"))


def portable_problems(paths, prefix=CHECKOUT_PREFIX):
    """{class: [path]} of the tracked paths (bytes, from the repository root) Windows or
    macOS cannot check out: each component's `portable_classes`, `case-collision` and
    `nfc-collision` (siblings that are one name once case, or Unicode normalization, is
    ignored), and `long-path` (more than MAX_PATH characters with `prefix` before it)."""
    out, children = {}, {}
    for p in paths:
        parts = p.split(b"/")
        top = 4 if parts[:3] == [b"rust", b"parity", b"components"] else 2
        in_tree = top + 3 if parts[:2] == [b"rust", b"parity"] and parts[top:top + 1] == [b"cases"] else len(parts)
        for i, n in enumerate(parts):
            children.setdefault(b"/".join(parts[:i]), set()).add(n)
            for c in portable_classes(n):
                # an attributes file matters only inside a case's trees: <component>/cases/<id>/<tree>/...
                if c != "git-attributes" or i >= in_tree:
                    out.setdefault(c, []).append(p)
        if prefix + len(p.decode("utf-8", "surrogateescape")) > MAX_PATH:
            out.setdefault("long-path", []).append(p)
    for parent, names in children.items():
        for cls, key in (("case-collision", lambda n: n.decode("utf-8", "surrogateescape").casefold()),
                         ("nfc-collision", lambda n: unicodedata.normalize("NFC", n.decode("utf-8", "surrogateescape"))),
                         ("case-collision", _fold_key)):
            groups = {}
            for n in names:
                groups.setdefault(key(n), []).append(n)
            for group in groups.values():
                if len(group) > 1:
                    out.setdefault(cls, []).extend(parent + b"/" + n for n in sorted(group))
    return {k: sorted(set(v)) for k, v in sorted(out.items())}


# ----------------------------------------------------------------- execution

def hermetic_env(case, home, extra=None):
    env = {
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "HOME": str(home),
        "LANG": fingerprint.CHILD_LOCALE, "LC_ALL": fingerprint.CHILD_LOCALE, "TZ": fingerprint.CHILD_TZ,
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


_RUN_ROOT = None


def run_root():
    """This process's private temp root (one mkdtemp per harness run).

    Every side directory is nested under it, and teardown removes only this
    root: nothing globs or deletes shared /tmp names, so two harness runs (or
    a run and a self-test) at the same time cannot touch each other's files."""
    global _RUN_ROOT
    if _RUN_ROOT is None:
        _RUN_ROOT = Path(tempfile.mkdtemp(prefix="parity-"))
        atexit.register(_remove_run_root, _RUN_ROOT)
    return _RUN_ROOT


def _remove_run_root(root):
    restore_permissions(root)
    shutil.rmtree(root, ignore_errors=True)


def run_side(case, side):
    """Run one side in a fresh hermetic dir. Returns a result dict, or None when
    the side is not available."""
    cmd = case.command(side)
    if cmd is None or (side == "rust" and not rust_available(cmd[0])):
        return None
    argv, stdin = cmd
    tmp = Path(tempfile.mkdtemp(prefix="side-", dir=run_root()))
    try:
        home, cwd = tmp / "home", tmp / "cwd"
        home.mkdir()
        cwd.mkdir()
        (home / "empty-gitconfig").write_bytes(b"")
        if case.cwd_tree and (case.dir / "input").is_dir():
            materialise_tree(case.dir / "input", cwd)
        env = hermetic_env(case, home, {"GIT_CEILING_DIRECTORIES": str(tmp)})
        if side_names_step_tools(case.spec, side):
            # The reference steps import the frozen Python; their hermetic env has no cache root.
            # A Rust-side case whose setup prefix runs a reference step (to leave a state behind) gets
            # the same verified path, so its setup builds the same fixture as the Python side's.
            env[oracle.SCRIPTS_ENV] = str(python_scripts())
            # The child re-validates the mode and the CI refusal, so it needs the same inputs.
            for name in ("PARITY_PYTHON_TREE", "GITHUB_ACTIONS", "CI"):
                if name in os.environ:
                    env[name] = os.environ[name]
        if (side == "python" or side_names_step_tools(case.spec, side)) and os.environ.get("PARITY_BYTECODE") == "1":
            prefix = os.environ.get("PYTHONPYCACHEPREFIX")
            if not prefix or not Path(prefix).is_absolute() or not Path(prefix).is_dir():
                raise HarnessError("PARITY_BYTECODE=1 requires a compiled PYTHONPYCACHEPREFIX")
            env["PYTHONPYCACHEPREFIX"] = prefix
        built = None
        if case.repo is not None:
            built = build_repo(case.id, case.repo, cwd, env)
            labels = sha_labels(built)
            try:
                argv, stdin = case.command(side, labels)
            except KeyError as exc:
                raise HarnessError("%s: placeholder label %s has no commit in the built repo" % (case.id, exc))
        before = set(snapshot(cwd)[0])
        apply_chmod(case, cwd)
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
        res["git"] = built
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
    # D-022: the release a `workflow_protocol.py` envelope names; its value is pinned once, by
    # the freshness test of the generated `protocol_constants.rs`. ASCII digits only (`\d` also
    # matches the digits of other scripts).
    "workflow-release": r"[0-9]+\.[0-9]+\.[0-9]+",
}


def _stdlib_pattern():
    """py-stdlib-path (D-016): any `.../lib/python3.N` prefix, so a recording
    made on machine A (/usr/lib/python3.14) matches machine B
    (/opt/hostedtoolcache/Python/3.14.x/x64/lib/python3.14); the running
    interpreter's own stdlib dirs are also matched literally."""
    own = {sysconfig.get_paths().get(k) for k in ("stdlib", "platstdlib")}
    own |= {os.path.join(sys.base_prefix, "lib", "python%d.%d" % sys.version_info[:2])}
    lits = sorted((re.escape(d) for d in own if d), key=len, reverse=True)
    generic = r"(?:/[^/\s\"'\\]+)*?/lib(?:64)?/python3\.\d+t?"
    return "|".join(lits + [generic])


_PATTERNS["py-stdlib-path"] = _stdlib_pattern()
_PLACEHOLDER = {"utc-now": "<utc-now>", "uuid-hex": "<uuid-hex>", "pid": "<pid>",
                "tmp-paths": "<ROOT>", "abs-repo-root": "<REPO>",
                "py-stdlib-path": "<stdlib>", "git-binary-payload": "<zlib-payload>",
                "workflow-release": "<workflow-release>"}
# D-022: workflow-release applies only to the envelope's top-level key and to the `result` of
# `describe`, nowhere else (exactly these two paths; anything else is refused at load)
_ONLY_AT = {"workflow-release": ("stdout:$.workflow_release", "stdout:$.result.workflow_release")}
# line-based only: declared with where stdout:re:... / stderr:re:... / file:F:re:...
_LINE_ONLY = {"py-stdlib-path", "git-binary-payload"}
# a `GIT binary patch` payload line: base85 length char A-Za-z, then base85 data
_B85_LINE = re.compile(r"^[A-Za-z][0-9A-Za-z!#$%&()*+\-;<=>?@^_`{|}~]*$")
NORMALIZERS = set(_PLACEHOLDER) | {"py-runtime-exception"}
_WHERE = (re.compile(r"^(?P<t>stdout|stderr)(?::(?P<m>\$.*|re:.*))?$"),
          re.compile(r"^file:(?P<f>.+?):(?P<m>\$.*|re:.*)$"))


_NORMALIZER_NAME = re.compile(r"[a-z][a-z0-9-]*")


@functools.lru_cache(maxsize=None)
def component_normalizers(component):
    """The extra normalizers of a component's normalizers.py: its `NORMALIZERS`, {name: rule}.
    A rule is a regex, whose matches become `<name>` exactly as for the shared patterns, or a
    function `rule(text)` returning (new text, replacements) for each matched line, or for the
    raw JSON text of each matched leaf. A shared normalizer cannot be redefined."""
    path = component.root / "normalizers.py"
    if component.is_workflow or not path.exists():
        return {}
    namespace = {"__name__": "parity_normalizers", "__file__": str(path)}
    try:
        exec(compile(path.read_bytes(), str(path), "exec"), namespace)  # noqa: S102 (our reviewed code)
        rules = namespace["NORMALIZERS"]
        if not isinstance(rules, dict):
            raise ValueError("NORMALIZERS must be a dict")
        for name, rule in rules.items():
            if not isinstance(name, str) or not _NORMALIZER_NAME.fullmatch(name):
                raise ValueError("bad normalizer name %r" % (name,))
            if name in NORMALIZERS:
                raise ValueError("%s is a shared normalizer" % name)
            if not callable(rule):
                re.compile(rule)
    except Exception as exc:
        raise HarnessError("%s: %s: %s" % (path, type(exc).__name__, exc)) from exc
    return rules


def _apply_rule(name, rule, text, whole):
    """Apply a component's rule to a line, or to a whole JSON leaf: (new text, replacements)."""
    if not callable(rule):
        if whole:
            value = json.loads(text)
            if isinstance(value, bool) or not isinstance(value, (str, int)) or not re.fullmatch(rule, str(value)):
                return text, 0
            return json.dumps("<%s>" % name), 1
        return re.subn(rule, lambda _: "<%s>" % name, text)
    result = rule(text)
    if (not isinstance(result, tuple) or len(result) != 2 or not isinstance(result[0], str)
            or type(result[1]) is not int or result[1] < 0 or (result[1] == 0 and result[0] != text)):
        raise HarnessError("normalizer %s must return (text, replacements)" % name)
    return result


def parse_use(case_id, use, component=None):
    if not isinstance(use, dict) or set(use) != {"name", "where"}:
        raise HarnessError('%s: normalize entries are {"name", "where"} objects' % case_id)
    name, where = use["name"], use["where"]
    if name not in NORMALIZERS and (component is None or name not in component_normalizers(component)):
        raise HarnessError("%s: unknown normalizer %r" % (case_id, name))
    if name in _ONLY_AT and where not in _ONLY_AT[name]:
        raise HarnessError("%s: %s must be declared with where %s" % (case_id, name, " or ".join(map(repr, _ONLY_AT[name]))))
    if name == "py-runtime-exception":
        if where != "stderr":
            raise HarnessError('%s: py-runtime-exception must be declared with where "stderr"' % case_id)
        return {"name": name, "where": where, "target": "stderr", "file": None, "mode": None}
    for rx in _WHERE:
        m = rx.match(where)
        if m and m.group("m"):
            d = m.groupdict()
            mode = d["m"]
            if name in _LINE_ONLY and not mode.startswith("re:"):
                raise HarnessError("%s: %s needs a re: location, not %r" % (case_id, name, where))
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
    if name in ctx["rules"]:
        new, n = _apply_rule(name, ctx["rules"][name], raw, True)
        return (new, n) if n else None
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


_JSON_TAG = "#json\n"  # the first line of a function case's JSON stdout (cases/_sio/runner.py)


def _norm_json(name, data, path, ctx):
    try:
        text = data.decode("utf-8")
        tag = _JSON_TAG if text.startswith(_JSON_TAG) else ""
        text = text[len(tag):]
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
    return (tag + text).encode("utf-8"), sum(e[3] for e in edits)


def _norm_binary_payload(data, line_re):
    """Collapse each base85 payload block of a `GIT binary patch` hunk (the
    lines after its `literal N`/`delta N` header, up to the blank line) into
    one `<zlib-payload>` line. The headers carry the uncompressed size, which
    is stable; the compressed bytes depend on the zlib build, and so does the
    number of payload lines. line_re must match the payload lines."""
    out, n, state = [], 0, 0  # state 0: outside, 1: seen "GIT binary patch", 2: in payload
    for line in data.decode("latin-1").splitlines(True):
        body = line.rstrip("\n")
        if body == "GIT binary patch":
            state = 1
        elif state >= 1 and re.match(r"(?:literal|delta) \d+$", body):
            state = 2
        elif state == 2 and _B85_LINE.match(body) and re.search(line_re, line):
            if not (out and out[-1] == _PLACEHOLDER["git-binary-payload"] + "\n"):
                out.append(_PLACEHOLDER["git-binary-payload"] + "\n")
            n += 1
            continue
        elif state == 2:
            state = 1 if body == "" else 0
        out.append(line)
    return "".join(out).encode("latin-1"), n


def _norm_lines(name, data, line_re, ctx):
    if name == "git-binary-payload":
        return _norm_binary_payload(data, line_re)
    text, n, out = data.decode("latin-1"), 0, []
    for line in text.splitlines(True):
        if re.search(line_re, line):
            if name in ("tmp-paths", "abs-repo-root"):
                needle = ctx["root"] if name == "tmp-paths" else ctx["repo"]
                k = line.count(needle)
                line, n = line.replace(needle, _PLACEHOLDER[name]), n + k
            elif name in ctx["rules"]:
                line, k = _apply_rule(name, ctx["rules"][name], line, False)
                n += k
            else:
                line, k = re.subn(_PATTERNS[name], _PLACEHOLDER[name], line)
                n += k
        out.append(line)
    return "".join(out).encode("latin-1"), n


def normalize(case, res, root):
    """Apply the case's normalizers to a copy of a raw result. Returns
    (normalized result, counts) where counts[i] is the number of values the
    i-th declared use replaced (0 means the declaration is stale)."""
    ctx = {"root": root, "repo": res["repo"], "rules": component_normalizers(case.component)}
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

_UNRECORDED = "<unrecorded>"  # never occurs in output, so a normalizer using it matches nothing


def scrubbed_meta(meta):
    """meta.json content without machine-specific absolute paths: the old
    "repo" key is dropped (recorded outputs hold no repo path), and "root" is
    kept only when it is a system temp path (/tmp/...), which the tmp-paths
    normalizer needs to find in the recorded output."""
    out = {k: v for k, v in meta.items() if k != "repo"}
    root = out.get("root")
    if root is not None and not str(root).startswith("/tmp/"):
        del out["root"]
    return out


def cmd_scrub_meta(target):
    """Rewrite every meta.json under target to the scrubbed form. Returns the
    number of files changed."""
    changed = 0
    for f in sorted(Path(target).rglob("meta.json")):
        if f.parent.name not in ("expected", "expected-rust"):
            continue
        old = json.loads(f.read_text())
        new = scrubbed_meta(old)
        if new != old:
            f.write_text(json.dumps(new, indent=None, sort_keys=False) + "\n")
            changed += 1
    return changed


def write_expected(case, res, exp=None):
    exp = exp or case.expected
    if exp.exists():
        shutil.rmtree(exp)
    (exp / "files").mkdir(parents=True)
    meta = scrubbed_meta({"root": res["root"]})
    if res.get("git"):
        meta.update(res["git"])  # commits (id -> sha), tags, heads, head
    (exp / "meta.json").write_text(json.dumps(meta, indent=None, sort_keys=False) + "\n")
    (exp / "stdout").write_bytes(res["stdout"])
    (exp / "stderr").write_bytes(res["stderr"])
    (exp / "exit_code").write_text("%d\n" % res["exit_code"])
    entries = {}
    stored = stored_paths(rel for rel, e in res["files"].items() if e["type"] == "file" and "data" in e)
    for rel, e in sorted(res["files"].items()):
        entries[rel] = {k: v for k, v in e.items() if k != "data"}
        if e["type"] == "file" and "data" in e:
            dest = exp / "files" / stored[rel]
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
    stored = stored_paths(rel for rel, e in man["entries"].items() if e["type"] == "file" and not e.get("unreadable"))
    for rel, e in man["entries"].items():
        e = dict(e)
        if e["type"] == "file" and not e.get("unreadable"):
            e["data"] = (exp / "files" / stored[rel]).read_bytes()
        files[rel] = e
    # meta.json may still hold an old absolute "repo" (and a non-temp "root")
    # from before the scrub; both are ignored (root -> a non-matching value)
    meta = json.loads((exp / "meta.json").read_text())
    root = meta.get("root")
    meta["root"] = root if isinstance(root, str) and root.startswith("/tmp/") else _UNRECORDED
    meta["repo"] = str(REPO)  # the tree this run is in; a committed output holds no repo path
    return {"stdout": (exp / "stdout").read_bytes(), "stderr": (exp / "stderr").read_bytes(),
            "exit_code": int((exp / "exit_code").read_text()), "files": files, "deleted": man["deleted"],
            **meta}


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


#: What a case wrapper's setup prints and exits with when it did not leave the state it asserts.
SETUP_FAILED_MARK, SETUP_FAILED_EXIT = b"SETUP-FAILED", 97


def setup_failed(result):
    """True when a run's output carries the setup-failure sentinel or its exit status: such a run is
    never a recording."""
    def raw(v):
        return v if isinstance(v, bytes) else str(v).encode("utf-8", "replace")
    return (result["exit_code"] == SETUP_FAILED_EXIT
            or SETUP_FAILED_MARK in raw(result["stdout"]) or SETUP_FAILED_MARK in raw(result["stderr"]))


#: The frames of "Function cases" (README.md). `#refusal` is written only by a component's own adapter.
FRAMES = (b"#bytes", b"#str", b"#json", b"#exception", b"#refusal")


def frame_problem(case, result):
    """Why a function case's run is not a recording, or None: its adapter or shim exits 0 and names
    a frame on the first line. Without this a case whose adapter failed is recorded, and with
    `rust_shim: null` it only ever shows as SKIP."""
    if case.kind != "function":
        return None
    head, newline, _ = result["stdout"].partition(b"\n")
    if result["exit_code"] == 0 and newline and head in FRAMES:
        return None
    return ("the function case has no result: exit %d, %s; not recorded\n%s" % (
        result["exit_code"], "a frame" if newline and head in FRAMES else "no frame on stdout",
        result["stderr"].decode("utf-8", "replace"))).rstrip()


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
    if first.get("git") != second.get("git"):
        return "ERROR", "repo fixture commit SHAs differ between the two python runs", {}
    drift = compare(n1, n2, "run1", "run2", exc_mode=case.runtime_exception)
    if drift:
        return "ERROR", ("python side is not deterministic outside the declared normalizer locations:\n"
                         + "\n".join(drift)), {}
    if setup_failed(first):
        return "ERROR", "the run carries the setup-failure sentinel (SETUP-FAILED or exit 97): not recorded", {}
    if frame_problem(case, first):
        return "ERROR", frame_problem(case, first), {}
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


def result_digest(case, result):
    """Digest the normalised streams, exit code and file snapshot for proof runs."""
    if result is None:
        return None
    result, counts = normalize(case, result, result["root"])

    def sha(data):
        return hashlib.sha256(data).hexdigest()

    files = {}
    for path, entry in result["files"].items():
        entry = dict(entry)
        if "data" in entry:
            entry["sha256"] = sha(entry.pop("data"))
        files[path] = entry
    stderr = (exception_category(result["stderr"]) if case.runtime_exception
              else sha(result["stderr"]))
    return fingerprint.canonical_hash({
        "stdout": sha(result["stdout"]), "stderr": stderr, "exit_code": result["exit_code"],
        "files": files, "deleted": result["deleted"], "normalizers": counts,
    })


def cmd_both(case, evidence=None):
    if root_skip(case):
        return root_skip(case)
    py = run_side(case, "python")
    rs = run_side(case, "rust")
    if evidence is not None:
        evidence.update(python=result_digest(case, py), rust=result_digest(case, rs))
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
    if setup_failed(first):
        return "ERROR", "the run carries the setup-failure sentinel (SETUP-FAILED or exit 97): not recorded", {}
    if frame_problem(case, first):
        return "ERROR", frame_problem(case, first), {}
    write_expected(case, first, case.expected_rust)
    return "RECORDED", "expected-rust/ written; differences from the Python side:\n" + "\n".join(problems), {}


def cmd_list(args):
    if args.target is not None:
        cases = discover(args.target)
    else:
        cases = discover(str(CASES_DIR)) if CASES_DIR.is_dir() else []
    cases = select_shard(cases, args.shard)
    if args.names:
        for cid in sorted(c.id for c in cases):
            print(cid)
        return 0
    for c in cases:
        cmd = c.command("rust")
        rust = "rust-ready" if rust_available(cmd[0] if cmd else None) else "rust-missing"
        rec = "recorded" if (c.expected / "exit_code").is_file() else "unrecorded"
        tag = ("  %s=%s" % ("divergence" if c.divergence else "defect", c.defect)) if c.defect else ""
        print("%-40s %-8s %-10s %-12s%s" % (c.id, c.kind, rec, rust, tag))
    return 0


COMMANDS = {"record": cmd_record, "record-rust": cmd_record_rust, "check": cmd_check, "both": cmd_both}


# ------------------------------------------------------------------ sharding
# CI splits a run over several jobs (`--shard I/N`) and several processes per
# job (`--jobs P`). Each job writes a `--report`; `coverage` then proves the
# shards ran every case exactly once.

def parse_shard(text):
    """'I/N' -> (I, N), 1 <= I <= N."""
    m = re.fullmatch(r"([1-9]\d*)/([1-9]\d*)", text or "")
    if not m or int(m.group(1)) > int(m.group(2)):
        raise argparse.ArgumentTypeError("%r is not a shard: use I/N with 1 <= I <= N, e.g. 2/4" % text)
    return int(m.group(1)), int(m.group(2))


def positive_int(text):
    if not re.fullmatch(r"[1-9]\d*", text or ""):
        raise argparse.ArgumentTypeError("%r is not a positive integer" % text)
    return int(text)


SHARD_COSTS_FILE = HERE / "shard-costs.json"
SHARD_HELP = "select shard I of N using historical case durations"


def _read_shard_costs(component):
    """A component's cost table; without one, every case of a component weighs the same."""
    path = SHARD_COSTS_FILE if component.is_workflow else component.costs
    if not component.is_workflow and not os.path.lexists(path):
        return {}
    try:
        costs = json.loads(path.read_text("utf-8"))
    except (OSError, ValueError) as exc:
        raise HarnessError(f"cannot read {path}: {exc}") from exc
    if not isinstance(costs, dict) or not costs or any(type(ms) is not int or ms < 1 for ms in costs.values()):
        raise HarnessError(f"{path}: expected case ids with positive millisecond costs")
    return costs


def select_shard(cases, shard, costs=None):
    """Place the longest case on the lightest shard until every case is assigned.

    Break ties by case id and shard index. Return the selected cases in id order.
    """
    if shard is None:
        return list(cases)
    i, n = shard
    if not cases or n == 1:
        return sorted(cases, key=lambda c: c.id)
    if costs is None:
        costs = _read_shard_costs(cases[0].component)
    fallback = median(costs.values()) if costs else 1
    ordered = sorted(cases, key=lambda c: (-costs.get(c.id, fallback), c.id))
    loads = [(0, index) for index in range(min(n, len(ordered)))]
    selected = []
    for case in ordered:
        load, lightest = loads[0]
        heapq.heapreplace(loads, (load + costs.get(case.id, fallback), lightest))
        if lightest == i - 1:
            selected.append(case)
    return sorted(selected, key=lambda c: c.id)


def run_case(command, case, proof=False):
    """Run one case and collect output digests on demand."""
    start = time.monotonic()
    evidence = {} if proof else None
    try:
        if proof:
            status, detail, used = cmd_both(case, evidence)
        else:
            status, detail, used = COMMANDS[command](case)
    except (HarnessError, OSError, ValueError, TypeError, KeyError) as exc:
        status, detail, used = "ERROR", str(exc), {}
    return status, detail, used, time.monotonic() - start, evidence


def _pool_init(root):
    # A worker shares the parent's private run root: the parent removes it at
    # exit (a pool worker never runs atexit handlers).
    global _RUN_ROOT
    _RUN_ROOT = Path(root)


def run_cases(command, cases, jobs, proof=False):
    """Yield (case, result) in the order of `cases`, `jobs` at once."""
    if jobs <= 1 or len(cases) <= 1:
        for case in cases:
            yield case, run_case(command, case, proof)
        return
    root = run_root()
    with concurrent.futures.ProcessPoolExecutor(
            max_workers=jobs, mp_context=multiprocessing.get_context("fork"),
            initializer=_pool_init, initargs=(str(root),)) as pool:
        yield from zip(cases, pool.map(run_case, [command] * len(cases), cases, [proof] * len(cases)))


def write_report(path, command, target, shard, rows, counts, code, seconds, metadata):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    report = {"command": command, "target": target,
              "shard": "%d/%d" % shard if shard else None,
              "cases": rows, "summary": counts, "exit_code": code, "seconds": round(seconds, 3),
              **metadata}
    path.write_text(json.dumps(report, indent=1, sort_keys=True) + "\n", "utf-8")


def cmd_coverage(args):
    """Every command's shard reports: shards 1..N each once, no case twice, and
    the union equal to the cases of the target. Prints the summed statuses."""
    target = args.target if args.target is not None else str(CASES_DIR)
    corpus = discover(target)
    want = [c.id for c in corpus]
    errors = ["case id %s appears %d times under %s" % (cid, n, target)
              for cid, n in sorted(_counts(want).items()) if n > 1]
    want = set(want)
    scope = "a case of " + target
    if args.cases_from is not None:
        listed = read_cases_from(args.cases_from)
        unknown = sorted(listed - want)
        if unknown:
            errors.append("--cases-from %s: %d id(s) are not cases of %s: %s%s" % (
                args.cases_from, len(unknown), target, ", ".join(unknown[:10]), ", ..." if len(unknown) > 10 else ""))
        want = listed & want
        scope = "a case listed in " + args.cases_from
    ported = {c.id for c in corpus if rust_argv(c) is not None}
    reports = []
    for path in sorted(Path(args.reports).glob("*.json")):
        try:
            reports.append((path.name, json.loads(path.read_text("utf-8"))))
        except (OSError, ValueError) as exc:
            errors.append("%s: unreadable report: %s" % (path.name, exc))
    commands = [c for c in args.commands.split(",") if c]
    for command in commands:
        mine = [(name, r) for name, r in reports if r.get("command") == command]
        if not mine:
            errors.append("%s: no report" % command)
            continue
        shards, totals = [], {}
        for name, r in mine:
            try:
                shards.append(parse_shard(r.get("shard")))
            except argparse.ArgumentTypeError:
                errors.append("%s: %s: shard %r is not I/N" % (command, name, r.get("shard")))
            if r.get("exit_code") != 0:
                errors.append("%s: %s: the shard exited %r" % (command, name, r.get("exit_code")))
            for k, v in (r.get("summary") or {}).items():
                totals[k] = totals.get(k, 0) + v
        sizes = sorted({n for _, n in shards})
        if len(sizes) > 1:
            errors.append("%s: the reports disagree on the shard count: %s" % (command, sizes))
        elif sizes and sorted(i for i, _ in shards) != list(range(1, sizes[0] + 1)):
            errors.append("%s: shards %s, expected each of 1..%d once" % (
                command, sorted(i for i, _ in shards), sizes[0]))
        seen = _counts(row[0] for _, r in mine for row in r.get("cases", []))
        dup = sorted(cid for cid, n in seen.items() if n > 1)
        missing = sorted(want - set(seen))
        extra = sorted(set(seen) - want)
        # A SKIP is allowed only for a case with no Rust command ("rust": null):
        # any other SKIP means the shard lacked a binary (or ran as root).
        silent = sorted({row[0] for _, r in mine for row in r.get("cases", [])
                         if len(row) > 1 and row[1] == "SKIP" and row[0] in ported})
        for what, ids in (("ran more than once", dup), ("never ran", missing), ("is not " + scope, extra),
                          ("with a Rust command were SKIPped (a missing binary?)", silent)):
            if ids:
                errors.append("%s: %d case(s) %s: %s%s" % (
                    command, len(ids), what, ", ".join(ids[:10]), ", ..." if len(ids) > 10 else ""))
        print("coverage %s: %d case(s) in %d shard(s); summary: %s" % (
            command, sum(seen.values()), len(mine), ", ".join("%d %s" % (v, k) for k, v in sorted(totals.items()))))
    for e in errors:
        print("ERROR: coverage %s" % e, file=sys.stderr)
    if not errors:
        print("coverage: every %s ran exactly once for %s (%d cases)" % (
            scope[2:], ", ".join(commands), len(want)))
    return 1 if errors else 0


def cmd_binaries(args):
    """Print the Rust binaries the cases run ({RUST_TARGET}/<name>), sorted, one
    per line; CI builds and installs exactly these. None is an error."""
    target = args.target if args.target is not None else str(CASES_DIR)
    names = referenced_binaries(discover(target))
    if not names:
        raise HarnessError("no case under %s runs a {RUST_TARGET}/ binary" % target)
    for name in names:
        print(name)
    return 0


# ------------------------------------------------------- changed-case selection
# PR CI selects by case directory. Main pushes and the standalone `changed`
# command also look at shared inputs (README.md, "Trusted recordings and live runs").

#: Paths, relative to the repository root, whose change runs `both` over every case:
#: a key ending in `/` is a directory prefix, any other an exact path. The harness's
#: own directory (the parent of the cases directory) is handled in `select_changed`:
#: every path in it runs every case except the cases' own files, the register's (defects/)
#: entries, adapters/ modules (`adapter_selection`), recording stamps and HARNESS_INERT.
EVERY_CASE_INPUTS = (
    "rust/parity/oracle.json",             # the published Python the live side runs
    "rust/crates/workflow-pyast/tools/gen_parity_cases.py",  # writes the pyast-* cases
    *components.CI_INPUTS,
)
#: Inside the harness directory, the files that cannot change any result: they run
#: `both` over no case. `tools/` holds analysis tools (branch arcs, fuzzing, mutants)
#: that read the recordings and never write them.
HARNESS_INERT = ("README.md", "tools/")
HARNESS_INERT_RX = re.compile(r"test_[^/]*\.py")
#: The one directory of `tools/` that is the live Python side of cases: the reference steps
#: (slice A2a). A change under it runs `both` over the cases whose Python argv names it.
STEP_TOOLS = "tools/steps/"
STEP_TOOLS_ARGV = "{PARITY}/" + STEP_TOOLS


def _git_out(repo, *args):
    proc = subprocess.run(["git", "-C", str(repo), "-c", "core.quotePath=false", *args],
                          capture_output=True, stdin=subprocess.DEVNULL)
    if proc.returncode != 0:
        raise HarnessError("git %s failed: %s" % (" ".join(args), proc.stderr.decode("utf-8", "replace").strip()))
    return proc.stdout


def _case_dirs_at(repo, rev, cases_rel):
    """The repository-relative directories holding a case.json at `rev`."""
    out = _git_out(repo, "ls-tree", "-r", "-z", "--name-only", rev, "--", cases_rel + "/")
    return {p.rsplit("/", 1)[0] for p in out.decode("utf-8", "surrogateescape").split("\0")
            if p.endswith("/case.json")}


def _exists_at(repo, rev, path):
    return subprocess.run(["git", "-C", str(repo), "cat-file", "-e", "%s:%s" % (rev, path)],
                          capture_output=True, stdin=subprocess.DEVNULL).returncode == 0


def _text_at(repo, rev, path):
    """A file's text at `rev`, None when it is absent there."""
    if not _exists_at(repo, rev, path):
        return None
    try:
        return _git_out(repo, "show", "%s:%s" % (rev, path)).decode("utf-8")
    except UnicodeDecodeError as exc:
        raise HarnessError("%s at %s is not UTF-8: %s" % (path, rev, exc))


def _register_at(repo, rev, harness):
    """The merged defect register at `rev` (`merge_register`): the files under
    `defects/`, or the single `defects.toml` of a revision before Refactor B2, {} when
    neither is there; None when it does not load (unknowable: every case runs)."""
    listed = [p for p in _git_out(repo, "ls-tree", "-z", "--name-only", rev, "--", harness + "defects/").decode(
        "utf-8", "surrogateescape").split("\0") if p.endswith(".toml")]
    if not listed and _exists_at(repo, rev, harness + "defects.toml"):
        listed = [harness + "defects.toml"]
    try:
        return merge_register([(p, _git_out(repo, "show", "%s:%s" % (rev, p)).decode("utf-8")) for p in listed])
    except (HarnessError, UnicodeDecodeError):
        return None


def _changed_defect_cases(base, head):
    """(case ids, entry ids) of the register entries that differ between two parsed
    registers (added, removed or edited), or None when anything but the `defect`
    entries differs, or an entry id is not unique."""
    if {k: v for k, v in base.items() if k != "defect"} != {k: v for k, v in head.items() if k != "defect"}:
        return None
    sides = []
    for reg in (base, head):
        by_id = {}
        for entry in reg.get("defect", []):
            if not isinstance(entry, dict) or entry.get("id") in by_id:
                return None
            by_id[entry.get("id")] = entry
        sides.append(by_id)
    entries = sorted((i for i in set(sides[0]) | set(sides[1]) if sides[0].get(i) != sides[1].get(i)), key=str)
    cases = set()
    for i in entries:
        for side in sides:
            listed = (side.get(i) or {}).get("cases", [])
            cases |= {c for c in listed if isinstance(c, str)} if isinstance(listed, list) else set()
    return cases, entries


def _wrapper_modules_at(repo, rev, head_dirs):
    """{module: {name: case ids}} of the function cases at `rev`: the top-level
    module their Python side imports and the name they call in it
    (`function.python`'s first and second dotted parts)."""
    names = sorted(head_dirs)
    proc = subprocess.run(["git", "-C", str(repo), "cat-file", "--batch"],
                          input="".join("%s:%s/case.json\n" % (rev, d) for d in names).encode("utf-8"),
                          capture_output=True)
    if proc.returncode != 0:
        raise HarnessError("git cat-file --batch failed: %s" % proc.stderr.decode("utf-8", "replace").strip())
    out, pos, modules = proc.stdout, 0, {}
    for d in names:
        end = out.index(b"\n", pos)
        header = out[pos:end].split()
        if len(header) != 3:
            raise HarnessError("%s/case.json at %s: %s" % (d, rev, out[pos:end].decode("utf-8", "replace")))
        size = int(header[2])
        body, pos = out[end + 1:end + 1 + size], end + 1 + size + 1
        try:
            spec = json.loads(body.decode("utf-8"))
        except ValueError as exc:
            raise HarnessError("%s/case.json at %s: %s" % (d, rev, exc))
        fn = spec.get("function") if isinstance(spec, dict) and spec.get("kind") == "function" else None
        python = fn.get("python") if isinstance(fn, dict) else None
        if isinstance(python, str) and python:
            parts = python.split(".") + [""]
            modules.setdefault(parts[0], {}).setdefault(parts[1], set()).add(d.rsplit("/", 1)[-1])
    return modules


#: Calls that reach names no source spells out: anywhere in a wrapper module they make
#: any appended name reachable, so the change counts for every case of the module.
_DYNAMIC_CALLS = {"eval", "exec", "compile", "__import__"}
#: The same with no argument: the calling scope's names (at module level, the module's).
_SCOPE_CALLS = {"vars", "dir", "locals"}
#: The builtins above and `globals`, whose plain call is followed (`appended_names`).
_LOOKUP_BUILTINS = _DYNAMIC_CALLS | _SCOPE_CALLS | {"globals"}
#: Attributes through which a module reaches itself or another scope's globals.
_DYNAMIC_ATTRS = {"modules", "f_globals", "import_module", "getmodule", "getmembers"}


def _dynamic_uses(tree, module):
    """How a module may reach its own names without spelling them (sorted list)."""
    found = set()
    parents = {c: n for n in ast.walk(tree) for c in ast.iter_child_nodes(n)}
    # A parameter or variable named `dir` is not the builtin. Only alias uses skip these names:
    # a call by the builtin's name always counts.
    bound = ({n.arg for n in ast.walk(tree) if isinstance(n, ast.arg)}
             | {n.id for n in ast.walk(tree) if isinstance(n, ast.Name) and not isinstance(n.ctx, ast.Load)})
    for node in ast.walk(tree):
        renamed = [label for label in _renamed_imports(node) if label]
        if renamed:
            found.update(renamed)
        elif isinstance(node, ast.Attribute) and node.attr == "modules":
            # `sys.modules["other"]` / `.get("other")` reach another module, not this one's names.
            key = _modules_key(node, parents)
            # Any component, not only the first: `adapters.parity_wrappers` is this module too.
            if key is None or module in key.split("."):
                found.add(".modules")
        elif _getattr_modules(node):
            found.add("getattr(.modules)")
        elif _getattr_computed(node):
            found.add("getattr(computed)")
        elif _getattr_alias(node, parents):
            found.add("getattr(alias)")
        elif _attrgetter_unfollowable(node):
            found.add("attrgetter(computed)")
        elif _attrgetter_alias(node, parents):
            found.add("attrgetter(alias)")
        elif isinstance(node, ast.ImportFrom) and node.module == "sys" and any(
                alias.name == "modules" for alias in node.names):
            found.add("from sys import modules")
        elif ((isinstance(node, ast.Name) and node.id in _LOOKUP_BUILTINS) or
              (isinstance(node, ast.Attribute) and isinstance(node.value, ast.Name) and
               node.value.id == "builtins" and node.attr in _LOOKUP_BUILTINS)):
            name = node.id if isinstance(node, ast.Name) else node.attr
            parent = parents.get(node)
            if not (isinstance(parent, ast.Call) and parent.func is node):
                if isinstance(node, ast.Attribute) or name not in bound:
                    found.add(name + "(alias)")
            elif name in _DYNAMIC_CALLS or (name in _SCOPE_CALLS and not parent.args) or (
                    name == "globals" and isinstance(node, ast.Attribute)):
                found.add(name + "()")
        elif isinstance(node, ast.Attribute) and node.attr in _DYNAMIC_ATTRS - {"modules"}:
            found.add("." + node.attr)
        elif isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) and node.name in ("__getattr__", "__dir__"):
            found.add(node.name)
        elif isinstance(node, ast.alias) and node.name.split(".")[0] in (module, "importlib"):
            found.add("import " + node.name)
        elif isinstance(node, ast.ImportFrom) and (node.module or "").split(".")[0] in (module, "importlib"):
            found.add("from %s import" % node.module)
    return sorted(found)


#: Standard library modules whose import does something visible (prints, starts a UI,
#: reconfigures the interpreter): never admitted as an appended import, even when the
#: base already imports it (inside a function, say).
_LOUD_IMPORTS = {"this", "antigravity", "__hello__", "__phello__", "idlelib", "turtle",
                 "turtledemo", "tkinter", "readline", "rlcompleter", "site", "sitecustomize",
                 "usercustomize", "__main__"}
#: Expression nodes a new def's defaults or annotations, or a new class's bases, may hold:
#: evaluated at import, they run no code of their own.
_INERT_NODES = (ast.Constant, ast.Name, ast.Load, ast.Attribute, ast.Tuple, ast.List, ast.Set,
                ast.Dict, ast.UnaryOp, ast.USub, ast.UAdd, ast.Not, ast.Subscript, ast.BinOp,
                ast.BitOr)


def _source_lines(src):
    """A module's lines as `ast` numbers them: split on newlines only ("\\n", "\\r\\n",
    "\\r"), never on the other characters str.splitlines() breaks at (\\x0c, \\x85,
    U+2028, ...), which may sit inside a string or a comment."""
    return src.replace("\r\n", "\n").replace("\r", "\n").split("\n")


def _segment(lines, node):
    """The whole source lines of a top-level statement, decorators included, and its
    AST (positions left out): two statements match only when both are equal."""
    first = min([d.lineno for d in getattr(node, "decorator_list", [])] + [node.lineno])
    return "\n".join(lines[first - 1:node.end_lineno]), ast.dump(node, include_attributes=False)


def _identifiers(tree):
    """Every identifier and string constant of a module, at any depth: the names it
    binds (defs, classes, imports, assignments, `global`, parameters) and the names
    it reads, by name, attribute or string (getattr(m, "x"), globals()["x"])."""
    out = set()
    for node in ast.walk(tree):
        if isinstance(node, ast.Name):
            out.add(node.id)
        elif isinstance(node, ast.Attribute):
            out.add(node.attr)
        elif isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
            out.add(node.name)
        elif isinstance(node, ast.alias):
            out.update({node.name.split(".")[0], node.asname or node.name.split(".")[0]})
        elif isinstance(node, (ast.Global, ast.Nonlocal)):
            out.update(node.names)
        elif isinstance(node, ast.arg):
            out.add(node.arg)
        elif isinstance(node, ast.Constant) and isinstance(node.value, str):
            out.add(node.value)
    return out


def _globals_prefixes(tree):
    """The constant prefixes of the keys looked up through globals(): `globals()["x"]`
    gives "x", `globals()["fp_" + n]` and `globals().get("fp_" + n)` give "fp_". None
    when globals() is used any other way (the name looked up is then unknowable)."""
    calls = [n for n in ast.walk(tree) if isinstance(n, ast.Call) and isinstance(n.func, ast.Name)
             and n.func.id == "globals"]
    if not calls:
        return set()
    parents = {child: node for node in ast.walk(tree) for child in ast.iter_child_nodes(node)}
    prefixes = set()
    for call in calls:
        user = parents.get(call)
        if isinstance(user, ast.Subscript) and user.value is call:
            key = user.slice
        elif (isinstance(user, ast.Attribute) and user.attr == "get" and isinstance(parents.get(user), ast.Call)
              and parents[user].args):
            key = parents[user].args[0]
        else:
            return None
        if isinstance(key, ast.BinOp) and isinstance(key.op, ast.Add):
            key = key.left
        if not (isinstance(key, ast.Constant) and isinstance(key.value, str)):
            return None
        prefixes.add(key.value)
    return prefixes


def _inert(node, extra=()):
    return node is None or all(isinstance(n, _INERT_NODES + tuple(extra)) for n in ast.walk(node))


def _constant_default(node):
    """A default that cannot fail when the def is created: a constant, or a tuple of
    constants (a name, even a module's attribute, may be unbound)."""
    return isinstance(node, ast.Constant) or (
        isinstance(node, ast.Tuple) and all(isinstance(e, ast.Constant) for e in node.elts))


def _inert_def(node, class_body=False):
    """A def whose creation runs no code: no decorator (a method may use staticmethod,
    classmethod or property), constant defaults (`_constant_default`), inert
    annotations."""
    for d in node.decorator_list:
        if not (class_body and isinstance(d, ast.Name) and d.id in ("staticmethod", "classmethod", "property")):
            return False
    a = node.args
    if not all(_constant_default(d) for d in a.defaults + [d for d in a.kw_defaults if d is not None]):
        return False
    exprs = [node.returns] + [
        x.annotation for x in a.posonlyargs + a.args + a.kwonlyargs + [a.vararg, a.kwarg] if x is not None]
    return all(_inert(e) for e in exprs) and not getattr(node, "type_params", None)


def _inert_class(node):
    """A class whose creation runs no code: no decorator, keyword or metaclass, inert
    bases, and a body of docstrings, inert defs and literal-valued assignments."""
    if node.decorator_list or node.keywords or getattr(node, "type_params", None) \
            or not all(_inert(b) for b in node.bases):
        return False
    for stmt in node.body:
        if isinstance(stmt, (ast.FunctionDef, ast.AsyncFunctionDef)):
            if not _inert_def(stmt, class_body=True):
                return False
        elif isinstance(stmt, ast.Pass) or (isinstance(stmt, ast.Expr) and isinstance(stmt.value, ast.Constant)):
            continue
        elif isinstance(stmt, ast.Assign) and all(isinstance(t, ast.Name) for t in stmt.targets):
            try:
                ast.literal_eval(stmt.value)
            except ValueError:
                return False
        else:
            return False
    return True


def appended_names(base_src, head_src, module, imported_elsewhere=()):
    """(names, why): the top-level names a change to a wrapper module only ADDS, or
    (None, why) when the change may alter what the module's existing code does.

    Append-only means: every top-level statement of the base is in the head, with the
    same source lines and AST and in the same order, and every other head statement is
    a new def or class whose creation runs no code (`_inert_def`, `_inert_class`), or
    an `import x` / `from x import y` of a module the base already imports (never
    `__future__`, which changes how the whole module compiles). Each name a new statement binds must be new to the whole
    base module: not bound, read, used as an attribute or a string anywhere in it (so
    no existing code can reach it, even through getattr), and not starting with a
    prefix the base looks up through globals(). A base that reaches names any other
    dynamic way (`_dynamic_uses`: vars(), sys.modules, eval, ...) admits nothing. A case can then reach
    only code the base already had, which is unchanged, or the new name it calls.
    `imported_elsewhere` names modules that already run in every process importing this module (a
    wrapper module's import may name one of them as well as one of its own base's)."""
    try:
        base, head = ast.parse(base_src), ast.parse(head_src)
    except (SyntaxError, ValueError) as exc:
        return None, "does not parse: %s" % exc
    base_lines, head_lines = _source_lines(base_src), _source_lines(head_src)
    known = _identifiers(base)
    dynamic = sorted(set(_dynamic_uses(base, module)) | set(_dynamic_uses(head, module)))
    if dynamic:
        return None, "reaches module names dynamically (%s)" % ", ".join(dynamic)
    prefixes = _globals_prefixes(base)
    if prefixes is None or _globals_prefixes(head) != prefixes:
        return None, "looks names up through globals() in a way that cannot be bounded"
    imported = {a.name for n in ast.walk(base) if isinstance(n, ast.Import) for a in n.names} | {
        n.module for n in ast.walk(base) if isinstance(n, ast.ImportFrom) and n.level == 0} | set(imported_elsewhere)
    old = [_segment(base_lines, n) for n in base.body]
    i, names = 0, []
    for node in head.body:
        if i < len(old) and _segment(head_lines, node) == old[i]:
            i += 1
            continue
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            if not _inert_def(node):
                return None, "new def %s runs code when it is created (a decorator, a default)" % node.name
            bound = [node.name]
        elif isinstance(node, ast.ClassDef):
            if not _inert_class(node):
                return None, "new class %s runs code when it is created" % node.name
            bound = [node.name]
        elif isinstance(node, (ast.Import, ast.ImportFrom)):
            module = [a.name for a in node.names] if isinstance(node, ast.Import) else [node.module]
            if (isinstance(node, ast.ImportFrom) and (node.level or any(a.name == "*" for a in node.names))) \
                    or not all(m in imported and m.split(".")[0] not in _LOUD_IMPORTS | {"__future__"}
                               for m in module):
                return None, "new import (line %d) may run a module's code for the first time" % node.lineno
            bound = [a.asname or a.name.split(".")[0] for a in node.names]
        else:
            return None, "new or changed top-level %s at line %d" % (type(node).__name__, node.lineno)
        for name in bound:
            if name in known or name in names or any(name.startswith(p) for p in prefixes):
                return None, "new %s shadows or is reachable from existing code" % name
        names.extend(bound)
    if i != len(old):
        return None, "an existing top-level statement changed, moved or went (base line %d)" % base.body[i].lineno
    return set(names), "appends %s" % (", ".join(names) or "nothing")


#: Calls and imports through which an adapters module may import another without an
#: import statement naming it. `.modules` is followable only with a constant key
#: (`_modules_key`); a bare `modules` name (from sys import modules) is not.
_IMPORTING_NAMES = {"__import__", "eval", "exec", "compile", "import_module", "modules"}


def _getattr_modules(node):
    """Whether `node` is `getattr(<x>, "modules", ...)`, which reaches `sys.modules`
    without an `.modules` attribute and so is never followed."""
    return (isinstance(node, ast.Call) and _is_getattr_func(node.func)
            and len(node.args) >= 2 and isinstance(node.args[1], ast.Constant) and node.args[1].value == "modules")



def _getattr_computed(node):
    """Whether getattr has an unknown attribute name or unpacked arguments."""
    return (isinstance(node, ast.Call) and _is_getattr_func(node.func)
            and (any(isinstance(arg, ast.Starred) for arg in node.args) or len(node.args) < 2
                 or not (isinstance(node.args[1], ast.Constant) and isinstance(node.args[1].value, str))))


def _is_getattr_func(func):
    return ((isinstance(func, ast.Name) and func.id == "getattr") or
            (isinstance(func, ast.Attribute) and func.attr == "getattr" and
             isinstance(func.value, ast.Name) and func.value.id == "builtins"))


def _getattr_alias(node, parents):
    if isinstance(node, ast.Name) and node.id == "getattr":
        parent = parents.get(node)
        return not (isinstance(parent, ast.Call) and parent.func is node)
    return (isinstance(node, ast.Attribute) and node.attr == "getattr" and
            isinstance(node.value, ast.Name) and node.value.id == "builtins" and
            not (isinstance(parents.get(node), ast.Call) and parents[node].func is node))


def _is_attrgetter_func(func):
    return ((isinstance(func, ast.Name) and func.id == "attrgetter") or
            (isinstance(func, ast.Attribute) and func.attr == "attrgetter" and
             isinstance(func.value, ast.Name) and func.value.id == "operator"))


def _attrgetter_unfollowable(node):
    if not (isinstance(node, ast.Call) and _is_attrgetter_func(node.func)):
        return False
    return bool(node.keywords) or any(not isinstance(arg, ast.Constant) or not isinstance(arg.value, str) or
               "modules" in arg.value.split(".") for arg in node.args) or not node.args


def _attrgetter_alias(node, parents):
    if isinstance(node, ast.Name) and node.id == "attrgetter":
        parent = parents.get(node)
        return not (isinstance(parent, ast.Call) and parent.func is node)
    return (isinstance(node, ast.Attribute) and node.attr == "attrgetter" and
            isinstance(node.value, ast.Name) and node.value.id == "operator" and
            not (isinstance(parents.get(node), ast.Call) and parents[node].func is node))


def _renamed_import(alias, module=None):
    """Return a dynamic-use label for imports that hide a checked name."""
    if module is None:
        if alias.name in ("builtins", "operator") and alias.asname and alias.asname != alias.name:
            return "import(alias %s)" % alias.name
    elif ((module == "builtins" and alias.name in _LOOKUP_BUILTINS | {"getattr"}) or
          (module == "operator" and alias.name == "attrgetter")):
        if alias.asname and alias.asname != alias.name:
            return "import(alias %s)" % alias.name
    return None


def _renamed_imports(node):
    if isinstance(node, ast.Import):
        return [_renamed_import(alias) for alias in node.names]
    if isinstance(node, ast.ImportFrom):
        return [_renamed_import(alias, node.module) for alias in node.names]
    return []


def _modules_key(node, parents):
    """The constant str key an `<x>.modules` attribute `node` is used with, or None.

    Followable uses are `<x>.modules[<str>]` (load, store or del) and
    `<x>.modules.get(<str>, ...)`; any other use (iterating, passing, aliasing, a
    non-constant key, .pop/.update/...) is None."""
    parent = parents.get(node)
    if isinstance(parent, ast.Subscript) and parent.value is node:
        key = parent.slice
        if isinstance(key, ast.Constant) and isinstance(key.value, str):
            return key.value
        return None
    if isinstance(parent, ast.Attribute) and parent.value is node and parent.attr == "get":
        call = parents.get(parent)
        if isinstance(call, ast.Call) and call.func is parent and call.args \
                and isinstance(call.args[0], ast.Constant) and isinstance(call.args[0].value, str):
            return call.args[0].value
    return None


def adapter_imports(sources):
    """{module: the top-level module names it imports, at any depth} for the adapters
    modules `sources` ({module: text}), or None when one of them does not parse or may
    import a module without naming it (a relative import, importlib, __import__,
    eval, a use of sys.modules other than a constant-key subscript or `.get`, which
    count as importing the key's top-level name)."""
    graph = {}
    for module, src in sources.items():
        try:
            tree = ast.parse(src)
        except (SyntaxError, ValueError):
            return None
        names = set()
        parents = {c: n for n in ast.walk(tree) for c in ast.iter_child_nodes(n)}
        for node in ast.walk(tree):
            if any(_renamed_imports(node)):
                return None
            elif isinstance(node, ast.Attribute) and node.attr == "modules":
                key = _modules_key(node, parents)
                if key is None:
                    return None
                names.add(key.split(".")[0])
            elif (_getattr_modules(node) or _getattr_computed(node) or _attrgetter_unfollowable(node)):
                return None
            elif _getattr_alias(node, parents) or _attrgetter_alias(node, parents):
                return None
            elif isinstance(node, ast.Import):
                names |= {a.name.split(".")[0] for a in node.names}
            elif isinstance(node, ast.ImportFrom):
                if node.level or any(a.name == "modules" for a in node.names):
                    return None
                names.add(node.module.split(".")[0])
            elif (isinstance(node, ast.Name) and node.id in _IMPORTING_NAMES) or (
                    isinstance(node, ast.Attribute) and node.attr in _IMPORTING_NAMES
                    and node.attr != "modules"):
                return None
        if "importlib" in names:
            return None
        graph[module] = names
    return graph


def _importers(module, imports):
    """The adapters modules that import `module`, directly or through one another."""
    found, todo = set(), [module]
    while todo:
        m = todo.pop()
        for k, names in sorted(imports.items()):
            if m in names and k != module and k not in found:
                found.add(k)
                todo.append(k)
    return found


def adapter_selection(path_rest, base_src, head_src, modules, script_names, imports=()):
    """(cases, why): the cases a change to `adapters/<path_rest>` can affect, None
    for every case. `base_src`/`head_src` are its text at each side (None: absent).
    `imports` is `adapter_imports` of the adapters modules at the head ({} when
    none imports another; None, unknowable, affects every case).
    py_call.py and the adapters directory itself run in every function case's
    process (sys.path), so only a module of its own, `<m>.py`, narrows: py_call
    imports it only for a case whose `function.python` names it. A deleted file,
    anything but a top-level .py file, and a module that could shadow another (a
    standard library module or one in the oracle) affect every case. A new module
    affects its own cases. A changed module affects its cases calling a name it
    appends (`appended_names`) plus one canary case of the module (the append must
    not break the module's import) when the change only appends, and otherwise all
    its cases. Either way it also affects every case of each adapters module that
    imports it, directly or through another."""
    if "/" in path_rest or not path_rest.endswith(".py") or path_rest == "py_call.py" or head_src is None:
        return None, "runs in every function case"
    module = path_rest[:-3]
    if module in sys.stdlib_module_names or module in script_names:
        return None, "a module that shadows %s" % module
    if imports is None:
        return None, "an adapters module imports another in a way that cannot be followed"
    imports = dict(imports)
    def every_of(m):
        return set().union(set(), *modules.get(m, {}).values())
    every_of_module = every_of(module)
    via = sorted(_importers(module, imports))
    of_importers = set().union(set(), *(every_of(m) for m in via))
    also = "; every case of %s, which import(s) it" % ", ".join(via) if via else ""
    if base_src is None:
        return every_of_module | of_importers, "a new module" + also
    names, why = appended_names(base_src, head_src, module)
    if names is None:
        return every_of_module | of_importers, "every case of the module: %s%s" % (why, also)
    canary = {min(every_of_module)} if every_of_module else set()
    return set().union(canary, of_importers, *(modules.get(module, {}).get(n, set()) for n in names)), \
        "%s, plus a canary case%s" % (why, also)


#: The wrappers are split per slice: `adapters/wrappers/<slice>.py`, with `_common.py` for the
#: helpers several slices use, and `adapters/parity_wrappers.py` is the registry that imports every
#: one of them (`from wrappers.<slice> import *`), so a case still names `parity_wrappers.<name>`.
WRAPPERS_PACKAGE = "wrappers"
REGISTRY = "parity_wrappers"
_SLICE_FILE_RX = re.compile(r"wrappers/([A-Za-z_][A-Za-z0-9_]*)\.py")


def imported_modules(src):
    """The modules a source imports anywhere (`import x.y` gives x.y, `from x import y` gives x;
    relative imports are left out); empty when it does not parse."""
    try:
        tree = ast.parse(src)
    except (SyntaxError, ValueError):
        return set()
    return {a.name for n in ast.walk(tree) if isinstance(n, ast.Import) for a in n.names} | {
        n.module for n in ast.walk(tree) if isinstance(n, ast.ImportFrom) and n.level == 0 and n.module}


def _registered(node):
    """The slice a registry statement registers (`from wrappers.<slice> import *`), or None."""
    if isinstance(node, ast.ImportFrom) and node.level == 0 and (node.module or "").startswith(WRAPPERS_PACKAGE + ".") \
            and [a.name for a in node.names] == ["*"] and node.module.count(".") == 1:
        return node.module.split(".", 1)[1]
    return None


def registry_selection(base_src, head_src, base_slices, head_slices):
    """(set(), why) when a change to the registry only registers slice modules that are new at
    the head: the base statements kept, in order, and each new statement one
    `from wrappers.<slice> import *` of a module absent at the base and present at the head. The
    new modules' own selection (`wrapper_selection`) covers what they define. Otherwise None."""
    try:
        base, head = ast.parse(base_src), ast.parse(head_src)
    except (SyntaxError, ValueError):
        return None
    base_lines, head_lines = _source_lines(base_src), _source_lines(head_src)
    old = [_segment(base_lines, n) for n in base.body]
    i, added = 0, []
    for node in head.body:
        if i < len(old) and _segment(head_lines, node) == old[i]:
            i += 1
            continue
        name = _registered(node)
        if name is None or name in base_slices or name not in head_slices or name in added:
            return None
        added.append(name)
    if i != len(old):
        return None
    return set(), "registers the new wrapper module(s) %s" % ", ".join(added)


def wrapper_selection(name, base_src, head_src, modules, imported):
    """(cases, why) for a change to the slice module `adapters/wrappers/<name>.py`, None for
    every case. The registry imports every slice module, so a module's top level runs in every
    function case of `parity_wrappers` and its names are the registry's; `modules` is
    `_wrapper_modules_at` of the head, `imported` the modules the adapters at the base import
    (they already run in every such case).

    A deleted module affects every case. A change that only appends (`appended_names`) affects
    the function cases calling a name it appends, plus one canary case (any function case: the
    append must not break the registry's import). A new module whose top level, after a
    docstring, only appends in that sense affects the cases calling a name it binds, plus a
    canary; any other change, or any other new module, affects every function case."""
    if head_src is None:
        return None, "a deleted wrapper module"
    calls = modules.get(REGISTRY, {})
    every = set().union(set(), *calls.values())
    canary = {min(every)} if every else set()
    def calling(names):
        return set().union(set(), *(calls.get(n, set()) for n in names))
    if base_src is None:
        prefix = ""
        try:
            tree = ast.parse(head_src)
        except (SyntaxError, ValueError) as exc:
            return every, "a new wrapper module that does not parse (%s): every function case" % exc
        first = tree.body[0] if tree.body else None
        if isinstance(first, ast.Expr) and isinstance(first.value, ast.Constant) and isinstance(first.value.value, str):
            prefix = "\n".join(_source_lines(head_src)[:first.end_lineno])
        names, why = appended_names(prefix, head_src, name, imported)
        if names is None:
            return every, "a new wrapper module whose top level %s: every function case" % why
        return calling(names) | canary, "a new wrapper module binding %s, plus a canary case" % (
            ", ".join(sorted(names)) or "nothing")
    names, why = appended_names(base_src, head_src, name, imported)
    if names is None:
        return every, "every function case: %s" % why
    return calling(names) | canary, "%s, plus a canary case" % why


def argv_names_step_tools(spec):
    """True when a parsed case.json's Python argv names the reference steps (`STEP_TOOLS_ARGV`)."""
    argv = spec.get("argv") if isinstance(spec, dict) else None
    python = argv.get("python") if isinstance(argv, dict) else None
    return isinstance(python, list) and any(isinstance(a, str) and STEP_TOOLS_ARGV in a for a in python)


def side_names_step_tools(spec, side):
    """True when `side`'s argv of a parsed case.json names the reference steps (`STEP_TOOLS_ARGV`):
    the Python side runs them as the step under test, either side's wrapper may run them as setup."""
    argv = spec.get("argv") if isinstance(spec, dict) else None
    side_argv = argv.get(side) if isinstance(argv, dict) else None
    return isinstance(side_argv, list) and any(isinstance(a, str) and STEP_TOOLS_ARGV in a for a in side_argv)


def _step_cases_at(repo, rev, head_dirs):
    """The ids of the cases at `rev` whose Python argv names the reference steps."""
    names = sorted(head_dirs)
    proc = subprocess.run(["git", "-C", str(repo), "cat-file", "--batch"],
                          input="".join("%s:%s/case.json\n" % (rev, d) for d in names).encode("utf-8"),
                          capture_output=True)
    if proc.returncode != 0:
        raise HarnessError("git cat-file --batch failed: %s" % proc.stderr.decode("utf-8", "replace").strip())
    out, pos, found = proc.stdout, 0, set()
    for d in names:
        end = out.index(b"\n", pos)
        header = out[pos:end].split()
        if len(header) != 3:
            raise HarnessError("%s/case.json at %s: %s" % (d, rev, out[pos:end].decode("utf-8", "replace")))
        size = int(header[2])
        body, pos = out[end + 1:end + 1 + size], end + 1 + size + 1
        try:
            spec = json.loads(body.decode("utf-8"))
        except ValueError as exc:
            raise HarnessError("%s/case.json at %s: %s" % (d, rev, exc))
        if argv_names_step_tools(spec):
            found.add(d.rsplit("/", 1)[-1])
    return found


def _case_directory(path, cases_rel, head_dirs, base_dirs):
    """The case directory holding a path under the cases directory; `cases_rel` when none does."""
    parent = path.rsplit("/", 1)[0]
    while parent != cases_rel and parent not in head_dirs and parent not in base_dirs:
        parent = parent.rsplit("/", 1)[0]
    return parent


def select_component_changed(paths, cases_rel, head_dirs, base_dirs, stamps=None, known=(), defects=None,
                             helpers=None, inert=()):
    """`select_changed` for a component other than the Workflow. Within its folder the rules are
    the same, and `helpers` maps every changed file of `component_uses.FOLDERS` to (cases, why)
    from `helper_selection`, and may map a changed file of a case to the cases that read it as
    well; a helper it lacks, or maps to (None, why), affects every case, as does any other file of
    the folder except `README.md`, `test_*.py` and the paths in `inert`. `known` names the component
    folders: a path in another one, or one the Workflow owns, selects nothing. Any other file of the
    harness directory (but its README.md and test_*.py) and `components.CI_INPUTS` select every case."""
    folder = cases_rel.rsplit("/", 1)[0] + "/"
    harness = folder[:-1].rsplit("/", 2)[0] + "/"
    shared, own = [], []
    for path in paths:
        if path in inert:
            continue
        if path.startswith(folder) or path in components.CI_INPUTS:
            own.append(path)
        elif path.startswith(harness) and components.path_owner(path, known, harness) is None:
            rest = path[len(harness):]
            if rest != "README.md" and not HARNESS_INERT_RX.fullmatch(rest):
                shared.append(path)
    every, reasons, ids = select_changed(own, cases_rel, head_dirs, base_dirs, defects, helpers, stamps,
                                         helper_folders=component_uses.FOLDERS)
    if not shared:
        return every, reasons, ids
    return (True, ["%s changes what every case runs" % p for p in shared] + (reasons if every else []),
            sorted(d.rsplit("/", 1)[-1] for d in head_dirs))


def helper_selection(path, base_src, head_src, uses, shadowed):
    """(cases, why): the cases that a change to `path`, a helper file of a component, can affect;
    None for every case. `base_src` and `head_src` are its bytes at each side (None: absent) and
    `uses` is the component's `component_uses.Uses` at the head.

    A deleted file affects every case, as does an importable module with the name of a standard
    library module or of one of `shadowed`, and an adapter or a fixture that no case uses. When a
    module of `adapters/` only appends (`appended_names`), those of its cases that run nothing but
    another name of it are left out, except one canary."""
    if head_src is None:
        return None, "a deleted file"
    name = path.rsplit("/", 1)[-1]
    if name.endswith(".py") and not path.startswith("tools/"):
        for module in path[:-3].split("/")[1:]:
            if module in sys.stdlib_module_names or module in shadowed:
                return None, "a module that shadows %s" % module
    users = uses.users(path)
    if not users:
        if path.startswith("tools/"):
            return users, "a tool that no case runs"
        return None, "no case names it"
    if base_src is None or not (path.startswith("adapters/") and path.endswith(".py")):
        return users, "every case that uses it"
    try:
        appended, why = appended_names(base_src.decode("utf-8"), head_src.decode("utf-8"), name[:-3])
    except UnicodeDecodeError:
        return None, "not UTF-8"
    if appended is None:
        return users, "every case that uses it: %s" % why
    calls = {case: called for case, called in uses.only_calling(path).items() if case in users}
    unaffected = {case for case, called in calls.items() if called not in appended}
    return users - unaffected | ({min(unaffected)} if unaffected else set()), "%s, plus a canary case" % why


def select_changed(paths, cases_rel, head_dirs, base_dirs, defects=None, adapters=None, stamps=None, step_cases=None,
                   known=(), helper_folders=("adapters/",)):
    """The cases `both` must run for a change to `paths` (repository-relative):
    (every, reasons, ids). `every` is True when a path the live Python side or the
    harness reads changed; otherwise `ids` are the cases whose directory holds a
    changed file (case.json, expected/, expected-rust/, input/, anything) and the
    cases a changed defects.toml entry lists, that still exist at the head.
    `defects` is (base register, head register), each merged (`_register_at`), when a
    file of the register (`defects/`, or the old `defects.toml`) changed;
    `stamps` contains case ids whose recording entries or source changed;
    `adapters` maps a changed adapters/ path to (cases, why) from
    `adapter_selection`; a path it lacks, or maps to (None, why), affects every case.
    `step_cases` is the set of ids of the cases whose Python argv names the reference steps
    (`_step_cases_at`): a path under `tools/steps/` selects them, and every case when it is None.
    `known` names the other components' folders (`components.known_at`): a path inside one selects
    nothing, any other path under components/ every case.
    `helper_folders` are the folders whose files `adapters` speaks for."""
    harness = cases_rel.rsplit("/", 1)[0] + "/" if "/" in cases_rel else ""
    defects_rel, defects_dir, register_done = harness + "defects.toml", harness + "defects/", False
    adapters = adapters or {}
    every, ids, from_defects, by_entry, from_adapters = [], set(), set(), [], {}
    from_steps = []
    case_of = {d: d.rsplit("/", 1)[-1] for d in head_dirs}
    from_stamps = set()
    helpers = tuple(harness + folder for folder in helper_folders)
    for path in paths:
        if any(path.startswith(k) if k.endswith("/") else path == k for k in EVERY_CASE_INPUTS):
            every.append(path)
            continue
        if path.startswith(cases_rel + "/"):
            parent = _case_directory(path, cases_rel, head_dirs, base_dirs)
            if parent in head_dirs:
                ids.add(case_of[parent])
            elif parent == cases_rel:
                every.append(path)  # not a case's file: a helper the cases share (_sio/), .gitignore
            # else: a file of a case the change deletes: nothing to run
            if path in adapters:  # other cases read it too
                if adapters[path][0] is None:
                    every.append("%s (%s)" % (path, adapters[path][1]))
                else:
                    from_adapters[path] = (adapters[path][0] & set(case_of.values()), adapters[path][1])
            continue
        if harness and path.startswith(harness + components.FOLDER + "/"):
            if components.path_owner(path, known, harness) is None:
                every.append(path)
            continue
        if path == defects_rel or (path.startswith(defects_dir) and path.endswith(".toml")
                                   and "/" not in path[len(defects_dir):]):
            changed = _changed_defect_cases(*defects) if defects and None not in defects else None
            if changed is None:
                every.append(path)
            elif not register_done:
                from_defects |= changed[0] & set(case_of.values())
                by_entry.extend(changed[1])
                register_done = True
            continue
        if path.startswith(helpers) and (adapters.get(path) or (None,))[0] is not None:
            from_adapters[path] = (adapters[path][0] & set(case_of.values()), adapters[path][1])
            continue
        if path.startswith(helpers):
            every.append("%s (%s)" % (path, (adapters.get(path) or (None, "unknown"))[1]))
            continue
        if path == harness + "recording-env.json" and stamps is not None:
            from_stamps = stamps & set(case_of.values())
            continue
        if harness and path.startswith(harness):
            rest = path[len(harness):]
            if rest.startswith(STEP_TOOLS):
                if step_cases is None:
                    every.append(path)
                else:
                    from_steps.append(path)
                continue
            if not (rest in HARNESS_INERT or any(rest.startswith(k) for k in HARNESS_INERT if k.endswith("/"))
                    or HARNESS_INERT_RX.fullmatch(rest)):
                every.append(path)  # parity.py, adapters/, fixtures/, anything new
    if every:
        return True, ["%s changes what every case runs" % p for p in every], sorted(case_of.values())
    reasons = ["%d case(s) whose own files changed" % len(ids)]
    if from_stamps:
        reasons.append("%d case(s) with changed recording stamps" % len(from_stamps))
    if by_entry:
        reasons.append("%d case(s) listed by the changed defect register entries %s" % (
            len(from_defects), ", ".join(map(str, by_entry))))
    for path, (chosen, why) in sorted(from_adapters.items()):
        reasons.append("%d %scase(s) for %s (%s)" % (
            len(chosen), "function " if helper_folders == ("adapters/",) else "", path, why))
    if from_steps:
        reasons.append("%d step case(s) run the reference steps changed in %s" % (
            len(step_cases & set(case_of.values())), ", ".join(from_steps)))
    return False, reasons, sorted(ids | from_stamps | from_defects
                                  | set().union(set(), *(c for c, _ in from_adapters.values()))
                                  | (step_cases & set(case_of.values()) if from_steps else set()))


def _case_diff(target, base, head):
    """Locate the cases directory and read both sides of any renamed paths."""
    target = Path(target).resolve()
    if not target.is_dir():
        raise HarnessError("no such directory: %s" % target)
    repo = Path(_git_out(target, "rev-parse", "--show-toplevel").decode("utf-8").strip()).resolve()
    cases_rel = target.relative_to(repo).as_posix()
    if cases_rel == ".":
        raise HarnessError("%s is the repository root, not a directory of cases" % target)
    paths = [p for p in _git_out(repo, "diff", "-z", "--name-only", "--no-renames", base, head)
             .decode("utf-8", "surrogateescape").split("\0") if p]
    return repo, cases_rel, paths


def changed_own_cases(target, cases, base, head):
    """Select discovered cases with a changed path inside their own directory."""
    repo, cases_rel, paths = _case_diff(target, base, head)
    case_of = {case.dir.relative_to(repo).as_posix(): case.id for case in cases}
    selected = set()
    for path in paths:
        if path.startswith(cases_rel + "/"):
            parent = path
            while parent != cases_rel:
                parent = parent.rsplit("/", 1)[0]
                if parent in case_of:
                    selected.add(case_of[parent])
    return selected


def _changed_stamps_at(repo, base, head, harness, paths):
    """The cases whose recording stamps differ between two revisions; None when the manifest
    beside the cases did not change, or cannot be read."""
    manifest = harness + "recording-env.json"
    if manifest not in paths:
        return None
    from recordings import changed_stamps

    return changed_stamps(_text_at(repo, base, manifest), _text_at(repo, head, manifest))


def _same_but_shards(base, head):
    """Whether two texts of a component.json differ in nothing but the number of shards."""
    try:
        sides = [json.loads(text) for text in (base, head)]
    except (TypeError, ValueError):
        return False
    if not all(isinstance(side, dict) and type(side.get("shards")) is int for side in sides):
        return False
    return {**sides[0], "shards": 0} == {**sides[1], "shards": 0}


def _bytes_at(repo, rev, path):
    return _git_out(repo, "show", "%s:%s" % (rev, path)) if _exists_at(repo, rev, path) else None


def _helper_selections(repo, base, head, component, harness, paths, base_dirs):
    """{path: (cases, why)} for `select_component_changed`: every changed helper of the component,
    and every changed case file that a helper may read for another case."""
    changed = [p for p in paths if p.startswith(tuple(harness + f for f in component_uses.FOLDERS))]
    of_cases = [p for p in paths if p.startswith(harness + "cases/")]
    if not changed and not of_cases:
        return {}
    if harness + "oracle.json" in paths:
        return {}  # every case runs, and the pin at the head may not be the one on this machine
    try:
        uses = component_uses.read(repo, head, harness, {d.rsplit("/", 1)[-1] for d in base_dirs})
    except component_uses.Unreadable as exc:
        return {p: (None, str(exc)) for p in changed + of_cases}
    chosen = {}
    if changed:
        modules = any(p.endswith(".py") and not p.startswith(harness + "tools/") for p in changed)
        shadowed = {entry.name.split(".")[0] for entry in python_tree(component).iterdir()} if modules else ()
        for p in changed:
            chosen[p] = helper_selection(p[len(harness):], _bytes_at(repo, base, p), _bytes_at(repo, head, p),
                                         uses, shadowed)
    readers = {}
    for p in of_cases:
        for part in p[len(harness + "cases/"):].split("/")[:-1]:
            if part not in readers:
                readers[part] = uses.readers(part)
            if readers[part]:
                chosen[p] = (readers[part], "a helper names the case %s" % part)
    return chosen


def changed_cases(target, base, head):
    """(every, reasons, ids, corpus size): `select_changed` for the change from the
    revision `base` to `head` of the git work tree holding the cases directory
    `target`. Git inputs come from those revisions. Adapter shadowing checks
    use the configured Python oracle."""
    component = owner(Path(target).resolve())
    repo, cases_rel, paths = _case_diff(target, base, head)
    head_dirs = _case_dirs_at(repo, head, cases_rel)
    base_dirs = _case_dirs_at(repo, base, cases_rel)
    harness = cases_rel.rsplit("/", 1)[0] + "/" if "/" in cases_rel else ""
    shared = harness if component.is_workflow else harness[:-1].rsplit("/", 2)[0] + "/"
    known = set()
    if shared and any(p.startswith(shared + components.FOLDER + "/") for p in paths):
        try:
            known = components.known_at(repo, (base, head), shared)
        except ValueError as exc:
            raise HarnessError(str(exc)) from exc
    defects = None
    if any(p == harness + "defects.toml" or p.startswith(harness + "defects/") for p in paths):
        defects = (_register_at(repo, base, harness), _register_at(repo, head, harness))
    if not component.is_workflow:
        spec, inert = harness + components.SPEC, ()
        if spec in paths and _same_but_shards(_text_at(repo, base, spec), _text_at(repo, head, spec)):
            inert = (spec,)
        every, reasons, ids = select_component_changed(
            paths, cases_rel, head_dirs, base_dirs, _changed_stamps_at(repo, base, head, harness, paths), known,
            None if any(p.startswith(harness + "defects/") and not _exists_at(repo, head, p) for p in paths)
            else defects, _helper_selections(repo, base, head, component, harness, paths, base_dirs), inert)
        return every, reasons, ids, len(head_dirs)
    adapters, changed_adapters = {}, [p for p in paths if p.startswith(harness + "adapters/")]
    if changed_adapters and "rust/parity/oracle.json" not in paths:
        modules = _wrapper_modules_at(repo, head, head_dirs)
        script_names = {p.name.split(".")[0] for p in python_scripts().iterdir()}
        listed = _git_out(repo, "ls-tree", "-z", "--name-only", head, "--", harness + "adapters/")
        imports = adapter_imports({
            Path(p).name[:-3]: _text_at(repo, head, p)
            for p in listed.decode("utf-8", "surrogateescape").split("\0")
            if p.endswith(".py") and Path(p).name != "py_call.py"})
        slices_at = {rev: {Path(p).name[:-3] for p in _git_out(
            repo, "ls-tree", "-z", "--name-only", rev, "--", harness + "adapters/wrappers/").decode(
            "utf-8", "surrogateescape").split("\0") if p.endswith(".py")} for rev in (base, head)}
        imported = set()
        for p in _git_out(repo, "ls-tree", "-r", "-z", "--name-only", base, "--", harness + "adapters/").decode(
                "utf-8", "surrogateescape").split("\0"):
            if p.endswith(".py") and Path(p).name != "py_call.py":
                imported |= imported_modules(_text_at(repo, base, p) or "")
        for p in changed_adapters:
            rest = p[len(harness + "adapters/"):]
            base_src, head_src = _text_at(repo, base, p), _text_at(repo, head, p)
            slice_file = _SLICE_FILE_RX.fullmatch(rest)
            if slice_file:
                adapters[p] = wrapper_selection(slice_file.group(1), base_src, head_src, modules, imported)
                continue
            if rest == REGISTRY + ".py" and base_src is not None and head_src is not None:
                registered = registry_selection(base_src, head_src, slices_at[base], slices_at[head])
                if registered is not None:
                    adapters[p] = registered
                    continue
            adapters[p] = adapter_selection(rest, base_src, head_src, modules, script_names, imports)
    stamps = _changed_stamps_at(repo, base, head, harness, paths)
    step_cases = _step_cases_at(repo, head, head_dirs) if any(
        p.startswith(harness + STEP_TOOLS) for p in paths) else None
    every, reasons, ids = select_changed(paths, cases_rel, head_dirs, base_dirs, defects, adapters, stamps,
                                         step_cases, known)
    return every, reasons, ids, len(head_dirs)


def cmd_changed(args):
    """Write the ids of the cases `both` must run for the change BASE..HEAD to
    --out, one per line, and print `all` or `changed`; the reasons go to stderr."""
    every, reasons, ids, total = changed_cases(args.target if args.target is not None else CASES_DIR,
                                               args.base, args.head)
    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text("".join(i + "\n" for i in ids), "utf-8")
    shown = reasons[:10] + (["... %d more" % (len(reasons) - 10)] if len(reasons) > 10 else [])
    print("changed %s..%s: `both` runs %s%s" % (
        args.base, args.head,
        ("every case (%d)" % len(ids)) if every else ("%d of %d case(s)" % (len(ids), total)),
        "".join("\n  " + r for r in shown)), file=sys.stderr)
    print("all" if every else "changed")
    return 0


def read_cases_from(path):
    """The case ids listed in FILE, one per line (blank lines ignored)."""
    try:
        text = Path(path).read_text("utf-8")
    except OSError as exc:
        raise HarnessError("--cases-from %s: %s" % (path, exc))
    return {line.strip() for line in text.splitlines() if line.strip()}


def select_listed(cases, listed, path, target):
    """The cases whose id is listed; a listed id that is not a case is an error."""
    unknown = sorted(listed - {c.id for c in cases})
    if unknown:
        raise HarnessError("--cases-from %s: %d id(s) are not cases of %s: %s%s" % (
            path, len(unknown), target, ", ".join(unknown[:10]), ", ..." if len(unknown) > 10 else ""))
    return [c for c in cases if c.id in listed]


def _counts(items):
    out = {}
    for x in items:
        out[x] = out.get(x, 0) + 1
    return out


def main(argv=None):
    ap = argparse.ArgumentParser(prog="parity.py", description=__doc__.split("\n")[0])
    sub = ap.add_subparsers(dest="command", required=True)
    lp = sub.add_parser("list")
    lp.add_argument("target", nargs="?", help="a directory of cases (default: cases/)")
    lp.add_argument("--names", action="store_true", help="print only the case ids, sorted")
    lp.add_argument("--shard", type=parse_shard, metavar="I/N", help=SHARD_HELP)
    for name in COMMANDS:
        p = sub.add_parser(name)
        p.add_argument("target")
        p.add_argument("--shard", type=parse_shard, metavar="I/N", help=SHARD_HELP)
        p.add_argument("--jobs", type=positive_int, default=1, metavar="P", help="run P cases at once")
        p.add_argument("--report", metavar="FILE", help="write the cases run and their statuses as JSON")
        p.add_argument("--require-rust", action="store_true",
                       help='a SKIP of a case with a Rust command is an ERROR (only "rust": null may SKIP)')
        p.add_argument("--cases-from", metavar="FILE",
                       help="run only the cases of the target listed in FILE, one id per line "
                            "(before --shard; an id that is not a case is an error)")
    sub.add_parser("scrub-meta").add_argument("target")
    bp = sub.add_parser("binaries")
    bp.add_argument("target", nargs="?", help="a directory of cases (default: cases/)")
    cp = sub.add_parser("coverage")
    cp.add_argument("reports", help="a directory of --report files")
    cp.add_argument("target", nargs="?", help="the directory of cases they must cover (default: cases/)")
    cp.add_argument("--commands", default="both,check", help="comma-separated commands to check")
    cp.add_argument("--cases-from", metavar="FILE",
                    help="the cases the reports must cover are those listed in FILE, not every case")
    gp = sub.add_parser("changed")
    gp.add_argument("base", help="the base revision (on a pull request's merge ref, HEAD^1)")
    gp.add_argument("head", help="the head revision")
    gp.add_argument("target", nargs="?", help="the directory of cases, in a git work tree (default: cases/)")
    gp.add_argument("--out", required=True, metavar="FILE", help="where to write the selected case ids")
    args = ap.parse_args(argv)
    if args.command == "scrub-meta":
        print("scrubbed %d meta.json file(s)" % cmd_scrub_meta(args.target))
        return 0
    if args.command in ("list", "binaries", "coverage", "changed"):
        try:
            return {"list": cmd_list, "binaries": cmd_binaries, "coverage": cmd_coverage,
                    "changed": cmd_changed}[args.command](args)
        except HarnessError as exc:
            print("ERROR: %s" % exc, file=sys.stderr)
            return 2
    try:
        if args.command in ("record", "record-rust") and oracle.python_tree_mode() == "repo":
            installed = oracle.scripts_digest(oracle.REPO / "scripts", ignore_bytecode=True)
            pinned = oracle.load_pin().scripts_sha256
            if installed != pinned:
                raise HarnessError(f"installed scripts SHA-256 {installed} differs from pinned {pinned}; "
                                   "recordings must come from the pinned oracle")
        cases = discover(args.target)
        component = cases[0].component if cases else components.workflow()
        if args.cases_from is not None:
            cases = select_listed(cases, read_cases_from(args.cases_from), args.cases_from, args.target)
            print("--cases-from %s: %d case(s)" % (args.cases_from, len(cases)))
        cases = select_shard(cases, args.shard)
        if args.command in ("both", "record") or (args.command == "check" and any(c.divergence for c in cases)):
            python_tree(component)
    except (HarnessError, OSError, ValueError) as exc:
        print("ERROR: %s" % exc, file=sys.stderr)
        return 2
    metadata = {"component": component.name}
    if args.command == "both" and args.report:
        metadata["fingerprint"] = fingerprint.probe(component=component)
        metadata["live"] = dict.fromkeys((case.id for case in cases), "forced-full")
    return run_suite(args.command, args.target, cases, args.shard, args.jobs, args.require_rust,
                     args.report, metadata)


def run_suite(command, target, cases, shard, jobs, require_rust, report, metadata, *, proof=False):
    if not proof and os.environ.get("PARITY_BYTECODE") == "1":
        from recordings import require_bytecode_proof

        try:
            require_bytecode_proof()
        except (OSError, ValueError, TypeError, subprocess.SubprocessError) as exc:
            print(f"ERROR: {exc}", file=sys.stderr)
            return 2
    started = time.monotonic()
    bad, counts, norms, rows = False, {}, {}, []
    if proof:
        metadata = {**metadata, "outputs": {}}
    if shard:
        print("shard %d/%d: %d case(s)" % (shard + (len(cases),)))
    for case, (status, detail, used, seconds, evidence) in run_cases(command, cases, jobs, proof):
        if proof:
            metadata["outputs"][case.id] = evidence
        if require_rust and status == "SKIP" and rust_argv(case) is not None:
            status, detail = "ERROR", ("SKIP (%s) of a case with a Rust command: with --require-rust only a "
                                       'case with "rust": null may SKIP' % detail)
        rows.append([case.id, status, round(seconds, 3)])
        counts[status] = counts.get(status, 0) + 1
        for k, v in used.items():
            norms[k] = norms.get(k, 0) + v
        if used:
            detail = (detail + "\n" if detail else "") + "normalizers: " + ", ".join(
                "%s=%d" % kv for kv in sorted(used.items()))
        reason = metadata.get("live", {}).get(case.id)
        suffix = f" [live: {reason}]" if reason else ""
        print("%-8s %s%s%s" % (status, case.id, suffix, (": " + detail) if detail else ""))
        bad |= status in ("FAIL", "ERROR")
    print("summary: " + ", ".join("%d %s" % (v, k) for k, v in sorted(counts.items())))
    if counts.get("DIVERGED"):
        print("diverged: %d case(s) differ from Python on purpose (a divergence is never a pass)" % counts["DIVERGED"])
    if norms:
        print("normalizer uses: " + ", ".join("%s=%d" % kv for kv in sorted(norms.items())))
    code = 1 if bad else 0
    if report:
        write_report(report, command, target, shard, rows, counts, code,
                     time.monotonic() - started, metadata)
    return code


if __name__ == "__main__":
    sys.exit(main())
