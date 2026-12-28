"""Build and inspect a review target through its installed Workflow."""
import hashlib
import json
import os
import subprocess
import sys
import tarfile
from pathlib import Path

from git_settings import NO_TIDYING

WID = "wi-1"
STATE = "docs/ai-workflow/WORKFLOW_STATE.json"
AREA = Path(".ai-review") / WID
FEEDBACK = AREA / "feedback" / "REVIEW_FEEDBACK.md"
TIME = "2026-11-07T10:00:00Z"
SECTIONS = (
    "Blocking findings", "Important findings", "Optional findings", "Missing tests",
    "Architecture and maintainability concerns", "Migration and data-integrity concerns",
    "Usability concerns", "Required acceptance criteria",
)


def run(root, *args):
    done = subprocess.run(args, cwd=root, env={**os.environ, **NO_TIDYING}, stdin=subprocess.DEVNULL, capture_output=True, timeout=60)
    if done.returncode:
        raise AssertionError(f"{args[0]} exited {done.returncode}:\n{done.stdout!r}\n{done.stderr!r}")
    return done.stdout.decode("utf-8")


def git(root, *args):
    return run(root, "git", *args)


def workflow(root, code, *args):
    prelude = """import json, subprocess, sys
from pathlib import Path
root = Path.cwd()
sys.path.insert(0, str(root / "scripts"))
import workflow_fingerprint as fp
import workflow_state as ws
"""
    return run(root, sys.executable, "-B", "-E", "-s", "-c", prelude + code, *args)


def write_json(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value, indent=2) + "\n", encoding="utf-8")


def managed(root):
    return json.loads((root / ".workflow-manager/installation.json").read_bytes())["managed"]


def install(root, scripts, release):
    write_json(root / ".workflow-manager/installation.json", {
        "schema_version": 1, "workflow_version": release, "profile": "full", "managed": scripts,
    })


def digests(root):
    return {key: hashlib.sha256((root / key).read_bytes()).hexdigest()
            for key in sorted(managed(root))
            if key == "scripts/workflow" or
            (key.endswith(".py") and not key.endswith("_test.py") and key.count("/") == 1)}


def init(root):
    root.mkdir()
    git(root, "init", "--quiet", "--initial-branch=main", "--object-format=sha1", "--template=")
    for key, value in {
        "user.name": "Recorder", "user.email": "recorder@example.invalid", "core.filemode": "true",
        "core.autocrlf": "false", "commit.gpgsign": "false", "core.abbrev": "12",
        # Also for the commits that the effects of a scene make later, without its variables.
        "maintenance.auto": "false", "gc.auto": "0",
    }.items():
        git(root, "config", key, value)


def commit(root, message, *paths):
    git(root, "add", "--", *(paths or (".",)))
    git(root, "commit", "--quiet", "-m", message)
    return git(root, "rev-parse", "HEAD").strip()


def build(root, release_scripts, stage):
    init(root)
    (root / "scripts").mkdir()
    scripts = {}
    # These are the non-test scripts in the Controller v1.35.1 installation record.
    with tarfile.open(release_scripts) as archive:
        for member in archive:
            path = Path(member.name)
            assert member.isfile() and path.parent == Path("scripts") and path.suffix in (".py", ".sh")
            data = archive.extractfile(member).read()
            (root / path).write_bytes(data)
            (root / path).chmod(member.mode)
            scripts[member.name] = {"sha256": hashlib.sha256(data).hexdigest(),
                                    "executable": bool(member.mode & 0o111)}
    install(root, scripts, "2.29.22")
    (root / "README.md").write_text("recorder fixture\n")
    (root / ".gitignore").write_text(".ai-review/\n")
    write_json(root / "docs/ai-workflow/WORKFLOW_CONFIG.json", {
        "schema_version": 1, "default_workflow_version": "2.2", "supported_versions": ["1", "2.1", "2.2"],
    })
    write_json(root / STATE, {"schema_version": 1, "active_work_item_id": None, "work_items": {}})
    base = commit(root, "seed")
    workflow(root, SEED_PLAN, base)
    if stage == "implementation":
        commit(root, "seed state")
        workflow(root, SELF_REVIEW)
        commit(root, "implemented")
        workflow(root, GENERATION)
        commit(root, "generation record\n\nWorkflow-Bundle-Generation-Record: wi-1/1\nWorkflow-Work-Item: wi-1", STATE)
        bundle = root / AREA / "current"
        (bundle / "IMPLEMENTATION_SUMMARY.md").write_text("# Summary\n\nimplementation_revision: 1\n")
        (bundle / "TEST_RESULTS.md").write_text("# Test results\n\nall green\n")
        (bundle / "CONTEXT_FILES.txt").write_text("README.md\n")
        workflow(root, REQUEST)
        run(root, "./scripts/prepare-ai-review.sh", base, "implementation", WID)
        workflow(root, PORTABLE_BUNDLE)


