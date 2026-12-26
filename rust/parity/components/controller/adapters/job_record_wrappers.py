#!/usr/bin/env python3
"""The cases of the job records of `job` (`c21b-*`).

1. `call(NAME, GIVEN)` is the Python side of the Rust op `jobrecord.call`; GIVEN is one object:
    validate      records, root, generation: "valid" or the fields of the `Validity` of each
    kinds         records: what each one is taken for, and its names in messages
    commands      root, runtime_root, job_id, file, generation, records
    scan          runtime_root: [path, kind of the entry, record] for each job file
    rewrite       runtime_root, root, generation: every job file, read, checked, and written again
    persist       runtime_root, job_id, record, events [{event, details}]
    event_facts   records: what the next event would take from each
    worker_state  record, changes [{state, details, changed}]
    blocks        decision and the rest of a record's first fields
    worker        results [{returncode, event, diagnosis, owned}]
    no_launch, branch_gate    with "run" also the record of the run around it
    run           run, steps: see `_run`
    streams, handoff, announce
   The clock starts at the same second in every call and goes on by one second per reading. The new
   ids are those that GIVEN names.

2. `job_record_wrappers.py SCENE -- COMMAND [ARG ...]` runs a scene of `contract_wrappers.py`, and
   after each call it prints what the call wrote to stderr and each file below `<ROOT>/runtime` that
   is new or changed, with its mode. The fields of `controller_process` are shown by their types,
   and the pid as `<PID>` when it is that of the side.

   SCENE also has "bases", records by name. In a call and in the TEXT of a file:
    {"base": NAME, "set": {KEY: VALUE}, "drop": [KEY]}    the record, changed
    {"nest": N}                                           N lists, one in the other
   More actions: {"json": PATH, "value": VALUE} and {"fifo": PATH}.
"""
import difflib
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import types
from pathlib import Path

import contract_wrappers as base

TOKEN = "0123456789abcdef"


# ------------------------------------------------------------------ the wrapper

def _shown(value):
    """Text as the Rust side has it: a byte that is not UTF-8 as its escape."""
    return str(value).encode("utf-8", "backslashreplace").decode("utf-8")


def _told(record):
    """A record that Rust cannot hold, in a form that a frame can: a lone surrogate as its escape, and
    more than 1000 levels as a text."""
    levels, items = 0, [record]
    while items:
        inner = [item.values() if isinstance(item, dict) else item for item in items if isinstance(item, (dict, list))]
        levels, items = levels + bool(inner), [item for group in inner for item in group]
    if levels > 1000:
        return f"a record of {levels} levels"

    def shown(value):
        if isinstance(value, list):
            return [shown(item) for item in value]
        if isinstance(value, dict):
            return {_shown(key): shown(item) for key, item in value.items()}
        return _shown(value) if isinstance(value, str) else value
    return shown(record)


def _each(items, function):
    out = []
    for item in items:
        try:
            out.append(function(item))
        except Exception as exc:  # noqa: BLE001 -- the exception is the result
            out.append(_raised(exc))
    return out


def _raised(exc):
    return {"raised": f"{type(exc).__name__}: {exc}"}


def _validity(found):
    from controller import job

    if found == job.VALID:
        return "valid"
    if found.code != "StaleJobRecordError" or found.valid:
        raise ValueError(found)
    return {"terminal": found.terminal, "case": found.case, "reason": found.reason, "message": found.message,
            "evidence": found.evidence}


def _patched(ids):
    """The clock, the ids and the temporary names as the Rust op has them."""
    import datetime
    import secrets
    import time

    from controller import job

    start, readings = datetime.datetime(2026, 1, 2, 3, 4, 5), iter(range(10 ** 6))
    job._now = lambda: (start + datetime.timedelta(seconds=next(readings))).strftime("%Y-%m-%dT%H:%M:%SZ")
    job._new_job_id = lambda left=iter(ids): next(left)
    secrets.token_hex = lambda size: TOKEN
    time.time_ns = lambda: 1767323045123456789


def _identity(stated):
    from controller import identity

    return identity.ControllerIdentity(
        generation=stated.get("generation"), source_root=Path("/source"), origin_source_root=None,
        source_kind="snapshot", source_commit=stated.get("source_commit"), tree_digest=stated.get("tree_digest"),
        generation_source=None, pinned_at="2026-01-01T00:00:00Z", runtime_kind=stated["runtime_kind"],
        version=stated["version"], build=None, runtime_reason=None)


