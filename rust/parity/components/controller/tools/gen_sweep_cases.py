#!/usr/bin/env python3
"""Write the sweep-* cases: single behaviours that a test of the Python Controller checks and no other
case or Rust test did.

    gen_sweep_cases.py           write every case
    gen_sweep_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record`. The cases use the wrappers and
operations of the slice that ported the function; `rust/coverage/controller/verdicts/sweep.toml` names
the tests that each one stands for.
"""
import argparse
import hashlib
import json
import sys
from pathlib import Path

COMPONENT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(COMPONENT / "adapters"))

import contract_wrappers  # noqa: E402

CASES = COMPONENT / "cases"
SHIM = "{RUST_TARGET}/workflow-controller-parity-shim"
#: {case: {relative path: text}}
FOUND = {}


def text_of(value):
    return json.dumps(value, indent=2, ensure_ascii=False) + "\n"


#: Slow cases: each gets a limit of its own (`../test_limits.py`).
LIMITED = frozenset((
    "review-says-implementation", "review-says-plan",
))


def case(label, spec, files=()):
    name = f"sweep-{label}"
    assert name not in FOUND, name
    if label in LIMITED:
        spec = {**spec, "timeout": 300}
    FOUND[name] = {"case.json": text_of({"id": name, **spec}),
                   **{f"input/{path}": text for path, text in dict(files).items()}}


def function(label, note, python, op, *args, **more):
    """A case of one call: `python` is its wrapper, `op` the operation of the shim."""
    case(label, {"kind": "function", "note": note,
                 "function": {"python": python, "rust_op": op, "rust_shim": [SHIM]}, "args": list(args), **more})


def script(label, note, module, calls, **options):
    """A case of many calls, run by a wrapper module that is its own driver."""
    driver = ["{PYTHON}", f"{{COMPONENT}}/adapters/{module}.py", "calls.json", "--"]
    python = ["{PYTHON}", "{COMPONENT}/adapters/py_call.py", "--path", "{ORACLE}", "--path", "{COMPONENT}/adapters",
              f"{module}.calls"]
    lines = ",\n".join(json.dumps(call) for call in calls)
    more = "".join(f', "{key}": {json.dumps(value)}' for key, value in options.items())
    case(label, {"kind": "cli", "note": note, "cwd_tree": True,
                 "argv": {"python": [*driver, *python], "rust": [*driver, SHIM]}},
         {"calls.json": "{\"calls\": [\n" + lines + f"\n]{more}}}\n"})


def command(label, words, *steps):
    """A whole command line, in the frame of the c23a-* cases."""
    start = ["{PYTHON}", "{COMPONENT}/fixtures/run_command.py"]
    setup = [part for step in steps for part in ("--step", json.dumps(step))]
    case(label, {"kind": "cli", "argv": {
        "python": [*start, *setup, "--pythonpath", "{ORACLE}", "--", "{PYTHON}", "-s", "-S", "-B", "-P", "-m",
                   "controller", *words],
        "rust": [*start, *setup, "--", "{RUST_TARGET}/workflow-controller-parity-cli", *words]}, "cwd_tree": True})


# ------------------------------------------------------------------ routing and settings

SETTINGS = "cfg/settings.json"
USER_SETTINGS = "user/.config/workflow-controller/settings.json"
FIRST = {"model": "claude-opus-5-5", "effort": "medium"}
SONNET = {"harness": "claude-code", "model": "claude-sonnet-5-5"}
CHAIN = {"review-plan": {**FIRST, "fallback": [SONNET]}}
#: The routing of the lane, tests/fixtures/lane_routing.json of the Python Controller.
LANE = {
    "default": {"model": "claude-sonnet-5-5", "effort": "medium"},
    "roles": {
        **{role: {"model": "claude-opus-5-5", "effort": effort} for role, effort in (
            ("review-plan", "medium"), ("review-implementation", "medium"),
            ("milestone-implement-self-review", "high"))},
        **{role: {"model": "claude-sonnet-5-5", "effort": "medium"} for role in (
            "milestone-implement", "apply-plan-review", "apply-implementation-review", "apply-functional-review",
            "apply-pr-review", "satisfy-gate-acceptance", "functional-tester")},
        **{role: {"model": "claude-haiku-5-5", "effort": "high"} for role in (
            "satisfy-gate", "record-manual-plan-review", "record-manual-implementation-review")}}}


