#!/usr/bin/env python3
"""Build G1 CLI fixtures using the parity repository fixture format."""

import argparse
from copy import deepcopy
import json
import sys
from pathlib import Path

PARITY = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(PARITY))
from parity import store_tree

CASES = PARITY / "cases"
STATE = "docs/ai-workflow/WORKFLOW_STATE.json"
ARTIFACTS = "docs/ai-workflow/registry/wi-artifacts.json"
NONUTF8 = "DIV-G1-NONUTF8-TEXT"
DEFECTS = {}


def source_case(name):
    return json.loads((CASES / name / "case.json").read_text())


def put(helper, scenario, args, *, files=None, repo=None, defect=None,
        env=None, stdin=None, executable=()):
    case_id = f"g1-{helper}-{scenario}"
    folder = CASES / case_id
    folder.mkdir(exist_ok=True)
    spec = {
        "id": case_id, "kind": "cli",
        "argv": {
            "python": ["{PYTHON}", "{PARITY}/adapters/g1/reference.py",
                       "{WF}/scripts/prepare-ai-review.sh", helper, *args],
            "rust": ["{RUST_TARGET}/workflow", "generator", helper, *args],
        },
    }
    if helper == "plan-changes" or env and ({"PARITY_G1_SUBDIR", "PARITY_G1_GIT_DIFF_OPTS"} & env.keys()):
        spec["argv"]["rust"][:0] = ["{PYTHON}", "{PARITY}/adapters/g1/fixture_exec.py"]
    if files:
        spec["cwd_tree"] = True
        tree = folder / "input"
        if not tree.exists():
            store_tree(tree, files)
        for file in executable:
            (tree / file).chmod(0o755)
    if repo is not None:
        spec["repo"] = repo
    if defect:
        spec["defect"] = defect
        DEFECTS.setdefault(defect, []).append(case_id)
    if env:
        spec["env"] = env
    if stdin is not None:
        spec["stdin"] = stdin
    (folder / "case.json").write_text(json.dumps(spec, indent=2, ensure_ascii=True) + "\n")


def simple_state(item):
    return json.dumps({"work_items": {"wi": item}})


def plan_repo(**changes):
    repo = source_case("fg3-abbrev-derive")["repo"]
    del repo["untracked"]
    item = json.loads(repo["commits"][1]["files"][STATE])["work_items"]["wi"]
    item["plan_revision"] = 3
    item.update(changes)
    repo["unstaged"] = {STATE: simple_state(item)}
    return repo


def early_fixture(scenario):
    repo = source_case(f"a2b-publish-{scenario}")["repo"]
    overrides = repo["unstaged"]
    pinned = {}
    for path in [
        "docs/ai-workflow/WORKFLOW_V2_PLAN.md",
        "docs/ai-workflow/registry/wi-registry.json",
    ]:
        content = overrides.get(path)
        if content is None:
            content = next(c["files"][path] for c in reversed(repo["commits"]) if path in c["files"])
        pinned[f"pin/{path}"] = overrides.pop(path, content)
    del repo["untracked"]
    return repo, pinned


def preflight():
    helper = "plan-preflight"
    for scenario, item, base, repo in [
        ("ok", "wi", "v0", plan_repo()),
        ("base", "wi", "", plan_repo()),
        ("base-nonutf8", "wi", "\udcff", plan_repo()),
        ("revision", "wi", "v0", plan_repo(plan_revision=None)),
        ("bool-revision", "wi", "v0", plan_repo(plan_revision=True)),
        ("bad-id", "", "v0", plan_repo()),
        ("unknown", "other", "v0", plan_repo()),
        ("state-missing", "wi", "v0", None),
    ]:
        put(helper, scenario, [item, base, "."], repo=repo)
    put(helper, "malformed-state", ["wi", "v0", "."], files={STATE: "{"})
    put(helper, "invalid-state-type", ["wi", "v0", "."], files={STATE: "[]"})
    put(helper, "nonutf8-id", ["wi\udcfe", "v0", "."])
    put(helper, "missing-arg", ["wi", "v0"])


