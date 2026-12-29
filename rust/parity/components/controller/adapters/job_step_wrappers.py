#!/usr/bin/env python3
r"""The cases of whole steps (`c21m-step-*`).

1. `run(GIVEN)` is the Python side of the Rust op `jobstep.run`. GIVEN has the fields of `job_plan_wrappers.py`, without the
   preflight and the environment, and
    calls              what is called in this process, one after the other: ["step"], ["resume"], ["sh", SCRIPT],
                       ["acknowledge", WORK_ITEM, DISPOSITION] or ["closed_out", BINDING]
    job_ids            the ids of new jobs
    identity, run      the Controller, and the run that the steps belong to
    gate               {"token": TEXT or null}, {"hold": {...}} or {"error": TEXT}: what the budget answers, or one of these
                       for each provider; null for a budget that is off
    timeout, drain_detach_seconds, controller_settings, config_source, auto_merge, wait_seconds, poll_seconds
    tester, probe, python, package_parent, prefixes, system_dirs, system_dir, real_home, tmp_roots, admit
                       as in `job_functional_wrappers.py`
    no_protocol        true: a target of an old release
    protocol_release   the release that the target's Workflow said when it was admitted
    notifier           a notifier with a server that answers 200; an answer then has the notices too
    any_gh             true: `gh` of PATH is used from any folder, also from a temporary one
    ctrl_c             true: the Rust side looks for a real Ctrl-C
    stop_at            the reading of the clock at which the Controller is lost: the side exits with STOPPED
    lost               {PLACE: WORD}: the Controller is lost at the first reading of the clock at which the record of the
                       first job has these words, as `word_at` of `job_external_wrappers.py` tells them

2. `job_step_wrappers.py SCENE -- COMMAND [ARG ...]` makes an empty scene for each run, runs COMMAND (one side) in it, and
   prints what it answered and what it left behind. SCENE is that of `job_plan_wrappers.py`, with
    claude     the script that a worker of Claude runs, with the functions of CLAUDE
    codex      the same for a worker of Codex, in its clone
    role       what Codex is: "worker", or "tester"
    then       calls that a second side makes; the first one is then `lost`, or its Controller ends in another way
    outside    "review", "test" or "report": the repository has what an external review, a functional test or a report on a
               pull request reads, and the programs are there: `reviewer` is the script of a reviewer, which is Codex
               in `bin`, and `claude` that of Claude in `cbin`
    branch     ACTIONs of `trunk_wrappers.py`: they make the repository, its remote and its pull requests. `on` has the rules
               for its programs
    carried    "plan", "impl" or "self": the repository is one before a job whose changes are carried back, with the files of
               `workflow` too, and a worker of Codex has the functions of its library, among them `worked x KIND`
    target     "plan" or "implementation": the repository has a bundle for a review, and a real Workflow, which decides itself
    release    the Workflow of "target": "2.29.22" (default) or "2.29.24", whose scripts are in `fixtures/`
    seeded     files that the first commit of a `target` has too, by path in the repository
    hushed     true: a worker of Claude says nothing before the record of its job has its process: how far one comes that is
               ended at once is not the same in two runs
    wait       a file that a worker makes, which is waited for when the first side is over
    stops      true: the side is lost at each reading of the clock, and for each different state a second side runs `then`
   `$job` is the id of the first job, which no other run has: a kill goes by it. The number of the changes that the
   supervision of a worker sees is not the same in two runs. So those events are not shown, and neither are a time of the
   clock, the number of an event and what a process is known by.
"""
import dataclasses
import functools
import json
import marshal
import os
import re
import shutil
import signal
import subprocess
import sys
import threading
import time
import types
from pathlib import Path
from unittest import mock

import codex_review_role_wrappers as reviews
import codex_sandbox_wrappers as sandboxes
import contract_wrappers as base
import functional_run_wrappers as scenes
import functional_wrappers as shared
import job_carry_wrappers as carries
import job_external_wrappers as external
import job_functional_wrappers as functional
import job_plan_wrappers as plans
import job_record_wrappers as records
import job_resume_wrappers as resume
import py_call
import release_wrappers as release
import trunk_wrappers as trunk

NOW, STOPPED, TOKEN = resume.NOW, resume.STOPPED, external.TOKEN


# ------------------------------------------------------------------ the wrapper