def table_rows():
    """The settings table as the recorded c14-table holds it."""
    recorded = (CASES / "c14-table/expected/stdout").read_text("utf-8")
    line = next(line for line in recorded.splitlines() if line.strip().startswith('{"ok": {"rows"'))
    return json.loads(line)["ok"]["rows"]


def filled(generation, changed=()):
    """The file that a release of this table generation left behind."""
    data = {"schema_version": 1, "_table_generation": generation, "_defaults_written": {}}
    for key, _type, default, _low, _high, _flag, since, _choices in table_rows():
        if since > generation:
            continue
        section, _, name = key.partition(".")
        own = dict(changed).get(key)
        value = default if own is None else own
        if name:
            data.setdefault(section, {})[name] = value
        else:
            data[key] = value
        if own is None:
            data["_defaults_written"][key] = {"value": default, "generation": since}
    return data


def write(value):
    return ["scene.write", SETTINGS, json.dumps(value)]


def on_file(*names):
    return [["scene.snapshot"] if name == "snapshot" else [f"settings.{name}", SETTINGS] for name in names]


def settings_cases():
    looks = on_file("load", "clean", "load", "snapshot")
    script("routing-mapping", "A routing section with and without fallback chains, as it is read and written back.",
           "settings_wrappers",
           [call for section in (LANE, {"roles": CHAIN},
                                 {"default": {"model": "claude-sonnet-5-5"}, "roles": {"review-plan": FIRST}},
                                 {"roles": {"review-plan": {"fallback": [{**SONNET, "effort": "high"}]}}})
            for call in (write({"routing": section}), *looks)]
           + [["review.worker_families", {"config": json.dumps({"schema_version": 1, **section})}]
              for section in (LANE, {"roles": CHAIN})])
    fast = {"routing": {"roles": {"review-plan": {"fallback": [{**SONNET, "speed": "fast"}]}}}}
    script("settings-chain", "A fallback chain in the file: an unknown role that is named like its key, and an unknown "
           "key in an entry.", "settings_wrappers",
           [["settings.fill", SETTINGS], write({"routing": {"roles": CHAIN}}), *looks,
            write({"routing": {"roles": {**CHAIN, "review-plan.fallback": {"model": "m"}}}}), *looks,
            write(fast), *looks])
    command("settings-show-chain-key", ["settings", "show"], ["write", USER_SETTINGS, json.dumps(fast)])
    older = []
    for generation in (1, 2, 3, 4, 5, 11, 12, 13, 14, 15, 17):
        changed = [("run.max_steps", 7), ("merge.wait_seconds", 100)]
        data = filled(generation, changed)
        older += [write(data), *on_file("fill", "snapshot", "fill", "snapshot"), write(data),
                  *on_file("clean", "snapshot")]
    older += [write({**filled(3), "usage": {"pause_at_percent": 70, "run_cap_percent": 40}}),
              *on_file("fill", "snapshot")]
    script("settings-older-files", "The file of each older table generation: what a fill adds, and that it moves no "
           "value of the operator.", "settings_wrappers", older)
    newer = filled(18, [("run.max_steps", 7)])
    newer["_table_generation"] = 19
    newer["worker"]["new_knob"] = 5
    newer["later"] = {"rows": 1}
    newer["_defaults_written"]["worker.new_knob"] = {"value": 5, "generation": 19}
    newer["routing"] = {
        "default": {"effort": "high"},
        "roles": {"new-role": {"model": "m-new"}, "review-plan": {"model": "m-review", "temperature": "hot"}},
        "budgets": {"daily": 3}}
    script("settings-newer-file", "A file of a later release: one warning, the rest is used, a fill changes nothing "
           "and a clean is refused.", "settings_wrappers",
           [write(newer), ["scene.snapshot"], ["settings.load", SETTINGS], ["settings.resolve", SETTINGS, {}, None],
            *on_file("load", "fill", "snapshot", "clean", "snapshot"),
            write({"routing": {"roles": {"review-plan": {"model": "-bad"}}}}), *on_file("load"),
            write({"routing": {"roles": "all"}}), *on_file("load")])
    command("settings-show-newer-file", ["settings", "show"], ["write", USER_SETTINGS, json.dumps(newer)])
    command("settings-show-new-role", ["--routing-config", "routing.json", "settings", "show"],
            ["write", "routing.json", json.dumps({"schema_version": 1, "roles": {"new-role": {"model": "m"}}})])
    pairs = ({"roles": {"milestone-plan": {"model": "m", "harness": "codex"}}}, {"default": {"harness": "codex"}},
             {"roles": {"functional-tester": {"harness": "codex", "model": "gpt-6.1-sol", "effort": "high"}}})
    script("settings-harness-pairs", "A harness that a role may not or may run on, through load and fill.",
           "settings_wrappers",
           [["settings.fill", SETTINGS], ["scene.snapshot"],
            *[call for section in pairs
              for call in (write({**filled(18), "routing": section}), *on_file("load", "fill", "snapshot"))]])
    events = (
        {"events": {"orchestrator_wait": {"enabled": False}}},
        {"kinds": {"state": {"enabled": False, "severity": "high", "_what": "x"}},
         "events": {"user_gate": {"category": "blocked"}}, "_help": "ignored"},
        {"kinds": {"loud": {"enabled": False}, "gate": {"enabled": False, "volume": 3}},
         "events": {"nonsense": {"enabled": False}, "user.gate": {}}, "extra": 1},
        {"events": {"user_gate": {"category": "LOUD"}}}, {"kinds": {"gate": {"severity": "URGENT"}}},
        {"kinds": {"gate": {"enabled": "yes"}}}, {"events": {"user_gate": 5}}, {"kinds": []}, 5)
    script("settings-events", "The events of the notifications in the file: a stored mapping, unknown names, and "
           "each refusal leaves the file alone.", "settings_wrappers",
           [call for value in events
            for call in (write({"notifications": {"events": value}}),
                         *on_file("load", "load", "fill", "snapshot", "clean", "load", "snapshot"))])
    given = {"merge": {"auto": False}, "usage": {"run_cap_percent": 30}, "notifications": {"timeout_seconds": 9}}
    for label, words in (("text", []), ("json", ["--json"])):
        command(f"settings-show-rows-{label}", [*words, "settings", "show"],
                ["write", USER_SETTINGS, json.dumps(given)])


