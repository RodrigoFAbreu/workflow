#!/usr/bin/env python3
"""The cases that compare what the Controller copied from the Workflow with the Workflow's published scripts (`guards-*`).

`guards_wrappers.py RULE SCRIPTS -- COMMAND [ARG ...]` unpacks SCRIPTS, asks the scripts in it, asks COMMAND (one side) the
same through the ops of other cases, and prints a line for each question: "agree" with the one answer, or "DIFFER" with both,
which also fails. No name that is compared stands in this file: it has only the questions. RULE is
    "checkpoint-fields"   the fields of the state that the writers of a checkpoint change, by running them
    "self-review-fields"  the same for the two writers of a self-review, for both governing versions and both outcomes
    "ready-phases"        in which phases a plan is ready for review, asked of the Controller for each phase that the
                          scripts know
    "plan-count"          that the count of plan rounds is never above the Workflow's own
    "pull-request"        when checks are pending, the query of `gh`, and the commit that it asks for
    "claims"              the names and formats of the claims and of the witness of an amendment

COMMAND is the shim, or `py_call.py` with its paths, which gets the name of the function as its last argument.
"""
import json
import os
import subprocess
import sys
import tarfile
from pathlib import Path

#: The function of the Python side for an op.
FUNCTIONS = {
    "codex_worker_landing.run": "codex_landing_wrappers.run_landing",
    "forge.call": "forge_wrappers.call",
    "pr_report.anchor_commit": "rounds_wrappers.anchor_commit",
    "pr_report.pending_checks": "rounds_wrappers.pending_checks",
    "review_rounds.current_round": "controller.review_rounds.current_round",
}
COMMIT = "a" * 40

#: What each script for the Workflow starts with. It gets one argument, prints JSON, and runs in a Git repository.
START = r"""
import json, sys
from pathlib import Path
sys.path.insert(0, sys.argv[1])
import workflow_forge, workflow_gate_policy, workflow_protocol, workflow_state as ws
given = json.loads(sys.argv[2])
root = Path(".").resolve()
state_path = root / "docs/ai-workflow/WORKFLOW_STATE.json"
def answer(value): print(json.dumps(value))
"""

#: Runs a writer as the Workflow does, and tells which fields it changed. A field above the work items has "TOP:".
WRITERS = r"""
state_path.parent.mkdir(parents=True)
clock = iter(range(1, 60))
def start(entry):
    state_path.write_text(json.dumps({"schema_version": 2, "active_work_item_id": "wi", "work_items": {"wi": entry}}))
def changed(writer, *args, **options):
    before = json.loads(state_path.read_text())
    now = f"2026-11-12T20:00:{next(clock):02d}Z"
    ws.state_transaction(root, lambda state: writer(state, "wi", *args, now=now, **options))
    after = json.loads(state_path.read_text())
    top = {"TOP:" + key for key in {*before, *after} if key != "work_items" and before.get(key) != after.get(key)}
    old, new = before["work_items"]["wi"], after["work_items"]["wi"]
    return top | {key for key in {*old, *new} if old.get(key) != new.get(key)}
def phase_now(): return json.loads(state_path.read_text())["work_items"]["wi"]["phase"]
def registry(*names):
    return {"schema_version": 1, "work_item_id": "wi", "plan_revision": 1, "checkpoints": [
        {"id": name, "name": "n", "depends_on": [], "complexity": 1, "session_target": 1} for name in names]}
common = {"work_item_id": "wi", "phase": "IMPLEMENTING", "plan_revision": 1, "state_revision": 1,
          "current_checkpoint_id": None, "last_transition": "2026-11-12T19:00:00Z", "plan_approval": {"status": "CURRENT"}}
"""


