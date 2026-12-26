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


FILE = {'content': 'Companion notes, brand new.\nA ÿ byte and a CRLF line.\r\nNo newline at the end', 'stored': 'COMPANION NOTES, BRAND NEW.\nA ÿ BYTE AND A CRLF LINE.\r\nNO NEWLINE AT THE END', 'config': {'filter.shout.clean': 'tr a-z A-Z', 'filter.shout.required': 'true'}}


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