def _repo(given):
    return types.SimpleNamespace(root=Path(given["root"]), workflow_version=given.get("workflow_version"),
                                 target_protocol={"major": 1, "version": "1.0", "release": "2.12.0"})


def _decision(stated):
    from controller import decision

    known = dict(stated)
    if known.get("observed_phase") is None:
        known["observed_phase"] = decision.NO_PHASE
    if known.get("action") is not None:
        known["action"] = decision.Action(**known["action"])
    if known.get("gate") is not None:
        known["gate"] = decision.HumanGate(**known["gate"])
    if known.get("protocol") is not None:
        info = {"arguments": {}, "phase": None, "route": None, "alternatives": (), **known["protocol"]}
        known["protocol"] = decision.ProtocolInfo(**info)
    return decision.Decision(**known)


def call(name, given):
    from controller import job

    run = given.get("run") or {}
    _patched([value for value in (run.get("run_id"), given.get("job_id")) if value is not None])
    runtime = Path(given["runtime_root"]) if "runtime_root" in given else None
    if name in ("validate", "commands", "rewrite"):
        repo, identity = _repo(given), types.SimpleNamespace(generation=given.get("generation"))

        def validate(record):
            return job.validate_record(record, managed_repo=repo, identity=identity)
    if name == "validate":
        return _each(given["records"], lambda record: _validity(validate(record)))
    if name == "kinds":
        return [_kinds(record) for record in given["records"]]
    if name == "commands":
        root, file = Path(given["root"]), Path(given["file"])

        def clearing(record):
            newer = job._newer_generation(record, identity)
            clears = None if newer is None else job._newer_generation_clearing(newer, root)
            found = validate(record)
            sentence = None if found.valid else job._invalid_record_clearing_command(
                record, found, given["job_id"], root)
            return [newer, clears, sentence]
        return {
            "resume": job._resume_command(root), "resume_runtime": job._resume_command(root, runtime),
            "follow": job.follow_command(runtime, root), "abandon": job._abandon_command(given["job_id"], root),
            "acknowledge": job._abandon_command(given["job_id"], root, acknowledge=True),
            "remove": job._manual_removal(file), "unreadable": job._unreadable_clearing(file),
            "clearing": _each(given["records"], clearing)}
    if name == "scan":
        return [[_shown(path), job._job_entry_kind(path), _told(job._read_job_record(path))]
                for path in job._job_file_paths(runtime)]
    if name == "rewrite":
        shown = []
        for path in job._job_file_paths(runtime):
            record = job._read_job_record(path)
            if record is None:
                shown.append([_shown(path.stem), None])
                continue
            found, = _each([record], lambda record: _validity(validate(record)))
            record = job._persist(runtime, path.stem, record, event="reconciled",
                                  details=job._reconciled_details(record))
            shown.append([_shown(path.stem), found, _kinds(record)])
        return shown
    if name == "persist":
        record, shown = given["record"], []
        for event in given["events"]:
            try:
                record = job._persist(runtime, given["job_id"], record, event=event["event"],
                                      details=event.get("details"))
                shown.append(None)
            except Exception as exc:  # noqa: BLE001 -- the exception is the result
                shown.append(_raised(exc))
            shown.append(record)
        return shown
    if name == "event_facts":
        return [{"seq": job._event_seq(record), "reconciled": job._reconciled_details(record),
                 "final": job._final_event(record["status"]) if isinstance(record.get("status"), str) else None}
                for record in given["records"]]
    if name == "worker_state":
        record, shown = given["record"], []
        for change in given["changes"]:
            state, details = change["state"], change["details"]
            record = job._with_worker_state(record, state, details)
            shown.append({"record": record, "event": job._worker_state_event(state),
                          "details": job._worker_state_event_details(
                              record, details, state_changed=change.get("changed", False))})
        return shown
    if name == "blocks":
        decision = _decision(given["decision"])
        binding = given.get("binding")
        return {
            "identity": job._identity_block(_repo(given), _identity(given["identity"]), given.get("work_item_id"),
                                            decision.observed_phase, given["job_id"]),
            "selected_action": job._selected_action_dict(decision),
            "gate": None if decision.gate is None else job._human_gate_dict(decision.gate),
            "protocol_gate": job._protocol_gate_block(decision),
            "protocol": None if decision.protocol is None else job._protocol_block(decision),
            "task": None if decision.action is None else job.worker_task(decision.action),
            "branch_binding": None if binding is None else job._branch_binding_block(binding, given.get("tip"))}
    if name == "worker":
        return _each(given["results"], _worker)
    if name == "streams":
        return job._create_worker_streams(runtime, given["job_id"])
    if name == "handoff":
        return {"pending": job._pending_handoff(runtime)}
    if name == "announce":
        return job._announce_group_drain(given["pid"], given["pids"])
    if name in ("no_launch", "branch_gate", "run"):
        return _within_run(name, given, runtime)
    raise ValueError(name)


