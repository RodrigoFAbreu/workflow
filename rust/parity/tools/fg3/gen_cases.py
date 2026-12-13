#!/usr/bin/env python3
"""Writes the `fg3-*` CLI cases of slice FG3 (`workflow fingerprint`, the `__main__` of
`workflow_fingerprint.py`) into rust/parity/cases/, replacing earlier ones; `parity.py record`
writes `expected/` (`env -u TMPDIR`).

Each case runs the frozen script and the binary the same way, through one `sh -c` prelude:

- a `git` wrapper first on `PATH` (written into the run's own `$HOME/bin`) answers
  `git rev-parse --show-toplevel` with `/parity/worktree` when it runs at the repository's top
  level and passes every other call to the real git. The command line itself asks from `w/`, a
  directory below the top level, so it finds the real repository; the writers' and the
  inspection's `current_worktree_root_and_head` ask from the top level and record the fixed root.
  `worktree_root:` is hashed into `bundle_id`, and the two sides run in different temporary
  directories, so without it no written manifest could match;
- `cd w` (made by the prelude), then the command.

The Python side runs the oracle's `scripts/workflow_fingerprint.py` as `__main__` with
`sys.argv[0]` set to the prog the Rust side prints (`workflow fingerprint` called directly, or the
script's path for the launcher form, where the Rust side is exec'd with that `argv[0]`). An
exception escaping `__main__` is written as the traceback's header and last line (the frames name
machine paths), as the Rust side writes it; the cases still declare `py-runtime-exception`.

The bundles the finalize and inspection cases start from are made by the frozen script itself on a
scratch build of the fixture (the harness's `parse_repo`/`build_repo`, the same environment), so
their ids and `MANIFEST.md` bytes hold in every run. The frozen scripts come from the pinned oracle
(`rust/parity/oracle.py`), never from the checkout's `scripts/`.

Usage: gen_cases.py SCRATCH"""
import base64
import gzip
import io
import itertools
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile

HERE = pathlib.Path(__file__).resolve()
WT = HERE.parents[4]
PARITY = WT / "rust/parity"
CASES = PARITY / "cases"
sys.path.insert(0, str(PARITY))
sys.dont_write_bytecode = True
import oracle  # noqa: E402
import parity as harness  # noqa: E402

FROZEN = pathlib.Path(oracle.frozen_scripts())
WRITTEN = {}
SCRATCH = None

# ---------------------------------------------------------------------------------------------
# The run forms
# ---------------------------------------------------------------------------------------------

PRELUDE = r"""g=$(command -v git) || exit 97
mkdir -p "$HOME/bin" && cat > "$HOME/bin/git" <<EOF
#!/bin/sh
if [ "\$#" = 2 ] && [ "\$1" = rev-parse ] && [ "\$2" = --show-toplevel ]; then
  top=\$("$g" rev-parse --show-toplevel) || exit \$?
  if [ "\$(pwd -P)" = "\$top" ]; then echo /parity/worktree; else printf '%s\n' "\$top"; fi
  exit 0
fi
exec "$g" "\$@"
EOF
chmod +x "$HOME/bin/git" && PATH="$HOME/bin:$PATH" && export PATH && mkdir -p w && cd w || exit 97
"""
GONE = 'mkdir gone && cd gone && rmdir ../gone || exit 97\n'
# Run the command, then give a withdrawn generation (`current.rejected-<uuid4 hex>`) a fixed name
# on both sides: the quarantine name is random (`uuid.uuid4().hex`).
RUN = r""""$@"
s=$?
for d in ../.ai-review/*/current.rejected-*; do
  [ -e "$d" ] || continue
  h=${d##*-}
  case "$h" in *[!0-9a-f]*) continue;; esac
  [ "${#h}" = 32 ] && mv "$d" "${d%-*}-00000000000000000000000000000000"
done
exit $s
"""

# The frozen script as `__main__`, `sys.argv[0]` the first argument, an escaping exception
# written as the traceback's header and last line.
RUNNER = (
    "import os, sys, traceback\n"
    "import __main__\n"
    "argv0, script = sys.argv[1], sys.argv[2]\n"
    "sys.argv = [argv0] + sys.argv[3:]\n"
    "sys.path.insert(0, os.path.dirname(script))\n"
    "__main__.__file__ = script\n"
    "with open(script, 'rb') as f:\n"
    "    code = compile(f.read(), script, 'exec')\n"
    "try:\n"
    "    exec(code, __main__.__dict__)\n"
    "except Exception as exc:\n"
    "    sys.stdout.flush()\n"
    "    sys.stderr.write('Traceback (most recent call last):\\n' + traceback.format_exception_only(exc)[-1])\n"
    "    sys.exit(1)\n"
)
LAUNCHER = "import os, sys\nos.execv(sys.argv[1], [sys.argv[2], sys.argv[3]] + sys.argv[4:])\n"
SCRIPT = "{WF}/scripts/workflow_fingerprint.py"
LAUNCHER_ARGV0 = "scripts/workflow_fingerprint.py"
TB = [{"name": "py-runtime-exception", "where": "stderr"}]
TB_NOTE = ("an exception escaping __main__: its traceback's frames name machine paths, so the "
           "Python side's runner prints the header and the last line, as the Rust side does")


def argvs(args, form="direct", env=None, gone=False):
    """The two argv lists: `form` is `direct` (prog `workflow fingerprint`) or `launcher`
    (prog `workflow_fingerprint.py`); `env` is exported by the prelude (COLUMNS, colour)."""
    pre = PRELUDE + "".join("export %s=%s\n" % (k, v) for k, v in (env or {}).items())
    if gone:
        pre += GONE + 'exec "$@"\n'
    else:
        pre += RUN
    argv0 = "workflow fingerprint" if form == "direct" else LAUNCHER_ARGV0
    py = ["sh", "-c", pre, "sh", "{PYTHON}", "-P", "-c", RUNNER, argv0, SCRIPT] + list(args)
    if form == "direct":
        rs = ["sh", "-c", pre, "sh", "{RUST_TARGET}/workflow", "fingerprint"] + list(args)
    else:
        rs = ["sh", "-c", pre, "sh", "{PYTHON}", "-c", LAUNCHER, "{RUST_TARGET}/workflow",
              LAUNCHER_ARGV0, "fingerprint"] + list(args)
    return {"python": py, "rust": rs}


