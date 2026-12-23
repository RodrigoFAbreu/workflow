# A "2.2" item: a manual REVISE after an uncommitted local APPROVE, its commit interrupted; then
# then a same-content round, a late problem after both APPROVEs, an entry after a provenance
# recovery, and the technical approval.
WI = "wi"
LOCAL = "LOCAL_MODEL_IMPLEMENTATION_REVIEW"
MANUAL = "MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW"
BUNDLE = ".ai-review/wi/current/MANIFEST.md"


def other_item():
    document = state()
    document["work_items"]["other-item"] = {
        "work_item_id": "other-item", "work_item_type": "process", "phase": "PLANNING",
        "state_revision": 1, "last_transition": "2026-01-01T00:00:00Z"}
    write(STATE, json.dumps(document, indent=2) + "\n")


def review(command, status, role, findings="None."):
    verdict(".ai-review/verdict.md", BUNDLE, status, WI, role, findings)
    extra = ["--two-stage-only", "true"] if command == "ingest-manual" else []
    step("review", command, "--stage", "implementation", *extra, "--verdict-file", ".ai-review/verdict.md")


def fix(path, text):
    write(path, text)
    git("add", "--", path)
    git("commit", "-q", "-m", "fix(wi): review finding", "-m", "Workflow-Work-Item: wi", "--", path)


BASE = item(WI)["base_commit"]
other_item()
say("== round 1: local APPROVE left uncommitted, manual REVISE, interrupted staging")
review("record-local", "APPROVE", LOCAL)
refuse_commits()
review("ingest-manual", "REVISE", MANUAL, "- a finding")
snap("interrupted", WI)
allow_commits()
step("review", "apply-begin", "--stage", "implementation")
snap("resumed", WI)
step("review", "apply-begin", "--stage", "implementation")
snap("run again", WI)
fix("impl.txt", "fix 1\n")
step("bundle", "record-generation", "--stage", "post-fix")
inputs("post-fix", WI)
generate("post-fix", WI, BASE)
snap("regenerated", WI)

say("== round 2: the fix is in an excluded file, so the content is the same")
review("record-local", "REVISE", LOCAL, "- a note")
entry = git("rev-parse", "HEAD").strip()
fix("docs/ROADMAP.md", "findings recorded\n")
step("bundle", "record-generation", "--stage", "post-fix")
say("commits since the entry:", git("rev-list", "--count", entry + "..HEAD").strip())
inputs("post-fix", WI)
generate("post-fix", WI, BASE)
snap("regenerated", WI)

def approve_both():
    review("record-local", "APPROVE", LOCAL)
    review("ingest-manual", "APPROVE", MANUAL)


def fix_and_regenerate(path, text):
    fix(path, text)
    step("bundle", "record-generation", "--stage", "post-fix")
    inputs("post-fix", WI)
    generate("post-fix", WI, BASE)
    snap("regenerated", WI)


say("== round 3: a late problem after both APPROVEs")
approve_both()
step("review", "apply-begin", "--stage", "implementation")
snap("entered", WI)
fix_and_regenerate("impl.txt", "fix 3\n")

say("== round 4: the entry from a HEAD the provenance recovery left at the terminal phase")
approve_both()
fix("docs/ROADMAP.md", "findings recorded again\n")
found = step("impl", "provenance-diagnose")
step("impl", "provenance-recover", "--work-item", WI, "--superseded", found.get("t", "-"), "--confirmation",
     f"recover {WI} superseding {found.get('t', '-')}")
inputs("post-fix", WI)
generate("post-fix", WI, BASE)
snap("recovered", WI)
# The recovery republished the bundle: the late finding names the new one.
verdict(".ai-review/wi/feedback/REVIEW_FEEDBACK.md", BUNDLE, "APPROVE", WI, MANUAL)
step("review", "apply-begin", "--stage", "implementation")
snap("entered", WI)
fix_and_regenerate("impl.txt", "fix 4\n")

say("== both APPROVEs left uncommitted reach the gate")
approve_both()
step("gate", "check", "--stage", "implementation")
step("gate", "approve", "--work-item", WI, "--stage", "implementation", "--confirmation",
     f"I approve {WI} at the implementation stage")
snap("approved", WI)
finish()
