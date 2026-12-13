"""Deterministic repository fixtures for the functional and acceptance rows."""
import copy
import functools
import hashlib
import json
import pathlib
import sys
import tempfile
from types import SimpleNamespace

REPO = pathlib.Path(__file__).resolve().parents[4]
sys.path.append(str(REPO / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
sys.path[:0] = [str(frozen_scripts()), str(REPO / "rust/parity/adapters"), str(REPO / "rust/parity")]
sys.dont_write_bytecode = True
import parity as harness
import workflow_fingerprint as fp
import workflow_forge as forge
import workflow_gate_policy as gp
import workflow_gate_policy_test as gpt
import workflow_protocol as p
import workflow_state as ws
import workflow_test_harness as h

WI = "wi"
AFR = "AWAITING_FUNCTIONAL_REVIEW"
DONE = "MILESTONE_COMPLETE"
VERSIONS = ("1", "2.1", "2.2")
STATE = ws.DEFAULT_STATE_PATH.as_posix()
PLAN = "docs/ai-workflow/WORKFLOW_V2_PLAN.md"
REG = "docs/ai-workflow/registry/wi-registry.json"
MAPPING = "docs/ai-workflow/requirements/wi-mapping.json"
POLICY = "docs/ai-workflow/GATE_POLICY.json"
CHECKLIST = ws.FUNCTIONAL_CHECKLIST_PATH
DECLARATIONS = fp.artifacts_path_for_work_item(WI).as_posix()
REVIEW = ".ai-review/wi/feedback/FUNCTIONAL_REVIEW.md"
MARKER = ".ai-review/wi/feedback/FUNCTIONAL_REVIEW.consumed"
REJECTED = ".ai-review/wi/REJECTED"
NOW = "2026-10-03T12:00:00Z"
CHECKLIST_TEXT = "# Active milestone\n\n## Functional review checklist\n\n- exercise the flow\n"
REVIEW_TEXT = "# Functional review\n\n- a finding\n"
ABSENT = object()


def dumps(value):
    return json.dumps(value, indent=2, ensure_ascii=False) + "\n"


def blob(value):
    raw = value.encode()
    return hashlib.sha1(f"blob {len(raw)}\0".encode() + raw).hexdigest()


def checklist(revision=1, text=CHECKLIST_TEXT, *, trailer_blob=None, item=WI, **kw):
    digest = blob(text) if trailer_blob is None else trailer_blob
    return {"id": "checklist", "message": f"checklist\n\nWorkflow-Functional-Checklist: {item}/{revision}/{digest}\n"
                                           f"Workflow-Work-Item: {item}\n",
            "files": {CHECKLIST: text}, **kw}


def with_key(text, lit):
    """The JSON object `text` with one more key, `"x"`, holding the JSON literal `lit`."""
    return json.dumps(json.loads(text), indent=2, ensure_ascii=False)[:-2] + ',\n  "x": ' + lit + "\n}\n"


def with_key_bytes(text, raw):
    """`with_key(text, ...)` as bytes, the key `"x"` holding the JSON string whose UTF-8 is `raw`
    (bytes Python decodes with surrogatepass)."""
    return with_key(text, '"@"').encode().replace(b'"@"', b'"' + raw + b'"')


def put(root, rel, content):
    path = root / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    if isinstance(content, tuple):
        path.symlink_to(content[1])
    else:
        path.write_bytes(content if isinstance(content, bytes) else content.encode())


@functools.lru_cache(maxsize=None)
def fixture(registry="terminal", history="current", registry_key=None, declarations_key=None, registry_item=WI):
    """`registry_key` and `declarations_key` add the key `"x"` with that JSON literal to the
    committed registry and artifact declarations, so the plan approval and the technical
    approval cover the file that holds it. `registry_item` is the item the registry declares."""
    registry_rows = [] if registry == "none" else [{"id": "C1", "depends_on": ["C2"] if registry == "blocked" else []}]
    registry_text = dumps(h.base_registry(registry_item, checkpoints=registry_rows))
    if registry_key is not None:
        registry_text = with_key(registry_text, registry_key)
    declarations = ws.generate_artifacts_declarations(WI, PLAN, REG, MAPPING, work_item_type="process")
    declarations["implementation_stage"]["protected_paths"][h.BUNDLE_ITEM_IMPLEMENTATION_PATH] = "fixture"
    plan_text = "# Plan (Revision 1)\n\n<!-- C1 -->\nC1.\n<!-- /C1 -->\n"
    base_files = {REG: registry_text, PLAN: plan_text, MAPPING: dumps(h.base_mapping()),
                  fp.artifacts_path_for_work_item(WI).as_posix():
                      dumps(declarations) if declarations_key is None else with_key(dumps(declarations), declarations_key),
                  ".gitignore": ".ai-review/\n"}
    commits = [
        {"id": "base", "message": "plan\n", "files": base_files, "branch": "main"},
        {"id": "anchor", "message": "implementation\n", "files": {h.BUNDLE_ITEM_IMPLEMENTATION_PATH: "implementation\n"}},
    ]
    if history == "absent":
        pass
    elif history == "committed-empty":
        commits.append(checklist(text=""))
    elif history == "wrong-round":
        commits.append(checklist(2))
    elif history == "other-item":
        commits.append(checklist(item="other"))
    elif history == "false-blob":
        commits.append(checklist(trailer_blob=blob(CHECKLIST_TEXT).upper()))
    elif history == "blank-blob":
        commits.append(checklist(trailer_blob=""))
    elif history == "superseded":
        commits.extend([checklist(text="old\n", branch="main") | {"id": "old"}, checklist()])
    elif history == "duplicate":
        commits.extend([checklist() | {"id": "first"}, checklist() | {"files": {}}])
    elif history == "side":
        commits.extend([checklist(branch="side"),
                        {"id": "tip", "branch": "main", "parents": ["checklist"], "message": "merge\n"}])
    else:
        assert history == "current", history
        commits.append(checklist())
    spec = {"commits": commits}
    with tempfile.TemporaryDirectory(prefix="p5f-fixture-") as rootstr:
        root = pathlib.Path(rootstr)
        home = root / "home"
        cwd = root / "repo"
        home.mkdir()
        cwd.mkdir()
        (home / "empty-gitconfig").touch()
        env = harness.hermetic_env(SimpleNamespace(env={}), home, {"GIT_CEILING_DIRECTORIES": rootstr})
        labels = harness.sha_labels(harness.build_repo("fixture", harness.parse_repo("fixture", spec), cwd, env))
        item = ws.default_work_item(
            work_item_id=WI, work_item_kind="process", work_item_type="process", plan_path=PLAN,
            registry_path=None if registry == "none" else REG, mapping_path=MAPPING, base_commit=labels["base"],
            governing_workflow_version="2.2", plan_revision=1, last_transition="t0")
        item.update(phase=AFR, implementation_revision=1, state_revision=1, feedback_layout="scoped",
                    reviewed_implementation_head=labels["anchor"])
        if registry == "terminal":
            item["checkpoints"] = {"C1": {"status": "COMPLETE", "start_commit": labels["base"]}}
        manifest = [{"path": path, **fp._snapshot_worktree(cwd, path)} for path in (PLAN, REG, MAPPING)]
        item["plan_approval"] = ws.build_approval_record(
            basis="EXTERNAL_APPROVE", stage="plan", user_confirmation="approved", now=NOW,
            reviewed_bundle_id="b" * 64, approved_review_content_id="c" * 64, review_content_manifest=manifest)
        identity = gp.identity_at(cwd, WI, item, labels["anchor"])
        assert gp.identity_at(cwd, WI, item, labels["HEAD"]) == identity, history
        item["technical_approval"] = ws.build_approval_record(
            basis="EXTERNAL_APPROVE", stage="implementation", user_confirmation="approved", now=NOW,
            reviewed_bundle_id="b" * 64, approved_review_content_id=identity, review_content_manifest=[],
            reviewed_content_commit=labels["anchor"])
    return spec, item, labels


def state_for(version, phase=AFR, registry="terminal", history="current", **keys):
    spec, item, labels = fixture(registry, history, **keys)
    item = copy.deepcopy(item)
    item.update(phase=phase, governing_workflow_version=version)
    state = h.base_state(wi=item)
    state["active_work_item_id"] = None if phase == DONE else WI
    return copy.deepcopy(spec), state, labels


def evidence(item):
    return item.setdefault("gate_evidence", gp.empty_gate_evidence())


def flow(item, labels, status="passed", *, flow_id="main", head="anchor"):
    record = gpt.functional_record(labels[head], status=status, flow_id=flow_id)
    record.update(identity=item["technical_approval"]["approved_review_content_id"], recorded_at=NOW)
    evidence(item)["functional"][flow_id] = record


def fact(item, labels, *, reported=False, seq=1, head="anchor", state="OPEN",
         decision="", checks="success", number=7):
    tip = labels[head]
    review = (gpt.approved(tip) if decision == "APPROVED" else
              gpt.changes_requested(tip) if decision == "CHANGES_REQUESTED" else [])
    raw = json.dumps([] if state == "NONE" else [
        gpt.pr_record(tip, state=state, number=number, decision=decision, checks=checks, reviews=review)])
    derived = forge.parse_forge_raw(raw, "o/r", tip)
    provenance = {"source": "orchestrator_forge" if reported else "workflow_gh",
                  "raw_sha256": hashlib.sha256(raw.encode()).hexdigest()}
    if not reported:
        provenance.update(gh_path="/fixture/gh", gh_sha256="b" * 64)
    derived.update(provenance=provenance, repository="o/r", queried_commit=tip,
                   identity_at_head=item["technical_approval"]["approved_review_content_id"] if derived["head"] else None)
    value = dict(derived, fact_id=hashlib.sha256(gp.canonical_bytes(derived)).hexdigest(),
                 observed_at=NOW, ingest_seq=seq)
    ev = evidence(item)
    ev["pr_reported" if reported else "pr"] = value
    ev["pr_keys"]["ingest_seq"] = max(seq, ev["pr_keys"]["ingest_seq"])
    return value


def policy(**acceptance):
    return {"schema_version": 1, "gates": {"acceptance": acceptance}}


def edit(item, changes):
    for key, value in changes.items():
        if value is ABSENT:
            item.pop(key, None)
        else:
            item[key] = value