def add(label, args, desc, repo=None, form="direct", env=None, gone=False, normalize=None,
        defect=None, chmod=None):
    """A case; its normalizers are decided by `finish` from a scratch run of the Python side
    (`normalize` is ignored: a declared normalizer that matches nothing is an error)."""
    cid = "fg3-" + label
    assert cid not in WRITTEN, cid
    assert all((c.isascii() and (c.islower() or c.isdigit())) or c == "-" for c in label), cid
    case = {
        "id": cid, "kind": "cli", "description": desc,
        "argv": argvs(args, form, env, gone), "cwd_tree": False, "env": {},
        "normalize": [],
    }
    if repo is not None:
        case["repo"] = repo
    if chmod:
        case["chmod"] = chmod
    if defect:
        case["defect"] = defect
    WRITTEN[cid] = case
    return cid


# ---------------------------------------------------------------------------------------------
# The fixture (the shape of slice FG1's: one work item `wi` with a plan and an implementation)
# ---------------------------------------------------------------------------------------------

WI = "wi"
PLAN = "# Plan (Revision 3)\n\nbody\n"
REGISTRY = {"work_item_id": WI, "plan_revision": 3}
MAPPING = {"work_item_id": WI}
STATE_PATH = "docs/ai-workflow/WORKFLOW_STATE.json"
DECL_PATH = "docs/ai-workflow/registry/wi-artifacts.json"
TOKEN = "0123456789abcdef0123456789abcdef"
CUR = ".ai-review/wi/current"
ARC = ".ai-review/wi/review-bundle.tar.gz"
STG = ".ai-review/wi/current.staging-" + TOKEN
DUMMY = "f" * 64
TMP = [{"name": "tmp-paths", "where": "stdout:re:."}]


def jtext(v):
    return json.dumps(v, indent=2, ensure_ascii=False) + "\n"


def declaration():
    return {
        "work_item_id": WI, "schema_version": 2,
        "plan_stage": {
            "protected_paths": ["docs/plan.md", "docs/registry.json", "docs/mapping.json"],
            "excluded_paths": {STATE_PATH: "state", "docs/other.md": "other"},
            "excluded_prefixes": {"docs/ai-workflow/registry/": "declarations", ".ai-review/": "bundles",
                                  "src/": "product"},
        },
        "implementation_stage": {
            "protected_paths": {"src/a.py": "code"},
            "protected_prefixes": {"src/": "code"},
            "excluded_paths": {"docs/x.md": "doc"},
            "excluded_prefixes": {"docs/": "docs", ".ai-review/": "bundles"},
        },
    }


def entry(**over):
    e = {"work_item_id": WI, "work_item_type": "process", "plan_path": "docs/plan.md",
         "registry_path": "docs/registry.json", "mapping_path": "docs/mapping.json", "base_commit": "v0",
         "implementation_revision": 2, "reviewed_implementation_head": "a" * 40}
    for k, v in over.items():
        if v is Ellipsis:
            e.pop(k, None)
        else:
            e[k] = v
    return e


def state(active=WI, items=None, **entry_over):
    s = {"active_work_item_id": active, "work_items": items if items is not None else {WI: entry(**entry_over)}}
    if active is Ellipsis:
        del s["active_work_item_id"]
    return s


def b64(data):
    return {"base64": base64.b64encode(data).decode("ascii")}


def text_or_b64(files):
    out = {}
    for k, v in files.items():
        if isinstance(v, bytes):
            try:
                v = v.decode()
            except UnicodeDecodeError:
                v = b64(v)
        out[k] = v
    return out


def repo(untracked=None, state_doc=None, extra_c1=None, unstaged=None, deleted=None, drop_c1=()):
    c1 = {
        "docs/plan.md": PLAN, "docs/registry.json": jtext(REGISTRY), "docs/mapping.json": jtext(MAPPING),
        DECL_PATH: jtext(declaration()),
        STATE_PATH: state_doc if isinstance(state_doc, str) else jtext(state() if state_doc is None else state_doc),
    }
    c1.update(extra_c1 or {})
    for k in drop_c1:
        c1.pop(k)
    r = {
        "commits": [
            {"id": "c0", "files": {"README.md": "base\n", "src/app.txt": "app\n"}, "message": "c0\n", "tag": "v0"},
            {"id": "c1", "files": c1, "message": "c1\n"},
            {"id": "c2", "files": {"src/a.py": "print(1)\n"}, "message": "c2\n"},
        ],
        "checkout": "main",
    }
    if untracked:
        r["untracked"] = text_or_b64(untracked)
    if unstaged:
        r["unstaged"] = unstaged
    if deleted:
        r["deleted"] = deleted
    return r


def targz(files, root="current"):
    """A bundle archive as `tar -czf` writes one: GNU format, directories first, sorted, mtime 0."""
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode="w", format=tarfile.GNU_FORMAT) as tf:
        dirs = {root}
        for rel in sorted(files):
            parts = rel.split("/")[:-1]
            for i in range(len(parts)):
                dirs.add(root + "/" + "/".join(parts[:i + 1]))
        for d in sorted(dirs):
            info = tarfile.TarInfo(d)
            info.type, info.mode, info.mtime = tarfile.DIRTYPE, 0o755, 0
            tf.addfile(info)
        for rel in sorted(files):
            data = files[rel]
            info = tarfile.TarInfo(root + "/" + rel)
            info.size, info.mode, info.mtime = len(data), 0o644, 0
            tf.addfile(info, io.BytesIO(data))
    return gzip.compress(raw.getvalue(), mtime=0)


def under(prefix, files):
    return {prefix + "/" + k: v for k, v in files.items()}


