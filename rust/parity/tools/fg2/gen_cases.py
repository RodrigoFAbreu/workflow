#!/usr/bin/env python3
"""Slice FG2's function cases (`fg2-*`): `write_changes_since_review`, the two stage builders,
`_collect_sections`, the two diffs, `read_stage_baseline` and its checked body, and the
pin-sourced plan-stage functions (`_snapshot_pin` and the two `*_from_pin`).

Each case's fixture is an `input/` tree plus, where git is reached, the harness's `repo` fixture.
The values a fixture must agree with (a commit's SHA inside a committed state, the
`review_content_id` a stage baseline records) are computed here, by the frozen Python, on a scratch
copy of the fixture built exactly as the harness builds it (`materialise_tree`, `build_repo`,
`hermetic_env`): the harness's commits are deterministic, so the SHAs and ids hold in every run.

Usage: gen_cases.py SCRATCH   (writes rust/parity/cases/fg2-*, replacing earlier ones)"""
import copy
import json
import os
import shutil
import subprocess
import sys
import tempfile
import types
from pathlib import Path

WT = Path(__file__).resolve().parents[4]
PARITY = WT / "rust/parity"
CASES = PARITY / "cases"
sys.path.insert(0, str(PARITY))
import parity  # noqa: E402

SCRATCH = None
WRITTEN = []

PLAN_ROLE = "MANUAL_EXTERNAL_PLAN_REVIEW"
IMPL_ROLE = "MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW"
STATE = "docs/ai-workflow/WORKFLOW_STATE.json"
DECL = "docs/ai-workflow/registry/wi-artifacts.json"
R1, R2, R3 = "1" * 64, "2" * 64, "3" * 64


# ------------------------------------------------------------------------------- case writing

def write_case(cid, fn, args, kwargs=None, files=None, repo=None, chmod=None, defect=None, desc=""):
    cid = "fg2-" + cid
    assert cid not in WRITTEN, cid
    WRITTEN.append(cid)
    d = CASES / cid
    if d.exists():
        shutil.rmtree(d)
    d.mkdir()
    case = {
        "id": cid, "kind": "function", "description": desc,
        "function": {
            "python": "parity_wrappers.fg2_" + fn.lstrip("_"),
            "rust_op": "fg2." + fn,
            "rust_shim": ["{RUST_TARGET}/workflow-core-parity-shim"],
        },
        "args": args, "kwargs": kwargs or {}, "cwd_tree": True, "env": {}, "normalize": [],
    }
    if repo is not None:
        case["repo"] = repo
    if chmod:
        case["chmod"] = chmod
    if defect:
        case["defect"] = defect
    (d / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=False) + "\n")
    if files:
        parity.store_tree(str(d / "input"), files)


# ------------------------------------------------------------------------------- scratch oracle

def built(files, repo):
    """Materialise a fixture as the harness does; returns (tmp, cwd, env, labels)."""
    tmp = Path(tempfile.mkdtemp(prefix="gen-", dir=SCRATCH))
    home, cwd, stored = tmp / "home", tmp / "cwd", tmp / "stored"
    home.mkdir()
    cwd.mkdir()
    (home / "empty-gitconfig").write_bytes(b"")
    stored.mkdir()
    if files:
        parity.store_tree(str(stored), files)
    parity.materialise_tree(str(stored), str(cwd))
    env = parity.hermetic_env(types.SimpleNamespace(env={}), home, {"GIT_CEILING_DIRECTORIES": str(tmp)})
    labels = {}
    if repo is not None:
        labels = parity.sha_labels(parity.build_repo("gen", parity.parse_repo("gen", repo), str(cwd), env))
    return tmp, cwd, env, labels


def shas(repo):
    tmp, _cwd, _env, labels = built({}, repo)
    shutil.rmtree(tmp)
    return labels


def oracle(files, repo, code):
    """Run `code` (it prints one JSON value) with the frozen Python in the built fixture."""
    tmp, cwd, env, _labels = built(files, repo)
    try:
        proc = subprocess.run(
            [sys.executable, "-c", "import sys; sys.path.insert(0, %r)\n" % str(parity.python_scripts()) + code],
            cwd=cwd, env=env, capture_output=True, text=True,
        )
        if proc.returncode != 0:
            raise RuntimeError(proc.stderr)
        return json.loads(proc.stdout)
    finally:
        subprocess.run(["chmod", "-R", "u+rwx", str(tmp)], check=False)
        shutil.rmtree(tmp)


def plan_rcid(files, repo, pin, revision, cls, base="base", wtype="process"):
    return oracle(files, repo, f"""
import json, workflow_fingerprint as fp
from pathlib import Path
from types import MappingProxyType as P
c = json.loads({json.dumps(json.dumps(cls))})
d, _ = fp.compute_review_content_id_plan_stage_from_pin(Path('.'), Path({pin!r}), {base!r}, {wtype!r}, 'wi',
    {revision!r}, frozenset(c['protected_paths']), P(dict(c['excluded_paths'])), P(dict(c['excluded_prefixes'])))
print(json.dumps(d))
""")


def impl_rcid(files, repo, head, cls, base="base", wtype="process"):
    return oracle(files, repo, f"""
import json, workflow_fingerprint as fp
from pathlib import Path
from types import MappingProxyType as P
c = json.loads({json.dumps(json.dumps(cls))})
d, _ = fp.compute_review_content_id_implementation_stage_at_commit(Path('.'), {base!r}, {head!r}, {wtype!r}, 'wi',
    *(P(dict(c[k])) for k in ('protected_paths', 'protected_prefixes', 'excluded_paths', 'excluded_prefixes')))
print(json.dumps(d))
""")


# ------------------------------------------------------------------------------- fixture parts

def dumps(value):
    return json.dumps(value, indent=2) + "\n"


def canonical(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":")) + "\n"


def verdict_text(role, status, rcid, work_item="wi", extra="## Findings\n\n- one finding\n"):
    head = "# Review feedback\n\nStatus: %s\n" % status
    if work_item is not None:
        head += "Work item: %s\n" % work_item
    head += "Reviewer role: %s\nReviewed review_content_id: %s\n\n" % (role, rcid)
    return head + extra


PLAN_CLS = {
    "protected_paths": ["docs/plan.md", "docs/registry.json"],
    "excluded_paths": {STATE: "state"},
    "excluded_prefixes": {".ai-review/": "review"},
}
IMPL_CLS = {
    "protected_paths": {},
    "protected_prefixes": {"src/": "source", "tests/": "tests"},
    "excluded_paths": {STATE: "state", DECL: "declaration", "README.md": "readme"},
    "excluded_prefixes": {".ai-review/": "review"},
}
IMPL_DECL = {"implementation_stage": IMPL_CLS}


def baseline_dir(role):
    return ".ai-review/wi/review-baselines/" + role + "/"


def record(role, rcid, *, verdict="REVISE", revision=1, head=None, cls=None, **over):
    rec = {
        "schema_version": 1, "state_revision": 5, "work_item_id": "wi", "role": role,
        "verdict": verdict, "review_content_id": rcid, "bundle_id": None, "revision": revision,
        "reviewed_implementation_head": head, "classification": cls, "recorded_at": "2026-12-01T00:00:00Z",
    }
    rec.update(over)
    return rec


PIN_OLD = {"docs/plan.md": "# Plan (Revision 1)\n\nStep one.\nStep two.\n", "docs/registry.json": '{"plan_revision": 1}\n'}
PIN_NEW = {"docs/plan.md": "# Plan (Revision 2)\n\nStep one.\nStep two, changed.\nStep three.\n",
           "docs/registry.json": '{"plan_revision": 2}\n'}

PLAN_REPO = {"commits": [
    {"id": "c0", "tag": "base", "message": "base\n",
     "files": {"README.md": "readme\n", "docs/plan.md": PIN_OLD["docs/plan.md"]}},
]}


def plan_state(**item):
    wi = {"base_commit": "base", "work_item_type": "process"}
    wi.update(item)
    return dumps({"work_items": {"wi": wi}})


def pin_files(prefix, pin):
    return {prefix + rel: text for rel, text in pin.items()}


