#!/usr/bin/env python3
"""Write the m6-* cases: the repository facts of `compatibility.py`.

    gen_m6_cases.py           write every case.json
    gen_m6_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record` (and `record-rust` for a case
of the defect register). A case's repositories are the steps of `fixtures/m6_world.py`.
"""
import argparse
import json
import sys
import tempfile
from pathlib import Path

COMPONENT = Path(__file__).resolve().parent.parent
CASES = COMPONENT / "cases"
SHIM = "{RUST_TARGET}/workflow-manager-parity-shim"
FOUND = {}

STATE = "docs/ai-workflow/WORKFLOW_STATE.json"
CONFIG = "docs/ai-workflow/WORKFLOW_CONFIG.json"
POLICY = "docs/ai-workflow/GATE_POLICY.json"
MILESTONE = "docs/ACTIVE_MILESTONE.md"
RECORD = ".workflow-manager/installation.json"
REGISTRY, MAPPING = "docs/ai-workflow/registry/{}-registry.json", "docs/ai-workflow/requirements/{}-mapping.json"
ARTIFACTS = "docs/ai-workflow/registry/{}-artifacts.json"
CLAIMS = "ai-workflow/checkpoint-claims"
INSTALLED = {"schema_version": 1, "workflow_version": "7.0.1", "profile": "runtime", "upstream": {"name": "x"},
             "installed_at": "2000-01-01T00:00:00Z", "managed": {"b": "2", "a": "1"}}


def number(text):
    return {"__float__": text}


def case(label, op, *args, world=None, tmp=False, log=False, defect=None):
    name = f"m6-{label}"
    assert name not in FOUND, name
    spec = {"id": name, "kind": "function",
            "function": {"python": f"compatibility_wrappers.{op}", "rust_op": f"compatibility.{op}",
                         "rust_shim": [SHIM]},
            "args": list(args)}
    if world is not None:
        spec["kwargs"] = {"world": world}
        spec["function"]["rust_shim"] = ["{PYTHON}", "{COMPONENT}/fixtures/m6_world.py", SHIM]
    normalize = ([{"name": "tmp-paths", "where": "stdout:re:."}] if tmp else []) + (
        [{"name": "tmp-paths", "where": "file:git.log:re:."}] if log else [])
    if normalize:
        spec["normalize"] = normalize
    if defect:
        spec["defect"] = defect
    FOUND[name] = spec


def item(phase="IMPLEMENTING", governing="2.2", wtype="process", **more):
    return {"phase": phase, "governing_workflow_version": governing, "work_item_type": wtype} | more


def state(items=None, **more):
    return {"schema_version": 1, "active_work_item_id": None, "work_items": {} if items is None else items} | more


def managed(items=None, *extra, record=INSTALLED, target="t", commit=("state",), **more):
    """A managed repository with its state, then the steps of `extra` before its one commit."""
    return [["json", f"{target}/{RECORD}", record], ["json", f"{target}/{STATE}", state(items, **more)],
            ["json", f"{target}/{CONFIG}", {"default_workflow_version": "2.2"}],
            ["write", f"{target}/{MILESTONE}", "milestone\n"], *extra, ["repo", target, *commit]]


def within(folder, name):
    """`folder/name`, where a `b:` name makes the whole path one."""
    return f"b:{folder}/{name[2:]}" if name.startswith("b:") else f"{folder}/{name}"


def plain(target="t", *extra):
    """A repository that is not managed."""
    return [["write", f"{target}/README.md", "readme\n"], *extra, ["repo", target]]


# -------------------------------------------------------------- pure functions

def versions():
    case("constants", "constants")
    for label, a, b in (
            ("equal", "2.5.1", "2.5.1"), ("shorter", "1", "1.0"), ("numeric", "10.0", "9.9.9"),
            ("leading-zeros", "01.002", "1.2"), ("other-digits", "\u0661.\uff12", "1.3"),
            ("long", "1" * 40, "2"), ("empty", "", "1"), ("trailing-dot", "1.", "1"), ("newline", "1.2\n", "1"),
            ("superscript", "1.\u00b2", "1"), ("second-bad", "1", "x"), ("null", None, "1"), ("integer", 1, "1"),
            ("bool", True, "1"), ("float", number("1.5"), "1"), ("list", ["1"], "1"), ("quote", "it's", "1"),
            ("digits-4300", "9" * 4300, "1"), ("digits-4301", "9" * 4301, "1")):
        case(f"version-{label}", "versions", a, b)
    for label, name in (("plain", "1.2.3"), ("zero", "0.0.0"), ("leading-zero", "01.2.3"), ("two-parts", "1.2"),
                        ("four-parts", "1.2.3.4"), ("newline", "1.2.3\n"), ("other-digits", "\u0661.2.3"),
                        ("null", None), ("integer", 5), ("text", "latest"), ("empty-part", "1..3"), ("empty", ""),
                        ("parent", "../escaped"), ("bool", True), ("trailing-space", "1.2.3 ")):
        case(f"recorded-release-{label}", "recorded_release", name)
        case(f"strict-version-{label}", "is_strict_version", name)


def commands():
    for label, family, argv, note in (
            ("manager", "manager", ["workflow-manager", "doctor"], ""), ("git", "git", ["git", "log"], "n"),
            ("slash", "slash", ["/plan", "a b"], ""), ("unknown", "shell", ["x"], ""), ("quoted", "it's", [], "")):
        case(f"command-{label}", "command", family, argv, note)
    for label, argv in (
            ("none", []), ("empty", [""]), ("safe", ["a-zA-Z0-9%+,-./:=@_"]),
            ("quoted", ["a b", "it's", "a\nb", "$x", "`", "~", "#", "*", "\\", "\"", "\u00e9", "a\tb", "&|;<>()"])):
        case(f"render-{label}", "render_command", argv)
    for label, args, release, withheld, target, options in (
            ("plain", ["doctor"], None, False, "t", []), ("no-target", ["releases"], None, False, None, []),
            ("empty-target", ["status"], None, False, "", []), ("hyphen-target", ["bootstrap"], None, False, "-repo", []),
            ("release", ["update", "--dry-run"], "2.1.0", False, "a b", []),
            ("empty-release", ["status"], "", False, "t", []), ("hyphen-release", ["status"], "-1", False, "t", []),
            ("options", ["verify"], "2.1.0", False, "t", [["--release-source", "-s"], ["--release-cache", "c d"]]),
            ("withheld-update", ["update"], None, True, "t", []),
            ("withheld-bootstrap", ["bootstrap", "--profile", "full"], None, True, "t", []),
            ("withheld-dry-run", ["update", "--dry-run"], None, True, "t", []),
            ("withheld-read", ["doctor"], None, True, "t", []), ("withheld-no-args", [], None, True, None, []),
            ("written-update", ["update"], None, False, "t", []),
            ("update-not-first", ["doctor", "update"], None, True, "t", [])):
        case(f"manager-command-{label}", "manager_command", args, release, withheld, target, options)
    for label, args in (("withheld-write", [True, True, "u"]), ("withheld-read", [True, False, "u"]),
                        ("write", [False, True, "u", "run it"]), ("phrase", [False, False, "u", "again"])):
        case(f"rerun-{label}", "rerun_phrase", *args)
    for label, target, args, inspection in (
            ("inspection", "t", ["log", "-n", "1"], True), ("writing", "t", ["restore", "a b"], False),
            ("normalised", "a//b/./c/", ["status"], False), ("empty", "", ["status"], True),
            ("parent", "a/../b", ["status"], True), ("not-utf8", "b:a\u00ff", ["status"], False)):
        case(f"git-command-{label}", "git_command", target, args, inspection)
    for label, target in (("plain", "t"), ("hyphen", "-t"), ("spaced", "a b/"), ("empty", "")):
        case(f"git-init-{label}", "git_init_command", target)
    case("slash-command", "slash_command", "implement", ["id with space"])