def _losing(job, milestone_branch, given):
    from controller import forge

    now, readings = job._now, iter(range(1, 10 ** 6))
    record = Path(resume._os_text(given["runtime_root"])) / f"jobs/{given['job_ids'][0]}.json"
    lost = given.get("lost")

    def clock():
        number = next(readings)
        if number == given.get("stop_at"):
            os._exit(STOPPED)
        if lost is not None:
            found = external.read_json(record)
            if all(external.word_at(found, *place.split(".")) == word for place, word in lost.items()):
                os._exit(STOPPED)
        return now()
    job._now = clock
    # The times of the preflight and of a verdict are of the same clock.
    milestone_branch.Context = functools.partial(milestone_branch.Context, clock=clock)
    if given.get("any_gh"):
        milestone_branch.Context = functools.partial(milestone_branch.Context, forge_factory=forge.GhForge)
    job.codex_review_role.run_review = functools.partial(job.codex_review_role.run_review, clock=clock)


def _host(given):
    """What a launch gets of the machine."""
    import contextlib

    from controller import (checkpoint_claims, codex_tester, codex_worker, codex_worker_sandbox, functional_review as fr, review)

    system_dir, real_home = Path(given["system_dir"]), Path(given["real_home"])
    build, probe = fr.build_sandbox, given.get("probe") or {}
    own_claims = checkpoint_claims.check
    own_worker, own_tester = codex_worker.launch_codex_worker, codex_tester.launch_codex_functional

    def worker(task, **options):
        with sandboxes.interpreter(codex_worker_sandbox, given), mock.patch.dict(
                codex_worker_sandbox.build.__kwdefaults__, package_parent=Path(given["package_parent"])):
            return own_worker(task, **{"binary_name": given["codex_bin"], "system_dir": system_dir,
                                       "real_home": real_home, **options})

    def tester(**options):
        with functional.codex.stand_ins(given):
            return own_tester(system_dir=system_dir, real_home=real_home, **options)

    def fit(**_host):
        if "refused" in probe:
            raise fr.TesterUnavailable(probe["refused"])
        if "error" in probe:
            raise ValueError(probe["error"])

    def claims(repo, work_item_id, runner):
        return own_claims(repo, work_item_id, carries.older(lambda _ceiling: runner)(None))

    stack = contextlib.ExitStack()
    places = {"python": given["python"], "package_parent": Path(given["package_parent"])}
    for patch in (
            scenes.roots_of(fr, given["tmp_roots"]), mock.patch.object(fr, "static_probe", fit),
            mock.patch.object(fr, "build_sandbox", functools.partial(build, **places)),
            mock.patch.object(review, "launch_functional", functools.partial(review.launch_functional, system_dir=system_dir)),
            mock.patch.object(review, "launch_review", functools.partial(review.launch_review, system_dir=system_dir)),
            mock.patch.object(checkpoint_claims, "check", claims),
            mock.patch.object(codex_tester, "launch_codex_functional", tester),
            mock.patch.object(codex_worker, "launch_codex_worker", worker)):
        stack.enter_context(patch)
    return stack


def _shown_decision(decision):
    from controller import decision as decisions

    return {"decision": {
        "observed_phase": decisions.phase_to_wire(decision.observed_phase), "evidence": list(decision.evidence),
        "action": decision.action and decision.action.command, "automatic": decision.automatic,
        "declined": decision.declined, "reason": decision.reason}}