def plan_baseline_files(rcid=None, *, rec_over=None, verdict=None, pin=PIN_OLD, state=None, revision=1,
                        status="REVISE"):
    """A plan-stage manual baseline over `pin` (rcid recomputed by the frozen Python when None)."""
    files = pin_files(baseline_dir(PLAN_ROLE) + "pin/", pin)
    files[STATE] = state if state is not None else plan_state(consumed_plan_review_content_ids=["0" * 64])
    if rcid is None:
        rcid = plan_rcid(files, PLAN_REPO, baseline_dir(PLAN_ROLE) + "pin", revision, PLAN_CLS)
    rec = record(PLAN_ROLE, rcid, verdict=status, revision=revision, cls=copy.deepcopy(PLAN_CLS))
    rec.update(rec_over or {})
    files[baseline_dir(PLAN_ROLE) + "BASELINE.json"] = canonical(rec)
    files[baseline_dir(PLAN_ROLE) + "VERDICT.md"] = (
        verdict if verdict is not None else verdict_text(PLAN_ROLE, status, rcid))
    if state is None:
        files[STATE] = plan_state(consumed_plan_review_content_ids=[rcid])
    return files, rcid


# The implementation fixture: base, a reviewed head h1, the record commit of round 1 (its state
# names h1), then h2; the working tree changes src/app.py again.
def impl_repo(record_state_item=None, record_message=None, extra_commits=()):
    base = [
        {"id": "c0", "tag": "base", "message": "base\n", "files": {
            "README.md": "readme\n", "src/app.py": "v1\n", "src/keep.py": "keep\n",
            DECL: dumps(IMPL_DECL)}},
        {"id": "h1", "message": "round one\n", "files": {
            "src/app.py": "v2\n", "tests/test_app.py": "t1\n", "README.md": "readme 2\n"}},
    ]
    h1 = shas({"commits": base})["h1"]
    item = {"base_commit": "base", "work_item_type": "process", "reviewed_implementation_head": h1,
            "implementation_revision": 1}
    if record_state_item is not None:
        item = record_state_item(item, h1)
    commits = base + [
        {"id": "r1", "message": record_message or (
            "chore(workflow): bundle generation record wi\n\n"
            "Workflow-Bundle-Generation-Record: wi/1\nWorkflow-Work-Item: wi\n"),
         "files": {STATE: dumps({"work_items": {"wi": item}})}},
        {"id": "h2", "message": "round two\n", "files": {"src/app.py": "v3\n", "src/new.py": "new\n"}},
        *extra_commits,
    ]
    repo = {"commits": commits, "unstaged": {"src/app.py": "v4\n"}}
    return repo, h1


def impl_state(**over):
    wi = {"base_commit": "base", "work_item_type": "process", "implementation_revision": 2}
    wi.update(over)
    return dumps({"work_items": {"wi": wi}})


def with_state(repo, state_text):
    repo = copy.deepcopy(repo)
    repo["unstaged"][STATE] = state_text
    return repo


def impl_baseline_files(repo, h1, *, rcid=None, cls=None, rec_over=None, verdict=None, status="REVISE",
                        revision=1):
    cls = copy.deepcopy(cls if cls is not None else IMPL_CLS)
    files = {}
    if rcid is None:
        rcid = impl_rcid(files, repo, h1, cls)
    rec = record(IMPL_ROLE, rcid, verdict=status, revision=revision, head=h1, cls=cls)
    rec.update(rec_over or {})
    files[baseline_dir(IMPL_ROLE) + "BASELINE.json"] = canonical(rec)
    files[baseline_dir(IMPL_ROLE) + "VERDICT.md"] = (
        verdict if verdict is not None else verdict_text(IMPL_ROLE, status, rcid))
    return files, rcid


# ------------------------------------------------------------------------------- _snapshot_pin

def gen_snapshot_pin():
    fn = "_snapshot_pin"
    base = {"pin/a.md": "alpha\n", "pin/sub/b.bin": b"\x00\x01\xff", "pin/empty": "",
            "pin/link": {"symlink": "a.md"}, "pin/dangling": {"symlink": "nowhere"},
            "pin/dirlink": {"symlink": "sub"}, "pin/x.sh": "#!/bin/sh\n"}
    exec_case = dict(base)
    rows = [
        ("plain-file", "a.md", {}, None),
        ("nested-binary", "sub/b.bin", {}, None),
        ("empty-file", "empty", {}, None),
        ("absent", "missing.md", {}, None),
        ("directory", "sub", {}, None),
        ("link-to-file", "link", {}, None),
        ("dangling-link", "dangling", {}, None),
        ("link-to-dir", "dirlink", {}, None),
        ("absolute-absent", "/nonexistent/fg2", {}, None),
        ("dot-dot", "../pin/a.md", {}, None),
        ("rel-int", 7, {}, None),
        ("rel-null", None, {}, None),
        ("rel-list", ["a.md"], {}, None),
        ("rel-bool", True, {}, None),
    ]
    for name, rel, kw, chmod in rows:
        write_case("snap-" + name, fn, [".", "pin", rel], kw, files=base, chmod=chmod)
    write_case("snap-unreadable", fn, [".", "pin", "a.md"], files=base, chmod={"pin/a.md": "0o000"})
    write_case("snap-pin-missing", fn, [".", "nopin", "a.md"], files=base)
    # the executable bit: git asked first (no repository: the default, true), then the owner bit
    write_case("snap-exec-no-repo", fn, [".", "pin", "x.sh"], files=exec_case, chmod={"pin/x.sh": "0o755"})
    write_case("snap-exec-group-only", fn, [".", "pin", "x.sh"], files=exec_case, chmod={"pin/x.sh": "0o654"})
    repo = {"commits": [{"message": "c\n", "files": {"README.md": "r\n"}}]}
    write_case("snap-exec-repo", fn, [".", "pin", "x.sh"], files=exec_case, repo=repo, chmod={"pin/x.sh": "0o755"})
    write_case("snap-exec-filemode-false", fn, [".", "pin", "x.sh"], {"setup": [{"git": ["config", "core.fileMode", "false"]}]},
               files=exec_case, repo=repo, chmod={"pin/x.sh": "0o755"})
    write_case("snap-exec-filemode-yes", fn, [".", "pin", "x.sh"], {"setup": [{"git": ["config", "core.fileMode", "yes"]}]},
               files=exec_case, repo=repo, chmod={"pin/x.sh": "0o755"})
    write_case("snap-filemode-false-plain", fn, [".", "pin", "a.md"], {"setup": [{"git": ["config", "core.fileMode", "false"]}]},
               files=exec_case, repo=repo)
    write_case("snap-unreadable-exec-filemode-false", fn, [".", "pin", "x.sh"],
               {"setup": [{"git": ["config", "core.fileMode", "false"]}]},
               files=exec_case, repo=repo, chmod={"pin/x.sh": "0o311"})


# ------------------------------------------------------------------------------- manifest from pin

def gen_manifest_from_pin():
    fn = "compute_review_content_manifest_plan_stage_from_pin"
    pin = {"pin/docs/plan.md": "plan\n", "pin/docs/registry.json": "{}\n", "pin/a": "a", "pin/b": "b",
           "pin/sub/c": "c", "pin/l": {"symlink": "a"}, "pin/z.sh": "z"}
    rows = [
        ("empty", []),
        ("one", ["docs/plan.md"]),
        ("sorted", ["docs/registry.json", "docs/plan.md", "a"]),
        ("duplicates", ["a", "a", "b"]),
        ("absent", ["a", "missing"]),
        ("absent-first-sorted", ["zz", "a"]),
        ("directory-member", ["sub"]),
        ("link-member", ["l"]),
        ("dict-keys", {"b": 1, "a": 2}),
        ("str-chars", "ab"),
        ("int-members", [2, 1]),
        ("null-member", [None]),
        ("int-not-iterable", 5),
        ("unhashable-member", [["a"]]),
        ("nested", ["sub/c", "a"]),
    ]
    for name, protected in rows:
        write_case("man-" + name, fn, [".", "pin", protected], files=pin)
    write_case("man-exec", fn, [".", "pin", ["z.sh", "a"]], files=pin, chmod={"pin/z.sh": "0o700"})
    write_case("man-unreadable", fn, [".", "pin", ["a", "b"]], files=pin, chmod={"pin/b": "0o000"})
    write_case("man-pin-missing", fn, [".", "nopin", ["a"]], files=pin)


