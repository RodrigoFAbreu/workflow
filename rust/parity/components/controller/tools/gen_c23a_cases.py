#!/usr/bin/env python3
"""Write the c23a-* cases: the parser and the frame of the command line, `--version`, `settings`,
`notifications`, `telemetry`, `verify-claude` and `verify-codex`, each as a whole command.

    gen_c23a_cases.py           write every case.json
    gen_c23a_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record`. Each case is a command line
run through `fixtures/run_command.py`: `python -m controller` of the wheel, and
`workflow-controller-parity-cli`, which is the program built as the same release.
"""
import argparse
import hashlib
import json
import sys
from pathlib import Path

COMPONENT = Path(__file__).resolve().parent.parent
CASES = COMPONENT / "cases"
START = ["{PYTHON}", "{COMPONENT}/fixtures/run_command.py"]
PYTHON = ["{PYTHON}", "-s", "-S", "-B", "-P", "-m", "controller"]
RUST = ["{RUST_TARGET}/workflow-controller-parity-cli"]
SELF_COPY = "DIV-CONTROLLER-SELF-COPY"
FOUND = {}

COMMANDS = ["inspect", "explain", "step", "run", "resume", "status", "milestone-binding", "follow", "settings",
            "telemetry", "verify-claude", "verify-codex", "notifications", "usage"]


def case(label, command, setup=(), defect=None, then=()):
    name = f"c23a-{label}"
    assert name not in FOUND, name

    def side(program, extra=()):
        more = [part for words in then for part in ("--then", json.dumps(words))]
        more += ["--program", str(len(program))] if then else []
        return [*START, *setup, *more, *extra, "--", *program, *command]

    spec = {"id": name, "kind": "cli",
            "argv": {"python": side(PYTHON, ["--pythonpath", "{ORACLE}"]), "rust": side(RUST)}, "cwd_tree": True}
    if defect:
        spec["defect"] = defect
    FOUND[name] = spec


def step(*parts):
    return ["--step", json.dumps(list(parts))]


def env(**values):
    return [part for name, value in values.items() for part in ("--env", f"{name}={value}")]


def given(value):
    """A settings file at its default place."""
    text = value if isinstance(value, str) else json.dumps(value)
    return step("write", "user/.config/workflow-controller/settings.json", text)


# ------------------------------------------------------------------- the parser

