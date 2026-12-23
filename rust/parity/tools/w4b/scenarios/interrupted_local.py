# A "2.2" item at local implementation review, with another item's uncommitted entry in the
# state file.
WI = "wi"
LOCAL = "LOCAL_MODEL_IMPLEMENTATION_REVIEW"
BUNDLE = ".ai-review/wi/current/MANIFEST.md"


def other_item():
    document = state()
    document["work_items"]["other-item"] = {
        "work_item_id": "other-item", "work_item_type": "process", "phase": "PLANNING",
        "state_revision": 1, "last_transition": "2026-01-01T00:00:00Z"}
    write(STATE, json.dumps(document, indent=2) + "\n")


def fix(text):
    write("impl.txt", text)
    git("commit", "-q", "-m", "fix(wi): review finding", "-m", "Workflow-Work-Item: wi", "--", "impl.txt")


def local_revise():
    verdict(".ai-review/verdict.md", BUNDLE, "REVISE", WI, LOCAL, "- a finding")
    step("review", "record-local", "--stage", "implementation", "--verdict-file", ".ai-review/verdict.md")


BASE = item(WI)["base_commit"]
other_item()
say("== round 1: the entry commit is interrupted after staging, then resumed")
refuse_commits()
local_revise()
snap("interrupted", WI)
allow_commits()
step("review", "apply-begin", "--stage", "implementation")
snap("resumed", WI)
step("review", "apply-begin", "--stage", "implementation")
snap("run again", WI)
fix("fix 1\n")
step("bundle", "record-generation", "--stage", "post-fix")
inputs("post-fix", WI)
generate("post-fix", WI, BASE)
snap("regenerated", WI)

say("== round 2: the write is never committed, so the post-fix record is refused")
refuse_commits()
local_revise()
allow_commits()
git("reset", "-q", "--", STATE)
snap("uncommitted write", WI)
fix("fix 2\n")
step("bundle", "record-generation", "--stage", "post-fix")
inputs("post-fix", WI)
generate("post-fix", WI, BASE)
snap("refused", WI)
finish()