# ------------------------------------------------------------------------------- id from pin

def gen_id_from_pin():
    fn = "compute_review_content_id_plan_stage_from_pin"
    files = {"pin/docs/plan.md": "plan\n", "pin/docs/registry.json": "{}\n", "pin/x.sh": "x"}
    repo = {"commits": [{"id": "c0", "tag": "base", "message": "base\n", "files": {"README.md": "r\n"}},
                        {"id": "next", "message": "next\n", "files": {"README.md": "r2\n"}}]}
    protected = ["docs/plan.md", "docs/registry.json"]
    ep = {STATE: "state", "docs/other.md": "o"}
    epx = {".ai-review/": "r", "app/": "a"}

    def args(**over):
        a = {"base": "base", "work_item_type": "process", "work_item_id": "wi", "plan_revision": 2,
             "protected": protected, "excluded_paths": ep, "excluded_prefixes": epx}
        a.update(over)
        return [".", "pin", a["base"], a["work_item_type"], a["work_item_id"], a["plan_revision"],
                a["protected"], a["excluded_paths"], a["excluded_prefixes"]]

    rows = [
        ("ok", args()),
        ("ok-product", args(work_item_type="product")),
        ("base-full-sha", args(base="{{sha:base}}")),
        ("base-head", args(base="HEAD")),
        ("base-branch", args(base="main")),
        ("base-unknown", args(base="nope")),
        ("base-int", args(base=7)),
        ("base-null", args(base=None)),
        ("bad-id", args(work_item_id="Bad/Id")),
        ("id-int", args(work_item_id=3)),
        ("id-empty", args(work_item_id="")),
        ("bad-type", args(work_item_type="milestone")),
        ("type-null", args(work_item_type=None)),
        ("bad-id-and-type", args(work_item_id="-x", work_item_type="x")),
        ("revision-null", args(plan_revision=None)),
        ("revision-str", args(plan_revision="2")),
        ("revision-bool", args(plan_revision=True)),
        ("revision-big", args(plan_revision=10 ** 30)),
        ("revision-list", args(plan_revision=[1, {"b": 2, "a": 1}])),
        ("protected-empty", args(protected=[])),
        ("protected-absent", args(protected=["docs/plan.md", "docs/gone.md"])),
        ("protected-exec", args(protected=["x.sh"])),
        ("excluded-empty", args(excluded_paths={}, excluded_prefixes={})),
        ("excluded-pairs-int-keys", args(excluded_paths=[[2, "b"], [1, "a"]])),
        ("excluded-pairs-mixed-keys", args(excluded_paths=[["a", 1], [1, "b"]])),
        ("excluded-pairs-bool-int", args(excluded_prefixes=[[True, 1], [1, 2], [None, 3]])),
        ("excluded-not-iterable", args(excluded_paths=4)),
        ("excluded-bad-pair", args(excluded_prefixes=[["a", "b", "c"]])),
        ("protected-dict", args(protected={"docs/plan.md": 1})),
        ("bad-id-base-unknown", args(work_item_id="X", base="nope")),
        ("base-unknown-protected-absent", args(base="nope", protected=["gone"])),
    ]
    for name, a in rows:
        chmod = {"pin/x.sh": "0o755"} if name == "protected-exec" else None
        write_case("id-" + name, fn, a, files=files, repo=repo, chmod=chmod)
    write_case("id-no-repo", fn, args(), files=files)


# ------------------------------------------------------------------------------- baseline reader

def both_readers(name, files, repo, role, *, wi="wi", kwargs=None, chmod=None, defect=None):
    write_case("rbc-" + name, "_read_stage_baseline_checked", [".", wi, role], kwargs, files=files, repo=repo,
               chmod=chmod, defect=defect)
    write_case("rb-" + name, "read_stage_baseline", [".", wi, role], kwargs, files=files, repo=repo,
               chmod=chmod, defect=defect)