class Sides:
    def __init__(self, scripts, command):
        self.scripts, self.command = scripts, command
        self.home = Path(os.environ["HOME"]).resolve()
        self.differs = False

    def folder(self, name):
        made = self.home / name
        made.mkdir()
        subprocess.run(["git", "init", "-q", "."], cwd=made, check=True)
        return made

    def workflow(self, script, given=None, folder=None):
        """The answer of the published scripts."""
        folder = folder or self.folder(f"workflow-{len(list(self.home.iterdir()))}")
        done = subprocess.run([sys.executable, "-B", "-c", START + script, str(self.scripts), json.dumps(given)],
                              cwd=folder, capture_output=True, text=True, timeout=120)
        if done.returncode:
            raise SystemExit(f"the Workflow's scripts: {done.stderr}")
        return json.loads(done.stdout)

    def controller(self, op, *args, path=None, **kwargs):
        """The answer of the side under test."""
        is_shim = self.command[-1].endswith("-parity-shim")
        command = self.command if is_shim else [*self.command, FUNCTIONS[op]]
        env = {**os.environ, **({"PATH": path} if path else {})}
        request = json.dumps({"op": op, "args": args, "kwargs": kwargs}).encode()
        done = subprocess.run(command, input=request, capture_output=True, timeout=120, cwd=self.home, env=env)
        kind, _, answer = done.stdout.partition(b"\n")
        if done.returncode or kind not in (b"#json", b"#str"):
            raise SystemExit(f"{op}: {done.returncode} {done.stdout!r} {done.stderr!r}")
        return json.loads(answer) if kind == b"#json" else answer.decode()

    def compare(self, what, theirs, ours):
        def shown(value):
            return json.dumps(value, sort_keys=True).replace(str(self.home), "<HOME>")

        if theirs == ours:
            print(f"agree {what}: {shown(theirs)}")
        else:
            self.differs = True
            print(f"DIFFER {what}: the Workflow {shown(theirs)}, the Controller {shown(ours)}")


def profile(sides, name):
    [constants] = sides.controller("codex_worker_landing.run", [["constants"]])
    return constants["ok"][name]["fields"]


# ----------------------------------------------------------------- the rules

def checkpoint_fields(sides):
    steps, phase_after = sides.workflow(WRITERS + r"""
start({**common, "checkpoints": {}, "last_completed_checkpoint_id": None})
steps, all_of_them = [], registry("CP1", "CP2", "CP3")
for name in ("CP1", "CP2", "CP3"):
    steps.append([name, "start", sorted(changed(ws.transition_checkpoint_in_progress, name, start_commit="a" * 40))])
    steps.append([name, "done", sorted(changed(ws.complete_checkpoint, name, all_of_them, repo_root=root))])
answer([steps, phase_now()])
""")
    for name, kind, fields in steps:
        print(f"{name} {kind}: {' '.join(fields)}")
    print(f"the phase then: {phase_after}")
    fields = sorted({field for _, _, fields in steps for field in fields})
    sides.compare("the fields of a checkpoint", fields, profile(sides, "CHECKPOINT"))


def self_review_fields(sides):
    steps = sides.workflow(WRITERS + r"""
steps = []
for version in ("2.1", "2.2"):
    for outcome in ("ordinary", "same_content"):
        start({**common, "governing_workflow_version": version, "implementation_revision": 1,
               "reviewed_implementation_head": "b" * 40, "last_completed_checkpoint_id": "CP1",
               "checkpoints": {"CP1": {"status": "COMPLETE", "start_commit": "a" * 40}}})
        phase = changed(ws.enter_self_reviewing_implementation, registry("CP1"))
        record = changed(ws.record_bundle_generation, stage="implementation", head="c" * 40, outcome=outcome)
        steps.append([version, outcome, sorted(phase), sorted(record), phase_now()])
answer(steps)
""")
    for version, outcome, phase, record, phase_after in steps:
        print(f"{version} {outcome}: {' '.join(phase)}, then {' '.join(record)}, to {phase_after}")
    fields = sorted({field for _, _, phase, record, _ in steps for field in [*phase, *record]})
    sides.compare("the fields of a self-review", fields, profile(sides, "SELF_REVIEW"))


def job(number, phase, revision):
    return {"job_id": f"j{number:03d}", "created_at": f"2026-10-16T10:{number:02d}:00Z", "target_repo": "/repo",
            "work_item_id": "wi", "status": "COMPLETED", "pre_state": {"phase": phase, "plan_revision": revision},
            "protocol": {"action_id": "plan.review.local", "decided_ns": number, "reconcile": {"class": "progress"}}}


def rounds(sides, phase, revision, records):
    """The Controller's count of plan rounds."""
    snapshot = {"phase": phase, "plan_revision": revision}
    count, source = sides.controller("review_rounds.current_round", snapshot, "plan", records, target_repo="/repo",
                                     work_item_id="wi")
    if source != "jobs":
        raise SystemExit(f"the count is from {source}")
    return count


