#!/usr/bin/env python3
r"""The cases of the jobs in which the Controller itself acts at an external gate (`c21j-*`).

1. `call(NAME, GIVEN)` is the Python side of the Rust op `jobexternal.call`. NAME is
    review         `_run_review_job`
    report         `_run_pr_report`
    forecast, row, last_reported
                   `pr_report_forecast`, `_pr_report_row`, `last_reported_sha`
   GIVEN has the arguments by name, as `defaults` states them, and
    answer, document   the Workflow's answer that made the decision, and what takes its place in it
    gate               {"token": TEXT or null} or {"hold": {...}}: the budget admits, or does not
    signal             the policy signal of a lowered review
    gh                 what the forge answers, the last one again and again: its output, or {"out", "err", "exit"}
                       with "sh", a script that runs before and has the side's process id as `$1`, or
                       "interrupt", a Ctrl-C during the answer
    real_gh            the program `gh` of PATH in place of these answers, as the Controller finds it
    interrupted_sleep  the number of the wait that a Ctrl-C ends; "real_time" waits on the true clock
    watch              tell what is on disk at each reading of the clock: a stop there leaves just that
    ctrl_c             the case has a true Ctrl-C
   With a record, the answer tells too whether a later Controller takes it, and what the user is told of it.
   The clock starts at the same second in every call and goes on by one second per reading.

2. `job_external_wrappers.py SCENE -- COMMAND [ARG ...]` makes an empty scene for each run, runs COMMAND (one side)
   in it, and prints what it answered and what it left behind.

SCENE is {"common": RUN, "runs": [RUN, ...]}. A run is put over the common one, which is put over the defaults here:
    call      NAME, "review" when it is not stated
    note      what the run shows
    given     fields of GIVEN; "answer" and "reviewer" by their own fields
    files     more files, by path below the scene: a text, or anything else as JSON. null removes one
    reserved  fields of the reservation in the budget
    sh        a script that then runs in the scene
    flow      what the Workflow answers, by operation: a list, its last answer again and again. Each is
              {"result": {...}} over the default one, {"error": {...}}, or {"raw": TEXT, "exit": N}, with "sh",
              a script that runs before it and has the side's process id as `$1`
    path      the PATH of the side
    look      a script whose output is shown at the end
A text can hold `$root`, the scene's directory, and `$key`, the key of the repository `repo` in it. In the output
they are <ROOT> and <KEY>. The Workflow is a script in `repo`; the programs are those of `c17d-codex`, in `bin` (Codex)
and `cbin` (Claude).
"""
import hashlib
import json
import os
import re
import shutil
import signal
import stat
import subprocess
import sys
import types
from pathlib import Path

import contract_wrappers as base
import functional_wrappers as shared
import job_record_wrappers as records
import py_call
from git_settings import NO_TIDYING

TOKEN = records.TOKEN
NOW = 1767323045.0
PROGRAMS = Path(__file__).resolve().parent.parent / "cases/c17d-codex/input/calls.json"
HEAD = "1" * 40
IDENTITY = "2" * 64

BASIS = {"work_item_id": "wi-1", "state_revision": 4, "state_identity": IDENTITY,
         "phase": "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW", "head": HEAD, "checkpoints": {}}
REVIEW = {
    "row": "14", "disposition": "external_gate",
    "action": {"id": "plan.review.external", "arguments": {"work_item_id": "wi-1"}, "invocation": None,
               "worker": {"role": "external", "fresh_session": False, "independent_of": [], "user_only": False},
               "allowed_results": []},
    "alternatives": [], "satisfied_by": "plan_review_verdict", "basis": BASIS,
    "reason": {"code": "awaiting_external_review", "remedy": None, "text": "awaiting the external review"},
    "snapshot": {"governing_workflow_version": "2.2", "review_round": {"plan_local": 1, "plan_external": 1}}}
REPORT = {
    **REVIEW, "row": "38f", "satisfied_by": "pr_review_result",
    "action": {**REVIEW["action"], "id": "pr.review.external"},
    "basis": {**BASIS, "phase": "AWAITING_FUNCTIONAL_ACCEPTANCE"},
    "reason": {"code": "awaiting_pr_fact", "remedy": None,
               "text": "the acceptance gate awaits a pull-request fact: ci_green: no fact yet"},
    "policy": {"source": "policy.json", "digest": "3" * 64, "gate": "acceptance", "mode": "automatic"}}
