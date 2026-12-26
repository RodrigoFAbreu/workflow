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