# The Workflow allows a manifest without this optional location field. Rehash
# after dropping it so the fixture can keep exact bytes and commit IDs across runs.
PORTABLE_BUNDLE = '''
import tarfile
bundle = root / ".ai-review/wi-1/current"
manifest = bundle / "MANIFEST.md"
lines = manifest.read_bytes().splitlines(keepends=True)
assert sum(line.startswith(b"worktree_root: ") for line in lines) == 1
content = b"".join(line for line in lines if not line.startswith(b"worktree_root: "))
digest, _ = fp.compute_bundle_id(bundle, manifest_content_override=content)
lines = content.splitlines(keepends=True)
manifest.write_bytes(b"".join(
    b"bundle_id: " + digest.encode() + b"\\n" if line.startswith(b"bundle_id: ") else line
    for line in lines))
with tarfile.open(bundle.parent / "review-bundle.tar.gz", "w:gz") as archive:
    archive.add(bundle, arcname="current")
'''


SEED_PLAN = '''
wid, base = "wi-1", sys.argv[1]
plan = "docs/ai-workflow/wi-1-PLAN.md"
registry_path = "docs/ai-workflow/registry/wi-1-registry.json"
mapping_path = "docs/ai-workflow/requirements/wi-1-mapping.json"
artifacts = "docs/ai-workflow/registry/wi-1-artifacts.json"
now = "2026-11-07T08:00:00Z"
config = json.loads((root / "docs/ai-workflow/WORKFLOW_CONFIG.json").read_text())
ws.state_transaction(root, lambda state: ws.route_work_item(
    state, config, work_item_id=wid, work_item_type="product", work_item_kind="product", plan_path=plan,
    registry_path=registry_path, plan_revision=1, now=now, mapping_path=mapping_path, base_commit=base, repo_root=root))
registry = ws.generate_registry(wid, 1, [
    {"id": "CP1", "name": "one checkpoint", "depends_on": [], "complexity": 1, "session_target": 1}])
mapping = ws.generate_mapping(wid, {"R1": {"description": "one requirement", "checkpoint_ids": ["CP1"]}},
                              registry=registry)
ws.write_registry_and_mapping(root, Path(registry_path), Path(mapping_path), registry, mapping)
declarations = ws.generate_artifacts_declarations(wid, plan, registry_path, mapping_path, work_item_type="product")
(root / artifacts).write_text(json.dumps(declarations, indent=2) + "\\n")
(root / plan).write_text("# wi-1 plan (Revision 1)\\n\\nA disposable fixture plan.\\n\\n"
                         "<!-- CP1 -->\\n### CP1\\n<!-- /CP1 -->\\n" + ws.render_registry_markdown(registry) + "\\n")
subprocess.run(["git", "add", "-N", "--", plan, registry_path, mapping_path, artifacts], check=True)
content, _ = fp.compute_review_content_id_plan_stage_for_work_item(root, wid)
ws.state_transaction(root, lambda state: ws.publish_plan_revision(state, wid, 1, now, review_content_id=content))
inputs = root / fp.resolve_plan_review_inputs_dir(root, wid)
inputs.mkdir(parents=True, exist_ok=True)
(inputs / "REVIEW_REQUEST.md").write_text(
    f"# Review request\\n\\nstage: plan\\nwork item: {wid}\\nreview_content_id: {content}\\n")
(inputs / "TEST_RESULTS.md").write_text(f"stage: plan (revision 1)\\nhead: {base}\\n\\nNo checks at the plan stage.\\n")
(inputs / "CONTEXT_FILES.txt").write_text("README.md\\n")
subprocess.run(["./scripts/prepare-ai-review.sh", base, "plan", wid], check=True)
''' + PORTABLE_BUNDLE + '''
binding = ws.verify_plan_review_bundle(root, wid)
ws.state_transaction(root, lambda state: ws.bind_plan_review_bundle(state, wid, binding=binding, now=now))
'''

SELF_REVIEW = '''
def patch(state):
    entry = state["work_items"]["wi-1"]
    entry["phase"] = "SELF_REVIEWING_IMPLEMENTATION"
    entry["checkpoints"] = {"CP1": {"status": "COMPLETE", "start_commit": entry["base_commit"]}}
    entry["plan_approval"] = {"status": "CURRENT", "basis": "LEGACY_V1", "user_confirmation": "fixture",
                              "reviewed_bundle_id": None, "approved_review_content_id": None,
                              "review_content_manifest": None, "reviewed_content_commit": None,
                              "legacy_evidence": None, "waived_guarantees": [], "recorded_at": "2026-11-07T08:00:00Z"}
    return state
ws.state_transaction(root, patch)
'''