AFTER = {**BASIS, "phase": "PLAN_REVIEW_APPROVED", "state_revision": 5, "state_identity": "4" * 64}
FLOW = {
    "resolve-artifact review_bundle": [{"result": {
        "kind": "review_bundle", "path": "docs/bundle", "exists": True, "basis": BASIS}}],
    "resolve-artifact review_feedback": [{"result": {
        "kind": "review_feedback", "path": "docs/feedback/plan.md", "exists": True, "basis": BASIS}}],
    "record-external-result": [{"result": {
        "stage": "plan", "verdict": "APPROVE", "review_content_id": "d" * 64, "round": 2,
        "bundle_id": "b" * 64, "advisory": None, "basis": AFTER}}]}
REPORTED = {"stage": "pr_review", "slot": "pr_reported", "fact_id": "fact-1",
            "basis": {**AFTER, "phase": "ACCEPTED"}}
MANIFEST = f"""# Bundle

bundle_id: {"b" * 64}
base_commit: {"c" * 40}
work_item_id: wi-1
review_content_id: {"d" * 64}
plan_revision: 3
implementation_revision: 2

## Files
"""
BINDING = {"schema_version": 1, "state": "PR_OPEN", "work_item_id": "wi-1", "branch": "milestone/wi-1",
           "trunk": "main", "binding_generation": 1, "pr": {"number": 12},
           "repository": {"forge_repository": "owner/name"}}
WINDOW = {"five_hour": {"start": 10, "window_resets_at": 1900000000},
          "weekly": {"start": 2, "window_resets_at": 1900500000}}
RESERVATION = {
    "provider": "codex", "role": "external-review", "model": "gpt-6.1-sol", "repository": "/r", "run_id": "run-1",
    "job_id": None, "created_at": 1767323000, "renewed_at": 1767323000, "expires_at": 1767330200, "rolled_over": 0,
    "five_hour": {"amount": 8, **WINDOW["five_hour"]}, "weekly": {"amount": 1, **WINDOW["weekly"]}, "baseline": WINDOW}
USAGE = {"version": 2, "readings": {}, "lapsed": {}, "ledger": [], "settled": {},
         "spend": {"run": {}, "repository": {}}}

#: What a later Controller reads of the target when it looks at a record.
STATE = {"schema_version": 1, "active_work_item_id": None, "work_items": {"wi-1": {
    "work_item_id": "wi-1", "phase": "PLANNING", "governing_workflow_version": "2.2",
    "checkpoints": {"CP1": {"status": "PENDING"}}}}}
#: The Workflow of the scene. It answers from `flow.json` beside the repository and keeps a log of what it was asked.
WORKFLOW = r'''import json, os, signal, subprocess, sys
top = os.path.dirname(os.getcwd())
signal.signal(signal.SIGINT, signal.SIG_IGN)
args = sys.argv[1:]
at = args.index("--repo-root") + 2
operation, rest = args[at], args[at + 1:]
name = operation
if operation == "resolve-artifact":
    name += " " + rest[rest.index("--kind") + 1]
with open(os.path.join(top, "flow.json"), encoding="utf-8") as handle:
    answers = json.load(handle)[name]
entry = {"asked": name, "args": rest}
if "--input" in rest:
    file = rest[rest.index("--input") + 1]
    entry["mode"] = oct(os.stat(file).st_mode & 0o777)
    with open(file, encoding="utf-8") as handle:
        entry["input"] = handle.read()
log = os.path.join(top, "flow.log")
asked = 0
if os.path.exists(log):
    with open(log, encoding="utf-8") as handle:
        asked = sum(json.loads(line)["asked"] == name for line in handle)
with open(log, "a", encoding="utf-8") as handle:
    handle.write(json.dumps(entry) + "\n")
answer = answers[min(asked, len(answers) - 1)]
if "sh" in answer:
    subprocess.run(["/bin/sh", "-c", answer["sh"], "sh", str(os.getppid())], cwd=top, check=True)
if "raw" in answer:
    sys.stdout.write(answer["raw"])
    sys.exit(answer["exit"])
print(json.dumps({"protocol": {"name": "workflow-orchestration", "version": "1.0"}, "workflow_release": "2.12.0",
                  "operation": operation, "ok": "error" not in answer,
                  **{key: answer[key] for key in ("result", "error") if key in answer}}))
sys.exit({"invalid_request": 2, "internal_error": 1}.get(answer["error"]["code"], 3) if "error" in answer else 0)
'''