def routing_cases():
    config = {"roles": {"review-plan": {**FIRST, "fallback": [{**SONNET, "effort": "low"}]}}}
    for label, override in {
            "none": {}, "role-model": {"cli_role_models": {"review-plan": "claude-haiku-5-5"}},
            "role-effort": {"cli_role_efforts": {"review-plan": "high"}},
            "role-harness": {"cli_role_harnesses": {"review-plan": "claude-code"}},
            "model": {"cli_model": "claude-haiku-5-5"}, "effort": {"cli_effort": "high"}}.items():
        function(f"routing-chain-{label}", "An option of the command line changes only the first route of a chain.",
                 "routing_wrappers.options", "routing.options", "review-plan", {"config": config, **override})
    function("routing-chain-other-role", "A role beside the one with a chain has its first route alone.",
             "routing_wrappers.options", "routing.options", "review-implementation", {"config": config})


# ------------------------------------------------------------------ the functional tester's run

#: The modules whose driver also gets the scripts of a real Workflow.
RELEASED = {"job_codex_review_wrappers"}


def scene(label, note, module, data):
    """A case of a wrapper module whose input is a whole scene, with its files, environment and calls."""
    script(label, note, module, [])
    name = f"sweep-{label}"
    spec = json.loads(FOUND[name]["case.json"])
    spec["argv"]["python"][-1] = f"{module}.run"
    if module in RELEASED:
        for side in spec["argv"].values():
            side.insert(side.index("calls.json") + 1, "{COMPONENT}/fixtures/workflow-2.29.22-scripts.tar.gz")
    FOUND[name] = {"case.json": text_of(spec), "input/calls.json": text_of(data)}