def _kinds(record):
    from controller import job

    display, = _each([record], job._review_display)
    label, = _each([record], job._group_label)
    return {"review": job.is_review_record(record), "functional": job.is_functional_record(record),
            "worker": job._is_codex_worker_record(record), "owned": job._is_codex_owned_record(record),
            "carry": job._is_codex_carry_record(record), "codex_review": job._is_codex_review_record(record),
            "display": display, "label": label}


def _worker(stated):
    from controller import job, worker

    fields = worker._extract_fields(stated.get("event"))
    result = worker.WorkerResult(
        outcome="SUCCESS", returncode=stated.get("returncode"), **fields, stdout="", stderr="", raw_json=None,
        stream_diagnosis=stated.get("diagnosis"), owned_processes_seen=stated.get("owned"))
    return job._worker_dict(result, stdout_path="out.log", stderr_path="err.log")


def _within_run(name, given, runtime):
    from controller import job, milestone_branch, target_state

    identity, repo, stated = _identity(given["identity"]), _repo(given), given.get("run")
    run = None
    if stated is not None:
        run = job.open_run(runtime, command=stated["command"], target_repo=given["root"],
                           max_steps=stated.get("max_steps"), ident=identity)
    run_id = None if run is None else run.run_id
    if name == "run":
        return _run(run, given["steps"])
    if name == "branch_gate":
        gate = milestone_branch.Gate(**{**given["gate"], "exits": tuple(given["gate"]["exits"])})
        return job._branch_gate_record(runtime, repo, identity, target_state.read(repo), gate, run_id=run_id)
    decision = _decision(given["decision"])
    pre_state = {**given["pre_state"], "phase": decision.observed_phase}
    return job._no_launch_record(
        runtime, repo, identity, given.get("work_item_id"), decision.observed_phase, pre_state, decision,
        status=given["status"], run_id=run_id, extra=given.get("extra"))


def _run(run, steps):
    """`job_started`, `job_ended`, `event`, `close` and `interrupt` with their arguments, and
    `["block", PATH]`, which puts a folder at PATH so that writes fail."""
    from controller import job

    for step, *args in steps:
        if step == "job_started":
            job._run_job_started(run.run_id, *args)
        elif step == "job_ended":
            job._run_job_ended(run.run_id, *args)
        elif step == "event":
            run.event(args[0], **(args[1] if len(args) > 1 else {}))
        elif step == "block":
            Path(args[0]).unlink(missing_ok=True)
            os.makedirs(args[0])
        else:
            getattr(run, step)(*args)
    return run.run_id


# -------------------------------------------------------------------- the scene

def _expanded(value, bases):
    if isinstance(value, list):
        return [_expanded(item, bases) for item in value]
    if not isinstance(value, dict):
        return value
    if "base" in value and value.keys() <= {"base", "set", "drop"}:
        record = {**bases[value["base"]], **_expanded(value.get("set", {}), bases)}
        return {key: item for key, item in record.items() if key not in value.get("drop", [])}
    if value.keys() == {"nest"}:
        return "[" * value["nest"] + "]" * value["nest"]
    if value.keys() == {"repeat", "times"}:
        return value["repeat"] * value["times"]
    return {key: _expanded(item, bases) for key, item in value.items()}


def _act(act, bases):
    def run(scene, action):
        if isinstance(action, dict):
            action = _expanded(action, bases)
            if "json" in action:
                text = json.dumps(scene.fill(action["value"]), indent=2, sort_keys=True) + "\n"
                action = {"write": action["json"], "text": text}
            elif "fifo" in action:
                return os.mkfifo(scene.path(action["fifo"]))
            elif isinstance(action.get("text"), list):
                action = {**action, "text": "".join(action["text"])}
        return act(scene, action)
    return run