def gen_plan_baselines():
    ok, rcid = plan_baseline_files()
    bd = baseline_dir(PLAN_ROLE)
    both_readers("plan-ok", ok, PLAN_REPO, PLAN_ROLE)

    def mutate(name, changes=(), removes=(), rec=None, state=None, role=PLAN_ROLE, kwargs=None, chmod=None,
               defect=None, wi="wi", raw_record=None):
        files = dict(ok)
        for r in removes:
            for k in [k for k in files if k == r or k.startswith(r + "/")]:
                del files[k]
        files.update(dict(changes))
        if rec is not None or raw_record is not None:
            data = json.loads(files[bd + "BASELINE.json"])
            if rec is not None:
                data.update(rec)
                for k in [k for k, v in rec.items() if v is DROP]:
                    del data[k]
                files[bd + "BASELINE.json"] = canonical(data)
            if raw_record is not None:
                files[bd + "BASELINE.json"] = raw_record
        if state is not None:
            files[STATE] = state
        both_readers(name, files, PLAN_REPO, role, kwargs=kwargs, chmod=chmod, defect=defect, wi=wi)

    # known to the state, each way
    mutate("plan-known-binding", state=plan_state(plan_review_binding={"consumed": {"review_content_id": rcid}}))
    mutate("plan-known-approval", state=plan_state(plan_approval={"approved_review_content_id": rcid}))
    mutate("plan-unknown-round", state=plan_state(consumed_plan_review_content_ids=[R1]))
    mutate("plan-approve-ledger", rec={"verdict": "APPROVE", "bundle_id": R2},
           changes={bd + "VERDICT.md": verdict_text(PLAN_ROLE, "APPROVE", rcid)},
           state=plan_state(plan_review_stages={PLAN_ROLE: {"bundle_id": R2}}))
    mutate("plan-approve-ledger-other-bundle", rec={"verdict": "APPROVE", "bundle_id": R2},
           changes={bd + "VERDICT.md": verdict_text(PLAN_ROLE, "APPROVE", rcid)},
           state=plan_state(plan_review_stages={PLAN_ROLE: {"bundle_id": R3}}))
    mutate("plan-approve-ledger-null-bundle", rec={"verdict": "APPROVE"},
           changes={bd + "VERDICT.md": verdict_text(PLAN_ROLE, "APPROVE", rcid)},
           state=plan_state(plan_review_stages={PLAN_ROLE: {}}))
    mutate("plan-consumed-not-list", state=plan_state(consumed_plan_review_content_ids=5))
    mutate("plan-consumed-str", state=plan_state(consumed_plan_review_content_ids=rcid))
    # the role and the directories
    mutate("unknown-role", role="LOCAL_MODEL_PLAN_REVIEW")
    mutate("role-typo", role="manual_external_plan_review")
    mutate("no-item-dir", removes=[".ai-review"])
    mutate("no-root", removes=[".ai-review/wi/review-baselines"], changes={".ai-review/wi/keep": "k"})
    mutate("no-role-dir", removes=[bd.rstrip("/")], changes={".ai-review/wi/review-baselines/keep": "k"})
    mutate("role-dir-symlink", removes=[bd.rstrip("/")],
           changes={**{"real/" + k[len(bd):]: v for k, v in ok.items() if k.startswith(bd)},
                    bd.rstrip("/"): {"symlink": "../../../real"}})
    mutate("root-is-file", removes=[".ai-review/wi/review-baselines"],
           changes={".ai-review/wi/review-baselines": "file"})
    mutate("wi-other-id", wi="other")
    mutate("record-missing", removes=[bd + "BASELINE.json"])
    mutate("verdict-missing", removes=[bd + "VERDICT.md"])
    mutate("record-symlink", removes=[bd + "BASELINE.json"],
           changes={bd + "real.json": ok[bd + "BASELINE.json"], bd + "BASELINE.json": {"symlink": "real.json"}})
    mutate("verdict-symlink", removes=[bd + "VERDICT.md"],
           changes={bd + "v.md": ok[bd + "VERDICT.md"], bd + "VERDICT.md": {"symlink": "v.md"}})
    mutate("record-is-dir", removes=[bd + "BASELINE.json"], changes={bd + "BASELINE.json/x": "x"})
    mutate("record-unreadable", chmod={bd + "BASELINE.json": "0o000"})
    # the record
    mutate("record-not-json", raw_record="{not json\n")
    mutate("record-empty", raw_record="")
    mutate("record-not-utf8", raw_record=b'{"a": "\xff"}\n')
    mutate("record-list", raw_record="[]\n")
    mutate("record-crlf", raw_record=ok[bd + "BASELINE.json"].replace("\n", "\r\n"))
    mutate("record-extra-key", rec={"extra": 1})
    mutate("record-missing-key", rec={"recorded_at": DROP})
    mutate("record-dup-key-last-wins", raw_record=ok[bd + "BASELINE.json"][:-2] + ',"verdict":"BLOCK"}\n')
    mutate("schema-2", rec={"schema_version": 2})
    mutate("schema-true", rec={"schema_version": True})
    mutate("schema-str", rec={"schema_version": "1"})
    mutate("record-other-item", rec={"work_item_id": "other"})
    mutate("record-other-role", rec={"role": IMPL_ROLE})
    mutate("verdict-block", rec={"verdict": "BLOCK"})
    mutate("verdict-null", rec={"verdict": None})
    mutate("verdict-list", rec={"verdict": ["REVISE"]})
    mutate("state-revision-zero", rec={"state_revision": 0})
    mutate("state-revision-str", rec={"state_revision": "5"})
    mutate("state-revision-bool", rec={"state_revision": True})
    mutate("revision-negative", rec={"revision": -1})
    mutate("revision-big", rec={"revision": 10 ** 25})
    mutate("rcid-upper", rec={"review_content_id": rcid.upper()})
    mutate("rcid-short", rec={"review_content_id": rcid[:63]})
    mutate("rcid-int", rec={"review_content_id": 1})
    mutate("bundle-id-int", rec={"bundle_id": 3})
    mutate("bundle-id-str", rec={"bundle_id": "any text"})
    mutate("recorded-at-null", rec={"recorded_at": None})
    mutate("classification-list", rec={"classification": []})
    mutate("classification-extra", rec={"classification": dict(PLAN_CLS, protected_prefixes={})})
    mutate("classification-impl-keys", rec={"classification": IMPL_CLS})
    mutate("plan-head-set", rec={"reviewed_implementation_head": "a" * 40})
    mutate("record-float-divergence", raw_record=ok[bd + "BASELINE.json"].replace('"state_revision":5', '"state_revision":5.0'),
           defect="DIV-FLOAT")
    # VERDICT.md
    mutate("verdict-other-role", changes={bd + "VERDICT.md": verdict_text(IMPL_ROLE, "REVISE", rcid)})
    mutate("verdict-other-status", changes={bd + "VERDICT.md": verdict_text(PLAN_ROLE, "APPROVE", rcid)})
    mutate("verdict-other-rcid", changes={bd + "VERDICT.md": verdict_text(PLAN_ROLE, "REVISE", R1)})
    mutate("verdict-other-item", changes={bd + "VERDICT.md": verdict_text(PLAN_ROLE, "REVISE", rcid, "other")})
    mutate("verdict-no-item", changes={bd + "VERDICT.md": verdict_text(PLAN_ROLE, "REVISE", rcid, None)})
    mutate("verdict-no-rcid", changes={bd + "VERDICT.md": "Status: REVISE\nReviewer role: %s\n" % PLAN_ROLE})
    mutate("verdict-not-utf8", changes={bd + "VERDICT.md": verdict_text(PLAN_ROLE, "REVISE", rcid).encode() + b"\xff\n"})
    mutate("verdict-crlf", changes={bd + "VERDICT.md": verdict_text(PLAN_ROLE, "REVISE", rcid).replace("\n", "\r\n")})
    # the state
    mutate("state-missing", removes=[STATE])
    mutate("state-not-json", state="{\n")
    mutate("state-work-items-list", state=dumps({"work_items": []}))
    mutate("state-no-work-items", state=dumps({}))
    mutate("state-item-absent", state=dumps({"work_items": {"other": {}}}))
    mutate("state-item-list", state=dumps({"work_items": {"wi": ["x"]}}))
    mutate("state-no-base", state=dumps({"work_items": {"wi": {"work_item_type": "process",
                                                                "consumed_plan_review_content_ids": [rcid]}}}))
    mutate("state-no-type", state=dumps({"work_items": {"wi": {"base_commit": "base",
                                                                "consumed_plan_review_content_ids": [rcid]}}}))
    mutate("state-bad-type", state=plan_state(work_item_type="milestone", consumed_plan_review_content_ids=[rcid]))
    mutate("state-type-int", state=plan_state(work_item_type=1, consumed_plan_review_content_ids=[rcid]))
    mutate("state-base-unknown", state=plan_state(base_commit="nope", consumed_plan_review_content_ids=[rcid]))
    mutate("state-base-full-sha", state=plan_state(base_commit=shas(PLAN_REPO)["base"],
                                                   consumed_plan_review_content_ids=[rcid]))
    # the pin
    mutate("pin-missing", removes=[bd + "pin"])
    mutate("pin-symlink", changes={bd + "pin/docs/link": {"symlink": "plan.md"}})
    mutate("pin-dir-symlink", removes=[bd + "pin"], changes={
        **{"realpin/" + k[len(bd + "pin/"):]: v for k, v in ok.items() if k.startswith(bd + "pin/")},
        bd + "pin": {"symlink": "../../../../realpin"}})
    mutate("pin-changed", changes={bd + "pin/docs/plan.md": "# Plan (Revision 1)\n\nchanged\n"})
    mutate("pin-extra-file", changes={bd + "pin/docs/extra.md": "x\n"})
    mutate("pin-absent-protected", removes=[bd + "pin/docs/registry.json"])
    mutate("pin-empty", removes=[bd + "pin"], kwargs={"setup": [{"mkdir": bd + "pin"}]})
    mutate("pin-unreadable-file", chmod={bd + "pin/docs/plan.md": "0o000"})
    # the classification shapes the recompute reads (recomputed by Python with the same shapes)
    for cname, cls in (("cls-protected-dict", dict(PLAN_CLS, protected_paths={"docs/plan.md": 1, "docs/registry.json": 2})),
                       ("cls-pairs-int-keys", dict(PLAN_CLS, excluded_paths=[[2, "b"], [1, "a"]])),
                       ("cls-protected-str", dict(PLAN_CLS, protected_paths="")),
                       ("cls-not-iterable", dict(PLAN_CLS, excluded_prefixes=3))):
        files = pin_files(bd + "pin/", PIN_OLD)
        files[STATE] = plan_state()
        try:
            rc = plan_rcid(files, PLAN_REPO, bd + "pin", 1, cls)
        except RuntimeError:
            rc = R3
        files[bd + "BASELINE.json"] = canonical(record(PLAN_ROLE, rc, cls=cls))
        files[bd + "VERDICT.md"] = verdict_text(PLAN_ROLE, "REVISE", rc)
        files[STATE] = plan_state(consumed_plan_review_content_ids=[rc])
        both_readers(cname, files, PLAN_REPO, PLAN_ROLE)
    # a bad id: the checked body reads the paths the id names; the reader refuses it first
    both_readers("id-invalid", ok, PLAN_REPO, PLAN_ROLE, wi="Wi")
    write_case("rb-id-int", "read_stage_baseline", [".", 5, PLAN_ROLE], files=ok, repo=PLAN_REPO)
    write_case("rb-id-null", "read_stage_baseline", [".", None, PLAN_ROLE], files=ok, repo=PLAN_REPO)


DROP = object()