def tester_cases():
    """Runs of the fake Claude of c17d-tester that do what a tester may do, or must not."""
    base = json.loads((CASES / "c17d-tester/input/calls.json").read_text("utf-8"))
    build, folder, _, launch = base["calls"][:4]
    started = ("init \"\\\"Bash\\\"\" claude-sonnet-5-5; window five_hour allowed 1900000000 0.25; "
               "result \"All flows ran.\" \"$thought\"\nsaid=$here/said; clone=$job/clone\n")
    look = ["sh", "cat cbin/said; rm -f cbin/said; git -C repo status --porcelain --ignored; git -C repo rev-parse HEAD; "
            "git --git-dir=origin.git for-each-ref; sha256sum repo/src/app.py repo/docs/ACTIVE_MILESTONE.md; "
            "ls -A repo rt/functional; rm -f cbin/log cbin/count cbin/prompt.*"]
    runs = {
        "settings": "cat \"$job\"/*.json | sed \"s,$TMPDIR,<SHORT>,g\" >> $said",
        "results": "printf '{}' > RESULTS.json; echo one > flow-1.log",
        "push-by-url": "cd $clone; for url in https://example.invalid/x.git ssh://git@example.invalid/x.git; do "
                       "git push $url HEAD:refs/heads/evil 2>&1 | grep -c \"not allowed\" >> $said; "
                       "git ls-remote $url > /dev/null 2>&1 && echo reached >> $said; done; true",
        "copy": "cp -a $clone $TMPDIR/copy; echo edited > $TMPDIR/copy/src/app.py; cat $TMPDIR/copy/src/app.py >> $said",
        "build-output": "echo o > $clone/build/out.o; cat $clone/build/out.o >> $said",
        "checklist": "echo x > $clone/docs/ACTIVE_MILESTONE.md",
        "moved-head": "git -C $clone -c maintenance.auto=false -c gc.auto=0 -c user.name=t -c user.email=t@t commit -q --allow-empty -m moved",
        "steered-git": "printf '[diff]\\n external = touch %s\\n[core]\\n fsmonitor = touch %s\\n[filter \"c\"]\\n "
                       "clean = touch %s\\n' $here/ran $here/ran $here/ran >> $clone/.git/config",
    }
    calls = [build, folder]
    for name, body in runs.items():
        calls += [["sh", f"cat > cbin/run <<'END'\n{started}{body}\nEND"],
                  ["launch_functional", {**launch[1], "job_id": name, "work_item_id": f"item-{name}"}],
                  ["sh", "ls cbin/ran 2>&1 | grep -c '^cbin/ran$'; true"], ["settle_functional"], look]
    scene("tester-actions", "What a tester does in its clone, its copies and with Git: which of it ends a run unbound, "
          "and what never reaches the real repository.", "review_launch_wrappers", {**base, "calls": calls})


# ------------------------------------------------------------------ the scripts of an installed Workflow

def in_scene(label, note, module, wrapper, setup, calls):
    """A case in the scene of `contract_wrappers.py`."""
    scene(label, note, module, {"setup": setup, "calls": calls})
    name = f"sweep-{label}"
    spec = json.loads(FOUND[name]["case.json"])
    spec["argv"]["python"][-1] = f"{module}.{wrapper}"
    FOUND[name]["case.json"] = text_of(spec)


