#!/usr/bin/env python3
r"""The cases of how the changes of a Codex worker are carried back and how such a job ends in `job` (`c21h-*`).

1. `run([[NAME, ARG, ...], ...])` makes each call and lists the outcomes, as the Rust op `jobcarry.run` does. An outcome is
   {"ok": VALUE}, {"refused": {...}} or {"raised": "Class: text"}. A PLACE is a folder with the managed repository `m`, the
   runtime root `rt` and the record of the job `job1`. NAME is
       "sh"           runs a script with /bin/sh in the scene; its output is the answer
       "start"        PLACE, ROLE, RECORD: carries the files into a clone and writes the record, which is RECORD with the
                      blocks of the carry and of the clone
       "show"         PLACE: the record on disk and its events
       "judge"        PLACE, OPTIONS: what the end means; "regenerate" and the fields where the generator would run
       "resolution"   PLACE, OPTIONS: the same with the run of the generator
       "complete"     PLACE, OPTIONS: the carry out; after a refusal the fields that the job ends with
       "reconcile"    PLACE, OPTIONS
       "end_without"  PLACE, OPTIONS: what was found of the landing, and the record, which is not written
       "worker_ran"   RECORD
       "progress"     PLACE
       "route"        ROLE, HARNESS
       "lands"        ROLE
       "check_tree"   PLACE, WORK ITEM: from the commit that the file `base` of the place names
       "stops"        CALL, OPTIONS: see 2.
   The calls that take OPTIONS read the record of the disk. OPTIONS has the "faults", "commands", "scan" and "clock" of
   `job_codex_wrappers.py`, and "outcome", how the worker ended. The clock starts at a fixed time and is one second later at
   each reading; a random text of N bytes is "ab" N times.

2. "stops" makes the call in the place `live` and copies it before each Git command of the landing, at each reading of the
   clock, so also between each record and its event, and wherever a script of the scene calls `point`. That is what a
   Controller leaves that is killed there. For each copy, it puts it back, reconciles a record that has not ended, and tells
   the point, how the record ended and what "look", a script, prints then.

3. `job_carry_wrappers.py SCENE -- COMMAND [ARG ...]` is `codex_sandbox_wrappers.py` for these calls. The scene also has the
   shell functions of LIBRARY and a Workflow of small scripts: its `reconcile` answers from the files of the target, or what
   `answer.json` next to it says, and it and the generator write what they were asked to `ops.log`.
"""
import contextlib
import hashlib
import json
import os
import shutil
import sys
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

import codex_carry_wrappers as carries
import codex_sandbox_wrappers as tester
import functional_run_wrappers as scenes
import job_codex_wrappers as ends
import job_record_wrappers as records
import review_run_wrappers as runs

JOB = "job1"


# ------------------------------------------------------------------ the wrapper

def older(scrubbed):
    """`git worktree list -z` needs Git 2.36: the older form answers it, with its lines ended as `-z` ends them."""
    def made(ceiling, **given):
        git = scrubbed(ceiling, **given)

        def run(argv):
            if "worktree" not in argv:
                return git(argv)
            done = git(argv[:-1])
            done.stdout = done.stdout.replace(b"\n", b"\0")
            return done
        return run
    return made


class Watch(ends.Watch):
    """The Git commands of the landing alone: the carry has a runner of its own, which the Rust side does not show."""

    def patches(self, job):
        landing, tree, inside = job.codex_worker_landing, job.codex_worker_tree, []
        real = tree.scrubbed_runner
        runner, scrubbed, clock = super().patches(job)
        shown = scrubbed.new

        def of_landing(function):
            def call(*args, **given):
                inside.append(1)
                try:
                    return function(*args, **given)
                finally:
                    inside.pop()
            return call

        return (runner, clock, mock.patch.object(tree, "scrubbed_runner", lambda *args, **given: (
                    shown if inside else real)(*args, **given)),
                mock.patch.object(landing, "recover", of_landing(landing.recover)),
                mock.patch.object(job, "_delete_landing_ref", of_landing(job._delete_landing_ref)),
                mock.patch.object(job, "CODEX_LANDER", of_landing(job.CODEX_LANDER)))