def paths():
    for label, wid in (("plain", "a-1_b"), ("digit-first", "1"), ("newline", "a\n"), ("two-newlines", "a\n\n"),
                       ("newline-only", "\n"), ("upper", "A"), ("empty", ""), ("max", "a" * 64), ("too-long", "a" * 65),
                       ("max-newline", "a" * 64 + "\n"), ("hyphen-first", "-a"), ("underscore-first", "_a"),
                       ("slash", "a/b"), ("dot", "a.b"), ("accent", "\u00e9"), ("quote", "a'b"),
                       ("other-digit", "\u0661")):
        case(f"artifacts-path-{label}", "artifacts_relpath", wid)
    stage = {"protected_paths": ["p", "both", "scripts/x", ".workflow-manager/installation.json"],
             "protected_prefixes": ["pp/", "ex/in"], "excluded_paths": ["e", "both", "pp/e"],
             "excluded_prefixes": ["ex/"]}
    tried = ["p", "p/q", "e", "both", "pp/a", "pp/e", "ex/a", "ex/in/a", "ex", "scripts/x", "other", "",
             ".workflow-manager/installation.json"]
    case("classify-table", "classify", tried, stage)
    case("classify-empty", "classify", tried, {})
    case("classify-ambient", "classify", [".workflow-manager/installation.json", ".workflow-manager"],
         {"protected_prefixes": [""]})
    case("classify-mappings", "classify", ["p", "r", "ex/a"],
         {"protected_paths": {"p": "why", "r": 3}, "excluded_prefixes": {"ex/": "why"}, "excluded_paths": "r"})
    for label, option, environ in (
            ("option", "given/", {"WORKFLOW_MANAGER_RELEASE_CACHE": "named"}),
            ("empty-option", "", {"WORKFLOW_MANAGER_RELEASE_CACHE": "a//named"}),
            ("environment", None, {"WORKFLOW_MANAGER_RELEASE_CACHE": "named", "XDG_CACHE_HOME": "x"}),
            ("xdg", None, {"WORKFLOW_MANAGER_RELEASE_CACHE": "", "XDG_CACHE_HOME": "/x/"}),
            ("home", None, {"XDG_CACHE_HOME": "", "HOME": "ignored"})):
        case(f"cache-root-{label}", "cache_root", option, environ, world=[["env", "HOME", "/h/me//"]])
    for label, home in (("root-home", "/"), ("empty-home", ""), ("relative-home", "h/")):
        case(f"cache-root-{label}", "cache_root", None, {}, world=[["env", "HOME", home]])


# ------------------------------------------------------------- the Git runner

SELECTORS = ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR", "GIT_OBJECT_DIRECTORY",
             "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_NAMESPACE", "GIT_PREFIX"]


def hostile():
    """Variables of a hook or a user that the runner removes, replaces or keeps."""
    given = {name: "/elsewhere" for name in SELECTORS} | {
        "GIT_CONFIG_PARAMETERS": "'core.x=1'", "GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": "a.b",
        "GIT_CONFIG_VALUE_0": "c", "GIT_TERMINAL_PROMPT": "1", "GIT_OPTIONAL_LOCKS": "1", "GIT_NO_LAZY_FETCH": "0",
        "GIT_GLOB_PATHSPECS": "1", "GIT_EXEC_PATH": "/kept", "GIT_SSH": "kept", "XDG_CONFIG_HOME": "kept",
        "LC_CTYPE": "kept", "EMPTY": "", "WITH_EQUALS": "a=b=c", "NOT_UTF8": "b:\u00ff\u00fe", "git_dir": "kept"}
    return [["env", name, value] for name, value in given.items()]


def environments():
    quiet = [["env", "PATH", "/nowhere"]]
    pairs = [["core.a", "1"], ["k=v", "x\ny"]]
    case("env-plain", "git_env", "t", [], False, world=quiet, tmp=True)
    case("env-hostile", "git_env", "t", [], False, world=quiet + hostile(), tmp=True)
    case("env-drop-parameters", "git_env", "t", [], True, world=quiet + hostile(), tmp=True)
    case("env-extra", "git_env", "t", pairs, True, world=quiet + hostile(), tmp=True)
    for label, count in (("absent", None), ("spaced", " 2 "), ("signed", "+3"), ("underscore", "1_0"),
                         ("other-digits", "\u0663"), ("negative", "-5"), ("minus-zero", "-0"), ("text", "x"),
                         ("empty", ""), ("float", "1.0"), ("huge", "9" * 30), ("over-limit", "9" * 4301),
                         ("not-utf8", "b:1\u00ff")):
        case(f"env-count-{label}", "git_env", "t", pairs, False, world=quiet + [["env", "GIT_CONFIG_COUNT", count]], tmp=True)
    case("env-no-extra-keeps-bad-count", "git_env", "t", [], False, world=quiet + [["env", "GIT_CONFIG_COUNT", "x"]],
         tmp=True)
    for label, repo, args in (("plain", "t", ["status", "--porcelain"]), ("normalised", "a//b/./", []),
                              ("empty", "", ["log"]), ("not-utf8", "b:r\u00ff", ["rev-parse"])):
        case(f"argv-{label}", "git_argv", repo, args)


def stand_in(*rules, log=False):
    return [["standin", list(rules), log]]


def answer(*when, **reply):
    return {"when": list(when), **reply}