def parser_cases():
    helps = {"top": [], **{name: [name] for name in COMMANDS},
             **{f"settings-{name}": ["settings", name] for name in ("show", "path", "clean")}}
    for label, command in helps.items():
        for columns in ("40", "80", "200"):
            case(f"help-{label}-{columns}", [*command, "--help"], env(COLUMNS=columns))
    roles = ["--role-model", "milestone-plan=x"]
    usage = {
        "nothing": [], "empty-word": [""], "unknown-command": ["stat"], "command-case": ["Status"],
        "unknown-option": ["--bogus", "status"], "unknown-option-after": ["status", "--bogus"],
        "extra-word": ["status", "more"], "extra-words": ["inspect", "a", "b", "c"],
        "option-without-value": ["--runtime-dir"], "option-eats-command": ["--work-item", "status"],
        "flag-with-value": ["--json=1", "status"], "global-after-command": ["status", "--json"],
        "global-after-repo": ["inspect", "x", "--runtime-dir", "y"],
        "ambiguous": ["--role", "x", "status"], "ambiguous-se": ["--r", "x", "status"],
        "ambiguous-run": ["run", "x", "--review-l", "3", "--review", "4"],
        "nonutf8-command": ["b:\\xff"], "nonutf8-extra": ["status", "b:t\\xff"],
        "nonutf8-choice": ["telemetry", "--by", "b:\\xe9"],
        "double-dash": ["--", "bogus"], "double-dash-extra": ["settings", "path", "--", "x"],
        "timeout-zero": ["--timeout", "0", "status"], "timeout-negative": ["--timeout=-3", "status"],
        "timeout-word": ["--timeout", "soon", "status"], "timeout-empty": ["--timeout", "", "status"],
        "timeout-float": ["--timeout", "1.5", "status"], "timeout-quote": ["--timeout", "it's", "status"],
        "timeout-dash": ["--timeout", "-3", "status"], "timeout-huge": ["--timeout", "9" * 4301, "status"],
        "model-empty": ["--model", "", "status"], "model-dash": ["--model=-x", "status"],
        "effort-dash": ["--effort=--high", "status"],
        "role-no-equals": ["--role-model", "planner", "status"], "role-unknown": ["--role-model", "cook=x", "status"],
        "role-empty-value": ["--role-effort", "milestone-plan=", "status"],
        "role-harness-unknown": ["--role-harness", "milestone-plan=abacus", "status"],
        "role-harness-refused": ["--role-harness", "milestone-plan=codex", "status"],
        "no-repo-inspect": ["inspect"], "no-repo-explain": ["explain"], "no-repo-step": ["step"],
        "no-repo-run": ["run"], "no-repo-resume": ["resume"], "no-repo-binding": ["milestone-binding", "--new-pr"],
        "explain-mode": ["explain", "x", "--review-mode", "loud"], "step-mode": ["step", "x", "--review-mode", "Auto"],
        "run-max-steps": ["run", "x", "--max-steps", "0"], "run-cap-zero": ["run", "x", "--usage-cap", "0"],
        "run-cap-over": ["run", "x", "--usage-cap", "101"], "run-cap-word": ["run", "x", "--usage-cap", "half"],
        "step-round-cap": ["step", "x", "--review-round-cap", "0"],
        "step-round-cap-word": ["step", "x", "--review-round-cap", "x"],
        "step-local-cap": ["step", "x", "--review-local-round-cap", "101"],
        "step-external-cap": ["step", "x", "--review-external-round-cap", "-1"],
        "step-max-steps": ["step", "x", "--max-steps", "3"],
        "resume-drain": ["resume", "x", "--drain-timeout", "0"],
        "resume-acknowledge": ["resume", "x", "--acknowledge-unverifiable-worker"],
        "binding-no-way": ["milestone-binding", "x"], "binding-both": ["milestone-binding", "--new-pr", "--abandon", "x"],
        "binding-no-item": ["milestone-binding", "--abandon", "x"],
        "follow-both": ["follow", "--job", "a", "--run", "b"], "follow-extra": ["follow", "a", "b"],
        "settings-nothing": ["settings"], "settings-unknown": ["settings", "edit"],
        "settings-option-after": ["settings", "show", "--json"],
        "telemetry-by": ["telemetry", "--by", "colour"], "telemetry-by-order": ["telemetry", "--by", "model,role"],
        "telemetry-since": ["telemetry", "--since", "yesterday"], "telemetry-since-empty": ["telemetry", "--since="],
        "telemetry-since-zone": ["telemetry", "--since", "2026-01-01T00:00:00+01:00"],
        "telemetry-since-day": ["telemetry", "--since", "2026-02-30"],
        "verify-codex-binary": ["verify-codex", "--codex-binary"],
        "verify-claude-extra": ["verify-claude", "claude"], "notifications-extra": ["notifications", "--test", "x"],
        "usage-provider": ["usage", "--provider", "gemini"], "usage-modes": ["usage", "--check", "--wait"],
        "usage-outcome": ["usage", "--release", "t", "--outcome", "bad"], "usage-model": ["usage", "--model", ""],
        "usage-cap": ["usage", "--usage-cap", "0"], "usage-codex-cap": ["usage", "--usage-codex-cap", "x"],
        "usage-renew-release": ["usage", "--renew", "a", "--release", "b"],
        "usage-renew-check": ["usage", "--renew", "a", "--check"],
        "usage-release-reserve": ["usage", "--release", "a", "--reserve"],
        "usage-reserve-alone": ["usage", "--reserve"], "usage-refresh-check": ["usage", "--refresh", "--check"],
        "usage-refresh-outcome": ["usage", "--refresh", "--outcome", "ok"],
        "usage-refresh-stream": ["usage", "--refresh", "--stream", "x"],
        "usage-stream-alone": ["usage", "--stream", "x"], "usage-outcome-alone": ["usage", "--outcome", "not_started"],
        "usage-check-all": ["usage", "--check", "--provider", "all"],
        "usage-wait-reserve-all": ["usage", "--wait", "--reserve", "--provider=all"],
        "error-before-version": ["--timeout", "0", "--version"], "error-before-help": ["--bogus", "--help"],
    }
    for option in ("model", "effort"):
        first, second = ("x", "y") if option == "model" else ("high", "high")
        usage[f"role-{option}-twice"] = [f"--role-{option}", f"milestone-plan={first}", f"--role-{option}",
                                         f"milestone-plan={second}", "status"]
    usage["role-harness-twice"] = ["--role-harness", "review-plan=claude-code", "--role-harness", "review-plan=codex",
                                   "status"]
    usage["role-then-command"] = [*roles, "settings", "path"]
    for label, command in usage.items():
        case(f"usage-{label}", command)
    case("usage-narrow", ["run"], env(COLUMNS="30"))
    case("usage-wide", ["usage", "--provider", "x"], env(COLUMNS="300"))