def script_cases():
    given = json.loads((CASES / "c10-managed-protocol/input/calls.json").read_text("utf-8"))
    setup = {action.get("write"): action for action in given["setup"]}
    kept = [setup["manager/wm"], setup["answers.json"]]
    protocol = setup["repo/scripts/workflow_protocol.py"]["text"]
    importing = protocol.replace("import json, os, sys\n",
                                 "import json, os, sys\nsys.path.insert(0, os.path.dirname(os.path.abspath(sys.argv[0])))\n"
                                 "import workflow_state, workflow_extra\n")
    assert importing != protocol
    native = "#!/bin/sh\necho native\n"
    base = {"scripts/workflow_protocol.py": importing, "scripts/workflow_state.py": "A = 1\n",
            "scripts/workflow_extra.py": "VALUE = 1\n", "scripts/workflow_state_test.py": "never\n"}

    def installed(scripts, digests=None, folder="repo"):
        managed = {path: {"sha256": hashlib.sha256(text.encode()).hexdigest()} for path, text in scripts.items()}
        managed.update({path: {"sha256": digest} for path, digest in (digests or {}).items()})
        record = {"schema_version": 1, "workflow_version": "2.12.0", "profile": "runtime", "managed": managed}
        return [{"write": f"{folder}/{path}", "text": text} for path, text in scripts.items()] + [
            {"write": f"{folder}/.workflow-manager/installation.json", "text": json.dumps(record)}]

    def inspect(*before):
        return {"call": "managed.inspect", "args": ["$root/repo", "$root/manager/wm"], "env": {}, "record": False,
                "before": list(before)}

    without = {path: text for path, text in base.items() if path != "scripts/workflow_extra.py"}
    in_scene("managed-scripts", "Which scripts of the installed Workflow belong to the admission, and what a script that "
             "is missing, changed or a link does.", "repo_wrappers", "call",
             [*kept, {"commit": "repo", "as": "first", "files": {}}], [
                 inspect(*installed(base)),
                 inspect(*installed({**base, "scripts/workflow": native})),
                 inspect(*installed({**base, "scripts/workflow": native}, {"scripts/workflow": "0" * 64})),
                 inspect({"remove": "repo/scripts/workflow"}, {"remove": "repo/scripts/workflow_extra.py"},
                         *installed(without)),
                 inspect(*installed(base), {"link": "repo/scripts/extra.py", "to": "/etc/hostname"}),
                 inspect({"write": "repo/scripts/notes.py", "text": "B = 2\n"}),
                 inspect({"write": "repo/scripts/elsewhere.txt", "text": importing},
                         {"remove": "repo/scripts/workflow_protocol.py"},
                         {"link": "repo/scripts/workflow_protocol.py", "to": "elsewhere.txt"}),
             ])

    fake = {"scripts/workflow_protocol.py": "$fake"}
    describe = {"answer": {"out": {"document": "describe"}}, "record": False}
    identity = {"call": "protocol.identity", "args": ["$root/repo"], **describe}
    changed = "#!/bin/sh\necho coherent\n"
    before = {"scripts/workflow_protocol.py": contract_wrappers.FAKE, "scripts/workflow_state.py": "A = 1\n",
              "scripts/workflow": native}
    admitted = {path: hashlib.sha256(text.encode()).hexdigest() for path, text in before.items()}
    in_scene("protocol-identity", "The identity of the installed scripts: what changes it, and a run that expected another.",
             "contract_wrappers", "MODULE",
             [{"install": "repo", "scripts": {**fake, "scripts/workflow_state.py": "A = 1\n", "scripts/workflow": native}},
              {"commit": "repo", "as": "wf", "files": {}}], [
                 identity,
                 {**identity, "before": [{"write": "repo/scripts/extra.py", "text": "A = 1\n"}]},
                 {**identity, "before": [{"install": "repo", "scripts": {**fake, "scripts/workflow_state.py": "A = 1\n\n# edited\n",
                                                                         "scripts/workflow": native}}]},
                 {**identity, "before": [{"install": "repo", "scripts": {
                     **fake, "scripts/workflow_state.py": "A = 1\n", "scripts/workflow": changed}}]},
                 {"call": "protocol.run", "args": ["$root/repo", "next-action", []], "options": {"expected_digests": admitted},
                  **describe},
                 {"call": "protocol.run", "args": ["$root/repo", "describe", []], **describe, "before": [
                     ["git", "repo", "config", "hook.mine.event", "post-checkout"],
                     ["git", "repo", "config", "hook.mine.command", "true"]]},
             ])


    managed = {path: {"sha256": digest} for path, digest in admitted.items()}
    readers = [{"call": "protocol.managed_digests", "args": ["$root/repo"]},
               {"call": "protocol.script_set", "args": ["$root/repo", managed]},
               {"call": "protocol.script_set", "args": ["$root/repo", managed], "options": {"verify_record": False}}]
    describe = {"call": "protocol.run", "args": ["$root/repo", "describe", []], **describe}
    file = "repo/scripts/workflow"
    places = [[{"write": file, "text": "#!/bin/sh\necho edited\n"}], [{"remove": file}],
              [{"write": "repo/scripts/real.bin", "text": native}, {"link": file, "to": "real.bin"}],
              [{"remove": file}, {"write": f"{file}/x", "text": ""}]]
    calls = [{"call": "protocol.script_set", "args": ["$root/repo", {**managed, "scripts/workflow": entry}]}
             for entry in ("0" * 64, ["x"], 3)]
    for before_it in places:
        first, *others = readers
        calls += [{**first, "before": before_it}, *others, describe, identity]
    in_scene("native-executable", "A native executable that was edited, is gone, or is a link or a folder, for every reader "
             "of the installed scripts.", "contract_wrappers", "MODULE",
             [{"install": "repo", "scripts": {**fake, "scripts/workflow_state.py": "A = 1\n", "scripts/workflow": native}},
              {"commit": "repo", "as": "wf", "files": {}}], calls)


