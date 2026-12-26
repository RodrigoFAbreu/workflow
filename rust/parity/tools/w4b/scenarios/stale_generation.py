# A local plan REVISE, then /apply-plan-review whose generation is refused after the publication.
# VARIANT (from the generator) is the stale author input: "review-request" or "test-results".
import hashlib

ITEM_DIR = f".ai-review/{WI}"
unmasked_say = say


def say(*text):
    """`say`, with the random name of the generator's staging directory masked."""
    unmasked_say(*(re.sub(r"staging-[0-9a-f]{32}", "staging-<random>", t) if isinstance(t, str) else t for t in text))


def review_area():
    """Every entry under the item's review folder but the author's inputs and the feedback: a
    file's digest, or "dir"."""
    found = {}
    for base, folders, files in os.walk(ITEM_DIR):
        if base == ITEM_DIR:
            folders[:] = [name for name in folders if name not in ("plan-inputs", "feedback")]
        for name in folders:
            found[os.path.relpath(os.path.join(base, name), ITEM_DIR) + "/"] = "dir"
        for name in files:
            with open(os.path.join(base, name), "rb") as handle:
                found[os.path.relpath(os.path.join(base, name), ITEM_DIR)] = hashlib.sha256(handle.read()).hexdigest()
    return dict(sorted(found.items()))


def at(label):
    entry = item(WI)
    binding = entry.get("plan_review_binding") or {}
    say("--", label)
    say("phase:", entry["phase"], "plan_revision:", entry.get("plan_revision"),
        "registry:", json.loads(read(REGISTRY))["plan_revision"], "binding:", binding.get("status"))


def stale_generation():
    inputs("plan", WI)
    directory = f"{ITEM_DIR}/plan-inputs"
    if VARIANT == "review-request":
        write(f"{directory}/REVIEW_REQUEST.md", f"# Review request\n\nreview_content_id: {'a' * 64}\n")
    else:
        write(f"{directory}/TEST_RESULTS.md", "stage: plan (revision 1)\nhead: HEAD\n\nstale\n")
    generate("plan", WI, BASE)


route()
plan_document(1, ["CP1"])
sync(1, ["CP1"])
publish(1)
bundle("plan", BASE)
bind()
at("revision 1, bound")
say("== the local REVISE and /apply-plan-review")
review("plan", "record-local", "REVISE")
at("revised")
step("plan", "entry", "--work-item", WI, "--command", "apply-plan-review")
step("review", "apply-check", "--work-item", WI, "--stage", "plan")
plan_document(2, ["CP1"])
write(PLAN, read(PLAN).replace("Plan body.", "Plan body, revised."))
sync(2, ["CP1"])
publish(2)
at("published")

say("== the generation with a stale input")
before = review_area()
for name in before:
    say("before:", name)
stale_generation()
after = review_area()
say("-- after the refused generation")
say("current/, the archive and every other entry as before:", after == before)
say("entries added or changed:", sorted(name for name in after if before.get(name) != after[name]))
say("entries removed:", sorted(set(before) - set(after)))
say("staging left:", sorted(name for name in review_area() if "staging" in name))
say("REJECTED:", os.path.exists(f"{ITEM_DIR}/REJECTED"))
at("after the refused generation")
step("plan", "entry", "--work-item", WI, "--command", "apply-plan-review")
say("-- the reader refuses, and writes nothing")
state_before = read(STATE)
step("review", "context", "--work-item", WI, "--stage", "plan")
say("state as before:", read(STATE) == state_before)

say("== the explicit re-run")
bundle("plan", BASE)
bind()
at("regenerated and bound")
step("review", "context", "--work-item", WI, "--stage", "plan")
finish()
