#!/usr/bin/env python3
r"""The cases of the job that runs the functional tester (`c21k-*`).

1. `call(NAME, GIVEN)` is the Python side of the Rust op `jobfunctional.call`. NAME is
    run        `_run_functional`
    forecast   `functional_forecast`
    applies    `_functional_applies`
   GIVEN has the arguments by name, as `defaults` states them. Besides those of `job_external_wrappers.py` they are
    automated, timeout_seconds, host_rerun, tester
               the options of the test, with the home and the program of each harness in "tester"
    routes     the content of a routing file
    gate       {"token": TEXT or null}, {"hold": {...}} or {"error": TEXT}: what the budget answers, or one of these for
               each provider
    probe      {} for a host that is fit for Claude, {"refused": TEXT} or {"error": TEXT}
    admit      the build of Codex whose digest is put into the record of the verified builds before
    python, package_parent, prefixes, system_dirs, real_home, tmp_roots
               what a launch gets of the machine

2. `job_functional_wrappers.py SCENE -- COMMAND [ARG ...]` makes a scene for each run and prints the outcome, as
   `job_external_wrappers.py` does and with the same SCENE. Here a run can also have
    claude, codex   the script that the tester runs in its folder; `log NAME` there makes a log, and
                    `entry FLOW STATUS [REASON]` lines through `results` make `RESULTS.json`
    checklist       the text of the checklist, or null for none
    history         records of earlier jobs, each put over the one of a test with recorded results
   "common" has "job", the id of the job. The end of a run kills by it, also what another case runs beside this one, so it
   is the name of the case. In all texts `@JOB@` is this id, and `$head` and `$blob` are the head of `repo` and the blob of its checklist. The programs
   are those of `c17d-codex` (Claude, in `cbin`) and `c18c-launch` (Codex, in `p/bin`); `tools`, first on PATH, has an
   `unshare` that only starts the command.
"""
import hashlib
import json
import os
import re
import signal
import sys
from pathlib import Path
from unittest import mock

import codex_sandbox_wrappers as sandboxes
import codex_tester_wrappers as codex
import contract_wrappers as base
import functional_run_wrappers as scenes
import functional_wrappers as shared
import job_external_wrappers as external

CASES = Path(__file__).resolve().parent.parent / "cases"
CHECKLIST = """# M

## Functional review checklist

1. Run it.

   ```host-rerun
   cat README.md
   ```

2. Read it.

## Notes
"""
GATE = {
    **external.REVIEW, "row": "38e", "satisfied_by": "functional_evidence",
    "action": {**external.REVIEW["action"], "id": "functional.evidence.external"},
    "basis": {**external.BASIS, "phase": "AWAITING_FUNCTIONAL_ACCEPTANCE"},
    "reason": {"code": "awaiting_functional_evidence", "remedy": None, "text": "the gate awaits functional evidence"},
    "policy": {"source": "policy.json", "digest": "3" * 64, "gate": "acceptance", "mode": "automatic"}}
AFTER = {**external.AFTER, "phase": "AWAITING_FUNCTIONAL_ACCEPTANCE"}
FLOW = {
    "resolve-artifact functional_review": [{"result": {
        "kind": "functional_review", "path": "docs/FUNCTIONAL_REVIEW.md", "exists": False, "basis": AFTER}}],
    "record-external-result": [{"result": {
        "stage": "functional", "flow_id": "flow-1", "identity": "5" * 64, "basis": AFTER}}]}
#: What the scripts of the testers can use. It is read in the folder that the results go to.
HELPERS = r"""
log() { echo "said by $1" > "$1.log"; }
entry() { log "$1"; printf '%s{"flow_id": "%s", "status": "%s", "summary": "%s of %s", "log": "%s.log"%s}' "$comma" "$1" "$2" "$2" "$1" "$1" "${3:+, \"reason\": \"$3\"}"; comma=', '; }
results() { comma=; { printf '['; eval "$1"; printf ']'; } > RESULTS.json; }
"""
PASSED = "results 'entry flow-1 passed; entry flow-2 passed'\n"
SAID = "window five_hour allowed 1900000000 0.25; result \"All flows ran.\" \"$thought\"\n"
CLAUDE = "init '\"Bash\"' claude-sonnet-5-5\n"
ROUTES_TO_CODEX = {"schema_version": 1, "roles": {"functional-tester": {"harness": "codex", "model": "gpt-6.1-sol",
                                                                        "effort": "high"}}}