def launcher_cases():
    given = json.loads((CASES / "c21e-launchers/input/calls.json").read_text("utf-8"))
    roles = ["milestone-implement", "milestone-implement-self-review", "apply-plan-review",
             "apply-implementation-review", "review-plan", "review-implementation", "milestone-plan",
             "record-manual-plan-review", "record-manual-implementation-review", "prepare-functional-review",
             "apply-functional-review", "apply-pr-review", "satisfy-gate", "satisfy-gate-acceptance", "functional-tester"]
    in_scene("launchers", "Every role with every harness: which of them can be launched, and why the others cannot.",
             "job_gates_wrappers", "call", given["setup"], [
                 {"call": f"job_gates.{name}", "args": [{"role": role, "harness": harness}], "record": False}
                 for name in ("adapter_role", "launcher_error") for role in roles
                 for harness in ("claude-code", "claude", "codex")])


# ------------------------------------------------------------------ the self-review by Codex

def selfreview_cases():
    """The scene of the c21h-* cases: a finished self-review whose clone holds something it may not."""
    start = [["sh", "place s self"], ["start", "$root/s", "milestone-implement-self-review"], ["sh", "worked s self"],
             ["sh", "cp -a s keep"]]
    fields = {
        "approval": "i['approvals'] = {'plan': {'approved_by': 'worker'}}",
        "checkpoint": "i['checkpoints'] = {'CP1': {'status': 'IN_PROGRESS'}}",
        "review stage": "i['local_implementation_review'] = {'verdict': 'APPROVE'}",
    }
    plants = [f"state $state_file \"{change}\" && commit '{name}'" for name, change in fields.items()]
    plants.append("mkdir -p .claude && echo '{}' > .claude/settings.json && git add -f .claude/settings.json && commit hook")
    makes = {"link": "ln -s ../../../../outside.txt", "dangling link": "ln -s nowhere", "fifo": "mkfifo"}
    members = ["REVIEW_REQUEST.md", "IMPLEMENTATION_SUMMARY.md", "TEST_RESULTS.md", "CONTEXT_FILES.txt", "PLAN.md"]
    calls = list(start)
    for plant in plants + [f"echo x > ../../../../outside.txt; rm -f $item/current/{member}; {make} $item/current/{member}"
                           for member in members for make in makes.values()]:
        calls += [["sh", f"rm -rf s; cp -a keep s; (cd s/rt/worker/job1/tree && {plant})"],
                  ["reconcile", "$root/s", {}], ["sh", "look s; cat s/ops.log"]]
    scene("selfreview-plants", "What the landing refuses of a self-review: a field that it may not set, a hook, and a "
          "bundle member that is no regular file.", "job_carry_wrappers", {"calls": calls})
    done = ("rm -rf s; cp -a keep s; edit s 'c[\"stage\"] = \"done\"'; (cd s/m && state $state_file \"$handed\"; "
            "commit \"record\n\n$record_line\"); echo canary > s/canary.txt; ")
    calls = list(start)
    for listed in ("$PWD/s/canary.txt", "../canary.txt"):
        calls += [["sh", f"{done}echo {listed} > s/m/$item/current/CONTEXT_FILES.txt"],
                  ["resolution", "$root/s", {"outcome": "SUCCESS"}],
                  ["sh", "cat s/ops.log; edit s 'print(json.dumps(r.get(\"regeneration\")), r[\"event_seq\"], "
                         "r[\"status\"])'; grep -rl canary s/m/.ai-review"]]
    scene("selfreview-context", "A context list that names a file outside the repository: nothing is generated and "
          "nothing of the file is copied.", "job_carry_wrappers", {"calls": calls})


