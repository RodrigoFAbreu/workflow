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


VARIANT = "review-request"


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