# ------------------------------------------------------------------ the wrapper

def seen_of_test(runtime, job_id):
    folder, area = runtime / f"jobs/{job_id}", runtime / "functional"
    given = len(list(folder.glob("functional-evidence-*")))
    sandboxes = len(list(area.iterdir())) if area.is_dir() else 0
    return f"{external.seen_in(runtime, job_id, 'functional')} given={given} sandboxes={sandboxes}"


def options(given):
    """The options of the step, as the command line makes them."""
    tester = given["tester"]
    return {"automated": given.get("automated", False), "timeout_seconds": given["timeout_seconds"],
            "host_rerun": given.get("host_rerun", False), **tester["claude"],
            "harnesses": {"claude-code": tester["claude"], "codex": tester["codex"]}}


def call(name, given):
    from controller import job

    if name == "run":
        return external.ran(job, given, seen_of_test, _run)
    repo, item, decision = external.decided(given)
    functional = {"automated": given.get("automated", False)}
    if name == "applies":
        return job._functional_applies(decision, functional)
    if name == "forecast":
        try:
            return job.functional_forecast(Path(given["runtime_root"]), repo, item, decision, functional)
        except (Exception, KeyboardInterrupt) as exc:  # noqa: BLE001 -- the exception is the result
            return external._raised(exc)
    raise SystemExit(f"no function {name}")


def _run(job, given, repo, item, common):
    import functools
    import types

    from controller import codex_build, codex_tester, functional_review as fr, review, routing

    runtime = common["runtime_root"]
    if given.get("admit") is not None:
        codex_build.record_verified(runtime, codex_build.build_digest(Path(given["admit"])), {})
    job.usage_now = lambda: external.NOW
    job.time.time_ns = lambda: 1767323045123456789
    asked, answers, told = [], given.get("gate"), given.get("probe") or {}

    def admit(route, *, provider):
        asked.append([route.to_record(), provider])
        answer = answers.get(provider, answers)
        if "error" in answer:
            raise ValueError(answer["error"])
        return external._hold(answer["hold"]) if "hold" in answer else answer.get("token")

    def probe(**_host):
        if "refused" in told:
            raise fr.TesterUnavailable(told["refused"])
        if "error" in told:
            raise ValueError(told["error"])

    build, launch_claude, launch_codex = fr.build_sandbox, review.launch_functional, codex_tester.launch_codex_functional
    system_dir, inherited = Path(given["system_dir"]), given["inherited_env"]

    def codex_launch(**kwargs):
        with codex.stand_ins(given):
            return launch_codex(system_dir=system_dir, inherited_env=inherited, real_home=Path(given["real_home"]),
                                **kwargs)

    places = {"python": given["python"], "package_parent": Path(given["package_parent"])}
    config = given.get("routes")
    routes = routing.RoutingOptions(
        config=None if config is None else routing.parse_routing_config(json.dumps(config), path="routes"))
    with scenes.roots_of(fr, given["tmp_roots"]), \
            mock.patch.object(fr, "build_sandbox", functools.partial(build, **places)), \
            mock.patch.object(fr, "static_probe", probe), \
            mock.patch.object(review, "launch_functional",
                              functools.partial(launch_claude, system_dir=system_dir, inherited_env=inherited)), \
            mock.patch.object(codex_tester, "launch_codex_functional", codex_launch):
        try:
            ended = job._run_functional(
                repo, **common, work_item=item, usage_gate=None if answers is None else admit,
                preflight_events=given["preflight_events"], controller_settings=given.get("controller_settings"),
                lifecycle_lock=types.SimpleNamespace(path=Path(given["lock"])), config_source=given["config_source"],
                route_options=routes, functional=options(given))
            ended = {"held": external._shown_hold(ended)} if isinstance(ended, job.UsageHold) else {"record": ended}
        except (Exception, KeyboardInterrupt) as exc:  # noqa: BLE001 -- the exception is the result
            ended = external._raised(exc)
    return {"ended": ended, "asked": asked}


