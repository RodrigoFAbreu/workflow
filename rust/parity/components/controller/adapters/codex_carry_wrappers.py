#!/usr/bin/env python3
r"""The cases of the carry of an apply role's uncommitted files (`c20b-*`).

1. `run([[NAME, ARG, ...], ...])` makes each call and lists the outcomes, as the Rust op `codex_carry.run` does. An outcome
   is {"ok": VALUE}, {"refused": {...}} or {"raised": "Class: text"}. NAME is
       "constants"
       "sh"                runs a script with /bin/sh in the scene; its output is the answer
       "workflow_names"    SOURCES, an object of texts or {"hex": BYTES}, or null
       "verified_sources"  ROOT
       "compute"           KEEP AS, ROOT, WORK ITEM, ROLE, OPTIONS with "sources", or "verified" for those of the root
       "is_derived"        SET, PATHS
       "check_dirty"       ROOT, SET
       "commit_pending"    ROOT, WORK ITEM, HEAD, OPTIONS with "digests"
       "read_member"       ROOT, PATH: the text and the mode, null when it is absent
       "collect_in"        ROOT, SET, RUNTIME: each path with its digest and mode
       "start_block"       KEEP AS, SET, HEAD, BASE
       "copy_block"        KEEP AS, BLOCK
       "edit_block"        BLOCK, a list of [KEYS, VALUE], or of [KEYS] to delete a field
       "check_out"         BLOCK, OPTIONS with "root", "runtime", "set" and "keep", the name for the plan
       "managed_entry"     ROOT, WORK ITEM
       "not_written"       BLOCK, ROOT
       "remove_carry"      RUNTIME
       "mark_worker_ran", "carry_in", "write_out", "recover"
                           BLOCK, OPTIONS with "root", "runtime", "set", "plan", "digests" and "worker_started" as far as the
                           call takes them. The answer has what the call gave, the block after it, and each block that was to
                           be stored. "on_persist" is {"stage": STAGE, "run": SCRIPT, "error": CLASS, "text": TEXT} for the
                           callback at one stage, "before_write" the same without a stage
   With "commands" in OPTIONS, the answer has each Git command after what runs it: "managed", "clone" or "quiet". "faults" is
   a list of
       {"when": TEXT, "nth": N, "before": SCRIPT, "missing": true, "exit": N, "stdout": TEXT, "stderr": TEXT}
   for the Nth command that has TEXT: the script that runs before it, then that it does not start, or how it ends in place
   of running.

2. `codex_carry_wrappers.py SCENE -- COMMAND [ARG ...]` is `codex_sandbox_wrappers.py` for these calls. The scene also has the
   file `lib.sh` of shell functions and the folder `workflow` with an installation of small scripts in place of the
   Workflow's. The digest of a clone's `.git` shows as <GUARD>, and what Git printed as <STDERR> unless it starts with
   "kept".
"""
import errno
import hashlib
import json
import os
import re
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

import codex_sandbox_wrappers as tester
import functional_run_wrappers as scenes
import review_run_wrappers as runs
from functional_run_wrappers import path

CONSTANTS = ("ROLES", "CAUSES", "STAGES_IN_ORDER", "STATE_PATH", "ITEM_ROOT", "IN_DIRS", "ITEM_ROOT_DERIVED",
             "ITEM_ROOT_DERIVED_PREFIXES")


# ------------------------------------------------------------------ the wrapper

class Watched:
    """The commands that a call ran, and the faults of the case."""

    def __init__(self, options):
        self.options, self.asked = options, []
        self.faults = [[fault, 0] for fault in options.get("faults", [])]

    def runner(self, kind, real):
        def run(argv):
            self.asked.append([kind, *argv])
            command = " ".join([kind, *argv])
            for entry in self.faults:
                fault = entry[0]
                if fault["when"] not in command:
                    continue
                entry[1] += 1
                if entry[1] != fault.get("nth", 1):
                    continue
                if "before" in fault:
                    scenes.shell(fault["before"])
                if fault.get("missing"):
                    raise FileNotFoundError(errno.ENOENT, os.strerror(errno.ENOENT), "git")
                if "exit" in fault:
                    return subprocess.CompletedProcess(argv, fault["exit"], fault.get("stdout", "").encode(),
                                                       fault.get("stderr", "").encode())
            return real(argv)
        return run

    def managed(self):
        from controller import gitrepo

        if "faults" in self.options or self.options.get("commands"):
            return self.runner("managed", gitrepo._quiet_runner())
        return None

    def clones(self):
        from controller import codex_worker_tree as tree

        real = tree.scrubbed_runner

        def scrubbed(ceiling, no_optional_locks=False):
            return self.runner("quiet" if no_optional_locks else "clone",
                               real(ceiling, no_optional_locks=no_optional_locks))
        return mock.patch.object(tree, "scrubbed_runner", scrubbed)

    def answer(self):
        return {"commands": self.asked} if self.options.get("commands") else {}


