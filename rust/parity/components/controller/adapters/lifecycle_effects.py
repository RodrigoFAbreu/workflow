"""What a worker or a person does in a target with the scripts of a real Workflow (`lifecycle_wrappers.py`, "real").

Each effect is a program for `python3 -B -E -s` in the repository: PRELUDE and its text, which call the functions of the
Workflow as the command of that name would. They were written for Workflow 2.29.22, whose scripts are in
`fixtures/workflow-2.29.22-scripts.tar.gz`. An effect takes the time as an argument and commits at the dates of its
environment, so that the commits and the identities of the state are the same in every run. `prepare-ai-review.sh` starts a
`python3` that writes bytecode into the bundle unless PYTHONDONTWRITEBYTECODE is set.
"""

PRELUDE = """import json, subprocess, sys
from pathlib import Path
root = Path.cwd()
sys.path.insert(0, str(root / "scripts"))
import workflow_fingerprint as fp
import workflow_state as ws
"""

#: Shared by every effect: the work item, a git runner and a fresh state read.
COMMON = '''
wid = "wi-1"
STATE = "docs/ai-workflow/WORKFLOW_STATE.json"
def git(*a):
    return subprocess.run(["git", *a], cwd=root, check=True, capture_output=True, text=True).stdout.strip()
def item():
    return json.loads((root / STATE).read_bytes())["work_items"][wid]
'''

#: A well-formed verdict for the CURRENT bundle of ``stage``, composed the way
#: the fixture's ``compose`` does (2.29.22's header: both the bundle fields and
#: ``Reviewed review_content_id``, a ``Reviewer role`` and a ``Reviewer model``).
VERDICT = COMMON + '''
SECTIONS = ("Blocking findings", "Important findings", "Optional findings", "Missing tests",
            "Architecture and maintainability concerns", "Migration and data-integrity concerns",
            "Usability concerns", "Required acceptance criteria")
def current_ids(stage):
    if stage == "plan":
        bundle_id = fp.compute_bundle_id(root / fp.resolve_bundle_dir(root, wid, stage="plan"))[0]
        return bundle_id, fp.compute_review_content_id_plan_stage_for_work_item(root, wid)[0]
    found = ws.verify_implementation_review_bundle(root, wid)
    return found["bundle_id"], found["review_content_id"]
def compose(stage, role, status, model, round_, now):
    entry = item()
    bundle_id, content_id = current_ids(stage)
    label = "Plan revision reviewed:" if stage == "plan" else "Implementation revision reviewed:"
    revision = entry["plan_revision" if stage == "plan" else "implementation_revision"]
    lines = ["# Review Decision", "", f"Status: {status}", f"Reviewed bundle ID: {bundle_id}",
             f"Reviewed base commit: {entry['base_commit']}", f"Work item: {wid}",
             f"Reviewed review_content_id: {content_id}", f"{label} {revision}", f"Reviewer role: {role}",
             f"Reviewer model: {model}", f"Review round: {round_}", f"Completed at: {now}", ""]
    body = {"Blocking findings": "- B1: The thing cannot stand." if status == "BLOCK" else "None.",
            "Important findings": "- I1: The thing is wrong." if status == "REVISE" else "None.",
            "Optional findings": "- O1: A note for later."}
    for name in SECTIONS:
        lines += [f"## {name}", "", body.get(name, "None."), ""]
    return "\\n".join(lines)
'''

EFFECTS = {}

#: /review-plan and /review-implementation (worker): the verdict written to the
#: feedback file, then the local ledger writer. argv: stage status now.
EFFECTS["review_local"] = VERDICT + '''
stage, status, now = sys.argv[1:4]
round_ = item()["review_round_counts"][stage]["local"] + 1
text = compose(stage, f"LOCAL_MODEL_{stage.upper()}_REVIEW", status, "anthropic/claude-test", round_, now)
fp.assert_bundle_not_rejected(root, wid)
fp.ensure_feedback_dir(root, wid)
fp.assert_verdict_well_formed(text)
feedback = root / fp.resolve_feedback_dir(root, wid) / "REVIEW_FEEDBACK.md"
ws._write_review_feedback_atomically(feedback, text)
rel = feedback.relative_to(root).as_posix()
bundle_id, content_id = current_ids(stage)
writer = ws.record_local_plan_review if stage == "plan" else ws.record_local_implementation_review
ws.state_transaction(root, lambda state: writer(
    state, wid, verdict=status, bundle_id=bundle_id, review_content_id=content_id, round=round_, now=now,
    audit=ws.local_review_audit(root, state, wid, stage, feedback_text=text, feedback_path=rel),
    verdict_text=text))
if stage == "implementation" and status == "REVISE":
    ws.commit_pending_applying_review_feedback_entry(root, wid, attribution=())
'''