def early_pin():
    helper = "plan-check-pin"
    for scenario in [
        "anchors-missing", "anchors-malformed", "anchor-id-shape", "registry-malformed",
        "sweep", "declaration", "files-advisory",
    ]:
        repo, pinned = early_fixture(scenario)
        put(helper, scenario, [".", "wi", "pin"], repo=repo, files=pinned)
    repo, _ = early_fixture("ready")
    put(helper, "ready-exemption", [".", "wi", "absent"], repo=repo)
    put(helper, "legacy-exemption", [".", "wi", "absent"],
        files={STATE: simple_state({"governing_workflow_version": "1"})})
    put(helper, "unknown", [".", "wi", "pin"])
    put(helper, "missing-pin", [".", "wi", ""], files={STATE: simple_state(
        {"governing_workflow_version": "2.2"}
    )})
    put(helper, "missing-arg", [".", "wi"])


def guard():
    helper = "implementation-guard"
    for scenario, entry, previous, prior in [
        ("skip", None, "", ""),
        ("new-item", {"reviewed_implementation_head": "head", "implementation_revision": 1}, "", ""),
        ("empty-revision", {"reviewed_implementation_head": "head"}, "old", ""),
        ("same-head", {"reviewed_implementation_head": "head", "implementation_revision": 2}, "head", "٢"),
        ("same-head-refusal", {"reviewed_implementation_head": "head", "implementation_revision": None}, "head", "2"),
        ("step", {"reviewed_implementation_head": "head", "implementation_revision": 3}, "old", "+02"),
        ("step-refusal", {"reviewed_implementation_head": "head", "implementation_revision": 4}, "old", "2"),
        ("step-negative", {"reviewed_implementation_head": "head", "implementation_revision": -1}, "old", "-02"),
        ("unchanged-refusal", {"reviewed_implementation_head": "head", "implementation_revision": True}, "old", "1"),
        ("head-unrecorded", {"implementation_revision": 2}, "", ""),
        ("head-stale", {"work_item_id": "wi", "reviewed_implementation_head": "stale", "implementation_revision": 1}, "", ""),
        ("previous-empty", {"reviewed_implementation_head": "head"}, "", "not-an-integer"),
    ]:
        put(helper, scenario, [".", "wi", "head", previous, prior, "base"],
            files={STATE: simple_state(entry)})
    for scenario, source in [("verified", "ok"), ("interval-refusal", "no-record"),
                             ("interval-exception", "p-int")]:
        original = source_case(f"git5f-interval-{source}")
        repo = original["repo"]
        item = deepcopy(original["args"][1])
        # SHA substitution is available in argv. Substitute the fixture's known
        # recorded commit in the working state without changing the commit DAG.
        labels = json.loads((CASES / f"git5f-interval-{source}" / "expected/meta.json").read_text())
        if item.get("reviewed_implementation_head") == "{{sha:p}}":
            item["reviewed_implementation_head"] = labels["commits"]["p"]
        repo["unstaged"] = {STATE: simple_state(item)}
        put(helper, scenario, [".", "wi", "{{sha:HEAD}}", "older", "1", "{{sha:c0}}"], repo=repo)
        if scenario == "verified":
            refusal_repo = deepcopy(repo)
            declaration = json.loads(refusal_repo["commits"][1]["files"][ARTIFACTS])
            declaration["implementation_stage"]["protected_paths"]["src/float.py"] = 1.5
            refusal_repo["unstaged"][ARTIFACTS] = json.dumps(declaration)
            put(helper, "verification-float", [".", "wi", "{{sha:HEAD}}", "older", "1", "{{sha:c0}}"],
                repo=refusal_repo, defect="DIV-FLOAT")
            put(helper, "verified-fresh-step",
                [".", "wi", "{{sha:HEAD}}", "{{sha:p}}", "0", "{{sha:c0}}"], repo=repo)
    for scenario, state in [("no-state", None), ("bad-json", "{"), ("bad-work-items", '{"work_items":[]}'),
                            ("bad-utf8", b"\xff"), ("float", simple_state(
                                {"reviewed_implementation_head": "head", "implementation_revision": 1.0}
                            ))]:
        defect = "DIV-FLOAT" if scenario == "float" else None
        put(helper, scenario, [".", "wi", "head", "", "", "base"], defect=defect,
            files={STATE: state} if state is not None else None)
    put(helper, "noninteger", [".", "wi", "head", "old", "2.0", "base"],
        files={STATE: simple_state({"reviewed_implementation_head": "head"})})
    put(helper, "nonutf8-previous", [".", "wi", "head", "old\udcfe", "1", "base"],
        defect=NONUTF8, files={STATE: '{"work_items": {}}'})
    put(helper, "nonutf8-text", [".", "wi", "head\udcfe", "", "", "base"], defect=NONUTF8,
        files={STATE: simple_state({"reviewed_implementation_head": "head"})})
    put(helper, "missing-arg", [".", "wi"])