def failure(fault):
    from controller.errors import GitOperationError

    kinds = {"OSError": OSError, "GitOperationError": GitOperationError}
    return kinds.get(fault["error"], RuntimeError)(fault.get("text", ""))


def callback(hook, printed):
    if "run" in hook:
        printed.append(scenes.shell(hook["run"]))
    if "error" in hook:
        raise failure(hook)


def shown_plan(plan):
    return {"writes": [[write.rel, write.sha256, write.mode] for write in plan.writes], "state": plan.state}


def with_block(carry, name, key, options, kept):
    from controller import codex_worker_sandbox as ws

    block, stored = kept["blocks"][key], []
    watched = Watched(options)
    hook = options.get("on_persist", {})

    def persist(current):
        entry, printed = {"block": current}, []
        stored.append(entry)
        if hook.get("stage") == current["stage"]:
            try:
                callback(hook, printed)
            finally:
                entry.update({"printed": printed[0]} if printed else {})

    managed = SimpleNamespace(root=Path(path(options["root"]))) if "root" in options else None
    layout = ws.WorkerLayout(Path(path(options["runtime"])), "job1") if "runtime" in options else None
    carry_set = kept["sets"][options["set"]] if "set" in options else None

    def made():
        if name == "mark_worker_ran":
            return carry.mark_worker_ran(block, persist)
        if name == "carry_in":
            prepared = carry.carry_in(managed, layout, carry_set, block, persist=persist, runner=watched.managed())
            return {"path": prepared.path, "branch": prepared.branch, "base": prepared.base}
        if name == "write_out":
            return carry.write_out(managed, layout, carry_set, block, kept["plans"][options["plan"]], persist=persist,
                                   digests=options.get("digests"))
        if name == "recover":
            return carry.recover(managed, layout, carry_set, block, worker_started=options.get("worker_started", False),
                                 persist=persist, digests=options.get("digests"),
                                 before_write=lambda: callback(options.get("before_write", {}), []))
        raise SystemExit(f"no call {name}")

    with watched.clones():
        result = attempt(made)
    return {"result": result, "block": block, "stored": stored, **watched.answer()}