#: A person saves the external reviewer's verdict as REVIEW_FEEDBACK.md (no
#: state write). argv: stage status now.
EFFECTS["paste_manual_verdict"] = VERDICT + '''
stage, status, now = sys.argv[1:4]
round_ = item()["review_round_counts"][stage]["external"] + 1
text = compose(stage, f"MANUAL_EXTERNAL_{stage.upper()}_REVIEW", status, "openai/gpt-test", round_, now)
fp.ensure_feedback_dir(root, wid)
ws._write_review_feedback_atomically(root / fp.resolve_feedback_dir(root, wid) / "REVIEW_FEEDBACK.md", text)
'''

#: /record-manual-plan-review and /record-manual-implementation-review: the one
#: ingest of the verdict on file. argv: stage now.
EFFECTS["record_manual"] = COMMON + '''
stage, now = sys.argv[1:3]
text = (root / fp.resolve_feedback_dir(root, wid) / "REVIEW_FEEDBACK.md").read_text()
out = ws.ingest_manual_review_verdict(root, wid, stage=stage, verdict_text=text, now=now, two_stage_only=True)
if stage == "implementation" and out["verdict"] == "REVISE":
    ws.commit_pending_applying_review_feedback_entry(root, wid, attribution=())
'''

#: /approve-review plan (a person): the approval record, ONE commit of the plan
#: members and the state with the two trailers. A stand-in for the command's
#: journaled transaction (same end state and commit shape). argv: now.
EFFECTS["approve_plan"] = COMMON + '''
now = sys.argv[1]
confirmation = f"I approve {wid} at the plan stage"
bundle_id = fp.compute_bundle_id(root / fp.resolve_bundle_dir(root, wid, stage="plan"))[0]
content_id, projection = fp.compute_review_content_id_plan_stage_for_work_item(root, wid)
fields = fp.parse_review_feedback_binding_fields(ws.read_review_feedback(root, wid))
basis = ws.resolve_approval_basis(
    latest_round_status=fields["status"], feedback_bundle_id=fields["reviewed_bundle_id"],
    current_bundle_id=bundle_id, user_confirmation=confirmation, work_item_id=wid, stage="plan")
record = ws.build_approval_record(
    basis=basis, stage="plan", user_confirmation=confirmation, now=now, reviewed_bundle_id=bundle_id,
    approved_review_content_id=content_id, review_content_manifest=projection["review_content_manifest"])
members = ws.resolve_fresh_plan_approval_members(root, wid, state_path=Path(STATE))
ws.state_transaction(root, lambda state: ws.apply_plan_approval(state, wid, record, now))
git("add", "--", *members.paths)
git("commit", "-q", "-m", f"Approve the plan of {wid}\\n\\nWorkflow-Plan-Approval: {content_id}\\nWorkflow-Work-Item: {wid}")
head = git("rev-parse", "HEAD")
assert ws.discover_plan_approval_commit(root, wid, content_id, item()["base_commit"], "HEAD") == head
ws.verify_post_approval_manifest_match(root, item(), stage="plan", base_commit=item()["base_commit"], commit=head)
'''