# ---------------------------------------------------------------------------------------------
# The frozen script on a scratch build of a fixture
# ---------------------------------------------------------------------------------------------

def scratch_run(spec, args, python_argv=None, chmod=None):
    """Build `spec` in a scratch directory and run the frozen script there as a case would; the
    result's stdout, stderr, status, the files under `.ai-review/wi` and the fixture's SHAs (and
    the scratch root, `proc.root`)."""
    tmp = pathlib.Path(tempfile.mkdtemp(prefix="fg3-", dir=SCRATCH))
    try:
        home, cwd = tmp / "home", tmp / "cwd"
        home.mkdir()
        cwd.mkdir()
        (home / "empty-gitconfig").write_bytes(b"")
        case = type("C", (), {"env": {}})()
        env = harness.hermetic_env(case, home, {"GIT_CEILING_DIRECTORIES": str(tmp)})
        built = None
        if spec is not None:
            built = harness.build_repo("scratch", harness.parse_repo("scratch", spec), cwd, env)
        labels = harness.sha_labels(built) if built is not None else {}
        argv = []
        for a in (python_argv or argvs(args)["python"]):
            a = a.replace("{PYTHON}", sys.executable).replace("{WF}", str(FROZEN.parent))
            for label, sha in labels.items():
                a = a.replace("{{sha:%s}}" % label, sha)
            argv.append(a)
        for rel, mode in sorted((chmod or {}).items(), key=lambda kv: -kv[0].count("/")):
            os.chmod(cwd / rel, int(mode, 8))
        proc = subprocess.run([os.fsencode(a) for a in argv], cwd=cwd, env=env, capture_output=True)
        proc.root = str(tmp)
        tree = {}
        root = cwd / ".ai-review" / WI
        for dirpath, _dirs, names in os.walk(root):
            for n in names:
                full = pathlib.Path(dirpath) / n
                if os.access(full, os.R_OK):
                    tree[str(full.relative_to(root))] = full.read_bytes()
        return proc, tree, labels
    finally:
        for dirpath, dirs, _names in os.walk(tmp):
            for d in dirs:
                os.chmod(os.path.join(dirpath, d), 0o700)
        for dirpath, _dirs, names in os.walk(tmp):
            for n in names:
                full_path = os.path.join(dirpath, n)
                if not os.path.islink(full_path):
                    os.chmod(full_path, 0o600)
        shutil.rmtree(tmp)


FACTS = {}


def facts():
    """HEAD and the plan-stage review_content_id of the base fixture."""
    if not FACTS:
        proc, _tree, shas = scratch_run(repo(), [])
        assert proc.returncode == 0, proc.stderr
        FACTS["head"] = shas["HEAD"]
        FACTS["plan_id"] = re.search(rb"^review_content_id: ([0-9a-f]{64})$", proc.stdout, re.M).group(1).decode()
    return FACTS


def plan_inputs(rcid=None):
    f = facts()
    return {
        "REVIEW_REQUEST.md": "# Review request\n\nreview_content_id: %s\n" % (rcid or f["plan_id"]),
        "PLAN.md": PLAN,
        "DIFF.patch": "diff --git a/docs/plan.md b/docs/plan.md\n",
        "TEST_RESULTS.md": "stage: plan (revision 3)\nhead: %s\n" % f["head"],
    }


def impl_inputs(rcid):
    return {
        "REVIEW_REQUEST.md": "# Review request\n\nreview_content_id: %s\n" % rcid,
        "PLAN.md": PLAN,
        "DIFF.patch": "diff --git a/src/a.py b/src/a.py\n",
        "TEST_RESULTS.md": "all green\n",
        "IMPLEMENTATION_SUMMARY.md": "implementation_revision: 2\n",
    }


GENERATED = {}


def generated(stage):
    """The bundle (`current/`, MANIFEST.md included) the frozen writer makes for the base fixture."""
    if stage in GENERATED:
        return GENERATED[stage]
    if stage == "plan":
        inputs, args = plan_inputs(), ["--write-manifest", "--work-item-id", WI]
    else:
        args = ["--write-manifest", "--stage", "implementation", "v0", "--work-item-id", WI]
        proc, _t, _s = scratch_run(repo(untracked=under(CUR, impl_inputs(DUMMY))), args)
        m = re.search(rb"manifest computes '([0-9a-f]{64})'", proc.stderr)
        assert m, proc.stderr
        inputs = impl_inputs(m.group(1).decode())
    proc, tree, _s = scratch_run(repo(untracked=under(CUR, inputs)), args)
    assert proc.returncode == 0, (stage, proc.stderr)
    bundle = {k[len("current/"):]: v for k, v in tree.items() if k.startswith("current/")}
    GENERATED[stage] = bundle
    return bundle


def bundle_files(stage="plan", root=CUR, archive=ARC, change=None, archive_change=None, drop=()):
    """The generated bundle at `root` and its archive at `archive` (None: no archive)."""
    bundle = dict(generated(stage))
    for k in drop:
        bundle.pop(k)
    files = dict(bundle)
    for k, v in (change or {}).items():
        if v is None:
            files.pop(k, None)
        else:
            files[k] = v.encode() if isinstance(v, str) else v
    out = under(root, files)
    if archive:
        arc = dict(bundle)
        for k, v in (archive_change or {}).items():
            arc[k] = v.encode()
        out[archive] = targz(arc)
    return out


def full(**kw):
    """The base fixture with the generated plan bundle and its archive."""
    return repo(untracked=bundle_files(**kw))


# ---------------------------------------------------------------------------------------------
# The cases
# ---------------------------------------------------------------------------------------------