GENERATION = '''
head = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
ws.state_transaction(root, lambda state: ws.record_bundle_generation(
    state, "wi-1", stage="implementation", head=head, now="2026-11-07T09:00:00Z"))
'''

REQUEST = '''
entry = json.loads((root / "docs/ai-workflow/WORKFLOW_STATE.json").read_bytes())["work_items"]["wi-1"]
content = ws.approval_review_content_id(
    root, stage="implementation", base_commit=entry["base_commit"], work_item_type="product",
    work_item_id="wi-1", head="HEAD", artifacts_path=fp.artifacts_path_for_work_item("wi-1"))
(root / ".ai-review/wi-1/current/REVIEW_REQUEST.md").write_text(
    f"# Review request\\n\\nstage: implementation\\nreview_content_id: {content}\\n")
'''


def compose(values, status="APPROVE", *, model="anthropic/claude-test", filler=""):
    lines = ["# Review Decision", "", f"Status: {status}",
             f"Reviewed bundle ID: {values['bundle_id']}", f"Reviewed base commit: {values['base_commit']}",
             f"Work item: {WID}", f"Reviewed review_content_id: {values['review_content_id']}",
             f"{values['revision_label']} {values['revision']}", f"Reviewer role: {values['reviewer_role']}"]
    if model is not None and values["gate"]["requires_distinct"]:
        lines.append(f"Reviewer model: {model}")
    lines += [f"Review round: {values['round']}", f"Completed at: {TIME}", ""]
    body = {
        "Blocking findings": "- B1: The thing cannot stand." if status == "BLOCK" else "None.",
        "Important findings": "- I1: The thing is wrong." if status == "REVISE" else "None.",
        "Optional findings": "- O1: A note for later." + filler,
    }
    for name in SECTIONS:
        lines += [f"## {name}", "", body.get(name, "None."), ""]
    return "\n".join(lines)


# The Workflow's in-place command sequence, also used to seed pending feedback.
IN_PLACE = '''
stage, status, now, round_, path, commit = sys.argv[1:]
text = Path(path).read_text()
fp.assert_bundle_not_rejected(root, "wi-1")
fp.ensure_feedback_dir(root, "wi-1")
fp.assert_verdict_well_formed(text)
feedback = root / fp.resolve_feedback_dir(root, "wi-1") / "REVIEW_FEEDBACK.md"
ws._write_review_feedback_atomically(feedback, text)
rel = feedback.relative_to(root).as_posix()
if stage == "plan":
    writer = ws.record_local_plan_review
    bundle_id = fp.compute_bundle_id(root / fp.resolve_bundle_dir(root, "wi-1", stage="plan"))[0]
    content_id = fp.compute_review_content_id_plan_stage_for_work_item(root, "wi-1")[0]
else:
    writer = ws.record_local_implementation_review
    found = ws.verify_implementation_review_bundle(root, "wi-1")
    bundle_id, content_id = found["bundle_id"], found["review_content_id"]
ws.state_transaction(root, lambda state: writer(
    state, "wi-1", verdict=status, bundle_id=bundle_id, review_content_id=content_id, round=int(round_), now=now,
    audit=ws.local_review_audit(root, state, "wi-1", stage, feedback_text=text, feedback_path=rel),
    verdict_text=text))
if stage == "implementation" and status == "REVISE" and commit == "yes":
    ws.commit_pending_applying_review_feedback_entry(root, "wi-1", attribution=())
'''


def state(root):
    return json.loads((root / STATE).read_bytes())


def identity(root):
    return json.loads(run(root, sys.executable, "-B", "scripts/workflow_protocol.py",
                          "--protocol-major", "1", "--repo-root", str(root), "next-action", "--work-item", WID)
                      )["result"]["basis"]["state_identity"]


def written(root):
    """Return state and every feedback file as bytes."""
    files = [root / STATE, *sorted(p for p in (root / ".ai-review").rglob("*") if "feedback" in p.parts)]
    return {path.relative_to(root).as_posix(): path.read_bytes() for path in files if path.is_file()}


def snapshot(root):
    """Compare file bytes by digest and record the full commit graph and index status."""
    return {
        "files": {path: [len(data), hashlib.sha256(data).hexdigest()] for path, data in written(root).items()},
        "status": git(root, "status", "--porcelain=v1", "--untracked-files=all").splitlines(),
        "history": git(root, "log", "--date=raw", "--format=%H %P%n%an <%ae> %ad%n%cn <%ce> %cd%n%B", "--name-only").splitlines(),
    }