#: /milestone-implement at IMPLEMENTING (worker): the next checkpoint started,
#: implemented and completed, in one commit with the checkpoint trailers.
#: (The command's claim and ownership guards are left out; they write only
#: gitignored runtime files.) argv: now.
EFFECTS["checkpoint"] = COMMON + '''
now = sys.argv[1]
registry = json.loads((root / item()["registry_path"]).read_text())
cid = ws.select_next_checkpoint(item(), registry)
head = git("rev-parse", "HEAD")
ws.state_transaction(root, lambda state: ws.transition_checkpoint_in_progress(
    state, wid, cid, start_commit=head, now=now))
(root / "app").mkdir(exist_ok=True)
(root / "app" / f"{cid}.txt").write_text(f"{cid} implemented\\n")
ws.state_transaction(root, lambda state: ws.complete_checkpoint(state, wid, cid, registry, now=now, repo_root=root))
git("add", "--", STATE, f"app/{cid}.txt")
git("commit", "-q", "-m", f"Implement {cid}\\n\\nWorkflow-Checkpoint: {cid}\\nWorkflow-Work-Item: {wid}")
ws.assert_gate_policy_fields_unchanged_or_tightened(root, git("rev-parse", "HEAD"))
'''

#: The implementation bundle of the current HEAD (shared): the author files,
#: the generator, and the fixture's portable manifest (no worktree_root).
BUNDLE = '''
def write_bundle(generator_stage):
    entry = item()
    revision = entry["implementation_revision"]
    content = ws.approval_review_content_id(
        root, stage="implementation", base_commit=entry["base_commit"], work_item_type=entry["work_item_type"],
        work_item_id=wid, head="HEAD", artifacts_path=fp.artifacts_path_for_work_item(wid))
    bundle = root / fp.resolve_bundle_dir(root, wid)
    bundle.mkdir(parents=True, exist_ok=True)
    rounds = "".join(f"\\n## Round {n}\\n\\nbuilt\\n" for n in range(1, revision + 1))
    (bundle / "IMPLEMENTATION_SUMMARY.md").write_text(f"# Summary\\n\\nimplementation_revision: {revision}\\n{rounds}")
    (bundle / "TEST_RESULTS.md").write_text("# Test results\\n\\nall green\\n")
    (bundle / "CONTEXT_FILES.txt").write_text("README.md\\n")
    (bundle / "REVIEW_REQUEST.md").write_text(
        f"# Review request\\n\\nstage: implementation\\nreview_content_id: {content}\\n")
    subprocess.run(["./scripts/prepare-ai-review.sh", entry["base_commit"], generator_stage, wid], cwd=root,
                   check=True, capture_output=True, text=True)
    import tarfile
    manifest = bundle / "MANIFEST.md"
    lines = manifest.read_bytes().splitlines(keepends=True)
    assert sum(line.startswith(b"worktree_root: ") for line in lines) == 1
    kept = b"".join(line for line in lines if not line.startswith(b"worktree_root: "))
    digest, _ = fp.compute_bundle_id(bundle, manifest_content_override=kept)
    manifest.write_bytes(b"".join(
        b"bundle_id: " + digest.encode() + b"\\n" if line.startswith(b"bundle_id: ") else line
        for line in kept.splitlines(keepends=True)))
    with tarfile.open(bundle.parent / "review-bundle.tar.gz", "w:gz") as archive:
        archive.add(bundle, arcname="current")
'''

#: /milestone-implement at SELF_REVIEWING_IMPLEMENTATION (worker): the entry
#: writer (a no-op after the last checkpoint), record_bundle_generation, its
#: record commit (the state file alone), then the bundle. argv: now.
EFFECTS["self_review_and_bundle"] = COMMON + BUNDLE + '''
now = sys.argv[1]
registry = json.loads((root / item()["registry_path"]).read_text())
before = (root / STATE).read_bytes()
ws.state_transaction(root, lambda state: ws.enter_self_reviewing_implementation(state, wid, registry, now=now))
if (root / STATE).read_bytes() != before:
    git("add", "--", STATE)
    git("commit", "-q", "-m", f"Enter SELF_REVIEWING_IMPLEMENTATION\\n\\nWorkflow-Work-Item: {wid}")
fp.assert_bundle_not_rejected(root, wid)
head = git("rev-parse", "HEAD")
ws.state_transaction(root, lambda state: ws.record_bundle_generation(
    state, wid, stage="implementation", head=head, now=now))
revision = item()["implementation_revision"]
if not ws.stage_scoped_state(root, wid):
    git("add", "--", STATE)
git("commit", "-q", "-m", "Record implementation bundle generation\\n\\n"
    f"Workflow-Bundle-Generation-Record: {wid}/{revision}\\nWorkflow-Work-Item: {wid}")
ws.validate_bundle_generation_record_commit(root, git("rev-parse", "HEAD"), wid)
write_bundle("implementation")
'''