def parse_cases():
    """The parser: help, usage errors, abbreviations, `--`, outside a repository."""
    for label, args in [("help", ["-h"]), ("help-long", ["--help"]), ("help-abbrev", ["--he"]),
                        ("help-after-bogus", ["--bogus", "-h"]), ("help-chained", ["-hx"]),
                        ("help-after-values", ["--stage", "plan", "base", "-h"]),
                        ("help-explicit", ["--help=x"]), ("help-then-bad-choice", ["-h", "--stage", "x"])]:
        add("parse-" + label, args, "the parser: " + " ".join(args))
    for width in ["1", "20", "40", "60", "79", "100", "200", "abc"]:
        add("parse-help-columns-" + width.lower(), ["-h"], "help with COLUMNS=" + width, env={"COLUMNS": width})
        add("parse-usage-columns-" + width.lower(), ["--bogus"], "a usage error with COLUMNS=" + width,
            env={"COLUMNS": width})
    for var in ["PYTHON_COLORS", "FORCE_COLOR"]:
        for width in ["40", "80"]:
            slug = var.lower().replace("_", "")
            add("parse-help-colour-%s-%s" % (slug, width), ["-h"], "help coloured by %s=1" % var,
                env={var: "1", "COLUMNS": width})
            add("parse-usage-colour-%s-%s" % (slug, width), ["--stage", "x"],
                "a usage error coloured by %s=1" % var, env={var: "1", "COLUMNS": width})
    add("parse-help-nocolour", ["-h"], "NO_COLOR beats FORCE_COLOR", env={"NO_COLOR": "1", "FORCE_COLOR": "1"})
    errors = [
        ("unknown-option", ["--bogus"]), ("unknown-short", ["-x"]), ("two-positionals", ["a", "b"]),
        ("three-positionals", ["a", "b", "c"]), ("stage-bad", ["--stage", "bogus"]),
        ("stage-prefix", ["--stage", "impl"]), ("stage-case", ["--stage", "Plan"]),
        ("stage-empty", ["--stage", ""]), ("stage-missing", ["--stage"]),
        ("generation-stage-bad", ["--generation-stage", "review"]),
        ("generation-stage-missing", ["--generation-stage"]),
        ("ambiguous-w", ["--w", "x"]), ("ambiguous-st", ["--st", "plan"]),
        ("ambiguous-sta", ["--sta", "plan"]), ("ambiguous-stag", ["--stag", "plan"]),
        ("ambiguous-r", ["--r"]), ("ambiguous-re", ["--re"]), ("ambiguous-d", ["--d"]),
        ("ambiguous-dash", ["--"]), ("ambiguous-empty-eq", ["--=x"]),
        ("finalize-none", ["--finalize-bundle"]), ("finalize-one", ["--finalize-bundle", "a"]),
        ("finalize-explicit", ["--finalize-bundle=a"]), ("finalize-explicit-two", ["--finalize-bundle=a", "b"]),
        ("finalize-dash", ["--finalize-bundle", "a", "--", "b"]),
        ("rebind-explicit", ["--rebind=x"]), ("rebind-explicit-empty", ["--rebind="]),
        ("write-explicit", ["--write-manifest=yes"]), ("derive-explicit", ["--derive-plan-stage-document=1"]),
        ("work-item-missing", ["--work-item-id"]), ("staging-missing", ["--staging-token"]),
        ("resolve-missing", ["--resolve-feedback-path"]), ("work-item-then-option", ["--work-item-id", "--rebind"]),
        ("negative-positional", ["-1"]), ("dash-positional", ["-"]), ("space-option", ["--bogus x"]),
        ("positional-after-dashes-twice", ["--", "a", "b"]), ("short-h-equals", ["-h=x"]),
        ("extra-after-finalize", ["--finalize-bundle", "a", "b", "c", "d"]),
    ]
    for label, args in errors:
        add("parse-" + label, args, "the parser: " + repr(args))
    for label, args in [("help", ["-h"]), ("usage", ["--stage", "bogus"]), ("ambiguous", ["--w"])]:
        add("launcher-" + label, args, "through the Python launcher (prog workflow_fingerprint.py): %r" % args,
            form="launcher")
    # Outside a repository: every path reaches `git rev-parse --show-toplevel` first.
    for label, args in [
        ("bare", []), ("base", ["v0"]), ("write", ["--write-manifest", "--work-item-id", WI]),
        ("write-no-id", ["--write-manifest"]), ("derive-no-id", ["--derive-plan-stage-document"]),
        ("finalize", ["--finalize-bundle", "d", "a"]), ("resolve", ["--resolve-feedback-path", WI]),
        ("abbreviations", ["--wri", "--wo", WI, "--reb", "--sta", "plan"]),
        ("dashes", ["--", "--write-manifest"]), ("launcher", ["--work-item-id", WI]),
    ]:
        add("norepo-" + label, args, "outside a repository: CalledProcessError (%r)" % args,
            form="launcher" if label == "launcher" else "direct")
    add("cwd-gone", [], "a removed working directory: git fails there", gone=True)
    add("cwd-gone-write", ["--write-manifest", "--work-item-id", WI], "a removed working directory, write path",
        gone=True)


def resolve_cases():
    add("resolve-scoped", ["--resolve-feedback-path", WI], "the feedback contract, nothing on disk",
        repo=repo())
    add("resolve-scoped-dir", ["--resolve-feedback-path", WI], "the feedback contract, a scoped feedback dir",
        repo=repo(untracked={".ai-review/wi/feedback/REVIEW_FEEDBACK.md": "x\n"}))
    add("resolve-legacy-flat", ["--resolve-feedback-path", WI], "the feedback contract, a legacy flat file",
        repo=repo(untracked={".ai-review/REVIEW_FEEDBACK.md": "x\n"}))
    add("resolve-legacy-scoped", ["--resolve-feedback-path", WI],
        "the feedback contract, a legacy scoped file", repo=repo(untracked={".ai-review/wi/REVIEW_FEEDBACK.md": "x\n"}))
    add("resolve-other-id", ["--resolve-feedback-path", "other"], "an id the state does not know", repo=repo())
    add("resolve-invalid-id", ["--resolve-feedback-path", "Bad Id"], "an invalid id", repo=repo())
    add("resolve-empty-id", ["--resolve-feedback-path="], "an empty id", repo=repo())
    add("resolve-unicode-id", ["--resolve-feedback-path", "caf\u00e9"], "a non-ASCII id", repo=repo())
    add("resolve-from-subdir-launcher", ["--resolve-feedback-path", WI], "through the launcher",
        repo=repo(), form="launcher")


