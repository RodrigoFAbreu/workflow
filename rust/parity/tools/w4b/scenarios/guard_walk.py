# Walk one work item of VERSION through the automatic rows of the protocol's table: ask
# `next-action`, then run the step that is its command's guard sequence.
FEEDBACK = ".ai-review/milestone-9/feedback/REVIEW_FEEDBACK.md"
TWO_STAGE = VERSION != "1"


def automatic(expected):
    done = subprocess.run([*NEXT, "next-action", "--work-item", WI], capture_output=True, text=True, env=STABLE)
    try:
        result = json.loads(done.stdout)["result"]
    except (ValueError, KeyError):
        say("== row", expected, "next-action failed:", done.returncode, done.stdout, done.stderr)
        return
    say("== row", expected, "-> row", result["row"], result["disposition"],
        (result["action"] or {}).get("id"), "phase", item(WI)["phase"])


def guard(expected, *args):
    automatic(expected)
    answer = step(*args, show=False)
    say("guard:", answer.get("ok"), answer.get("result"), (answer.get("binding") or {}).get("binding")
        if isinstance(answer.get("binding"), dict) else "")
    return answer


def variant(stage, name):
    """The three shapes of a REVISE the apply commands bind: whole, without the binding lines,
    and naming another bundle."""
    lines = ["# Review Decision", "", "Status: REVISE", ""]
    content = manifest_field(BUNDLE, "review_content_id")
    if name != "no fields":
        bundle_id = manifest_field(BUNDLE, "bundle_id") if name == "plain" else "f" * 64
        lines.append(f"Reviewed bundle ID: {bundle_id}")
        if name == "plain":
            lines.append(f"Reviewed base commit: {BASE}")
        lines.append(f"Work item: {WI}")
    lines.append(f"Reviewed review_content_id: {content}")
    write(FEEDBACK, "\n".join(lines + ["", "## Blocking findings", "", "- a finding", ""]))
    say("-- feedback:", stage, name)


def set_version():
    document = state()
    document["work_items"][WI]["governing_workflow_version"] = VERSION
    write(STATE, json.dumps(document, indent=2) + "\n")


def plan_apply():
    step("plan", "entry", "--work-item", WI, "--command", "apply-plan-review", show=False)
    return "review", "apply-check", "--work-item", WI, "--stage", "plan"


def entry():
    return "plan", "entry", "--work-item", WI, "--command", "milestone-plan"


def revised_plan():
    plan_document(1, ["CP1"])
    sync(1, ["CP1"])


say("governing version", VERSION)
route()
set_version()
if TWO_STAGE:
    guard("7", *entry())
    revised_plan()
    publish(1)
    bundle("plan", BASE)
    bind()
    step("plan", "entry", "--work-item", WI, "--command", "milestone-plan", "--explicit-id", "true", show=False)
    guard("9", *entry())
    # The withdrawn content is consumed: only a new revision binds again.
    plan_document(2, ["CP1"])
    sync(2, ["CP1"])
    publish(2)
    bundle("plan", BASE)
    bind()
    guard("12", "review", "context", "--work-item", WI, "--stage", "plan")
    review("plan", "record-local", "REVISE")
    for name in ("plain", "no fields", "stale id"):
        variant("plan", name)
        guard("8", *plan_apply())
    plan_document(3, ["CP1"])
    sync(3, ["CP1"])
    publish(3)
    bundle("plan", BASE)
    bind()
    review("plan", "record-local", "APPROVE")
    verdict(FEEDBACK, BUNDLE, "APPROVE", WI, "MANUAL_EXTERNAL_PLAN_REVIEW")
    guard("13", "review", "ingest-manual", "--work-item", WI, "--stage", "plan")
else:
    # A "1" plan needs no anchor pairs.
    plan_document(1, ["CP1"], anchored=())
    sync(1, ["CP1"])
    publish(1)
    bundle("plan", BASE)
    for row, status in (("17", "BLOCK"), ("18", "REVISE")):
        verdict(FEEDBACK, BUNDLE, status, WI, findings="- a finding")
        guard(row, *plan_apply())
    verdict(FEEDBACK, BUNDLE, "APPROVE", WI)
approve("plan")

say("== implementation")
if TWO_STAGE:
    started = guard("23", "checkpoint", "start", "--work-item", WI)
    write(APP, "// CP1\n")
    git("add", "--", APP)
    step("checkpoint", "complete", "--work-item", WI, "--checkpoint", "CP1", "--owner-token",
         started["owner_token"], "--stage-path", APP, show=False)
    guard("24", "impl", "enter-self-review", "--work-item", WI)
else:
    # A "1" item has no checkpoint rows: its implementation is one commit at self review.
    document = state()
    document["work_items"][WI]["phase"] = "SELF_REVIEWING_IMPLEMENTATION"
    write(STATE, json.dumps(document, indent=2) + "\n")
    write(APP, "// round 1\n")
    git("add", "--", APP)
    git("commit", "-q", "-m", "implement", "-m", f"Workflow-Work-Item: {WI}")
step("bundle", "record-generation", "--work-item", WI, "--stage", "implementation", show=False)
bundle("implementation", BASE)

apply_begin = ("review", "apply-begin", "--work-item", WI, "--stage", "implementation")


def regenerate(number):
    write(APP, f"// fix {number}\n")
    git("add", "--", APP)
    git("commit", "-q", "-m", "fix", "-m", f"Workflow-Work-Item: {WI}", "--", APP)
    step("bundle", "record-generation", "--work-item", WI, "--stage", "post-fix", show=False)
    bundle("post-fix", BASE)


if VERSION == "2.2":
    guard("26", "review", "context", "--work-item", WI, "--stage", "implementation")
    review("implementation", "record-local", "REVISE")
    for name in ("plain", "no fields", "stale id"):
        variant("implementation", name)
        guard("36", *apply_begin)
    regenerate(1)
    review("implementation", "record-local", "APPROVE")
    verdict(FEEDBACK, BUNDLE, "APPROVE", WI, "MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW")
    guard("27", "review", "ingest-manual", "--work-item", WI, "--stage", "implementation", "--two-stage-only",
          "true")
else:
    for number, (row, status) in enumerate((("31", "BLOCK"), ("32", "REVISE")), 1):
        verdict(FEEDBACK, BUNDLE, status, WI, findings="- a finding")
        guard(row, *apply_begin)
        guard("36", *apply_begin)
        regenerate(number)
    verdict(FEEDBACK, BUNDLE, "APPROVE", WI)
approve("implementation")

say("== functional review")
write(CHECKLIST, "# Active milestone\n\n## Functional review checklist\n\n- flow 1\n")
guard("37", "functional", "checklist-commit", "--work-item", WI)
write(".ai-review/milestone-9/feedback/FUNCTIONAL_REVIEW.md", "Finding 1: the label is wrong.\n")
guard("38", "functional", "begin-apply", "--work-item", WI)
finish()
