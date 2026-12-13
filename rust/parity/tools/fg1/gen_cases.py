#!/usr/bin/env python3
"""Writes the `fg1-*` function cases of slice FG1 (the `MANIFEST.md` writers, the closing check,
the two finalizers and the consumed plan review content ids of `workflow_fingerprint.py`) into
CASESDIR: `case.json`, and `input/` for the cases that need no repository; `parity.py record`
writes `expected/`. Deterministic: the same inputs give byte-identical cases.

The bundles the closing-check and finalizer cases start from are made by the frozen Python itself
(the oracle): the generator builds the fixture repository in a scratch directory with the harness's
own builder and environment, computes the review content ids and `HEAD`, runs the plan-stage and
implementation-stage writers there through the slice's wrappers, and takes the written bundle and
a `tar -czf`-shaped archive of it (GNU format, mtime 0) into the cases. The scratch directory is
SCRATCH (default: a `fg1-gen` directory beside CASESDIR's parent; never `/tmp`).

Labels: `<function slug>-<what>`; a label names the branch or the value it drives.
Usage: gen_cases.py CASESDIR [SCRATCH]"""
import base64
import contextlib
import copy
import gzip
import io
import json
import os
import pathlib
import shutil
import sys
import tarfile
import tempfile

HERE = pathlib.Path(__file__).resolve()
REPO = HERE.parents[4]
sys.path.append(str(REPO / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
sys.path[:0] = [str(frozen_scripts()), str(REPO / "rust/parity/adapters"), str(REPO / "rust/parity")]
sys.dont_write_bytecode = True
import parity as harness  # noqa: E402

SHIM = ["{RUST_TARGET}/workflow-core-parity-shim"]
CASES = {}
SLUG = {
    "write_manifest_with_verified_identifiers": "wm",
    "write_manifest_with_verified_identifiers_for_work_item": "wfwi",
    "write_manifest_with_verified_identifiers_implementation_stage": "wmi",
    "write_manifest_with_verified_identifiers_implementation_stage_for_work_item": "wmifwi",
    "_closing_bundle_generation_check": "close",
    "finalize_bundle_generation": "fin",
    "finalize_staged_plan_bundle_generation": "staged",
    "_consumed_plan_review_content_ids_of": "consumed",
}
TMP_NORMALIZE = [{"name": "tmp-paths", "where": "stdout:re:."}]


def add(fn, label, args, kwargs=None, repo=None, files=None, chmod=None, normalize=None, defect=None):
    cid = "fg1-" + SLUG[fn] + "-" + label
    assert cid not in CASES, cid
    assert all((c.isascii() and (c.islower() or c.isdigit())) or c == "-" for c in label), cid
    case = {
        "id": cid, "kind": "function", "description": label,
        "function": {"python": "parity_wrappers.fg1_" + fn, "rust_op": "fg1." + fn, "rust_shim": SHIM},
        "args": list(args), "kwargs": kwargs or {}, "cwd_tree": files is not None, "env": {},
        "normalize": normalize or [],
    }
    if repo is not None:
        case["repo"] = repo
    if chmod:
        case["chmod"] = chmod
    if defect:
        case["defect"] = defect
    CASES[cid] = (case, files)
    return cid


# ---------------------------------------------------------------------------------------------
# The fixture
# ---------------------------------------------------------------------------------------------

WI = "wi"
PLAN = "# Plan (Revision 3)\n\nbody\n"
REGISTRY = {"work_item_id": WI, "plan_revision": 3}
MAPPING = {"work_item_id": WI}
STATE_PATH = "docs/ai-workflow/WORKFLOW_STATE.json"
DECL_PATH = "docs/ai-workflow/registry/wi-artifacts.json"
TOKEN = "0123456789abcdef0123456789abcdef"
HEX = "0123456789abcdef" * 4


def jtext(v):
    return json.dumps(v, indent=2, ensure_ascii=False) + "\n"


def declaration(**over):
    d = {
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
    for k, v in over.items():
        if v is None:
            d.pop(k, None)
        else:
            d[k] = v
    return d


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


def state(work_items=Ellipsis, active=WI, **entry_over):
    s = {"active_work_item_id": active,
         "work_items": {WI: entry(**entry_over)} if work_items is Ellipsis else work_items}
    if active is Ellipsis:
        del s["active_work_item_id"]
    return s


def repo(untracked=None, state_doc=None, decl=None, extra_c1=None, extra_c2=None, staged=None,
         unstaged=None, deleted=None, commits_after=None):
    c1 = {
        "docs/plan.md": PLAN, "docs/registry.json": jtext(REGISTRY), "docs/mapping.json": jtext(MAPPING),
        DECL_PATH: jtext(declaration() if decl is None else decl),
        STATE_PATH: jtext(state() if state_doc is None else state_doc) if not isinstance(state_doc, str)
        else state_doc,
    }
    c1.update(extra_c1 or {})
    c2 = {"src/a.py": "print(1)\n"}
    c2.update(extra_c2 or {})
    r = {
        "commits": [
            {"id": "c0", "files": {"README.md": "base\n", "src/app.txt": "app\n"}, "message": "c0\n", "tag": "v0"},
            {"id": "c1", "files": c1, "message": "c1\n"},
            {"id": "c2", "files": c2, "message": "c2\n"},
        ] + (commits_after or []),
        "checkout": "main",
    }
    if untracked:
        r["untracked"] = untracked
    if staged:
        r["staged"] = staged
    if unstaged:
        r["unstaged"] = unstaged
    if deleted:
        r["deleted"] = deleted
    return r


def b64(data):
    return {"base64": base64.b64encode(data).decode("ascii")}


def targz(files, root="current"):
    """A bundle archive as `tar -czf` writes one: GNU format, the root directory first, then the
    entries in sorted order, every mtime 0, a gzip header with mtime 0."""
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
            data = files[rel] if isinstance(files[rel], bytes) else files[rel].encode()
            info = tarfile.TarInfo(root + "/" + rel)
            info.size, info.mode, info.mtime = len(data), 0o644, 0
            tf.addfile(info, io.BytesIO(data))
    return gzip.compress(raw.getvalue(), mtime=0)


# ---------------------------------------------------------------------------------------------
# Probes: the frozen Python run in a scratch copy of a fixture
# ---------------------------------------------------------------------------------------------

SCRATCH = None
if __name__ == "__main__":
    SCRATCH = pathlib.Path(sys.argv[2]) if len(sys.argv) > 2 else pathlib.Path(sys.argv[1]).resolve().parent.parent / "fg1-gen"
    SCRATCH.mkdir(parents=True, exist_ok=True)


@contextlib.contextmanager
def materialised(spec):
    tmp = pathlib.Path(tempfile.mkdtemp(prefix="probe-", dir=SCRATCH))
    home, cwd = tmp / "home", tmp / "cwd"
    home.mkdir()
    cwd.mkdir()
    (home / "empty-gitconfig").write_bytes(b"")
    env = {
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"), "HOME": str(home), "LANG": "C.UTF-8",
        "LC_ALL": "C.UTF-8", "TZ": "UTC", "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": str(home / "empty-gitconfig"),
        "GIT_AUTHOR_NAME": "Parity", "GIT_AUTHOR_EMAIL": "parity@example.invalid",
        "GIT_COMMITTER_NAME": "Parity", "GIT_COMMITTER_EMAIL": "parity@example.invalid",
        "GIT_AUTHOR_DATE": harness.FIXED_DATE, "GIT_COMMITTER_DATE": harness.FIXED_DATE,
        "GIT_TERMINAL_PROMPT": "0", "GIT_CEILING_DIRECTORIES": str(tmp),
    }
    built = harness.build_repo("probe", harness.parse_repo("probe", spec), cwd, env)
    saved_env, start = dict(os.environ), os.getcwd()
    saved_tmp = (tempfile.tempdir, tempfile._get_candidate_names)
    os.environ.clear()
    os.environ.update(env)
    os.chdir(cwd)
    try:
        yield harness.sha_labels(built)
    finally:
        os.chdir(start)
        os.environ.clear()
        os.environ.update(saved_env)
        tempfile.tempdir, tempfile._get_candidate_names = saved_tmp
        shutil.rmtree(tmp)


def git_out(*args):
    import subprocess
    return subprocess.run(["git", *args], check=True, capture_output=True, text=True).stdout.strip()


def read_tree(root):
    out = {}
    for dirpath, _dirs, names in os.walk(root):
        for n in names:
            full = os.path.join(dirpath, n)
            out[os.path.relpath(full, root)] = pathlib.Path(full).read_bytes()
    return out


FACTS = {}


def facts():
    """HEAD, the tag v0, the plan-stage (worktree) and implementation-stage (commit) review content
    ids of the base fixture."""
    if FACTS:
        return FACTS
    import workflow_fingerprint as fp
    with materialised(repo()):
        FACTS["head"] = git_out("rev-parse", "HEAD")
        FACTS["c1"] = git_out("rev-parse", "HEAD~1")
        FACTS["v0"] = git_out("rev-parse", "v0")
        FACTS["plan_id"] = fp.compute_review_content_id_plan_stage_for_work_item(pathlib.Path("."), WI)[0]
        cls = fp.load_implementation_stage_classification(pathlib.Path("."), pathlib.Path(DECL_PATH))
        FACTS["impl_id"] = fp.compute_review_content_id_implementation_stage_at_commit(
            pathlib.Path("."), FACTS["v0"], FACTS["head"], "process", WI, *cls)[0]
    return FACTS


def plan_inputs(rcid=None, test_results=None, extra=None):
    f = facts()
    files = {
        "REVIEW_REQUEST.md": "# Review request\n\nreview_content_id: %s\n" % (rcid or f["plan_id"]),
        "PLAN.md": PLAN,
        "DIFF.patch": "diff --git a/docs/plan.md b/docs/plan.md\n",
        "TEST_RESULTS.md": test_results if test_results is not None
        else "stage: plan (revision 3)\nhead: %s\n" % f["head"],
    }
    files.update(extra or {})
    return files


def impl_inputs(rcid=None, summary="implementation_revision: 2\n", extra=None):
    f = facts()
    files = {
        "REVIEW_REQUEST.md": "# Review request\n\nreview_content_id: %s\n" % (rcid or f["impl_id"]),
        "PLAN.md": PLAN,
        "DIFF.patch": "diff --git a/src/a.py b/src/a.py\n",
        "TEST_RESULTS.md": "all green\n",
        "IMPLEMENTATION_SUMMARY.md": summary,
    }
    files.update(extra or {})
    return files


def under(prefix, files):
    return {prefix + "/" + k: v for k, v in files.items()}


GENERATED = {}


def generated(stage, **inputs_kw):
    """The bundle (`current/` files, MANIFEST.md included) and its archive as the frozen writer
    makes them for the base fixture, from `plan_inputs(**inputs_kw)` or `impl_inputs(**inputs_kw)`."""
    key = (stage, repr(sorted(inputs_kw.items())))
    if key in GENERATED:
        return GENERATED[key]
    import parity_wrappers as pw
    inputs = plan_inputs(**inputs_kw) if stage == "plan" else impl_inputs(**inputs_kw)
    with materialised(repo(untracked=text_or_b64(under(".ai-review/wi/current", inputs)))):
        if stage == "plan":
            pw.fg1_write_manifest_with_verified_identifiers_for_work_item(".", WI)
        else:
            pw.fg1_write_manifest_with_verified_identifiers_implementation_stage_for_work_item(".", WI, "v0")
        bundle = read_tree(".ai-review/wi/current")
    GENERATED[key] = (bundle, targz(bundle))
    return GENERATED[key]


def pin_files(plan=PLAN):
    return {"docs/plan.md": plan, "docs/registry.json": jtext(REGISTRY), "docs/mapping.json": jtext(MAPPING)}


def text_or_b64(files):
    def one(v):
        if not isinstance(v, bytes):
            return v
        try:
            return v.decode()
        except UnicodeDecodeError:
            return b64(v)
    return {k: one(v) for k, v in files.items()}


def bundle_untracked(stage="plan", root=".ai-review/wi", drop=(), change=None, archive=True,
                     archive_files=None, extra=None, inputs=None):
    """The generated bundle at `<root>/current` and its archive at `<root>/review-bundle.tar.gz`,
    with files dropped or changed in the directory (`change`) or only in the archive
    (`archive_files`)."""
    bundle, arc = generated(stage, **(inputs or {}))
    files = {k: v for k, v in bundle.items() if k not in drop}
    for k, v in (change or {}).items():
        if v is None:
            files.pop(k, None)
        else:
            files[k] = v.encode() if isinstance(v, str) else v
    out = under(root + "/current", text_or_b64(files))
    if archive:
        a = targz(archive_files) if archive_files is not None else arc
        out[root + "/review-bundle.tar.gz"] = b64(a)
    out.update(extra or {})
    return out


def manifest_text(stage="plan"):
    return generated(stage)[0]["MANIFEST.md"].decode()


# ---------------------------------------------------------------------------------------------
# _consumed_plan_review_content_ids_of
# ---------------------------------------------------------------------------------------------

def consumed(label, state_value, wid=WI, raw=None):
    text = raw if raw is not None else jtext(state_value)
    add("_consumed_plan_review_content_ids_of", label, [".", wid], files={STATE_PATH: text})


C1, C2, C3 = "c" * 64, "d" * 64, "e" * 64
consumed("list", state(consumed_plan_review_content_ids=[C1, C2]))
consumed("list-duplicates", state(consumed_plan_review_content_ids=[C1, C1, C2]))
consumed("list-mixed-types", state(consumed_plan_review_content_ids=[C1, 1, None, True, ["x"], {"a": 1}, "short"]))
consumed("list-empty", state(consumed_plan_review_content_ids=[]))
consumed("absent", state())
consumed("null", state(consumed_plan_review_content_ids=None))
consumed("dict-keys", state(consumed_plan_review_content_ids={C1: 1, C2: None}))
consumed("dict-empty", state(consumed_plan_review_content_ids={}))
consumed("str-characters", state(consumed_plan_review_content_ids="abc"))
consumed("str-empty", state(consumed_plan_review_content_ids=""))
consumed("int-not-iterable", state(consumed_plan_review_content_ids=5))
consumed("true-not-iterable", state(consumed_plan_review_content_ids=True))
consumed("zero-falsy", state(consumed_plan_review_content_ids=0))
consumed("false-falsy", state(consumed_plan_review_content_ids=False))
consumed("binding-consumed", state(plan_review_binding={"consumed": {"review_content_id": C3}}))
consumed("binding-and-list", state(consumed_plan_review_content_ids=[C1], plan_review_binding={
    "consumed": {"review_content_id": C2}, "bound": {"review_content_id": C3}}))
consumed("binding-duplicate-of-list", state(consumed_plan_review_content_ids=[C1],
                                            plan_review_binding={"consumed": {"review_content_id": C1}}))
consumed("binding-consumed-id-int", state(plan_review_binding={"consumed": {"review_content_id": 5}}))
consumed("binding-consumed-id-null", state(plan_review_binding={"consumed": {"review_content_id": None}}))
consumed("binding-consumed-id-absent", state(plan_review_binding={"consumed": {}}))
consumed("binding-consumed-null", state(plan_review_binding={"consumed": None}))
consumed("binding-consumed-list", state(plan_review_binding={"consumed": [C1]}))
consumed("binding-consumed-str", state(plan_review_binding={"consumed": C1}))
consumed("binding-null", state(plan_review_binding=None))
consumed("binding-list", state(plan_review_binding=[{"consumed": {"review_content_id": C1}}]))
consumed("binding-str", state(plan_review_binding="consumed"))
consumed("binding-empty", state(plan_review_binding={}))
consumed("entry-absent", state(work_items={"other": entry(consumed_plan_review_content_ids=[C1])}))
consumed("entry-null", state(work_items={WI: None}))
consumed("entry-empty-dict", state(work_items={WI: {}}))
consumed("entry-empty-list", state(work_items={WI: []}))
consumed("entry-zero", state(work_items={WI: 0}))
consumed("entry-empty-str", state(work_items={WI: ""}))
consumed("entry-false", state(work_items={WI: False}))
consumed("entry-int", state(work_items={WI: 5}))
consumed("entry-str", state(work_items={WI: "x"}))
consumed("entry-list", state(work_items={WI: [C1]}))
consumed("entry-true", state(work_items={WI: True}))
consumed("work-items-absent", {"active_work_item_id": WI})
consumed("work-items-null", {"work_items": None})
consumed("work-items-list", {"work_items": [WI]})
consumed("work-items-str", {"work_items": "wi"})
consumed("work-items-empty", {"work_items": {}})
consumed("state-list", [1, 2])
add("_consumed_plan_review_content_ids_of", "state-float-pinned-divergence", [".", WI],
    files={STATE_PATH: '{"work_items": {"wi": {"consumed_plan_review_content_ids": ["%s"], "x": 1.5}}}\n' % C1},
    defect="DIV-FLOAT")
add("_consumed_plan_review_content_ids_of", "state-lone-surrogate-pinned-divergence", [".", WI],
    files={STATE_PATH: '{"work_items": {"wi": {"consumed_plan_review_content_ids": ["%s"], "note": "\\ud800"}}}\n' % C1},
    defect="DIV-LONE-SURROGATE")
add("_consumed_plan_review_content_ids_of", "state-nesting-1001-pinned-divergence", [".", WI],
    files={STATE_PATH: '{"work_items": {"wi": {"consumed_plan_review_content_ids": ["%s"], "deep": %s}}}\n' % (
        C1, "[" * 1001 + "0" + "]" * 1001)},
    defect="DIV-NESTING")
consumed("state-null", None)
consumed("state-invalid-json", None, raw="{not json\n")
consumed("state-empty-file", None, raw="")
consumed("other-id", state(consumed_plan_review_content_ids=[C1]), wid="other")
consumed("id-near-case", state(consumed_plan_review_content_ids=[C1]), wid="WI")
consumed("unicode-id-value", state(consumed_plan_review_content_ids=["été", C1]))
add("_consumed_plan_review_content_ids_of", "state-absent", [".", WI], files={"README.md": "x\n"})
add("_consumed_plan_review_content_ids_of", "state-is-directory", [".", WI],
    files={STATE_PATH + "/x": "x\n"})
add("_consumed_plan_review_content_ids_of", "state-not-utf8", [".", WI],
    files={STATE_PATH: b'{"work_items": {"wi": {"consumed_plan_review_content_ids": ["\xff"]}}}\n'})
add("_consumed_plan_review_content_ids_of", "state-unreadable", [".", WI],
    files={STATE_PATH: jtext(state(consumed_plan_review_content_ids=[C1]))}, chmod={STATE_PATH: "0o000"})


# ---------------------------------------------------------------------------------------------
# The writers
# ---------------------------------------------------------------------------------------------

import re  # noqa: E402

RCID_RE = re.compile(r"manifest computes '([0-9a-f]{64})'")
DUMMY = "f" * 64


def probe_rcid(fn, args, kwargs, spec):
    """The `review_content_id` the writer computes for this call, read from the refusal of a
    `REVIEW_REQUEST.md` stating another one; None when the call fails before that check."""
    import parity_wrappers as pw
    with materialised(spec) as shas:
        a, k = harness.substitute_shas(args, shas), harness.substitute_shas(kwargs, shas)
        try:
            getattr(pw, "fg1_" + fn)(*a, **k)
        except Exception as e:  # noqa: BLE001
            m = RCID_RE.search(str(e))
            if m:
                return m.group(1)
    return None


def writer(fn, label, args, kwargs=None, bundle=None, untracked=None, probe=False, chmod=None,
           normalize=None, **repo_kw):
    """A writer case. `bundle(rcid)` gives the untracked bundle files; with `probe` the stated id
    is the one the writer computes for this very call."""
    kwargs = kwargs or {}

    def spec(rcid):
        files = dict(bundle(rcid) if bundle else {})
        files.update(untracked or {})
        return repo(untracked=files, **repo_kw)

    rcid = None
    if probe:
        rcid = probe_rcid(fn, args, kwargs, spec(DUMMY))
        assert rcid is not None, label
    return add(fn, label, args, kwargs, repo=spec(rcid), chmod=chmod, normalize=normalize)


def plan_bundle(root=".ai-review/wi/current", **inputs_kw):
    def make(rcid):
        kw = dict(inputs_kw)
        if rcid is not None:
            kw["rcid"] = rcid
        return under(root, plan_inputs(**kw))
    return make


def impl_bundle(root=".ai-review/wi/current", **inputs_kw):
    def make(rcid):
        kw = dict(inputs_kw)
        if rcid is not None:
            kw["rcid"] = rcid
        return under(root, impl_inputs(**kw))
    return make


PROT = ["docs/plan.md", "docs/registry.json", "docs/mapping.json"]
EXP = {STATE_PATH: "state", "docs/other.md": "other"}
EXPRE = {"docs/ai-workflow/registry/": "declarations", ".ai-review/": "bundles", "src/": "product"}
CUR = ".ai-review/wi/current"
PIN = ".ai-review/wi/.pin"
V0SHA = "{{sha:v0}}"


def wm_args(base="v0", wtype="process", wid=WI, rev=3, prot=None, exp=None, expre=None, bundle_dir=CUR):
    return [".", bundle_dir, base, wtype, wid, rev, PROT if prot is None else prot,
            EXP if exp is None else exp, EXPRE if expre is None else expre]


def bound(wid=WI, base=None, extra=""):
    return "# Bundle Manifest\n\nstage: plan\nwork_item_id: %s\n%s%s" % (
        wid, "" if base is None else "base_commit: %s\n" % base, extra)


WM = "write_manifest_with_verified_identifiers"


def wm(label, args=None, kwargs=None, bundle=None, **kw):
    return writer(WM, label, wm_args() if args is None else args, kwargs,
                  bundle=plan_bundle() if bundle is None else bundle, **kw)


wm("ok-fresh")
wm("head-unborn", kwargs={"setup": [{"git": ["update-ref", "-d", "refs/heads/main"]}]})
wm("ok-allow-rebind-fresh", kwargs={"allow_rebind": True})
F = facts()
wm("ok-overwrite-bound", untracked={CUR + "/MANIFEST.md": bound(WI, F["v0"])})
wm("ok-bound-without-base-line", untracked={CUR + "/MANIFEST.md": bound(WI)})
wm("ok-bound-base-line-not-hex", untracked={CUR + "/MANIFEST.md": bound(WI, "v0")})
wm("ok-bound-base-line-uppercase", untracked={CUR + "/MANIFEST.md": bound(WI, F["v0"].upper())})
wm("binding-unbound", untracked={CUR + "/MANIFEST.md": "# Bundle Manifest\n\nstage: plan\n"})
wm("binding-empty-manifest", untracked={CUR + "/MANIFEST.md": ""})
wm("binding-other-item", untracked={CUR + "/MANIFEST.md": bound("other", F["v0"])})
wm("binding-other-base", untracked={CUR + "/MANIFEST.md": bound(WI, F["c1"])})
wm("binding-item-case", untracked={CUR + "/MANIFEST.md": bound("WI", F["v0"])})
wm("binding-item-trailing-space", untracked={CUR + "/MANIFEST.md": bound(WI + " ", F["v0"])})
wm("binding-manifest-not-utf8", untracked={CUR + "/MANIFEST.md": b64(b"work_item_id: wi\n\xff\n")})
wm("binding-manifest-directory", untracked={CUR + "/MANIFEST.md/x": "x\n"})
wm("rebind-other-item", kwargs={"allow_rebind": True}, untracked={CUR + "/MANIFEST.md": bound("other", F["v0"])})
wm("rebind-unbound", kwargs={"allow_rebind": True}, untracked={CUR + "/MANIFEST.md": "old\n"})
wm("rebind-other-base", kwargs={"allow_rebind": True}, untracked={CUR + "/MANIFEST.md": bound(WI, F["c1"])})
wm("binding-checked-before-id", args=wm_args(wid="Bad"), untracked={CUR + "/MANIFEST.md": bound("other")})
wm("base-full-sha", args=wm_args(base=V0SHA))
wm("base-relative", args=wm_args(base="HEAD~2"))
wm("base-c1", args=wm_args(base="{{sha:c1}}"), probe=True)
wm("base-unknown", args=wm_args(base="nope"))
wm("base-empty", args=wm_args(base=""))
wm("base-dash", args=wm_args(base="-v0"))
wm("base-int", args=wm_args(base=5))
wm("base-null", args=wm_args(base=None))
wm("base-unknown-before-binding", args=wm_args(base="nope"), untracked={CUR + "/MANIFEST.md": bound("other")})
wm("type-product", args=wm_args(wtype="product"), probe=True)
wm("type-bogus", args=wm_args(wtype="bogus"))
wm("type-empty", args=wm_args(wtype=""))
wm("type-case", args=wm_args(wtype="Process"))
wm("id-bad", args=wm_args(wid="Bad"))
wm("id-empty", args=wm_args(wid=""))
wm("id-other", args=wm_args(wid="other"), probe=True)
wm("id-bad-and-type-bad", args=wm_args(wid="Bad", wtype="bogus"))
for label, rev in [("one", 1), ("zero", 0), ("true", True), ("false", False), ("null", None), ("str", "3"),
                   ("big", 10 ** 30), ("negative", -1), ("list", [3]), ("dict", {"r": 3}), ("str-empty", ""),
                   ("str-unicode", "é")]:
    wm("revision-" + label, args=wm_args(rev=rev), probe=True)
wm("protected-absent-extra", args=wm_args(prot=PROT + ["docs/none.md"]))
wm("protected-drop-mapping-unclassified", args=wm_args(prot=PROT[:2]))
wm("protected-int-member", args=wm_args(prot=PROT + [1]))
wm("protected-only-ints", args=wm_args(prot=[1, 2]),
   kwargs={}, bundle=plan_bundle())
wm("protected-null-member", args=wm_args(prot=[None]))
wm("protected-extra-file", args=wm_args(prot=PROT + ["docs/other.md"]),
   probe=True, extra_c1={"docs/other.md": "other\n"})
wm("protected-unicode-file", args=wm_args(prot=PROT + ["docs/été.md"]), probe=True,
   extra_c1={"docs/été.md": "x\n"})
wm("protected-duplicates", args=wm_args(prot=PROT + PROT))
wm("protected-dict-keys", args=wm_args(prot={p: 1 for p in PROT}))
wm("protected-str-characters", args=wm_args(prot="abc"))
wm("protected-int-not-iterable", args=wm_args(prot=5))
for label, reason in [("null", None), ("int", 7), ("true", True), ("list", [1, "x"]), ("dict", {"k": 1}),
                      ("empty", ""), ("unicode", "été — ok"), ("newline", "a\nb"),
                      ("bundle-id-line", "r\nbundle_id: " + HEX),
                      ("bundle-id-line-uppercase", "r\nbundle_id: " + HEX.upper()),
                      ("review-content-id-line", "r\nreview_content_id: " + HEX)]:
    wm("excluded-reason-" + label, args=wm_args(exp={STATE_PATH: reason, "docs/other.md": "other"}))
    wm("prefix-reason-" + label, args=wm_args(expre=dict(EXPRE, **{"src/": reason})))
wm("excluded-extra-key", args=wm_args(exp=dict(EXP, **{"aaa.md": "first", "zzz.md": "last"})), probe=True)
wm("excluded-int-key", args=wm_args(exp=dict(EXP, **{"1": "x"})), probe=True)
wm("excluded-key-mixed-types", args=wm_args(exp=[[STATE_PATH, "s"], [1, "one"]]))
wm("excluded-key-only-int", args=wm_args(exp=[[1, "one"]]))
wm("excluded-pairs-list", args=wm_args(exp=[[STATE_PATH, "s"], ["docs/other.md", "o"]]))
wm("excluded-pair-bad-length", args=wm_args(exp=[[STATE_PATH, "s", "x"]]))
wm("excluded-not-iterable", args=wm_args(exp=5))
wm("excluded-empty-unclassified", args=wm_args(exp={}))
wm("prefix-empty-unclassified", args=wm_args(expre={}))
wm("prefix-empty-none-marker", args=wm_args(exp=dict(EXP, **{".gitignore": "ignore", "src/a.py": "code", DECL_PATH: "decl"}),
                                            expre={}),
   kwargs={"setup": [{"write": {"path": ".gitignore", "text": ".ai-review/\n"}}]}, probe=True)
wm("prefix-extra", args=wm_args(expre=dict(EXPRE, **{"zz/": "z", "aa/": "a"})), probe=True)
wm("prefix-without-slash", args=wm_args(expre=dict(EXPRE, **{"zz": "z"})))
wm("untracked-unclassified", untracked={"notes.txt": "x\n"})
wm("staged-unclassified", staged={"notes.txt": "x\n"})
wm("protected-deleted", deleted=["docs/mapping.json"])
wm("protected-modified-unstaged", unstaged={"docs/plan.md": PLAN + "more\n"})
wm("protected-modified-probed", unstaged={"docs/plan.md": PLAN + "more\n"}, probe=True)
# REVIEW_REQUEST.md
wm("rr-missing", bundle=lambda r: {k: v for k, v in plan_bundle()(r).items() if not k.endswith("REVIEW_REQUEST.md")})
wm("rr-empty", untracked={CUR + "/REVIEW_REQUEST.md": ""})
wm("rr-other-id", untracked={CUR + "/REVIEW_REQUEST.md": "review_content_id: %s\n" % DUMMY})
wm("rr-two-disagreeing", untracked={CUR + "/REVIEW_REQUEST.md": "review_content_id: %s\nreview_content_id: %s\n"
                                    % (F["plan_id"], DUMMY)})
wm("rr-two-agreeing", untracked={CUR + "/REVIEW_REQUEST.md": "review_content_id: %s\nreview_content_id: %s\n"
                                 % (F["plan_id"], F["plan_id"])})
wm("rr-uppercase", untracked={CUR + "/REVIEW_REQUEST.md": "review_content_id: %s\n" % F["plan_id"].upper()})
wm("rr-trailing-space", untracked={CUR + "/REVIEW_REQUEST.md": "review_content_id: %s \n" % F["plan_id"]})
wm("rr-crlf", untracked={CUR + "/REVIEW_REQUEST.md": "review_content_id: %s\r\n" % F["plan_id"]})
wm("rr-directory", bundle=lambda r: {k: v for k, v in plan_bundle()(r).items() if not k.endswith("REVIEW_REQUEST.md")},
   untracked={CUR + "/REVIEW_REQUEST.md/x": "x\n"})
wm("rr-not-utf8", untracked={CUR + "/REVIEW_REQUEST.md": b64(b"\xff")})
wm("bundle-dir-absent", bundle=lambda r: {}, args=wm_args(bundle_dir=".ai-review/wi/nowhere"))
# the bundle identifier
wm("bundle-foreign-bundle-id", untracked={CUR + "/TEST_RESULTS.md": "bundle_id: %s\n" % HEX})
wm("bundle-changed-files-normalized", untracked={CUR + "/CHANGED_FILES.txt": "generated: 2026-01-01\n\na\n"})
wm("bundle-changed-files-no-generated", untracked={CUR + "/CHANGED_FILES.txt": "a\n"})
wm("bundle-nested-files", untracked={CUR + "/files/docs/plan.md": PLAN})
wm("bundle-executable-file", untracked={CUR + "/run.sh": "#!/bin/sh\n"}, chmod={CUR + "/run.sh": "0o755"})
wm("bundle-unreadable-file", untracked={CUR + "/secret.txt": "x\n"}, chmod={CUR + "/secret.txt": "0o000"})
# crash windows of the write
wm("crash-manifest-is-directory", untracked={CUR + "/MANIFEST.md/x": "x\n"})
wm("crash-tmp-is-directory", untracked={CUR + "/.MANIFEST.md.tmp-4242/x": "x\n"})
wm("crash-bundle-dir-read-only", chmod={CUR: "0o555"})
wm("ok-stale-tmp-file-replaced", untracked={CUR + "/.MANIFEST.md.tmp-4242": "stale\n"})
wm("ok-manifest-read-only", untracked={CUR + "/MANIFEST.md": bound(WI, F["v0"])}, chmod={CUR + "/MANIFEST.md": "0o444"})
# a concurrent change between the first id and its recompute
wm("race-protected-changed", kwargs={"race": [{"write": {"path": "docs/plan.md", "text": PLAN + "x\n"}}]})
wm("race-unclassified-added", kwargs={"race": [{"write": {"path": "notes.txt", "text": "x\n"}}]})
wm("race-bundle-file-changed", kwargs={"race": [{"write": {"path": CUR + "/TEST_RESULTS.md", "text": "later\n"}}]})
wm("race-foreign-bundle-id", kwargs={"race": [{"write": {"path": CUR + "/DIFF.patch", "text": "bundle_id: %s\n" % HEX}}]})
# the pinned branch
wm("pin-equal", kwargs={"pin_dir": PIN}, untracked=under(PIN, pin_files()))
wm("pin-plan-differs", kwargs={"pin_dir": PIN}, untracked=under(PIN, pin_files(PLAN + "pinned\n")))
wm("pin-plan-differs-probed", kwargs={"pin_dir": PIN}, untracked=under(PIN, pin_files(PLAN + "pinned\n")), probe=True)
wm("pin-missing-file", kwargs={"pin_dir": PIN},
   untracked=under(PIN, {k: v for k, v in pin_files().items() if k != "docs/registry.json"}))
wm("pin-absent", kwargs={"pin_dir": PIN})
wm("pin-entry-directory", kwargs={"pin_dir": PIN},
   untracked=under(PIN, dict({k: v for k, v in pin_files().items() if k != "docs/plan.md"},
                             **{"docs/plan.md/x": "x\n"})))
wm("pin-executable", kwargs={"pin_dir": PIN}, untracked=under(PIN, pin_files()),
   chmod={PIN + "/docs/plan.md": "0o755"})
wm("pin-executable-probed", kwargs={"pin_dir": PIN}, untracked=under(PIN, pin_files()),
   chmod={PIN + "/docs/plan.md": "0o755"}, probe=True)
wm("pin-executable-filemode-off", kwargs={"pin_dir": PIN, "setup": [{"git": ["config", "core.fileMode", "false"]}]},
   untracked=under(PIN, pin_files()), chmod={PIN + "/docs/plan.md": "0o755"})
wm("pin-unreadable", kwargs={"pin_dir": PIN}, untracked=under(PIN, pin_files()),
   chmod={PIN + "/docs/plan.md": "0o000"})
wm("pin-symlink-to-live", kwargs={"pin_dir": PIN, "setup": [
    {"symlink": {"path": PIN + "/docs/plan.md", "target": "../../../../docs/plan.md"}}]},
   untracked=under(PIN, {k: v for k, v in pin_files().items() if k != "docs/plan.md"}))
wm("pin-race-live-changed", kwargs={"pin_dir": PIN, "race": [
    {"write": {"path": "docs/plan.md", "text": PLAN + "x\n"}}]}, untracked=under(PIN, pin_files()))
wm("pin-protected-int", args=wm_args(prot=PROT + [1]), kwargs={"pin_dir": PIN}, untracked=under(PIN, pin_files()))
wm("pin-base-unknown", args=wm_args(base="nope"), kwargs={"pin_dir": PIN}, untracked=under(PIN, pin_files()))
wm("pin-id-bad", args=wm_args(wid="Bad"), kwargs={"pin_dir": PIN}, untracked=under(PIN, pin_files()))
wm("pin-type-bad", args=wm_args(wtype="bogus"), kwargs={"pin_dir": PIN}, untracked=under(PIN, pin_files()))
wm("pin-unclassified-ignored-then-live", kwargs={"pin_dir": PIN}, untracked=dict(
    under(PIN, pin_files()), **{"notes.txt": "x\n"}))

# ---- write_manifest_with_verified_identifiers_for_work_item ----------------------------------

WFWI = "write_manifest_with_verified_identifiers_for_work_item"
STG = ".ai-review/wi/current.staging-" + TOKEN
STG_CUR = STG + "/current"
STG_PIN = ".ai-review/wi/.pin.staging-" + TOKEN


def wfwi(label, kwargs=None, bundle=None, wid=WI, **kw):
    return writer(WFWI, label, [".", wid], kwargs, bundle=plan_bundle() if bundle is None else bundle, **kw)


def without(name, root=CUR):
    return lambda r: {k: v for k, v in plan_bundle(root)(r).items() if k != root + "/" + name}


wfwi("ok")
wfwi("ok-allow-rebind", kwargs={"allow_rebind": True})
for name in ["DIFF.patch", "PLAN.md", "REVIEW_REQUEST.md", "TEST_RESULTS.md"]:
    wfwi("missing-" + name.split(".")[0].lower().replace("_", "-"), bundle=without(name))
wfwi("missing-all-dir-absent", bundle=lambda r: {})
wfwi("missing-two", bundle=lambda r: {k: v for k, v in plan_bundle()(r).items()
                                      if not k.endswith(("PLAN.md", "DIFF.patch"))})
wfwi("missing-file-is-directory", bundle=without("DIFF.patch"), untracked={CUR + "/DIFF.patch/x": "x\n"})
wfwi("required-file-symlink", bundle=without("DIFF.patch"),
     kwargs={"setup": [{"symlink": {"path": CUR + "/DIFF.patch", "target": "../../../README.md"}}]})
wfwi("required-file-dangling-symlink", bundle=without("DIFF.patch"),
     kwargs={"setup": [{"symlink": {"path": CUR + "/DIFF.patch", "target": "nowhere"}}]})
wfwi("missing-before-metadata", bundle=without("PLAN.md"), state_doc=state(work_items={}))
wfwi("unknown-item", bundle=plan_bundle(".ai-review/other/current"), wid="other")
wfwi("bad-id-dir-absent", wid="Bad")
wfwi("bad-id-with-files", wid="Bad", bundle=plan_bundle(".ai-review/Bad/current"))
wfwi("traversal-id", wid="../x", bundle=plan_bundle(".ai-review/../x/current".replace(".ai-review/../", "")))
wfwi("state-type-implementation-only", state_doc=state(work_item_type="bogus"))
wfwi("base-override-same", kwargs={"base": "v0"})
wfwi("base-override-sha", kwargs={"base": V0SHA})
wfwi("base-override-c1", kwargs={"base": "{{sha:c1}}"}, probe=True)
wfwi("base-override-unknown", kwargs={"base": "nope"})
wfwi("base-override-null-is-declared", kwargs={"base": None})
wfwi("declared-base-sha", state_doc=state(base_commit=F["v0"]))
wfwi("declared-base-int", state_doc=state(base_commit=5))
wfwi("declared-base-unknown", state_doc=state(base_commit="nope"))
wfwi("declared-revision-mismatch", state_doc=state(), extra_c1={"docs/registry.json": jtext(dict(REGISTRY, plan_revision=4))})
wfwi("bound-unbound-manifest", untracked={CUR + "/MANIFEST.md": "old\n"})
wfwi("rebind-unbound-manifest", kwargs={"allow_rebind": True}, untracked={CUR + "/MANIFEST.md": "old\n"})
wfwi("bound-to-item", untracked={CUR + "/MANIFEST.md": bound(WI, F["v0"])})
# the in-place pin
wfwi("pin-auto", untracked=under(PIN, pin_files()))
wfwi("pin-auto-differs", untracked=under(PIN, pin_files(PLAN + "pinned\n")))
wfwi("pin-auto-is-file", untracked={PIN: "not a directory\n"})
wfwi("pin-auto-symlink-to-dir", untracked=under(".ai-review/wi/pinned", pin_files()),
     kwargs={"setup": [{"symlink": {"path": PIN, "target": "pinned"}}]})
wfwi("pin-auto-empty-dir", kwargs={"setup": [{"mkdir": {"path": PIN}}]})
wfwi("pin-explicit", kwargs={"pin_dir": ".ai-review/wi/other-pin"}, untracked=under(".ai-review/wi/other-pin", pin_files()))
wfwi("pin-explicit-absent-falls-back-live", kwargs={"pin_dir": ".ai-review/wi/nowhere"},
     untracked=under(PIN, pin_files(PLAN + "pinned\n")))
# a staged generation
STAGED_KW = {"bundle_dir": STG_CUR, "pin_dir": STG_PIN}
wfwi("staged-ok", kwargs=STAGED_KW, bundle=plan_bundle(STG_CUR), untracked=under(STG_PIN, pin_files()))
wfwi("staged-ok-live-bound", kwargs=STAGED_KW, bundle=plan_bundle(STG_CUR),
     untracked=dict(under(STG_PIN, pin_files()), **{CUR + "/MANIFEST.md": bound(WI, F["v0"])}))
wfwi("staged-live-other-item", kwargs=STAGED_KW, bundle=plan_bundle(STG_CUR),
     untracked=dict(under(STG_PIN, pin_files()), **{CUR + "/MANIFEST.md": bound("other", F["v0"])}))
wfwi("staged-live-other-base", kwargs=STAGED_KW, bundle=plan_bundle(STG_CUR),
     untracked=dict(under(STG_PIN, pin_files()), **{CUR + "/MANIFEST.md": bound(WI, F["c1"])}))
wfwi("staged-live-unbound", kwargs=STAGED_KW, bundle=plan_bundle(STG_CUR),
     untracked=dict(under(STG_PIN, pin_files()), **{CUR + "/MANIFEST.md": "old\n"}))
wfwi("staged-rebind-live-other", kwargs=dict(STAGED_KW, allow_rebind=True), bundle=plan_bundle(STG_CUR),
     untracked=dict(under(STG_PIN, pin_files()), **{CUR + "/MANIFEST.md": bound("other", F["v0"])}))
wfwi("staged-live-base-unknown", kwargs=dict(STAGED_KW, base="nope"), bundle=plan_bundle(STG_CUR),
     untracked=under(STG_PIN, pin_files()))
wfwi("staged-pin-absent-live", kwargs=STAGED_KW, bundle=plan_bundle(STG_CUR))
wfwi("staged-pin-differs", kwargs=STAGED_KW, bundle=plan_bundle(STG_CUR),
     untracked=under(STG_PIN, pin_files(PLAN + "pinned\n")))
wfwi("staged-own-manifest-other-item", kwargs=STAGED_KW, bundle=plan_bundle(STG_CUR),
     untracked=dict(under(STG_PIN, pin_files()), **{STG_CUR + "/MANIFEST.md": bound("other", F["v0"])}))
wfwi("staged-bundle-only-no-pin-kw", kwargs={"bundle_dir": STG_CUR}, bundle=plan_bundle(STG_CUR),
     untracked=under(PIN, pin_files()))
wfwi("staged-missing-file", kwargs=STAGED_KW, bundle=without("TEST_RESULTS.md", STG_CUR))
wfwi("crash-manifest-is-directory", untracked={CUR + "/MANIFEST.md/x": "x\n"})
wfwi("race-protected-changed", kwargs={"race": [{"write": {"path": "docs/registry.json", "text": "{}\n"}}]})

# ---- write_manifest_with_verified_identifiers_implementation_stage ----------------------------

WMI = "write_manifest_with_verified_identifiers_implementation_stage"
IPP = {"src/a.py": "code"}
IPPRE = {"src/": "code"}
IEP = {"docs/x.md": "doc"}
IEPRE = {"docs/": "docs", ".ai-review/": "bundles"}


def wmi_args(base="v0", head="HEAD", wtype="process", wid=WI, pp=None, ppre=None, ep=None, epre=None, bundle_dir=CUR):
    return [".", bundle_dir, base, head, wtype, wid, IPP if pp is None else pp, IPPRE if ppre is None else ppre,
            IEP if ep is None else ep, IEPRE if epre is None else epre]


IKW = {"implementation_revision": 2, "reviewed_implementation_head": "a" * 40}


def wmi(label, args=None, kwargs=None, bundle=None, **kw):
    k = dict(IKW)
    k.update(kwargs or {})
    return writer(WMI, label, wmi_args() if args is None else args, k,
                  bundle=impl_bundle() if bundle is None else bundle, **kw)


def ibound(wid=WI, base=None):
    return "# Bundle Manifest\n\nstage: implementation\nwork_item_id: %s\n%s" % (
        wid, "" if base is None else "base_commit: %s\n" % base)


wmi("ok")
wmi("ok-allow-rebind", kwargs={"allow_rebind": True})
for label, rev, head in [("none-none", None, None), ("zero", 0, "b" * 40), ("true", True, "short"),
                         ("str", "2", 5), ("list", [2], [1]), ("dict", {"r": 2}, {"h": 1}),
                         ("big", 10 ** 30, ""), ("unicode", "é", "é"), ("false", False, False)]:
    wmi("fields-" + label, kwargs={"implementation_revision": rev, "reviewed_implementation_head": head})
wmi("binding-unbound", untracked={CUR + "/MANIFEST.md": "old\n"})
wmi("binding-other-item", untracked={CUR + "/MANIFEST.md": ibound("other", F["v0"])})
wmi("binding-other-base", untracked={CUR + "/MANIFEST.md": ibound(WI, F["c1"])})
wmi("ok-bound", untracked={CUR + "/MANIFEST.md": ibound(WI, F["v0"])})
wmi("rebind-other-item", kwargs={"allow_rebind": True}, untracked={CUR + "/MANIFEST.md": ibound("other")})
wmi("base-unknown", args=wmi_args(base="nope"))
wmi("head-unknown", args=wmi_args(head="nope"))
wmi("base-and-head-unknown", args=wmi_args(base="nope", head="nope2"))
wmi("head-int", args=wmi_args(head=5))
wmi("head-sha", args=wmi_args(head="{{sha:c2}}"))
wmi("head-c1", args=wmi_args(head="{{sha:c1}}"), probe=True)
wmi("base-c1", args=wmi_args(base="{{sha:c1}}"), probe=True)
wmi("base-sha", args=wmi_args(base=V0SHA))
wmi("head-unknown-before-binding", args=wmi_args(head="nope"), untracked={CUR + "/MANIFEST.md": ibound("other")})
wmi("type-bogus", args=wmi_args(wtype="bogus"))
wmi("type-int", args=wmi_args(wtype=5))
wmi("type-null", args=wmi_args(wtype=None))
wmi("type-bogus-after-binding", args=wmi_args(wtype="bogus"), untracked={CUR + "/MANIFEST.md": ibound("other")})
wmi("type-product", args=wmi_args(wtype="product"), probe=True)
wmi("id-bad", args=wmi_args(wid="Bad"))
wmi("id-bad-and-type-bad", args=wmi_args(wid="Bad", wtype=5))
wmi("id-other", args=wmi_args(wid="other"), probe=True)
wmi("mapping-protected-empty", args=wmi_args(pp={}), probe=True)
wmi("mapping-protected-extra", args=wmi_args(pp=dict(IPP, **{"src/b.py": "later"})), probe=True)
wmi("mapping-protected-int-key", args=wmi_args(pp=[["src/a.py", "code"], [1, "one"]]))
wmi("mapping-protected-only-int-key", args=wmi_args(pp=[[1, "one"]]), probe=True)
wmi("mapping-reasons", args=wmi_args(pp={"src/a.py": None}, ppre={"src/": 5}, ep={"docs/x.md": [1]},
                                       epre={"docs/": {"k": True}, ".ai-review/": "é"}))
wmi("mapping-reason-bundle-id-line", args=wmi_args(ep={"docs/x.md": "r\nbundle_id: " + HEX}))
wmi("mapping-excluded-empty", args=wmi_args(ep={}), probe=True)
wmi("mapping-prefix-unclassified", args=wmi_args(epre={".ai-review/": "bundles"}))
wmi("mapping-prefix-empty", args=wmi_args(ppre={}, epre={"docs/": "docs"}), probe=True)
wmi("mapping-pairs", args=wmi_args(pp=[["src/a.py", "code"]]))
wmi("mapping-bad-pair", args=wmi_args(ep=[["docs/x.md"]]))
wmi("mapping-not-iterable", args=wmi_args(ppre=5))
wmi("rr-missing", bundle=lambda r: {k: v for k, v in impl_bundle()(r).items() if not k.endswith("REVIEW_REQUEST.md")})
wmi("rr-plan-id", untracked={CUR + "/REVIEW_REQUEST.md": "review_content_id: %s\n" % F["plan_id"]})
wmi("bundle-foreign-bundle-id", untracked={CUR + "/IMPLEMENTATION_SUMMARY.md": "bundle_id: %s\n" % HEX})
wmi("bundle-symlink", kwargs={"setup": [{"symlink": {"path": CUR + "/link", "target": "PLAN.md"}}]})
wmi("crash-manifest-is-directory", untracked={CUR + "/MANIFEST.md/x": "x\n"})
wmi("crash-tmp-is-directory", untracked={CUR + "/.MANIFEST.md.tmp-4242/x": "x\n"})
wmi("crash-bundle-dir-read-only", chmod={CUR: "0o555"})
wmi("race-head-replaced", kwargs={"race": [{"git": ["replace", "{{sha:c2}}", "{{sha:c1}}"]}]})
wmi("race-worktree-changed-ignored", kwargs={"race": [{"write": {"path": "src/a.py", "text": "print(2)\n"}}]})
wmi("unclassified-commit-path", extra_c2={"other.txt": "x\n"})
wmi("worktree-change-ignored", unstaged={"src/a.py": "print(3)\n"})

# ---- write_manifest_with_verified_identifiers_implementation_stage_for_work_item ------------

WMIFWI = "write_manifest_with_verified_identifiers_implementation_stage_for_work_item"


def wmifwi(label, args=None, kwargs=None, bundle=None, **kw):
    return writer(WMIFWI, label, [".", WI, "v0"] if args is None else args, kwargs,
                  bundle=impl_bundle() if bundle is None else bundle, **kw)


wmifwi("ok")
wmifwi("ok-head-sha", kwargs={"head": "{{sha:c2}}"})
wmifwi("head-c1", kwargs={"head": "HEAD~1"}, probe=True)
wmifwi("head-unknown", kwargs={"head": "nope"})
wmifwi("base-unknown", args=[".", WI, "nope"])
wmifwi("base-sha", args=[".", WI, V0SHA])
wmifwi("base-int", args=[".", WI, 5])
wmifwi("allow-rebind", kwargs={"allow_rebind": True}, untracked={CUR + "/MANIFEST.md": ibound("other")})
wmifwi("binding-other-item", untracked={CUR + "/MANIFEST.md": ibound("other")})
for name in ["DIFF.patch", "PLAN.md", "REVIEW_REQUEST.md", "TEST_RESULTS.md"]:
    wmifwi("missing-" + name.split(".")[0].lower().replace("_", "-"),
           bundle=lambda r, n=name: {k: v for k, v in impl_bundle()(r).items() if k != CUR + "/" + n})
wmifwi("missing-all", bundle=lambda r: {})
wmifwi("missing-before-state", bundle=lambda r: {}, state_doc="not json\n")
wmifwi("entry-absent", state_doc=state(work_items={"other": entry()}))
wmifwi("entry-null", state_doc=state(work_items={WI: None}))
wmifwi("entry-empty-dict", state_doc=state(work_items={WI: {}}))
wmifwi("entry-empty-list", state_doc=state(work_items={WI: []}))
wmifwi("entry-zero", state_doc=state(work_items={WI: 0}))
wmifwi("entry-int", state_doc=state(work_items={WI: 5}))
wmifwi("work-items-list", state_doc={"work_items": [WI]})
wmifwi("work-items-absent", state_doc={})
wmifwi("type-null", state_doc=state(work_item_type=None))
wmifwi("type-absent", state_doc=state(work_item_type=Ellipsis))
wmifwi("type-int", state_doc=state(work_item_type=5))
wmifwi("type-bogus", state_doc=state(work_item_type="bogus"))
wmifwi("type-product", state_doc=state(work_item_type="product"), probe=True)
wmifwi("revision-absent", state_doc=state(implementation_revision=Ellipsis, reviewed_implementation_head=Ellipsis))
wmifwi("revision-null", state_doc=state(implementation_revision=None, reviewed_implementation_head=None))
wmifwi("revision-values", state_doc=state(implementation_revision=True, reviewed_implementation_head=7))
wmifwi("declaration-absent", deleted=[DECL_PATH])
wmifwi("declaration-no-implementation-stage", decl=declaration(implementation_stage=None))
wmifwi("declaration-prefix-no-slash", decl=declaration(implementation_stage={
    "protected_paths": IPP, "protected_prefixes": {"src": "code"}, "excluded_paths": IEP, "excluded_prefixes": IEPRE}))
wmifwi("bad-id-with-files", args=[".", "Bad", "v0"], bundle=impl_bundle(".ai-review/Bad/current"),
       state_doc=state(work_items={"Bad": entry(work_item_id="Bad")}))
wmifwi("crash-manifest-is-directory", untracked={CUR + "/MANIFEST.md/x": "x\n"})

# ---------------------------------------------------------------------------------------------
# The closing check
# ---------------------------------------------------------------------------------------------

CLOSE = "_closing_bundle_generation_check"
ARC = ".ai-review/wi/review-bundle.tar.gz"
STALE_HEAD = "stage: plan (revision 3)\nhead: %s\n" % ("0" * 40)


def close(label, stage="plan", wid=WI, kwargs=None, untracked=None, normalize=None, chmod=None,
          bundle_dir=CUR, archive=ARC, **repo_kw):
    return add(CLOSE, label, [".", bundle_dir, archive, stage, wid], kwargs or {},
               repo=repo(untracked=untracked or {}, **repo_kw), normalize=normalize, chmod=chmod)


B = bundle_untracked
close("plan-ok", untracked=B())
close("plan-head-unborn", untracked=B(), kwargs={"setup": [{"git": ["update-ref", "-d", "refs/heads/main"]}]})
close("plan-ok-pin-equal", untracked=dict(B(), **under(PIN, pin_files())))
close("plan-pin-differs", untracked=dict(B(), **under(PIN, pin_files(PLAN + "pinned\n"))), normalize=TMP_NORMALIZE)
close("plan-pin-plan-missing", untracked=dict(B(), **under(PIN, {"docs/registry.json": "{}\n"})))
close("plan-pin-plan-unreadable", untracked=dict(B(), **under(PIN, pin_files())), chmod={PIN + "/docs/plan.md": "0o000"})
close("plan-pin-is-file", untracked=dict(B(), **{PIN: "x\n"}))
close("plan-pin-explicit-differs", kwargs={"pin_dir": ".ai-review/wi/p2"},
      untracked=dict(B(), **under(".ai-review/wi/p2", pin_files(PLAN + "x\n"))), normalize=TMP_NORMALIZE)
close("plan-pin-explicit-absent", kwargs={"pin_dir": ".ai-review/wi/p2"},
      untracked=dict(B(), **under(PIN, pin_files(PLAN + "x\n"))))
close("plan-pin-files-copy-differs", untracked=dict(
    B(inputs={"extra": {"files/docs/plan.md": PLAN + "copy\n"}}), **under(PIN, pin_files())))
close("plan-test-results-stale-head", untracked=B(inputs={"test_results": STALE_HEAD}))
close("plan-test-results-stale-revision", untracked=B(inputs={"test_results": "stage: plan (revision 2)\nhead: %s\n" % F["head"]}))
close("plan-test-results-empty", untracked=B(inputs={"test_results": ""}))
close("plan-test-results-not-utf8", untracked=B(inputs={"test_results": b"stage: plan (revision 3)\n\xff\n"}))
close("plan-test-results-digits-over-limit", untracked=B(inputs={"test_results": "stage: plan (revision %s)\n" % ("9" * 4301)}))
close("plan-test-results-unicode-digits", untracked=B(inputs={"test_results": "stage: plan (revision \u0663)\nhead: %s\n" % F["head"]}))
close("plan-test-results-impl-evidence", untracked=B(inputs={"test_results": "all green\n"}))
close("plan-pin-checked-before-test-results", untracked=dict(
    B(inputs={"test_results": STALE_HEAD}), **under(PIN, pin_files(PLAN + "x\n"))), normalize=TMP_NORMALIZE)
close("plan-no-item-skips-checks", wid=None, untracked=dict(
    B(inputs={"test_results": STALE_HEAD}), **under(PIN, pin_files(PLAN + "x\n"))))
close("plan-unknown-item", untracked=B(), state_doc=state(work_items={}))
close("plan-metadata-bad-id", wid="Bad", untracked=B())
close("plan-revision-moved", untracked=B(), extra_c1={"docs/plan.md": "# Plan (Revision 4)\n\nbody\n",
                                                      "docs/registry.json": jtext(dict(REGISTRY, plan_revision=4))})
close("no-manifest", untracked=B(drop=("MANIFEST.md",)))
close("manifest-without-bundle-id", untracked=B(change={"MANIFEST.md": "work_item_id: wi\n"}))
close("manifest-bundle-id-uppercase", untracked=B(change={"MANIFEST.md": "bundle_id: %s\n" % HEX.upper()}))
close("manifest-not-utf8", untracked=B(change={"MANIFEST.md": b"bundle_id: " + HEX.encode() + b"\n\xff\n"}))
close("manifest-two-bundle-ids", untracked=B(change={"MANIFEST.md": "bundle_id: %s\nbundle_id: %s\n" % (HEX, "a" * 64)}))
close("ondisk-extra-file", untracked=B(change={"notes.txt": "x\n"}))
close("ondisk-changed-file", untracked=B(change={"DIFF.patch": "other\n"}))
close("ondisk-symlink", untracked=B(), kwargs={"setup": [{"symlink": {"path": CUR + "/link", "target": "PLAN.md"}}]})
close("ondisk-foreign-bundle-id", untracked=B(change={"DIFF.patch": "bundle_id: %s\n" % HEX}))
close("archive-lacks-file", untracked=B(archive_files={k: v for k, v in generated("plan")[0].items() if k != "DIFF.patch"}))
close("archive-extra-file", untracked=B(archive_files=dict(generated("plan")[0], **{"x.txt": b"x\n"})))
close("archive-other-root", untracked=dict(B(archive=False), **{ARC: b64(targz(generated("plan")[0], root="other"))}))
close("archive-missing", untracked=B(archive=False))
close("archive-garbage", untracked=dict(B(archive=False), **{ARC: "not an archive\n"}))
close("archive-empty-file", untracked=dict(B(archive=False), **{ARC: ""}))
close("archive-is-directory", untracked=dict(B(archive=False), **{ARC + "/x": "x\n"}))
close("archive-uncompressed-tar", untracked=dict(B(archive=False), **{ARC: b64(gzip.decompress(generated("plan")[1]))}))
close("archive-unreadable", untracked=B(), chmod={ARC: "0o000"})
close("all-three-differ", untracked=B(change={"notes.txt": "x\n"},
                                       archive_files=dict(generated("plan")[0], **{"y.txt": b"y\n"})))
close("bundle-dir-absent", bundle_dir=".ai-review/wi/nowhere", untracked=B())
# the implementation and post-fix stages
IB = lambda **kw: bundle_untracked(stage="implementation", **kw)  # noqa: E731
for stage in ("implementation", "post-fix"):
    s = "impl" if stage == "implementation" else "postfix"
    close(s + "-ok", stage=stage, untracked=IB())
    close(s + "-summary-stale", stage=stage, untracked=IB(inputs={"summary": "implementation_revision: 1\n"}))
    close(s + "-summary-missing-line", stage=stage, untracked=IB(inputs={"summary": "done\n"}))
    close(s + "-active-item", stage=stage, wid=None, untracked=IB())
    close(s + "-no-active-item", stage=stage, wid=None, untracked=IB(), state_doc=state(active=Ellipsis))
close("impl-active-null", stage="implementation", wid=None, untracked=IB(), state_doc=state(active=None))
close("impl-active-int", stage="implementation", wid=None, untracked=IB(), state_doc=state(active=5))
close("impl-active-list", stage="implementation", wid=None, untracked=IB(), state_doc=state(active=["wi"]))
close("impl-active-dict", stage="implementation", wid=None, untracked=IB(), state_doc=state(active={"wi": 1}))
close("impl-active-other", stage="implementation", wid=None, untracked=IB(), state_doc=state(active="other"))
close("impl-active-empty-str", stage="implementation", wid=None, untracked=IB(), state_doc=state(active=""))
close("impl-item-absent", stage="implementation", wid="other", untracked=IB())
close("impl-entry-null", stage="implementation", untracked=IB(), state_doc=state(work_items={WI: None}))
close("impl-entry-empty", stage="implementation", untracked=IB(), state_doc=state(work_items={WI: {}}))
close("impl-entry-empty-list", stage="implementation", untracked=IB(), state_doc=state(work_items={WI: []}))
close("impl-entry-int", stage="implementation", untracked=IB(), state_doc=state(work_items={WI: 5}))
close("impl-entry-str", stage="implementation", untracked=IB(), state_doc=state(work_items={WI: "x"}))
close("impl-revision-null", stage="implementation", untracked=IB(), state_doc=state(implementation_revision=None))
close("impl-revision-true", stage="implementation", untracked=IB(inputs={"summary": "implementation_revision: 1\n"}),
      state_doc=state(implementation_revision=True))
close("impl-revision-str", stage="implementation", untracked=IB(), state_doc=state(implementation_revision="2"))
close("impl-summary-not-utf8", stage="implementation", untracked=IB(inputs={"summary": b"implementation_revision: 2\n\xff"}))
close("impl-summary-digits-over-limit", stage="implementation",
      untracked=IB(inputs={"summary": "implementation_revision: %s\n" % ("1" * 4301)}))
close("impl-work-items-list", stage="implementation", untracked=IB(), state_doc={"work_items": []})
close("impl-work-items-absent", stage="implementation", untracked=IB(), state_doc={"active_work_item_id": WI})
close("impl-state-invalid", stage="implementation", untracked=IB(), state_doc="{\n")
close("impl-mismatch-skips-state", stage="implementation", untracked=IB(change={"x.txt": "x\n"}), state_doc="{\n")
close("functional-review-stage", stage="functional-review", untracked=B())
close("unknown-stage", stage="bogus", untracked=B())
close("plan-stage-of-impl-bundle", untracked=IB())
close("impl-stage-of-plan-bundle", stage="implementation", untracked=B())

# ---------------------------------------------------------------------------------------------
# finalize_bundle_generation
# ---------------------------------------------------------------------------------------------

FIN = "finalize_bundle_generation"
MARKER = ".ai-review/wi/REJECTED"


def fin(label, stage="plan", wid=WI, untracked=None, chmod=None, bundle_dir=CUR, archive=ARC, normalize=None,
        kwargs=None, **repo_kw):
    return add(FIN, label, [".", bundle_dir, archive, stage, wid], kwargs or {},
               repo=repo(untracked=untracked or {}, **repo_kw), chmod=chmod, normalize=normalize)


fin("ok-clears-marker", untracked=dict(B(), **{MARKER: "REJECTED: old\n"}))
fin("ok-no-marker", untracked=B())
fin("ok-no-item-keeps-marker", wid=None, untracked=dict(B(), **{MARKER: "REJECTED: old\n"}))
fin("ok-marker-is-directory", untracked=dict(B(), **{MARKER + "/x": "x\n"}))
fin("ok-marker-dangling-symlink", untracked=B(), kwargs={"setup": [{"symlink": {"path": MARKER, "target": "nowhere"}}]})
fin("error-no-manifest", untracked=dict(B(drop=("MANIFEST.md",)), **{MARKER: "REJECTED: old\n"}))
fin("error-no-item", wid=None, untracked=B(drop=("MANIFEST.md",)))
fin("mismatch-no-item", wid=None, untracked=B(change={"notes.txt": "x\n"}))
fin("withdrawn", untracked=B(change={"notes.txt": "x\n"}))
fin("withdrawn-with-old-marker", untracked=dict(B(change={"notes.txt": "x\n"}), **{MARKER: "REJECTED: old\n"}))
fin("withdrawn-test-results-stale", untracked=B(inputs={"test_results": STALE_HEAD}))
fin("withdrawn-pin-differs", untracked=dict(B(), **under(PIN, pin_files(PLAN + "x\n"))), normalize=TMP_NORMALIZE)
fin("withdrawn-impl-summary-stale", stage="implementation", untracked=IB(inputs={"summary": "implementation_revision: 9\n"}))
fin("ok-impl", stage="implementation", untracked=IB())
fin("ok-postfix-active", stage="post-fix", wid=None, untracked=IB())
fin("mismatch-impl-no-active", stage="implementation", wid=None, untracked=IB(), state_doc=state(active=None))
fin("withdraw-resolves-own-bundle", bundle_dir="other/current", archive="other/review-bundle.tar.gz",
    untracked=dict(B(root="other", change={"notes.txt": "x\n"}), **B()))
fin("withdraw-fails-remove-archive", bundle_dir="other/current", archive="other/review-bundle.tar.gz",
    untracked=dict(B(root="other", change={"notes.txt": "x\n"}), **B(archive=False), **{ARC + "/x": "x\n"}))
fin("withdraw-fails-remove-manifest", bundle_dir="other/current", archive="other/review-bundle.tar.gz",
    untracked=dict(B(root="other", change={"notes.txt": "x\n"}), **B(drop=("MANIFEST.md",)),
                   **{CUR + "/MANIFEST.md/x": "x\n"}))
fin("withdraw-fails-quarantine", bundle_dir="other/current", archive="other/review-bundle.tar.gz",
    untracked=dict(B(root="other", change={"notes.txt": "x\n"}), **{MARKER: "old\n"}))
fin("withdraw-fails-marker-write", untracked=dict(B(change={"notes.txt": "x\n"}), **{MARKER + "/x": "x\n"}))
fin("withdraw-flat-layout", bundle_dir="other/current", archive="other/review-bundle.tar.gz",
    untracked=dict(B(root="other", change={"notes.txt": "x\n"}), **B(root=".ai-review")))
fin("withdraw-bad-id", wid="Bad", untracked=B(change={"notes.txt": "x\n"}))
fin("raises-archive-missing", untracked=B(archive=False))
fin("raises-unknown-item", untracked=B(), state_doc=state(work_items={}))

# ---------------------------------------------------------------------------------------------
# finalize_staged_plan_bundle_generation
# ---------------------------------------------------------------------------------------------

STAGED = "finalize_staged_plan_bundle_generation"
LIVE_OLD = {CUR + "/PLAN.md": "old plan\n", CUR + "/MANIFEST.md": "old manifest\n", ARC: "old archive\n",
            PIN + "/docs/plan.md": "old pin\n", ".ai-review/wi/AMENDMENT_DIFF.patch": "old diff\n",
            ".ai-review/wi/CHANGES_SINCE_REVIEW.md": "old changes\n"}


def staging(pin=True, plan=PLAN, inputs=None, **kw):
    out = B(root=STG, inputs=inputs, **kw)
    if pin:
        out.update(under(STG_PIN, pin_files(plan)))
    return out


def staged(label, token=TOKEN, wid=WI, untracked=None, chmod=None, normalize=None, defect=None, kwargs=None,
           **repo_kw):
    return add(STAGED, label, [".", wid, token], kwargs or {}, repo=repo(untracked=untracked or {}, **repo_kw),
               chmod=chmod, normalize=normalize, defect=defect)


staged("ok-replaces-live", untracked=dict(staging(), **LIVE_OLD, **{MARKER: "REJECTED: old\n"}))
staged("ok-no-live", untracked=staging())
staged("ok-without-pin", untracked=staging(pin=False))
staged("ok-moves-amendment-and-changes", untracked=dict(staging(), **LIVE_OLD, **{
    STG + "/AMENDMENT_DIFF.patch": "new diff\n", STG + "/CHANGES_SINCE_REVIEW.md": "new changes\n"}))
staged("ok-leaves-other-leftovers", untracked=dict(staging(), **{".ai-review/wi/current.old-x/f": "x\n"}))
staged("failed-mismatch", untracked=dict(staging(change={"notes.txt": "x\n"}), **LIVE_OLD, **{MARKER: "m\n"}))
staged("failed-pin-differs", untracked=dict(staging(plan=PLAN + "x\n"), **LIVE_OLD), normalize=TMP_NORMALIZE)
staged("failed-test-results-stale", untracked=dict(staging(inputs={"test_results": STALE_HEAD}), **LIVE_OLD))
staged("failed-no-manifest", untracked=dict(staging(drop=("MANIFEST.md",)), **LIVE_OLD))
staged("failed-staging-absent", untracked=LIVE_OLD)
staged("failed-archive-missing", untracked=dict(staging(archive=False), **LIVE_OLD))
staged("failed-archive-garbage", untracked=dict(staging(archive=False), **{STG + "/review-bundle.tar.gz": "junk\n"}))
staged("failed-unknown-item", untracked=staging(), state_doc=state(work_items={}))
staged("failed-state-invalid", untracked=staging(), state_doc="{\n")
staged("state-float-pinned-divergence", untracked=staging(), state_doc=jtext(state(score=1)).replace('"score": 1', '"score": 1.5'),
       defect="DIV-FLOAT")
# the document is changed in the worktree only, so HEAD (and the bundle's recorded head) stay as generated
staged("state-lone-surrogate-pinned-divergence", untracked=staging(), defect="DIV-LONE-SURROGATE",
       unstaged={STATE_PATH: jtext(state(note="XX")).replace('"note": "XX"', '"note": "\\ud800"')})
staged("state-nesting-1001-pinned-divergence", untracked=staging(), defect="DIV-NESTING",
       unstaged={STATE_PATH: jtext(state(deep="XX")).replace('"deep": "XX"', '"deep": ' + "[" * 1001 + "0" + "]" * 1001)})
staged("failed-head-unborn", untracked=staging(), kwargs={"setup": [{"git": ["update-ref", "-d", "refs/heads/main"]}]})
staged("failed-pin-unreadable", untracked=staging(), chmod={STG_PIN + "/docs/plan.md": "0o000"})
staged("failed-discard-fails", untracked=dict(staging(change={"notes.txt": "x\n"}), **LIVE_OLD),
       chmod={STG_CUR: "0o555"})
staged("promotion-fails", untracked=dict(staging(), **LIVE_OLD), chmod={".ai-review/wi": "0o555"})
staged("ok-then-marker-is-directory", untracked=dict(staging(), **{MARKER + "/x": "x\n"}))
for label, token in [("empty", ""), ("short", TOKEN[:-1]), ("long", TOKEN + "0"), ("upper", TOKEN.upper()),
                     ("non-hex", "g" * 32), ("int", 5), ("null", None), ("list", [TOKEN]),
                     ("trailing-newline", TOKEN + "\n"), ("trailing-space", TOKEN + " "),
                     ("leading-newline", "\n" + TOKEN), ("path", "../" + TOKEN[3:])]:
    staged("token-" + label, token=token, untracked=staging())
for label, wid in [("bad", "Bad"), ("empty", ""), ("traversal", "../x"), ("trailing-newline", WI + "\n")]:
    staged("id-" + label, wid=wid, untracked=staging())
staged("id-bad-before-token", wid="Bad", token="", untracked=staging())
staged("other-token-staging", token="f" * 32, untracked=dict(staging(), **LIVE_OLD))


def main():
    out = pathlib.Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    for old in out.glob("fg1-*"):
        if old.name not in CASES:
            shutil.rmtree(old)
    for cid, (case, files) in CASES.items():
        d = out / cid
        if d.exists():
            shutil.rmtree(d / "input", ignore_errors=True)
        d.mkdir(exist_ok=True)
        (d / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
        if files is not None:
            harness.store_tree(d / "input", files)
    print(len(CASES), "cases")


if __name__ == "__main__":
    main()
