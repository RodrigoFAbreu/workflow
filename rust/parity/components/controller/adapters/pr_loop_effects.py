"""What a worker or a person does in the target of `pr_loop_wrappers.py`, with the functions of the Workflow in it.

    effect NAME [ARG ...]      in the repository, whose scripts are those of Workflow 2.29.22

The target begins as `review_recorder_fixture.py` leaves it at the implementation: a bundle that waits for its local review.
Each effect has a minute of its own for its times and its commits, so that the commits are the same in every run. What a
worker's effect did is a line of `ops.log` beside the repository.

`gh` is the program of that name: it answers the one query of a report with the pull request that `world.json` describes,
and notes each query in `gh.log`. `checks` is green, pending, failed or empty, `decision` a review decision or empty, and
`later` {"at": NUMBER, "checks": ...} what the checks are from that query on.
"""
import json
import os
import subprocess
import sys
import tarfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT, WID, STATE = HERE / "repo", "wi-1", "docs/ai-workflow/WORKFLOW_STATE.json"
SECTIONS = ("Blocking findings", "Important findings", "Optional findings", "Missing tests",
            "Architecture and maintainability concerns", "Migration and data-integrity concerns",
            "Usability concerns", "Required acceptance criteria")
ROLLUPS = {"green": [{"name": "ci", "status": "COMPLETED", "conclusion": "SUCCESS"}],
           "pending": [{"name": "ci", "status": "IN_PROGRESS", "conclusion": ""}],
           "failed": [{"name": "ci", "status": "COMPLETED", "conclusion": "FAILURE"}], "empty": []}
#: The Workflow asks nobody: its query is answered here too.
ANSWERED = {"resolve": lambda _root: {"path": "gh", "sha256": "0" * 64},
            "run": lambda argv, timeout: pull_requests(argv[argv.index("--search") + 1])}


def world(**changes):
    path = HERE / "world.json"
    found = json.loads(path.read_text("utf-8")) if path.exists() else {"checks": "pending", "decision": ""}
    if changes:
        path.write_text(json.dumps({**found, **changes}), "utf-8")
    return found


def pull_requests(commit):
    found = world()
    decision = found["decision"]
    reviews = [{"id": "review-1", "state": decision, "body": "Please look at the failing path.",
                "author": {"login": "owner"}, "authorAssociation": "OWNER", "commit": {"oid": commit}}] if decision else []
    return json.dumps([{"number": 7, "url": "https://github.com/owner/repo/pull/7", "state": "OPEN", "headRefOid": commit,
                        "reviewDecision": decision, "reviews": reviews, "statusCheckRollup": ROLLUPS[found["checks"]]}])


def gh(argv):
    log = HERE / "gh.log"
    with log.open("a", encoding="utf-8") as handle:
        handle.write(json.dumps(argv) + "\n")
    later = world().get("later")
    if later and len(log.read_text("utf-8").splitlines()) >= later["at"]:
        world(checks=later["checks"], later=None)
    if argv[:2] != ["pr", "list"] or "--search" not in argv:
        raise SystemExit("no answer is scripted")
    print(pull_requests(argv[argv.index("--search") + 1]), end="")


def git(*args):
    return subprocess.run(["git", *args], cwd=ROOT, check=True, capture_output=True, text=True).stdout.strip()


def commit(message, *paths, trailers=()):
    git("add", "--", *paths)
    git("commit", "-q", "-m", "\n".join([message, "", *trailers, f"Workflow-Work-Item: {WID}"]))


def item():
    return json.loads((ROOT / STATE).read_bytes())["work_items"][WID]


def change(mutate):
    ws.state_transaction(ROOT, mutate)


# ------------------------------------------------------------------ what a person or an orchestrator does