def call(carry, name, args, kept):
    from controller import codex_worker_sandbox as ws

    if name == "sh":
        return scenes.shell(*args)
    if name == "constants":
        return {key: getattr(carry, key) for key in CONSTANTS}
    if name == "workflow_names":
        names = carry.workflow_names(sources(args[0]))
        return {"prefixes": list(names.get("_LEFTOVER_STAGING_PREFIXES") or ()),
                "changes_file": names.get("CHANGES_SINCE_REVIEW_FILE"), "baseline_folder": names.get("STAGE_BASELINE_DIR")}
    if name == "verified_sources":
        found = carry.verified_sources(Path(path(args[0])))
        return found if found is None else [[key, data.decode("utf-8", "replace")] for key, data in found.items()]
    if name == "compute":
        key, root, work_item, role, options = args
        root = Path(path(root))
        given = carry.verified_sources(root) if options.get("verified") else sources(options.get("sources"))
        found = kept["sets"][key] = carry.compute(root, work_item, role, sources=given)
        return {"role": found.role, "stage": found.stage, "work_item_id": found.work_item_id, "members": found.members,
                "named": found.named, "item_root": found.item_root, "derived_names": found.derived_names,
                "derived_prefixes": found.derived_prefixes}
    if name == "is_derived":
        return [kept["sets"][args[0]].is_derived(rel) for rel in args[1]]
    if name == "check_dirty":
        return carry.check_dirty(Path(path(args[0])), kept["sets"][args[1]])
    if name == "commit_pending":
        root, work_item, head, options = args
        watched = Watched(options)
        return carry.commit_pending(Path(path(root)), work_item, head, digests=options.get("digests"),
                                    runner=watched.managed())
    if name == "read_member":
        try:
            data, mode = carry.read_member(Path(path(args[0])), path(args[1]), check_name=False)
        except FileNotFoundError:
            return None
        return [data.decode("utf-8", "replace"), mode]
    if name == "collect_in":
        root, key, runtime = args
        found = carry.collect_in(Path(path(root)), kept["sets"][key], None, runtime and Path(path(runtime)))
        return [[rel, found.digests[rel], mode] for rel, (_data, mode) in found.files.items()]
    if name == "start_block":
        key, carry_set, head, base = args
        kept["blocks"][key] = block = carry.start_block(kept["sets"][carry_set], pre_step_head=head, base_commit=base)
        return json.loads(json.dumps(block))
    if name == "copy_block":
        kept["blocks"][args[0]] = json.loads(json.dumps(kept["blocks"][args[1]]))
        return None
    if name == "edit_block":
        for keys, *new in args[1]:
            field = kept["blocks"][args[0]]
            for key in keys[:-1]:
                field = field[key]
            if new:
                field[keys[-1]] = new[0]
            else:
                del field[keys[-1]]
        return None
    if name == "check_out":
        key, options = args
        watched = Watched(options)
        with watched.clones():
            plan = carry.check_out(SimpleNamespace(root=Path(path(options["root"]))),
                                   ws.WorkerLayout(Path(path(options["runtime"])), "job1"), kept["sets"][options["set"]],
                                   kept["blocks"][key])
        if "keep" in options:
            kept["plans"][options["keep"]] = plan
        return {**shown_plan(plan), **watched.answer()}
    if name == "managed_entry":
        return carry.managed_entry(Path(path(args[0])), args[1])
    if name == "not_written":
        return carry.not_written(kept["blocks"][args[0]], Path(path(args[1])))
    if name == "remove_carry":
        return carry.remove_carry(ws.WorkerLayout(Path(path(args[0])), "job1"))
    return with_block(carry, name, *args, kept)


def sources(given):
    return given if given is None else {key: scenes.shared.raw(data) for key, data in given.items()}


def attempt(made):
    """The outcome of a call. A later change of a block does not change it."""
    try:
        answer = {"ok": made()}
    except Exception as exc:
        answer = runs.failure(exc)
    return json.loads(json.dumps(scenes.clean(answer)))


def run(requests):
    from controller import codex_carry as carry

    kept = {"sets": {}, "blocks": {}, "plans": {}}
    return [attempt(lambda: call(carry, name, args, kept)) for name, *args in requests]


# -------------------------------------------------------------------- the scene