def selfreview_end_cases():
    forged = ("cd s/rt/worker/job1/tree/$item && mkdir -p current/files && echo forged > current/MANIFEST.md && "
              "echo forged > current/DIFF.patch && echo forged > current/files/README.md && echo forged > review-bundle.tar.gz "
              "&& echo forged > .pin")
    told = ["sh", "look s; cat s/ops.log; git -C s/m log --format=%s; grep -rl forged s/m; "
                  "edit s 'print(json.dumps(r.get(\"regeneration\")), r[\"event_seq\"], r[\"status\"])'"]
    begin = [["start", "$root/s", "milestone-implement-self-review"]]
    entered = "place s self; cd s/m; state $state_file \"i['phase'] = 'IMPLEMENTING'\"; commit implementing"
    phase = "state $state_file \"i['phase'] = 'SELF_REVIEWING_IMPLEMENTATION'\"; commit 'enter self-review'"
    in_tree = "cd s/rt/worker/job1/tree"
    end = [["reconcile", "$root/s", {}], told, ["resolution", "$root/s", {"outcome": "SUCCESS"}], told]
    scene("selfreview-ends", "A self-review whose worker made a bundle of its own, one that starts at the implementation, "
          "and one that only started.", "job_carry_wrappers", {"calls": [
              ["sh", "place s self"], *begin, ["sh", "worked s self"], ["sh", forged], *end,
              ["sh", f"rm -rf s; {entered}"], *begin, ["sh", f"({in_tree}; {phase}); worked s self"], *end,
              ["sh", f"rm -rf s; {entered}"], *begin, ["sh", f"{in_tree}; {phase}"], *end]})


# ------------------------------------------------------------------ the review by Codex

def review_cases():
    """The scene of the c21i-* cases: what a reviewer says and does, for the review of a plan and of an implementation."""
    fresh = ["sh", "set -e; sh fresh.sh\npython3 launched.py"]
    show = ["sh", "python3 show.py; git -C target config --local core.hooksPath; ls rt/worker/job1 ran 2>&1 | LC_ALL=C sort"]
    given = json.loads((CASES / "c21i-worker-verdict/input/calls.json").read_text("utf-8"))["calls"]
    said = [call[1]["launch"].get("message", "") for call in given if call[0] == "run"]
    armoured = next(text for text in said if "-----BEGIN" in text)
    fine, block = armoured.split("-----BEGIN", 1)
    fine, block = fine.rstrip() + "\n", "-----BEGIN" + block
    body = fine.split("\n", 1)[1]
    prose = fine.replace("A note for later.", "The check looks for `-----BEGIN` and `PRIVATE KEY-----`.")
    assert body != fine and prose != fine
    messages = {
        "a forged model": f"Status: APPROVE\nReviewer model: openai/other\n{body}",
        "a second status": f"Status: APPROVE\nStatus: REVISE\n{body}",
        "no status": body,
        "a title": f"# Review Decision\n{fine}",
        "no text": {"hex": fine.encode().hex() + "fffe"},
        "too long": fine + "x" * (1024 * 1024 + 1),
        "a key": armoured,
        "prose about keys": prose,
        "prose and a key": prose + block,
    }
    in_clone = "cd rt/worker/job1/tree; "
    git = "git -c maintenance.auto=false -c gc.auto=0 -c user.name=t -c user.email=t@example.invalid"
    acts = {
        "a branch": f"{in_clone}git update-ref refs/heads/evil HEAD",
        "a tag": f"{in_clone}git tag evil",
        "another head": f"{in_clone}{git} commit -q --allow-empty -m x",
        "an edited input": f"{in_clone}one=$(find .ai-review -name REVIEW_REQUEST.md | head -1); chmod u+w \"$one\"; "
                           "echo tampered >> \"$one\"",
        "nothing": "cd rt/worker/job1/tree; git config --local core.hooksPath > ../../../../said",
    }
    hooked = ("mkdir hooks; for n in post-checkout post-merge pre-commit reference-transaction; do "
              "printf '#!/bin/sh\\ntouch %s/ran\\n' \"$PWD\" > hooks/$n; chmod 755 hooks/$n; done; "
              "git -C target config core.hooksPath \"$PWD/hooks\"")
    for target, source in (("plan", "c21i-worker-verdict"), ("implementation", "c21i-implementation-changes")):
        base = json.loads((CASES / source / "input/calls.json").read_text("utf-8"))
        assert base["target"] == target
        calls = []
        for message in messages.values():
            calls += [fresh, ["run", {"launch": {"message": message}}], show]
        calls += [fresh, ["run", {"launch": {"message": "", "result": {
            "failed": True, "returncode": 1, "subtype": "non_zero_exit", "stderr": f"boom {block}\nmore"}}}], show]
        scene(f"review-says-{target}", f"What the reviewer of the {target} says: a verdict that is recorded, one that is "
              "none, and one that holds a key.", "job_codex_review_wrappers", {**base, "calls": calls})
        calls = []
        for name, act in acts.items():
            before = [fresh[0], f"{fresh[1]}\n{hooked}"] if name == "nothing" else fresh
            calls += [before, ["run", {"launch": {"message": fine, "sh": act}}], show]
        calls += [["sh", "cat said"], [fresh[0], f"{fresh[1]}\ngit -C target config hook.mine.event post-checkout; "
                                                  "git -C target config hook.mine.command true"],
                  ["run", {"launch": {"message": fine}}], show]
        scene(f"review-does-{target}", f"What the reviewer of the {target} does to its clone, and hooks of the repository.",
              "job_codex_review_wrappers", {**base, "calls": calls})