# ------------------------------------------------------------------- --version

def version_cases():
    case("version-no-self-copy", ["--version"], defect=SELF_COPY)


# ------------------------------------------------------------------- settings

UNKNOWN = {"table_generation": 1, "run": {"max_steps": 7, "colour": "red"}, "garden": {"trees": 3}}
CHANGED = {"run": {"max_steps": 7}, "review": {"local_round_cap": 9, "round_cap": 5, "mode": "manual"},
           "usage": {"run_cap_percent": 40}, "notifications": {"enabled": False}}


def older(generation, missing):
    """The file of an older release, from the one that `settings clean` makes: without the rows in `missing`."""
    filled = CASES / "c23a-settings-clean-missing/expected/files/user/.config/workflow-controller/settings.json"
    data = json.loads(filled.read_text("utf-8"))
    data["_table_generation"] = generation
    for key in missing:
        section, name = key.split(".")
        del data[section][name], data["_defaults_written"][key]
    data["run"]["max_steps"] = 7
    del data["_defaults_written"]["run.max_steps"]
    return data


def settings_cases():
    show, clean = ["settings", "show"], ["settings", "clean"]
    def routed(role):
        return given({"routing": {"default": {"model": "sonnet"}, "roles": {role: {"effort": "high"}}}})

    #: A key that the Controller does not know, so it warns and `clean` removes it: no role is named so.
    unknown_role = routed("planner")
    files = {
        "missing": [], "empty-object": given({}), "changed": given(CHANGED), "unknown": given(UNKNOWN),
        "damaged": given("{\"run\":"), "empty": given(""), "list": given("[]"), "wrong-type": given({"run": 3}),
        "bad-value": given({"run": {"max_steps": "many"}}), "out-of-range": given({"usage": {"run_cap_percent": 101}}),
        "newer": given({"table_generation": 9999, "run": {"max_steps": 5}}),
        "nan": given("{\"run\": {\"max_steps\": NaN}}"), "duplicate": given("{\"run\": {}, \"run\": {\"max_steps\": 3}}"),
        "not-utf8": given("b:{\\x22run\\x22: \\x22\\xff\\x22}"),
        "folder": step("mkdir", "user/.config/workflow-controller/settings.json"),
        "schema": given({"schema_version": 2}),
        "routing": routed("milestone-plan"),
    }
    for label, setup in files.items():
        case(f"settings-show-{label}", show, setup)
        case(f"settings-show-{label}-json", ["--json", *show], setup)
        case(f"settings-clean-{label}", clean, unknown_role if label == "routing" else setup)
    case("settings-clean-unknown-json", ["--json", *clean], files["unknown"])
    case("settings-clean-missing-json", ["--json", *clean])
    case("settings-clean-twice", clean, files["unknown"], then=[clean, show])
    for label, command in {"text": ["settings", "path"], "json": ["--json", "settings", "path"]}.items():
        case(f"settings-path-{label}", command)
    places = {
        "option": (["--settings", "mine/s.json"], []), "option-absolute": (["--settings", "{CWD}/s.json"], []),
        "option-home": (["--settings", "~/s.json"], []), "option-dots": (["--settings=a/../b//s.json"], []),
        "option-empty": (["--settings", ""], []),
        "variable": ([], env(WORKFLOW_CONTROLLER_SETTINGS="{CWD}/v.json")),
        "variable-relative": ([], env(WORKFLOW_CONTROLLER_SETTINGS="v.json")),
        "variable-empty": ([], env(WORKFLOW_CONTROLLER_SETTINGS="")),
        "xdg": ([], env(XDG_CONFIG_HOME="{CWD}/xdg")),
        "all": (["--settings", "o.json"], env(WORKFLOW_CONTROLLER_SETTINGS="v.json", XDG_CONFIG_HOME="{CWD}/xdg")),
        "twice": (["--settings", "a.json", "--settings", "b.json"], []),
        "nonutf8": (["--settings", "b:s\\xff.json"], []),
        "nonutf8-variable": ([], env(WORKFLOW_CONTROLLER_SETTINGS="b:/x\\xff/s.json")),
        "surrogate-text": (["--settings", "\u00e9\\udcff.json"], []),
    }
    for label, (options, setup) in places.items():
        case(f"settings-path-{label}", [*options, "settings", "path"], setup)
        case(f"settings-path-{label}-json", ["--json", *options, "settings", "path"], setup)
    caps = {"cap-seven": {"round_cap": 7}, "cap-default": {"round_cap": 4}, "cap-local": {"local_round_cap": 3},
            "cap-both": {"local_round_cap": 3, "external_round_cap": 2}, "cap-mixed": {"round_cap": 7,
                                                                                      "local_round_cap": 2}}
    for label, review in caps.items():
        case(f"settings-show-{label}", show, given({"review": review}))
        case(f"settings-show-{label}-json", ["--json", *show], given({"review": review}))
    for generation, rows in {11: ("review.local_round_cap", "review.external_round_cap"), 13: ("reviewer.brief",),
                             15: ("harness.models",)}.items():
        case(f"settings-clean-generation-{generation}", clean, given(older(generation, rows)))
    case("settings-show-brief", show, given({"reviewer": {"brief": "Be brief."}}))
    case("settings-show-harness", show, given({"routing": {"roles": {"milestone-plan": {"harness": "codex"}}}}))
    case("settings-show-harness-default", show, given({"routing": {"default": {"harness": "codex"}}}))
    case("settings-clean-out-of-steps", clean, given({"run": {"max_steps": 0}}))
    case("settings-show-out-of-steps", show, given({"run": {"max_steps": 0}}))
    case("settings-show-option", ["--settings", "s.json", *show], step("write", "s.json", json.dumps(CHANGED)))
    case("settings-show-nonutf8", ["--settings", "b:s\\xff.json", *show])
    case("settings-clean-link", ["--settings", "l.json", *clean],
         [*step("write", "s.json", json.dumps(UNKNOWN)), *step("link", "l.json", "s.json")])
    case("settings-clean-read-only", ["--settings", "d/s.json", *clean],
         [*step("write", "d/s.json", json.dumps(UNKNOWN)), *step("mkdir", "d", "555")])
    routing = {"schema_version": 1, "default": {"model": "opus"}, "roles": {}}
    case("settings-show-overrides", ["--timeout", "77", "--routing-config", "r.json", *show],
         step("write", "r.json", json.dumps(routing)))
    case("settings-show-overrides-json", ["--json", "--timeout", "0077", "--routing-config", "r.json", *show],
         [*step("write", "r.json", json.dumps(routing)), *unknown_role])
    case("settings-show-routing-missing", ["--routing-config", "r.json", *show])
    case("settings-show-routing-nonutf8", ["--routing-config", "b:r\\xff.json", *show])
    case("settings-show-routing-bad", ["--routing-config", "r.json", *show], step("write", "r.json", "{}"))
    case("settings-path-abbreviated", ["--js", "--sett", "x", "settings", "path"])
    case("settings-ignores-runtime-dir", ["--runtime-dir", "rt", "--allow-dirty-source", *show])
    for label, option in {"full-stdout": "--full-stdout", "closed-stdout": "--closed-stdout",
                          "no-stdout": "--no-stdout"}.items():
        case(f"settings-path-{label}", ["settings", "path"], [option])
        case(f"settings-show-{label}", ["--json", *show], [option])
    case("settings-damaged-full-stderr", show, [*files["damaged"], "--full-stderr"])
    case("settings-damaged-no-stderr", show, [*files["damaged"], "--no-stderr"],
         defect="DIV-CONTROLLER-CLOSED-STDERR")
    case("settings-unknown-full-stderr", show, [*files["unknown"], "--full-stderr"])
    case("usage-full-stderr", ["bogus"], ["--full-stderr"])
    case("help-full-stdout", ["--help"], ["--full-stdout"])
    case("settings-no-home", ["settings", "path"], env(HOME=""))
    case("settings-relative-home", ["settings", "path"], env(HOME="h"))