#: /approve-review implementation (a person): the technical approval record and
#: its metadata-only commit. argv: now.
EFFECTS["approve_implementation"] = COMMON + '''
now = sys.argv[1]
confirmation = f"I approve {wid} at the implementation stage"
entry = item()
found = ws.verify_implementation_review_bundle(root, wid)
sets = fp.load_implementation_stage_classification(root, fp.artifacts_path_for_work_item(wid))
content_id, projection = fp.compute_review_content_id_implementation_stage_at_commit(
    root, entry["base_commit"], "HEAD", entry["work_item_type"], wid, *sets)
assert content_id == found["review_content_id"]
fields = fp.parse_review_feedback_binding_fields(ws.read_review_feedback(root, wid))
basis = ws.resolve_approval_basis(
    latest_round_status=fields["status"], feedback_bundle_id=fields["reviewed_bundle_id"],
    current_bundle_id=found["bundle_id"], user_confirmation=confirmation, work_item_id=wid, stage="implementation")
record = ws.build_approval_record(
    basis=basis, stage="implementation", user_confirmation=confirmation, now=now,
    reviewed_bundle_id=found["bundle_id"], approved_review_content_id=content_id,
    review_content_manifest=projection["review_content_manifest"],
    reviewed_content_commit=entry["reviewed_implementation_head"])
ws.state_transaction(root, lambda state: ws.apply_technical_approval(state, wid, record, now))
if not ws.stage_scoped_state(root, wid):
    git("add", "--", STATE)
git("commit", "-q", "-m", f"Approve the implementation of {wid}\\n\\n"
    f"Workflow-Technical-Approval: {content_id}\\nWorkflow-Work-Item: {wid}")
head = git("rev-parse", "HEAD")
ws.validate_technical_approval_commit(root, head, wid)
ws.verify_post_approval_manifest_match(root, item(), stage="implementation", base_commit=item()["base_commit"], commit=head)
'''

#: /prepare-functional-review (worker): the checklist committed with its
#: evidence trailer, and the feedback directory. No argv.
EFFECTS["functional_checklist"] = COMMON + '''
revision = item()["implementation_revision"]
path = root / ws.FUNCTIONAL_CHECKLIST_PATH
path.parent.mkdir(parents=True, exist_ok=True)
path.write_text(f"# Active milestone\\n\\n## Functional review checklist\\n\\n1. Exercise revision {revision}.\\n")
rel = path.relative_to(root).as_posix()
blob = git("hash-object", "--", rel)
git("add", "--", rel)
git("commit", "-q", "-m", "Functional review checklist\\n\\n"
    f"Workflow-Functional-Checklist: {wid}/{revision}/{blob}\\nWorkflow-Work-Item: {wid}", "--", rel)
fp.ensure_feedback_dir(root, wid)
'''

#: /accept-milestone (a person): a disposition for every recorded Optional
#: finding (new since 2.14.0: acceptance refuses without), complete_work_item,
#: the findings record, and the completion commit. argv: now.
EFFECTS["accept"] = COMMON + '''
now = sys.argv[1]
ws.validate_user_confirmation(f"I accept {wid} at the acceptance stage", work_item_id=wid, stage="acceptance")
state = json.loads((root / STATE).read_bytes())
skeleton = ws.finding_dispositions_skeleton(ws.finding_dispositions_report(root, state, wid), wid)
if skeleton["dispositions"]:
    known = ws.read_finding_dispositions(root, wid)
    skeleton["dispositions"] = {**known, **{key: {"disposition": "dropped", "reason": "not needed for this fixture"}
                                           for key in skeleton["dispositions"]}}
    (root / ws.finding_dispositions_path(wid)).write_text(json.dumps(skeleton, indent=2, sort_keys=True) + "\\n")
ws.assert_finding_dispositions_recorded(root, state, wid)
ws.state_transaction(root, lambda state: ws.complete_work_item(state, wid, now, repo_root=root))
state = json.loads((root / STATE).read_bytes())
paths = [path.as_posix() for path in ws.write_finding_dispositions_record(root, state, wid)]
git("add", "--", STATE, *paths)
git("commit", "-q", "-m", f"Accept the milestone of {wid}\\n\\nWorkflow-Work-Item: {wid}")
'''