def runner():
    echo = answer("say", stdout="a\r\nb\rc\n\n", stderr="warn\n")
    call = ["t", ["say"], None, False]
    raw = ["t", ["say"], None, True]
    case("run-env-and-argv", "run_git", [call], world=hostile() + stand_in(echo, log=True), log=True)
    case("run-env-delegated", "run_git", [["t", ["rev-parse", "--git-dir"], None, False]],
         world=plain() + hostile()[len(SELECTORS):len(SELECTORS) + 1] + stand_in(log=True), log=True)
    case("run-newlines", "run_git", [call, raw], world=stand_in(echo, log=True), log=True)
    case("run-stdin-text", "run_git", [["t", ["say"], "a\r\nb \u00e9\u0100", False]], world=stand_in(echo, log=True), log=True)
    case("run-stdin-raw", "run_git", [["t", ["say"], "a\r\nb\u0000\u00ff", True]], world=stand_in(echo, log=True), log=True)
    case("run-stdin-empty", "run_git", [["t", ["say"], "", True]], world=stand_in(echo, log=True), log=True)
    case("run-stdin-raw-beyond-latin1", "run_git", [["t", ["say"], "\u0100", True], call],
         world=stand_in(echo, log=True), log=True)
    case("run-stdin-large", "run_git", [["t", ["say"], "x" * 100000, True]], world=stand_in(answer("say", stdout="ok")))
    case("run-stdout-not-utf8", "run_git", [call, raw], world=stand_in(answer("say", stdout="a\u00ff", exit=0)))
    case("run-stderr-not-utf8", "run_git", [call, raw], world=stand_in(answer("say", stderr="a\u00ff", exit=128)))
    case("run-stdout-truncated-utf8", "run_git", [call], world=stand_in(answer("say", stdout="\u00e2\u0082")))
    for label, reply in (("failed", {"exit": 1}), ("fatal", {"exit": 128, "stdout": "half"}), ("killed", {"signal": 9})):
        case(f"run-{label}", "run_git", [call], world=stand_in(answer("say", **reply)))
    case("run-timeout", "run_git", [call], world=stand_in(answer("say", stdout="late", sleep=12)))
    case("run-repo-not-utf8", "run_git", [["b:r\u00ff", ["say"], None, False]], world=stand_in(echo, log=True), log=True)
    case("run-no-git", "run_git", [call, raw], world=[["env", "PATH", "{W}/nothing"]])
    case("run-git-not-executable", "run_git", [call],
         world=[["write", "bin/git", "x"], ["env", "PATH", "{W}/bin"]])
    later = [["standin", [echo], False], ["write", "first/git", "not a program"], ["mkdir", "second/git"]]
    case("run-path-skips-unusable", "run_git", [call],
         world=later + [["env", "PATH", "{W}/missing:{W}/first:{W}/second:{W}/bin/git:{W}/bin"]])
    case("run-path-broken-script", "run_git", [call],
         world=later + [["write", "first/git", "#!/nowhere\n"], ["chmod", "first/git", "755"],
                        ["env", "PATH", "{W}/first:{W}/bin"]])
    case("run-path-empty-entry", "run_git", [call], world=[*later, ["env", "PATH", "/nowhere:"], ["cwd", "bin"]])
    case("run-path-relative", "run_git", [call], world=[*later, ["env", "PATH", "bin"]])


# ------------------------------------------------------- work items and status

def read(label, steps, target="t", **more):
    case(f"read-{label}", "read_repository", target, world=steps, **more)


def flight(label, items=None, content=None, *, extra=(), options=(), target="t", shown="t", **more):
    steps = [["json", f"t/{STATE}", state(items, **more)] if content is None else content, *extra]
    case(f"flight-{label}", "read_work_items", target, shown, [list(o) for o in options], world=steps)


def work_in_flight():
    flight("none")
    flight("one", {"a": item("PLANNING")}, active_work_item_id="a")
    flight("done-only", {"a": item("MILESTONE_COMPLETE")})
    flight("widths", {"zz-long-identifier": item("AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW", "1", "milestone-x"),
                      "b": item("LEGACY_READY", "1", None), "c": item("NEW_PHASE", "2.1", "")},
           active_work_item_id="c")
    flight("ten", {f"i{n:02}": item() for n in range(10)})
    flight("thirteen", {f"i{n:02}": item("X" * n) for n in range(13)}, active_work_item_id="i11")
    flight("order", {k: item() for k in ["b", "a-", "a_", "a1", "a", "B", "\u00e9", "\U0001f600", "\uffff", ""]})
    flight("odd-ids", {"it's": item(), "a b": item(), "-x": item(), "a\nb": item(), "n\n": item()},
           active_work_item_id="it's")
    flight("odd-target", {"a": item()}, shown="-it's here", options=[["--release-source", "a b"], ["--release-dir", "-d"]])
    flight("problems", {"a": "x", "b": item(), "c": item(governing="3")})
    flight("nothing-listed", {"a": [], "b": {}})
    flight("no-work-items", content=["json", f"t/{STATE}", {"schema_version": 1}])
    flight("work-items-list", content=["json", f"t/{STATE}", {"schema_version": 1, "work_items": []}])
    flight("active-not-text", {"1": item()}, active_work_item_id=1)
    flight("missing", content=["mkdir", "t"])
    flight("dangling", content=["symlink", "none", f"t/{STATE}"])
    flight("linked", content=["json", "real.json", state({"a": item()})], extra=[["symlink", "{W}/real.json", f"t/{STATE}"]])
    flight("directory", content=["mkdir", f"t/{STATE}"])
    flight("unreadable", content=["json", f"t/{STATE}", state()], extra=[["chmod", f"t/{STATE}", "000"]])
    flight("not-json", content=["write", f"t/{STATE}", "{"])
    flight("not-utf8", content=["latin1", f"t/{STATE}", "{\"a\": \"\u00ff\"}"])
    flight("list", content=["json", f"t/{STATE}", []])
    flight("schema-7", content=["json", f"t/{STATE}", {"schema_version": 7, "work_items": {}}])
    flight("schema-true", content=["json", f"t/{STATE}", {"schema_version": True, "work_items": {}}])


def state_files():
    def bad(label, *steps, **more):
        read(f"state-{label}", managed(None, *steps), **more)

    for label, text in (("not-json", "{not json"), ("empty", ""), ("trailing-comma", "{\"a\": 1,}"), ("bom", "\ufeff{}"),
                        ("list", "[]"), ("null", "null"), ("text", "\"x\""), ("number", "7"),
                        ("digits-4301", "9" * 4301), ("schema-missing", "{}"), ("schema-7", "{\"schema_version\": 7}"),
                        ("schema-text", "{\"schema_version\": \"1\"}"), ("schema-list", "{\"schema_version\": [1, {}]}"),
                        ("schema-true", "{\"schema_version\": true, \"work_items\": {}}"),
                        ("schema-float", "{\"schema_version\": 1.0, \"work_items\": {}}"),
                        ("schema-nan", "{\"schema_version\": NaN}"),
                        ("no-work-items", "{\"schema_version\": 1}"),
                        ("work-items-null", "{\"schema_version\": 1, \"work_items\": null}"),
                        ("floats", "{\"schema_version\": 1, \"work_items\": {}, \"x\": [1.5, -0.0, 1e400]}"),
                        ("duplicate-keys", "{\"schema_version\": 1, \"work_items\": [], \"work_items\": {}}")):
        bad(label, ["write", f"t/{STATE}", text])
    bad("not-utf8", ["latin1", f"t/{STATE}", "{\"a\": \"\u00ff\"}"])
    bad("missing", ["rm", f"t/{STATE}"])
    bad("directory", ["rm", f"t/{STATE}"], ["mkdir", f"t/{STATE}"], tmp=False)
    bad("dangling", ["rm", f"t/{STATE}"], ["symlink", "none", f"t/{STATE}"])
    bad("link-loop", ["rm", f"t/{STATE}"], ["symlink", "WORKFLOW_STATE.json", f"t/{STATE}"])
    read("state-unreadable", managed() + [["chmod", f"t/{STATE}", "000"]])
    read("state-missing-unmanaged", plain())


