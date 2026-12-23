# A "1" or "2.1" item at external implementation review: the apply command's step 0 with its
# commit, then the same entry left uncommitted.
WI = "wi"
BUNDLE = ".ai-review/wi/current/MANIFEST.md"
FEEDBACK = ".ai-review/wi/feedback/REVIEW_FEEDBACK.md"


def fix(text):
    write("impl.txt", text)
    git("commit", "-q", "-m", "fix(wi): review finding", "-m", "Workflow-Work-Item: wi", "--", "impl.txt")


BASE = item(WI)["base_commit"]
say("== governing version", item(WI)["governing_workflow_version"])
say("== round 1: the entry is committed, then the round regenerates")
verdict(FEEDBACK, BUNDLE, "REVISE", WI, findings="- a finding")
step("review", "apply-begin", "--stage", "implementation")
snap("entered", WI)
fix("fix 1\n")
step("bundle", "record-generation", "--stage", "post-fix")
inputs("post-fix", WI)
generate("post-fix", WI, BASE)
snap("regenerated", WI)

say("== round 2: the entry is left uncommitted (the feedback still names the old bundle)")
step("review", "apply-begin", "--stage", "implementation")
snap("uncommitted entry", WI)
fix("fix 2\n")
step("bundle", "record-generation", "--stage", "post-fix")
inputs("post-fix", WI)
generate("post-fix", WI, BASE)
snap("refused", WI)
finish()