# -------------------------------------------------------------------- the scene

def defaults():
    given = external.defaults("report")
    del given["row"], given["gh"]
    return {
        **given, "answer": GATE, "automated": True, "timeout_seconds": 60, "host_rerun": False,
        "pre_state": {**given["pre_state"], "phase": GATE["basis"]["phase"]},
        "tester": {"claude": {"operator_home": "$root/operator", "binary": "$root/cbin/claude"},
                   "codex": {"operator_home": "$root/op/codex", "binary": "$root/p/bin/codex"}},
        "gate": {"token": external.TOKEN}, "probe": {}, "preflight_events": ["branch_bound"],
        "lock": "$root/rt/lifecycle.lock", "config_source": "defaults",
        "controller_settings": {"functional.automated": True}, "admit": "$root/p/bin/codex",
        "python": "$root/py/bin/python3", "package_parent": "$root/opt", "prefixes": ["$root/py", "$root/py"],
        "system_dirs": ["$root/sys/usr", "$root/opt/controller"], "real_home": "$root/op", "system_dir": "$root/etc",
        "tmp_roots": ["/var/tmp"],
        "inherited_env": {"PATH": "/evil", "ANTHROPIC_API_KEY": "evil", "WORKFLOW_CONTROLLER_OWNERSHIP": "$root"}}


def earlier(number, stated):
    """The record of an earlier test."""
    record = {"schema_version": 2, "kind": "functional_test", "job_id": f"old-{number}", "target_repo": "$root/repo",
              "work_item_id": "wi-1", "created_at": f"2026-01-01T00:00:0{number}Z", "status": "FINISHED",
              "functional": {"launched": True, "head": "$head", "checklist_blob": "$blob", "outcome": "recorded",
                             "all_recorded": True}}
    return external.over(record, stated)