def seed():
    helper = "plan-seed-inputs"
    base = ".ai-review/wi"
    put(helper, "priority", ["repo", "wi", "bundle"], files={
        "repo/bundle/PLAN.md": "untouched",
        f"repo/{base}/plan-inputs/REVIEW_REQUEST.md": b"current input\x00\xff\n",
        f"repo/{base}/current/REVIEW_REQUEST.md": "old input",
        f"repo/{base}/current/TEST_RESULTS.md": "fallback",
    }, executable=(f"repo/{base}/plan-inputs/REVIEW_REQUEST.md",))
    put(helper, "nonutf8-path", [".", "wi", "bundl\udcfe"], files={b"bundl\xfe/marker": ""})
    put(helper, "source-symlink", [".", "wi", "bundle"], files={
        "bundle/marker": "", f"{base}/plan-inputs/REVIEW_REQUEST.md": {"symlink": "missing"}
    })
    put(helper, "not-a-file", [".", "wi", "bundle"], files={
        "bundle/marker": "", f"{base}/current/REVIEW_REQUEST.md/marker": ""
    })
    put(helper, "bad-id", [".", "", ""])
    put(helper, "missing-dir", [".", "wi", "missing"])
    put(helper, "missing-arg", [".", "wi"])


def refresh():
    helper = "plan-refresh-pin"
    put(helper, "overwrite", [".", "wi", "bundle", "pin"], repo=plan_repo(), files={
        "bundle/files/docs/plan.md": "original", "pin/docs/plan.md": b"pinned\xff\n",
        "bundle/files/docs/registry.json": {"symlink": "../../outside"},
        "bundle/outside": "stale link target", "pin/docs/registry.json": "pinned link target",
        "bundle/files/other": "untouched", "pin/docs/mapping.json": "absent in bundle"
    })
    put(helper, "paths-use-different-roots", ["..", "wi", "bundle", "pin"], repo=plan_repo(),
        env={"PARITY_G1_SUBDIR": "sub"}, files={
            "sub/bundle/files/docs/plan.md": "original",
            "pin/docs/plan.md": "pinned",
        })
    put(helper, "absent-copies", [".", "wi", "", ""], repo=plan_repo())
    put(helper, "pin-file-absent", [".", "wi", "bundle", "pin"], repo=plan_repo(),
        files={"bundle/files/docs/plan.md": "original"})
    put(helper, "unknown-item", [".", "other", "bundle", "pin"], repo=plan_repo())
    put(helper, "missing-arg", [".", "wi", "bundle"], repo=plan_repo())