def run(given):
    from controller import codex_build, decision as decisions, job, milestone_branch, notify

    run_ = given.get("run")
    records._patched([*([run_["run_id"]] if run_ else []), *given["job_ids"]])
    job.usage_now = lambda: NOW
    job.time = types.SimpleNamespace(**{**vars(time), "time": lambda: NOW})
    # Before the clock can end this side: the Rust side opens the run after it has admitted the build.
    root, runtime = Path(resume._os_text(given["root"])), Path(resume._os_text(given["runtime_root"]))
    identity = records._identity(given["identity"])
    if given.get("admit") is not None:
        codex_build.record_verified(runtime, codex_build.build_digest(Path(given["admit"])), {})
    server = None
    if given.get("notifier"):
        import job_notify_wrappers

        server = job_notify_wrappers._Scene({**given, "root": "", "runtime_root": str(runtime), "steps": []})
        server.run()
    _losing(job, milestone_branch, given)
    run_id = None
    if run_ is not None:
        run_id = job.open_run(runtime, command=run_["command"], target_repo=given["root"], max_steps=run_.get("max_steps"),
                              ident=identity).run_id
    repo = plans.repository({**given, "root": str(root)})
    repo.root = root
    if given.get("no_protocol"):
        repo.target_protocol = None
    elif given.get("protocol_release"):
        repo.target_protocol = {**repo.target_protocol, "release": given["protocol_release"]}
    routes = plans.routing_of(given)
    if given.get("config_source") is not None:
        routes = dataclasses.replace(routes, config_source=given["config_source"])
    asked, waits, answers = [], [], given.get("gate")

    def admit(route, *, provider="claude"):
        asked.append([route.to_record(), provider])
        answer = answers.get(provider, answers)
        if "error" in answer:
            raise ValueError(answer["error"])
        return external._hold(answer["hold"]) if "hold" in answer else answer.get("token")

    def step():
        return job.execute_step(
            repo, work_item_id=given.get("work_item_id"), identity=identity, runtime=runtime,
            permission_mode=given["permission_mode"], timeout=given.get("timeout"), claude_bin=given.get("claude_bin"),
            routing=routes, run_id=run_id, drain_detach_seconds=given.get("drain_detach_seconds"),
            controller_settings=given.get("controller_settings"), auto_merge=given.get("auto_merge", True),
            wait_seconds=given.get("wait_seconds", 0), poll_seconds=given.get("poll_seconds", 0),
            on_wait=lambda *told: waits.append(list(told)), usage_gate=None if answers is None else admit,
            reviewer=given.get("reviewer"), review_round_caps=plans.caps_of(given),
            review_mode_options=plans.review_options(given),
            functional=functional.options({**given, "timeout_seconds": 60}))

    def call(name, *args):
        if name == "step":
            ended = step()
            if isinstance(ended, job.UsageHold):
                return {"held": external._shown_hold(ended)}
            return _shown_decision(ended) if isinstance(ended, decisions.Decision) else {"ok": ended}
        if name == "resume":
            return {"ok": job.resume(repo, identity=identity, runtime=runtime,
                                     drain_detach_seconds=given.get("drain_detach_seconds"))}
        if name == "acknowledge":
            return {"binding": job.acknowledge_milestone_binding(repo, runtime=runtime, work_item_id=args[0],
                                                                 disposition=args[1])}
        if name == "closed_out":
            return _shown_decision(job.closed_out_decision(*args))
        return scenes.shell(*args)

    out = []
    with _host(given):
        for stated in given["calls"]:
            try:
                answer = call(*stated)
            except milestone_branch.WaitInterrupted as exc:
                answer = {"wait_interrupted": [exc.message(), exc.code, exc.deadline]}
            except (Exception, KeyboardInterrupt) as exc:  # noqa: BLE001 -- the exception is the result
                answer = external._raised(exc)
            shown = {"answer": records._told(answer), "asked": asked[:], "waits": waits[:]}
            asked.clear(), waits.clear()
            if server is not None:
                server.open.set()
                notify.flush()
                server.open.clear()
                shown["notified"], server.requests = server.requests, []
            out.append(shown)
    return out


# -------------------------------------------------------------------- the scene

#: A worker of Claude. It keeps its command line and its task in `work`, and then runs `work/run`, whose functions these are.
CLAUDE = r'''#!/bin/sh
here=${0%/*} job=${WORKFLOW_CONTROLLER_OWNERSHIP##*:}
# A commit of a worker must not start Git's tidying, also where the Controller's clone does not say so.
k=${GIT_CONFIG_COUNT:-0}
export GIT_CONFIG_KEY_$k=maintenance.auto GIT_CONFIG_VALUE_$k=false GIT_CONFIG_KEY_$((k+1))=gc.auto GIT_CONFIG_VALUE_$((k+1))=0 GIT_CONFIG_COUNT=$((k+2))
{ echo "- claude in $PWD"; for arg in "$@"; do echo "[$arg]"; done; echo "tag $WORKFLOW_CONTROLLER_OWNERSHIP"; } >> "$here/log"
say() { printf '%s\n' "$1"; }
init() { say '{"type":"system","subtype":"init","session_id":"s","cwd":"/","model":"claude-opus-5-5","tools":[]}'; }
words() { say '{"type":"assistant","session_id":"s","parent_tool_use_id":null,"timestamp":"2026-01-02T03:04:06.000Z","message":{"role":"assistant","content":[{"type":"text","text":"ok"}]}}'; }
window() { say '{"type":"rate_limit_event","rate_limit_info":{"status":"'"$2"'","rateLimitType":"'"$1"'","resetsAt":'"$3"',"utilization":'"$4"'}}'; }
# result [more fields]: the end of a turn.
result() { say '{"type":"result","subtype":"success","is_error":false,"session_id":"s","terminal_reason":"completed","stop_reason":"end_turn","result":"done","num_turns":1,"permission_denials":[],"total_cost_usd":0.5,"duration_ms":1,"usage":{"input_tokens":3,"output_tokens":4},"queued_turn_count":0'"$1"'}'; }
turn() { init; words; "$@"; result; }
eof() { while read -r line; do echo "more $line" >> "$here/log"; done; }
# pause: a moment without a process of its own. Who looks at what a worker started would find a `sleep`, or not, by chance.
pause() { read _tick < "$here/tick"; }
# until_there FILE: waits for a file of `work`, but not for ever.
until_there() { n=0; until [ -e "$here/$1" ] || [ $n -ge 1500 ]; do n=$((n + 1)); pause; done; }
told() { while IFS= read -r line; do case $line in *"\"$1\""*) return 0 ;; esac; done < "$here/../rt/jobs/$job/events.jsonl"; return 1; }
# interrupt [STATE]: a Ctrl-C while the Controller watches a worker in this state: some time after its last word on that.
interrupt() {
    n=0; until told "worker_${1:-running}" || [ $n -ge 1500 ]; do n=$((n + 1)); pause; done
    n=0; until [ $n -ge 20 ]; do n=$((n + 1)); pause; done
    read side < "$here/side"; kill -INT "$side"
}
IFS= read -r task
echo "task $task" >> "$here/log"
. "$here/run"
'''
WORK = "turn; eof\n"
#: What a worker that is `hushed` does first: it says nothing before its process is in the record of its job.
HUSHED = r'''known=; until [ "$known" ]; do
    read _tick < "$here/tick"
    while IFS= read -r line; do case $line in *'"worker_process"'*) known=1 ;; esac; done < "$here/../rt/jobs/$job.json"
done
'''
#: A worker of Codex is this script, in the clone of the job.
CODEX = 'echo two >> src.txt; git add -A; git commit -q -m work; echo done > "$say"\n'
#: A tester of Codex is this one, in the folder of its results.
TESTED = functional.PASSED + 'echo "All flows ran." > "$say"\n'
#: What another Controller is given.
LATER = {"lost": None, "run": None, "job_ids": ["$job-2", "$job-3"], "admit": None}
SUPERVISION = {f"worker_{state}" for state in ("starting", "running", "waiting", "ending", "draining", "ended")}