def items():
    def work(label, items, *steps, **more):
        read(f"item-{label}", managed(items, *steps, **more))

    for label, entry in (("text", "x"), ("null", None), ("list", []), ("number", 1),
                         ("no-phase", {"governing_workflow_version": "2.2"}), ("phase-number", item(3)),
                         ("phase-null", item(None)), ("governing-missing", {"phase": "PLANNING"}),
                         ("governing-int", item(governing=1)),
                         ("governing-list", item(governing=["2.2", None, True, {"a": 1}])),
                         ("governing-text", item(governing="it's\n")), ("unknown-phase", item("BRAND_NEW")),
                         ("odd-phase", item("it's \"x\"")), ("type-number", item(wtype=7)),
                         ("type-null", item(wtype=None)), ("parent", item(parent_work_item_id="p")),
                         ("parent-list", item(parent_work_item_id=[])),
                         ("both-not-text", item(wtype={}, parent_work_item_id=False))):
        work(label, {"a": entry})
    floating = json.dumps(state({"a": item(governing=2.1), "b": item(governing=1.0)}))
    read("item-governing-float", managed(None, ["write", f"t/{STATE}", floating]))
    for label, wid in (("invalid", "Bad/Id"), ("newline", "a\n"), ("traversal", "../../../x"), ("empty", ""),
                       ("long", "a" * 65), ("unicode", "\u00e9'\"")):
        work(f"id-{label}", {wid: item()})
    work("order", {"c": "x", "b": item("LEGACY_READY", "1"), "a": item("NEW"), "d": item("MILESTONE_COMPLETE", "1"),
                   "e": item("PLANNING", "1"), "f": item("PLANNING")}, active_work_item_id="b")
    work("active-not-text", {"a": item()}, active_work_item_id=["a"])


def declarations():
    stage = {"protected_paths": ["b", "a", 1, None, "a"], "protected_prefixes": {"p/": "why", "a/": 1},
             "excluded_paths": "text", "excluded_prefixes": ["z", "y"]}
    full = {"plan_stage": stage, "implementation_stage": {}}

    def declared(label, path, content, phase="IMPLEMENTING", wid="a", **more):
        write = content if isinstance(content, list) and content and content[0] == "STEP" else None
        steps = write[1:] if write else [["write", f"t/{path.format(wid)}",
                                          content if isinstance(content, str) else json.dumps(content)]]
        read(f"declared-{label}", managed({wid: item(phase)}, *steps), **more)

    declared("artifacts", ARTIFACTS, full)
    for label, content in (("not-json", "{"), ("list", "[]"), ("no-stages", "{}"),
                           ("stage-list", {"plan_stage": [], "implementation_stage": "x"}),
                           ("sets-wrong", {"plan_stage": {"protected_paths": 3, "excluded_paths": None}})):
        declared(f"artifacts-{label}", ARTIFACTS, content)
    declared("registry", REGISTRY, {"checkpoints": [{"id": "c2"}, {"id": "c1"}, {"id": 3}, {}, {"id": "c2"}]})
    for label, content in (("not-json", "nope"), ("list", "[]"), ("null", "null"), ("checkpoints-dict", {"checkpoints": {}}),
                           ("checkpoints-null", {"checkpoints": None}), ("checkpoints-mixed", {"checkpoints": [{}, "c"]}),
                           ("no-checkpoints", {"other": 1})):
        declared(f"registry-{label}", REGISTRY, content)
        declared(f"registry-{label}-complete", REGISTRY, content, "MILESTONE_COMPLETE")
    for label, content in (("not-json", "nope"), ("list", "[]"), ("object", {"checkpoints": "anything"})):
        declared(f"mapping-{label}", MAPPING, content)
    declared("mapping-complete", MAPPING, "nope", "MILESTONE_COMPLETE")
    registry = f"t/{REGISTRY.format('a')}"
    declared("registry-directory", REGISTRY, ["STEP", ["mkdir", registry]])
    declared("registry-dangling", REGISTRY, ["STEP", ["symlink", "none", registry]])
    declared("registry-under-a-file", REGISTRY, ["STEP", ["write", "t/docs/ai-workflow/registry", "x"]])
    declared("registry-not-utf8", REGISTRY, ["STEP", ["latin1", registry, "\u00ff"]])
    declared("artifacts-directory", ARTIFACTS, ["STEP", ["mkdir", f"t/{ARTIFACTS.format('a')}"]])
    declared("invalid-id-reads-registry", REGISTRY, {"checkpoints": [{"id": "seen"}]}, wid="Bad")
    declared("newline-id", REGISTRY, "nope", wid="a\n")
    read("declared-checkpoints-of-the-entry", managed(
        {"a": item(checkpoints={"z": 1, "c1": {}}), "b": item(checkpoints=["no"])},
        ["json", f"t/{REGISTRY.format('a')}", {"checkpoints": [{"id": "c1"}, {"id": "a1"}]}]))
    read("declared-problems-order", managed(
        {"b": item("NEW", wtype=1), "a": item()},
        ["write", f"t/{REGISTRY.format('a')}", "x"], ["write", f"t/{MAPPING.format('a')}", "[]"],
        ["write", f"t/{MAPPING.format('b')}", "x"], ["write", f"t/{CONFIG}", "x"]))
    read("plan-inputs", managed(
        {"b": item(), "a": item(), "c": item(), "d": item(), "Bad": item()},
        ["write", ".gitignore", ""], ["write", "t/.ai-review/a/plan-inputs/x", "x"],
        ["write", "t/.ai-review/c/plan-inputs", "file"], ["symlink", "../a", "t/.ai-review/d"],
        ["write", "t/.ai-review/Bad/plan-inputs/x", "x"]))