def amendments():
    helper = "plan-amendment-diff"
    args = [".", "wi", "AMENDMENT_DIFF.patch", "bundle/MANIFEST.md"]
    old = {args[2]: "stale\n"}
    put(helper, "nonutf8-item", [".", "wi\udcfe", *args[2:]],
        defect=NONUTF8, files=old | {STATE: simple_state({})})
    manifest = {args[3]: f"review_content_id: {'a' * 64}\n"}
    for scenario, files in [
        ("absent", {}),
        ("stale", old),
        ("bad-json", old | {STATE: "{"}),
        ("bad-utf8", old | {STATE: b"\xff"}),
        ("no-history", old | {STATE: simple_state({"amendment_history": []})}),
        ("empty-item", old | {STATE: simple_state([])}),
        ("closed", old | {STATE: simple_state({"amendment_history": [
            {"amendment_id": "a1"}, {"amendment_id": "a2", "resolved_at_plan_revision": 0}
        ]})}),
        ("dangling-output", {args[2]: {"symlink": "absent"}}),
    ]:
        put(helper, scenario, args, files=files)
    for scenario, base, file_set in [
        ("open", "HEAD~1", old | manifest),
        ("base-no-declaration", "v0", old | manifest),
        ("no-manifest", "HEAD~1", old),
        ("bad-base", "missing-base", old | manifest),
        ("output-directory", "HEAD~1", manifest | {f"{args[2]}/marker": ""}),
    ]:
        repo = plan_repo(amendment_history=[{"amendment_id": "a1"}], amendment_base_commit=base)
        repo["unstaged"]["docs/plan.md"] = "# Plan (Revision 3)\n\nNew content\n"
        put(helper, scenario, args, repo=repo, files=file_set)
    null_base = plan_repo(amendment_history=[{"amendment_id": "a1"}], amendment_base_commit=None)
    declaration = json.loads(null_base["commits"][1]["files"][ARTIFACTS])
    declaration["plan_stage"]["protected_paths"].append(17)
    null_base["unstaged"][ARTIFACTS] = json.dumps(declaration)
    put(helper, "null-base-mixed-paths", args, repo=null_base, files=manifest)
    repo = plan_repo(amendment_history=[{"amendment_id": "a1"}], amendment_base_commit="HEAD~1")
    previous = repo["commits"][1]["files"]
    declaration = json.loads(previous[ARTIFACTS])
    protected = declaration["plan_stage"]["protected_paths"]
    protected.append("docs/old-only.md")
    previous[ARTIFACTS] = json.dumps(declaration) + "\n"
    protected[-1] = "docs/new-only.md"
    repo["unstaged"][ARTIFACTS] = json.dumps(declaration) + "\n"
    for file in ("docs/old-only.md", "docs/new-only.md"):
        previous[file] = "first context line\nsecond context line\nold\ntwo context lines\nend\n"
        repo["unstaged"][file] = previous[file].replace("\nold\n", "\nreplacement\n")
    put(helper, "union-and-diff-opts", args, repo=repo, files=manifest,
        env={"PARITY_G1_GIT_DIFF_OPTS": "--unified=0"})

    broken = deepcopy(repo)
    broken["commits"][1]["files"][ARTIFACTS] = "{"
    put(helper, "malformed-base-declaration", args, repo=broken, files=manifest)
    repo = plan_repo(amendment_history=[{"amendment_id": "a1", "resolved_at_plan_revision": None}])
    put(helper, "missing-base", args, repo=repo, files=manifest)
    put(helper, "bad-history", args, files={STATE: simple_state({"amendment_history": [1]})})
    put(helper, "bad-state-shape", args, files={STATE: "[]"})
    put(helper, "closed-output-directory", args, files={f"{args[2]}/marker": ""})
    put(helper, "missing-arg", args[:3])


def p7_repositories():
    fixtures = json.loads((PARITY / "tools/protocol_p7/fixtures.json").read_text())
    for name in ("plan-2.1", "plan-2.2"):
        fixture = fixtures[name]
        repo = deepcopy(fixture["repo"])
        del repo["untracked"]
        put("plan-preflight", f"p7-{name}", ["wi", fixture["ids"]["base"], "."], repo=repo)
    repo = fixtures["plan-2.2"]["repo"]
    pin = ".ai-review/wi/.pin"
    repo["untracked"] = {p: v for p, v in repo["untracked"].items() if p.startswith(pin + "/")}
    put("plan-check-pin", "p7-plan-2.2", [".", "wi", pin], repo=repo)
    fixture = fixtures["impl-2.2"]
    repo = fixture["repo"]
    del repo["untracked"]
    item = json.loads(repo["unstaged"][STATE])["work_items"]["wi"]
    head = item["reviewed_implementation_head"]
    put("implementation-guard", "p7-implementation-2.2",
        [".", "wi", head, head, str(item["implementation_revision"]), fixture["ids"]["base"]],
        repo=repo)