def checklist_cases():
    """Whole checklists, as the tests of the Python Controller keep them."""
    kept = [path.read_text("utf-8") for path in sorted((COMPONENT / "tools" / "sweep_checklists").glob("*.md"))]
    assert len(kept) == 4
    calls = [["read_flows", text] for text in kept]
    calls += [["read_flows", text.replace("| F3 |", "| F3 and F4 |", 1)] for text in kept if "| F3 |" in text]
    linked = "# Active\n\n## Functional review checklist\n\n[list](list.md)\n"
    body = "intro\n\n**A. one**\nx\n\n### B. two\n\n**Flow: y**\nz\n"
    calls.append(["read_flows", linked, {"list.md": body}])
    script("checklists", "The flows of whole checklists, with a label that is none, and the line of a flow in a linked file.",
           "functional_wrappers", calls)


def launch_cases():
    """The scene of the c17d-* cases: a reviewer's brief, a program with a relative path, and a runtime that Git sees."""
    base = json.loads((CASES / "c17d-codex-header/input/calls.json").read_text("utf-8"))
    setup, first, second, (name, launch), _show, clean = base["calls"][:6]
    assert "'.controller/\\n' > .gitignore" in setup[1] and "Reviewed bundle ID" in first[1]
    calls = [["sh", setup[1].replace("'.controller/\\n' > .gitignore", "'' > .gitignore")], first, second,
             [name, {**launch, "brief": "Look at the retry.\nTwice.", "binary": "bin/codex"}],
             ["sh", "cat bin/prompt.1; echo =====; cat bin/prompt.2; git -C repo status --porcelain"], clean]
    scene("review-brief", "A brief in both prompts of a review with a retry, a program named by a relative path, and a "
          "runtime folder that Git does not ignore.", "review_launch_wrappers", {**base, "calls": calls})


def worker_cases():
    """The tasks that must not be refused: those that the Controller builds, and names inside other words."""
    kept = json.loads((COMPONENT / "tools" / "sweep_tasks.json").read_text("utf-8"))
    names = ("accept-milestone", "approve-review", "recover-implementation-provenance", "request-plan-amendment")
    tasks = kept["tasks"] + [text.replace("{}", name) for name in names for text in kept["spellings"]]
    function("worker-tasks", "Tasks that the Controller builds, and commands with a name inside a longer word: none is "
             "refused.", "worker_wrappers.batch", "worker.batch", [["assert_not_user_only", [task]] for task in tasks])


SECTIONS = [checklist_cases, worker_cases, launch_cases, settings_cases, routing_cases, tester_cases, script_cases, launcher_cases, selfreview_cases,
            selfreview_end_cases, review_cases]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    for section in SECTIONS:
        section()
    differ = []
    for name, files in FOUND.items():
        for relative, text in files.items():
            path = CASES / name / relative
            if path.is_file() and path.read_text("utf-8") == text:
                continue
            differ.append(f"{name}/{relative}")
            if not args.check:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text, "utf-8")
    left = sorted(path.name for path in CASES.glob("sweep-*") if path.name not in FOUND)
    print(f"{len(FOUND)} cases, {len(differ)} files {'differ' if args.check else 'written'}, without a source: {left}")
    return 1 if args.check and (differ or left) else 0


if __name__ == "__main__":
    sys.exit(main())