def config_files():
    for label, content in (("not-json", "{"), ("list", "[]"), ("text", "\"x\""), ("number", "1"), ("float", "1.5"),
                           ("null", "null"), ("bool", "true"), ("no-default", "{}"),
                           ("default-null", "{\"default_workflow_version\": null}"),
                           ("default-number", "{\"default_workflow_version\": 2.2}"),
                           ("default-list", "{\"default_workflow_version\": []}"),
                           ("default-any", "{\"default_workflow_version\": \"9 \\u00e9\"}")):
        read(f"config-{label}", managed(None, ["write", f"t/{CONFIG}", content]))
    read("config-not-utf8", managed(None, ["latin1", f"t/{CONFIG}", "\u00ff"]))
    read("config-directory", managed(None, ["rm", f"t/{CONFIG}"], ["mkdir", f"t/{CONFIG}"]))
    read("config-dangling", managed(None, ["rm", f"t/{CONFIG}"], ["symlink", "none", f"t/{CONFIG}"]))
    read("config-absent", managed(None, ["rm", f"t/{CONFIG}"]))
    read("gate-policy", managed(None, ["write", f"t/{POLICY}", "not read"]))
    read("gate-policy-directory", managed(None, ["mkdir", f"t/{POLICY}"]))
    read("gate-policy-dangling", managed(None, ["symlink", "none", f"t/{POLICY}"]))


def records():
    def record(label, content, *steps, **more):
        read(f"record-{label}", managed(None, ["write", f"t/{RECORD}", content], *steps), **more)

    record("not-json", "{")
    record("list", "[]")
    record("newer", json.dumps(INSTALLED | {"schema_version": 2}), tmp=False)
    record("older", json.dumps(INSTALLED | {"schema_version": 0}))
    record("no-version", "{\"schema_version\": 1}")
    record("bad-source", json.dumps(INSTALLED | {"source": 1}))
    record("bad-pairs", json.dumps(INSTALLED | {"managed": [["a"]]}))
    record("bad-map", json.dumps(INSTALLED | {"managed": 1}))
    record("digits-4301", "9" * 4301)
    read("record-directory", managed(None, ["rm", f"t/{RECORD}"], ["mkdir", f"t/{RECORD}"]))
    read("record-unreadable", managed() + [["chmod", f"t/{RECORD}", "000"]])
    read("record-dangling", managed(None, ["rm", f"t/{RECORD}"], ["symlink", "none", f"t/{RECORD}"]))

    templates = [["rm", f"t/{STATE}"], ["rm", f"t/{CONFIG}"], ["rm", f"t/{MILESTONE}"]]

    def data(label, *steps, base=None):
        case(f"holds-{label}", "holds_data", "t", world=(managed() if base is None else base) + list(steps))

    data("all")
    data("one", *templates[:2])
    data("dangling-template", *templates, ["symlink", "none", f"t/{STATE}"])
    data("record-only", *templates)
    data("unread-record-history", *templates, ["write", f"t/{RECORD}", "{"])
    data("no-record", *templates, ["rm", "t/.workflow-manager"])
    never = plain("t", ["write", f"t/{RECORD}", "{"])
    data("never-held", base=never)
    data("unborn", base=[["write", f"t/{RECORD}", "{"], ["repo", "t", "empty"]])
    data("not-a-repository", base=[["write", f"t/{RECORD}", "{"]])
    data("detached-never-held", ["git", "t", "checkout", "-q", "--detach"], base=never)
    data("broken-head", ["write", "t/.git/HEAD", "ref: refs/heads/..bad\n"], base=never)
    data("head-is-a-tag-of-nothing", ["write", "t/.git/refs/heads/main", "0" * 39 + "1\n"], base=never)
    for label, when, reply in (("head-fails", "rev-parse", {"exit": 128}), ("listing-fails", "ls-tree", {"exit": 1}),
                               ("symbolic-ref-fails", "symbolic-ref", {"exit": 1}),
                               ("symbolic-ref-blank", "symbolic-ref", {"stdout": " \n"}),
                               ("show-ref-fails", "show-ref", {"exit": 2})):
        born = when in ("rev-parse", "ls-tree")
        base = never if born else [["write", f"t/{RECORD}", "{"], ["repo", "t", "empty"]]
        data(label, *stand_in(answer(when, **reply), ), base=base)
    read("data-missing-templates", managed() + templates)


# ------------------------------------------------------------------- Git facts

def commit(message, name="file", target="t"):
    return [["write", f"{target}/{name}", message], ["git", target, "add", "-A"],
            ["git", target, "commit", "-q", "-m", message]]


