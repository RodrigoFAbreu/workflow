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


# The first plan approval of a repository whose state file was never committed. The journal of the
# approval is copied while it is open, and this side's own verifier is then run on it.
JOURNAL = ".ai-review/runtime/PLAN_APPROVAL_JOURNAL.json"
COPY = os.path.join(os.environ["HOME"], "journal.json")


def state_at_head():
    return git("ls-tree", "HEAD", "--", STATE).split()[:2]


def approve_keeping_the_journal():
    """`gate approve`, with a `git` that copies the journal at its first git command after the commit."""
    global STABLE
    normal, tools = STABLE, os.path.join(os.environ["HOME"], "journal-tools")
    os.makedirs(tools)
    with open(os.path.join(tools, "git"), "w") as handle:
        handle.write('#!/bin/sh\ncase "$*" in \'interpret-trailers --parse\'*) '
                     f'[ -f {JOURNAL} ] && cp {JOURNAL} {COPY!r};; esac\n'
                     f'exec {shutil.which("git", path=normal["PATH"])!r} "$@"\n')
    os.chmod(os.path.join(tools, "git"), 0o755)
    STABLE = dict(normal, PATH=tools + ":" + normal["PATH"])
    approve("plan")
    STABLE = normal


def verify(journal, commit):
    """This side's `verify_plan_approval_commit`, on its own."""
    request = {"args": [".", journal, commit], "kwargs": {}}
    if SIDE == "python":
        parity = os.path.dirname(os.path.dirname(os.path.dirname(FIXTURE)))
        argv = [sys.executable, os.path.join(parity, "adapters", "py_call.py"),
                "--path", os.path.dirname(SCRIPT), "--path", os.path.join(parity, "adapters"),
                "parity_wrappers.g5g2_verify_plan_approval_commit"]
    else:
        argv = [os.path.join(os.path.dirname(BINARY), "workflow-core-parity-shim")]
        request["op"] = "git.verify_plan_approval_commit"
    done = subprocess.run(argv, input=json.dumps(request), capture_output=True, text=True)
    frame, _, body = done.stdout.partition("\n")
    answer = json.loads(body) if frame == "#json" else {}
    say("-- the verifier on", commit)
    say("exit", done.returncode, "frame", frame, "raised:", answer.get("raised"))
    say("verified item phase:", (answer.get("result") or {}).get("phase"))
    if "result" not in answer:
        say(done.stdout, done.stderr)


git("rm", "-q", "--cached", STATE)
git("commit", "-q", "-m", "a repository whose state file was never committed")
BASE = git("rev-parse", "HEAD").strip()
say("state at HEAD:", state_at_head())
route()
plan_document(1, ["CP1"])
sync(1, ["CP1"])
publish(1)
bundle("plan", BASE)
bind()
review("plan", "record-local", "APPROVE")
review("plan", "ingest-manual", "APPROVE")
say("state at HEAD before the approval:", state_at_head(),
    "approval commits:", git("log", "--format=%B").count("Workflow-Plan-Approval:"))
approve_keeping_the_journal()
commit = git("rev-parse", "HEAD").strip()
journal = json.loads(read(COPY))
say("journal of:", journal["work_item_id"], "base:", journal["base_commit"] == BASE)
verify(journal, commit)
shows("approved")
say("state at HEAD:", state_at_head())
say("approval commits:", git("log", "--format=%B").count("Workflow-Plan-Approval:"))
say("journal left:", os.path.exists(JOURNAL))
finish()