#: /apply-plan-review (worker): the REVISE applied as a new plan revision --
#: registry, mapping and plan rewritten, publish_plan_revision, the review
#: inputs, the generator, the portable manifest and bind_plan_review_bundle
#: (the fixture's SEED_PLAN without the routing). argv: now.
EFFECTS["apply_plan_review"] = COMMON + '''
import tarfile
now = sys.argv[1]
entry = item()
revision = entry["plan_revision"] + 1
plan, registry_path, mapping_path = entry["plan_path"], entry["registry_path"], entry["mapping_path"]
registry = ws.generate_registry(wid, revision, [
    {"id": "CP1", "name": "one checkpoint", "depends_on": [], "complexity": 1, "session_target": 1}])
mapping = ws.generate_mapping(wid, {"R1": {"description": "one requirement", "checkpoint_ids": ["CP1"]}},
                              registry=registry)
ws.write_registry_and_mapping(root, Path(registry_path), Path(mapping_path), registry, mapping)
(root / plan).write_text(f"# {wid} plan (Revision {revision})\\n\\nA disposable fixture plan.\\n\\n"
                         + "Applied the review.\\n" * (revision - 1)
                         + "\\n<!-- CP1 -->\\n### CP1\\n<!-- /CP1 -->\\n" + ws.render_registry_markdown(registry) + "\\n")
content, _ = fp.compute_review_content_id_plan_stage_for_work_item(root, wid)
ws.state_transaction(root, lambda state: ws.publish_plan_revision(state, wid, revision, now, review_content_id=content))
inputs = root / fp.resolve_plan_review_inputs_dir(root, wid)
inputs.mkdir(parents=True, exist_ok=True)
(inputs / "REVIEW_REQUEST.md").write_text(
    f"# Review request\\n\\nstage: plan\\nwork item: {wid}\\nreview_content_id: {content}\\n")
(inputs / "TEST_RESULTS.md").write_text(
    f"stage: plan (revision {revision})\\nhead: {git('rev-parse', 'HEAD')}\\n\\nNo checks at the plan stage.\\n")
(inputs / "CONTEXT_FILES.txt").write_text("README.md\\n")
subprocess.run(["./scripts/prepare-ai-review.sh", entry["base_commit"], "plan", wid], cwd=root, check=True,
               capture_output=True, text=True)
bundle = root / fp.resolve_bundle_dir(root, wid, stage="plan")
manifest = bundle / "MANIFEST.md"
lines = manifest.read_bytes().splitlines(keepends=True)
assert sum(line.startswith(b"worktree_root: ") for line in lines) == 1
kept = b"".join(line for line in lines if not line.startswith(b"worktree_root: "))
digest, _ = fp.compute_bundle_id(bundle, manifest_content_override=kept)
manifest.write_bytes(b"".join(
    b"bundle_id: " + digest.encode() + b"\\n" if line.startswith(b"bundle_id: ") else line
    for line in kept.splitlines(keepends=True)))
with tarfile.open(bundle.parent / "review-bundle.tar.gz", "w:gz") as archive:
    archive.add(bundle, arcname="current")
binding = ws.verify_plan_review_bundle(root, wid)
ws.state_transaction(root, lambda state: ws.bind_plan_review_bundle(state, wid, binding=binding, now=now))
'''