# ------------------------------------------------------------------- notifications

URL = "http://127.0.0.1:{PORT}"
HUB = ["--serve", json.dumps(["hub"])]


def answers(*statuses):
    return ["--serve", json.dumps([[f"HTTP/1.1 {status} Any\r\nContent-Length: 2\r\n\r\n{{}}"] for status in statuses])]


def notifications_cases():
    table, test = ["notifications"], ["notifications", "--test"]
    signal = "user/.config/signalhub"
    key = env(SIGNALHUB_API_KEY="c23a-made-up")
    quick = {"notifications": {"attempts": 1, "retry_seconds": 1, "timeout_seconds": 2}}
    files = [*step("write", f"{signal}/url", "http://127.0.0.1:9/\n"),
             *step("write", f"{signal}/api-key", "c23a-made-up\n", "600")]
    events = {"notifications": {"events": {"kinds": {"gate": {"severity": "CRITICAL"}, "info": {"enabled": False}},
                                           "events": {"step_done": {"enabled": True, "category": "COMPLETED"}}}}}
    states = {
        "nothing": [], "configured": files, "environment": [*key, *env(SIGNALHUB_URL="http://u:p@127.0.0.1:9/x")],
        "kill-switch": [*files, *step("write", f"{signal}/disabled", "")],
        "disabled": [*files, *given({"notifications": {"enabled": False}})],
        "events": [*files, *given(events)],
        "settings": [*given({"notifications": {"url": "http://127.0.0.1:9", "api_key_file": "~/key"}}),
                     *step("write", "user/key", "c23a-made-up", "640")],
        "key-file": [*env(SIGNALHUB_API_KEY_FILE="{CWD}/k", SIGNALHUB_URL="http://127.0.0.1:9"),
                     *step("write", "k", "c23a-made-up\n", "600")],
        "url-only": step("write", f"{signal}/url", "http://127.0.0.1:9/\n"),
        "folder": env(SIGNALHUB_CONFIG_DIR="{CWD}/hub"), "folder-nonutf8": env(SIGNALHUB_CONFIG_DIR="b:/h\\xff"),
        "damaged-settings": given("{"), "unknown-settings": given(UNKNOWN),
        "bad-events": given({"notifications": {"events": {"kinds": {"gate": 3}}}}),
    }
    for label, setup in states.items():
        case(f"notifications-{label}", table, setup)
        case(f"notifications-{label}-json", ["--json", *table], setup)
    for label in ("nothing", "kill-switch", "disabled", "url-only", "damaged-settings"):
        case(f"notifications-test-{label}", test, states[label])
        case(f"notifications-test-{label}-json", ["--json", *test], states[label])
    off = {"notifications": {"events": {"events": {"milestone_started": {"enabled": False}}}}}
    case("notifications-test-type-off", test, [*files, *given(off)])
    sent = [*key, *env(SIGNALHUB_URL=URL), *given(quick)]
    outcomes = {"sent": HUB, "duplicate": answers(200), "conflict": answers(422), "rejected": answers(401),
                "failed": answers(500), "bad-request": answers(400), "too-large": answers(413)}
    for label, server in outcomes.items():
        case(f"notifications-test-{label}", test, [*sent, *server])
        case(f"notifications-test-{label}-json", ["--json", *test], [*sent, *server])
    case("notifications-test-retried", test,
         [*key, *env(SIGNALHUB_URL=URL), *given({"notifications": {"attempts": 2, "retry_seconds": 1}}),
          *answers(503, 201)])
    case("notifications-test-refused", test, [*key, *env(SIGNALHUB_URL="http://127.0.0.1:1/"), *given(quick)])
    case("notifications-test-bad-url", test, [*key, *env(SIGNALHUB_URL="nowhere"), *given(quick)])
    case("notifications-other-settings", ["--settings", "s.json", *table],
         step("write", "s.json", json.dumps({"notifications": {"enabled": False}})))
    case("notifications-runtime-dir", ["--runtime-dir", "rt", *table])
    case("notifications-bad-tmp", test, env(TMPDIR="/nowhere"))


