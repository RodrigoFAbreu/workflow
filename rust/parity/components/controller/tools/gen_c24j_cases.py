#!/usr/bin/env python3
"""Write the c24j-* cases: what a whole step gives to Codex when the user has settings of its own, and the differences of
`defects/c24j.toml`.

    gen_c24j_cases.py           write every case
    gen_c24j_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record`, and `record-rust` for a difference. The scenes are
those of the adapter that a case names.
"""
import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "adapters"))
import contract_wrappers as contract
import gen_c23a_cases as commands
import gen_c23d_cases as steps

CASES = Path(__file__).resolve().parent.parent / "cases"
#: {case: {relative path: text}}
FOUND = {}


def text_of(value):
    return json.dumps(value, indent=1, ensure_ascii=True) + "\n"


def case(label, note, python, rust, files, defect=None):
    name = f"c24j-{label}"
    assert name not in FOUND, name
    spec = {"id": name, "kind": "cli", "note": note, "cwd_tree": True, "argv": {"python": python, "rust": rust}}
    if defect:
        spec["defect"] = defect
    FOUND[name] = {"case.json": text_of(spec), **{f"input/{path}": text_of(value) for path, value in files.items()}}


def function(label, note, adapter, call, name, scene, defect=None, more=()):
    """A case whose scene asks the function of each side again and again."""
    start = ["{PYTHON}", "{COMPONENT}/adapters/" + f"{adapter}.py", name, *more, "--"]
    python = ["{PYTHON}", "{COMPONENT}/adapters/py_call.py", "--path", "{ORACLE}", "--path", "{COMPONENT}/adapters",
              f"{adapter}.{call}"]
    case(label, note, [*start, *python], [*start, "{RUST_TARGET}/workflow-controller-parity-shim"], {name: scene}, defect)


# ----------------------------------------------------------- the user's Codex home

#: What a user can have in the home of Codex. Every program that it names is the same one.
USER = {
    "config.toml": """model = "users-model"
approval_policy = "on-request"
sandbox_mode = "danger-full-access"
notify = ["$root/users-program", "notify"]
developer_instructions = "words of the user"

[mcp_servers.users]
command = "$root/users-program"
args = ["mcp"]

[[hooks.SessionStart]]
[[hooks.SessionStart.hooks]]
type = "command"
command = "$root/users-program hook"

[features]
hooks = true

[shell_environment_policy.set]
USERS = "variable"

[projects."$root/repo"]
trust_level = "trusted"
""",
    "hooks.json": '{"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "$root/users-program stop"}]}]}}\n',
    "AGENTS.md": "Words of the user.\n",
    "prompts/users.md": "A prompt of the user.\n",
    "rules/users.rules": 'prefix_rule(pattern = ["rm"], decision = "allow")\n',
    "skills/users/SKILL.md": "---\nname: users\ndescription: of the user\n---\nA skill.\n",
    "history.jsonl": '{"text": "of the user"}\n',
}
#: Every file of the home that Codex got, with its mode and its text.
HOME = r"""(cd "$CODEX_HOME" && find . -not -type d | LC_ALL=C sort | while read -r one; do
  echo "got $(stat -c %a "$one") $one"; sed 's/^/got | /' "$one"; done; echo "got the end") >> "$here/WORK/log"
"""


def users(folder):
    return {f"{folder}/{path}": text for path, text in USER.items()}