def bind():
    """The Controller's own record that the item has the pull request 7."""
    import hashlib

    key = hashlib.sha256(str(ROOT / ".git").encode("utf-8")).hexdigest()
    path = HERE / f"rt/repositories/{key}/milestones/{WID}.json"
    path.parent.mkdir(parents=True)
    path.write_text(json.dumps({
        "schema_version": 1, "state": "ABANDONED", "work_item_id": WID, "branch": "milestone/demo", "trunk": "main",
        "binding_generation": 1, "repository": {"forge_repository": "owner/repo"},
        "pr": {"number": 7, "url": "https://github.com/owner/repo/pull/7"}}, indent=2) + "\n", "utf-8")


def policy(acceptance, adopt="yes"):
    """The policy of the acceptance is committed, and adopted unless it only asks for more."""
    import workflow_gate_policy as policies

    document = {"schema_version": 1, "gates": {"acceptance": json.loads(acceptance)}}
    path = "docs/ai-workflow/GATE_POLICY.json"
    (ROOT / path).write_text(json.dumps(document, indent=2), "utf-8")
    commit("gate policy", path)
    if adopt == "yes":
        ws.adopt_gate_policy(ROOT, confirmation="I adopt gate_policy " + policies.policy_digest(document)[:12], now=now)


def evidence():
    ws.record_functional_evidence(ROOT, WID, {
        "flow_id": "flow-1", "status": "passed", "head": git("rev-parse", "HEAD"), "ran_at": now,
        "summary": {"message": "passed"}, "log_digest": "c" * 64, "run_ref": None, "reporter": "a person/1"}, now=now)


def verdict(kind, model):
    """An approval of the implementation, and where it is kept."""
    found, entry = ws.verify_implementation_review_bundle(ROOT, WID), item()
    round_ = entry["review_round_counts"]["implementation"]["local" if kind.startswith("LOCAL") else "external"] + 1
    text = "\n".join([
        "# Review Decision", "", "Status: APPROVE", f"Reviewed bundle ID: {found['bundle_id']}",
        f"Reviewed base commit: {entry['base_commit']}", f"Work item: {WID}",
        f"Reviewed review_content_id: {found['review_content_id']}",
        f"Implementation revision reviewed: {entry['implementation_revision']}", f"Reviewer role: {kind}",
        f"Reviewer model: {model}", f"Review round: {round_}", f"Completed at: {now}", "",
        *(line for name in SECTIONS for line in (f"## {name}", "", "None.", ""))])
    fp.ensure_feedback_dir(ROOT, WID)
    path = ROOT / fp.resolve_feedback_dir(ROOT, WID) / "REVIEW_FEEDBACK.md"
    ws._write_review_feedback_atomically(path, text)
    return found, round_, text, path


def external_review():
    text = verdict("MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW", "openai/gpt-test")[2]
    ws.ingest_manual_review_verdict(ROOT, WID, stage="implementation", verdict_text=text, now=now, two_stage_only=True)


# --------------------------------------------------------------------------------- what a worker does

def review_implementation(_item):
    found, round_, text, path = verdict("LOCAL_MODEL_IMPLEMENTATION_REVIEW", "anthropic/claude-test")
    change(lambda state: ws.record_local_implementation_review(
        state, WID, verdict="APPROVE", bundle_id=found["bundle_id"], review_content_id=found["review_content_id"],
        round=round_, now=now, verdict_text=text, audit=ws.local_review_audit(
            ROOT, state, WID, "implementation", feedback_text=text, feedback_path=path.relative_to(ROOT).as_posix())))


def satisfy_gate(stage, _item):
    if stage == "acceptance":
        try:
            ws.satisfy_acceptance_gate(ROOT, WID, now=now, **ANSWERED)
        except ws.GateNotSatisfiableError as refused:
            return f"refused: {refused}"
        return "satisfied"
    kept = {}

    def approve(state):
        kept["record"] = ws.build_policy_approval_record(ROOT, state, WID, stage, now=now)
        return ws.apply_technical_approval(state, WID, kept["record"], now)
    change(approve)
    commit("Approve the implementation by policy", STATE, trailers=[
        f"Workflow-Technical-Approval: {kept['record']['approved_review_content_id']}",
        f"Workflow-Gate-Satisfied-By: {ws.gate_satisfied_by_trailer(kept['record'])}"])
    ws.validate_technical_approval_commit(ROOT, git("rev-parse", "HEAD"), WID)