class Scene(plans.Scene):
    """A scene in which the job that the Workflow decides is done."""
    #: What the managed repository changes of what is given, and the variables of a side that belong to it.
    stated, environment, made, over = {}, {}, {}, None
    #: The seconds that a side may take.
    limit = 60

    def build(self, command):
        self.names["$job"] = self.names["$tag"] = f"c21m-{os.urandom(8).hex()}"
        self.run["processes"] = self.fill(self.run.get("processes") or {})
        outside = self.run.get("outside")
        flow = {**external.FLOW, **(functional.FLOW if outside == "test" else {})} if outside else {}
        if outside == "report":
            flow["record-external-result"] = [{"result": external.REPORTED}]
        own = {name: answers[0]["result"] for name, answers in flow.items()}
        with mock.patch.object(plans, "FLOW", {**plans.FLOW, **own}):
            super().build(command)
        if self.run.get("branch"):
            self.branch(self.run["branch"])
        if outside:
            self.outside()
        if self.run.get("carried"):
            self.carried(self.run["carried"])
        if self.run.get("target"):
            self.target(self.run["target"])
        for process in self.processes.values():
            process.ticks = resume._ticks(process)
        self.programs()
        if self.run.get("late"):
            external.shell(self.root, self.fill(self.run["late"]))

    def outside(self):
        """What a reviewer, a tester and a report on a pull request read, and their programs."""
        root = self.root
        for action in json.loads(external.PROGRAMS.read_text("utf-8"))["files"]:
            shared.act(root, action)
        shared.act(root, {"write": "tools/unshare", "mode": "755", "text":
                          '#!/bin/sh\nwhile :; do case $1 in --*) shift ;; *) break ;; esac; done\nexec "$@"\n'})
        said = self.run.get("claude", functional.PASSED + functional.SAID)
        self.write({
            "repo/docs/bundle/MANIFEST.md": external.MANIFEST, "repo/docs/feedback/plan.md": "none\n",
            "repo/docs/ACTIVE_MILESTONE.md": functional.CHECKLIST, "repo/README.md": "hello\n",
            "cbin/run": functional.HELPERS + (functional.CLAUDE if self.run["outside"] == "test" else "") + said, "bin/run": self.run.get("reviewer", "verdict APPROVE\n")})
        external.shell(root, "cd repo && git add -A && git commit -q -m outside")
        self.names["$head"] = external.shell(root, "git -C repo rev-parse HEAD").strip()

    def branch(self, actions):
        """Makes `repo` the repository of `trunk_wrappers.py`, with its remote and its GitHub, after the ACTIONs."""
        root = self.root
        shutil.rmtree(root / "repo")
        (root / "runtime").symlink_to("rt")
        scene = trunk.Scene(root, shutil.which("git"), {"root": str(root)})
        scene.start()
        for key, value in (("user.name", "Nobody"), ("user.email", "nobody@example.invalid")):
            scene.git("repo", "config", key, value)
        installed = {"schema_version": 1, "workflow_version": "2.12.0", "profile": "runtime",
                     "managed": {resume.SCRIPT: {"sha256": self.names["$digest"]}}}
        self.write({"repo/.workflow-manager/installation.json": installed, "repo/.git/info/exclude": ".workflow-manager/\n"})
        scene.act({"commit": "repo", "as": "workflow", "message": "Workflow\n", "files": {
            resume.SCRIPT: resume.WORKFLOW, trunk.branch_wrappers.STATE: json.dumps({
                "schema_version": 1, "active_work_item_id": None, "work_items": {}})}})
        scene.git("repo", "push", "-q", "origin", "main")
        for action in actions:
            scene.act(action)
        own = {**os.environ, "PATH": f"{root}/bin:{os.environ['PATH']}", "TMPDIR": str(root / "tmp")}
        release.install(scene, None, str(root.parent / "compiled"))
        (root / "control").write_bytes(marshal.dumps({
            "real": scene.real, "root": str(root), "log": str(root / "calls.log"), "env": own, "names": scene.names,
            "on": scene.fill(self.run.get("on", [])) + scene.RULES, "stop": None, "builds": 0, "module": scene.MODULE,
            "watch": None}))
        self.environment = {"PATH": own["PATH"], "GIT_COMMITTER_DATE": "1000000000 +0000"}
        self.names["$head"] = external.shell(root, "git -C repo rev-parse HEAD").strip()

    def carried(self, kind):
        """Makes `repo` the managed repository of `job_carry_wrappers.py` before a job of `kind`, with this scene's Workflow.
        The functions of its library are for the worker, whose `worked` works in its clone."""
        root, own = self.root, resume.SCRIPT
        for action in carries.scene_files():
            shared.act(root, action)
        (root / "workflow" / own).write_bytes((root / "repo" / own).read_bytes())
        library = root / "lib.sh"
        library.write_text(library.read_text("utf-8").replace('cd "$1/rt/worker/job1/tree"', 'cd "$clone"')
                           .replace("2.29.22", "2.12.0"), "utf-8")
        self.write({f"workflow/{path}": text for path, text in (self.run.get("workflow") or {}).items()})
        external.shell(root, f". ./lib.sh; (cd workflow && record_digests); place s {kind}; rm -r repo; mv s/m repo")
        self.names["$head"] = external.shell(root, "git -C repo rev-parse HEAD").strip()
        self.settle("2.12.0")

    def target(self, stage):
        """Makes `repo` a repository with a bundle of the stage and with the scripts of a real Workflow, which decide."""
        seeded = self.run.get("seeded") or {}
        release = self.run.get("release", "2.29.22")
        key = json.dumps([stage, seeded, release])
        if key not in self.made:
            self.made[key] = self.make(stage, seeded, release)
        made, self.environment = self.made[key]
        external.shell(self.root, f"rm -r repo; cp -a {made} repo")
        self.write({f"repo/{path}": text for path, text in (self.run.get("workflow") or {}).items()})
        self.settle(release)

    def make(self, stage, seeded, release):
        """The repository, once for all scenes, and the variables for its programs."""
        made = self.root.parent / (f"made-{stage}-{release}" + f"-{len(self.made)}" * bool(seeded))
        made.mkdir()
        before, commit, install = dict(os.environ), reviews.fixture.commit, reviews.fixture.install

        def provable(root, message, *paths):
            # `verify` looks for the commit of a checkpoint that is complete.
            of_checkpoint = "\n\nWorkflow-Checkpoint: CP1\nWorkflow-Work-Item: wi-1" if message == "implemented" else ""
            for path, text in seeded.items() if message == "seed" else ():
                (root / path).parent.mkdir(parents=True, exist_ok=True)
                (root / path).write_text(text, "utf-8")
            return commit(root, message + of_checkpoint, *paths)

        with (mock.patch.dict(os.environ), mock.patch.object(reviews.fixture, "commit", provable),
              mock.patch.object(reviews.fixture, "install", lambda root, scripts, _: install(root, scripts, release))):
            reviews.build_target(made, functional.CASES.parent / f"fixtures/workflow-{release}-scripts.tar.gz", stage)
            changed = {key: value for key, value in os.environ.items() if before.get(key) != value and key != "TMPDIR"}
        return made / "kept", changed

    def settle(self, release):
        root = self.root / "repo"
        self.names["$head"] = external.shell(root, "git rev-parse HEAD").strip()
        self.stated = {"workflow_version": release, "protocol_release": release, "digests": {
            f"scripts/{path.name}": resume._sha256(path.read_bytes()) for path in (root / "scripts").glob("*.py")}}

    def programs(self):
        root, role = self.root, self.run.get("role", "worker")
        area = {"worker": "worker", "tester": "functional"}[role]
        actions = json.loads((functional.CASES / "c19c-launch/input/calls.json").read_text("utf-8"))["files"]
        text = json.dumps(actions).replace("$root/rt/worker/job1", f"$root/rt/{area}/{self.names['$job']}")
        text = text.replace('"role": "worker"', f'"role": "{role}"')
        if role == "tester":  # its last message has another name than that of a worker
            text = text.replace("/../last-message.md", "/../verdict.md")
        for action in sandboxes.expanded(self.fill(json.loads(text))):
            if action.get("dir") != "rt" and not action.get("write", "").endswith(("/new.sh", "thing.md", "only.md")):
                shared.act(root, action)
        claude = CLAUDE.replace('{ echo "- claude', HUSHED + '{ echo "- claude', 1) if self.run.get("hushed") else CLAUDE
        shared.act(root, {"write": "work/claude", "text": claude, "mode": "755"})
        os.mkfifo(root / "work/tick")
        self.over = threading.Event()
        threading.Thread(target=ticking, args=(root / "work/tick", self.over), daemon=True).start()
        # Codex starts in its clone, and its Git has no name of its own.
        library = '. "$here/../lib.sh"; ' if self.run.get("carried") else ""
        run = f'{library}cd "$clone"; . "$here/git.sh"\n' + self.run.get("codex", CODEX)
        if role == "tester":
            run = functional.HELPERS + 'cd "$TMPDIR/../out"\n' + self.run.get("codex", TESTED)
        self.write({"work/run": self.run.get("claude", WORK), "fake/run.sh": run})

    def given(self):
        given = {key: value for key, value in super().given().items() if key not in (
            "preflight", "preflight_events", "environment", "job_id")}
        host = {key: value for key, value in functional.defaults().items() if key in (
            "tester", "probe", "python", "package_parent", "prefixes", "system_dirs", "real_home", "tmp_roots")}
        return {
            **given, **self.stated, **host, "system_dir": "$root/layers", "claude_bin": "$root/work/claude",
            "codex_bin": "$root/p/bin/codex", "job_ids": ["$job", "$job-2"], "calls": [["step"]],
            "identity": {"generation": 5, "runtime_kind": "release", "version": "1.35.1"}, "run": None}

    def request(self, stated, more):
        """What a side is asked, and its environment."""
        given = self.fill({**self.given(), **(self.run.get("given") or {}), **more})
        if stated is not None:
            given["calls"] = self.fill(stated)
        env = {**os.environ, "TMPDIR": str(self.root / "tmp"), "PYTHONPYCACHEPREFIX": str(self.root.parent / "compiled"),
               "CODEX_HOME": str(self.root / "op/codex"), **self.environment, resume.TAG: str(self.root)}
        env["PATH"] = f"{self.root}/tools:{env['PATH']}"
        env.pop("PYTHONDONTWRITEBYTECODE", None)
        env.update(self.fill(self.run.get("env") or {}))
        env = {key: value for key, value in env.items() if value is not None}
        return py_call.encode({"op": "jobstep.run", "args": [given], "kwargs": {}}), env

    def side(self, command, stated, more):
        """One side: its answers and its stderr, or None when its Controller was lost."""
        request, env = self.request(stated, more)
        lost = more.get("lost", (self.run.get("given") or {}).get("lost"))
        note = self.run.get("note")
        # A worker that goes on keeps nothing of the side open, so the ends of its pipes are the end of the side.
        side = subprocess.Popen(command, cwd=self.root, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE)
        (self.root / "work/side").write_text(f"{side.pid}\n")
        try:
            answer, errors = side.communicate(json.dumps(request).encode("utf-8"), timeout=self.limit)
        except subprocess.TimeoutExpired:
            side.kill()
            seen = (self.root / "work/log").read_text("utf-8")[-300:] if (self.root / "work/log").exists() else ""
            raise SystemExit(f"{note}: the side did not end: {seen!r}") from None
        if side.returncode == STOPPED and (more.get("stop_at") or lost):
            return None
        errors = errors.decode("utf-8", "replace")
        tag, _, payload = answer.partition(b"\n")
        if side.returncode or tag != b"#json":
            raise SystemExit(f"{note}: the side exited {side.returncode}: {answer!r} {errors}")
        return py_call.decode(json.loads(payload)), errors.splitlines()

    def end(self):
        """Ends what a job of this scene left. Its tag is the random id of the job."""
        if self.over is not None:
            self.over.set()
        job = self.names.get("$job")
        for number in filter(str.isdigit, os.listdir("/proc") if job else []):
            try:
                words = Path(f"/proc/{number}/environ").read_bytes() + Path(f"/proc/{number}/cmdline").read_bytes()
                if job.encode("ascii") in words:
                    os.kill(int(number), signal.SIGKILL)
            except OSError:
                pass
        super().end()

    def told(self, done, lead=""):
        """What a side answered."""
        if done is None:
            return [f"{lead}the Controller is lost"]
        out, (answers, errors) = [], done
        for call in answers:
            answer = call["answer"]
            if isinstance(answer, dict) and answer.keys() & {"held", "decision", "binding", "wait_interrupted"}:
                [(kind, value)] = answer.items()
                out += [f"{kind} {json.dumps(value)}"]
            else:
                out += resume.shown_answer(answer) if not isinstance(answer, str) else [f"said {answer}"]
            for key in ("asked", "waits", "notified"):
                out += [f"{key} {json.dumps(item)}" for item in call.get(key, [])]
        return [lead + line for line in out + [f"stderr {line}" for line in errors]]

    def rest(self, before, done):
        """What is on disk, which must be what the last call answered."""
        last = [call["answer"]["ok"] for call in (done or [[]])[0][-1:]
                if isinstance(call["answer"], dict) and "ok" in call["answer"]]
        out = self.left(before, [item if isinstance(item, list) else [item] for item in last])
        out = without_git(out)
        kept = [line for line in out if not is_supervision(line)]
        # A reservation can be renewed before a worker that does not start is given up.
        if len(kept) == len(out) and not any("usage_accounted" in line for line in out):
            return out
        return [re.sub(r'("?(?:event_seq|seq)"?: )\d+', r"\1<N>", line) for line in kept]

    def seen(self):
        out = []
        for name in ("flow.log", "work/log", "gh.log", "ops.log"):
            log = self.root / name
            out += [f"{name.split('.')[0]} {line}" for line in log.read_text("utf-8").splitlines()] if log.exists() else []
        out += [f"gh {json.dumps(entry['argv'])}" for entry in release.release_recorder.read_log(self.root / "calls.log")
                if entry["program"] == "gh"]
        out += [f"left in the temporary folder: {path}" for path in sorted(os.listdir(self.root / "tmp"))]
        look = self.run.get("look")
        return out + (external.shell(self.root, self.fill(look)).splitlines() if look else [])

    def placed(self):
        """The digest of a bundle of a real Workflow whose manifest names the folder of the repository."""
        manifest = self.root / "repo/.ai-review/wi-1/current/MANIFEST.md"
        if not self.run.get("target") or not manifest.is_file() or b"\nworktree_root: " not in manifest.read_bytes():
            return []
        return re.findall(r"^bundle_id: (\w+)$", manifest.read_text("utf-8"), re.M)

    def masked(self, text):
        for digest in self.placed():
            text = text.replace(digest, "<BUNDLE>")
        text = text.replace(self.names["$job"], "<JOB>").replace(self.names["$key"], "<KEY>")
        # The first 200 characters of a command line are told, so its end depends on where the scene is.
        text = re.sub(r"(/bin/sh \S+/work/claude -p --input-format stream-json) --[\w. -]*", r"\1 <THE REST>", text)
        text = settled(super().masked(text).replace(str(self.root.parent), "<HOME>"))
        # The home folder of a test: no recording names a path like one of this machine.
        return text.replace("<JOB>/home/", "<JOB>/<home>/")


