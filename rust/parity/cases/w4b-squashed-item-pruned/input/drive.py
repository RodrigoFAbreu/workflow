"""Run a whole sequence of commands on one side of a parity case.

The generator writes this file, followed by one scenario, into a case's `input/drive.py`.
Usage: drive.py SIDE GENERATOR_SCRIPT BINARY FIXTURE NEXT_PROGRAM_JSON STEP_PROGRAM...
Every command's output is printed, so the case's stdout is the record of the sequence.
"""
import json
import os
import re
import shutil
import subprocess
import sys

SIDE, SCRIPT, BINARY, FIXTURE = sys.argv[1:5]
NEXT = json.loads(sys.argv[5])
STEPS = sys.argv[6:]
STATE = "docs/ai-workflow/WORKFLOW_STATE.json"
HOOK = ".git/hooks/pre-commit"


def say(*text):
    print(*text, flush=True)


def git(*args):
    return subprocess.run(["git", *args], check=True, capture_output=True, text=True).stdout


def write(path, text):
    os.makedirs(os.path.dirname(path) or ".", exist_ok=True)
    with open(path, "w") as handle:
        handle.write(text)


def read(path):
    with open(path) as handle:
        return handle.read()


def exclude(line):
    with open(".git/info/exclude", "a") as handle:
        handle.write(line + "\n")


def stable_root():
    """A `git` that answers `/proc/self/cwd` for the worktree root, as the generator's fixture
    does under PARITY_G2_STABLE_ROOT, so the manifest's `worktree_root` matches in every run."""
    tools = os.path.join(os.environ["HOME"], "drive-tools")
    os.makedirs(tools, exist_ok=True)
    real = shutil.which("git")
    with open(os.path.join(tools, "git"), "w") as handle:
        handle.write('#!/bin/bash\nif [[ "$*" == "rev-parse --show-toplevel" ]]; then\n'
                     f'  {real!r} "$@" >/dev/null || exit $?\n  echo /proc/self/cwd; exit 0\nfi\n'
                     f'exec {real!r} "$@"\n')
    os.chmod(os.path.join(tools, "git"), 0o755)
    return dict(os.environ, PATH=tools + ":" + os.environ["PATH"])


def step(*args, show=True):
    """One `workflow <noun> <verb>` command; a checkpoint owner token is random, so it is masked."""
    done = subprocess.run([*STEPS, *args], capture_output=True, text=True, env=STABLE)
    say("$ workflow", re.sub(r"(--owner-token )\S+", r"\1<token>", " ".join(args)))
    if show or done.returncode != 0:
        say(re.sub(r'("owner_token": )"[^"]+"', r'\1"<token>"', done.stdout).rstrip())
        if done.stderr:
            say("stderr:", done.stderr.rstrip())
    say("exit", done.returncode)
    try:
        return json.loads(done.stdout)
    except ValueError:
        return {}


def generate(stage, work_item, base):
    """The bundle generator of this side; the per-run names it prints are left out."""
    done = subprocess.run([sys.executable, FIXTURE, SIDE, SCRIPT, BINARY, base, stage, work_item],
                          capture_output=True, text=True)
    say("$ prepare-ai-review", stage, work_item)
    for line in (done.stdout + done.stderr).splitlines():
        if not line.startswith(("wrote:", "pinned snapshot:")):
            say(line)
    say("exit", done.returncode)


def state():
    return json.loads(read(STATE))


def item(work_item):
    return state()["work_items"][work_item]


def inputs(stage, work_item):
    """The author-written bundle inputs, from the values `bundle inputs-context` gives."""
    context = step("bundle", "inputs-context", "--stage", stage, "--work-item", work_item)
    directory, content = context["inputs_dir"], context["review_content_id"]
    write(f"{directory}/REVIEW_REQUEST.md",
          f"# Review request\n\nstage: {stage}\nwork item: {work_item}\nreview_content_id: {content}\n")
    if stage == "plan":
        write(f"{directory}/TEST_RESULTS.md",
              f"stage: plan (revision {context['plan_revision']})\nhead: {context['head']}\n")
    else:
        write(f"{directory}/IMPLEMENTATION_SUMMARY.md",
              f"implementation_revision: {context['implementation_revision']}\n\nWhat was built.\n")
        write(f"{directory}/TEST_RESULTS.md", "ran: the narrow checks for this round\n")
    write(f"{directory}/CONTEXT_FILES.txt", "")


def manifest_field(manifest, name):
    return re.search(rf"^{name}: (\S+)$", read(manifest), re.M).group(1)


def verdict(path, manifest, status, work_item, role=None, findings="None."):
    lines = ["# Review Decision", "", f"Status: {status}", ""]
    if role:
        lines.append(f"Reviewer role: {role}")
    lines += [f"Reviewed bundle ID: {manifest_field(manifest, 'bundle_id')}",
              f"Reviewed base commit: {manifest_field(manifest, 'base_commit')}",
              f"Work item: {work_item}"]
    if role:
        lines.append(f"Reviewed review_content_id: {manifest_field(manifest, 'review_content_id')}")
    lines += ["", "## Blocking findings", "", findings, "", "## Important findings", "", "None.", "",
              "## Optional findings", "", "None.", ""]
    write(path, "\n".join(lines))


def refuse_commits():
    write(HOOK, "#!/bin/sh\necho 'interrupted before the commit' >&2\nexit 1\n")
    os.chmod(HOOK, 0o755)


def allow_commits():
    os.remove(HOOK)


def summary(entry):
    stages = entry.get("implementation_review_stages") or {}
    return "phase=%s implementation_revision=%s reviews=%s" % (
        entry.get("phase"), entry.get("implementation_revision"),
        sorted((name, value.get("verdict")) for name, value in stages.items() if isinstance(value, dict)))


def snap(label, work_item):
    """What HEAD, the index and the working tree hold now."""
    say("--", label)
    say("head:", git("rev-parse", "HEAD").strip(), "commits:", git("rev-list", "--count", "HEAD").strip())
    say(git("log", "-1", "--format=%B").rstrip())
    say("staged:", git("diff", "--cached", "--name-only").split())
    say("status:", git("status", "--porcelain=v1", "--untracked-files=no").splitlines())
    for where, rev in (("HEAD", "HEAD:"), ("index", ":"), ("worktree", None)):
        document = json.loads(git("show", rev + STATE)) if rev else state()
        items = document["work_items"]
        say(f"{where}: {summary(items[work_item])} items={sorted(items)}")


def finish():
    shutil.rmtree(".ai-review", ignore_errors=True)
    os.remove("drive.py")


exclude("/drive.py")
STABLE = stable_root()


CLONE = False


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