def derive_cases():
    d = ["--derive-plan-stage-document"]
    add("derive-no-id", d, "--derive-plan-stage-document without --work-item-id", repo=repo())
    add("derive-empty-id", d + ["--work-item-id="], "an empty --work-item-id", repo=repo())
    keep = {CUR + "/REVIEW_REQUEST.md": "x\n"}
    add("derive-no-bundle-dir", d + ["--work-item-id", WI], "no bundle directory to write PLAN.md into",
        repo=repo())
    add("derive", d + ["--work-item-id", WI], "the pin and PLAN.md", repo=repo(untracked=keep))
    add("derive-launcher", d + ["--work-item-id", WI], "the pin and PLAN.md through the launcher",
        repo=repo(untracked=keep), form="launcher")
    add("derive-again", d + ["--work-item-id", WI], "a second run over an existing pin and PLAN.md",
        repo=repo(untracked={".ai-review/wi/.pin/docs/plan.md": "old\n", CUR + "/PLAN.md": "old\n",
                             ".ai-review/wi/.pin.tmp/x": "stale\n"}), normalize=TMP)
    add("derive-staged", d + ["--work-item-id", WI, "--staging-token", TOKEN], "into a staging generation",
        repo=repo(untracked={STG + "/current/REVIEW_REQUEST.md": "x\n"}))
    add("derive-staged-no-dir", d + ["--work-item-id", WI, "--staging-token", TOKEN],
        "into a staging generation that was never made", repo=repo())
    add("derive-staged-bad-token", d + ["--work-item-id", WI, "--staging-token", "xyz"], "an invalid token",
        repo=repo())
    add("derive-staged-empty-token", d + ["--work-item-id", WI, "--staging-token="], "an empty token", repo=repo())
    add("derive-unknown-item", d + ["--work-item-id", "other"], "an id the state does not know", repo=repo())
    add("derive-invalid-id", d + ["--work-item-id", "Bad"], "an invalid id", repo=repo())
    add("derive-no-state", d + ["--work-item-id", WI], "no state file", repo=repo(deleted=[STATE_PATH]))
    add("derive-absent-plan", d + ["--work-item-id", WI], "the plan document is absent",
        repo=repo(deleted=["docs/plan.md"]), normalize=TMP)
    add("derive-wins-over-finalize", d + ["--work-item-id", WI, "--finalize-bundle", "x", "y", "--write-manifest"],
        "derive runs before finalize and write", repo=repo(untracked=keep))
    add("derive-abbrev", ["--der", "--work", WI], "abbreviated options", repo=repo(untracked=keep))


def finalize_cases():
    fb = ["--finalize-bundle", "../" + CUR, "../" + ARC]
    add("finalize-ok", fb, "the closing check agrees: ok", repo=full())
    add("finalize-ok-id", fb + ["--work-item-id", WI], "ok, with the work item", repo=full())
    add("finalize-ok-empty-id", fb + ["--work-item-id="], "ok, an empty work item id", repo=full())
    add("finalize-no-archive", fb, "the archive is absent", repo=repo(untracked=bundle_files(archive=None)))
    add("finalize-archive-differs", fb + ["--work-item-id", WI], "the archive differs: withdrawn",
        repo=repo(untracked=bundle_files(archive_change={"DIFF.patch": "other\n"})), normalize=TMP)
    add("finalize-archive-differs-no-id", fb, "the archive differs, no work item",
        repo=repo(untracked=bundle_files(archive_change={"DIFF.patch": "other\n"})), normalize=TMP)
    add("finalize-bundle-changed", fb + ["--work-item-id", WI], "a bundle file changed after the manifest",
        repo=repo(untracked=bundle_files(change={"PLAN.md": "changed\n"})), normalize=TMP)
    add("finalize-no-bundle", fb + ["--work-item-id", WI], "no bundle directory", repo=repo())
    add("finalize-relative-to-cwd", ["--finalize-bundle", CUR, ARC], "paths resolve against the working "
        "directory (w/), not the repository root", repo=full())
    add("finalize-stage-impl", fb + ["--generation-stage", "implementation", "--work-item-id", WI],
        "an implementation bundle", repo=repo(untracked=bundle_files("implementation")), normalize=TMP)
    add("finalize-stage-impl-on-plan", fb + ["--generation-stage", "implementation", "--work-item-id", WI],
        "a plan bundle finalized as implementation", repo=full(), normalize=TMP)
    for st in ["post-fix", "functional-review"]:
        add("finalize-stage-" + st, fb + ["--generation-stage", st, "--work-item-id", WI],
            "generation stage " + st, repo=full(), normalize=TMP)
    add("finalize-marker-cleared", fb + ["--work-item-id", WI], "ok clears the REJECTED marker",
        repo=repo(untracked=dict(bundle_files(), **{".ai-review/wi/REJECTED": "x\n"})))
    add("finalize-pin-agrees", fb + ["--work-item-id", WI], "a pin that agrees with PLAN.md",
        repo=repo(untracked=dict(bundle_files(), **under(".ai-review/wi/.pin", {
            "docs/plan.md": PLAN, "docs/registry.json": jtext(REGISTRY), "docs/mapping.json": jtext(MAPPING)}))))
    # A pin that disagrees: the message names the closing check's own temporary directory
    # (`tempfile.TemporaryDirectory()`, a random name), so it has no CLI case; slice FG1's function
    # cases pin it with a fixed scratch root.
    add("finalize-invalid-id", fb + ["--work-item-id", "Bad"], "an invalid work item id", repo=full())
    # Staged.
    st = ["--finalize-bundle", "ignored", "ignored", "--staging-token", TOKEN]
    add("staged-no-id", st, "staged finalize without --work-item-id", repo=repo())
    add("staged-empty-id", st + ["--work-item-id="], "staged finalize with an empty id", repo=repo())
    add("staged-impl", st + ["--work-item-id", WI, "--generation-stage", "implementation"],
        "staged finalize of an implementation stage", repo=repo())
    add("staged-no-generation", st + ["--work-item-id", WI], "no staging generation: failed", repo=repo(),
        normalize=TMP)
    add("staged-bad-token", ["--finalize-bundle", "a", "b", "--staging-token", "nope", "--work-item-id", WI],
        "an invalid token", repo=repo())
    add("staged-ok", st + ["--work-item-id", WI], "a staging generation that agrees: promoted",
        repo=repo(untracked=bundle_files(root=STG + "/current", archive=STG + "/review-bundle.tar.gz")))
    add("staged-archive-differs", st + ["--work-item-id", WI], "a staging generation whose archive differs",
        repo=repo(untracked=bundle_files(root=STG + "/current", archive=STG + "/review-bundle.tar.gz",
                                         archive_change={"DIFF.patch": "x\n"})), normalize=TMP)