def ticking(pipe, over):
    """Lets every worker go on that reads the pipe now, again and again."""
    while not over.wait(0.01):
        try:
            end = os.open(pipe, os.O_WRONLY | os.O_NONBLOCK)
        except OSError:
            # Nobody reads.
            continue
        try:
            os.write(end, b"\n")
        except OSError:
            pass
        os.close(end)


def is_supervision(line):
    found = re.match(r'\s*(\{.*\})$', line)
    event = resume._json(found[1]) if found else None
    return isinstance(event, dict) and event.get("event") in SUPERVISION


def without_git(lines):
    """Without what is in a bare repository: its samples of hooks and its empty folders are those of the installed Git."""
    kept, inside = [], False
    for line in lines:
        if re.match(r"gone \S+\.git/(?:branches|description|hooks|info)\b", line):
            continue
        if not line.startswith("   "):
            inside = re.match(r"file \S+ .*\.git/", line) is not None
        if not inside:
            kept.append(line)
    return kept


def untimed(lines):
    """Without the times that changed: the clock of a second side starts again, and can say the same as the first."""
    return [line for line in lines if not re.match(r' *(?:updated_at|worker_state\.since): "', line)]


def settled(text):
    """Without what differs from run to run."""
    text = resume.without_random(text)
    text = re.sub(r"\b2026-01-02T03:0[4-9]:\d\dZ", "<TIME>", text)
    text = re.sub(r'("(?:pid|pgid|start_ticks)": )\d+', r"\1<N>", text)
    text = re.sub(r"(supervisor_pids: )\[\d+\]", r"\1[<N>]", text)
    text = re.sub(r"((?:pid|process group|-TERM --) -?)\d+\b", r"\1<N>", text)
    text = re.sub(r"\b(wc-\w+-repo-)[0-9a-f]{64}", r"\1<DIGEST>", text)
    text = re.sub(r'("(?:duration_ms|wall_ms|job_seconds|worker_seconds|session_seconds)": )[0-9.]+', r"\1<TIME>", text)
    text = re.sub(r"(\.staging-)[0-9a-f]{32}\b", r"\1<RANDOM>", text)
    text = re.sub(r"(/\.REVIEW_FEEDBACK\.md-)\w{8}(\.tmp)\b", r"\1<RANDOM>\2", text)
    text = re.sub(r"(can't decode byte 0x\w\w in position )\d+", r"\1<N>", text)
    # The hooks that Git puts into a new clone are those of the installed Git.
    text = re.sub(r'("guard": \{"alternates": \w+, "entries": )\{[^{}]*\}', r'\1{}', text)
    return re.sub(r'(guard\.entries: )\{[^{}]*\}', r'\1{}', text)


