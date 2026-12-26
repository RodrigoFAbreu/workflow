# The plan approval of an item whose declaration protects a companion file that is only in the
# working tree. FILE (from the generator): "content" (latin-1 text, one character per byte),
# "executable", "crash" (kill the approval after its commit and take it over), "config" (a git
# filter driver, which a repository fixture cannot configure), "stored" (the content as git stores
# it under the committed .gitattributes, when that is not "content") and "late" (attributes that
# appear between the reviews and the approval).
import hashlib

COMPANION = "docs/ai-workflow/requirements/milestone-9-companion.txt"
unmasked_say = say


def say(*text):
    """`say`, with the random name of the generator's staging directory masked."""
    unmasked_say(*(re.sub(r"staging-[0-9a-f]{32}", "staging-<random>", t) if isinstance(t, str) else t for t in text))


def companion(content):
    with open(COMPANION, "wb") as handle:
        handle.write(content.encode("latin-1"))
    os.chmod(COMPANION, 0o755 if FILE.get("executable") else 0o644)


def on_disk():
    with open(COMPANION, "rb") as handle:
        return handle.read()


def committed():
    """The companion's entry in HEAD: its mode, blob and bytes, against the file on disk."""
    say("-- the companion in the approval commit")
    say(git("ls-tree", "HEAD", "--", COMPANION).rstrip())
    blob = subprocess.run(["git", "cat-file", "blob", f"HEAD:{COMPANION}"], check=True, capture_output=True).stdout
    say("committed bytes:", len(blob), hashlib.sha256(blob).hexdigest(), blob)
    say("file bytes:", len(on_disk()), hashlib.sha256(on_disk()).hexdigest(), on_disk())
    say("the same bytes:", blob == on_disk())
    say("commit:", git("show", "--raw", "--no-abbrev", "--no-renames", "--format=%H", "HEAD").rstrip())
    say("approval commits:", git("log", "--format=%B").count("Workflow-Plan-Approval:"))
    say("status:", git("status", "--porcelain=v1").splitlines())


def crash_after_commit():
    """This side's own `gate approve`, killed at its first git command after the commit's window;
    then `gate evidence` and `gate takeover` with the literal it names (the token is random)."""
    global STABLE
    normal, tools = STABLE, os.path.join(os.environ["HOME"], "crash-tools")
    os.makedirs(tools)
    with open(os.path.join(tools, "git"), "w") as handle:
        handle.write('#!/bin/sh\ncase "$*" in \'interpret-trailers --parse\'*) kill -9 $PPID; exit 1;; esac\n'
                     f'exec {shutil.which("git", path=normal["PATH"])!r} "$@"\n')
    os.chmod(os.path.join(tools, "git"), 0o755)
    STABLE = dict(normal, PATH=tools + ":" + normal["PATH"])
    approve("plan")
    STABLE = normal
    say("-- killed")
    say("head:", git("log", "-1", "--format=%s").rstrip(), "phase in the working tree:", item(WI)["phase"])
    evidence = step("gate", "evidence", show=False)
    say("journal:", evidence["result"], evidence["outcome"], "guard:", evidence["guard"])
    done = subprocess.run([*STEPS, "gate", "takeover", "--work-item", WI, "--authorization",
                           evidence["takeover_literal"]], capture_output=True, text=True, env=STABLE)
    say("$ workflow gate takeover")
    say(done.stdout.rstrip(), done.stderr.rstrip())
    say("exit", done.returncode)


def refused(label):
    say("--", label)
    approve("plan")
    say("phase:", item(WI)["phase"], "commits:", git("rev-list", "--count", "HEAD").strip(),
        "tracked:", bool(git("ls-files", "--", COMPANION)))


for key, command in FILE.get("config", {}).items():
    git("config", key, command)
route()
plan_document(1, ["CP1"])
sync(1, ["CP1"])
companion(FILE["content"])
declarations = json.loads(read(ARTIFACTS))
declarations["plan_stage"]["protected_paths"].append(COMPANION)
write(ARTIFACTS, json.dumps(declarations, indent=2) + "\n")
say("companion tracked:", bool(git("ls-files", "--", COMPANION)))
if "stored" in FILE:
    say("== git would store other bytes than the file's")
    say("the file's blob:", git("hash-object", "--no-filters", COMPANION).strip(),
        "git's blob:", git("hash-object", COMPANION).strip())
    publish(1)
    bundle("plan", BASE)
    bind()
    refused("no bundle, no approval")
    say("== the file in the form git stores")
    companion(FILE["stored"])
publish(1)
bundle("plan", BASE)
bind()
review("plan", "record-local", "APPROVE")
review("plan", "ingest-manual", "APPROVE")
say("companion tracked:", bool(git("ls-files", "--", COMPANION)))
if "late" in FILE:
    write(".git/info/attributes", FILE["late"])
    refused("attributes that appear after the reviews")
    os.remove(".git/info/attributes")
    say("-- and are gone again")
if FILE.get("crash"):
    crash_after_commit()
else:
    approve("plan")
shows("approved")
committed()
say("-- the approval holds: a checkpoint starts")
step("checkpoint", "start", "--work-item", WI)
finish()