def writer_cases():
    def replay(source, helper, **options):
        old = source_case(source)
        args = [*old["args"][:2], old["args"][3], *old["kwargs"].values()]
        if helper == "implementation-changes":
            args.append(str(Path(args[2]).parent / "current" / "MANIFEST.md"))
        old_files = CASES / source / "input"
        files = {str(path.relative_to(old_files)): path.read_bytes()
                 for path in old_files.rglob("*") if path.is_file() and not path.is_symlink()}
        put(helper, source.split("-", 2)[2], args, files=files, repo=old.get("repo"), **options)

    helper = "plan-changes"
    for scenario in ["both-sections", "stale-out-removed", "state-missing", "outgoing-pin-missing"]:
        replay(f"fg2-pw-{scenario}", helper)
    replay("fg2-pw-out-is-dir-written", helper)
    put(helper, "missing-arg", [".", "wi"])

    helper = "implementation-changes"
    for scenario in ["both-sections", "stale-out-removed", "state-not-json", "old-manifest-absent"]:
        replay(f"fg2-iw-{scenario}", helper)
    args = [".", "wi", "changes", "outgoing", "new"]
    old = "outgoing/MANIFEST.md"
    stage = "stage: implementation\n"
    revision = "implementation_revision: 3\n"
    for scenario, previous, current in [
        ("equal", stage + revision, revision),
        ("equal-crlf-and-replacement", (stage + revision).replace("\n", "\r\n").encode() + b"\xff", revision),
        ("first-revision", stage + revision + "implementation_revision: 4\n", revision),
        ("stage-other", "stage: post-fix\n" + revision, revision),
        ("stage-near-miss", "stage: implementation \n" + revision, revision),
        ("old-revision-absent", stage, revision),
        ("new-revision-absent", stage + revision, ""),
        ("new-manifest-missing", stage + revision, None),
        ("unequal", stage + revision, "implementation_revision: 4\n"),
        ("different-digit-spelling", stage + revision, "implementation_revision: 03\n"),
        ("unicode-digit", stage + revision, "implementation_revision: ٣\n"),
        ("not-line-start", stage + "prefix " + revision, revision),
    ]:
        files = {"changes": "keep if equal", old: previous, STATE: "{}"}
        if current is not None:
            files["new"] = current
        put(helper, scenario, args, files=files)
    put(helper, "missing-arg", args[:-1])


def miscellany():
    put("token", "fixed", [], env={"PARITY_G1_TOKEN_BYTES": "g1-parity!+/=?az"}, stdin="ignored\n")
    for scenario, root, path, files in [
        ("normal", ".", "file", {"file": "body"}),
        ("missing-tail", ".", "not-there/sub/ending", {}),
        ("empty", ".", "", {}),
        ("parent", ".", "..", {}),
        ("outside", ".", "../child", {}),
        ("absolute-outside", ".", "/", {}),
        ("dotgit", ".", "d/.git/config", {}),
        ("dotgit-lookalike", ".", "d/.gitish/config", {}),
        ("symlink-chain", ".", "link/child", {
            "link": {"symlink": "middle"}, "middle": {"symlink": "real/dir"}, "real/dir/marker": ""
        }),
        ("symlink-before-parent", ".", "link/../sibling", {
            "link": {"symlink": "real/dir"}, "real/dir/marker": ""
        }),
        ("symlink-root", "alias", "child", {"alias": {"symlink": "real"}, "real/marker": ""}),
        ("symlink-to-dotgit", ".", "alias/file", {"alias": {"symlink": ".git/sub"}}),
        ("symlink-outside", ".", "alias/file", {"alias": {"symlink": "../outside"}}),
        ("symlink-loop", ".", "loop/tail", {"loop": {"symlink": "loop"}}),
        ("symlink-dangling", ".", "alias/tail", {"alias": {"symlink": "missing/parent"}}),
        ("nonutf8", ".", "caf\udce9/file", {b"caf\xe9/file": "raw"}),
        ("nonutf8-link", ".", "via", {"via": {"symlink": b"caf\xe9"}, b"caf\xe9": "raw"}),
        ("file-followed-by-parent", ".", "file/../end", {"file": ""}),
        ("relative-root", "not/there", "new/path", {}),
    ]:
        put("realpath", scenario, [root, path], files=files)
    put("realpath", "nonutf8-strict-locale", [".", "caf\udce9/file"],
        files={b"caf\xe9/file": "raw"}, env={"PARITY_G1_LOCALE": "en_US.UTF-8"},
        defect="DIV-G1-REALPATH-LOCALE")
    put("realpath", "missing-arg", ["."])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cases-from", type=Path, required=True)
    args = parser.parse_args()
    preflight()
    early_pin()
    guard()
    seed()
    refresh()
    amendments()
    writer_cases()
    p7_repositories()
    miscellany()
    cases = sorted(p.name for p in CASES.glob("g1-*"))
    args.cases_from.write_text("\n".join(cases) + "\n")
    print(json.dumps({key: sorted(ids) for key, ids in DEFECTS.items()}, indent=2))


if __name__ == "__main__":
    main()