def without_ids(lines):
    """The ids of the processes that a record or an event names, wherever they are told."""
    text = "\n".join(lines)
    ids = set(re.findall(r'"(?:pid|pgid)": (\d+)', text))
    for several in re.findall(r'"remaining_pids": \[([\d, ]+)\]', text):
        ids.update(several.split(", "))
    # In a PID namespace of its own a scene can be in the group of the first process, or in one from outside, which is 0.
    ids -= {"0", "1"}
    return resume.without_id(text, ids, "<N>").split("\n") if ids else lines


def ordinary(root, common, stated, command):
    scene = Scene(root, common, stated, command)
    try:
        before = resume.files_of(scene.runtime)
        done = scene.side(command, None, {})
        if "wait" in scene.run:
            external.shell(root, f"n=0; until [ -e {scene.run['wait']} ] || [ $n -ge 1500 ]; do n=$((n + 1)); sleep 0.01; done")
        out = scene.told(done) + scene.rest(before, done)
        if "then" in scene.run:
            middle = resume.files_of(scene.runtime)
            done = scene.side(command, scene.run["then"], LATER)
            out += scene.told(done, "then ") + [f"then {line}" for line in untimed(scene.rest(middle, done))]
        return [scene.masked(line) for line in without_ids(out + scene.seen())]
    finally:
        scene.end()