# ------------------------------------------------------------------ the wrapper

def _hold(stated):
    from controller import usage

    return usage.Hold(window="five_hour", **{key: stated.get(key) for key in (
        "provider", "percent", "forecast", "resume_at", "reason", "resets_at")},
        waitable=stated.get("waitable", False), outstanding=stated.get("outstanding", False))


def _shown_hold(hold):
    fields = ("provider", "window", "percent", "forecast", "resume_at", "reason", "waitable", "resets_at",
              "outstanding", "preflight_events")
    if hold.mid_job:
        raise ValueError(hold)
    return {field: getattr(hold, field) for field in fields}


def _raised(exc):
    from controller.errors import ControllerError

    if isinstance(exc, ControllerError):
        return {"refused": {"class": type(exc).__name__, "message": exc.message, "evidence": exc.evidence}}
    return records._raised(exc)


def read_json(path):
    try:
        return json.loads(path.read_text("utf-8"))
    except (FileNotFoundError, ValueError):
        return {}


def word_at(value, *path):
    """A text or a flag at `path` in `value`, `there` for another value and `-` for none."""
    for key in path:
        value = value.get(key) if isinstance(value, dict) else None
    if value is None or isinstance(value, bool):
        return "-" if value is None else str(value).lower()
    return value if isinstance(value, str) else "there"


def seen_in(runtime, job_id, block):
    """The start of what is told of a job whose own block in the record is `block`."""
    record, shared_record = read_json(runtime / f"jobs/{job_id}.json"), read_json(runtime / "usage.json")
    place = next((name for name in ("reservations", "lapsed") if TOKEN in shared_record.get(name, {})), "-")
    try:
        events = len((runtime / f"jobs/{job_id}/events.jsonl").read_text("utf-8").splitlines())
    except (FileNotFoundError, NotADirectoryError):
        events = 0
    return (f"{word_at(record, 'status')} launched={word_at(record, block, 'launched')} "
            f"process={word_at(record, 'worker_process')} outcome={word_at(record, block, 'outcome')} "
            f"accounting={word_at(record, 'usage', 'accounting')} reserved={place} events={events}")


def seen_of_review(runtime, job_id):
    verdict = (runtime / f"reviews/{job_id}-verdict.md").exists()
    report = (runtime / f"jobs/{job_id}/pr-review-result.json").exists()
    return f"{seen_in(runtime, job_id, 'review')} verdict={str(verdict).lower()} report={str(report).lower()}"


def _watched(job, given, look):
    """Notes at each reading of the clock what a stop there would leave."""
    seen, read = [], job._now

    def now():
        state = look(Path(given["runtime_root"]), given["job_id"])
        if seen[-1:] != [state]:
            seen.append(state)
        return read()
    if given.get("watch"):
        job._now = now
    return seen


def decided(given):
    """The repository, the work item and the decision of a case."""
    from controller import protocol, protocol_decision

    repo = types.SimpleNamespace(root=Path(given["root"]), workflow_version=given["workflow_version"],
                                 target_protocol={"major": 1, "version": "1.0", "release": "2.12.0"},
                                 script_digests=given.get("digests"))
    stated = given.get("item")
    item = None if stated is None else types.SimpleNamespace(**{
        "technical_approval": None, "reviewed_implementation_head": None, "checkpoints": None, **stated})
    decision = protocol_decision.from_answer(repo, item, protocol.parse_decision(given["answer"]))
    if given.get("document") is not None:
        import dataclasses

        info = dataclasses.replace(decision.protocol, document=given["document"])
        decision = dataclasses.replace(decision, protocol=info)
    return repo, item, decision