def gen_impl_baselines():
    repo, h1 = impl_repo()
    repo = with_state(repo, impl_state())
    bfiles, rcid = impl_baseline_files(repo, h1)
    bd = baseline_dir(IMPL_ROLE)
    labels = shas(repo)
    both_readers("impl-ok", bfiles, repo, IMPL_ROLE)

    def mutate(name, rec=None, changes=None, state=None, the_repo=None, cls=None, defect=None, raw=None):
        files = dict(bfiles)
        r = copy.deepcopy(the_repo or repo)
        if cls is not None:
            try:
                rc = impl_rcid({}, r, h1, cls)
            except RuntimeError:
                rc = R3
            files = impl_baseline_files(r, h1, rcid=rc, cls=cls)[0]
        if rec is not None:
            data = json.loads(files[bd + "BASELINE.json"])
            data.update(rec)
            files[bd + "BASELINE.json"] = canonical(data)
        if raw is not None:
            files[bd + "BASELINE.json"] = raw
        files.update(changes or {})
        if state is not None:
            r = with_state(r, state)
        both_readers(name, files, r, IMPL_ROLE, defect=defect)

    mutate("impl-revise-newer-round", rec={"revision": 3})
    mutate("impl-revise-same-round", rec={"revision": 2})
    mutate("impl-revise-no-current", state=impl_state(implementation_revision=None))
    mutate("impl-revise-current-bool", state=impl_state(implementation_revision=True))
    mutate("impl-approve-ledger", rec={"verdict": "APPROVE", "bundle_id": R2, "revision": 9},
           changes={bd + "VERDICT.md": verdict_text(IMPL_ROLE, "APPROVE", rcid)},
           state=impl_state(implementation_review_stages={IMPL_ROLE: {"bundle_id": R2}}))
    mutate("impl-approve-no-ledger", rec={"verdict": "APPROVE"},
           changes={bd + "VERDICT.md": verdict_text(IMPL_ROLE, "APPROVE", rcid)})
    mutate("impl-head-null", rec={"reviewed_implementation_head": None})
    mutate("impl-head-short", rec={"reviewed_implementation_head": h1[:39]})
    mutate("impl-head-upper", rec={"reviewed_implementation_head": h1.upper()})
    mutate("impl-head-unknown", rec={"reviewed_implementation_head": "f" * 40})
    side = copy.deepcopy(repo)
    side["commits"].append({"id": "side", "branch": "side", "message": "side\n", "files": {"src/app.py": "side\n"}})
    side["checkout"] = "main"
    side_sha = shas(side)["side"]
    mutate("impl-head-not-ancestor", rec={"reviewed_implementation_head": side_sha}, the_repo=side)
    mutate("impl-head-is-h2", rec={"reviewed_implementation_head": labels["h2"]})
    mutate("impl-type-int", state=impl_state(work_item_type=2))
    mutate("impl-type-bad", state=impl_state(work_item_type="x"))
    mutate("impl-base-unknown", state=impl_state(base_commit="nope"))
    mutate("impl-classification-plan-keys", rec={"classification": PLAN_CLS})
    mutate("impl-cls-int-prefix-first", cls=dict(IMPL_CLS, protected_prefixes=[[1, "x"], ["src/", "s"]]))
    mutate("impl-cls-int-prefix-after-match", cls=dict(IMPL_CLS, protected_prefixes=[["src/", "s"], ["tests/", "t"], [1, "x"]]))
    mutate("impl-cls-null-excluded-prefix", cls=dict(IMPL_CLS, excluded_prefixes=[[None, "x"]]))
    mutate("impl-cls-protected-path-list", cls=dict(IMPL_CLS, protected_paths=[["src/app.py", "a"]],
                                                    protected_prefixes={}))
    mutate("impl-cls-unclassified", cls=dict(IMPL_CLS, protected_prefixes={"src/": "s"}))
    mutate("impl-rcid-mismatch", rec={"review_content_id": R1},
           changes={bd + "VERDICT.md": verdict_text(IMPL_ROLE, "REVISE", R1)})
    mutate("impl-record-float-divergence", raw=bfiles[bd + "BASELINE.json"].replace('"revision":1', '"revision":1.0'),
           defect="DIV-FLOAT")


# ------------------------------------------------------------------------------- the diffs

def gen_plan_pin_diff():
    fn = "_plan_pin_diff"
    old = {"old/docs/plan.md": PIN_OLD["docs/plan.md"], "old/docs/registry.json": PIN_OLD["docs/registry.json"]}
    new = {"new/docs/plan.md": PIN_NEW["docs/plan.md"], "new/docs/registry.json": PIN_NEW["docs/registry.json"]}
    rows = [
        ("changed", {**old, **new}, None, None),
        ("identical", {**old, **{"new/" + k[4:]: v for k, v in old.items()}}, None, None),
        ("added", {**old, **{"new/" + k[4:]: v for k, v in old.items()}, "new/docs/added.md": "added\n"}, None, None),
        ("removed", {**old, "new/docs/plan.md": PIN_OLD["docs/plan.md"]}, None, None),
        ("nested-sort", {"old/b/x": "1\n", "old/a/y": "2\n", "old/a.md": "3\n",
                         "new/b/x": "1b\n", "new/a/y": "2b\n", "new/a.md": "3b\n", "new/a-b": "4\n"}, None, None),
        ("binary", {"old/f.bin": b"\x00\x01\x02", "new/f.bin": b"\x00\x01\x03\xff"}, None, None),
        ("no-newline", {"old/f": "a", "new/f": "b"}, None, None),
        ("empty-added", {"old/k": "k\n", "new/k": "k\n", "new/empty": ""}, None, None),
        ("empty-removed", {"old/empty": "", "new/k": "k\n"}, None, None),
        ("names-odd", {"old/sp ace.md": "1\n", "old/é.md": "1\n", 'old/q"uote': "1\n",
                       "new/sp ace.md": "2\n", "new/é.md": "2\n", 'new/q"uote': "2\n"}, None, None),
        ("name-newline", {"old/a\nb": "1\n", "new/a\nb": "2\n"}, None, None),
        ("crlf", {"old/f": "a\r\nb\r\n", "new/f": "a\nb\n"}, None, None),
        ("large-context", {"old/f": "".join("%d\n" % i for i in range(30)),
                           "new/f": "".join(("%d\n" % i) if i not in (3, 25) else "x\n" for i in range(30))}, None, None),
        ("old-missing", new, None, None),
        ("new-missing", old, None, None),
        ("old-is-file", {**new, "old": "file"}, None, None),
        ("new-has-symlink", {**old, **new, "new/docs/l": {"symlink": "plan.md"}}, None, None),
        ("old-dir-symlink", {**new, "real/docs/plan.md": "x\n", "old": {"symlink": "real"}}, None, None),
        ("new-subdir-symlink", {**old, **new, "real/x": "x\n", "new/docs/sub": {"symlink": "../../real"}}, None, None),
    ]
    for name, files, chmod, kw in rows:
        write_case("ppd-" + name, fn, ["old", "new"], kw, files=files, chmod=chmod)
    write_case("ppd-exec-change", fn, ["old", "new"], files={"old/f.sh": "x\n", "new/f.sh": "x\n"},
               chmod={"new/f.sh": "0o755"})
    write_case("ppd-exec-added", fn, ["old", "new"], files={"old/k": "k\n", "new/k": "k\n", "new/f.sh": "x\n"},
               chmod={"new/f.sh": "0o755"})
    write_case("ppd-both-empty", fn, ["old", "new"], {"setup": [{"mkdir": "old"}, {"mkdir": "new"}]})
    write_case("ppd-old-empty", fn, ["old", "new"], {"setup": [{"mkdir": "old"}]}, files={"new/a": "a\n"})
    write_case("ppd-same-dir", fn, ["old", "old"], files=old)
    write_case("ppd-unreadable-file", fn, ["old", "new"], files={**old, **new}, chmod={"new/docs/plan.md": "0o000"})
    write_case("ppd-nonutf8-name-divergence", fn, ["old", "new"], files={b"old/\xff.md": "1\n", b"new/\xff.md": "2\n"},
               defect="DIV-FG2-PIN-NONUTF8")


IMPL_SETS = [{}, {"src/": "s", "tests/": "t"}, {STATE: "s", DECL: "d", "README.md": "r"}, {".ai-review/": "r"}]


