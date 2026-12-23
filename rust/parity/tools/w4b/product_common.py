# A `product` work item, driven from a repository with no work item.
WI = "milestone-9"
PLAN = "docs/milestones/milestone-9-plan.md"
REGISTRY = "docs/ai-workflow/registry/milestone-9-registry.json"
MAPPING = "docs/ai-workflow/requirements/milestone-9-mapping.json"
ARTIFACTS = "docs/ai-workflow/registry/milestone-9-artifacts.json"
APP = "app/src/main/kotlin/Feature.kt"
NOTE = "docs/ai-workflow/requirements/milestone-9-ledger.md"
CHECKLIST = "docs/ACTIVE_MILESTONE.md"
BUNDLE = ".ai-review/milestone-9/current/MANIFEST.md"
ROLE = {"record-local": "LOCAL_MODEL_{}_REVIEW", "ingest-manual": "MANUAL_EXTERNAL_{}_REVIEW"}


def plan_document(revision, checkpoints, anchored=None):
    """The plan document, with an anchor pair around each checkpoint of `anchored` (default all)."""
    pairs = checkpoints if anchored is None else anchored
    body = "".join(f"<!-- {c} -->\n{c} -- {c} work.\n<!-- /{c} -->\n\n" if c in pairs else f"{c} -- {c} work.\n\n"
                   for c in checkpoints)
    write(PLAN, f"# {WI} plan (Revision {revision})\n\nPlan body.\n\n{body}")


def sync(revision, checkpoints):
    rows = [{"id": c, "name": c, "depends_on": checkpoints[:n], "complexity": "S", "session_target": 1}
            for n, c in enumerate(checkpoints)]
    write(".ai-review/checkpoints.json", json.dumps(rows))
    write(".ai-review/requirements.json", json.dumps(
        {f"R{n + 1}": {"description": f"do {c}", "checkpoint_ids": [c]} for n, c in enumerate(checkpoints)}))
    step("plan", "sync-registry", "--work-item", WI, "--checkpoints-file", ".ai-review/checkpoints.json",
         "--requirements-file", ".ai-review/requirements.json", "--plan-revision", str(revision),
         "--artifacts", "write", show=False)


def route():
    step("plan", "route", "--work-item", WI, "--work-item-type", "product", "--work-item-kind", "product",
         "--plan-path", PLAN, "--registry-path", REGISTRY, "--mapping-path", MAPPING, "--plan-revision", "1", "--base-commit", BASE)


def publish(revision):
    return step("plan", "publish", "--work-item", WI, "--plan-revision", str(revision))


def bundle(stage, base):
    inputs(stage, WI)
    generate(stage, WI, base)


def bind():
    step("plan", "bind", "--work-item", WI)


def review(stage, command, status):
    verdict(".ai-review/verdict.md", BUNDLE, status, WI, ROLE[command].format(stage.upper()),
            "None." if status == "APPROVE" else "- a finding")
    extra = ["--two-stage-only", "true"] if command == "ingest-manual" and stage == "implementation" else []
    step("review", command, "--work-item", WI, "--stage", stage, *extra, "--verdict-file",
         ".ai-review/verdict.md", show=status != "APPROVE")


def approve(stage):
    step("gate", "approve", "--work-item", WI, "--stage", stage, "--confirmation",
         f"I approve {WI} at the {stage} stage")


def shows(label):
    entry = item(WI)
    say("--", label)
    say("type:", entry["work_item_type"], "phase:", entry["phase"], "plan_revision:", entry.get("plan_revision"),
        "implementation_revision:", entry.get("implementation_revision"))
    say("last commit:", git("log", "-1", "--format=%B").rstrip())
    say("files:", git("show", "--name-only", "--format=", "HEAD").split())


BASE = git("rev-parse", "HEAD").strip()