def ran(job, given, look, perform):
    """What `perform` tells of its job, with what follows from the job's record and with what was seen."""
    run = given.get("run")
    records._patched([value for value in ((run or {}).get("run_id"), given["job_id"]) if value is not None])
    seen = _watched(job, given, look)
    repo, item, decision = decided(given)
    identity, run_id = records._identity(given["identity"]), None
    if run is not None:
        run_id = job.open_run(Path(given["runtime_root"]), command=run["command"], target_repo=given["root"],
                              max_steps=run.get("max_steps"), ident=identity).run_id
    common = {"runtime_root": Path(given["runtime_root"]), "identity": identity, "run_id": run_id,
              "work_item_id": given["work_item_id"], "decision": decision, "pre_state": given["pre_state"]}
    told = perform(job, given, repo, item, common)
    record = told["ended"].get("record")
    if record is not None:
        found = job.validate_record(record, managed_repo=repo, identity=identity)
        told["valid"] = True if found == job.VALID else found.message
        told["notices"] = [[event.event_type, event.supersedes] for event in job.derive_job_event(record)]
    return {**told, **({"seen": seen} if given.get("watch") else {})}


def call(name, given):
    from controller import job

    if name == "last_reported":
        return job.last_reported_sha(Path(given["runtime_root"]), given["target_repo"], given["work_item_id"])
    if name in ("review", "report"):
        return ran(job, given, seen_of_review, {"review": _review, "report": _report}[name])
    repo, item, decision = decided(given)
    if name == "row":
        return job._pr_report_row(decision)
    if name == "forecast":
        return job.pr_report_forecast(Path(given["runtime_root"]), repo, item, decision)
    raise SystemExit(f"no function {name}")


def _review(job, given, repo, item, common):
    import functools

    from controller import review, review_mode

    job.usage_now = lambda: NOW
    review.launch_review = functools.partial(review.launch_review, system_dir=Path(given["system_dir"]),
                                             inherited_env=given["inherited_env"])
    asked, gate, signal_ = [], given.get("gate"), given.get("signal")

    def admit(route, *, provider):
        asked.append([route.to_record(), provider])
        return _hold(gate["hold"]) if "hold" in gate else gate.get("token")

    if signal_ is not None:
        signal_ = review_mode.Signal(**{**signal_, "lowered": tuple(signal_["lowered"])})
    try:
        ended = job._run_review_job(
            repo, **common, reviewer=given["reviewer"], stage=given["stage"], kind=given["kind"],
            usage_gate=None if gate is None else admit, preflight_events=given["preflight_events"],
            controller_settings=given.get("controller_settings"), config_source=given["config_source"],
            lifecycle_lock=types.SimpleNamespace(path=Path(given["lock"])), mode=given["mode"],
            mode_source=given["mode_source"],
            choice=types.SimpleNamespace(lowered=signal_ is not None, signal=signal_))
        ended = {"held": _shown_hold(ended)} if isinstance(ended, job.UsageHold) else {"record": ended}
    except (Exception, KeyboardInterrupt) as exc:  # noqa: BLE001 -- the exception is the result
        ended = _raised(exc)
    return {"ended": ended, "asked": asked}


def _report(job, given, repo, item, common):
    from controller import forge, milestone_branch

    asked, waits, sleeps, answers = [], [], [], given["gh"]

    def gh(argv, **_options):
        answer = answers[min(len(asked), len(answers) - 1)]
        asked.append(list(argv))
        answer = {"out": answer} if isinstance(answer, str) else answer
        if "sh" in answer:
            subprocess.run(["/bin/sh", "-c", answer["sh"], "sh", str(os.getpid())])
        if answer.get("interrupt"):
            signal.raise_signal(signal.SIGINT)
        return subprocess.CompletedProcess(argv, answer.get("exit", 0), answer.get("out", ""), answer.get("err", ""))

    def sleep(seconds):
        sleeps.append(float(seconds))
        if len(sleeps) == given.get("interrupted_sleep"):
            raise KeyboardInterrupt

    if not given.get("real_time"):
        milestone_branch._sleep, milestone_branch._monotonic = sleep, lambda: float(sum(sleeps))
    ctx = milestone_branch.Context(
        repo_root=repo.root, runtime_root=common["runtime_root"], clock=lambda: job._now(),
        forge_factory=None if given.get("real_gh") else lambda repository: forge.GhForge(repository, runner=gh),
        wait_seconds=given.get("wait_seconds", 0), poll_seconds=given.get("poll_seconds", 0))
    try:
        ended = {"record": job._run_pr_report(repo, **common, work_item=item, row=given["row"], ctx=ctx,
                                              on_wait=lambda *told: waits.append(list(told)))}
    except milestone_branch.WaitInterrupted as exc:
        ended = {"wait_interrupted": [exc.message(), exc.code, exc.deadline]}
    except (Exception, KeyboardInterrupt) as exc:  # noqa: BLE001 -- the exception is the result
        ended = _raised(exc)
    return {"ended": ended, "asked": asked, "waits": waits, "sleeps": sleeps}


