# The plan bundle of an open amendment, read out of the archive a reviewer gets.
import hashlib
import tarfile

ARCHIVE = ".ai-review/milestone-9/review-bundle.tar.gz"
PATCH = "AMENDMENT_DIFF.patch"


def archive(label):
    """Every regular member of the archive with its mode (less the bits a umask decides) and
    digest, and the amendment patch in full."""
    say("-- the archive:", label)
    with tarfile.open(ARCHIVE) as tar:
        members = {m.name: tar.extractfile(m).read() for m in tar if m.isfile()}
        modes = {m.name: m.mode & ~0o022 for m in tar if m.isfile()}
    for name in sorted(members):
        say(f"{modes[name]:o}", hashlib.sha256(members[name]).hexdigest(), name)
    if PATCH not in members:
        say("no", PATCH)
        return
    for path in (".ai-review/milestone-9/" + PATCH, ".ai-review/milestone-9/current/" + PATCH):
        if os.path.exists(path):
            with open(path, "rb") as handle:
                say("the member is the file", path + ":", handle.read() == members[PATCH])
    say("patch bytes:", len(members[PATCH]))
    say(members[PATCH].decode())


route()
plan_document(1, ["CP1"])
sync(1, ["CP1"])
publish(1)
bundle("plan", BASE)
archive("no amendment")
bind()
review("plan", "record-local", "APPROVE")
review("plan", "ingest-manual", "APPROVE")
approve("plan")
started = step("checkpoint", "start", "--work-item", WI, show=False)
write(APP, "// CP1\n")
git("add", "--", APP)
step("checkpoint", "complete", "--work-item", WI, "--checkpoint", "CP1", "--owner-token",
     started["owner_token"], "--stage-path", APP)
step("amendment", "request", "--work-item", WI, "--confirmation", f"I request the amendment of {WI}",
     "--reason", "the design changed")
plan_document(2, ["CP1", "CP2"])
write(PLAN, read(PLAN).replace("Plan body.", "Plan body, amended to the new design: caf\u00e9."))
sync(2, ["CP1", "CP2"])
publish(2)
bundle("plan", BASE)
shows("amending")
say("the amended plan is not committed:", "amended to the new design" not in git("show", f"HEAD:{PLAN}"))
archive("an open amendment")
say("-- a second round of the same amendment")
bind()
review("plan", "record-local", "REVISE")
plan_document(3, ["CP1", "CP2"])
write(PLAN, read(PLAN).replace("Plan body.", "Plan body, amended a second time."))
sync(3, ["CP1", "CP2"])
publish(3)
bundle("plan", BASE)
archive("the second round")
finish()