def gen_implementation_diff():
    fn = "_implementation_diff"
    repo, h1 = impl_repo()
    labels = shas(repo)
    sets = copy.deepcopy(IMPL_SETS)
    rows = [
        ("from-h1", "{{sha:h1}}", sets, sets, repo),
        ("from-base", "{{sha:base}}", sets, sets, repo),
        ("from-head-clean", "{{sha:h2}}", sets, sets, dict(repo, unstaged={})),
        ("excluded-only", "{{sha:h2}}", sets, sets, dict(repo, unstaged={"README.md": "changed\n"})),
        ("unclassified-only", "{{sha:h2}}", sets, sets, dict(repo, unstaged={"other.txt": "x\n"})),
        ("untracked-protected", "{{sha:h2}}", sets, sets, dict(repo, unstaged={}, untracked={"src/u.py": "u\n"})),
        ("deleted-protected", "{{sha:h2}}", sets, sets, dict(repo, unstaged={}, deleted=["src/keep.py"])),
        ("staged-protected", "{{sha:h2}}", sets, sets, dict(repo, unstaged={}, staged={"src/s.py": "s\n"})),
        ("protected-old-only", "{{sha:base}}", [{"README.md": "r"}, {}, {}, {}], [{}, {}, {}, {"": "all"}], repo),
        ("protected-new-only", "{{sha:base}}", [{}, {}, {}, {"": "all"}], [{"tests/test_app.py": "t"}, {}, {}, {}], repo),
        ("both-unclassified", "{{sha:base}}", [{}, {}, {}, {}], [{}, {}, {}, {}], repo),
        ("partial-classification", "{{sha:base}}", [{}, {"src/": "s"}, {}, {}], [{}, {}, {}, {}], repo),
        ("old-int-prefix", "{{sha:h2}}", [{}, [[1, "x"]], {}, {}], sets, repo),
        ("new-int-prefix-after-match", "{{sha:h2}}", sets, [{}, [["src/", "s"], [1, "x"]], {}, {}], repo),
        ("new-bool-excluded-prefix", "{{sha:h2}}", [{}, {}, {}, {}], [{}, {}, {}, [[True, "x"]]], dict(repo, unstaged={"README.md": "c\n"})),
        ("int-protected-path-key", "{{sha:h2}}", [[[1, "x"]], {}, {}, {}], sets, repo),
        ("head-unknown", "f" * 40, sets, sets, repo),
        ("head-garbage", "not a rev", sets, sets, repo),
        ("head-dash", "--cached", sets, sets, repo),
    ]
    for name, head, old_sets, new_sets, r in rows:
        write_case("impd-" + name, fn, [".", head, old_sets, new_sets], repo=r)
    odd = copy.deepcopy(repo)
    odd["commits"].append({"id": "odd", "message": "odd\n", "files": {
        "src/sp ace.py": "1\n", "src/é.py": "1\n", "src/bin.dat": {"base64": "AAEC"}}})
    odd["unstaged"] = {"src/sp ace.py": "2\n", "src/é.py": "2\n", "src/bin.dat": {"base64": "AAED/w=="}}
    write_case("impd-odd-names", fn, [".", "{{sha:odd}}", sets, sets], repo=odd)
    write_case("impd-no-repo", fn, [".", "f" * 40, sets, sets])
    exe = copy.deepcopy(repo)
    exe["unstaged"] = {}
    write_case("impd-mode-change", fn, [".", "{{sha:h2}}", sets, sets], repo=exe, chmod={"src/app.py": "0o755"})
    del labels, h1


# ------------------------------------------------------------------------------- _collect_sections

def gen_collect_sections():
    fn = "_collect_sections"
    basis = {"basis": {"previous_id": R1, "previous_revision": 1, "extra_lines": [], "findings": "f",
                       "diff": "diff --git a b\n\xff"}}
    rows = [
        ("plan-both-basis", "plan", {"LOCAL_MODEL_PLAN_REVIEW": basis, PLAN_ROLE: basis}),
        ("plan-no-basis", "plan", {"LOCAL_MODEL_PLAN_REVIEW": {"no_basis": "no previous review of this stage is recorded"},
                                   PLAN_ROLE: {"no_basis": "the previous round cannot be identified"}}),
        ("plan-value-error", "plan", {"LOCAL_MODEL_PLAN_REVIEW": {"raise": ["ValueError", "bad pin"]}, PLAN_ROLE: basis}),
        ("plan-key-error", "plan", {"LOCAL_MODEL_PLAN_REVIEW": basis, PLAN_ROLE: {"raise": ["KeyError", "base_commit"]}}),
        ("plan-missing-role", "plan", {"LOCAL_MODEL_PLAN_REVIEW": basis}),
        ("impl-both-raise", "implementation", {"LOCAL_MODEL_IMPLEMENTATION_REVIEW": {"raise": ["RuntimeError", "git diff failed (2): x"]},
                                               IMPL_ROLE: {"raise": ["TypeError", "t"]}}),
        ("impl-mixed", "implementation", {"LOCAL_MODEL_IMPLEMENTATION_REVIEW": {"no_basis": "no previous review of this stage is recorded"},
                                          IMPL_ROLE: basis}),
        ("impl-none", "implementation", {}),
    ]
    for name, stage, specs in rows:
        write_case("cs-" + name, fn, [stage, specs])


# ------------------------------------------------------------------------------- plan stage changes

STG = ".ai-review/wi/current.staging-t"
OUT = STG + "/CHANGES_SINCE_REVIEW.md"
OUTGOING = ".ai-review/wi/current"
OPIN = ".ai-review/wi/.pin"
SPIN = ".ai-review/wi/.pin.staging-t"
FEEDBACK = ".ai-review/wi/feedback/REVIEW_FEEDBACK.md"


def plan_manifest(rcid, *, stage="plan", wi="wi", revision=2):
    lines = ["# MANIFEST.md"]
    if stage is not None:
        lines.append("stage: %s" % stage)
    if wi is not None:
        lines.append("work_item_id: %s" % wi)
    if revision is not None:
        lines.append("plan_revision: %s" % revision)
    if rcid is not None:
        lines.append("review_content_id: %s" % rcid)
    return "\n".join(lines) + "\n"


def plan_fixture(*, baseline=True, consumed=True, feedback=True):
    """Outgoing round R1 (consumed by the state), staging round R2, the manual baseline over PIN_OLD."""
    files = {}
    rc = None
    if baseline:
        files, rc = plan_baseline_files()
    consumed_ids = ([R1] if consumed else []) + ([rc] if rc else [])
    files[STATE] = plan_state(consumed_plan_review_content_ids=consumed_ids)
    files.update(pin_files(OPIN + "/", PIN_OLD))
    files.update(pin_files(SPIN + "/", PIN_NEW))
    files[OUTGOING + "/MANIFEST.md"] = plan_manifest(R1, revision=1)
    files[STG + "/current/MANIFEST.md"] = plan_manifest(R2, revision=2)
    if feedback:
        files[FEEDBACK] = verdict_text("LOCAL_MODEL_PLAN_REVIEW", "REVISE", R1, extra="## Findings\n\n- local finding\n\n\n")
    return files, rc


def plan_call(kind):
    if kind == "write":
        return ("write_changes_since_review", [".", "wi", "plan", OUT],
                {"outgoing_bundle_dir": OUTGOING, "outgoing_pin_dir": OPIN, "staging_pin_dir": SPIN})
    return ("_plan_stage_changes", [".", "wi", OUT, OUTGOING, OPIN, SPIN], {})