class Scene:
    def __init__(self, job):
        self.job = job

    def place(self, text):
        folder = Path(scenes.path(text))
        return SimpleNamespace(root=folder / "m", target_protocol=None), folder / "rt"

    def record(self, runtime):
        return json.loads((runtime / "jobs" / f"{JOB}.json").read_text("utf-8"))

    def call(self, name, args):
        job = self.job
        if name == "sh":
            return scenes.shell(*args)
        if name == "worker_ran":
            return job._carry_worker_ran(*args)
        if name == "route":
            return job._is_codex_apply_route(SimpleNamespace(role=args[0], harness=args[1]))
        if name == "lands":
            return job._carries_landed_commits(*args)
        if name == "stops":
            return self.stops(*args)
        repo, runtime = self.place(args[0])
        if name == "start":
            return self.start(repo, runtime, *args[1:])
        if name == "show":
            log = runtime / "jobs" / JOB / "events.jsonl"
            events = [json.loads(line) for line in log.read_text("utf-8").splitlines()] if log.exists() else []
            return {"record": self.record(runtime), "events": events}
        if name == "progress":
            return job._carry_progress(self.record(runtime)["codex_carry"], repo.root)
        if name == "check_tree":
            base = (runtime.parent / "base").read_text("utf-8").strip()
            with mock.patch.object(job.codex_worker_tree, "scrubbed_runner", older(job.codex_worker_tree.scrubbed_runner)):
                return job._check_self_review_tree(repo, runtime, JOB, base, *args[1:])
        return self.act(name, repo, runtime, args[1], None)

    def start(self, repo, runtime, role, record):
        job, carry = self.job, self.job.codex_carry
        head = scenes.shell(f"git -C '{repo.root}' rev-parse HEAD").strip()
        carried = carry.compute(repo.root, record["work_item_id"], role, sources=carry.verified_sources(repo.root))
        block = carry.start_block(carried, pre_step_head=head, base_commit=head)
        layout = job.codex_worker_sandbox.WorkerLayout(runtime, JOB)
        made = carry.carry_in(repo, layout, carried, block, persist=lambda block: None)
        carry.mark_worker_ran(block)
        record = json.loads(json.dumps(record).replace("$HEAD", head))
        worker = {**record.get("codex_worker", {}), "clone": made.to_dict()}
        job.runtime.write_json(runtime, f"jobs/{JOB}.json", {**record, "codex_carry": block, "codex_worker": worker})

    def act(self, name, repo, runtime, options, at):
        """The calls that run Git or write."""
        job, record = self.job, self.record(runtime)
        watch = Watch(options, at) if at else Watch(options)
        given = {"managed_repo": repo, "runtime_root": runtime}
        found = {"_unverifiable_guidance": lambda job_id, assessment, root: f"<GUIDANCE for {assessment.row}>",
                 "_scan_record_owned": lambda record: tuple(options.get("scan", [[], True]))}
        with contextlib.ExitStack() as patches:
            for patch in (*watch.patches(job), mock.patch.multiple(job, **found)):
                patches.enter_context(patch)
            if name == "judge":
                with mock.patch.object(job, "_guarded_regeneration", lambda fields, record, **rest: {"regenerate": fields}):
                    answer = job._carry_resolution(record, worker_outcome=options.get("outcome"), **given)
            elif name == "resolution":
                answer = job._carry_resolution(record, worker_outcome=options.get("outcome"), **given)
            elif name == "complete":
                answer = self.complete(repo, runtime, record)
            elif name == "reconcile":
                done = job._reconcile_codex_carry(record, **given)
                keys = ("status", "transition_verified", "observed_phase_after", "reconciliation_evidence", "event_seq")
                answer = {key: done.get(key) for key in keys}
            elif name == "end_without":
                ended, recovery = job._end_carry_without_carry_out(record, **given)
                answer = {"found": recovery and [recovery.refused, recovery.clone],
                          "landing": (ended.get("codex_worker") or {}).get("landing")}
            else:
                raise SystemExit(f"no call {name}")
        return {"answer": answer, "commands": watch.asked} if options.get("commands") else answer

    def complete(self, repo, runtime, record):
        job = self.job
        digests = dict((record.get("protocol") or {}).get("script_sha256") or {})
        carried = job._carry_set_of(repo, record)
        try:
            done = job._complete_codex_carry(repo, runtime_root=runtime, job_id=JOB, record=record, carry_set=carried,
                                             digests=digests)
        except (job.codex_carry.CarryError, job._CarryLandingRefused) as exc:
            held = exc.record
            return {"refused": job._carry_failure_fields(held, runtime, repo.root, exc), "event_seq": held["event_seq"],
                    "stage": held["codex_carry"]["stage"]}
        return {"landing": done["codex_worker"].get("landing"), "event_seq": done["event_seq"],
                "stage": done["codex_carry"]["stage"]}

    def stops(self, call, options):
        name, place, call_options = call
        repo, runtime = self.place(place)
        top = runtime.parent.parent

        def point(label):
            scenes.shell(f"cd '{top}' && . ./lib.sh && point '{label}'")

        try:
            self.act(name, repo, runtime, call_options, point)
        except Exception as exc:
            point(type(exc).__name__)
        point("the end")
        (top / "ended").touch()
        lines = []
        for number, label in enumerate((top / "points").read_text("utf-8").splitlines()):
            scenes.shell(f"cd '{top}' && rm -rf live && mv copies/{number} live")
            before = self.record(runtime)
            if before["status"] in ("LAUNCHED", "COMPLETED"):
                try:
                    self.act("reconcile", repo, runtime, options.get("after", {}), None)
                except Exception as exc:
                    lines.append(f"{type(exc).__name__}: {exc}")
            lines.append(f"{label} {self.facts(before)} -> {self.facts(self.record(runtime))} "
                         f"{scenes.shell(options['look'])}")
        return "\n".join(lines)

    def facts(self, record):
        landing = (record.get("codex_worker") or {}).get("landing") or {}
        evidence = record.get("reconciliation_evidence") or {}
        return json.dumps([record["status"], record["codex_carry"]["stage"], landing.get("outcome"),
                           (record.get("regeneration") or {}).get("stage"), evidence.get("code"), evidence.get("reason")])