def _masked(text, pid):
    """A run's record without what identifies this process. The text itself must be canonical."""
    record = json.loads(text)
    if text != json.dumps(record, indent=2, sort_keys=True) + "\n":
        return "NOT CANONICAL " + text
    process = record["controller_process"]
    if process is not None:
        record["controller_process"] = {
            key: "<PID>" if key == "pid" and item == pid else "of this process" for key, item in process.items()}
    return json.dumps(record, indent=2, sort_keys=True) + "\n"


def _entries(top):
    found = {}
    for path in sorted(top.rglob("*")) if top.is_dir() else []:
        mode = path.lstat().st_mode
        name = os.fsencode(path.relative_to(top)).decode("utf-8", "backslashreplace")
        if stat.S_ISREG(mode):
            readable = mode & 0o400
            found[name] = (f"{stat.S_IMODE(mode):o}", path.read_bytes() if readable else None)
        elif not stat.S_ISDIR(mode):
            found[name] = (f"{stat.S_IFMT(mode):o}", None)
        elif path.suffix:  # a folder in the place of a file
            found[name] = ("folder", None)
    return found


def _perform(bases):
    before = {}

    def run(scene, spec, command, out):
        nonlocal before
        for action in spec.get("before", []):
            base.act(scene, action)
        top = scene.root / "runtime"
        before = _entries(top)
        _, name = spec["call"].split(".")
        args = scene.fill(_expanded(spec["args"], bases))
        env = {**os.environ, "PYTHONPYCACHEPREFIX": str(scene.root / "bin-cache"), "TMPDIR": str(scene.root / "tmp")}
        env.pop("PYTHONDONTWRITEBYTECODE", None)
        request = {"op": spec["call"].split(".")[0] + ".call", "args": [name, args], "kwargs": spec.get("options", {})}
        side = subprocess.Popen(command, cwd=scene.root, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE)
        answer, errors = side.communicate(json.dumps(request).encode("utf-8"), timeout=110)
        errors = errors.decode("utf-8", "replace")
        if side.returncode:
            sys.stderr.write(errors)
            raise SystemExit(f"{spec['call']}: the side exited {side.returncode}")
        out.append(f"== {spec['call']}{': ' + spec['note'] if 'note' in spec else ''}")
        tag, _, payload = answer.partition(b"\n")
        shown = json.loads(payload) if tag == b"#json" else None
        if isinstance(shown, list):
            out.append("#json, a list")
            out += [f"   {json.dumps(item, ensure_ascii=False)}" for item in shown]
        else:
            out.append(f"{tag.decode()} {base.gitops.readable(payload)}")
        out += [f"   stderr {line}" for line in errors.splitlines()]
        after = _entries(top)
        for path in sorted(before.keys() - after.keys()):
            out.append(f"   gone {path}")
        for path, (mode, data) in after.items():
            if before.get(path) == (mode, data):
                continue
            out.append(f"   {mode} {path}")
            if data is not None:
                text = data.decode("utf-8", "backslashreplace")
                if re.fullmatch(r"runs/[^/]*\.json", path):
                    text = _masked(text, side.pid)
                lines, old = text.splitlines(), before.get(path, (None, None))[1]
                if old is not None:
                    old = old.decode("utf-8", "backslashreplace").splitlines()
                    lines = [line for line in difflib.unified_diff(old, lines, n=0, lineterm="")][2:]
                out += [f"      {line}" for line in lines]
                if text and not text.endswith("\n"):
                    out.append("      (no end of line)")
        if spec.get("clean", True):
            shutil.rmtree(top, ignore_errors=True)
    return run


def main(argv):
    stated = json.loads(Path(argv[0]).read_text("utf-8")).get("bases", {}) if argv else {}
    base.act = _act(base.act, stated)
    base.perform = _perform(stated)
    try:
        return base.main(argv)
    except SystemExit as stop:
        if isinstance(stop.code, str):
            sys.stderr.write(f"SETUP-FAILED: {stop.code}\n")
            return base.gitops.FAILED
        raise


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(main, sys.argv[1:])
