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


# A "2.2" item: a manual REVISE after an uncommitted local APPROVE, its commit interrupted; then
# then a same-content round, a late problem after both APPROVEs, an entry after a provenance
# recovery, and the technical approval.
WI = "wi"
LOCAL = "LOCAL_MODEL_IMPLEMENTATION_REVIEW"
MANUAL = "MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW"
BUNDLE = ".ai-review/wi/current/MANIFEST.md"


def other_item():
    document = state()
    document["work_items"]["other-item"] = {
        "work_item_id": "other-item", "work_item_type": "process", "phase": "PLANNING",
        "state_revision": 1, "last_transition": "2026-01-01T00:00:00Z"}
    write(STATE, json.dumps(document, indent=2) + "\n")


def review(command, status, role, findings="None."):
    verdict(".ai-review/verdict.md", BUNDLE, status, WI, role, findings)
    extra = ["--two-stage-only", "true"] if command == "ingest-manual" else []
    step("review", command, "--stage", "implementation", *extra, "--verdict-file", ".ai-review/verdict.md")


def fix(path, text):
    write(path, text)
    git("add", "--", path)
    git("commit", "-q", "-m", "fix(wi): review finding", "-m", "Workflow-Work-Item: wi", "--", path)


BASE = item(WI)["base_commit"]
other_item()
say("== round 1: local APPROVE left uncommitted, manual REVISE, interrupted staging")
review("record-local", "APPROVE", LOCAL)
refuse_commits()
review("ingest-manual", "REVISE", MANUAL, "- a finding")
snap("interrupted", WI)
allow_commits()
step("review", "apply-begin", "--stage", "implementation")
snap("resumed", WI)
step("review", "apply-begin", "--stage", "implementation")
snap("run again", WI)
fix("impl.txt", "fix 1\n")
step("bundle", "record-generation", "--stage", "post-fix")
inputs("post-fix", WI)
generate("post-fix", WI, BASE)
snap("regenerated", WI)

say("== round 2: the fix is in an excluded file, so the content is the same")
review("record-local", "REVISE", LOCAL, "- a note")
entry = git("rev-parse", "HEAD").strip()
fix("docs/ROADMAP.md", "findings recorded\n")
step("bundle", "record-generation", "--stage", "post-fix")
say("commits since the entry:", git("rev-list", "--count", entry + "..HEAD").strip())
inputs("post-fix", WI)
generate("post-fix", WI, BASE)
snap("regenerated", WI)

def approve_both():
    review("record-local", "APPROVE", LOCAL)
    review("ingest-manual", "APPROVE", MANUAL)


def fix_and_regenerate(path, text):
    fix(path, text)
    step("bundle", "record-generation", "--stage", "post-fix")
    inputs("post-fix", WI)
    generate("post-fix", WI, BASE)
    snap("regenerated", WI)


say("== round 3: a late problem after both APPROVEs")
approve_both()
step("review", "apply-begin", "--stage", "implementation")
snap("entered", WI)
fix_and_regenerate("impl.txt", "fix 3\n")

say("== round 4: the entry from a HEAD the provenance recovery left at the terminal phase")
approve_both()
fix("docs/ROADMAP.md", "findings recorded again\n")
found = step("impl", "provenance-diagnose")
step("impl", "provenance-recover", "--work-item", WI, "--superseded", found.get("t", "-"), "--confirmation",
     f"recover {WI} superseding {found.get('t', '-')}")
inputs("post-fix", WI)
generate("post-fix", WI, BASE)
snap("recovered", WI)
# The recovery republished the bundle: the late finding names the new one.
verdict(".ai-review/wi/feedback/REVIEW_FEEDBACK.md", BUNDLE, "APPROVE", WI, MANUAL)
step("review", "apply-begin", "--stage", "implementation")
snap("entered", WI)
fix_and_regenerate("impl.txt", "fix 4\n")

say("== both APPROVEs left uncommitted reach the gate")
approve_both()
step("gate", "check", "--stage", "implementation")
step("gate", "approve", "--work-item", WI, "--stage", "implementation", "--confirmation",
     f"I approve {WI} at the implementation stage")
snap("approved", WI)
finish()