def run(requests):
    import secrets

    from controller import job

    records._patched([])
    secrets.token_hex = lambda size: "ab" * size
    scene, out = Scene(job), []
    for name, *args in requests:
        try:
            answer = {"ok": scene.call(name, args)}
        except Exception as exc:
            answer = runs.failure(exc)
        out.append(scenes.clean(json.loads(json.dumps(scenes.clean(answer)))))
    return out


# -------------------------------------------------------------------- the scene

#: The end of `reconcile` follows from the files: a review of a plan needs a bundle at the plan's revision, any other
#: needs a bundle.
PROTOCOL_SCRIPT = '''\
import json
import os
import sys
from pathlib import Path

# A traceback has the path and the lines of the interpreter.
sys.excepthook = lambda kind, error, trace: print(kind.__name__, file=sys.stderr)
root, operation = Path(sys.argv[4]), sys.argv[5]
top = root.parent
with open(top / "ops.log", "a", encoding="utf-8") as log:
    log.write("protocol " + operation + "\\n")
head = {"protocol": {"name": "workflow-orchestration", "version": "1.0"}, "workflow_release": "2.29.22",
        "operation": operation, "ok": True}
if operation == "describe":
    names = ("operations", "dispositions", "action_ids", "artifact_kinds", "external_result_kinds",
             "reserved_result_kinds", "error_codes")
    result = {"workflow_release": "2.29.22", "protocol_version": "1.0", "supported_protocol_majors": [1],
              "supported_governing_versions": ["2.1", "2.2"], "capabilities": {name: [name] for name in names}}
    print(json.dumps({**head, "result": result}))
    sys.exit(0)
document = json.loads((root / "docs/ai-workflow/WORKFLOW_STATE.json").read_text("utf-8"))
item, was = document["work_items"]["wi-1"], (top / "was").read_text("utf-8").strip()
manifest = root / ".ai-review/wi-1/current/MANIFEST.md"
bundle = manifest.read_text("utf-8").split()[-1] if manifest.is_file() else None
reasons, phase = [], item["phase"]
if phase == "AWAITING_LOCAL_PLAN_REVIEW" and bundle != str(item["plan_revision"]):
    reasons = [{"code": "plan_review_not_bound", "text": f"{phase} with plan_review_publication_status BUNDLE_UNVERIFIED"}]
elif bundle is None:
    reasons = [{"code": "bundle_missing", "text": "there is no bundle"}]
result = {"class": "invalid" if reasons else "no_progress" if phase == was else "progress",
          "from": {"phase": was, "state_identity": "sha256:aa"}, "to": {"phase": phase, "state_identity": "sha256:bb"},
          "evidence": {"completed_checkpoints": [], "started_checkpoints": [], "recorded_stage": None},
          "invalid_reasons": reasons,
          "basis": {"work_item_id": "wi-1", "state_revision": 4, "state_identity": "sha256:aa", "phase": was, "head": None,
                    "checkpoints": {}},
          "next": {}}
if (top / "answer.json").exists():
    result.update(json.loads((top / "answer.json").read_text("utf-8")))
print(json.dumps({**head, "result": result}))
'''
#: What the generator does is `do.sh` of the place, or the two publications of a bundle, each after a `point`.
GENERATOR = '''\
#!/usr/bin/env bash
set -euo pipefail
top=$(dirname "$(git rev-parse --show-toplevel)")
echo "generator $*" >> "$top/ops.log"
publish() {
  mkdir -p .ai-review/wi-1/$1
  echo "plan_revision: $(sed -n 's/.*"plan_revision": \\([0-9]*\\).*/\\1/p' docs/ai-workflow/WORKFLOW_STATE.json | head -1)" \\
    > .ai-review/wi-1/$1/MANIFEST.md
}
point() { case $top in */live) (cd "$top/.." && . ./lib.sh && point "$1") ;; esac; }
if [ -f "$top/do.sh" ]; then . "$top/do.sh"; exit; fi
rm -rf .ai-review/wi-1/current
point 'generator without a bundle'
publish current
point 'generator before the archive'
publish archive
echo made
'''
#: `place NAME KIND` makes the place NAME with the managed repository before a job of the KIND plan, impl or self, and
#: `worked NAME KIND` does the worker's part in its clone. `state FILE CODE` changes the entry `i` of a state document `d`, and
#: `edit NAME CODE` the record `r` of a place. `look NAME` tells what is in the managed repository.
LIBRARY = r'''
docs=docs/ai-workflow
registry='{"schema_version": 1, "work_item_id": "wi-1", "checkpoints": [{"id": "CP1"}]}'
state_file=$docs/WORKFLOW_STATE.json
item=.ai-review/wi-1
export PYTHONDONTWRITEBYTECODE=1
state() {
  "$python" -I -c 'import json, sys
d = json.load(open(sys.argv[1]))
i = d["work_items"]["wi-1"]
exec(sys.argv[2])
open(sys.argv[1], "w").write(json.dumps(d, indent=2) + "\n")' "$1" "$2"
}
edit() {
  "$python" -I -c 'import json, sys
r = json.load(open(sys.argv[1]))
c = r["codex_carry"]
exec(sys.argv[2])
open(sys.argv[1], "w").write(json.dumps(r, indent=2) + "\n")' "$1/rt/jobs/job1.json" "$2"
}
record_digests() {
  "$python" -I -c 'import hashlib, json, pathlib
names = sorted(p.name for p in pathlib.Path("scripts").iterdir() if p.is_file())
managed = {f"scripts/{n}": {"sha256": hashlib.sha256(pathlib.Path("scripts", n).read_bytes()).hexdigest()} for n in names}
record = {"schema_version": 1, "workflow_version": "2.29.22", "profile": "runtime", "managed": managed}
pathlib.Path(".workflow-manager/installation.json").write_text(json.dumps(record))'
}
commit() { git add -A && git commit -q --allow-empty -m "$1"; }
place() {
  mkdir -p "$1/rt" && cp -r workflow "$1/m" && cd "$1" || exit 1
  case $2 in
    plan) was=REVISING_PLAN ;; impl) was=APPLYING_REVIEW_FEEDBACK ;; self) was=SELF_REVIEWING_IMPLEMENTATION ;;
  esac
  echo $was > was; touch ops.log
  cd m || exit 1
  git init -q --initial-branch=trunk --template= . && printf '.ai-review/\n__pycache__/\n' > .gitignore
  # Scripts that the program under test starts commit here, without the settings of this script.
  git config maintenance.auto false && git config gc.auto 0 || exit 1
  echo 'the plan' > $docs/PLAN.md; echo "$registry" > $docs/registry/wi-1-registry.json; echo one > src.txt
  echo '{}' > $docs/requirements/wi-1-mapping.json
  chmod 755 scripts/prepare-ai-review.sh && git add -A && git commit -q -m root && base=$(git rev-parse HEAD) || exit 1
  state $state_file "i.update(phase='$was', base_commit='$base')"
  commit start && git rev-parse HEAD > ../base
  mkdir -p $item/current $item/feedback $item/plan-inputs
  echo 'plan_revision: 1' > $item/current/MANIFEST.md
  echo feedback > $item/feedback/REVIEW_FEEDBACK.md
  if [ $2 = plan ]; then
    echo 'the plan, revised' > $docs/PLAN.md
    echo request > $item/plan-inputs/REVIEW_REQUEST.md
    echo results > $item/plan-inputs/TEST_RESULTS.md
    echo src.txt > $item/plan-inputs/CONTEXT_FILES.txt
  else
    echo request > $item/current/REVIEW_REQUEST.md
    echo summary > $item/current/IMPLEMENTATION_SUMMARY.md
    echo results > $item/current/TEST_RESULTS.md
    echo src.txt > $item/current/CONTEXT_FILES.txt
  fi
  cd ../..
}
bound="i.update(phase='AWAITING_LOCAL_PLAN_REVIEW', plan_revision=2, plan_review_binding={'status': 'BOUND', 'bound': {'plan_revision': 2}})"
handed="i.update(phase='AWAITING_LOCAL_IMPLEMENTATION_REVIEW', implementation_revision=2)"
record_line='Workflow-Bundle-Generation-Record: wi-1/2
Workflow-Work-Item: wi-1'
worked() {
  cd "$1/rt/worker/job1/tree" || exit 1
  case $2 in
    plan)
      echo 'the plan of the worker' > $docs/PLAN.md
      echo 'the request of the worker' > $item/plan-inputs/REVIEW_REQUEST.md
      state $state_file "$bound" ;;
    impl)
      echo two > src.txt; commit work; state $state_file "$handed"; commit handed
      echo 'the summary of the worker' > $item/current/IMPLEMENTATION_SUMMARY.md ;;
    self)
      echo two > src.txt; commit work; state $state_file "$handed"; commit "record

$record_line"
      echo 'the summary of the worker' > $item/current/IMPLEMENTATION_SUMMARY.md ;;
  esac
  cd ../../../../..
}
point() {
  test ! -e ended || return 0
  mkdir -p copies && cp -a live "copies/$(ls copies | wc -l)" && echo "$1" >> points
}
look() {
  (cd "$1/m" && echo "HEAD $(git log -1 --format=%s) on $(git rev-parse --symbolic-full-name HEAD), index $(git ls-files -s | git hash-object --stdin | cut -c1-8), refs $(git for-each-ref --format='%(refname:lstrip=1)' | tr '\n' ' ')"
    git --no-optional-locks status --porcelain --untracked-files=all
    find .ai-review $docs src.txt -type f | LC_ALL=C sort | while read -r one; do
      echo "$(stat -c %a "$one") $one $(git hash-object "$one" | cut -c1-8)"; done
    find . -name __pycache__
    echo "job: $(ls ../rt/worker/job1 2>/dev/null | tr '\n' ' ')")
}
brief() {
  (cd "$1/m" && echo "HEAD $(git log -1 --format=%s), $(git status --porcelain --untracked-files=all | wc -l) changed, files $(find .ai-review $docs src.txt -type f | LC_ALL=C sort | xargs cat | git hash-object --stdin | cut -c1-8), refs $(git for-each-ref --format='%(refname:lstrip=1)' | tr '\n' ' '), job $(ls ../rt/worker/job1 2>/dev/null | tr '\n' ' '), $(tr '\n' ' ' < ../ops.log 2>/dev/null)")
}
'''
STATE = {"schema_version": 1, "active_work_item_id": "wi-1", "work_items": {
    "wi-1": {"work_item_id": "wi-1", "phase": "", "governing_workflow_version": "2.2",
             "plan_path": "docs/ai-workflow/PLAN.md", "registry_path": "docs/ai-workflow/registry/wi-1-registry.json",
             "mapping_path": "docs/ai-workflow/requirements/wi-1-mapping.json", "plan_revision": 1,
             "implementation_revision": 1, "checkpoints": {"CP1": {"status": "PENDING"}}},
    "other": {"work_item_id": "other", "phase": "IMPLEMENTING", "count": 1}}}