def write_cases():
    w = ["--write-manifest"]
    inputs = under(CUR, plan_inputs())
    add("write-no-id", w, "--write-manifest without --work-item-id", repo=repo())
    add("write-empty-id", w + ["--work-item-id="], "an empty --work-item-id", repo=repo())
    add("write-plan", w + ["--work-item-id", WI], "the plan-stage manifest", repo=repo(untracked=inputs),
        normalize=TMP)
    add("write-plan-base", w + ["--work-item-id", WI, "v0"], "the plan stage with the base given",
        repo=repo(untracked=inputs), normalize=TMP)
    add("write-plan-base-full", w + ["--work-item-id", WI, "{{sha:c0}}"], "the base as a full SHA",
        repo=repo(untracked=inputs), normalize=TMP)
    add("write-plan-base-empty", w + ["--work-item-id", WI, ""], "an empty base", repo=repo(untracked=inputs),
        normalize=TMP)
    add("write-plan-base-bad", w + ["--work-item-id", WI, "nosuch"], "a base that does not resolve",
        repo=repo(untracked=inputs), normalize=TMP)
    add("write-plan-over-existing", w + ["--work-item-id", WI], "over a manifest bound to the item",
        repo=full(), normalize=TMP)
    add("write-plan-rebind", w + ["--work-item-id", WI, "--rebind"], "--rebind over a bound manifest",
        repo=full(), normalize=TMP)
    unbound = generated("plan")["MANIFEST.md"].decode().replace("work_item_id: wi\n", "")
    add("write-plan-rebind-unbound", w + ["--work-item-id", WI, "--rebind"], "--rebind over an unbound manifest",
        repo=repo(untracked=bundle_files(change={"MANIFEST.md": unbound})), normalize=TMP)
    add("write-plan-unbound", w + ["--work-item-id", WI], "an unbound manifest without --rebind",
        repo=repo(untracked=bundle_files(change={"MANIFEST.md": unbound})), normalize=TMP)
    add("write-plan-missing-file", w + ["--work-item-id", WI], "a required generation file is missing",
        repo=repo(untracked=under(CUR, {k: v for k, v in plan_inputs().items() if k != "DIFF.patch"})),
        normalize=TMP)
    add("write-plan-wrong-rcid", w + ["--work-item-id", WI], "REVIEW_REQUEST.md states another id",
        repo=repo(untracked=under(CUR, plan_inputs(rcid=DUMMY))), normalize=TMP)
    add("write-plan-unknown-item", w + ["--work-item-id", "other"], "an id the state does not know",
        repo=repo(untracked=inputs), normalize=TMP)
    add("write-plan-invalid-id", w + ["--work-item-id", "Bad"], "an invalid id", repo=repo(untracked=inputs))
    add("write-plan-unclassified", w + ["--work-item-id", WI], "an unclassified change since the base",
        repo=repo(untracked=dict(inputs, **{"stray.txt": "x\n"})), normalize=TMP)
    add("write-staged", w + ["--work-item-id", WI, "--staging-token", TOKEN], "into a staging generation",
        repo=repo(untracked=dict(under(STG + "/current", plan_inputs()), **under(
            ".ai-review/wi/.pin.staging-" + TOKEN,
            {"docs/plan.md": PLAN, "docs/registry.json": jtext(REGISTRY), "docs/mapping.json": jtext(MAPPING)}))),
        normalize=TMP)
    add("write-staged-no-pin", w + ["--work-item-id", WI, "--staging-token", TOKEN],
        "into a staging generation without its pin", repo=repo(untracked=under(STG + "/current", plan_inputs())),
        normalize=TMP)
    add("write-staged-bad-token", w + ["--work-item-id", WI, "--staging-token", "x"], "an invalid token",
        repo=repo(untracked=inputs))
    add("write-impl-no-base", w + ["--work-item-id", WI, "--stage", "implementation"],
        "the implementation stage needs the base", repo=repo())
    add("write-impl-empty-base", w + ["--work-item-id", WI, "--stage", "implementation", ""],
        "an empty base is no base", repo=repo())
    impl = under(CUR, {k: v for k, v in generated("implementation").items() if k != "MANIFEST.md"})
    add("write-impl", w + ["--work-item-id", WI, "--stage", "implementation", "v0"],
        "the implementation-stage manifest", repo=repo(untracked=impl), normalize=TMP)
    add("write-impl-staging-ignored", w + ["--work-item-id", WI, "--stage=implementation", "v0",
                                          "--staging-token", TOKEN],
        "a staging token is ignored by the implementation stage", repo=repo(untracked=impl), normalize=TMP)
    add("write-impl-rebind", w + ["--work-item-id", WI, "--stage", "implementation", "v0", "--rebind"],
        "--rebind at the implementation stage", repo=repo(untracked=under(CUR, generated("implementation"))),
        normalize=TMP)
    add("write-impl-wrong-rcid", w + ["--work-item-id", WI, "--stage", "implementation", "v0"],
        "REVIEW_REQUEST.md states another id", repo=repo(untracked=under(CUR, impl_inputs(DUMMY))), normalize=TMP)
    add("write-impl-bad-base", w + ["--work-item-id", WI, "--stage", "implementation", "nosuch"],
        "a base that does not resolve", repo=repo(untracked=impl), normalize=TMP)
    add("write-launcher", w + ["--work-item-id", WI], "the plan-stage manifest through the launcher",
        repo=repo(untracked=inputs), form="launcher", normalize=TMP)