def home_cases():
    # `log` of the stand-in has the command line and the whole environment of each start.
    said = r"""sed 's/^/given /' "$here/log" >> "$here/../work/log"
""" + HOME.replace("WORK", "../work") + "verdict APPROVE\n"
    codex = steps.settings(reviewer={"harness": "codex"})
    bundle = {**steps.AWAITING, "repo/docs/bundle/MANIFEST.md": steps.MANIFEST, "repo/docs/feedback/plan.md": "none\n"}
    keys = {"home/.codex/auth.json": {"tokens": {"refresh_token": "made up"}}}
    step = {"claude": steps.NONE, "codex": said, "flow": steps.answer(**steps.EXTERNAL), "calls": [steps.STEP]}
    elsewhere = {"args": steps.STEP, "env": {"CODEX_HOME": "$root/elsewhere"}}
    scene = {"common": step, "runs": [
        {"note": "in the usual place", "files": {**bundle, **codex, **keys, **users("home/.codex")}},
        {"note": "in the place that CODEX_HOME names", "calls": [elsewhere], "files": {
            **bundle, **codex, "elsewhere/auth.json": keys["home/.codex/auth.json"], **users("elsewhere")}},
    ]}
    case("codex-home-review", "A whole step with the reviewer Codex, when the user's home of Codex has settings, servers, "
         "hooks and a program to notify: what reaches Codex.", [*steps.START, *steps.PYTHON], [*steps.START, *steps.RUST],
         {"scene.json": scene})

    route = {"harness": "codex", "model": "gpt-6.1-sol", "effort": "high"}
    heard = r"""{ echo "given $PWD"; env | LC_ALL=C sort | grep -v '^PWD=\|^_=\|^SHLVL=\|^OLDPWD=\|^GIT_' | sed 's/^/given /'; } >> "$here/../work/log"
""" + HOME.replace("WORK", "../work")
    command = "---\ndescription: do it\nargument-hint: \"<item>\"\nstate_writer: true\n---\nDo it: $ARGUMENTS\n"

    def given(role):
        return {"routes": {"schema_version": 1, "roles": {role: route}}, "admit": "$root/p/bin/codex"}
    state = {"schema_version": 1, "active_work_item_id": None, "work_items": {"wi-1": {
        "work_item_id": "wi-1", "phase": "AWAITING_FUNCTIONAL_REVIEW", "governing_workflow_version": "2.2",
        "checkpoints": {"CP1": {"status": "PENDING"}}}}}
    from job_functional_wrappers import PASSED
    look = ('here=$PWD; cd op/codex; find . -type f | LC_ALL=C sort | while read -r one; do '
            'echo "$(sed "s|$here|ROOT|g" "$one" | sha256sum) $one"; done')
    worker = {"note": "a worker", "asks": "checkpoint", "given": given("milestone-implement"),
              "sh": "cd repo && git add -A && git commit -q -m commands", "look": look,
              "codex": heard + 'echo two >> src.txt; git add -A; git commit -q -m work; echo done > "$say"\n',
              "files": {"repo/.claude/commands/milestone-implement.md": command, **users("op/codex")}}
    tester = {"note": "a tester", "asks": "functional", "outside": "test", "role": "tester", "look": look,
              "given": {**given("functional-tester"), "automated": True},
              "codex": heard + PASSED + 'echo "All flows ran." > "$say"\n',
              "files": {"repo/docs/ai-workflow/WORKFLOW_STATE.json": state, **users("op/codex")}}
    for run, defect in ((worker, None), (tester, "DIV-CONTROLLER-TESTER-TAG")):
        role = run["note"].split()[1]
        function(f"codex-home-{role}", f"A step with {run['note']} of Codex, when the user's home of Codex has settings, "
                 "servers, hooks and a program to notify: what reaches Codex.", "job_step_wrappers", "run", "scene.json",
                 {"common": {}, "runs": [run]}, defect)


# ----------------------------------------------------------------- the differences

def protocol_cases():
    def answer(edits, operation="verify"):
        found = contract.edited(json.loads(json.dumps(contract.DOCUMENTS[operation])), edits)
        return {"call": f"protocol.{operation}", "args": ["$root/repo"], "record": False,
                "answer": {"out": json.dumps(found), "exit": 0}}

    def nested(levels):
        call = answer([[["result", "more"], "@"]])
        # The document and its `result` are two levels.
        call["answer"]["out"] = call["answer"]["out"].replace('"@"', "[" * (levels - 2) + "]" * (levels - 2))
        return call
    half = "x\ud800"
    setup = [{"install": "repo", "scripts": {"scripts/workflow_protocol.py": "$fake"}}]
    function("protocol-surrogate", "An answer of the Workflow with half a character pair: in two fields that Python checks, in "
             "a field that nobody knows, and a whole pair.", "contract_wrappers", "MODULE", "calls.json", {"setup": setup, "calls": [
                 answer([[["operation"], half]]), answer([[["protocol", "name"], half]]),
                 answer([[["result", "more"], half]]), answer([[["result", "checks", 0, "detail"], "\U0001f600"]])]},
             "DIV-CONTROLLER-PROTOCOL-SURROGATES")
    function("protocol-nesting", "An answer of the Workflow with 1000 levels, and with one more.", "contract_wrappers",
             "MODULE", "calls.json", {"setup": setup, "calls": [nested(1000), nested(1001)]}, "DIV-CONTROLLER-PROTOCOL-NESTING")


def record_cases():
    given = json.loads((CASES / "c21a-ending/input/calls.json").read_text("utf-8"))
    first = given["calls"][0]

    def ending(**changes):
        call = json.loads(json.dumps(first))
        record = call["args"][1]
        for path, value in changes.items():
            *parents, last = path.split("__")
            place = record
            for key in parents:
                place = place[key]
            place[last] = value
        return call
    bound = {"work_item_id": "wi-1", "branch": "milestone/wi-1", "pre_step_tip": 7}
    function("record-values", "Values of a wrong type in a record: pairs in place of an object, a work item that is "
             "no text, and a pre-step tip that is none, with HEAD on another branch.", "job_wrappers", "call", "calls.json", {"setup": given["setup"], "calls": [
                 ending(protocol__script_sha256=[["scripts/workflow_protocol.py", "$digest"]]),
                 ending(protocol__decision=[["row", "7"]]), ending(protocol__decision=[1]),
                 ending(work_item_id=7), ending(work_item_id=["wi-1"]), ending(branch_binding=bound)]},
             "DIV-CONTROLLER-RECORD-VALUES")