# ------------------------------------------------------------------- telemetry

def block(turns, cost, **dimensions):
    """The recorded figures of a session."""
    tokens = {"input": turns, "output": 2 * turns, "cache_creation": 3, "cache_read": 4}
    return {"version": 1, "results": 1, "turns": turns, "duration_ms": 1000 * turns, "duration_api_ms": 400 * turns,
            "cost_usd": cost, "tokens": tokens, "models": {}, "problems": [], "job_seconds": 60, "worker_seconds": 50,
            "role": "review-plan", "model": "opus", "effort": "high", "harness": "claude-code",
            "workflow_version": "2.6.0", "controller_version": "1.5.0", **dimensions}


def job(name, created, **fields):
    record = {"job_id": name, "target_repo": "/r/one", "status": "FINISHED", "created_at": created,
              "work_item_id": "item-a", "run_id": "run-a", "target_workflow_version": "2.6.0",
              "controller_runtime": {"version": "1.4.2"},
              "worker_route": {"role": "review-plan", "model": "opus", "effort": "high"}}
    return step("write", f"rt/jobs/{name}.json", json.dumps({**record, **fields}))


def telemetry_cases():
    result = {"type": "result", "num_turns": 5, "total_cost_usd": 1.0, "duration_api_ms": 100, "duration_ms": 5000,
              "usage": {"input_tokens": 5, "output_tokens": 10}}
    old = {"stdout_path": "{CWD}/rt/jobs/c23a-old/worker.stdout", "events_path": "{CWD}/rt/jobs/c23a-old/events.jsonl"}
    events = [("worker_spawned", "2015-01-01T00:00:05Z"), ("completed", "2015-01-01T00:02:00Z")]
    events = [{"v": 1, "seq": n, "at": at, "job_id": "c23a-old", "event": event}
              for n, (event, at) in enumerate(events, 1)]
    plan = {"phase": "AWAITING_LOCAL_PLAN_REVIEW", "plan_revision": 1, "implementation_revision": 1}
    review = {"action_id": "review-plan", "mode": "single-provider", "lowered": True}
    jobs = [*job("c23a-one", "2016-01-01T00:00:00Z", telemetry=block(2, 1.0)),
            *job("c23a-two", "2016-01-02T10:00:00Z", work_item_id="item-b", run_id="run-b",
                 telemetry=block(4, 3.0, model="sonnet", role="implement")),
            *job("c23a-three", "2016-01-03T00:00:00Z", target_repo="{CWD}/repo", telemetry=block(6, 0.125)),
            *job("c23a-failed", "2016-01-04T00:00:00Z", telemetry={
                "version": 1, "failed": True, "problems": [{"kind": "telemetry_failed", "error": "ValueError: x"}]}),
            *job("c23a-review", "2016-01-05T00:00:00Z", kind="review", review=review, telemetry=block(1, 0.5)),
            *job("c23a-old", "2015-01-01T00:00:00Z", worker_streams=old),
            *step("write", "rt/jobs/c23a-old/worker.stdout", json.dumps(result) + "\n"),
            *step("write", "rt/jobs/c23a-old/events.jsonl", "".join(json.dumps(event) + "\n" for event in events)),
            *job("c23a-codex", "2016-01-05T01:00:00Z", kind="review", review={"action_id": "plan.review.external"},
                 worker_route={"role": "review-plan", "model": "opus", "harness": "codex"}, pre_state=plan),
            *job("c23a-plan", "2016-01-05T02:00:00Z", telemetry=block(1, 1.0), pre_state=plan, protocol={
                "action_id": "plan.review.external", "decision": {"snapshot": plan}}),
            *job("c23a-stored", "2016-01-05T03:00:00Z", telemetry=block(1, 1.0), pre_state=plan, protocol={
                "action_id": "plan.apply_review", "decision": {"snapshot": {**plan, "review_round": {"plan": 4}}}}),
            *job("c23a-inherit", "2016-01-05T04:00:00Z", telemetry=block(1, 1.0, role="milestone-plan", model=None)),
            *job("c23a-no-route", "2016-01-05T05:00:00Z", telemetry=block(1, 1.0, role=None, model=None)),
            *job("c23a-gate", "2016-01-06T00:00:00Z", status="GATE_BLOCKED"),
            *step("write", "rt/jobs/broken.json", "{")]
    root = ["--runtime-dir", "rt"]
    asked = {
        "all": [], "run": ["--run", "run-b"], "run-unknown": ["--run", "none"], "since": ["--since", "2016-01-02"],
        "since-time": ["--since", "2016-01-02T10:00:01Z"], "by-role-model": ["--by", "role,model"],
        **{f"by-{by.replace(',', '-')}": ["--by", by] for by in
           ("role", "model", "harness", "action", "stage", "stage,round", "work_item,action", "review_mode",
            "role,harness", "role,harness,model")},
    }
    for label, options in asked.items():
        case(f"telemetry-{label}", [*root, "telemetry", *options], jobs)
        case(f"telemetry-{label}-json", [*root, "--json", "telemetry", *options], jobs)
    case("telemetry-work-item", [*root, "--work-item", "item-a", "telemetry"], jobs)
    case("telemetry-work-item-empty", [*root, "--work-item", "", "telemetry", "--run", ""], jobs)
    case("telemetry-work-item-nonutf8", [*root, "--work-item", "b:\\xff", "telemetry"], jobs)
    case("telemetry-repo", [*root, "telemetry", "repo"], [*jobs, *step("git", "repo")])
    case("telemetry-repo-folder", [*root, "telemetry", "repo/sub"],
         [*jobs, *step("git", "repo"), *step("mkdir", "repo/sub")])
    case("telemetry-repo-none", [*root, "telemetry", "nowhere"], jobs)
    case("telemetry-repo-no-git", [*root, "telemetry", "plain"], [*jobs, *step("mkdir", "plain")])
    case("telemetry-no-root", ["--runtime-dir", "none", "telemetry"])
    case("telemetry-no-root-json", ["--runtime-dir", "none", "--json", "telemetry"])
    case("telemetry-default-root", ["telemetry"])
    case("telemetry-variable", ["telemetry"], [*jobs, *env(WORKFLOW_CONTROLLER_HOME="{CWD}/rt")])
    case("telemetry-state-home", ["telemetry"], [*env(XDG_STATE_HOME="{CWD}/state"),
                                                 *step("mkdir", "state/workflow-controller")])
    case("telemetry-damaged-settings", [*root, "telemetry"], [*jobs, *given("{")])
    case("telemetry-unknown-settings", [*root, "telemetry"], [*jobs, *given(UNKNOWN)])
    case("telemetry-full-stdout", [*root, "telemetry"], [*jobs, "--full-stdout"])