# -------------------------------------------------------------------- the scene

def defaults(name):
    answer = REPORT if name in ("report", "forecast", "row") else REVIEW
    given = {
        "root": "$root/repo", "runtime_root": "$root/rt", "workflow_version": "2.12.0", "work_item_id": "wi-1",
        "job_id": "job-1", "run": {"run_id": "run-1", "command": "run", "max_steps": 3}, "answer": answer,
        "identity": {"generation": "gen-1", "runtime_kind": "release", "version": "1.35.1"},
        "pre_state": {"phase": answer["basis"]["phase"], "governing_workflow_version": "2.2", "target_head": HEAD,
                      "state_revision": 4, "plan_revision": 3, "implementation_revision": None,
                      "last_completed_checkpoint_id": None, "checkpoints": {}, "bundle_id": "b" * 64,
                      "bundle_manifest_readable": False, "bundle_manifest_bundle_id": None,
                      "bundle_manifest_generation_head": None, "bundle_generated_digest": None,
                      "rejected_marker_present": False, "child_work_item_ids": [],
                      "functional_review_consumed_blob": None, "functional_checklist_evidence": None,
                      "pre_work_item_keys": ["wi-1"], "tracked_changes": None},
        "item": {"work_item_id": "wi-1", "phase": answer["basis"]["phase"], "reviewed_implementation_head": HEAD}}
    if name == "review":
        given |= {
            "reviewer": {"harness": "codex", "model": "gpt-6.1-sol", "effort": "high", "timeout_seconds": 60,
                         "operator_home": "$root/operator", "binary": "$root/bin/codex", "brief": "Be strict."},
            "stage": "plan", "kind": "plan_review_verdict", "mode": "auto", "mode_source": "default",
            "preflight_events": ["branch_bound"], "lock": "$root/rt/lifecycle.lock", "config_source": "defaults",
            "controller_settings": {"review.mode": "auto"}, "gate": {"token": TOKEN}, "system_dir": "$root/etc",
            "inherited_env": {"PATH": "/evil", "OPENAI_API_KEY": "evil", "WORKFLOW_CONTROLLER_OWNERSHIP": "$root"}}
    if name == "report":
        given |= {"row": answer["row"], "gh": []}
    if name == "last_reported":
        given |= {"target_repo": "$root/repo"}
    return given


def over(value, stated):
    """`stated` over `value`, by keys at every level."""
    if not isinstance(value, dict) or not isinstance(stated, dict):
        return stated
    return {**value, **{key: over(value.get(key), item) for key, item in stated.items()}}


