def checkpoint(name, content):
    started = step("checkpoint", "start", "--work-item", WI)
    write(APP, content)
    git("add", "--", APP)
    step("checkpoint", "complete", "--work-item", WI, "--checkpoint", name, "--owner-token",
         started["owner_token"], "--stage-path", APP)


def generation(stage):
    step("bundle", "record-generation", "--work-item", WI, "--stage", stage)
    bundle(stage, BASE)
    shows("generated")


def fix(path, content):
    write(path, content)
    git("add", "--", path)
    git("commit", "-q", "-m", "fix(milestone-9): finding", "-m", f"Workflow-Work-Item: {WI}", "--", path)


def approve_reviews():
    review("implementation", "record-local", "APPROVE")
    review("implementation", "ingest-manual", "APPROVE")


route()
plan_document(1, ["CP1", "CP2"])
sync(1, ["CP1", "CP2"])
publish(1)
bundle("plan", BASE)
bind()
review("plan", "record-local", "APPROVE")
review("plan", "ingest-manual", "APPROVE")
approve("plan")

say("== both checkpoints, the first round")
checkpoint("CP1", "// CP1\n")
checkpoint("CP2", "// CP1 + CP2\n")
step("impl", "enter-self-review", "--work-item", WI)
generation("implementation")
say("== a REVISE round")
review("implementation", "record-local", "REVISE")
fix(APP, "// round 2\n")
generation("post-fix")
say("== two same-content rounds in a chain")
for number in (1, 2):
    review("implementation", "record-local", "REVISE")
    fix(NOTE, f"# ledger\n\nfindings {number}\n")
    generation("post-fix")
    if number == 1:
        say("-- the same generation again")
        generate("post-fix", WI, BASE)
        shows("unchanged")
say("== provenance recovery after an excluded-only commit")
fix(NOTE, "# ledger\n\nrecorded after the generation\n")
found = step("impl", "provenance-diagnose", "--work-item", WI)
step("impl", "provenance-recover", "--work-item", WI, "--superseded", found["t"], "--confirmation",
     f"recover {WI} superseding {found['t']}")
shows("recovered")
bundle("post-fix", BASE)
step("impl", "provenance-diagnose", "--work-item", WI)
approve_reviews()
approve("implementation")
shows("technically approved")

say("== functional review, one bounded fix")
revision = item(WI)["implementation_revision"]
write(CHECKLIST, f"# Active milestone\n\n## Functional review checklist (revision {revision})\n\n- flow 1\n")
step("functional", "checklist-commit", "--work-item", WI)
write(".ai-review/milestone-9/feedback/FUNCTIONAL_REVIEW.md", "Finding 1: the label is wrong.\n")
step("functional", "begin-apply", "--work-item", WI)
step("gate", "mark-stale", "--work-item", WI)
fix(APP, "// functional fix\n")
write(CHECKLIST, read(CHECKLIST) + "\nround 2: finding 1 fixed\n")
git("commit", "-q", "-m", "docs(milestone-9): checklist update", "--", CHECKLIST)
step("bundle", "record-generation", "--work-item", WI, "--stage", "post-fix")
bundle("post-fix", BASE)
step("functional", "consume", "--work-item", WI)
shows("regenerated")
approve_reviews()
approve("implementation")

say("== acceptance")
revision = item(WI)["implementation_revision"]
write(CHECKLIST, f"# Active milestone\n\n## Functional review checklist (revision {revision})\n\n- flow 1 again\n")
step("functional", "checklist-commit", "--work-item", WI)
confirmation = f"I approve {WI} at the acceptance stage"
step("accept", "preflight", "--work-item", WI, "--confirmation", confirmation)
step("accept", "complete", "--work-item", WI, "--confirmation", confirmation)
step("accept", "finish", "--work-item", WI)
shows("accepted")
finish()