def stops(root, common, stated, command):
    out, last = [], None
    for number in range(1, 200):
        scene = Scene(root, common, stated, command)
        try:
            before = resume.files_of(scene.runtime)
            done = scene.side(command, None, {"stop_at": number})
            state = [scene.masked(line) for line in scene.rest(before, None)]
            if done is not None:
                return out + [f"-- {number - 1} readings, then the end", *(state if state != last else ["as before"])]
            if state == last:
                out.append(f"-- lost at reading {number}: as before")
                continue
            last, middle = state, resume.files_of(scene.runtime)
            out += [f"-- lost at reading {number}", *state]
            done = scene.side(command, scene.run.get("then", [["resume"]]), LATER)
            out += [scene.masked(f"then {line}") for line in scene.told(done) + untimed(scene.rest(middle, done))]
        finally:
            scene.end()
    raise SystemExit("the side reads the clock without end")


def perform(root, common, stated, command):
    is_stopped = stated.get("stops", common.get("stops"))
    return [f"== {stated['note']}", *(stops if is_stopped else ordinary)(root, common, stated, command)]


def main(argv):
    # A shell that starts this one in the background, or `unshare`, can have it ignored.
    signal.signal(signal.SIGINT, signal.default_int_handler)
    text = []
    if len(argv) < 3 or argv[1] != "--":
        raise SystemExit(__doc__)
    os.umask(0o022)
    spec = json.loads(Path(argv[0]).read_text("utf-8"))
    root, known = Path(os.environ["HOME"]).resolve() / "scene", {}
    for stated in spec["runs"]:
        for line in perform(root, spec.get("common", {}), stated, argv[2:]):
            # What a line of the run before had too is not told again.
            key, _, value = line.partition(": ")
            is_known = len(line) > 160 and known.get(key) == value
            known[key] = value if value else known.get(key)
            text.append(f"{key}: as before" if is_known else line.rstrip())
    text = shared.shortened("\n".join(text) + "\n")
    text = resume.without_random(functional.masked(text))
    text = re.sub(r"[\0-\x09\x0b-\x1f\x7f]", lambda found: f"\\x{ord(found[0]):02x}", text)
    text = re.sub(r'(drain_detached_at"?: )"[^"]*"', r'\1"<TIME>"', text)
    sys.stdout.buffer.write(text.encode("utf-8", "backslashreplace"))
    return 0


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(main, sys.argv[1:])