def scene_of(root, common, stated):
    """Makes the scene of a run and returns its request, and what is masked."""
    name = stated.get("call", common.get("call", "review"))
    reserved = {**RESERVATION, **common.get("reserved", {}), **stated.get("reserved", {})}
    usage = {**USAGE, "reservations": {TOKEN: reserved}}
    files = {"repo/docs/bundle/MANIFEST.md": MANIFEST, "repo/docs/feedback/plan.md": "none\n",
             "repo/scripts/workflow_protocol.py": WORKFLOW, "repo/.gitignore": ".workflow-manager/\n",
             "repo/docs/ai-workflow/WORKFLOW_STATE.json": STATE,
             "rt/usage.json": usage, "rt/repositories/$key/milestones/wi-1.json": BINDING}
    if name != "review":
        del files["rt/usage.json"]
    files |= {**common.get("files", {}), **stated.get("files", {})}
    root.mkdir()
    key = hashlib.sha256(str(root / "repo" / ".git").encode("utf-8")).hexdigest()

    def fill(value):
        return json.loads(json.dumps(shared.made(value)).replace("$root", str(root)).replace("$key", key))

    if name == "review":
        for action in json.loads(PROGRAMS.read_text("utf-8"))["files"]:
            shared.act(root, action)
    files = {path: text for path, text in fill(files).items() if text is not None}
    for path, value in files.items():
        kind = {"text": value} if isinstance(value, str) else {"json": value}
        shared.act(root, {"write": path, **kind})
    script = "scripts/workflow_protocol.py"
    digest = hashlib.sha256((root / "repo" / script).read_bytes()).hexdigest()
    shared.act(root, {"write": "repo/.workflow-manager/installation.json", "json": {
        "workflow_version": "2.12.0", "managed": {script: {"sha256": digest}}}})
    given = over(defaults(name), {**common.get("given", {}), **{
        key: over(common.get("given", {}).get(key), item) for key, item in stated.get("given", {}).items()}})
    given = fill(given)
    given.setdefault("digests", {script: digest})
    flow = {"next-action": [{"result": given["answer"]}], **FLOW}
    if name != "review":
        flow["record-external-result"] = [{"result": REPORTED}]
    for operation, answers in {**common.get("flow", {}), **stated.get("flow", {})}.items():
        first = flow[operation][0]["result"]
        flow[operation] = [{**answer, "result": over(first, answer.get("result", {}))}
                           if not answer.keys() & {"error", "raw"} else answer for answer in answers]
    (root / "flow.json").write_text(json.dumps(fill(flow)), "utf-8")
    shell(root, "git init -q -b main repo && cd repo && git add -A && git commit -q -m init")
    for script in (common.get("sh"), stated.get("sh")):
        if script is not None:
            shell(root, fill(script))
    return {"op": "jobexternal.call", "args": [name, given], "kwargs": {}}, key


def shell(root, script):
    who = {f"GIT_{role}_{key}": value for role in ("AUTHOR", "COMMITTER") for key, value in (
        ("NAME", "t"), ("EMAIL", "t@invalid"), ("DATE", "2026-01-01T00:00:00Z"))}
    done = subprocess.run(["/bin/sh", "-c", script], cwd=root, env={**os.environ, **who, **NO_TIDYING}, capture_output=True)
    if done.returncode:
        raise SystemExit(f"the script failed: {done.stderr!r}")
    return done.stdout.decode("utf-8", "replace")


def by_key(value, lead):
    if not isinstance(value, dict):
        return [lead + json.dumps(value)]
    return [f"{lead}{key}: {json.dumps(item)}" for key, item in value.items()]


def of_a_process(record):
    """The record without what identifies a process: the names of the fields stay."""
    process = record.get("worker_process") if isinstance(record, dict) else None
    if isinstance(process, dict):
        named = isinstance(process.get("pid"), int) and process.get("pid") == process.get("pgid")
        record = {**record, "worker_process": ["a group of its own" if named else process, *process]}
    return record


def shown_file(path, name, pid, answer):
    text = path.read_bytes().decode("utf-8", "backslashreplace")
    if re.fullmatch(r"runs/[^/]*\.json", name):
        text = records._masked(text, pid)
        return text.splitlines() if text.startswith("NOT") else by_key(json.loads(text), "")
    elif re.fullmatch(r"jobs/[^/]*\.json|usage\.json", name):
        try:
            value = json.loads(text)
        except ValueError:
            return text.splitlines()
        canonical = text == json.dumps(value, indent=2, sort_keys=True) + "\n"
        lead = [] if canonical else ["NOT CANONICAL"]
        if isinstance(answer, dict) and value == answer.get("record"):
            return lead + ["the record above"]
        return lead + by_key(of_a_process(value), "")
    elif name.endswith("/events.jsonl"):
        lines = [json.loads(line) for line in text.splitlines()]
        numbers = re.compile(r'("(?:pid|pgid)": )\d+')
        return [numbers.sub(r"\1<PID>", json.dumps(line)) for line in lines]
    return text.splitlines() + ([] if text.endswith("\n") or not text else ["(no end of line)"])


