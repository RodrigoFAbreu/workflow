#!/usr/bin/env python3
"""The cases of `job` (`c21a-*`).

1. `call(NAME, root, *args, **options)` is the Python side of the Rust op `job.call`:
    capture_pre_state     the block as `_durable_pre_state` writes it; "work_item" selects the item
    observe_post_phase    PRE_STATE; the phase in wire form
    installed_release
    refuse_changed_release   {"gate": CODE} or {"action": ACTION}, EVENTS, {"version", "release", "digests"}
    usage_limit_of        RECORD
    resolution            RECORD, RUNTIME_ROOT, WORKER_OUTCOME: the fields of `_protocol_resolution`
    ending                the same, for the fields that `_reconcile_protocol` adds to the record

2. `job_wrappers.py SCENE -- COMMAND [ARG ...]` runs a scene of `repo_wrappers.py`. After each call it
   prints what the call wrote below `<ROOT>/runtime`, and removes it. `$protocol` as the TEXT of a
   script is SCRIPT, below, and `$digest` its digest.
"""
import dataclasses
import hashlib
import json
import shutil
import sys
import types
from pathlib import Path

import repo_wrappers as repos

#: A protocol script. It logs its operation, writes the files that `answers.json` names for it, and
#: answers with the document found there.
SCRIPT = '''import json, os, sys
top = os.path.dirname(os.getcwd())
with open(os.path.join(top, "ops.log"), "a", encoding="utf-8") as handle:
    handle.write("protocol " + " ".join(sys.argv[5:]) + chr(10))
with open(os.path.join(top, "answers.json"), encoding="utf-8") as handle:
    answer = json.load(handle)[sys.argv[5]]
for path, text in answer.get("write", {}).items():
    with open(os.path.join(top, path), "w", encoding="utf-8") as handle:
        handle.write(text)
sys.stdout.write(json.dumps(answer["out"]))
sys.exit(answer.get("exit", 0))
'''


def call(name, root, *args, work_item=None):
    from controller import job, milestone_branch, target_state

    path = Path(root)
    protocol = {"major": 1, "version": "1.0", "release": "2.12.0"}
    repo = types.SimpleNamespace(root=path, target_protocol=protocol)
    if name == "capture_pre_state":
        snapshot = target_state.read(repo)
        item = target_state.select_work_item(snapshot, work_item_id=work_item)
        return job._durable_pre_state(job._capture_pre_state(repo, snapshot, item))
    if name == "observe_post_phase":
        return job.phase_to_wire(job._observe_post_phase(repo, work_item, args[0]))
    if name == "installed_release":
        return list(job._installed_release(path))
    if name == "refuse_changed_release":
        stated, events, admitted = args
        repo = types.SimpleNamespace(root=path, workflow_version=admitted["version"], target_protocol=None,
                                     script_digests=admitted.get("digests"))
        if admitted.get("release") is not None:
            repo.target_protocol = {**protocol, "release": admitted["release"]}
        if "gate" in stated:
            found = milestone_branch.Gate(stated["gate"], None, None, "")
        else:
            found = milestone_branch.Proceed(action=stated["action"])
        return job._refuse_changed_release(repo, found, events)
    if name == "usage_limit_of":
        return job.usage_limit_of(args[0])
    record, runtime, outcome = args
    if name == "resolution":
        return job._protocol_resolution(record, managed_repo=repo, runtime_root=Path(runtime), worker_outcome=outcome)
    if name == "ending":
        fields = {}
        resolved, violated = job._protocol_resolution, job._branch_invariant_violation

        def resolution(*given, **options):
            fields.update(resolved(*given, **{**options, "worker_outcome": outcome}))
            return dict(fields)

        def violation(*given):
            found = violated(*given)
            if found is not None:
                fields.update(status="FAILED", transition_verified=False, reconciliation_evidence=found)
            return found

        job._protocol_resolution, job._branch_invariant_violation = resolution, violation
        job._persist = lambda root, job_id, reconciled, **options: reconciled
        written = job._reconcile_protocol(record, managed_repo=repo, runtime_root=Path(runtime))
        return {key: written[key] for key in fields}
    raise ValueError(name)


# -------------------------------------------------------------------- the scene

def _act(act):
    digest = hashlib.sha256(SCRIPT.encode("utf-8")).hexdigest()

    def run(scene, action):
        scene.names.setdefault("digest", digest)
        if action.get("text") == "$protocol":
            action = {**action, "text": SCRIPT}
        elif isinstance(action.get("text"), (dict, list)):
            action = {**action, "text": json.dumps(scene.fill(action["text"]))}
        act(scene, action)
    return lambda scene, action: run(scene, action) if isinstance(action, dict) else act(scene, action)


def _shown(perform):
    def run(scene, spec, command, out):
        perform(scene, spec, command, out)
        for folder in ("runtime", "shadow"):
            top = scene.root / folder
            for path in sorted(top.rglob("*")) if top.is_dir() else []:
                if path.is_file():
                    out.append(f"   wrote {path.relative_to(scene.root)} {path.read_text('utf-8')!r}")
            shutil.rmtree(top, ignore_errors=True)
    return run


if __name__ == "__main__":
    import scene_setup

    base = repos.base
    base.act = _act(base.act)
    base.perform = _shown(repos._logged(base.perform))
    scene_setup.run(base.main, sys.argv[1:])