#: A Workflow whose writers do what the recorder needs of them. What is pending is a script of the case.
STATE_SCRIPT = '''\
import json
import subprocess
from pathlib import Path


def _write_review_feedback_atomically(path, text): ...
def local_review_audit(repo_root, state, work_item_id, stage, *, feedback_text, feedback_path): ...
def record_local_implementation_review(state, work_item_id, *, verdict, bundle_id, review_content_id, round, now, audit,
                                       verdict_text): ...
def record_local_plan_review(state, work_item_id, *, verdict, bundle_id, review_content_id, round, now, audit,
                             verdict_text): ...
def review_stage_gate_context(repo_root, state, work_item_id, stage): ...
def validate_local_implementation_review_preconditions(work_item): ...
def validate_local_plan_review_preconditions(work_item): ...
def validate_local_plan_review_preconditions_bound(repo_root, work_item): ...
def verify_implementation_review_bundle(repo_root, work_item_id, state=None): ...


def commit_pending_applying_review_feedback_entry(repo_root, work_item_id, *, attribution):
    pending = Path(repo_root) / ".git/pending.sh"
    if not pending.exists():
        return None
    done = subprocess.run(["/bin/sh", str(pending), work_item_id], cwd=repo_root, capture_output=True, text=True)
    if done.returncode:
        raise RuntimeError(done.stderr.strip())
    return done.stdout.strip()


def state_transaction(repo_root, mutator, *, path=Path("docs/ai-workflow/WORKFLOW_STATE.json"), before_publish=None,
                      on_failure=None):
    target = Path(repo_root) / path
    state = mutator(json.loads(target.read_text("utf-8")))
    target.write_text(json.dumps(state, indent=2) + "\\n", "utf-8")
    return state
'''
FINGERPRINT_SCRIPT = '''\
_LEFTOVER_STAGING_PREFIXES: tuple[str, ...] = ("current.staging-", "zz.staging-")
CHANGES_SINCE_REVIEW_FILE = "NEW_NAME.md"
STAGE_BASELINE_DIR = "review-baselines"


def assert_bundle_not_rejected(repo_root, work_item_id): ...
def assert_feedback_not_owned_by_other_work_item(existing_content, *, work_item_id, state): ...
def assert_local_generation_matches(repo_root, manifest_path, *, require_metadata=False): ...
def assert_verdict_well_formed(content): ...
def compute_bundle_id(bundle_dir, manifest_content_override=None): ...
def compute_review_content_id_plan_stage_for_work_item(repo_root, work_item_id, base=None): ...
def ensure_feedback_dir(repo_root, work_item_id): ...
def read_plan_stage_manifest_fields(manifest_path): ...
def resolve_bundle_dir(repo_root, work_item_id, *, stage=None): ...
def resolve_feedback_dir(repo_root, work_item_id): ...
'''
SCRIPTS = {"workflow_fingerprint.py": FINGERPRINT_SCRIPT, "workflow_protocol.py": "", "workflow_state.py": STATE_SCRIPT}
STATE = {"schema_version": 1, "active_work_item_id": "wi-1", "work_items": {
    "wi-1": {"work_item_id": "wi-1", "phase": "AMENDING_PLAN", "plan_path": "docs/ai-workflow/PLAN.md",
             "registry_path": "docs/ai-workflow/registry/wi-1-registry.json",
             "mapping_path": "docs/ai-workflow/requirements/wi-1-mapping.json"},
    "other": {"work_item_id": "other", "phase": "IMPLEMENTING", "count": 1}}}