def git_facts():
    base = managed({"a": item()})
    read("clean", base)
    read("relative-and-normalised", base, "./t//")
    read("below-the-root", managed({"a": item()}, target="t/sub")[:-1] + [["repo", "t"]], "t/sub")
    read("unstaged", base + [["write", f"t/{MILESTONE}", "more\n"]])
    read("staged", base + [["write", f"t/{MILESTONE}", "more\n"], ["git", "t", "add", "-A"]])
    read("untracked", base + [["write", "t/new", "x"]])
    read("untracked-directory", base + [["write", "t/new/x", "x"]])
    read("deleted", base + [["rm", f"t/{MILESTONE}"]])
    read("ignored", base + [["write", "t/.git/info/exclude", "new\n"], ["write", "t/new", "x"]])
    read("status-config", base + [["write", "gitconfig", "[status]\n\tshowUntrackedFiles = no\n"],
                                  ["write", "t/new", "x"]])
    read("no-commits", managed({"a": item()})[:-1] + [["repo", "t", "empty"]])
    read("detached", base + [["git", "t", "checkout", "-q", "--detach"]])
    read("not-a-repository", managed()[:-1])
    read("missing-target", [], "nothing")
    read("target-is-a-file", [["write", "t", "x"]])
    read("unmanaged", plain())
    read("bare", plain("o") + [["git", ".", "clone", "-q", "--bare", "o", "t"]])
    read("broken-git-directory", managed()[:-1] + [["mkdir", "t/.git"]])
    read("git-missing", base + [["env", "PATH", "{W}/nothing"]])

    for label, message in (
            ("retirement", "x\n\nWorkflow-Legacy-Retirement: a"), ("activation", "x\n\nWorkflow-Activation: 2.2"),
            ("activation-spaced", "x\n\nWorkflow-Activation: 2.2 \t"), ("activation-other", "x\n\nWorkflow-Activation: 2.22"),
            ("activation-body", "Workflow-Activation: 2.2\n\nmore"), ("indented", "x\n\n Workflow-Activation: 2.2"),
            ("both", "x\n\nWorkflow-Legacy-Retirement: a\nWorkflow-Activation: 2.2")):
        read(f"trailer-{label}", base + commit(message) + commit("later"))
    read("trailer-other-branch", base + [["git", "t", "checkout", "-q", "-b", "side"]]
         + commit("x\n\nWorkflow-Activation: 2.2") + [["git", "t", "checkout", "-q", "main"]])
    read("trailer-config", base + commit("x\n\nWorkflow-Activation: 2.2")
         + [["write", "gitconfig", "[log]\n\tshowSignature = true\n\tdecorate = full\n[grep]\n\tpatternType = fixed\n"]])

    origin = managed(target="o") + commit("x\n\nWorkflow-Activation: 2.2", target="o") + commit("tip", target="o")
    read("shallow", origin + [["git", ".", "clone", "-q", "--depth", "1", "file://{W}/o", "t"]])
    for label, key, value in (("extension", "extensions.partialClone", "origin"),
                              ("promisor", "remote.origin.promisor", "false"),
                              ("filter-spec", "remote.a.b.partialclonefilter", "blob:none"),
                              ("empty", "remote.origin.promisor", "")):
        read(f"partial-{label}", base + [["git", "t", "config", key, value]])
        case(f"detect-partial-{label}", "detect_partial_clone", "t", world=base + [["git", "t", "config", key, value]])
    # Which Git commands run: no status and no log of a partial clone, nor when the detection fails.
    partial = base + [["git", "t", "config", "extensions.partialClone", "origin"]]
    case("read-partial-git-calls", "read_repository", "t", world=partial + stand_in(log=True), log=True)
    for label, reply in (("failed", {"exit": 128}), ("timed-out", {"sleep": 12})):
        case(f"read-partial-detection-{label}-git-calls", "read_repository", "t", log=True,
             world=base + stand_in(answer("extensions.partialClone", **reply), log=True))
    case("detect-partial-no", "detect_partial_clone", "t", world=base)
    case("detect-partial-no-repository", "detect_partial_clone", "t", world=[["mkdir", "t"]])

    worktree = base + [["git", "t", "worktree", "add", "-q", "{W}/linked", "-b", "side"]]
    read("worktrees", worktree)
    read("linked-worktree", worktree + [["write", f"t/.git/{CLAIMS}/a.amendment.json", "{}"]], "linked")
    read("worktree-path-with-newline", base + [["git", "t", "worktree", "add", "-q", "b:{W}/l\nworktree x", "-b", "s"]])
    claims = f"t/.git/{CLAIMS}"
    read("witnesses", base + [["write", within(claims, name), "x"] for name in (
        "b.amendment.json", "a.amendment.json", ".amendment.json", "c.json", "b:\u00ff.amendment.json",
        "b:\u00ee\u0080\u0080.amendment.json", "d.AMENDMENT.json", "e\n.amendment.json")]
        + [["mkdir", f"{claims}/dir.amendment.json"], ["symlink", "none", f"{claims}/link.amendment.json"]])
    read("witnesses-file-for-directory", base + [["write", claims, "x"]])
    read("witnesses-unlistable", base + [["write", f"{claims}/a.amendment.json", "x"], ["chmod", claims, "000"]])

    submodule = plain("o") + base + [["git", "t", "-c", "protocol.file.allow=always", "submodule", "add", "-q",
                                      "{W}/o", "sub"], ["git", "t", "commit", "-q", "-m", "sub"]]
    read("submodule", submodule)
    read("submodule-edited", submodule + [["write", "t/sub/README.md", "edited\n"], ["write", "t/sub/new", "x"]])
    read("submodule-moved", submodule + [["write", "t/sub/README.md", "edited\n"], ["git", "t/sub", "commit", "-q",
                                                                                     "-am", "moved"]])

    failing = (("worktree", ["worktree"], {"exit": 1}), ("git-dir", ["--git-dir"], {"exit": 128}),
               ("common-dir", ["--git-common-dir"], {"exit": 128}), ("common-dir-blank", ["--git-common-dir"], {"stdout": "\n"}),
               ("partial", ["extensions.partialClone"], {"exit": 2}),
               ("partial-regexp", ["--get-regexp", r"^remote\..*\.(promisor|partialclonefilter)$"], {"exit": 128}),
               ("status", ["status"], {"exit": 128}), ("status-not-utf8", ["status"], {"stdout": "?? \u00ff\n"}),
               ("head", ["--verify"], {"exit": 128}), ("log", ["log"], {"exit": 128}),
               ("activation-log", [r"--grep=^Workflow-Activation: 2\.2[[:space:]]*$"], {"exit": 1}))
    for label, when, reply in failing:
        read(f"git-fails-{label}", base + stand_in(answer(*when, **reply), log=False))
    selected = [["write", "gitconfig", "[filter \"x\"]\n\tclean = cat\n"], ["write", "t/.gitattributes", "* filter=x\n"]]
    case("read-git-calls", "read_repository", "t", world=base + selected[:1] + stand_in(log=True), log=True)
    case("read-git-calls-filtered", "read_repository", "t", world=base + selected + stand_in(log=True), log=True)
    case("protected-git-calls", "protected_set", "t", world=base + stand_in(log=True), tmp=True, log=True)


def filters():
    def filtered(label, *steps, config="[filter \"lfs\"]\n\tclean = false\n\tprocess = false\n", names=("f",),
                 target="t", **more):
        files = [["write", within("t", name), "tracked\n"] for name in names]
        read(f"filter-{label}", managed({}, *files, *more.pop("before", ()), ["mkdir", "t/sub"]) + [
            ["write", "gitconfig", config], *steps], target, **more)

    attributes = [["write", "t/.git/info/attributes", "f filter=lfs\n"]]
    filtered("unselected")
    filtered("unselected-dirty", ["write", "t/new", "x"])
    filtered("selected", *attributes)
    filtered("selected-in-attributes", before=[["write", "t/.gitattributes", "f filter=lfs\n"]])
    filtered("selected-by-core-attributes", ["write", "attrs", "f filter=lfs\n"],
             ["git", "t", "config", "core.attributesFile", "{W}/attrs"])
    filtered("other-driver", ["write", "t/.git/info/attributes", "f filter=other\n"])
    filtered("unset", ["write", "t/.git/info/attributes", "f -filter\n"])
    filtered("untracked-selected", ["write", "t/new", "x"], ["write", "t/.git/info/attributes", "new filter=lfs\n"])
    filtered("smudge-only", *attributes, config="[filter \"lfs\"]\n\tsmudge = false\n")
    filtered("dotted-driver", ["write", "t/.git/info/attributes", "f filter=a.b\n"],
             config="[filter \"a.b\"]\n\tclean = false\n")
    filtered("no-driver-name", *attributes, config="[filter]\n\tclean = false\n")
    filtered("value-over-lines", *attributes, config="[filter \"lfs\"]\n\tclean = \"a\\nfilter.x.clean\"\n")
    filtered("repository-config", *attributes, ["git", "t", "config", "filter.lfs.clean", "false"], config="")
    filtered("from-below", ["write", "t/.git/info/attributes", "f filter=lfs\n"], target="t/sub")
    for label, name, pattern in (("not-utf8", "b:caf\u00e9.txt", "\"caf\\351.txt\""), ("carriage-return", "a\rb", "\"a\\rb\""),
                                 ("newline", "a\nlfs", "\"a\\nlfs\""), ("quote", "q\"x y", "\"q\\\"x y\""),
                                 ("crlf", "a\r\nb", "\"a\\r\\nb\"")):
        filtered(label, ["write", "t/.git/info/attributes", f"{pattern} filter=lfs\n"], names=(name,))
        filtered(f"{label}-unselected", ["write", "t/.git/info/attributes", "other filter=lfs\n"], names=(name,))
    empty = [["repo", "t", "empty"], ["write", "gitconfig", "[filter \"lfs\"]\n\tclean = false\n"]]
    read("filter-nothing-tracked", empty)
    for label, when, reply in (("config-fails", "^filter\\..*\\.(clean|process)$", {"exit": 2}),
                               ("config-killed", "^filter\\..*\\.(clean|process)$", {"signal": 9}),
                               ("listing-fails", "ls-files", {"exit": 128}), ("check-attr-fails", "check-attr", {"exit": 128})):
        filtered(label, *stand_in(answer(when, **reply), log=False))