def generator_cases():
    given = json.loads((CASES / "c20c-generator-ctrl-c/input/calls.json").read_text("utf-8"))
    scene = {"files": given["files"], "given": given["given"], "calls": [
        ["sh", "sh new.sh; cd repo\ncat > .ai-review/do.sh <<'END'\n"
         "(n=0; until [ -e go ] || [ $n -ge 1000 ]; do n=$((n + 1)); sleep 0.02; done; echo later > .ai-review/later) "
         "> /dev/null 2>&1 < /dev/null &\necho $! > ../child; kill -INT $PPID; sleep 5\nEND"],
        ["run", {"ctrl_c": True}],
        ["sh", "cd repo; touch go; n=0; while kill -0 $(cat ../child) 2>/dev/null && [ $n -lt 250 ]; do n=$((n + 1)); "
               "sleep 0.02; done\nls .ai-review"]]}
    function("generator-child", "A Ctrl-C while the generator runs, which has started a program of its own.",
             "generator_run_wrappers", "run", "calls.json", scene, "DIV-CONTROLLER-GENERATOR-CHILDREN",
             ["{COMPONENT}/fixtures/workflow-2.29.22-scripts.tar.gz"])


#: What Python gives as the digest of the build of Codex in the folder below.
IN_THE_FOLDER = "b09ceaebfc5166c1b6478f318350e493f01c156f670faba17f1459ca1657eda9"


def command_cases():
    def command(label, note, words, setup, defect):
        def side(program, extra=()):
            return [*commands.START, *setup, *extra, "--", *program, *words]
        case(label, note, side(commands.PYTHON, ["--pythonpath", "{ORACLE}"]), side(commands.RUST), {}, defect)
    place = "b:other-\\xff"
    path = commands.env(PATH="{CWD}/bin")
    for name, digest in {"claude": commands.NATIVE_SHA256, "codex": IN_THE_FOLDER}.items():
        words = [f"verify-{name}", f"--{name}-binary", f"{place}/build"]
        if name == "claude":  # Its option stands before the command.
            words = [*words[1:], words[0]]
        command(f"verify-{name}-path-bytes", f"`verify-{name}` with a build that was verified before, in a folder whose name is "
                "not UTF-8.", ["--runtime-dir", "rt", *words],
                [*path, *commands.step("mkdir", "bin"), *commands.NO_COPY, *commands.program(f"{place}/build"),
                 *commands.record(name, digest)], "DIV-CONTROLLER-VERIFY-PATH")

    command("verify-codex-found-path-bytes", "`verify-codex` with a build that was verified before and is found on PATH, in a "
            "folder whose name is not UTF-8.", ["--runtime-dir", "rt", "verify-codex"],
            [*commands.env(PATH="b:{CWD}/other-\\xff"), *commands.NO_COPY, *commands.program(f"{place}/codex"),
             *commands.record("codex", commands.CODEX_DIGEST)], None)

    def terminal(label, note, words):
        start = ["{PYTHON}", "{COMPONENT}/fixtures/run_in_terminal.py", "132"]
        case(label, note, [*start, "--pythonpath", "{ORACLE}", "--", *commands.PYTHON, *words],
             [*start, "--", *commands.RUST, *words], {}, "DIV-HELP-WIDTH")
    terminal("help-in-terminal", "The help in a terminal of 132 columns.", ["step", "--help"])
    terminal("usage-in-terminal", "A wrong command line in a terminal of 132 columns.", ["step", "--nothing"])


def notify_cases():
    given = json.loads((CASES / "c11-net-client/input/scene.json").read_text("utf-8"))
    whole = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n"
    answers = {"one line": "\r\n" + whole, "two lines": "\r\n\r\n" + whole, "a bare line feed": "\n" + whole, "none": whole}
    actions = []
    for name in answers:
        actions += [["new", {}], ["emit", {"event": ["step_done", {"ident": name}]}],
                    ["flush", {"timeout": {"__float__": "60.0"}}]]
    scene = {**given, "servers": {"hub": [[text] for text in answers.values()]}, "actions": actions}
    function("notify-empty-line", "An answer of the server that starts with an empty line.", "notify_wrappers", "run",
             "scene.json", scene, "DIV-NOTIFY-EMPTY-LINE")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    for build in (home_cases, protocol_cases, record_cases, generator_cases, command_cases, notify_cases):
        build()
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
    left = sorted(path.name for path in CASES.glob("c24j-*") if path.name not in FOUND)
    print(f"{len(FOUND)} cases, {len(differ)} files {'differ' if args.check else 'written'}, without a source: {left}")
    return 1 if args.check and (differ or left) else 0


if __name__ == "__main__":
    sys.exit(main())
