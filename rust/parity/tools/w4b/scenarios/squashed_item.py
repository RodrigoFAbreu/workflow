# A finished item lands on `main` as one squash commit with a blank body; its branch is deleted and
# its objects pruned, so the commits its state records are in no object database. A new item then
# runs on that `main`, or on a fresh clone of it (CLONE, from the generator).
def use(work_item):
    global WI, PLAN, REGISTRY, MAPPING, ARTIFACTS, APP, BUNDLE, BASE
    WI = work_item
    PLAN = f"docs/milestones/{WI}-plan.md"
    REGISTRY = f"docs/ai-workflow/registry/{WI}-registry.json"
    MAPPING = f"docs/ai-workflow/requirements/{WI}-mapping.json"
    ARTIFACTS = f"docs/ai-workflow/registry/{WI}-artifacts.json"
    APP = f"app/src/main/kotlin/{WI}.kt"
    BUNDLE = f".ai-review/{WI}/current/MANIFEST.md"
    BASE = git("rev-parse", "HEAD").strip()


def approved_plan():
    route()
    plan_document(1, ["CP1"])
    sync(1, ["CP1"])
    publish(1)
    bundle("plan", BASE)
    bind()
    review("plan", "record-local", "APPROVE")
    review("plan", "ingest-manual", "APPROVE")
    approve("plan")
    shows("approved")


def checkpoint():
    started = step("checkpoint", "start", "--work-item", WI)
    write(APP, f"// {WI}\n")
    git("add", "--", APP)
    step("checkpoint", "complete", "--work-item", WI, "--checkpoint", "CP1", "--owner-token",
         started["owner_token"], "--stage-path", APP)
    shows("checkpoint complete")


def recorded(value):
    """Every full commit or object id anywhere in a state entry."""
    if isinstance(value, dict):
        value = list(value.values())
    if isinstance(value, list):
        return set().union(*map(recorded, value))
    return {value} if isinstance(value, str) and re.fullmatch("[0-9a-f]{40}", value) else set()


def is_commit(name):
    return subprocess.run(["git", "cat-file", "-e", name + "^{commit}"], capture_output=True).returncode == 0


say("== the first item, on its branch")
first, main_before = WI, git("rev-parse", "HEAD").strip()
git("checkout", "-q", "-b", "milestone/" + first)
use(first)
approved_plan()
checkpoint()
step("impl", "enter-self-review", "--work-item", WI)
step("bundle", "record-generation", "--work-item", WI, "--stage", "implementation")
bundle("implementation", BASE)
review("implementation", "record-local", "APPROVE")
review("implementation", "ingest-manual", "APPROVE")
approve("implementation")
write(CHECKLIST, "# Active milestone\n\n## Functional review checklist (revision "
                 f"{item(WI)['implementation_revision']})\n\n- flow 1\n")
step("functional", "checklist-commit", "--work-item", WI)
confirmation = f"I approve {WI} at the acceptance stage"
step("accept", "preflight", "--work-item", WI, "--confirmation", confirmation)
step("accept", "complete", "--work-item", WI, "--confirmation", confirmation)
step("accept", "finish", "--work-item", WI)
shows("accepted")
say("status:", git("status", "--porcelain=v1").splitlines())

say("== squashed onto main, the branch forgotten")
branch_commits = git("rev-list", f"{main_before}..HEAD").split()
in_branch = sorted(recorded(item(first)) & set(branch_commits))
git("checkout", "-q", "main")
git("merge", "-q", "--squash", "milestone/" + first)
git("commit", "-q", "-m", "feat: " + first)
git("branch", "-q", "-D", "milestone/" + first)
git("reflog", "expire", "--expire=now", "--all")
git("gc", "-q", "--prune=now")
if CLONE:
    clone = os.path.join(os.environ["HOME"], "clone")
    git("clone", "-q", "--no-local", ".", clone)
    here = os.getcwd()
    os.chdir(clone)
say("main:", git("log", "--format=%H %s").splitlines(), "trailers:", git("log", "--format=%(trailers)").split())
say("branch commits:", len(branch_commits), "still in the repository:", sum(map(is_commit, branch_commits)))
say("recorded branch commits:", len(in_branch))
for sha in in_branch:
    say(sha, "in the repository:", is_commit(sha))
say("phase:", item(first)["phase"])

say("== its id is not free")
git("checkout", "-q", "-b", "milestone/next-item")
use(first)
route()

say("== the next item")
use("next-item")
approved_plan()
checkpoint()
step("checkpoint", "start", "--work-item", WI)
say("commits:", git("log", "--format=%H %s").splitlines())
say("tree:", git("ls-tree", "-r", "HEAD").splitlines())
say("status:", git("status", "--porcelain=v1").splitlines())
say("phases:", sorted((name, entry["phase"]) for name, entry in state()["work_items"].items()))
if CLONE:
    os.chdir(here)
finish()