#: The post-fix generation shared by the two apply commands: a fix commit
#: (argument other than "none"), the outcome the Workflow resolves, the record,
#: its commit and the bundle.
POST_FIX = BUNDLE + '''
def post_fix(fix, now):
    if fix != "none":
        path = root / "app" / "fix.txt"
        path.write_text((path.read_text() if path.exists() else "") + fix + "\\n")
        git("add", "--", "app/fix.txt")
        git("commit", "-q", "-m", "Apply the review fix")
    fp.assert_bundle_not_rejected(root, wid)
    head = git("rev-parse", "HEAD")
    outcome, superseded = ws.resolve_bundle_generation_outcome(
        root, item(), base_commit=item()["base_commit"], head=head)
    ws.state_transaction(root, lambda state: ws.record_bundle_generation(
        state, wid, stage="post-fix", head=head, now=now, outcome=outcome))
    trailers = f"Workflow-Bundle-Generation-Record: {wid}/{item()['implementation_revision']}\\nWorkflow-Work-Item: {wid}"
    if outcome == "same_content":
        trailers += f"\\nWorkflow-Supersedes: {superseded}"
    if not ws.stage_scoped_state(root, wid):
        git("add", "--", STATE)
    git("commit", "-q", "-m", f"Record implementation bundle generation\\n\\n{trailers}")
    ws.validate_bundle_generation_record_commit(root, git("rev-parse", "HEAD"), wid)
    write_bundle("post-fix")
    print(outcome)
'''

#: /apply-implementation-review (worker) at APPLYING_REVIEW_FEEDBACK. argv: now fix.
EFFECTS["apply_implementation_review"] = COMMON + POST_FIX + '''
now, fix = sys.argv[1:3]
assert item()["phase"] == "APPLYING_REVIEW_FEEDBACK"
ws.assert_apply_review_feedback_binding(root, item(), wid, stage="implementation",
                                        feedback_content=ws.read_review_feedback(root, wid))
post_fix(fix, now)
'''

#: /review-functional's output, or the person's own findings: FUNCTIONAL_REVIEW.md
#: in the feedback directory. argv: text.
EFFECTS["functional_findings"] = COMMON + '''
feedback = root / fp.resolve_feedback_dir(root, wid)
feedback.mkdir(parents=True, exist_ok=True)
(feedback / "FUNCTIONAL_REVIEW.md").write_text(f"# Functional review\\n\\n1. {sys.argv[1]}\\n")
'''

#: /apply-functional-review, bounded code change (worker): the technical
#: approval marked STALE and committed alone before the edit, the fix, the
#: post-fix generation, and the findings marked consumed. argv: now fix.
EFFECTS["apply_functional_review"] = COMMON + POST_FIX + '''
now, fix = sys.argv[1:3]
fp.assert_functional_review_not_already_consumed(root, wid)
ws.state_transaction(root, lambda state: ws.mark_technical_approval_stale(state, wid, now))
if not ws.stage_scoped_state(root, wid):
    git("add", "--", STATE)
if subprocess.run(["git", "diff", "--cached", "--quiet"], cwd=root).returncode:
    git("commit", "-q", "-m", "Mark the technical approval stale")
post_fix(fix, now)
fp.mark_functional_review_consumed(root, wid)
'''

#: /satisfy-gate plan (worker, role validator): the POLICY_SATISFIED record
#: built on the re-read state, one commit of the plan members and the state
#: with THREE trailers, then the floor commit when one is pending. argv: now.
EFFECTS["satisfy_plan"] = COMMON + '''
now = sys.argv[1]
members = ws.resolve_fresh_plan_approval_members(root, wid, state_path=Path(STATE))
box = {}
def mutate(state):
    box["record"] = ws.build_policy_approval_record(root, state, wid, "plan", now=now)
    return ws.apply_plan_approval(state, wid, box["record"], now)
ws.state_transaction(root, mutate)
record = box["record"]
git("add", "--", *members.paths)
git("commit", "-q", "-m", f"Approve the plan of {wid} by policy\\n\\n"
    f"Workflow-Plan-Approval: {record['approved_review_content_id']}\\nWorkflow-Work-Item: {wid}\\n"
    f"Workflow-Gate-Satisfied-By: {ws.gate_satisfied_by_trailer(record)}")
head = git("rev-parse", "HEAD")
ws.verify_post_approval_manifest_match(root, item(), stage="plan", base_commit=item()["base_commit"], commit=head)
print("floor commit:", ws.commit_gate_policy_floor(root, now=now))
'''