# ------------------------------------------------------------------- verify-claude, verify-codex

#: A file that looks like a native build and starts nothing. The sandbox probes are the business of the
#: cases of `claude_build` and `codex_verify`; here a run ends before them, on every machine.
NATIVE = "b:\\x7fELF"
NATIVE_SHA256 = hashlib.sha256(b"\x7fELF").hexdigest()
#: The digest that the Controller gives the same file as a build of Codex.
CODEX_DIGEST = "70341b72c6e4a93e3eb993fd6c60eb076eeaa7324110936aafcde318012e75ee"
NO_COPY = ["--discard", "rt/source", "--discard", "rt/binary", "--discard", "rt/identity.json"]


def program(path, text=NATIVE):
    return step("write", path, text, "755")


def record(name, digest, **fields):
    entry = {"version": "9.9.9", "verified_at": "2016-01-01T00:00:00+00:00", "controller_version": "1.0.0",
             "probes": {}, **fields}
    return step("write", f"rt/verified-{name}-builds.json",
                json.dumps({"schema_version": 1, "builds": {digest: entry}}), "600")


def verify_cases():
    root = ["--runtime-dir", "rt"]
    path = [*env(PATH="{CWD}/bin"), *step("mkdir", "bin"), *NO_COPY]
    for name, digest in {"claude": NATIVE_SHA256, "codex": CODEX_DIGEST}.items():
        command = [f"verify-{name}"]
        on_path, other = program(f"bin/{name}"), program("other/build")
        known = record(name, digest)

        def options(binary):
            if name == "claude":
                return [*root, "--claude-binary", binary, *command]
            return [*root, *command, "--codex-binary", binary]

        cases = {
            "nothing": (command, []), "admitted": (command, [*on_path, *known]),
            "admitted-json": (["--json", *command], [*on_path, *known]),
            "force": ([*command, "--force"], [*on_path, *known]), "unknown": (command, on_path),
            "script": (command, program(f"bin/{name}", "no program\n")),
            "link": (command, [*other, *step("link", f"bin/{name}", "../other/build"), *known]),
            "damaged-record": (command, [*on_path, *step("write", f"rt/verified-{name}-builds.json", "{", "600")]),
            "foreign-record": (command, [*on_path, *step("write", f"rt/verified-{name}-builds.json",
                                                         "{\"schema_version\": 2}", "600")]),
            "open-record": (command, [*on_path, *known, *step("mkdir", "rt"), *step(
                "write", f"rt/verified-{name}-builds.json", "{}", "666")]),
            "damaged-settings": (command, [*on_path, *known, *given("{")]),
            "other-settings": (["--settings", "s.json", *command], [*on_path, *known]),
            "unknown-settings": (command, [*on_path, *known, *given(UNKNOWN)]),
            "full-stdout": (command, [*on_path, *known, "--full-stdout"]),
        }
        for label, (words, setup) in cases.items():
            case(f"verify-{name}-{label}", [*root, *words], [*path, *setup])
        named = {
            "named": ("other/build", [*on_path, *other, *known]), "named-alone": ("other/build", [*other, *known]),
            "named-missing": ("nowhere", on_path), "named-empty": ("", [*on_path, *known]),
            "named-other": ("other/build", [*program(f"bin/{name}", "no program\n"), *other, *known]),
            "named-home": ("~/build", [*program("user/build"), *known]),
        }
        for label, (binary, setup) in named.items():
            case(f"verify-{name}-{label}", options(binary), [*path, *setup])
    admitted = [*program("bin/claude"), *record("claude", NATIVE_SHA256)]
    case("verify-root-twice", ["--runtime-dir", "a", "--runtime-dir=rt", "verify-claude"], [*path, *admitted])
    case("verify-root-variable", ["verify-claude"], [*path, *admitted, *env(WORKFLOW_CONTROLLER_HOME="rt")])
    case("verify-root-file", ["--runtime-dir", "rt/x", "verify-claude"], [*path, *step("write", "rt", "")])
    case("verify-damaged-identity", [*root, "verify-claude"], [*path, *admitted, *step("write", "rt/handoff.json", "{")])
    # Everything that a restart leaves. Each side starts from an installation in the case's own folder.
    case("verify-self-copy", ["--runtime-dir", "rt", "verify-claude"],
         [*env(PATH="{CWD}/bin"), *admitted, "--install", "--copies", "rt"], defect=SELF_COPY)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    for cases in (parser_cases, version_cases, settings_cases, notifications_cases, telemetry_cases,
                  verify_cases):
        cases()
    differ = []
    for name, spec in FOUND.items():
        path = CASES / name / "case.json"
        text = json.dumps(spec, indent=2, ensure_ascii=False) + "\n"
        if not path.is_file() or path.read_text("utf-8") != text:
            differ.append(name)
            if not args.check:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text, "utf-8")
    left = sorted(path.name for path in CASES.glob("c23a-*") if path.name not in FOUND)
    print(f"{len(FOUND)} cases, {len(differ)} {'differ' if args.check else 'written'}, without a source: {left}")
    return 1 if args.check and (differ or left) else 0


if __name__ == "__main__":
    sys.exit(main())