DECISION = {
    "action": {"allowed_results": [], "arguments": {"work_item_id": "wi-1"}, "id": "plan.apply", "invocation": None,
               "worker": {"fresh_session": False, "independent_of": [], "role": "implementer", "user_only": False}},
    "alternatives": [], "basis": None, "disposition": "automatic", "policy": None,
    "reason": {"code": "findings", "remedy": "apply them", "text": "the review has findings"}, "row": "7",
    "satisfied_by": None,
    "snapshot": {"current_checkpoint_id": None, "governing_workflow_version": "2.2", "implementation_revision": 1,
                 "next_checkpoint_id": None, "phase": "REVISING_PLAN", "plan_approval": "CURRENT",
                 "plan_review_publication_status": None, "plan_revision": 1, "registry_complete": None,
                 "review_round": {"current": None, "implementation": 1, "plan": 1}, "technical_approval": "CURRENT",
                 "work_item_type": "product"}}
SCRIPTS = {"workflow_fingerprint.py": carries.FINGERPRINT_SCRIPT, "workflow_state.py": carries.STATE_SCRIPT,
           "workflow_protocol.py": PROTOCOL_SCRIPT, "prepare-ai-review.sh": GENERATOR}
PHASES = {"apply-plan-review": "REVISING_PLAN", "apply-implementation-review": "APPLYING_REVIEW_FEEDBACK",
          "milestone-implement-self-review": "SELF_REVIEWING_IMPLEMENTATION"}