def perform(root, common, stated, command, known, scene_of=scene_of):
    """Makes the scene of a run, lets the side run in it and gives the text of the outcome. `known` has the last record."""
    request, key = scene_of(root, common, stated)
    name, top = request["args"][0], root / "rt"
    before = files_of(top)
    (root / "tmp").mkdir()
    env = {**os.environ, "TMPDIR": str(root / "tmp")}
    if "path" in stated:
        env["PATH"] = stated["path"].replace("$root", str(root))
    side = subprocess.Popen(command, cwd=root, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE, start_new_session=True)
    try:
        answer, errors = side.communicate(json.dumps(request).encode("utf-8"), timeout=100)
    except subprocess.TimeoutExpired:
        side.kill()
        raise SystemExit(f"{stated.get('note')}: the side did not end") from None
    errors = errors.decode("utf-8", "replace")
    tag, _, payload = answer.partition(b"\n")
    if side.returncode:
        raise SystemExit(f"{stated.get('note')}: the side exited {side.returncode}: {errors}")
    out = [f"== {name}: {stated['note']}"]
    ended = None
    told = py_call.decode(json.loads(payload)) if tag == b"#json" else None
    if isinstance(told, dict) and "ended" in told:
        ended = told.pop("ended")
        for kind, value in ended.items():
            lines = by_key(of_a_process(value), "   ")
            if kind == "record" and value is not None:
                # What the last record had too is not told again, except for the end itself.
                same = [line for line in lines if line in known and not line.startswith("   status:")]
                known[:], lines = lines, [line for line in lines if line not in same]
                lines += ["   as in the last one: " + ", ".join(line.split(":")[0].strip() for line in same)] if same else []
            out += [kind, *lines]
        for kind, items in told.items():
            out += [f"{kind} {json.dumps(item)}" for item in (items if isinstance(items, list) else [items])]
    else:
        out.append(f"{tag.decode()} {payload.decode('utf-8', 'replace')}")
    out += [f"stderr {line}" for line in errors.splitlines()]
    after = files_of(top)
    out += [f"gone {path}" for path in sorted(before.keys() - after.keys())]
    for path in sorted(after):
        if before.get(path) != after[path]:
            out.append(f"file {after[path][0]} {path}")
            if after[path][1] is not None:
                out += [f"   {line}" for line in shown_file(top / path, path, side.pid, ended)]
    log = root / "flow.log"
    out += [f"workflow {line}" for line in log.read_text("utf-8").splitlines()] if log.exists() else []
    out += [f"left in the temporary folder: {path}" for path in sorted(os.listdir(root / "tmp"))]
    credentials = "for one in operator/auth.json operator/.credentials.json; do stat -c '%a %n' $one; cat $one; echo; done"
    for script in ([credentials] if name == "review" else []) + [common.get("look"), stated.get("look")]:
        out += shell(root, script).splitlines() if script else []
    subprocess.run(["/bin/chmod", "-R", "u+rwX", str(root)], check=True)
    shutil.rmtree(root)
    text = "\n".join(line.rstrip() for line in out).replace(key, "<KEY>")
    return shared.shortened(text.replace(str(root), "<ROOT>").replace(str(root.parent), "<HOME>"))


def files_of(top):
    found = {}
    for path in sorted(top.rglob("*")) if top.is_dir() else []:
        mode = path.lstat().st_mode
        if stat.S_ISREG(mode):
            readable = mode & 0o400
            found[path.relative_to(top).as_posix()] = (f"{stat.S_IMODE(mode):o}", path.read_bytes() if readable else None)
        elif not stat.S_ISDIR(mode) or path.suffix:  # also a folder in the place of a file
            found[path.relative_to(top).as_posix()] = (f"{stat.S_IFMT(mode):o}", None)
    return found


def main(argv):
    if len(argv) < 3 or argv[1] != "--":
        raise SystemExit(__doc__)
    signal.signal(signal.SIGINT, signal.default_int_handler)
    os.umask(0o022)
    spec = json.loads(Path(argv[0]).read_text("utf-8"))
    root = Path(os.environ["HOME"]).resolve() / "scene"
    known = []
    text = "\n".join(perform(root, spec.get("common", {}), stated, argv[2:], known) for stated in spec["runs"]) + "\n"
    text = re.sub(r"workflow-controller-query-\w{8}", "<PRIVATE NAME>", text)
    # The time of a reading, which is not taken from the clock of the case.
    text = re.sub(r'(observed_at": )1[78]\d{8}\.\d+', r"\1<TIME>", text)
    for name in base.interpreters():
        text = text.replace(name, "<PYTHON>")
    sys.stdout.buffer.write(text.encode("utf-8", "backslashreplace"))
    return 0


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(main, sys.argv[1:])