def ready_phases(sides):
    ready, known = sides.workflow("answer([sorted(ws.PLAN_REVIEW_READY_PHASES), sorted(ws.KNOWN_PHASES)])")
    # A job counts only when it saw a ready phase: two revisions, two rounds.
    counted = [phase for phase in known
               if rounds(sides, "IMPLEMENTING", 9, [job(1, phase, 1), job(2, phase, 2)]) == 2]
    sides.compare(f"the ready phases of {len(known)}", ready, counted)


def plan_count(sides):
    script = r"""
ids = [f"c{n}" for n in range(given["contents"])]
answer(workflow_protocol._plan_review_round({
    "plan_revision": given["revision"], ws.CONSUMED_PLAN_REVIEW_CONTENT_IDS_KEY: ids,
    "plan_review_binding": {"status": ws.PLAN_REVIEW_BINDING_BOUND,
                            "consumed": {"review_content_id": ids[-1], "plan_revision": given["revision"]}}}))
"""
    ready, *_ = sides.workflow("answer(sorted(ws.PLAN_REVIEW_READY_PHASES))")
    # Revision N was reviewed with that many contents. The last pair has a round that changed no revision.
    for revision, contents in ((2, 2), (10, 10), (3, 5)):
        theirs = sides.workflow(script, {"revision": revision, "contents": contents})
        ours = rounds(sides, ready, revision, [job(n, ready, n) for n in range(1, revision)])
        print(f"revision {revision}, {contents} contents: the Workflow {theirs}, the Controller {ours}")
        sides.compare("the count is not above the Workflow's", True, ours <= theirs)


def pull_request(sides):
    done = {"name": "ci", "status": "COMPLETED", "conclusion": "SUCCESS"}
    running = {"name": "ci", "status": "IN_PROGRESS", "conclusion": ""}
    failed = {**done, "conclusion": "FAILURE"}

    def record(*checks, decision="", state="OPEN", number=7):
        return {"number": number, "url": f"https://github.com/owner/repo/pull/{number}", "state": state, "reviews": [],
                "headRefOid": COMMIT, "reviewDecision": decision, "statusCheckRollup": list(checks)}

    closed, green = record(running, state="CLOSED", number=3), record(done, number=9)
    answers = {
        "green": [record(done)], "running": [record(running)], "no check": [record()],
        "a context that is expected": [record({"context": "ci/x", "state": "EXPECTED"})],
        "a context that is pending": [record({"context": "ci/x", "state": "PENDING"})],
        "failed and running": [record(running, failed)],
        "no conclusion": [record({**done, "conclusion": ""})],
        "changes requested": [record(running, decision="CHANGES_REQUESTED")],
        "a closed one that waits, an open one that is green": [closed, green],
        "two that are closed": [closed, record(running, state="MERGED", number=11)],
        "none": [], "two that are open": [green, record(done, number=12)], "a full page": [green] * 200,
    }
    theirs = sides.workflow(r"""
out = {}
for name, records in given.items():
    try:
        fact = workflow_forge.parse_forge_raw(json.dumps(records), "owner/repo", "a" * 40)
        out[name] = [fact["state"], fact["checks"]["state"], fact["review_decision"]]
    except workflow_forge.ForgeError as exc:
        out[name] = exc.code
answer(out)
""", answers)
    for name, records in answers.items():
        fact = theirs[name]
        # What the Workflow's own reading leaves to wait for: a pull request whose checks are pending.
        waits = isinstance(fact, list) and fact[0] != "none" and fact[1] == "pending" and fact[2] != "CHANGES_REQUESTED"
        ours = sides.controller("pr_report.pending_checks", json.dumps(records), row="38f",
                                reason_text="the gate awaits a pull-request fact: ci_green: the checks are pending")
        sides.compare(f"{name}, {json.dumps(fact)}, waits", waits, ours["applies"])

    folder = sides.home / "bin"
    folder.mkdir()
    fake = folder / "gh"
    fake.write_text(f"#!/bin/sh\nprintf '%s\\n' gh \"$@\" > '{sides.home}/asked'\necho '[]'\n")
    fake.chmod(0o755)
    sides.controller("forge.call", "forge.query_pull_requests", COMMIT, path=f"{folder}:{os.environ['PATH']}",
                     repository="owner/repo")
    sides.compare("the query", sides.workflow("answer(workflow_forge.gh_argv('owner/repo', given))", COMMIT),
                  (sides.home / "asked").read_text().splitlines())

    approval = {"reviewed_content_commit": "b" * 40, "approved_review_content_id": "sha256:x"}
    for name, approved, head in (("approved", approval, "c" * 40), ("not approved", None, "c" * 40),
                                 ("half an approval", {"reviewed_content_commit": "b" * 40}, "c" * 40),
                                 ("not reviewed", None, None)):
        item = {"technical_approval": approved, "reviewed_implementation_head": head}
        # The identity at a commit needs the whole history of a work item, and is no part of the question.
        anchor = sides.workflow(r"""
workflow_gate_policy.identity_at = lambda *args: "not asked"
anchor = workflow_gate_policy.anchor_of(root, "wi", given)
answer(anchor and anchor["commit"])
""", item)
        sides.compare(f"the commit, {name}", anchor, sides.controller("pr_report.anchor_commit", item))