def gen_plan_stage():
    full, rc = plan_fixture()

    def emit(name, files, *, kinds=("write", "direct"), kwargs=None, chmod=None, args_over=None, defect=None):
        for kind in kinds:
            fn, args, kw = plan_call(kind)
            kw = dict(kw)
            kw.update(kwargs or {})
            if args_over and kind in args_over:
                args, kw = args_over[kind](args, kw)
            write_case(("pw-" if kind == "write" else "ps-") + name, fn, args, kw, files=files,
                       repo=PLAN_REPO, chmod=chmod, defect=defect)

    def variant(**changes):
        files = dict(full)
        for k, v in changes.items():
            k = {"state": STATE, "new": STG + "/current/MANIFEST.md", "old": OUTGOING + "/MANIFEST.md",
                 "feedback": FEEDBACK, "live": ".ai-review/wi/CHANGES_SINCE_REVIEW.md", "out": OUT}.get(k, k)
            if v is None:
                files = {p: c for p, c in files.items() if p != k and not p.startswith(k + "/")}
            else:
                files[k] = v
        return files

    emit("both-sections", full)
    # A pin file whose name is not UTF-8 refuses the whole call (D-007); a stale file already at out_path stays.
    nonutf8 = variant(out="stale\n")
    nonutf8[(SPIN + "/docs/").encode() + b"\xff.md"] = "2\n"
    emit("nonutf8-staging", nonutf8,
         kinds=("write",), defect="DIV-FG2-PIN-NONUTF8")
    emit("new-manifest-absent", variant(new=None))
    emit("new-manifest-implementation", variant(new=plan_manifest(R2, stage="implementation")))
    emit("new-manifest-other-item", variant(new=plan_manifest(R2, wi="other")))
    emit("new-manifest-no-rcid", variant(new=plan_manifest(None)))
    emit("new-manifest-no-revision", variant(new=plan_manifest(R2, revision=None)))
    emit("new-manifest-unreadable", full, chmod={STG + "/current/MANIFEST.md": "0o000"})
    emit("new-manifest-not-utf8", variant(new=plan_manifest(R2).encode() + b"\xff\n"))
    emit("old-manifest-absent", variant(old=None))
    emit("old-manifest-other-item", variant(old=plan_manifest(R1, wi="other", revision=1)))
    emit("old-manifest-implementation", variant(old=plan_manifest(R1, stage="implementation", revision=1)))
    emit("old-manifest-no-rcid", variant(old=plan_manifest(None, revision=1)))
    emit("old-manifest-no-revision", variant(old=plan_manifest(R1, revision=None)))
    emit("old-manifest-is-dir", variant(old=None, **{OUTGOING + "/MANIFEST.md/x": "x"}))
    emit("old-not-consumed", variant(state=plan_state(consumed_plan_review_content_ids=[rc])))
    emit("old-consumed-by-binding", variant(state=plan_state(consumed_plan_review_content_ids=[rc],
                                                             plan_review_binding={"consumed": {"review_content_id": R1}})))
    emit("consumed-int", variant(state=plan_state(consumed_plan_review_content_ids=7)))
    emit("consumed-str-chars", variant(state=plan_state(consumed_plan_review_content_ids="abc")))
    emit("state-item-list", variant(state=dumps({"work_items": {"wi": [1]}})))
    emit("state-item-empty-list", variant(state=dumps({"work_items": {"wi": []}})))
    emit("state-missing", variant(state=None))
    emit("feedback-absent", variant(feedback=None))
    emit("feedback-other-id", variant(feedback=verdict_text("LOCAL_MODEL_PLAN_REVIEW", "REVISE", R3)))
    emit("feedback-symlink", variant(feedback={"symlink": "../../../fb.md"}, **{"fb.md": verdict_text("x", "REVISE", R1)}))
    emit("outgoing-pin-missing", variant(**{OPIN: None}))
    emit("staging-pin-missing", variant(**{SPIN: None}))
    emit("staging-pin-symlink", variant(**{SPIN + "/docs/l": {"symlink": "plan.md"}}))
    emit("outgoing-pin-same", variant(**{SPIN: None, **pin_files(SPIN + "/", PIN_OLD)}))
    # the manual section
    nob, _ = plan_fixture(baseline=False)
    emit("no-baseline", nob)
    emit("no-baseline-no-local", dict(nob, **{STATE: plan_state()}))
    emit("baseline-is-current", variant(new=plan_manifest(rc)))
    emit("baseline-unknown-to-state", variant(state=plan_state(consumed_plan_review_content_ids=[R1])))
    emit("baseline-pin-changed", variant(**{baseline_dir(PLAN_ROLE) + "pin/docs/plan.md": "edited\n"}))
    emit("baseline-verdict-trailing-newlines",
         variant(**{baseline_dir(PLAN_ROLE) + "VERDICT.md": verdict_text(PLAN_ROLE, "REVISE", rc, extra="body\n\n\n")}))
    emit("baseline-float-divergence", variant(**{baseline_dir(PLAN_ROLE) + "BASELINE.json":
                                      full[baseline_dir(PLAN_ROLE) + "BASELINE.json"].replace('"state_revision":5', '"state_revision":5.5')}),
         defect="DIV-FLOAT")
    # the unchanged regeneration shortcut
    same = variant(new=plan_manifest(R1, revision=2))
    live = ".ai-review/wi/CHANGES_SINCE_REVIEW.md"
    emit("same-id-live-names-it", dict(same, **{live: "# header\nreview_content_id: %s\nbody\xff\n" % R1}))
    emit("same-id-live-bytes", dict(same, **{live: b"x\nreview_content_id: " + R1.encode() + b"\n\xff\xfe"}))
    emit("same-id-live-other", dict(same, **{live: "review_content_id: %s\n" % R2}))
    emit("same-id-live-crlf", dict(same, **{live: "review_content_id: %s\r\n" % R1}))
    emit("same-id-live-missing", same)
    emit("same-id-live-symlink", dict(same, **{live: {"symlink": "x.md"}, ".ai-review/wi/x.md": "review_content_id: %s\n" % R1}))
    emit("same-id-live-dir", dict(same, **{live + "/x": "x"}))
    emit("same-id-old-other-item", dict(same, **{OUTGOING + "/MANIFEST.md": plan_manifest(R1, wi="other", revision=1)}))
    # the write's own file handling
    emit("stale-out-removed", variant(new=None, out="stale\n"), kinds=("write",))
    emit("stale-out-replaced", variant(out="stale\n"), kinds=("write",))
    emit("out-is-dir-written", variant(**{OUT + "/x": "x"}), kinds=("write",))
    emit("out-is-dir-removed", variant(new=None, **{OUT + "/x": "x"}), kinds=("write",))
    emit("out-is-dir-failure", variant(**{OUT + "/x": "x"}), kinds=("write",),
         args_over={"write": lambda a, k: (a, dict(k, outgoing_pin_dir=None))})
    emit("out-symlink-written", variant(out={"symlink": "../../target.md"}, **{".ai-review/target.md": "t\n"}),
         kinds=("write",))
    emit("out-symlink-removed", variant(new=None, out={"symlink": "../../target.md"}, **{".ai-review/target.md": "t\n"}),
         kinds=("write",))
    emit("out-parent-readonly-written", full, kinds=("write",), chmod={STG: "0o555"})
    emit("out-parent-readonly-removed", variant(new=None, out="stale\n"), kinds=("write",), chmod={STG: "0o555"})
    emit("out-parent-readonly-failure", variant(out="stale\n"), kinds=("write",), chmod={STG: "0o555"},
         args_over={"write": lambda a, k: (a, dict(k, staging_pin_dir=None))})
    emit("out-parent-missing", full, kinds=("write",),
         args_over={"write": lambda a, k: (a[:3] + [".ai-review/wi/none/CHANGES_SINCE_REVIEW.md"], k)})
    emit("pins-none", full, kinds=("write",),
         args_over={"write": lambda a, k: (a, dict(k, outgoing_pin_dir=None, staging_pin_dir=None))})
    emit("staging-pin-none", full, kinds=("write",),
         args_over={"write": lambda a, k: (a, dict(k, staging_pin_dir=None))})
    emit("bundle-dir-none", full, kinds=("write",),
         args_over={"write": lambda a, k: (a, dict(k, outgoing_bundle_dir=None))})
    emit("stage-unknown", variant(out="stale\n"), kinds=("write",),
         args_over={"write": lambda a, k: (a[:2] + ["functional"] + a[3:], k)})
    emit("stage-int", full, kinds=("write",), args_over={"write": lambda a, k: (a[:2] + [2] + a[3:], k)})
    emit("stage-none", full, kinds=("write",), args_over={"write": lambda a, k: (a[:2] + [None] + a[3:], k)})
    emit("id-invalid", full, args_over={
        "write": lambda a, k: ([a[0], "Bad"] + a[2:], k), "direct": lambda a, k: ([a[0], "Bad"] + a[2:], k)})


# ------------------------------------------------------------------------------- implementation stage changes

def impl_manifest(rcid, *, stage="implementation", wi="wi", head=None):
    lines = ["# MANIFEST.md"]
    if stage is not None:
        lines.append("stage: %s" % stage)
    if wi is not None:
        lines.append("work_item_id: %s" % wi)
    if head is not None:
        lines.append("reviewed_implementation_head: %s" % head)
    if rcid is not None:
        lines.append("review_content_id: %s" % rcid)
    return "\n".join(lines) + "\n"


def impl_call(kind):
    if kind == "write":
        return ("write_changes_since_review", [".", "wi", "implementation", OUT], {"outgoing_bundle_dir": OUTGOING})
    return ("_implementation_stage_changes", [".", "wi", OUT, OUTGOING], {})