def prepare_functional_review(_item):
    path, revision = ws.FUNCTIONAL_CHECKLIST_PATH, item()["implementation_revision"]
    (ROOT / path).write_text(
        f"# Active milestone\n\n## Functional review checklist\n\n1. Exercise revision {revision}.\n", "utf-8")
    blob = git("hash-object", "--", path)
    commit("Functional review checklist", path, trailers=[f"Workflow-Functional-Checklist: {WID}/{revision}/{blob}"])


def apply_pr_review(_item):
    """The first step of the command and its one write that consumes the finding. For an item that it opened again also the
    fix, and with it the pull request is as it was before the objection."""
    result = ws.begin_pr_review(ROOT, WID, now=now, **ANSWERED)
    if result["result"] in ("reopened", "already_reopened"):
        change(lambda state: ws.mark_pr_key_applied(state, WID, result["key"], now))
    if result["result"] == "reopened":
        fix()
        world(checks="green", decision="")
    return json.dumps(result, sort_keys=True)


def settle_report():
    """The fact that was reported is as the Workflow would have kept it now, from nobody: it has the time of the day and the
    number of a job, and the commits of the fix, which hold it, are the same in every run."""
    import hashlib
    import workflow_gate_policy as policies

    def put(state):
        fact = state["work_items"][WID][policies.GATE_EVIDENCE_KEY]["pr_reported"]
        fact["provenance"].update(run_ref=None, fetched_at=now)
        content = {key: value for key, value in fact.items() if key not in ("observed_at", "ingest_seq", "fact_id")}
        fact.update(observed_at=now, fact_id=hashlib.sha256(policies.canonical_bytes(content)).hexdigest())
        return state
    change(put)


def fix():
    """The approval is stale, the fix is committed, and there is a new bundle."""
    settle_report()
    if item()["phase"] == "AWAITING_FUNCTIONAL_REVIEW":
        change(lambda state: ws.mark_technical_approval_stale(state, WID, now))
    elif item()["phase"] != "APPLYING_REVIEW_FEEDBACK":
        change(lambda state: ws.enter_applying_review_feedback(state, WID, now))
    if git("status", "--porcelain", "--", STATE):
        commit("Commit the pending state write", STATE)
    (ROOT / "docs/UX_FLOWS.md").write_text("The failing path is fixed.\n", "utf-8")
    git("add", "--", "docs/UX_FLOWS.md")
    git("commit", "-q", "-m", "Apply the review fix")
    head = git("rev-parse", "HEAD")
    outcome, _ = ws.resolve_bundle_generation_outcome(ROOT, item(), base_commit=item()["base_commit"], head=head)
    change(lambda state: ws.record_bundle_generation(state, WID, stage="post-fix", head=head, now=now, outcome=outcome))
    entry = item()
    commit("Record implementation bundle generation", STATE,
           trailers=[f"Workflow-Bundle-Generation-Record: {WID}/{entry['implementation_revision']}"])
    content = ws.approval_review_content_id(
        ROOT, stage="implementation", base_commit=entry["base_commit"], work_item_type=entry["work_item_type"],
        work_item_id=WID, head="HEAD", artifacts_path=fp.artifacts_path_for_work_item(WID))
    bundle = ROOT / ".ai-review" / WID / "current"
    for name, text in {
            "IMPLEMENTATION_SUMMARY.md": f"# Summary\n\nimplementation_revision: {entry['implementation_revision']}\n",
            "TEST_RESULTS.md": "# Test results\n\nall green\n", "CONTEXT_FILES.txt": "README.md\n",
            "REVIEW_REQUEST.md": f"# Review request\n\nstage: implementation\nreview_content_id: {content}\n"}.items():
        (bundle / name).write_text(text, "utf-8")
    subprocess.run(["./scripts/prepare-ai-review.sh", entry["base_commit"], "post-fix", WID], cwd=ROOT, check=True,
                   capture_output=True, stdin=subprocess.DEVNULL)
    # Without the line that names this folder, as `review_recorder_fixture.py` does it.
    manifest = bundle / "MANIFEST.md"
    lines = [line for line in manifest.read_bytes().splitlines(True) if not line.startswith(b"worktree_root: ")]
    digest, _ = fp.compute_bundle_id(bundle, manifest_content_override=b"".join(lines))
    manifest.write_bytes(b"".join(
        b"bundle_id: " + digest.encode("ascii") + b"\n" if line.startswith(b"bundle_id: ") else line for line in lines))
    with tarfile.open(bundle.parent / "review-bundle.tar.gz", "w:gz") as archive:
        archive.add(bundle, arcname="current")