# ------------------------------------------------------ read-only destinations

OUTSIDE = {"HOME": "{W}/home", "TMPDIR": "{W}/tmp"}


#: The plan cases whose answer holds no path below the temporary directory.
NO_ROOT = {"common-dir-fails", "dot-git-above-no-repository", "dot-git-dangling-above", "dot-git-empty-directory", "dot-git-file-points-nowhere", "git-dir-blank", "git-dir-fails", "git-missing", "git-missing-plain", "no-temporary-directory", "outside-git-fails", "outside-git-finds-one", "outside-git-killed", "outside-git-stderr-not-utf8", "target-with-parent"}


def plan(label, steps, environ=None, target="t", cache="{W}/cache", versions=(), **more):
    case(f"plan-{label}", "plan_destinations", cache, OUTSIDE if environ is None else environ, target,
         list(versions), world=[["mkdir", "tmp"], *steps], tmp=label not in NO_ROOT, **more)


def destinations():
    repo = plain()
    plan("plain", repo)
    plan("not-a-repository", [["mkdir", "t"]])
    plan("missing-target", [])
    plan("target-is-a-file", [["write", "t", "x"]])
    plan("target-below-the-root", plain("t", ["mkdir", "t/sub/deeper"]), target="t/sub/deeper", cache="{W}/t/cache")
    plan("target-through-a-link", repo + [["symlink", "t", "link"]], target="link")
    plan("target-with-parent", repo + [["mkdir", "a"], ["symlink", "{W}/a", "t/out"]], target="t/out/../t")
    plan("target-inside-another", plain("outer", ["write", "outer/inner/f", "x"]), target="outer/inner",
         cache="{W}/outer/cache")
    plan("target-is-the-git-directory", repo, target="t/.git", cache="{W}/t/.git/cache")
    plan("bare", plain("o") + [["git", ".", "clone", "-q", "--bare", "o", "t"]], cache="{W}/t/objects/c")
    worktree = repo + [["git", "t", "worktree", "add", "-q", "{W}/linked", "-b", "side"]]
    plan("worktree-outside", worktree, target="linked")
    plan("worktree-common-directory", worktree, target="linked", cache="{W}/t/.git/cache")
    plan("worktree-git-directory", worktree, target="linked", cache="{W}/t/.git/worktrees/linked/c")
    plan("worktree-main-tree", worktree, target="linked", cache="{W}/t/cache")
    submodule = plain("o") + repo + [["git", "t", "-c", "protocol.file.allow=always", "submodule", "add", "-q",
                                      "{W}/o", "sub"]]
    plan("submodule-modules", submodule, target="t/sub", cache="{W}/t/.git/modules/sub/c")
    plan("submodule-superproject", submodule, target="t/sub", cache="{W}/t/c")
    plan("separate-git-directory", [["write", "t/f", "x"], ["repo", "t"], ["git", "t", "init", "-q",
                                     "--separate-git-dir", "{W}/away"]], cache="{W}/away/c")

    plan("cache-inside", repo, cache="{W}/t/cache", versions=["1.0.0"])
    plan("cache-is-the-target", repo, cache="{W}/t")
    plan("cache-relative", repo, cache="t/a/b")
    plan("cache-relative-to-directory", repo + [["cwd", "t"]], target=".", cache="c")
    plan("cache-parent-steps", repo, cache="{W}/cache/../t/c")
    plan("cache-beside", repo, cache="{W}/t-cache")
    plan("cache-through-a-link", repo + [["symlink", "{W}/t", "link"]], cache="link/c")
    plan("cache-link-out", repo + [["mkdir", "away"], ["symlink", "{W}/away", "t/out"]], cache="t/out")
    plan("cache-link-then-parent", repo + [["mkdir", "t/deep"], ["symlink", "{W}/t/deep", "link"]], cache="link/../c")
    plan("cache-link-loop", repo + [["symlink", "loop", "loop"]], cache="loop/c")
    for label, environ in (("environment", {"WORKFLOW_MANAGER_RELEASE_CACHE": "{W}/t/c"}),
                           ("xdg", {"XDG_CACHE_HOME": "{W}/t"}), ("home", {"HOME": "{W}/t"})):
        plan(f"cache-from-{label}", repo, OUTSIDE | environ, cache=None)
    plan("cache-empty-option", repo, OUTSIDE | {"WORKFLOW_MANAGER_RELEASE_CACHE": "{W}/t/c"}, cache="")

    versions = ["1.0.0", "2.0.0"]
    plan("entries-absent", repo, versions=versions)
    plan("entry-clean", repo + [["write", "cache/1.0.0/tree/a", "x"], ["write", "cache/2.0.0.lock", ""]], versions=versions)
    plan("lock-into-target", repo + [["symlink", "{W}/t/lock", "cache/2.0.0.lock"]], versions=versions)
    plan("entry-into-target", repo + [["symlink", "{W}/t", "cache/1.0.0"]], versions=versions)
    plan("entry-link-outside", repo + [["write", "away/a", "x"], ["symlink", "none", "away/dangling"],
                                       ["symlink", "{W}/away", "cache/1.0.0"]], versions=versions)
    plan("entry-holds-a-link", repo + [["write", "cache/1.0.0/a", "x"], ["symlink", "a", "cache/1.0.0/tree/deep/l"]],
         versions=versions)
    plan("entry-holds-a-directory-link", repo + [["symlink", "{W}/t", "cache/2.0.0/tree"]], versions=versions)
    plan("entry-link-not-utf8", repo + [["symlink", "a", "b:cache/1.0.0/\u00ff"]], versions=["1.0.0"])
    plan("entry-unlistable", repo + [["symlink", "a", "cache/1.0.0/sub/l"], ["chmod", "cache/1.0.0/sub", "000"]],
         versions=["1.0.0"])
    plan("entry-is-a-file", repo + [["write", "cache/1.0.0", "x"]], versions=["1.0.0"])
    plan("version-with-parent", repo, versions=["../t/x"])
    plan("version-empty", repo + [["symlink", "a", "cache/l"]], versions=[""])
    plan("cache-before-temporary", repo, {"TMPDIR": "{W}/t"}, cache="{W}/t/c")

    for name in ("TMPDIR", "TEMP", "TMP"):
        plan(f"{name.lower()}-inside", repo, {name: "{W}/t"})
    plan("temp-inside-after-a-good-one", repo, OUTSIDE | {"TMP": "{W}/t/x"})
    plan("tmpdir-named-first", repo, {"TMP": "{W}/t/b", "TMPDIR": "{W}/t/a"})
    plan("tmpdir-relative-inside", repo, {"TMPDIR": "t/./x"})
    plan("tmpdir-link-inside", repo + [["symlink", "{W}/t", "link"]], {"TMPDIR": "link"})
    plan("tmpdir-not-utf8-inside", repo, {"TMPDIR": "b:t/\u00ff//"})
    plan("tmpdir-is-the-git-directory", worktree, {"TMPDIR": "{W}/t/.git"}, target="linked")
    plan("tmpdir-missing", repo, {"TMPDIR": "{W}/none", "TEMP": "{W}/tmp"})
    plan("tmpdir-is-a-file", repo + [["write", "f", "x"]], {"TMPDIR": "{W}/f", "TEMP": "{W}/tmp"})
    for label, mode in (("not-writable", "500"), ("not-searchable", "600"), ("writable", "300")):
        plan(f"tmpdir-{label}", repo + [["chmod", "tmp", mode]], {"TMPDIR": "{W}/tmp", "TEMP": "{W}"})
    plan("tmpdir-empty", repo, {"TMPDIR": "", "TEMP": "{W}/tmp"})
    plan("tmpdir-relative", repo, {"TMPDIR": "tmp"})
    plan("tmpdir-unset", repo, {"HOME": "{W}/home"})
    plan("tmpdir-unusable", repo, {"TMPDIR": "{W}/none"})

    def answers(git_dir, common, **more):
        return repo + stand_in(answer("--absolute-git-dir", **git_dir), answer("--git-common-dir", **common),
                               log=False, **more)

    good = {"stdout": "{W}/t/.git\n"}
    plan("no-temporary-directory", answers({"stdout": "/tmp\n"}, {"stdout": "/var/tmp\n"}) + [["cwd", "t"]],
         {"HOME": "/nowhere"}, target=".", cache="/nowhere")
    plan("git-dir-fails", answers({"exit": 128}, good))
    plan("git-dir-blank", answers({"stdout": "\n"}, good))
    plan("common-dir-fails", answers(good, {"exit": 128}))
    plan("git-dir-missing", answers({"stdout": "{W}/none\n"}, good))
    plan("common-dir-is-a-file", answers(good, {"stdout": "{W}/t/README.md\n"}))
    plan("common-dir-relative", answers(good, {"stdout": "../away\n"}) + [["mkdir", "away"]], cache="{W}/away/c")
    plan("common-dir-bytes-kept", answers(good, {"stdout": "{W}/odd \r\n"}) + [["mkdir", "b:odd \r"]],
         cache="b:{W}/odd \r/c")
    plan("common-dir-not-utf8", answers(good, {"stdout": "{W}/\u00ff\n"}), cache="{W}/c")
    plan("same-directories", answers(good, good))
    nowhere = [["mkdir", "t"]]
    for label, reply in (("answers-no-repository", {"exit": 128}), ("fails", {"exit": 1}),
                         ("stderr-not-utf8", {"exit": 128, "stderr": "fatal: \u00ff"}),
                         ("finds-one", {"stdout": ".git\n"}), ("killed", {"signal": 9})):
        plan(f"outside-git-{label}", nowhere + stand_in(answer("rev-parse", **reply), log=False))
    plan("dot-git-above-no-repository", [["mkdir", "a/t"], ["write", "a/.git", "junk"]], target="a/t")
    plan("dot-git-dangling-above", [["mkdir", "a/t"], ["symlink", "none", "a/.git"]], target="a/t")
    plan("dot-git-file-points-nowhere", [["write", "t/.git", "gitdir: {W}/none\n"]])
    plan("dot-git-empty-directory", [["mkdir", "t/.git"]])
    plan("git-missing", repo + [["env", "PATH", "{W}/nothing"]])
    plan("git-missing-plain", nowhere + [["env", "PATH", "{W}/nothing"]])
    case("protected-worktree", "protected_set", "linked", world=worktree, tmp=True)
    case("protected-plain", "protected_set", "t", world=nowhere, tmp=True)
    case("protected-refused", "protected_set", "t", world=[["mkdir", "t/.git"]])
    case("git-path-relative", "git_path", "t/sub", "--git-common-dir", world=plain("t", ["mkdir", "t/sub"]))
    case("git-path-absolute", "git_path", "t", "--absolute-git-dir", world=repo, tmp=True)
    case("git-path-none", "git_path", "t", "--git-common-dir", world=nowhere)