def scene_of(root, common, stated):
    """Makes the scene of a run and returns its request, and what is masked."""
    name = stated.get("call", common.get("call", "run"))
    pick = lambda key, usual: stated.get(key, common.get(key, usual))  # noqa: E731
    root.mkdir()

    def fill(value):
        text = json.dumps(shared.made(value)).replace("functional/job1", "functional/@JOB@")  # as c18c-launch has it
        return json.loads(text.replace("@JOB@", common["job"]).replace("$root", str(root)))

    for case, wanted in (("c17d-codex", ("cbin/", "operator/", "etc")), ("c18c-launch", ("",))):
        actions = json.loads((CASES / case / "input/calls.json").read_text("utf-8"))["files"]
        for action in sandboxes.expanded(fill(actions)):
            place = next(action[key] for key in ("write", "link", "dir") if key in action)
            if place.startswith(wanted):
                shared.act(root, action)
    files = {"cbin/run": HELPERS + CLAUDE + pick("claude", PASSED + SAID),
             "fake/run.sh": HELPERS + 'cd "$TMPDIR/../out"\n' + pick("codex", PASSED + 'echo "All flows ran." > "$say"\n'),
             "repo/docs/ACTIVE_MILESTONE.md": pick("checklist", CHECKLIST), "repo/README.md": "hello\n",
             "repo/scripts/workflow_protocol.py": external.WORKFLOW,
             "repo/.gitignore": ".workflow-manager/\nbuild/\n*.pyc\n",
             "repo/docs/ai-workflow/WORKFLOW_STATE.json": external.STATE,
             "rt/usage.json": {**external.USAGE, "reservations": {external.TOKEN: {
                 **external.RESERVATION, "provider": "claude", "role": "functional-tester", "model": "claude-sonnet-5-5"}}},
             **common.get("files", {}), **stated.get("files", {})}
    late = {}
    for path, value in fill(files).items():
        if value is not None:
            kind = {"write": path, **({"text": value} if isinstance(value, str) else {"json": value})}
            (late.__setitem__(path, kind) if path.startswith("rt/") else shared.act(root, kind))
    shared.act(root, {"write": "tools/unshare", "mode": "755", "text":
                      '#!/bin/sh\nwhile :; do case $1 in --*) shift ;; *) break ;; esac; done\nexec "$@"\n'})
    script = "scripts/workflow_protocol.py"
    digest = hashlib.sha256((root / "repo" / script).read_bytes()).hexdigest()
    shared.act(root, {"write": "repo/.workflow-manager/installation.json", "json": {
        "workflow_version": "2.12.0", "managed": {script: {"sha256": digest}}}})
    quiet = "git -c maintenance.auto=false -c gc.auto=0"
    external.shell(root, f"git init -q -b main repo && cd repo && git add -A && {quiet} commit -q -m init"
                         f" && git clone -q --bare . ../origin.git && git -C ../origin.git config receive.autogc false && git remote add origin ../origin.git")
    for more in (common.get("sh"), stated.get("sh")):
        if more is not None:
            external.shell(root, fill(more))
    ask = "git -C repo rev-parse -q --verify HEAD; git -C repo rev-parse -q --verify HEAD:docs/ACTIVE_MILESTONE.md"
    head, blob = (external.shell(root, f"{ask}; true").split() + ["none", "none"])[:2]

    def told(value):
        return json.loads(json.dumps(fill(value)).replace("$head", head).replace("$blob", blob))

    history = [earlier(number, record) for number, record in enumerate(pick("history", []))]
    late |= {f"rt/jobs/{record['job_id']}.json": {"write": f"rt/jobs/{record['job_id']}.json", "json": record}
             for record in history}
    for action in told(late).values():
        shared.act(root, action)
    given = external.over({**defaults(), "job_id": common["job"]}, common.get("given", {}))
    stated_given = stated.get("given", {})
    given = told({**external.over(given, stated_given), **{
        key: stated_given[key] for key in ("gate", "routes", "document") if key in stated_given}})
    given.setdefault("digests", {script: digest})
    flow = {"next-action": [{"result": given["answer"]}], **FLOW}
    for operation, answers in {**common.get("flow", {}), **stated.get("flow", {})}.items():
        first = flow[operation][0]["result"]
        flow[operation] = [{**answer, "result": external.over(first, answer.get("result", {}))}
                           if not answer.keys() & {"error", "raw"} else answer for answer in answers]
    (root / "flow.json").write_text(json.dumps(told(flow)), "utf-8")
    return {"op": "jobfunctional.call", "args": [name, given], "kwargs": {}}, "<NO KEY>"


def looking(stated, job):
    """`stated` with the id of the job in the script that looks at what is left."""
    return {**stated, "look": stated["look"].replace("@JOB@", job)} if "look" in stated else stated


def masked(text):
    text = re.sub(r"workflow-controller-query-\w{8}", "<PRIVATE NAME>", text)
    # The time of a reading, which is not taken from the clock of the case.
    text = re.sub(r'(observed_at": )1[78]\d{8}\.\d+', r"\1<TIME>", text)
    text = re.sub(r"\bwcf-(?:[0-9a-f]{32}|[a-z0-9_]{8})\b", "wcf-<RANDOM>", text)
    for name in base.interpreters():
        text = text.replace(name, "<PYTHON>")
    return text


def main(argv):
    if len(argv) < 3 or argv[1] != "--":
        raise SystemExit(__doc__)
    signal.signal(signal.SIGINT, signal.default_int_handler)
    os.umask(0o022)
    spec = json.loads(Path(argv[0]).read_text("utf-8"))
    root = Path(os.environ["HOME"]).resolve() / "scene"
    os.environ["PATH"] = f"{root}/tools:{os.environ['PATH']}"
    of_scene, known = external.files_of, []
    # The digest in the record of the builds is that of the system's shell, and what Git keeps of a clone has times.
    external.files_of = lambda top: {path: file for path, file in of_scene(top).items()
                                     if not path.startswith("verified-codex-builds.") and "git/" not in path}
    common = looking(spec.get("common", {}), spec["common"]["job"])
    texts = [external.perform(root, common, looking(stated, common["job"]), argv[2:], known, scene_of) for stated in spec["runs"]]
    sys.stdout.buffer.write(masked("\n".join(texts) + "\n").encode("utf-8", "backslashreplace"))
    return 0


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(main, sys.argv[1:])