def task(command, *args):
    """The command of a worker, also as the line that a worker reads. What it says of its work is noted."""
    if command.startswith("{"):
        # After its first line the Controller may say more of the work.
        command, *args = json.loads(command)["message"]["content"].splitlines()[0].split()
    said = {"/review-implementation": review_implementation, "/satisfy-gate": satisfy_gate,
            "/prepare-functional-review": prepare_functional_review, "/apply-pr-review": apply_pr_review}[command](*args)
    with (HERE / "ops.log").open("a", encoding="utf-8") as handle:
        handle.write(f"{' '.join([command, *args])}: {said or 'done'}\n")


def approve_plan():
    """The approval of the plan names what it approved, as the end of a milestone asks. That of the target names nothing."""
    digest, content = fp.compute_review_content_id_plan_stage_at_commit_for_work_item(ROOT, WID, "HEAD", base=item()["base_commit"])
    record = ws.build_approval_record(
        basis="EXTERNAL_APPROVE", stage="plan", user_confirmation=f"I approve {WID} at the plan stage", now=now,
        reviewed_bundle_id="b" * 64, approved_review_content_id=digest,
        review_content_manifest=content["review_content_manifest"])

    def put(state):
        state["work_items"][WID]["plan_approval"] = record
        return state
    change(put)
    commit("Approve the plan", STATE, trailers=[f"Workflow-Plan-Approval: {digest}"])


def ready(acceptance=""):
    """From the bundle of the implementation to the gate of the acceptance, as the commands and a person bring it there."""
    git("remote", "add", "origin", "https://github.com/owner/repo.git")
    task("/review-implementation", WID)
    external_review()
    task("/satisfy-gate", "implementation", WID)
    approve_plan()
    task("/prepare-functional-review", WID)
    if acceptance:
        policy(acceptance)
    evidence()


def phase():
    """What the Workflow says now."""
    done = subprocess.run([sys.executable, "-B", "scripts/workflow_protocol.py", "--protocol-major", "1", "--repo-root", str(ROOT),
                           "next-action", "--work-item", WID], cwd=ROOT, check=True, capture_output=True, text=True)
    answer = json.loads(done.stdout)["result"]
    print(f"{item()['phase']}, row {answer['row']}: {answer['disposition']}", (answer["action"] or {}).get("invocation"),
          (answer.get("policy") or {}).get("mode"))


if __name__ == "__main__":
    name, *words = sys.argv[1:]
    if name == "gh":
        gh(words)
    elif name == "world":
        world(**json.loads(words[0]))
    else:
        clock = HERE / "effects"
        number = int(clock.read_text("ascii")) + 1 if clock.exists() else 1
        clock.write_text(str(number), "ascii")
        now = f"2026-11-07T{10 + number // 60:02d}:{number % 60:02d}:00Z"
        for role in ("AUTHOR", "COMMITTER"):
            os.environ.update({f"GIT_{role}_NAME": "Nobody", f"GIT_{role}_EMAIL": "nobody@example.invalid",
                               f"GIT_{role}_DATE": now})
        os.environ["PYTHONDONTWRITEBYTECODE"] = "1"
        sys.path.insert(0, str(ROOT / "scripts"))
        import workflow_fingerprint as fp
        import workflow_state as ws
        globals()[name](*words)