#: `managed NAME` makes the managed repository of a scene with its uncommitted files, and `clean NAME` drops the ones that
#: Git sees. `entry FILE CODE` changes the state document `d`. `list NAME` shows the files with their content and mode.
#: `target NAME` makes one with the scripts of a released Workflow, which made its plan and its bundle. These scripts find
#: the interpreter of the harness in `bin`.
LIBRARY = r'''
item=.ai-review/wi-1
docs=docs/ai-workflow
put() { mkdir -p "$(dirname "$1")" && printf '%s\n' "$2" > "$1"; }
managed() {
  git init -q --initial-branch=trunk "$1" && cp -r workflow/. "$1" && cd "$1" || exit 1
  # Scripts that the program under test starts commit here, without the settings of this script.
  git config maintenance.auto false && git config gc.auto 0 || exit 1
  printf '.ai-review/\n__pycache__/\n' > .gitignore
  put $docs/PLAN.md 'plan committed'
  put $docs/registry/wi-1-registry.json '{}'
  put $docs/requirements/wi-1-mapping.json '{}'
  put src.txt one
  sed s/AMENDING_PLAN/REVISING_PLAN/ ../state.json > $docs/WORKFLOW_STATE.json
  chmod -R u=rwX,go=rX .
  git add -A && git commit -q -m init || exit 1
  cp ../state.json $docs/WORKFLOW_STATE.json
  put $docs/PLAN.md 'plan revised'
  put $docs/registry/wi-1-artifacts.json '{}'
  git add -N $docs/registry/wi-1-artifacts.json
  put $item/feedback/REVIEW_FEEDBACK.md feedback
  put $item/plan-inputs/REVIEW_REQUEST.md request
  put $item/plan-inputs/TEST_RESULTS.md results
  put $item/plan-inputs/CONTEXT_FILES.txt context
  put $item/current/MANIFEST.md manifest
  put $item/current/REVIEW_REQUEST.md 'current request'
  put $item/current/IMPLEMENTATION_SUMMARY.md summary
  put $item/current/TEST_RESULTS.md 'current results'
  put $item/current/CONTEXT_FILES.txt 'current context'
  put $item/current/PLAN.md 'current plan'
  put $item/current/files/a.txt a
  put $item/.pin/pinned.txt pin
  put $item/CHANGES_SINCE_REVIEW.md changes
  chmod -R u=rwX,go=rX $docs .ai-review
  cd ..
}
clean() { git -C "$1" reset -q --hard && git -C "$1" clean -fdq; }
entry() {
  $python -I -c 'import json, sys
d = json.load(open(sys.argv[1]))
i = d["work_items"]
exec(sys.argv[2])
open(sys.argv[1], "w").write(json.dumps(d, indent=2) + "\n")' "$1" "$2"
}
installed() {
  mkdir bin && printf '#!/bin/sh\nexec "%s" -B "$@"\n' "$python" > bin/python3 && chmod 755 bin/python3 || exit 1
  PATH=$PWD/bin:$PATH
}
target() {
  installed
  $python -B -c 'import sys
from pathlib import Path
sys.path.insert(0, sys.argv[2])
import review_recorder_fixture as fixture
fixture.build(Path(sys.argv[1]).absolute(), Path(sys.argv[2], "../fixtures/workflow-2.29.22-scripts.tar.gz"), "plan")' \
    "$1" "$adapters"
}
list() {
  (cd "$1" && find . -path ./.git -prune -o -path ./scripts -prune -o -path ./.workflow-manager -prune -o ! -type d -print |
    LC_ALL=C sort | while read -r one; do printf '%s %s ' "$(stat -c %a "$one")" "$one"; head -c 60 "$one" | tr '\n' '|'; echo; done)
}
'''


def scene_files():
    managed = {f"scripts/{name}": {"sha256": hashlib.sha256(text.encode()).hexdigest()} for name, text in SCRIPTS.items()}
    record = {"workflow_version": "2.29.22", "managed": managed}
    library = f"python='{sys.executable}'\nadapters='{Path(__file__).resolve().parent}'\n{LIBRARY}"
    return [{"write": "lib.sh", "text": library},
            {"write": "state.json", "text": json.dumps(STATE, indent=2) + "\n"},
            {"write": "workflow/.workflow-manager/installation.json", "json": record},
            *({"write": f"workflow/scripts/{name}", "text": text} for name, text in SCRIPTS.items())]


#: What Git printed after its status, to the end of a message.
PRIVATE = re.compile(r"[^\s\"']*/workflow-controller-query-\w+")
PRINTED = re.compile(r"(\(exit -?\d+\): )(?!kept).+", re.DOTALL)


def settled(value):
    """`value` without the text of Git, the digests of a `.git`, the interpreter and the private folder of a query."""
    if isinstance(value, dict):
        value = {key: settled(item) for key, item in value.items()}
        if isinstance(value.get("guard"), dict):
            value["guard"] = sorted(value["guard"])
        if value.get("stderr") and not str(value["stderr"]).startswith("kept"):
            value["stderr"] = "<STDERR>"
        if value.get("reason") == "query_failed" and value.get("argv"):
            value["argv"] = ["<PYTHON>", *value["argv"][1:]]
        return value
    if isinstance(value, list):
        return [settled(item) for item in value]
    return PRIVATE.sub("<PRIVATE>", PRINTED.sub(r"\1<STDERR>", value)) if isinstance(value, str) else value


def main(argv):
    spec = json.loads(Path(argv[0]).read_text("utf-8"))
    script = ". ./lib.sh; "
    calls = [[name, script + args[0]] if name == "sh" else [name, *args] for name, *args in spec["calls"]]
    spec = {**spec, "op": "codex_carry.run", "files": [*scene_files(), *spec.get("files", [])], "calls": calls}
    made = Path(os.environ["HOME"]) / "spec.json"
    made.write_text(json.dumps(spec), "utf-8")
    return tester.main([str(made), *argv[1:]], settled)


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(main, sys.argv[1:])