def gen_impl_stage():
    repo, h1 = impl_repo()
    repo = with_state(repo, impl_state())
    bfiles, rcid = impl_baseline_files(repo, h1)
    base_files = dict(bfiles)
    base_files[OUTGOING + "/MANIFEST.md"] = impl_manifest(R1, head=h1)
    base_files[STG + "/current/MANIFEST.md"] = impl_manifest(R2)
    base_files[FEEDBACK] = verdict_text("LOCAL_MODEL_IMPLEMENTATION_REVIEW", "REVISE", R1, extra="## Findings\n\n- impl finding\n")

    def emit(name, files=None, the_repo=None, *, kinds=("write", "direct"), chmod=None, defect=None, kwargs=None,
             args_over=None):
        for kind in kinds:
            fn, args, kw = impl_call(kind)
            kw = dict(kw)
            kw.update(kwargs or {})
            if args_over and kind in args_over:
                args, kw = args_over[kind](args, kw)
            write_case(("iw-" if kind == "write" else "is-") + name, fn, args, kw,
                       files=base_files if files is None else files, repo=repo if the_repo is None else the_repo,
                       chmod=chmod, defect=defect)

    def files_with(**changes):
        files = dict(base_files)
        for k, v in changes.items():
            k = {"new": STG + "/current/MANIFEST.md", "old": OUTGOING + "/MANIFEST.md", "feedback": FEEDBACK,
                 "baseline": baseline_dir(IMPL_ROLE).rstrip("/"), "out": OUT}.get(k, k)
            if v is None:
                files = {p: c for p, c in files.items() if p != k and not p.startswith(k + "/")}
            else:
                files[k] = v
        return files

    def state_repo(**over):
        return with_state(repo, impl_state(**over))

    emit("both-sections")
    emit("no-baseline", files_with(baseline=None))
    emit("revision-1-no-baseline", files_with(baseline=None), state_repo(implementation_revision=1))
    emit("revision-1-baseline", None, state_repo(implementation_revision=1))
    emit("revision-str", None, state_repo(implementation_revision="2"))
    emit("revision-bool", None, state_repo(implementation_revision=True))
    emit("revision-null", None, state_repo(implementation_revision=None))
    emit("revision-dict", None, state_repo(implementation_revision={"b": [1, None], "a": "x"}))
    emit("revision-list", None, state_repo(implementation_revision=["r", 2]))
    emit("revision-negative", None, state_repo(implementation_revision=-4))
    emit("revision-3-no-record", None, state_repo(implementation_revision=3))
    emit("revision-big-no-record", None, state_repo(implementation_revision=10 ** 22))
    emit("no-base-commit", None, with_state(repo, dumps({"work_items": {"wi": {"implementation_revision": 2,
                                                                               "work_item_type": "process"}}})))
    emit("base-unknown", None, state_repo(base_commit="nope"))
    emit("state-missing", None, dict(repo, unstaged={"src/app.py": "v4\n"}, deleted=[STATE]))
    emit("state-item-absent", None, with_state(repo, dumps({"work_items": {}})))
    emit("state-item-list", None, with_state(repo, dumps({"work_items": {"wi": [2]}})))
    emit("state-not-json", None, with_state(repo, "{"))
    emit("new-manifest-absent", files_with(new=None))
    emit("new-manifest-no-rcid", files_with(new=impl_manifest(None)))
    emit("new-manifest-plan-stage", files_with(new=impl_manifest(R2, stage="plan")))
    emit("new-manifest-is-baseline", files_with(new=impl_manifest(rcid)))
    emit("old-manifest-absent", files_with(old=None))
    emit("old-manifest-plan", files_with(old=impl_manifest(R1, stage="plan", head=h1)))
    emit("old-manifest-other-item", files_with(old=impl_manifest(R1, wi="other", head=h1)))
    emit("old-manifest-other-head", files_with(old=impl_manifest(R1, head="a" * 40)))
    emit("old-manifest-no-head", files_with(old=impl_manifest(R1)))
    emit("old-manifest-no-rcid", files_with(old=impl_manifest(None, head=h1)))
    emit("old-manifest-replaced-bytes", files_with(old=impl_manifest(R1, head=h1).encode() + b"\xff\n"))
    emit("old-manifest-crlf", files_with(old=impl_manifest(R1, head=h1).replace("\n", "\r\n")))
    emit("old-manifest-stage-nbsp", files_with(old=impl_manifest(R1, head=h1).replace(
        "stage: implementation", "stage: implementation ")))
    emit("feedback-absent", files_with(feedback=None))
    emit("declaration-missing", None, dict(with_state(repo, impl_state()), deleted=[DECL]))
    emit("declaration-no-section", None, dict(with_state(repo, impl_state()), unstaged={
        "src/app.py": "v4\n", STATE: impl_state(), DECL: dumps({"plan_stage": {}})}))
    emit("declaration-unclassifying", None, dict(with_state(repo, impl_state()), unstaged={
        "src/app.py": "v4\n", STATE: impl_state(),
        DECL: dumps({"implementation_stage": dict(IMPL_CLS, protected_prefixes={"tests/": "t"})})}))
    emit("id-invalid", args_over={"write": lambda a, k: ([a[0], "Bad"] + a[2:], k),
                                  "direct": lambda a, k: ([a[0], "Bad"] + a[2:], k)})
    # the record commit's state
    for name, transform in (
        ("record-head-short", lambda item, h: dict(item, reviewed_implementation_head=h[:12])),
        ("record-head-null", lambda item, h: dict(item, reviewed_implementation_head=None)),
        ("record-head-missing", lambda item, h: {k: v for k, v in item.items() if k != "reviewed_implementation_head"}),
        ("record-head-is-base", None),
    ):
        if transform is None:
            r0, _ = impl_repo()
            base_sha = shas(r0)["base"]
            r, _ = impl_repo(lambda item, h: dict(item, reviewed_implementation_head=base_sha))
        else:
            r, _ = impl_repo(transform)
        emit(name, None, with_state(r, impl_state()))
    r, _ = impl_repo(record_message="no trailers\n")
    emit("record-no-trailer", None, with_state(r, impl_state()))
    r, _ = impl_repo(record_message="rec\n\nWorkflow-Bundle-Generation-Record: wi/1\nWorkflow-Work-Item: other\n")
    emit("record-other-item-trailer", None, with_state(r, impl_state()))
    r, _ = impl_repo(record_message="rec\n\nWorkflow-Bundle-Generation-Record: wi/2\nWorkflow-Work-Item: wi\n")
    emit("record-of-revision-2", None, with_state(r, impl_state()))
    emit("record-of-revision-2-current-3", None, with_state(r, impl_state(implementation_revision=3)))
    # an APPROVE the ledger knows: the manual section stands whatever the item's revision is
    approve_files = dict(base_files)
    approve_files.update(impl_baseline_files(repo, h1, status="APPROVE", rec_over={"bundle_id": R2})[0])
    ledger = {"implementation_review_stages": {IMPL_ROLE: {"bundle_id": R2}}}
    for name, value in (("true", True), ("dict", {"b": [1, None], "a": "x"}), ("list", ["r", 2]),
                        ("str", "2"), ("null", None), ("one", 1), ("zero", 0), ("big", 10 ** 22)):
        emit("approve-revision-" + name, approve_files, state_repo(implementation_revision=value, **ledger))
    # the write's own file handling
    emit("stale-out-removed", files_with(new=None, out="stale\n"), kinds=("write",))
    emit("out-parent-readonly", kinds=("write",), chmod={STG: "0o555"})
    emit("bundle-dir-none", kinds=("write",), args_over={"write": lambda a, k: (a, {})})
    emit("out-is-dir", files_with(**{OUT + "/x": "x"}), kinds=("write",))
    emit("pins-given", kinds=("write",), kwargs={"outgoing_pin_dir": "nowhere", "staging_pin_dir": "nowhere"})


def main(argv):
    global SCRATCH
    if len(argv) != 1:
        print(__doc__)
        return 2
    SCRATCH = os.path.abspath(argv[0])
    os.makedirs(SCRATCH, exist_ok=True)
    for d in CASES.glob("fg2-*"):
        shutil.rmtree(d)
    gen_snapshot_pin()
    gen_manifest_from_pin()
    gen_id_from_pin()
    gen_plan_baselines()
    gen_impl_baselines()
    gen_plan_pin_diff()
    gen_implementation_diff()
    gen_collect_sections()
    gen_plan_stage()
    gen_impl_stage()
    print("%d cases" % len(WRITTEN))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
