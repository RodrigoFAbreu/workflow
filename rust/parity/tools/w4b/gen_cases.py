#!/usr/bin/env python3
"""Generate the whole-sequence cases (tools/w4b): several commands, one after the other.

Each case is a `drive.py` in its input tree (`drive_common.py` followed by one file under
`scenarios/`) that runs the step commands and the bundle generator on a repository fixture. The
implementation-review fixtures are taken from a committed case and edited, so this generator
reads that case and writes only the ids it names.

Usage: gen_cases.py CASES_DIR        (writes CASES_DIR/<id>/case.json and input/drive.py)
"""
import copy
import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
SOURCES = HERE.parents[1] / "cases"
STATE = "docs/ai-workflow/WORKFLOW_STATE.json"
NOW = "2026-12-12T00:00:00Z"
FIXTURE = "{PARITY}/adapters/g2/fixture.py"
SCRIPT = "{WF}/scripts/prepare-ai-review.sh"
COMMON_ENV = {"PARITY_G2_STABLE_ROOT": "1", "PARITY_G2_FAULT": "stable-archive"}


def argv(side):
    following = (["{PYTHON}", "{WF}/scripts/workflow_protocol.py"] if side == "python"
                 else ["{RUST_TARGET}/workflow-core-protocol-cli"])
    binary = "-" if side == "python" else "{RUST_TARGET}/workflow"
    steps = (["{PYTHON}", "{PARITY}/tools/steps/step.py"] if side == "python"
             else ["{RUST_TARGET}/workflow"])
    return ["{PYTHON}", "drive.py", side, SCRIPT, binary, FIXTURE, json.dumps(following), *steps, "--now", NOW]


def case(case_id, description, repo, *scripts, head=""):
    spec = {"id": case_id, "kind": "cli", "description": description,
            "argv": {side: argv(side) for side in ("python", "rust")}, "cwd_tree": True,
            "env": dict(COMMON_ENV), "repo": repo, "timeout": 300}
    drive = "\n\n".join([(HERE / "drive_common.py").read_text(), *([head] if head else []),
                         *((HERE / name).read_text() for name in scripts)])
    return spec, {"drive.py": drive}


def implementation_repo(version=None):
    """A "2.2" item at local implementation review, its first bundle generated; with `version`,
    the same item under "1" or "2.1" at external implementation review."""
    source = json.loads((SOURCES / "a2d-rec-revise" / "case.json").read_text())
    repo = copy.deepcopy(source["repo"])
    del repo["untracked"][".ai-review/verdict.md"]
    if version is not None:
        commit = repo["commits"][-1]
        state = json.loads(commit["files"][STATE])
        state["work_items"]["wi"].update(governing_workflow_version=version,
                                         phase="AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW")
        commit["files"][STATE] = json.dumps(state, indent=2) + "\n"
    return repo


def product_repo():
    """A repository with the shipped "2.2" configuration and no work item."""
    config = {"schema_version": 1, "default_workflow_version": "2.2", "supported_versions": ["1", "2.1", "2.2"]}
    state = {"schema_version": 1, "active_work_item_id": None, "work_items": {}}
    return {"commits": [{"id": "base", "message": "base: repository before this work item\n", "files": {
        ".gitignore": ".ai-review/\n",
        "docs/ai-workflow/GATE_POLICY.json": json.dumps({"schema_version": 1, "human_approval": True}) + "\n",
        "docs/ai-workflow/WORKFLOW_CONFIG.json": json.dumps(config, indent=2) + "\n",
        STATE: json.dumps(state, indent=2) + "\n",
        "docs/ACTIVE_MILESTONE.md": "# Active milestone\n\n(nothing yet)\n",
        "docs/ROADMAP.md": "# Roadmap\n",
        "app/src/main/kotlin/Existing.kt": "class Existing\n"}}]}


def cases():
    yield case("w4b-durability-interrupted-local-revise",
               "a local REVISE interrupted after staging is committed once by the apply step and the "
               "round regenerates; a write never committed makes the post-fix record refused",
               implementation_repo(), "scenarios/interrupted_local.py")
    yield case("w4b-durability-interrupted-manual-revise",
               "a manual REVISE after an uncommitted local APPROVE, through an interrupted staging; "
               "then a same-content round over the entry commit, a late-problem entry, an entry after a "
               "provenance recovery and the technical approval",
               implementation_repo(), "scenarios/interrupted_manual.py")
    for version, name in (("2.1", "21"), ("1", "v1")):
        yield case(f"w4b-durability-step-zero-{name}",
                   f'a "{version}" item: a committed entry regenerates, an uncommitted entry is refused',
                   implementation_repo(version), "scenarios/step_zero.py")


    yield case("w4b-product-plan-lifecycle",
               'a "product" item: the early anchors check at publish and at generation, then a local '
               "REVISE round, a manual REVISE round and the plan approval",
               product_repo(), "product_common.py", "scenarios/product_plan.py")
    yield case("w4b-product-implementation-to-acceptance",
               'a "product" item: checkpoints, REVISE and same-content rounds, provenance recovery, the '
               "technical approval, a functional fix and the acceptance",
               product_repo(), "product_common.py", "scenarios/product_implementation.py")


    for version, name in (("2.2", "22"), ("2.1", "21"), ("1", "v1")):
        yield case(f"w4b-guards-automatic-rows-{name}",
                   f'a "{version}" item at each automatic protocol row: next-action, then the step that runs '
                   "that action's guards, which accepts it",
                   product_repo(), "product_common.py", "scenarios/guard_walk.py", head=f'VERSION = "{version}"\n')


def main():
    directory = Path(sys.argv[1])
    for spec, files in cases():
        folder = directory / spec["id"]
        (folder / "input").mkdir(parents=True, exist_ok=True)
        (folder / "case.json").write_text(json.dumps(spec, indent=2) + "\n")
        for name, text in files.items():
            (folder / "input" / name).write_text(text)
        print(spec["id"])


if __name__ == "__main__":
    main()