def claims(sides):
    def ask(name, *args):
        return sides.controller("forge.call", f"checkpoint_claims.{name}", *args)

    names = ["wi-1", "../../escape", "a/b/c", "/abs/path", "\u00fcn\u00ef-\u00e7ode", ""]
    resolved = {"requested_at": "2026-01-01T00:00:00Z", "reason": "na\u00efve \u2014 \u00fcn\u00ef",
                "requested_at_revision": 1, "resolved_at_plan_revision": 2, "reconciliation_outcome": "same_content",
                "resolved_review_content_id": "sha256:y"}
    entries = [resolved, {"requested_at": "x"}, {"reason": "r", "resolved_at_plan_revision": 1},
               {**resolved, "reconciliation_outcome": None, "resolved_review_content_id": None}]
    folder = sides.folder("repository")
    theirs = sides.workflow(r"""
names, entries = given
answer({
    "claims": [str(ws.claim_path(root, name)) for name in names],
    "witnesses": [str(ws.amendment_witness_path(root, name)) for name in names],
    "requests": [ws.amendment_request_projection_sha256(entry) for entry in entries],
    "resolutions": [ws.amendment_resolution_projection_sha256(entry) if "resolved_at_plan_revision" in entry else None
                    for entry in entries],
    "constants": {"CLAIMS_RELDIR": ws.CLAIMS_RELDIR, "WITNESS_SCHEMA_VERSION": ws.AMENDMENT_WITNESS_SCHEMA_VERSION,
                  "WITNESS_STATUSES": sorted(ws.AMENDMENT_WITNESS_STATUSES),
                  "RESOLUTION_TIME_KEYS": sorted(ws.AMENDMENT_RESOLUTION_TIME_KEYS),
                  "LIFECYCLE_MIN_RELEASE": ws.LIFECYCLE_MIN_RELEASE}})
""", [names, entries], folder)
    ours = ask("constants")
    for name, value in theirs["constants"].items():
        sides.compare(name, value, ours[name])
    common = str(folder / ".git")
    for at, name in enumerate(names):
        sides.compare(f"the claim of {name!a}", theirs["claims"][at], ask("claim_path", common, name))
        sides.compare(f"the witness of {name!a}", theirs["witnesses"][at], ask("witness_path", common, name))
    for at, entry in enumerate(entries):
        sides.compare(f"request {at}", theirs["requests"][at], ask("request_projection_sha256", entry))
        if theirs["resolutions"][at] is not None:
            sides.compare(f"resolution {at}", theirs["resolutions"][at], ask("resolution_projection_sha256", entry))


RULES = {"checkpoint-fields": checkpoint_fields, "self-review-fields": self_review_fields, "ready-phases": ready_phases,
         "plan-count": plan_count, "pull-request": pull_request, "claims": claims}


def main(argv):
    if len(argv) < 4 or argv[2] != "--" or argv[0] not in RULES:
        raise SystemExit(__doc__)
    published = Path(os.environ["HOME"]).resolve() / "published"
    published.mkdir()
    with tarfile.open(argv[1]) as archive:
        archive.extractall(published, filter="data")
    sides = Sides(published / "scripts", argv[3:])
    RULES[argv[0]](sides)
    return int(sides.differs)


if __name__ == "__main__":
    import scene_setup

    # 1 is that the rules differ, which is a result.
    scene_setup.run(main, sys.argv[1:], results=(0, 1))