def inspect_cases():
    add("inspect-active", [], "the active item, no bundle", repo=repo())
    add("inspect-id", ["--work-item-id", WI], "the item given, no bundle", repo=repo())
    add("inspect-base", ["v0"], "the base given", repo=repo())
    add("inspect-base-sha", ["{{sha:c0}}"], "the base as a full SHA", repo=repo())
    add("inspect-base-bad", ["nosuch"], "a base that does not resolve", repo=repo())
    add("inspect-base-empty", [""], "an empty base", repo=repo())
    add("inspect-base-after-dashes", ["--", "v0"], "the base after --", repo=repo())
    add("inspect-no-active-key", [], "no active_work_item_id key", repo=repo(state_doc=state(active=Ellipsis)))
    add("inspect-active-null", [], "active_work_item_id null", repo=repo(state_doc=state(active=None)))
    add("inspect-active-int", [], "active_work_item_id 5", repo=repo(state_doc=state(active=5)))
    add("inspect-active-list", [], "active_work_item_id a list", repo=repo(state_doc=state(active=["wi"])))
    add("inspect-active-unknown", [], "active_work_item_id names no item", repo=repo(state_doc=state(active="zz")))
    add("inspect-active-invalid", [], "active_work_item_id invalid", repo=repo(state_doc=state(active="Bad Id")))
    add("inspect-state-not-json", [], "the state file is not JSON", repo=repo(state_doc="{nope\n"))
    add("inspect-state-list", [], "the state file is a list", repo=repo(state_doc="[]\n"))
    add("inspect-no-state", [], "no state file", repo=repo(deleted=[STATE_PATH]))
    add("inspect-empty-id", ["--work-item-id="], "an empty id", repo=repo())
    add("inspect-invalid-id", ["--work-item-id", "Bad"], "an invalid id", repo=repo())
    add("inspect-unclassified", [], "an unclassified change since the base",
        repo=repo(untracked={"stray.txt": "x\n"}))
    add("inspect-protected-changed", [], "a protected path changed in the worktree",
        repo=repo(unstaged={"docs/plan.md": PLAN + "more\n"}))
    add("inspect-bundle-matches", [], "a generated bundle: everything matches", repo=full())
    add("inspect-bundle-matches-id", ["--work-item-id", WI], "a generated bundle, the id given", repo=full())
    add("inspect-bundle-differs", [], "the protected content changed since the manifest",
        repo=repo(untracked=bundle_files(), unstaged={"docs/plan.md": PLAN + "more\n"}))
    add("inspect-bundle-file-changed", [], "a bundle file changed since the manifest",
        repo=repo(untracked=bundle_files(change={"DIFF.patch": "other\n"})))
    add("inspect-no-manifest", [], "a bundle directory without MANIFEST.md",
        repo=repo(untracked=bundle_files(drop=["MANIFEST.md"])))
    add("inspect-empty-bundle-dir", [], "an empty bundle directory (only a subdirectory)",
        repo=repo(untracked={CUR + "/sub/x.txt": "x\n"}))
    add("inspect-manifest-no-ids", [], "a MANIFEST.md with no identifiers",
        repo=repo(untracked=bundle_files(change={"MANIFEST.md": "# Manifest\n"})))
    man = generated("plan")["MANIFEST.md"].decode()
    add("inspect-meta-head-differs", [], "the recorded generation_head differs",
        repo=repo(untracked=bundle_files(change={"MANIFEST.md": re.sub(
            r"generation_head: [0-9a-f]{40}", "generation_head: " + "0" * 40, man)})))
    add("inspect-meta-root-differs", [], "the recorded worktree_root differs",
        repo=repo(untracked=bundle_files(change={"MANIFEST.md": man.replace("/parity/worktree", "/elsewhere")})))
    add("inspect-meta-root-only", [], "only worktree_root recorded",
        repo=repo(untracked=bundle_files(change={"MANIFEST.md": re.sub(
            r"generation_head: [0-9a-f]{40}\n", "", man)})))
    add("inspect-meta-head-only", [], "only generation_head recorded",
        repo=repo(untracked=bundle_files(change={"MANIFEST.md": re.sub(r"worktree_root: .*\n", "", man)})))
    add("inspect-bundle-extra-file", [], "a file added to the bundle after the manifest",
        repo=repo(untracked=dict(bundle_files(), **{CUR + "/extra.txt": "x\n"})))
    add("inspect-bundle-unreadable", [], "an unreadable bundle file: the exception after the first lines",
        repo=full(), chmod={CUR + "/DIFF.patch": "0o000"})
    add("inspect-manifest-unreadable", [], "an unreadable MANIFEST.md", repo=full(),
        chmod={CUR + "/MANIFEST.md": "0o000"})
    odd = declaration()
    odd["plan_stage"]["protected_paths"] = ["docs/plan.md", "docs/registry.json", "docs/mapping.json",
                                            "docs/q'1.md", 'docs/q"2.md', "docs/q'\"3.md", "docs/b\\4.md",
                                            "docs/t\t5.md", "docs/\x7f6.md", "docs/\u00a07.md",
                                            "docs/\u20288.md", "docs/\U0001f4c49.md", "docs/\u00e910.md"]
    add("inspect-protected-paths-repr", [], "protected paths with quotes, a backslash, controls and "
        "non-ASCII characters: the repr of each in the listing and the manifest",
        repo=repo(extra_c1=dict({DECL_PATH: jtext(odd)}, **{q: "x\n" for q in odd["plan_stage"]["protected_paths"][3:]})))
    add("inspect-launcher", [], "through the launcher", repo=full(), form="launcher")
    add("inspect-ignores-write-flags", ["--rebind", "--stage", "implementation", "--generation-stage", "post-fix"],
        "flags of the write and finalize paths alone change nothing", repo=full())