def digests(suffix=""):
    return {f"scripts/{name}": hashlib.sha256(text.encode()).hexdigest() for name, text in SCRIPTS.items()
            if name.endswith(suffix)}


def scene_files():
    managed = {name: {"sha256": digest} for name, digest in digests().items()}
    installed = {"schema_version": 1, "workflow_version": "2.29.22", "profile": "runtime", "managed": managed}
    library = f"python='{sys.executable}'\n{LIBRARY}"
    return [{"write": "lib.sh", "text": library},
            {"write": "workflow/.workflow-manager/installation.json", "json": installed},
            {"write": "workflow/docs/ai-workflow/WORKFLOW_STATE.json", "text": json.dumps(STATE, indent=2) + "\n"},
            {"write": "workflow/docs/ai-workflow/registry/.keep", "text": ""},
            {"write": "workflow/docs/ai-workflow/requirements/.keep", "text": ""},
            *({"write": f"workflow/scripts/{name}", "text": text} for name, text in SCRIPTS.items())]


def record(role, more):
    """The record of a job whose worker ended well, with the fields `more`."""
    worker = {"implementer": role == "milestone-implement-self-review"}
    return {"schema_version": 1, "job_id": JOB, "status": "COMPLETED", "work_item_id": "wi-1", "event_seq": 4,
            "updated_at": "2026-01-01T00:00:00Z", "worker_outcome": "SUCCESS", "target_workflow_version": "2.29.22",
            "pre_state": {"phase": PHASES[role], "target_head": "$HEAD", "tracked_changes": {},
                          "pre_work_item_keys": ["other", "wi-1"]},
            "protocol": {"decision": DECISION, "envelope_digest": "aa", "action_id": "plan.apply",
                         "state_identity": "sha256:aa", "workflow_release": "2.29.22", "protocol_version": "1.0",
                         "script_sha256": digests(".py"), "decided_ns": 5, "reconcile": None},
            "codex_worker": worker, "later_field": [1], **more}