#: /satisfy-gate implementation (worker, role validator). argv: now.
EFFECTS["satisfy_implementation"] = COMMON + '''
now = sys.argv[1]
box = {}
def mutate(state):
    box["record"] = ws.build_policy_approval_record(root, state, wid, "implementation", now=now)
    return ws.apply_technical_approval(state, wid, box["record"], now)
ws.state_transaction(root, mutate)
record = box["record"]
if not ws.stage_scoped_state(root, wid):
    git("add", "--", STATE)
git("commit", "-q", "-m", f"Approve the implementation of {wid} by policy\\n\\n"
    f"Workflow-Technical-Approval: {record['approved_review_content_id']}\\nWorkflow-Work-Item: {wid}\\n"
    f"Workflow-Gate-Satisfied-By: {ws.gate_satisfied_by_trailer(record)}")
head = git("rev-parse", "HEAD")
ws.validate_technical_approval_commit(root, head, wid)
ws.verify_post_approval_manifest_match(root, item(), stage="implementation", base_commit=item()["base_commit"], commit=head)
print("floor commit:", ws.commit_gate_policy_floor(root, now=now))
'''

#: An orchestrator's functional_evidence result: one passing flow at HEAD
#: (row 38e asks for it under an automatic acceptance gate). argv: now.
EFFECTS["functional_evidence"] = COMMON + '''
now = sys.argv[1]
ws.record_functional_evidence(root, wid, {
    "flow_id": "flow-1", "status": "passed", "head": git("rev-parse", "HEAD"), "ran_at": now,
    "summary": {"message": "passed"}, "log_digest": "c" * 64, "run_ref": None, "reporter": "drive/1"}, now=now)
'''

#: /satisfy-gate acceptance (worker, role validator): the Workflow's own
#: satisfy_acceptance_gate with its `gh` query answered by a scripted green
#: pull request (no forge is reached; `origin` is only a github.com URL), the
#: dispositions, the findings record and the completion commit. argv: now.
EFFECTS["satisfy_acceptance"] = COMMON + '''
now, checks = sys.argv[1], (sys.argv[2:] or ["green"])[0]
ROLLUPS = {"green": {"name": "ci", "status": "COMPLETED", "conclusion": "SUCCESS"},
           "pending": {"name": "ci", "status": "IN_PROGRESS", "conclusion": ""}}
if "origin" not in git("remote").split():
    git("remote", "add", "origin", "https://github.com/owner/repo.git")
state = json.loads((root / STATE).read_bytes())
skeleton = ws.finding_dispositions_skeleton(ws.finding_dispositions_report(root, state, wid), wid)
if skeleton["dispositions"]:
    known = ws.read_finding_dispositions(root, wid)
    skeleton["dispositions"] = {**known, **{key: {"disposition": "dropped", "reason": "not needed for this fixture"}
                                           for key in skeleton["dispositions"]}}
    (root / ws.finding_dispositions_path(wid)).write_text(json.dumps(skeleton, indent=2, sort_keys=True) + "\\n")
def run(argv, timeout):
    commit = argv[argv.index("--search") + 1]
    return json.dumps([{"number": 7, "url": "https://github.com/owner/repo/pull/7", "state": "OPEN",
                        "headRefOid": commit, "reviewDecision": "", "reviews": [],
                        "statusCheckRollup": [ROLLUPS[checks]]}])
try:
    done = ws.satisfy_acceptance_gate(root, wid, now=now, run=run, resolve=lambda r: {"path": "gh", "sha256": "0" * 64})
except ws.GateNotSatisfiableError as refused:
    print("refused:", refused, file=sys.stderr)
    raise SystemExit(0)
state = json.loads((root / STATE).read_bytes())
paths = [path.as_posix() for path in ws.write_finding_dispositions_record(root, state, wid)]
git("add", "--", STATE, *paths)
git("commit", "-q", "-m", f"Accept the milestone of {wid} by policy\\n\\n"
    f"Workflow-Work-Item: {wid}\\nWorkflow-Gate-Satisfied-By: {done['trailer']}")
print("floor commit:", ws.commit_gate_policy_floor(root, now=now))
'''