FLAGS = {
    "resolve": ["--resolve-feedback-path", WI],
    "derive": ["--derive-plan-stage-document"],
    "finalize": ["--finalize-bundle", "../" + CUR, "../" + ARC],
    "staging": ["--staging-token", TOKEN],
    "write": ["--write-manifest"],
    "id": ["--work-item-id", WI],
    "rebind": ["--rebind"],
    "impl": ["--stage", "implementation"],
    "genstage": ["--generation-stage", "post-fix"],
    "base": ["v0"],
}


def combination_cases():
    """Every flag alone and every pair, on the generated plan bundle: which path runs first."""
    names = list(FLAGS)
    for n in (1, 2):
        for combo in itertools.combinations(names, n):
            args = [a for name in combo for a in FLAGS[name]]
            add("combo-" + "-".join(combo), args, "flags " + " + ".join(combo) + " on the generated bundle",
                repo=full(), normalize=TMP)
    # Three-way precedence checks.
    for combo in [("resolve", "derive", "write"), ("derive", "finalize", "id"), ("finalize", "staging", "id"),
                  ("write", "id", "staging"), ("write", "id", "impl"), ("write", "id", "base"),
                  ("finalize", "id", "genstage"), ("write", "id", "rebind")]:
        args = [a for name in combo for a in FLAGS[name]]
        add("combo-" + "-".join(combo), args, "flags " + " + ".join(combo) + " on the generated bundle",
            repo=full(), normalize=TMP)


def abbreviation_cases():
    for label, args in [
        ("write", ["--write", "--work-item", WI]), ("write-short", ["--wr", "--wo", WI]),
        ("rebind", ["--reb"]), ("resolve", ["--res", WI]), ("derive", ["--de", "--work-item-id", WI]),
        ("finalize", ["--fin", "../" + CUR, "../" + ARC]), ("generation", ["--gen", "plan", "--fi", "../" + CUR,
                                                                         "../" + ARC]),
        ("stage-exact", ["--stage", "plan"]), ("staging", ["--stagi", TOKEN, "--fin", "x", "y", "--wo", WI]),
        ("equals", ["--work-item-id=" + WI, "--stage=plan"]), ("equals-abbrev", ["--wo=" + WI]),
        ("repeat-last-wins", ["--work-item-id", "zz", "--work-item-id", WI]),
        ("repeat-stage", ["--stage", "implementation", "--stage", "plan", "--write-manifest", "--work-item-id", WI]),
    ]:
        add("abbrev-" + label, args, "abbreviated or repeated options: %r" % args, repo=full(), normalize=TMP)


def nonutf8_cases():
    add("nonutf8-argv-direct-divergence", ["--work-item-id", "w\udcff"],
        "an argument that is not UTF-8 (byte 0xff), called directly: Python holds it surrogate-escaped, "
        "Rust refuses it with prog workflow fingerprint (DIV-NONUTF8-ARGV)", repo=repo(),
        defect="DIV-NONUTF8-ARGV")
    add("nonutf8-argv-launcher-divergence", ["--resolve-feedback-path", "w\udcff"],
        "an argument that is not UTF-8 through the launcher: Rust refuses it with prog "
        "workflow_fingerprint.py (DIV-NONUTF8-ARGV)", repo=repo(), form="launcher", defect="DIV-NONUTF8-ARGV")
    add("nonutf8-help-divergence", ["-h", "\udcff"],
        "help and an argument that is not UTF-8: Python prints the help, Rust refuses first (DIV-NONUTF8-ARGV)",
        defect="DIV-NONUTF8-ARGV")


def finish(case):
    """The normalizers a case needs, from one scratch run of its Python side: the traceback's class
    when an exception escapes, and the temporary root on stdout when a printed path names it."""
    proc, _tree, _labels = scratch_run(case.get("repo"), None, case["argv"]["python"], case.get("chmod"))
    if proc.stderr.startswith(b"Traceback (most recent call last):"):
        case["normalize"].append({"name": "py-runtime-exception", "where": "stderr"})
        case["runtime_exception_note"] = TB_NOTE
    if re.search(rb"rejected-[0-9a-f]{32}", proc.stdout):
        case["normalize"].append({"name": "uuid-hex", "where": "stdout:re:rejected-"})
    if proc.root.encode() in proc.stdout:
        case["normalize"].append({"name": "tmp-paths", "where": "stdout:re:."})


def main(argv):
    global SCRATCH
    if len(argv) != 1:
        print(__doc__, file=sys.stderr)
        return 2
    SCRATCH = pathlib.Path(argv[0]).resolve()
    SCRATCH.mkdir(parents=True, exist_ok=True)
    parse_cases()
    resolve_cases()
    derive_cases()
    finalize_cases()
    write_cases()
    inspect_cases()
    combination_cases()
    abbreviation_cases()
    nonutf8_cases()
    for cid, case in sorted(WRITTEN.items()):
        finish(case)
    bodies = {}
    for cid, case in sorted(WRITTEN.items()):
        try:
            body = json.dumps(case, indent=2, ensure_ascii=False).encode("utf-8")
        except UnicodeEncodeError:  # a lone surrogate (an argument that is not UTF-8) stays escaped
            body = json.dumps(case, indent=2).encode("ascii")
        bodies[cid] = body + b"\n"
    # A case whose case.json is unchanged keeps its recording; every other fg3 case is rewritten.
    for old in CASES.glob("fg3-*"):
        if old.name not in bodies or (old / "case.json").read_bytes() != bodies[old.name]:
            shutil.rmtree(old)
    for cid, body in bodies.items():
        d = CASES / cid
        if not d.exists():
            d.mkdir()
            (d / "case.json").write_bytes(body)
    print("%d cases" % len(WRITTEN))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