def refused_by_the_port():
    """What the port's JSON reader refuses and Python reads (defects/m6.toml)."""
    deep = "[" * 1001 + "]" * 1001
    surrogate = "{\"schema_version\": 1, \"work_items\": {}, \"x\": \"\\ud800\"}"
    for label, text, defect in (("deep", deep, "DIV-NESTING"), ("lone-surrogate", surrogate, "DIV-LONE-SURROGATE")):
        read(f"state-{label}", managed(None, ["write", f"t/{STATE}", text]), defect=defect)


def build():
    for group in (versions, commands, paths, environments, runner, work_in_flight, state_files, items, declarations,
                  config_files, records, git_facts, filters, destinations, refused_by_the_port):
        group()


def write(folder):
    for name, spec in FOUND.items():
        target = folder / name
        target.mkdir(parents=True, exist_ok=True)
        (target / "case.json").write_text(json.dumps(spec, indent=2) + "\n", "utf-8")


def contents(folder):
    return {path.parent.name: path.read_bytes() for path in folder.glob("m6-*/case.json")}


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true")
    options = parser.parse_args()
    build()
    if not options.check:
        write(CASES)
        return 0
    with tempfile.TemporaryDirectory() as folder:
        write(Path(folder))
        ours, committed = contents(Path(folder)), contents(CASES)
    different = sorted(name for name in ours.keys() | committed.keys() if ours.get(name) != committed.get(name))
    print("\n".join(different) or f"{len(FOUND)} cases are as generated")
    return 1 if different else 0


if __name__ == "__main__":
    sys.exit(main())