#: What tells one machine, and one start of it, from another.
MACHINE = {"boot_id", "pid_namespace", "hostname", "machine_id"}
PYTHONS = sorted({sys.executable, os.path.realpath(sys.executable), shutil.which("python3") or sys.executable},
                 key=len, reverse=True)


def settled(value):
    """`value` as `codex_carry_wrappers.py` settles it, without this machine and its interpreter."""
    if isinstance(value, dict):
        machine = MACHINE if MACHINE <= value.keys() else ()
        value = {key: "<MACHINE>" if key in machine and item is not None else settled(item) for key, item in value.items()}
    elif isinstance(value, list):
        value = [settled(item) for item in value]
    elif isinstance(value, str):
        for python in PYTHONS:
            value = value.replace(python, "<PYTHON>")
    return carries.settled(value)


def main(argv):
    spec = json.loads(Path(argv[0]).read_text("utf-8"))

    def made(name, args):
        if name == "sh":
            return [name, f". ./lib.sh; {args[0]}"]
        if name == "start":
            place, role, *more = args
            return [name, place, role, record(role, *more or [{}])]
        if name == "stops":
            call, options = args
            return [name, call, {**options, "look": f". ./lib.sh; {options.get('look', 'brief live')}"}]
        return [name, *args]

    calls = [made(name, args) for name, *args in spec["calls"]]
    spec = {**spec, "op": "jobcarry.run", "files": [*scene_files(), *spec.get("files", [])], "calls": calls}
    whole = Path(os.environ["HOME"]) / "spec.json"
    whole.write_text(json.dumps(spec), "utf-8")
    return tester.main([str(whole), *argv[1:]], settled)


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(main, sys.argv[1:])