#: A native executable among the installed scripts, as a candidate release has it: the file, and its digest in the
#: record of the installation. Nothing is committed.
EFFECTS["native"] = '''import hashlib
body = b"#!/bin/sh\\necho native \\"$@\\"\\n"
(root / "scripts/workflow").write_bytes(body)
(root / "scripts/workflow").chmod(0o755)
path = root / ".workflow-manager/installation.json"
record = json.loads(path.read_bytes())
record["managed"]["scripts/workflow"] = {"sha256": hashlib.sha256(body).hexdigest(), "executable": True}
# The script that is asked for the next action also writes down which executable it was given.
script, start = root / "scripts/workflow_protocol.py", 'if __name__ == "__main__":\\n'
text = script.read_text("utf-8")
assert text.count(start) == 1
text = text.replace(start, start + """    import os
    given = os.environ.get("WORKFLOW_PRIVATE_EXECUTABLE")
    with open("../flow.log", "a", encoding="utf-8") as log:
        same = given and os.access(given, os.X_OK) and open(given, "rb").read() == @BODY@
        log.write(f"{sys.argv[5]} was given the native executable: {bool(same)}\\\\n")
""".replace("@BODY@", repr(body)))
script.write_text(text, "utf-8")
record["managed"]["scripts/workflow_protocol.py"]["sha256"] = hashlib.sha256(text.encode("utf-8")).hexdigest()
path.write_text(json.dumps(record))
'''

#: What `gh pr list` says of the one pull request: `checks` is green, pending, failed or empty, `decision` a review
#: decision or "none".
PULL_REQUEST = COMMON + '''
import hashlib
def pull_request(commit, checks, decision):
    rollup = {"green": [{"name": "ci", "status": "COMPLETED", "conclusion": "SUCCESS"}],
              "pending": [{"name": "ci", "status": "IN_PROGRESS", "conclusion": ""}],
              "failed": [{"name": "ci", "status": "COMPLETED", "conclusion": "FAILURE"}], "empty": []}[checks]
    decision = "" if decision == "none" else decision
    reviews = [{"id": "review-1", "state": decision, "body": "Please look at the failing path.",
                "commit": {"oid": commit}}] if decision else []
    return json.dumps([{"number": 7, "url": "https://github.com/owner/repo/pull/7", "state": "OPEN", "headRefOid": commit,
                        "reviewDecision": decision, "reviews": reviews, "statusCheckRollup": rollup}])
'''

#: What an orchestrator reports of the pull request: the function behind `record-external-result`, which the command
#: calls with the time of the day. argv: now checks decision.
EFFECTS["report_pull_request"] = PULL_REQUEST + '''
now, checks, decision = sys.argv[1:4]
commit = ws.gate_policy.anchor_of(root, wid, json.loads((root / STATE).read_bytes())["work_items"][wid])["commit"]
raw = pull_request(commit, checks, decision)
ws.record_pr_fact(root, wid, {"forge": {
    "source": "github", "query": "pr-list-v1", "raw": raw, "raw_sha256": hashlib.sha256(raw.encode()).hexdigest(),
    "repository": "owner/repo", "queried_commit": commit, "fetched_by": {"name": "orchestrator", "version": "1"},
    "fetched_at": now}}, now=now)
'''

#: /apply-pr-review (worker): its first step, with the query of the Workflow answered by the pull request that is given,
#: the one write that consumes the key and, for an item that is opened again, the fix and its bundle.
#: argv: now checks decision.
EFFECTS["apply_pr_review"] = PULL_REQUEST + POST_FIX.replace(COMMON, "", 1) + '''
now, checks, decision = sys.argv[1:4]
result = ws.begin_pr_review(root, wid, now=now, resolve=lambda r: {"path": "gh", "sha256": "0" * 64},
                            run=lambda argv, timeout: pull_request(argv[argv.index("--search") + 1], checks, decision))
if result["result"] in ("reopened", "already_reopened"):
    ws.state_transaction(root, lambda state: ws.mark_pr_key_applied(state, wid, result["key"], now))
if result["result"] == "reopened":
    post_fix("fix the failing path", now)
print(json.dumps(result, sort_keys=True))
'''
