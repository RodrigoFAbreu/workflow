#!/usr/bin/env python3
"""Write the m15-* cases: the scenarios of the finished commands' tests that no earlier case had.

    gen_m15_cases.py           write every case.json
    gen_m15_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record`. Each case is a command line
run through `fixtures/run_case.py`. A case with several commands starts with one that is always the
same, so that every command after it is printed with its own exit status.
"""
import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import gen_m7_cases as m7  # noqa: E402
import gen_m9a_cases as m9a  # noqa: E402
import gen_m13_cases as m13  # noqa: E402

COMPONENT = Path(__file__).resolve().parent.parent
CASES = COMPONENT / "cases"
ORACLE = "{ORACLE}"
MANAGER = "{RUST_TARGET}/workflow-manager"
PYTHON = ["{PYTHON}", "-s", "-S", "-B", "{COMPONENT}/adapters/manager_cli.py"]
PINS = "{COMPONENT}/fixtures/pins.json"
NO_PINS = "{COMPONENT}/fixtures/m9a_no_pins.json"
VERSION = "1.23.4"
FOUND = {}

STATE = "docs/ai-workflow/WORKFLOW_STATE.json"
CONFIG = "docs/ai-workflow/WORKFLOW_CONFIG.json"
MILESTONE = "docs/ACTIVE_MILESTONE.md"
TEMPLATES = (STATE, CONFIG, MILESTONE)
RECORD = ".workflow-manager/installation.json"
REGISTRY = "docs/ai-workflow/registry"

SOURCES = ["--source", "90.1.0", "--source", "90.2.0"]
CACHED = ["--cache", "90.1.0", "--cache", "90.2.0", *SOURCES]
#: Installed at 90.1.0, with the newer release to update to.
OLD = [*CACHED, "--target", "installed-90.1.0"]
#: Installed at the newest release.
NEW = [*CACHED, "--target", "updated-90.2.0"]
PLAIN = [*CACHED, "--target", "plain"]

DOCTOR = ["doctor", "target"]
DRY = ["update", "target", "--dry-run"]
READS = (["status", "target"], ["verify", "target"], DOCTOR, DRY)
#: The command in front of several: it reads one missing folder.
FIRST = ["status", "nothing"]


# ------------------------------------------------------------------- steps

def step(*parts):
    return ["--step", json.dumps(list(parts))]


def then(*parts):
    return ["--then", json.dumps(list(parts))]


def write(path, text, root="target/"):
    return step("write", root + path, text)


def append(path, text="# mine\n"):
    return step("append", f"target/{path}", text)


def remove(path):
    return step("remove", f"target/{path}")


def mkdir(path):
    return step("mkdir", f"target/{path}")


def locked(path, mode):
    """A mode that the recording cannot hold is undone after the command."""
    return [*step("chmod", f"target/{path}", mode), "--restore", f"target/{path}"]


COMMIT = step("commit")


def git(*words):
    return step("git", *words)


def shell(script):
    """A shell script at the top of target/, run by Git as an alias."""
    return git("-c", "alias.x=!sh", "x", "-c", script)


def record(**changes):
    return step("record", changes)


def release(version):
    """A further synthetic release in the source."""
    return step("release", version)


def bootstrapped(version, changes):
    """Commands that install a further synthetic release and then change it. Nothing is committed:
    the record holds the time and the directory of its own run."""
    return [run("--release-version", version, "bootstrap", "target"),
            *[["step", *json.loads(change)] for change in changes[1::2]]]


def item(phase="PLANNING", governing="2.2", kind="process"):
    return {"phase": phase, "governing_workflow_version": governing, "work_item_type": kind,
            "parent_work_item_id": None}


def state(items, **extra):
    found = {"schema_version": 1, "active_work_item_id": None, "work_items": items} | extra
    return write(STATE, json.dumps(found, indent=2) + "\n")


def config(default="2.2"):
    found = {"schema_version": 1, "default_workflow_version": default, "supported_versions": ["1", "2.1", "2.2"]}
    return write(CONFIG, json.dumps(found, indent=2) + "\n")


DECLARED = json.dumps({"plan_stage": {"protected_prefixes": ["docs/ai-workflow/"]},
                       "implementation_stage": {"protected_prefixes": ["scripts/"]}})


def declarations(name, text=DECLARED):
    return write(f"{REGISTRY}/{name}-artifacts.json", text)


def item_a(text=DECLARED, phase="IMPLEMENTING"):
    found = [*state({"item-a": item(phase)})]
    if text is not None:
        found += declarations("item-a", text)
    return [*found, *COMMIT]


# ------------------------------------------------------------------- cases

def case(label, setup, *commands, pins=None, env=(), alone=False, snapshot=True, tree=ORACLE,
         manager_version=VERSION):
    """One command is the case itself; several follow FIRST. A command that starts with "!" may
    write; the others are checked to change nothing. `alone` keeps the first of several as the
    case's own. Without `snapshot` nothing is checked: an unreadable file cannot be. `tree` holds
    Python's Manager. `manager_version` is that of the Rust one, None for a build without one."""
    name = f"m15-{label}"
    assert name not in FOUND, name
    python, ours = PYTHON, [MANAGER]
    if pins:
        python = [*PYTHON, "--pins", pins]
        ours = [MANAGER + "-parity-cli", "--pins", pins]
        if manager_version is not None:
            ours += ["--manager-version", manager_version]
    commands = [list(command) for command in commands]
    if len(commands) > 1 and not alone:
        commands.insert(0, FIRST)
    if not snapshot:
        commands = [command if command[0] in ("!", "step") else ["!", *command] for command in commands]
    first, *rest = commands
    options = [*setup]
    for assignment in env:
        options += ["--env", assignment]
    if first[0] == "!":
        first = first[1:]
    else:
        options.append("--still")
    for command in rest:
        if command[0] == "step":
            options += then(*command[1:])
        elif command[0] == "!":
            options += then("run", *command[1:])
        else:
            options += then("still", *command)
    start = ["{PYTHON}", "{COMPONENT}/fixtures/run_case.py", "--scrub", *options]
    FOUND[name] = {"id": name, "kind": "cli", "cwd_tree": True, "argv": {
        "python": [*start, "--program", str(len(python) + 1), "--", *python, tree, *first],
        "rust": [*start, "--program", str(len(ours)), "--", *ours, *first]}}


def run(*words):
    return ["!", *words]


# ------------------------------------------------------------------- test_doctor_cli.py

def doctor_cli_cases():
    case("doctor-clean", NEW, DOCTOR)
    case("doctor-untracked", [*NEW, *write("scratch.txt", "dirty\n")], DOCTOR)
    # The installed release cannot be resolved: only the newer one is cached.
    only = ["--cache", "90.2.0", "--target", "installed-90.1.0"]
    case("doctor-installed-unresolvable", only, DOCTOR, DRY)
    case("dry-unresolvable-drift", [*only, *append("scripts/parity_state.py"), *COMMIT], DRY)
    case("doctor-state-broken", [*OLD, *write(STATE, "{broken"), *COMMIT], DOCTOR, DRY)

    # The retired "2.1" default.
    old = [*PLAIN, *release("2.9.2")]
    case("retired-2.9.2-from-2.9.2", old, *bootstrapped("2.9.2", config("2.1")),
         ["--release-version", "2.9.2", "doctor", "target"], pins=NO_PINS)
    case("retired-2.10.0-from-2.9.2", [*old, *release("2.10.0")], *bootstrapped("2.9.2", config("2.1")),
         ["--release-version", "2.10.0", "doctor", "target"], ["--release-version", "2.10.0", *DRY], pins=NO_PINS)
    case("retired-installed-2.10.0", [*PLAIN, *release("2.10.0")], *bootstrapped("2.10.0", config("2.1")),
         ["--release-version", "2.10.0", "doctor", "target"], pins=NO_PINS)
    case("retired-quiet-2.2", NEW, DOCTOR)
    case("retired-config-missing", [*OLD, *remove(CONFIG), *COMMIT], DOCTOR, DRY)
    case("retired-config-invalid", [*OLD, *write(CONFIG, "{not json"), *COMMIT], DOCTOR, DRY)
    case("retired-dry-run", [*OLD, *record(workflow_version="2.9.2"), *config("2.1"), *COMMIT], DRY, DOCTOR)

    # The printed commands: clean, dirty, drifted and legacy.
    legacy = state({"old-item": item("LEGACY_READY", "1", "product")})
    weird = "my repo $x;y 'q'"
    moved = step("move", "target", weird)
    both = (["doctor", weird], ["update", weird, "--dry-run"])
    for label, setup in {"clean": [], "dirty": write("scratch.txt", "x\n"),
                         "drift": [*write("scripts/parity_state.py", "# edited\n"), *COMMIT],
                         "legacy": [*legacy, *COMMIT]}.items():
        case(f"printed-{label}", [*OLD, *setup, *moved], *both)
    case("printed-legacy-older-target", [*OLD, *release("2.8.0"), *legacy, *COMMIT],
         ["--release-version", "2.8.0", "doctor", "target"])
    case("printed-partial-clone", [*OLD, *git("config", "extensions.partialClone", "origin")], DOCTOR)
    # The undo that doctor prints, after an update that added a file.
    case("printed-undo", OLD, DOCTOR, run("update", "target"),
         ["step", "git", "restore", "--source=HEAD", "--staged", "--worktree", "--", "."],
         ["status", "target"], DOCTOR)


# ------------------------------------------------------------------- test_operator_ux.py

MANIFEST = json.loads((COMPONENT / "fixtures/releases/90.2.0/workflow-90.2.0.manifest.json").read_text("utf-8"))


def manifest(version="90.2.0", change=None):
    """--unpack 90.2.0 with another manifest.json in release/."""
    found = json.loads(json.dumps(MANIFEST)) | {"workflow_version": version}
    if change:
        found = change(found)
    return [*write("manifest.json", json.dumps(found, indent=1) + "\n", "release/")]


def artifact(**changes):
    def change(found):
        found["artifacts"][0].update(changes)
        return found
    return change


def replaced(**changes):
    return lambda found: found | changes


def without(name):
    return lambda found: {key: value for key, value in found.items() if key != name}


MUTATIONS = {
    "version-list": replaced(workflow_version=[1]), "version-object": replaced(workflow_version={"a": 1}),
    "version-null": replaced(workflow_version=None), "version-empty": replaced(workflow_version=""),
    "version-number": replaced(workflow_version=7), "version-true": replaced(workflow_version=True),
    "manifest-null": lambda found: None, "manifest-list": lambda found: [],
    "artifacts-null": replaced(artifacts=None), "artifacts-object": replaced(artifacts={}),
    "record-not-a-mapping": replaced(artifacts=["x"]), "templates-missing": without("templates"),
    "upstream-missing": without("upstream"), "location-number": artifact(location=7),
    "location-null": artifact(location=None),
}

DIRECTORY = ["--release-dir", "release"]
TRUNCATED = write(RECORD, "{ truncated")
NO_CONFIG = remove(CONFIG)
#: An uninstalled repository that still holds Workflow data.
LEFT = remove(".workflow-manager")


def bytes_at(path):
    return shell(f"printf '\\377\\376' > {path}")


def target_rows():
    case("target-missing", CACHED, ["bootstrap", "nowhere"])
    case("target-missing-hyphen", CACHED, ["bootstrap", "--", "-repo"])
    hyphen = [*PLAIN, *step("move", "target", "-repo")]
    case("target-hyphen", hyphen, ["status", "--", "-repo"], run("bootstrap", "--", "-repo"),
         ["verify", "--", "-repo"])
    case("target-not-git", [*PLAIN, "--no-git"], ["bootstrap", "target"])
    case("target-below-a-repository", [*PLAIN, *mkdir("sub")], ["bootstrap", "target/sub"])
    case("target-managed", NEW, ["bootstrap", "target"])
    case("target-unmanaged", PLAIN, DRY, ["update", "target"], ["verify", "target"], DOCTOR,
         ["uninstall", "target"], ["status", "target"])


def record_rows():
    damaged = {"truncated": TRUNCATED, "directory": [*remove(RECORD), *mkdir(RECORD)],
               "binary": bytes_at(RECORD), "schema-none": write(RECORD, '{"schema_version": null}'),
               "schema-text": write(RECORD, '{"schema_version": "1"}'),
               "schema-0": write(RECORD, '{"schema_version": 0}'), "schema-2": write(RECORD, '{"schema_version": 2}')}
    every = (["status", "target"], ["verify", "target"], ["update", "target"], ["uninstall", "target"], DOCTOR,
             ["bootstrap", "target"])
    for label, setup in damaged.items():
        case(f"record-{label}", [*NEW, *setup], *every)
    case("record-unreadable", [*NEW, *locked(RECORD, "000")], ["status", "target"], ["update", "target"],
         snapshot=False)
    case("record-profile", [*NEW, *record(profile="bogus")], ["update", "target"], DRY)


def os_errors():
    case("os-bootstrap-read-only", [*PLAIN, *mkdir("scripts"), *locked("scripts", "555")],
         run("bootstrap", "target"), ["step", "chmod", "target/scripts", "755"], run("bootstrap", "target"))
    case("os-read-unreadable", [*NEW, *locked("scripts/parity_state.py", "000")], ["verify", "target"], DRY,
         snapshot=False)
    case("os-uninstall-read-only", [*NEW, *locked("scripts", "555")], run("uninstall", "target"))


def problem_lines():
    case("problem-modified", [*NEW, *append("scripts/parity_state.py")], ["verify", "target"], ["status", "target"],
         ["--release-cache", "cache", "verify", "target"])
    case("problem-missing-file", [*NEW, *remove("scripts/parity_state.py")], ["verify", "target"],
         ["--release-version", "90.1.0", "verify", "target"])
    case("problem-missing-data", [*NEW, *NO_CONFIG], ["verify", "target"])
    case("problem-release-dir-other", [*OLD, *append("scripts/parity_state.py"), "--unpack", "90.2.0"],
         ["--release-version", "90.2.0", *DIRECTORY, "verify", "target"])


def success_next():
    case("success-next", PLAIN, run("bootstrap", "target"), run("update", "target"))


def data_withheld():
    drift = write("scripts/parity_state.py", "# edited\n")
    case("withheld-bootstrap", [*NEW, *NO_CONFIG], ["bootstrap", "target"])
    case("withheld-drift", [*NEW, *NO_CONFIG, *drift], ["update", "target"])
    case("withheld-record", [*NEW, *NO_CONFIG, *TRUNCATED], ["status", "target"])
    case("withheld-nothing-missing", [*NEW, *append(STATE, "\n"), *TRUNCATED], ["status", "target"],
         ["step", "remove", "target/.workflow-manager"],
         run("--release-version", "90.2.0", "bootstrap", "target"))
    case("withheld-uninstalled", NEW, run("uninstall", "target"), ["status", "target"],
         run("bootstrap", "target"))
    case("withheld-uninstalled-missing", [*NEW, *LEFT, *NO_CONFIG], ["status", "target"])
    case("withheld-fresh-without-git", PLAIN, ["status", "target"], env=["PATH="])
    case("withheld-data-without-git", [*NEW, *LEFT], ["status", "target"], env=["PATH="])
    case("withheld-write-failure",
         [*NEW, *NO_CONFIG, *remove("scripts/parity_state.py"), *locked("scripts", "555")], run("update", "target"))
    case("withheld-vetted", [*NEW, *NO_CONFIG, *write(STATE, "{ not json")], ["status", "target"],
         ["verify", "target"], ["bootstrap", "target"])


def not_a_version():
    for label, bad in (("v", "v2.12.0"), ("short", "2.12"), ("suffix", "2.12.0-rc1")):
        options = ["--release-version", bad]
        case(f"version-typed-{label}", NEW, *[[*options, *command] for command in (
            ["status", "target"], ["verify", "target"], DRY)])
    case("version-typed-bootstrap", PLAIN, ["--release-version", "v2.12.0", "bootstrap", "target"])
    every = (["status", "target"], ["verify", "target"], DOCTOR, ["--release-version", "2.12.0", *DOCTOR], DRY,
             ["update", "target"])
    case("version-record-escaped", [*NEW, *record(workflow_version="../escaped")], *every)
    named = ["--release-version", "90.2.0"]
    for label, value in {"null": None, "empty": "", "number": 123, "other": "1.0.0"}.items():
        case(f"version-record-{label}", [*NEW, *record(workflow_version=value)], ["update", "target"], DRY, DOCTOR,
             [*named, "verify", "target"], [*named, "status", "target"], ["verify", "target"], ["status", "target"])
    unpacked = [*NEW, "--unpack", "90.2.0"]
    null = [*unpacked, *manifest(version=None)]
    case("version-null-manifest", [*null, *LEFT], [*DIRECTORY, "bootstrap", "target"])
    case("version-null-manifest-managed", null, *[[*DIRECTORY, *command] for command in (
        ["verify", "target"], ["status", "target"], ["update", "target"])])
    case("version-null-record-null-manifest", [*null, *record(workflow_version=None)], [*DIRECTORY, *DOCTOR],
         [*DIRECTORY, *DRY], [*DIRECTORY, "update", "target"])
    for label, directory in (("null-manifest", null), ("genuine", unpacked)):
        case(f"version-spaced-directory-{label}", [*directory, *record(workflow_version=None), *step("move", "release", "r d")],
             ["--release-dir", "r d", *DOCTOR], ["--release-dir", "r d", *DRY])
    for value, label in ((None, "null"), ("garbage", "garbage"), ("../escaped", "path")):
        damaged = [*record(workflow_version=value)]
        for source, options, setup in (("directory", DIRECTORY, unpacked), ("named", named, NEW)):
            case(f"version-repair-{label}-{source}", [*setup, *damaged], [*options, *DRY], [*options, *DOCTOR],
                 run(*options, "update", "target"), ["status", "target"])
        case(f"version-repair-{label}-bare", [*NEW, *damaged], DRY, ["update", "target"])


def release_rows():
    pinned = ["--pinned-only", "--release-version", "9.9.9"]
    case("release-unpublished", NEW, [*pinned, "bootstrap", "nothing"], [*pinned, "status", "target"],
         [*pinned, *DRY], [*pinned, *DOCTOR])
    case("release-none-pinned", PLAIN, ["--pinned-only", "bootstrap", "target"], pins=NO_PINS)
    cold = ["--target", "plain"]
    named = ["--release-version", "90.2.0"]
    url = ["--release-source", "http://127.0.0.1:9/{version}/", "--release-cache", "other"]
    case("release-url-unreachable", cold, [*url, *named, "bootstrap", "target"], pins=PINS)
    case("release-directory-without", [*cold, *step("mkdir", "source")], [*named, "bootstrap", "target"], pins=PINS)
    case("release-url-without-field", cold,
         ["--release-source", "http://127.0.0.1:9/releases/", "bootstrap", "target"])
    case("release-cache-is-a-file", [*NEW, *step("write", "plain-file", "x")],
         ["--release-cache", "plain-file", "bootstrap", "target"],
         ["--release-cache", "plain-file", *DOCTOR])
    archive = "source/90.2.0/workflow-90.2.0.tar.gz"
    source = ["--source", "90.2.0", "--target", "plain"]
    case("release-archive-tampered", [*source, *step("append", archive, "x")], [*named, "bootstrap", "target"],
         pins=PINS)
    case("release-sums-malformed", [*source, *step("write", "source/90.2.0/SHA256SUMS", "nonsense\n")],
         [*named, "bootstrap", "target"], pins=NO_PINS)
    unpacked = ["--unpack", "90.2.0", "--target", "plain"]
    install = [*DIRECTORY, "bootstrap", "target"]
    case("release-dir-edited", [*unpacked, *step("append", "release/payload/scripts/parity_state.py", "# x\n")],
         install)
    case("release-dir-claims-published",
         [*unpacked, *manifest(change=replaced(provenance={"origin": "tampered"}))], install, pins=PINS)
    case("release-dir-other-version", unpacked, ["--release-version", "7.7.7", *install])
    case("release-dir-empty", [*PLAIN, *step("mkdir", "release")], install)
    case("release-dir-unsafe", [*unpacked, *manifest("99.0.1", artifact(location="../escape"))], install)
    linked = "release/payload/.claude/commands/parity-plan.md"
    case("release-dir-link", [*unpacked, *manifest("99.0.2"), *step("move", linked, "release/moved"),
                              *step("link", linked, "../../../moved")], install)
    case("release-empty-package", [*PLAIN, *step("mkdir", "made"), *shell(
        "tar -cf - -T /dev/null | gzip -n > ../made/empty.tar.gz")], ["package", "verify", "made/empty.tar.gz"])


def withheld_release():
    broken = [*NEW, *NO_CONFIG, *LEFT]
    pinned = ["--pinned-only", "--release-version", "9.9.9"]
    case("broken-unpublished", broken, [*pinned, "bootstrap", "target"], [*pinned, "status", "target"])
    url = ["--release-source", "http://127.0.0.1:9/{version}/", "--release-cache", "other",
           "--release-version", "90.2.0"]
    case("broken-unreachable", broken, [*url, "bootstrap", "target"], pins=PINS)
    damaged = ["--source", "90.2.0", "--target", "updated-90.2.0",
               *step("append", "source/90.2.0/workflow-90.2.0.tar.gz", "x"), *NO_CONFIG, *LEFT]
    case("broken-archive", damaged, ["--release-version", "90.2.0", "bootstrap", "target"], pins=PINS)


def manifest_sweep():
    for label, change in MUTATIONS.items():
        setup = ["--unpack", "90.2.0", *manifest("99.0.0", change)]
        requested = [["--release-version", "99.0.0"]] if label.startswith("location") else []
        for options in [[], *requested]:
            suffix = "-named" if options else ""
            options = [*options, *DIRECTORY]
            case(f"manifest-{label}{suffix}", [*PLAIN, *setup], run(*options, "bootstrap", "target"))
            case(f"manifest-{label}-installed{suffix}", [*NEW, *setup], *[[*options, *command] for command in READS],
                 run(*options, "update", "target"))


def containment_rows():
    inside = ["--release-cache", "target/.git/mycache"]
    case("cache-inside-git", NEW, [*inside, *DOCTOR], [*inside, "status", "target"], [*inside, "verify", "target"],
         [*inside, *DRY])
    other = ["--release-cache", "other"]
    every = tuple([*other, *command] for command in READS)
    entry = [*NEW, *mkdir("elsewhere"), *step("mkdir", "other"), *step("link", "other/90.2.0", "../target/elsewhere")]
    case("cache-entry-inside", entry, *every)
    held = [*NEW, *step("mkdir", "other/90.2.0"), *step("link", "other/90.2.0/stray", "../../outside")]
    case("cache-entry-holds-a-link", held, *every)
    # Doctor first: the verify above discards the entry before the later commands.
    case("cache-entry-inside-doctor", entry, [*other, *DOCTOR])
    case("cache-entry-holds-a-link-doctor", held, [*other, *DOCTOR])
    linked = [*NEW, *mkdir("elsewhere"), *step("link", "other", "target/elsewhere")]
    case("cache-link-inside", linked, *every)
    case("temporary-inside", [*NEW, *mkdir("tmp")], *READS, env=["TMPDIR=target/tmp"])
    case("git-cannot-run", NEW, *READS, env=["PATH="])
    empty = ["--release-source", "source-empty", "--release-cache", "other"]
    case("status-empty-source", [*NEW, *step("mkdir", "source-empty")], [*empty, "status", "target"])
    case("unmanaged-cache-inside-git", PLAIN,
         run("--release-version", "90.2.0", "--release-cache", "target/.git/c", "status", "target"))


def operator_ux_cases():
    for make in (target_rows, record_rows, os_errors, problem_lines, success_next, data_withheld, not_a_version,
                 release_rows, withheld_release, manifest_sweep, containment_rows):
        make()


# ------------------------------------------------------------------- test_operator_ux_report.py

#: Git behind fixtures/m15_shim, which is outside every repository.
SHIM = "PATH={COMPONENT}/fixtures/m15_shim:/usr/bin:/bin"
#: A `git`, `gh` and `zstd` outside every repository: what comes after an entry that is passed over.
OUTSIDE = "{COMPONENT}/fixtures/m15_outside"


def status_block():
    flight = {
        "done-only": {"old": item("MILESTONE_COMPLETE")},
        "versions": {"one": item(governing="1"), "two-one": item(governing="2.1"), "two-two": item()},
        "thirteen": {f"item-{n:02d}": item() for n in range(13)},
        "unknown-governing": {"future": item("IMPLEMENTING", "2.3")},
        "unknown-phase": {"odd": item("SOMETHING_NEW"), "fine": item()},
        "malformed-entry": {"bad": "text", "nophase": {"governing_workflow_version": "2.2"}, "good": item()},
        "gate": {"a-item": item("AWAITING_PLAN_APPROVAL")},
    }
    for label, items in flight.items():
        case(f"flight-{label}", [*NEW, *state(items)], ["status", "target"])
    active = state({"a-item": item(), "done": item("MILESTONE_COMPLETE")}, active_work_item_id="a-item")
    case("flight-active", [*NEW, *active], ["status", "target"])
    case("flight-missing", [*NEW, *remove(STATE)], ["status", "target"])
    contents = {"not-json": "{bad", "list": "[]", "schema-0": '{"schema_version": 0, "work_items": {}}',
                "schema-2": '{"schema_version": 2, "work_items": {}}', "no-items": '{"schema_version": 1}'}
    for label, text in contents.items():
        case(f"flight-{label}", [*NEW, *write(STATE, text)], ["status", "target"])
    case("flight-before-a-release-error", [*NEW, *state({"a-item": item()})],
         ["--pinned-only", "--release-version", "9.9.9", "status", "target"])
    case("status-unmanaged-unpublished", PLAIN, ["--pinned-only", "--release-version", "9.9.9", "status", "target"])
    case("status-unmanaged-no-repository", [*CACHED, *step("mkdir", "target")], ["status", "target"], env=["PATH="])


def report_steps():
    offline = ["--release-source", "source-empty", "--release-cache", "other"]
    directory = [*offline, *DIRECTORY]
    setup = [*NEW, "--unpack", "90.2.0", *step("mkdir", "source-empty")]
    # The second command is the one the report's note prints.
    case("note-not-verified", setup, [*directory, *DOCTOR], [*directory, "verify", "target"])
    case("note-another-recorded", [*setup, *record(workflow_version="2.9.0")], [*directory, *DOCTOR],
         [*offline, "verify", "target"])
    for label, value in {"null": None, "garbage": "garbage", "path": "../escaped"}.items():
        case(f"note-unusable-record-{label}", [*setup, *record(workflow_version=value)], [*DIRECTORY, *DRY])
    older = [*NEW, "--unpack", "90.1.0"]
    for label, options in (("directory", DIRECTORY), ("named", ["--release-version", "90.1.0", *DIRECTORY])):
        case(f"downgrade-{label}", older, [*options, *DOCTOR], DOCTOR)

    implementing = item_a()
    old = [*OLD, *release("2.5.0"), *release("2.6.0"), *implementing]
    case("old-target", old, ["--release-version", "2.5.0", *DOCTOR], ["--release-version", "2.6.0", *DOCTOR], pins=NO_PINS)
    case("old-target-directory", [*old, *step("unpack", "2.5.0", "release")],
         ["--release-version", "2.5.0", *DIRECTORY, *DOCTOR], pins=NO_PINS)
    case("protected-path", [*OLD, *implementing], DOCTOR, DRY)
    case("protected-path-withheld", [*OLD, *implementing, *remove(MILESTONE)], DOCTOR, DRY)
    case("unclassified-paths", [*OLD, *state({"it": item()}), *declarations("it", '{"plan_stage": {}, '
         '"implementation_stage": {}}'), *COMMIT], DOCTOR, DRY)

    folder = mkdir(".claude/commands/parity-review.md")
    case("refused-folder", [*OLD, *folder], DOCTOR, DRY)
    outside = [*step("move", "target/scripts", "outside"), *step("link", "target/scripts", "../outside")]
    case("refused-outside", [*OLD, *outside], DOCTOR, DRY)
    head = {".git/HEAD": {"sha256": "0" * 64, "executable": False}}
    case("refused-git", [*OLD, *record(managed=head)], DOCTOR, DRY, [*DRY, "--force"], ["update", "target", "--force"],
         ["uninstall", "target"])
    theirs = write(".claude/commands/parity-review.md", "mine\n")
    case("refused-collision-withheld", [*OLD, *theirs, *NO_CONFIG], DOCTOR, DRY)


def report_data():
    case("data-milestone-missing", [*NEW, *remove(MILESTONE), *COMMIT], DOCTOR, DRY)
    case("data-config-missing", [*NEW, *remove(CONFIG), *COMMIT], DOCTOR, ["verify", "target"])
    case("data-state-malformed", [*NEW, *write(STATE, "{bad"), *COMMIT], DOCTOR, DRY)
    for version in (0, 2):
        text = json.dumps({"schema_version": version, "work_items": {}})
        case(f"data-state-schema-{version}", [*NEW, *write(STATE, text), *COMMIT], DOCTOR)
    case("data-declarations-missing", [*NEW, *state({"it": item()}), *COMMIT], DOCTOR)
    legacy = state({"old": item("LEGACY_READY", "1", "product")})
    case("data-legacy", [*NEW, *legacy, *COMMIT], DOCTOR)
    case("data-legacy-withheld", [*NEW, *legacy, *remove(MILESTONE), *COMMIT], DOCTOR)
    case("data-item-not-an-object", [*NEW, *state({"x": "text"}), *COMMIT], DOCTOR)
    case("data-git-problem", NEW, DOCTOR, env=[SHIM, "M15_FAIL=worktree"])


#: install.py's reasons for a path that no --force gets past.
REFUSED_FOR = {"outside": "it leads outside the repository", "git": "it leads into the repository's .git",
               "unknown-git": "it is a file, and Git cannot say which folder it names"}
SHIM_OF = "{RUST_TARGET}/workflow-manager-parity-shim"


def report_refusals():
    """The report's finding for each refusal, which the commands cannot all reach."""
    for label, detail in REFUSED_FOR.items():
        for suffix, facts in (("", {}), ("-withheld", {"holds_data": True, "missing_templates": [CONFIG]})):
            name = f"m15-finding-{label}{suffix}"
            refusal = {"kind": "collision", "message": "in the way",
                       "details": ["the repository has its own file here", detail]}
            call = m7.given(m7.move("2.12.0", refusal=refusal), target="/nowhere/a b", **facts)
            FOUND[name] = {"id": name, "kind": "function", "function": {
                "python": "report_wrappers.report", "rust_op": "compatibility.report", "rust_shim": [SHIM_OF]},
                "args": [[call]]}


def operator_ux_report_cases():
    report_refusals()
    for make in (status_block, report_steps, report_data):
        make()


# ------------------------------------------------------------------- test_operator_ux_readonly.py

#: Each read, then the two commands that write: every one of them refuses or succeeds.
SWEEP = (["verify", "target"], ["status", "target"], DOCTOR, DRY, run("update", "target"),
         run("bootstrap", "target"))
MALFORMED = "{ not json\n"
DECLARATIONS = f"{REGISTRY}/item-a-artifacts.json"


def quiet(script):
    """A shell script at the top of target/ whose steps must all succeed."""
    return shell("set -e; " + script)


def hostile():
    helpers = ""
    for name, body in (("clean", "cat"), ("smudge", "cat"), ("textconv", 'cat "$1"'), ("pager", "cat"),
                       ("fsmonitor", "exit 0"), ("gpg", "exit 0")):
        helpers += (f"printf '%s\\n' '#!/bin/sh' 'echo {name} >> ../markers/{name}' '{body}' > ../{name}.sh; "
                    f"chmod 755 ../{name}.sh; ")
    config_of = {"filter.marker.clean": "../clean.sh", "filter.marker.smudge": "../smudge.sh",
                 "diff.tc.textconv": "../textconv.sh", "core.pager": "../pager.sh",
                 "core.fsmonitor": "../fsmonitor.sh", "log.showSignature": "true", "gpg.program": "../gpg.sh"}
    return [*step("mkdir", "markers"), *quiet(helpers.rstrip("; ")),
            *write(".gitattributes", "*.md filter=marker\n*.txt filter=marker\n*.json diff=tc\n"),
            *write("notes.txt", "notes\n"), *COMMIT,
            *[part for key, value in config_of.items() for part in git("config", key, value)],
            *quiet("touch -d 2001-09-09T01:46:40Z notes.txt docs/ACTIVE_MILESTONE.md")]


def inspection():
    reads = (["verify", "target"], ["status", "target"], DOCTOR)
    case("hostile-clean", [*NEW, *hostile()], *reads)
    for label, path in (("state", STATE), ("config", CONFIG), ("milestone", MILESTONE)):
        case(f"hostile-no-{label}", [*NEW, *hostile(), *remove(path)], *reads)
    case("hostile-record", [*NEW, *hostile(), *write(RECORD, "{bad")], *reads)


def partial_clone():
    clone = ("cd ..; mv target origin; git -C origin config uploadpack.allowFilter true; "
             "git -c gc.auto=0 -c maintenance.auto=false clone -q -c gc.auto=0 -c maintenance.auto=false "
             '--no-checkout --filter=blob:none "file://$PWD/origin" target; '
             f"cd target; git checkout HEAD -q -- . ':!{STATE}'")
    case("partial-clone", [*NEW, *quiet(clone)], ["verify", "target"], ["status", "target"], DOCTOR, DRY)


def git_states():
    rm = f"git rm -q {CONFIG}"
    states = {
        "staged-deletion": rm,
        "staged-then-deleted": f"echo staged-work > {CONFIG}; git add {CONFIG}; rm {CONFIG}",
        "never-committed": f"{rm}; git commit -q -m rm; mkdir -p docs/ai-workflow; echo x > {CONFIG}; "
                           f"git add {CONFIG}; rm {CONFIG}",
        "absent-from-head": f"{rm}; git commit -q -m rm",
        "broken-head": f"git branch other; echo {'1' * 40} > .git/refs/heads/main; rm {CONFIG}",
        "plain-deletion": f"rm {CONFIG}",
    }
    for label, script in states.items():
        case(f"git-state-{label}", [*NEW, *quiet(script)], *SWEEP)
    case("git-state-unborn", [*NEW, "--no-git", *git("init", "-q", "--template=", "-b", "main"), *NO_CONFIG], *SWEEP)
    case("git-state-refused", [*NEW, *NO_CONFIG], ["verify", "target"], env=["PATH="])


def mixed_templates():
    ways = {"never": "never tracked", "index": "in the index", "other": "only on another ref"}
    short = {"never": "n", "index": "i", "other": "o"}
    for first in ways:
        for second in ways:
            for third in ways:
                chosen = dict(zip(TEMPLATES, (first, second, third)))
                never = " ".join(path for path, way in chosen.items() if way == "never")
                gone = " ".join(path for path, way in chosen.items() if way != "index")
                script = "git branch other; "
                if never:
                    script += (f"git checkout -q other; git rm -q --cached {never}; "
                               "git commit -q --amend --no-edit --allow-empty; git checkout -qf main; ")
                if gone:
                    script += f"git rm -q --cached {gone}; git commit -q --amend --no-edit --allow-empty; "
                script += f"rm {' '.join(TEMPLATES)}; echo '# edited' > scripts/parity_state.py"
                label = short[first] + short[second] + short[third]
                commands = [["verify", "target"], ["status", "target"], DOCTOR]
                if label == "iii":
                    commands += [["update", "target"], run("update", "target", "--force")]
                case(f"mixed-{label}", [*NEW, *quiet(script)], *commands)


def malformed():
    for label, path in (("state", STATE), ("config", CONFIG), ("declarations", DECLARATIONS)):
        before = item_a("{}") if path == DECLARATIONS else []
        edits = {"uncommitted": [*write(path, MALFORMED)], "committed": [*write(path, MALFORMED), *COMMIT],
                 "staged": [*write(path, MALFORMED), *git("add", path), *write(path, MALFORMED + "more\n")]}
        for edit, setup in edits.items():
            case(f"malformed-{label}-{edit}", [*NEW, *before, *setup], DOCTOR, run("update", "target"))
    case("malformed-state-backed-up", [*NEW, *write(STATE, MALFORMED), *write(STATE + ".bak", "earlier copy\n")],
         DOCTOR)


def awkward():
    case("unreadable-state", [*NEW, *locked(STATE, "000")], DOCTOR, snapshot=False)
    case("unreadable-declarations", [*NEW, *item_a("{}"), *locked(DECLARATIONS, "000")], DOCTOR, snapshot=False)
    name = "my repo 'q' $x;y"
    case("awkward-quoted", [*NEW, *write(STATE, MALFORMED), *step("move", "target", name)], ["doctor", name])
    hyphen = step("move", "target", "-repo")
    case("awkward-hyphen", [*NEW, *write(STATE, MALFORMED), *hyphen], ["doctor", "--", "-repo"])
    case("awkward-hyphen-missing", [*NEW, *NO_CONFIG, *hyphen], ["verify", "--", "-repo"])


def recovery():
    malformed_state = [*write(STATE, MALFORMED), *COMMIT]
    schema = {name: [*write(STATE, json.dumps({"schema_version": value, "work_items": {}}) + "\n"), *COMMIT]
              for name, value in (("schema-99", 99), ("schema-text", "x"))}
    states = {
        "declarations": item_a("{bad"),
        "state": malformed_state,
        "hidden": [*malformed_state, *git("update-index", "--assume-unchanged", STATE),
                   *write(STATE, "{ other malformed edits\n")],
        **schema,
        "milestone": [*remove(MILESTONE)],
        "unreadable": [*locked(STATE, "000")],
    }
    edit = write("scripts/parity_state.py", "# edited\n")
    for label, setup in states.items():
        for suffix, drift in (("", []), ("-drift", edit)):
            case(f"recovery-{label}{suffix}", [*NEW, *setup, *drift], *SWEEP, snapshot=label != "unreadable")
    case("recovery-config-committed", [*NEW, *write(CONFIG, MALFORMED), *COMMIT], *SWEEP)
    case("recovery-staged-state", [*NEW, *write(STATE, MALFORMED), *git("add", STATE)], *SWEEP)
    case("recovery-nothing", [*NEW], DOCTOR, ["step", "write", "target/scripts/parity_state.py", "# edited\n"], DOCTOR)


def registry_and_mapping():
    registry = f"{REGISTRY}/item-a-registry.json"
    mapping = "docs/ai-workflow/requirements/item-a-mapping.json"
    damage = {"registry": (registry, MALFORMED), "registry-list": (registry, "[]"),
              "registry-checkpoints": (registry, '{"checkpoints": 3}'),
              "registry-entries": (registry, '{"checkpoints": [1]}'), "mapping": (mapping, MALFORMED),
              "mapping-list": (mapping, "[]")}
    for label, (path, text) in damage.items():
        case(f"damaged-{label}", [*NEW, *item_a(), *write(path, text), *COMMIT], DOCTOR, ["bootstrap", "target"])
    sound = [*write(registry, '{"checkpoints": [{"id": "CP1"}]}'), *write(mapping, "{}"), *COMMIT]
    case("damaged-none", [*NEW, *item_a(), *sound], DOCTOR)
    case("damaged-absent", [*NEW, *item_a()], DOCTOR)
    done = item_a(phase="MILESTONE_COMPLETE")
    odd = {"malformed": MALFORMED} | {label: '{"checkpoints": %s}' % value for label, value in (
        ("null", "null"), ("number", "3"), ("true", "true"), ("text", '"x"'), ("object", "{}"))}
    for label, text in odd.items():
        case(f"damaged-finished-{label}", [*NEW, *done, *write(registry, text), *COMMIT], DOCTOR, DRY)


def printed_parse():
    hyphen = ["--release-dir=-release", "bootstrap", "target"]
    case("parse-hyphen-option", [*PLAIN, "--unpack", "90.2.0", *step("move", "release", "-release")], run(*hyphen))
    edit = ["step", "write", "target/scripts/parity_state.py", "# edited\n"]
    for label, version in (("number", 123), ("true", True), ("empty", "")):
        setup = [*PLAIN, "--unpack", "90.2.0", *manifest(version)]
        directory = lambda *words: [*DIRECTORY, *words]
        case(f"parse-scalar-{label}", setup, run(*directory("bootstrap", "target")), edit,
             directory("verify", "target"), directory("update", "target"),
             run(*directory("update", "target", "--force")))
        case(f"parse-scalar-{label}-without", setup, run(*directory("bootstrap", "target")), edit,
             ["verify", "target"], directory("verify", "target"), run(*directory("update", "--force", "target")))
    every = (DOCTOR, ["verify", "target"], ["status", "target"], DRY, ["update", "target"])
    for label, value in (("list", []), ("object", {}), ("list-one", [1])):
        case(f"parse-record-{label}", [*NEW, *record(workflow_version=value)], *every)
    case("parse-record-true", [*NEW, *record(workflow_version=True)], ["status", "target"], ["verify", "target"])


def review_round():
    at_record = [*mkdir(RECORD)]
    held = [*[part for path in TEMPLATES for part in write(path, "{}\n")], *COMMIT,
            *[part for path in TEMPLATES for part in remove(path)]]
    every = (["bootstrap", "target"], ["bootstrap", "target", "--force"], ["status", "target"],
             ["verify", "target"], DOCTOR)
    case("record-folder-never-held", [*PLAIN, *at_record], *every)
    case("record-folder-held", [*PLAIN, *held, *at_record], *every)
    case("record-folder-held-without-git", [*PLAIN, *held, *at_record], *every, env=["PATH="])
    case("recheck-keeps-version", [*OLD, *state({"odd": item("PLANNING", "9.9")}), *COMMIT],
         ["--release-version", "90.2.0", "--release-cache", "cache", *DOCTOR])
    case("doctor-options-cache", [*OLD, *step("link", "linked", "cache")], ["--release-cache", "linked", *DOCTOR])
    case("doctor-options-directory", [*OLD, "--unpack", "90.2.0", *step("move", "release", "-rel")],
         ["--release-dir=-rel", *DOCTOR])


def operator_ux_readonly_cases():
    for make in (inspection, partial_clone, git_states, mixed_templates, malformed, awkward, recovery,
                 registry_and_mapping, printed_parse, review_round):
        make()


# ------------------------------------------------------------------- test_read_only.py

#: Every command that must leave the repository alone.
AUDITED = (DOCTOR, DRY, [*DRY, "--force"], ["status", "target"])
COMMITTED = "git add -A; git commit -q -m more; "
LINKED = "git worktree add -q -b side ../linked; "


def outside(script):
    """A shell script started in the folder that holds target/."""
    return quiet("cd ..; " + script)


def untouched():
    dirty = ("echo untracked > scratch.txt; echo edited > README.md; git add README.md; "
             "echo again > README.md")
    case("reads-dirty", [*OLD, *quiet(dirty)], *AUDITED)

    case("reads-linked-worktree", [*OLD, *quiet(LINKED.rstrip("; "))],
         *[[*command[:1], name, *command[2:]] for name in ("linked", "target") for command in AUDITED])
    case("reads-read-only-copy", [*OLD, *quiet("find . -type d -exec chmod a-w {} +; "
                                              "find . -type f -exec chmod a-w {} +")],
         *AUDITED)
    for name in ("TMPDIR", "TEMP", "TMP"):
        for label, value in (("tree", "target"), ("git", "target/.git")):
            case(f"reads-{name.lower()}-inside-{label}", OLD, *AUDITED, env=[f"{name}={value}"])
    case("reads-cache-inside-target", OLD, *[["--release-cache", "target/new-cache", *c] for c in AUDITED])

    listed = (["status", "target"], ["verify", "target"], DOCTOR, ["releases"], DRY, [*DRY, "--force"])
    case("reads-folders-clean", [*OLD, "--directories"], *listed)
    case("reads-folders-dirty", [*OLD, *quiet(dirty), "--directories"], *listed)
    case("reads-folders-temp-inside-tree", [*OLD, "--directories"], *listed, env=["TMPDIR=target"])
    case("reads-folders-cache-inside-target", [*OLD, "--directories"],
         *[["--release-cache", "target/new-cache", *c] for c in listed])

    # The second hook runs when `git status` writes the index, which the old time of a file asks for.
    helpers = ("printf '%s\\n' '#!/bin/sh' 'echo ran > ../marker' > ../hook.sh; chmod 755 ../hook.sh; "
               "mkdir ../hooks; printf '%s\\n' '#!/bin/sh' 'echo ran > ../index-marker' > ../hooks/post-index-change; "
               "chmod 755 ../hooks/post-index-change; git config core.fsmonitor ../hook.sh; "
               "git config core.hooksPath ../hooks; touch -d 2001-09-09T01:46:40Z docs/ACTIVE_MILESTONE.md")
    case("reads-fsmonitor-hook", [*OLD, *quiet(helpers)], *AUDITED)
    filtered = ("echo tracked > README.md; " + COMMITTED
                + "git config filter.review.clean 'echo ran > ../marker; cat'; mkdir -p .git/info; "
                "echo 'README.md filter=review' > .git/info/attributes; echo trackeX > README.md")
    case("reads-clean-filter", [*OLD, *quiet(filtered)], *AUDITED)
    above = ("mkdir parent; git -c init.defaultBranch=main init -q parent; cp -R target parent/component; "
             "rm -rf parent/component/.git; cd parent; echo tracked > outside.txt; "
             "echo 'outside.txt filter=x' > .gitattributes; " + COMMITTED
             + "git config filter.x.clean 'echo ran > ../marker; cat'; echo trackeX > outside.txt")
    case("reads-filter-above-target", [*OLD, *outside(above)],
         *[[command[0], "parent/component", *command[2:]] for command in AUDITED])
    module = ("git init -q ../sm-origin; echo tracked > ../sm-origin/f.txt; git -C ../sm-origin add f.txt; "
              "git -C ../sm-origin commit -q -m s; "
              "git -c protocol.file.allow=always submodule add -q ../sm-origin sm >/dev/null 2>&1; " + COMMITTED)
    trap = ("git -C sm config filter.r.clean 'echo ran > ../../marker; cat'; mkdir -p .git/modules/sm/info; "
            "echo 'f.txt filter=r' > .git/modules/sm/info/attributes; echo trackeX > sm/f.txt")
    case("reads-submodule-filter", [*OLD, *quiet(module + trap)], *AUDITED)
    moved = module + "git -C sm commit -q --allow-empty -m move; " + trap
    case("reads-moved-gitlink", [*OLD, *quiet(moved)], *AUDITED)
    case("reads-moved-gitlink-staged", [*OLD, *quiet(moved + "; git add sm")], *AUDITED)
    promised = ("printf '%s\\n' '#!/bin/sh' 'echo ran > ../marker' > ../upload.sh; chmod 755 ../upload.sh; "
                "git config core.repositoryformatversion 1; git config extensions.partialClone origin; "
                "git config remote.origin.url ../nowhere; git config remote.origin.promisor true; "
                "git config remote.origin.uploadpack ../upload.sh")
    case("reads-promisor", [*OLD, *quiet(promised)], *AUDITED)


def odd_roots():
    """A root whose name, trimmed or split at a line end, is another repository's."""
    claims = ".git/ai-workflow/checkpoint-claims"
    for label, name, other in (("space", "target ", "target"), ("newline", "target\n", "target"),
                               ("return", "target\rx", "target\nx")):
        build_them = ("echo tracked > README.md; echo 'README.md filter=x' > .gitattributes; " + COMMITTED
                      + "cd ..; ")
        if other != "target":
            build_them += f"cp -R target '{other}'; "
        build_them += (f"cp -R target '{name}'; mkdir -p '{name}/{claims}' '{other}/{claims}'; "
                       f"echo '{{}}' > '{name}/{claims}/MINE.amendment.json'; "
                       f"echo '{{}}' > '{other}/{claims}/FOREIGN.amendment.json'; "
                       f"cp -R target '{name}/component'; rm -rf '{name}/component/.git'; cd '{name}'; "
                       f"git worktree add -q -b side '../{name}-linked'; "
                       "git config filter.x.clean 'echo ran > ../marker; cat'; "
                       f"echo trackeX > README.md; echo trackeX > '../{name}-linked/README.md'")
        where = (name, f"{name}/component", f"{name}-linked")
        commands = [[command[0], at, *command[2:]] for at in where for command in (DOCTOR, DRY)]
        commands += [["--release-cache", f"{name}/.git/mgr-cache", "doctor", at] for at in where]
        case(f"root-{label}", [*OLD, *quiet(build_them)], *commands)


def failing_lookups():
    worktrees = (LINKED + "mkdir ../linked/component; cp -R .claude CLAUDE.md scripts docs .workflow-manager "
                 "../linked/component; cp -R ../cache .git/mgr-cache")
    where = {"root": "target", "linked": "linked", "below": "linked/component"}
    for flag in ("--absolute-git-dir", "--git-common-dir"):
        for label, target in where.items():
            for code in ("1", "128"):
                commands = [["--release-cache", "target/.git/mgr-cache", *command]
                            for command in (["doctor", target], ["update", target, "--dry-run"])]
                case(f"lookup{flag.replace('--', '-')}-{label}-{code}", [*OLD, *quiet(worktrees)], *commands,
                     env=[SHIM, f"M15_FAIL={flag}", f"M15_CODE={code}"])
            for code in ("killed", "hangs"):
                commands = [["--release-cache", "target/.git/mgr-cache", *command]
                            for command in (["doctor", target], ["update", target, "--dry-run"])]
                case(f"lookup{flag.replace('--', '-')}-{label}-{code}", [*OLD, *quiet(worktrees)], *commands,
                     env=[SHIM, f"M15_FAIL={flag}", f"M15_CODE={code}"])


def read_only_cases():
    for make in (untouched, odd_roots, failing_lookups):
        make()


# ------------------------------------------------------------------- test_release_metadata.py

MID, TOP = "90.3.0", "90.4.0"
BOUNDARY = {"posture": "A downgrade needs care.", "signals": [
    {"name": "gate-evidence", "label": "gate evidence", "detect": {"kind": "state-key", "key": "gate_evidence"}}]}
NEEDS = {"min_manager_version": "99.0.0"}
#: A source with only the release that the target holds.
BASE = ["--cache", "90.1.0", "--source", "90.1.0", "--target", "installed-90.1.0"]
EMPTY_PLAIN = ["--cache", "90.1.0", "--source", "90.1.0", "--target", "plain"]


def published(version, block, source="source", cached=""):
    """A release with this `manager` block, in a source folder beside target/."""
    text = json.dumps(block).replace("'", "'\\''")
    return outside(f"PYTHONDONTWRITEBYTECODE=1 python3 '{{COMPONENT}}/fixtures/m15_release.py' "
                   f"{source} {version} '{text}' {cached}")


def judged(label, setup, *commands):
    """A case in which a release's minimum Manager version is judged, so both sides must name theirs."""
    case(label, setup, *commands, pins=NO_PINS)


def doctor_at(version):
    return ["--release-version", version, *DOCTOR]


def update_to(version, *more):
    return ["--release-version", version, "update", "target", *more]


def reports_from_the_block():
    gate = published(MID, {"gate_default_change": "gates change"})
    judged("block-gate", [*BASE, *gate], DOCTOR, DRY)
    only = published(MID, {"gate_default_change": "gates change",
                           "new_work_only": [f"The {MID} stamp is written only on new work items."]})
    judged("block-new-work-only", [*BASE, *only], DOCTOR, DRY)
    boundary = [*BASE, *published(MID, {"downgrade_boundary": BOUNDARY})]
    case("block-downgrade", boundary, run("update", "target"),
         ["step", "write", f"target/{STATE}", '{"schema_version": 1, "work_items": {}, "gate_evidence": {"a": 1}}\n'],
         doctor_at("90.1.0"), ["--release-source", "dead", *doctor_at("90.1.0")],
         ["step", "remove", f"cache/{MID}"], ["--release-source", "dead", *doctor_at("90.1.0")], pins=PINS)
    missing = [*BASE, *published(MID, None)]
    judged("block-none", missing, DOCTOR, DRY, run("update", "target"), DOCTOR, DRY)
    judged("block-none-bootstrap", [*EMPTY_PLAIN, *published(MID, None)], run("--release-version", MID, "bootstrap", "target"))
    judged("block-none-state-damaged", [*missing, *write(STATE, "{not json")], DOCTOR)
    kind = {"downgrade_boundary": {"posture": "p", "signals": [{"name": "s", "label": "l", "detect": {"kind": []}}]}}
    judged("block-detector-kind", [*BASE, *published(MID, kind)], doctor_at(MID), ["update", "target"])
    for label, block in (("malformed", {"min_manager_version": "x"}), ("newer", {"schema_version": 2})):
        judged(f"block-{label}", [*BASE, *published(MID, block)], update_to(MID), ["update", "target"],
             update_to(MID, "--dry-run"), doctor_at(MID))


def minimum_version():
    needing = [*BASE, *published(MID, NEEDS)]
    judged("minimum-explicit", needing, update_to(MID), update_to(MID, "--dry-run"), doctor_at(MID))
    judged("minimum-explicit-bootstrap", [*EMPTY_PLAIN, *published(MID, NEEDS)],
         ["--release-version", MID, "bootstrap", "target"])
    other = [*BASE, *published(MID, {}, "trusted"), *published(MID, NEEDS),
             *outside("cp -R target other; cd other; git checkout -q -- .")]
    trusted = ["--release-source", "trusted"]
    judged("minimum-other-source", other, run(*trusted, *update_to(MID, "--dry-run")),
         run(*trusted, *update_to(MID)),
         ["step", *json.loads(outside("cp -R target kept; rm -rf target; mv other target")[1])],
         update_to(MID, "--dry-run"), update_to(MID), doctor_at(MID))
    skipping = [*BASE, *published(MID, {}), *published(TOP, NEEDS)]
    judged("minimum-bare-update", skipping, run("update", "target"),
         ["step", *json.loads(published(MID, NEEDS, "later")[1])],
         ["step", *json.loads(published(TOP, NEEDS, "later")[1])],
         ["--release-source", "later", "--release-cache", "none", "update", "target"],
         ["--release-source", "later", "--release-cache", "none", *DRY])
    judged("minimum-bare-bootstrap", [*EMPTY_PLAIN, *published(TOP, NEEDS)], run("bootstrap", "target"))
    judged("minimum-installed", [*needing, *record(workflow_version=MID)], ["status", "target"],
         ["verify", "target"])
    for label, block in (("needs", NEEDS), ("newer", {"schema_version": 2}),
                         ("malformed", {"min_manager_version": "1.x"}), ("none", None)):
        judged(f"latest-{label}", [*BASE, *published(TOP, block, cached="cached")], doctor_at("90.1.0"))
    judged("latest-cached-damaged", [*BASE, *published(TOP, {}, cached="cached")],
           doctor_at("90.1.0"), ["step", "append", f"cache/{TOP}/tree/payload/scripts/parity_state.py", "damaged\n"],
           doctor_at("90.1.0"))


def development_build():
    """A Manager with no version, or a development one, satisfies every minimum."""
    for label, version in (("none", None), ("dev", "0.0.0.dev0")):
        copied = "mkdir development; cp -R '{ORACLE}/workflow_manager' development"
        if version:
            info = f"development/workflow_manager-{version}.dist-info"
            copied += f"; mkdir {info}; printf 'Name: workflow-manager\\nVersion: {version}\\n' > {info}/METADATA"
        copied = [*outside(copied), "--discard", "development"]
        for name, setup, command in (
                ("bootstrap", [*EMPTY_PLAIN, *published(MID, NEEDS)], run("--release-version", MID, "bootstrap", "target")),
                ("latest", [*BASE, *published(TOP, NEEDS, cached="cached")], doctor_at("90.1.0"))):
            case(f"development-{label}-{name}", [*setup, *copied], command, pins=NO_PINS, tree="development",
                 manager_version=version)


def crossed_versions():
    restricted = published(MID, {"new_work_only": ["Intermediate restriction."]})
    judged("crossed-intermediate", [*BASE, *restricted, *published(TOP, {"new_work_only": []})], doctor_at(TOP))


LATEST_PINS = "{COMPONENT}/fixtures/m15_latest_pins.json"


def latest_filter():
    """An explicit run's latest, when pins and the newest pin have no cached manifest, or have one."""
    needs = published(TOP, NEEDS, source="other", cached="cached")
    newer = published(MID, {"schema_version": 2}, source="other", cached="cached")
    for label, setup in (("uncached", []), ("default-cached", needs), ("pins-cached", [*needs, *newer]),
                         ("default-read", [*published(TOP, NEEDS), *record(workflow_version=TOP), *COMMIT])):
        case(f"kept-{label}", [*BASE, *setup], doctor_at("90.1.0"), pins=LATEST_PINS)
    # With no pins the default is the newest release of the checkout named by --manager-root.
    checkout = write(f"distribution/workflow/{TOP}/manifest.json", "{}", root="checkout/")
    judged("kept-checkout-default", [*BASE, *checkout], ["--manager-root", "checkout", *doctor_at("90.1.0")])


def builtin_block():
    """A release this Manager has data for is not asked for a minimum."""
    judged("minimum-builtin", [*EMPTY_PLAIN, *published("2.12.0", NEEDS)],
           run("--release-version", "2.12.0", "bootstrap", "target"), doctor_at("2.12.0"),
           run(*update_to("2.12.0")))


def release_metadata_cases():
    reports_from_the_block()
    minimum_version()
    development_build()
    crossed_versions()
    latest_filter()
    builtin_block()


# ------------------------------------------------------------------- test_discovery.py

#: A source with two releases that pins.json pins and two newer ones it does not.
MIRROR = [*SOURCES, *published(MID, {}), *published(TOP, {})]
AT_PLAIN = ["--target", "plain", *MIRROR]
AT_OLD = ["--cache", "90.1.0", "--target", "installed-90.1.0", *MIRROR]
AT_PINNED = ["--cache", "90.2.0", "--target", "updated-90.2.0", *MIRROR]
PINNED_ONLY = "WORKFLOW_MANAGER_PINNED_ONLY=1"


def install_at(version, *options):
    return run(*options, "--release-version", version, "bootstrap", "target")


def in_release(version, script):
    return outside(f"cd source/{version}; {script}")


def blocked(version):
    """A listed release whose archive opens and cannot be read."""
    path = f"source/{version}/workflow-{version}.tar.gz"
    return [*step("remove", path), *step("link", path, "/proc/self/mem")]


def discovery(label, setup, *commands, **more):
    case(f"discovery-{label}", setup, *commands, pins=more.pop("pins", PINS), **more)


def discovered():
    discovery("update-newest", AT_OLD, ["status", "target"], run("update", "target"), ["status", "target"],
              DOCTOR, ["verify", "target"])
    discovery("bootstrap-newest", AT_PLAIN, run("bootstrap", "target"))
    discovery("explicit", AT_PLAIN, install_at(MID))
    for label, options, env in (("flag", ["--pinned-only"], ()), ("environment", [], [PINNED_ONLY])):
        discovery(f"pinned-only-{label}", AT_PLAIN, install_at(MID, *options),
                  run(*options, "bootstrap", "target"), env=env)
    discovery("releases", AT_PLAIN, ["releases"], install_at(TOP), ["releases"], ["--pinned-only", "releases"])


def refusals():
    manifest_of, archive_of = f"workflow-{MID}.manifest.json", f"workflow-{MID}.tar.gz"
    damage = {
        "sums-archive-digest": "sed -i 's/^.\\{8\\}/00000000/' SHA256SUMS",
        "sums-no-manifest": f"sed -i '/{manifest_of}/d' SHA256SUMS",
        "sums-no-archive": f"sed -i '/{archive_of}/d' SHA256SUMS",
        "sums-malformed-line": "echo 'not a sum line' >> SHA256SUMS",
        "sums-extra-file": f"echo '{'c' * 64}  extra' >> SHA256SUMS",
        "manifest-differs": f"echo >> {manifest_of}",
        "manifest-version": f"sed -i 's/\"workflow_version\": \"{MID}\"/\"workflow_version\": \"90.9.9\"/' "
                            f"{manifest_of}",
    }
    for label, script in damage.items():
        discovery(f"refused-{label}", [*AT_PLAIN, *in_release(MID, script)], install_at(MID))
    discovery("refused-candidate-skipped", [*AT_PLAIN, *in_release(TOP, "echo garbage >> SHA256SUMS")],
              run("bootstrap", "target"))
    discovery("refused-archive-digest", [*AT_PLAIN, *in_release(TOP, f"printf x >> workflow-{TOP}.tar.gz")],
              ["bootstrap", "target"])
    pinned = ("printf x >> workflow-90.2.0.tar.gz; "
              "sha256sum workflow-90.2.0.manifest.json workflow-90.2.0.tar.gz > SHA256SUMS")
    discovery("refused-by-pin", [*AT_PLAIN, *in_release("90.2.0", pinned)], install_at("90.2.0"),
              install_at("90.2.0", "--pinned-only"))
    # Only pinned releases here: the damaged older one is never looked at.
    discovery("pinned-not-inspected", [*SOURCES, "--target", "plain",
                                       *in_release("90.1.0", "echo garbage > SHA256SUMS")], run("bootstrap", "target"))


def availability():
    discovery("blocked-bootstrap", [*AT_PLAIN, *blocked(TOP)], install_at(TOP), run("bootstrap", "target"))
    discovery("blocked-update", [*AT_OLD, *blocked(TOP)], DRY, DOCTOR, run("update", "target"))
    discovery("offline-newest-pin", AT_PINNED, run("--release-source", "absent", "update", "target"))


def strict_versions():
    bad = ("../escaped", "2.12", "v2.12.0", "", "a/b", "90.3.0/../90.3.0")
    victim = outside("mkdir escaped; echo '0000  workflow-../escaped.tar.gz' > escaped/SHA256SUMS")
    discovery("strict-option", [*AT_PLAIN, *victim],
              *[["--release-version", version, "bootstrap", "target"] for version in bad])
    for label, value in (("number", 123), ("empty", "")):
        discovery(f"strict-record-{label}", [*AT_OLD, *record(workflow_version=value)], ["verify", "target"])
    newer = ["--release-version", "90.2.0"]
    discovery("strict-record-traversal", [*AT_OLD, *record(workflow_version="../escaped")],
              ["status", "target"], ["verify", "target"], DOCTOR, [*newer, *DOCTOR], DRY, ["update", "target"],
              ["--release-version", "90.1.0", "status", "target"], ["--release-version", "90.1.0", "verify", "target"])
    for label, name in (("traversal", "../escaped"), ("word", "garbage"), ("short", "2.12"),
                        ("inner", "90.1.0/../90.1.0")):
        discovery(f"strict-dry-{label}", [*AT_OLD, *record(workflow_version=name)],
                  ["--release-version", "90.2.0", *DRY], ["--release-version", TOP, *DRY])


def operator_polish():
    discovery("null-record", [*AT_OLD, *record(workflow_version=None)], ["update", "target"])
    discovery("typed-name", AT_OLD, ["--release-version", "v2.12.0", "status", "target"])
    for label, installed, option in (("installed-is-target", TOP, []), ("pinned-target", MID, ["90.2.0"]),
                                     ("two-discovered", MID, [TOP]), ("pinned-installed", "90.1.0", [TOP])):
        chosen = ["--release-version", *option] if option else []
        discovery(f"note-{label}", AT_PLAIN, install_at(installed), [*chosen, *DOCTOR], [*chosen, *DRY],
                  [*chosen, *DOCTOR])


def latest_available():
    explicit = ["--release-version", "90.2.0", *DOCTOR]
    discovery("latest-cached", AT_OLD, run("update", "target"), explicit, ["--pinned-only", *explicit])
    discovery("latest-above-range", AT_OLD, explicit, ["--release-version", MID, *DOCTOR])
    discovery("latest-not-listable", AT_PINNED,
              ["--release-source", "absent", "--release-version", "90.2.0", *DOCTOR])
    discovery("latest-unlisted", AT_OLD, ["--release-version", "90.1.0", *DOCTOR])
    discovery("latest-unreadable-newest",
              [*AT_PLAIN, *in_release(TOP, f"cp workflow-{TOP}.manifest.json ../../kept.json")],
              install_at(TOP), ["step", "remove", f"cache/{TOP}"],
              ["step", "append", f"source/{TOP}/workflow-{TOP}.manifest.json", " "], explicit)
    # The same over GitHub's answers, served on this machine: requests.log names what was asked for.
    served = ["--served", "parity/synthetic", f"90.1.0,90.2.0,{MID},{TOP}"]
    discovery("latest-requests", [*AT_PLAIN, *served, "--discard", "source"], install_at(TOP),
              ["step", "remove", f"cache/{TOP}"],
              ["step", "remove", "requests.log"],
              ["step", "append", f"source/{TOP}/workflow-{TOP}.manifest.json", " "], explicit)


def floor():
    setup = [*AT_PLAIN, *outside("cp -R source older; rm -rf older/90.4.0")]
    install = [install_at(TOP), ["step", "remove", f"cache/{TOP}"]]
    both = (["update", "target"], DRY)

    def against(*options):
        return [[*options, *command] for command in both]

    discovery("floor-offline", setup, *install, *against("--release-source", "absent"))
    discovery("floor-nothing-listed", setup, *install, *against("--release-source", "older"))
    discovery("floor-pinned-only", setup, *install, *against("--pinned-only"), ["--pinned-only", *DOCTOR])
    # The variable is set for every command, so the record alone names the newer release.
    discovery("floor-pinned-only-environment", [*AT_PINNED, *record(workflow_version=TOP)], *both, DOCTOR,
              env=[PINNED_ONLY])
    discovery("floor-up-to-date-offline", setup, install_at(TOP), ["step", "move", "source", "gone"], DOCTOR)
    archive = f"source/{TOP}/workflow-{TOP}.tar.gz"
    discovery("floor-blocked-archive", setup, *install, ["step", "remove", archive],
              ["step", "link", archive, "/proc/self/mem"], ["update", "target"])
    discovery("floor-installed-is-newest", setup, install_at(TOP), run("update", "target"))
    discovery("floor-explicit-older", setup, install_at(TOP), run("--release-version", "90.2.0", "update", "target"))
    discovery("floor-bootstrap", ["--cache", "90.2.0", "--target", "plain", *MIRROR],
              run("--release-source", "absent", "bootstrap", "target"))


# --------------------------------------------------------- tests/test_retention_policy.py

POLICY_FILE = "target/.workflow-manager/retention-policy.json"


def policy_report_cases():
    """The policy block above the retention section, in each of its states."""
    both = ("both", {"finished_items": 2})
    status, doctor = ["status", "target", "--retention"], ["doctor", "target", "--retention"]

    def policy(label, *steps, policy=both, commands=(status, doctor)):
        case(f"policy-report-{label}", m9a.installed_own(*steps, policy=policy), *commands, pins=NO_PINS)

    def held(document):
        return m9a.step("write", POLICY_FILE, document if isinstance(document, str) else json.dumps(document))

    valid = {"schema_version": 1, "mode": "both", "thresholds": {"finished_items": 3}}
    policy("adopted", commands=(status, doctor, status[:2], doctor[:2], ["verify", "target"]))
    policy("not-adopted", *held(valid), policy=None, commands=(status, doctor, status[:2]))
    policy("changed", *held(valid))
    policy("invalid", *held("{"))
    policy("file-missing", *m9a.step("remove", POLICY_FILE))
    policy("record-invalid", *m9a.step("write", "target/.workflow-manager/retention-adoption.json", "{}"))
    policy("control-character", *held(valid | {"mode": "\x1b[31mred"}), commands=(status,))
    policy("many-problems", *held({"schema_version": 2, "mode": "x", "a": 1, "b": 2, "c": 3, "d": 4, "e": 5}), commands=(status,))
    policy("report-unavailable", *held(valid), *m9a.step("remove", "target/report.json"), policy=None)


def option_after_adopt_cases():
    for option in ("version", "source", "cache", "dir"):
        case(f"adopt-global-after-release-{option}", [],
             ["adopt-retention-policy", "target", f"--release-{option}", "90.1.0" if option == "version" else "nowhere"],
             pins=NO_PINS)


def discovery_cases():
    for make in (discovered, refusals, availability, strict_versions, operator_polish, latest_available, floor):
        make()


# ------------------------------------------------------------------- tests/test_child_env.py

def inside(entry):
    """Runs the program in target/, with `entry` in front of the PATH."""
    return ["--inside", "target", "--path", entry, "--env", "WORKFLOW_MANAGER_RELEASE_SOURCE=../source",
            "--env", "WORKFLOW_MANAGER_RELEASE_CACHE=../cache"]


def planted_programs():
    """A `git`, `gh` and `zstd` of the target, reached by every form of a PATH entry. After it come those of
    OUTSIDE."""
    setup = [*OLD, *mkdir("bin"), *step("link", "link", "target/bin")]
    for folder in ("target", "target/bin"):
        for name in ("git", "gh", "zstd"):
            setup += step("write", f"{folder}/{name}", "#!/bin/sh\necho ran >> ran-planted\nexit 97\n")
            setup += step("chmod", f"{folder}/{name}", "755")
    entries = {"empty": "", "dot": ".", "relative": "bin", "absolute": "{CWD}/target/bin",
               "link": "{CWD}/target/../link"}
    for label, entry in entries.items():
        # An absolute entry is the operator's own for `--version`, which has no target.
        version = [["--version"]] if label in ("empty", "dot", "relative") else []
        case(f"planted-{label}", [*setup, *inside(f"{entry}:{OUTSIDE}")], ["doctor", "."],
             ["update", ".", "--dry-run"], *version, pins=NO_PINS)


# ------------------------------------------------------------------- tests/test_retention_status.py

def unattended(label, setup):
    """An unattended run, built as the cases of that run are."""
    m13.m12.FOUND.clear()
    m13.command(label, m13.TEXT, setup)
    spec = m13.FOUND.pop(f"m13-unattended-{label}")
    m13.m12.FOUND.clear()
    FOUND[f"m15-{label}"] = spec | {"id": f"m15-{label}"}


def release_copy():
    """Only the release's own copy of the script runs, whatever the repository holds."""
    forge = "target/scripts/workflow_forge.py"
    changes = {
        "argparse-added": step("write", "target/scripts/argparse.py", m9a.PLANTED),
        "json-package-added": [*step("mkdir", "target/scripts/json"),
                               *step("write", "target/scripts/json/__init__.py", m9a.PLANTED)],
        "forge-link": [*step("move", forge, "outside.py"), *step("link", forge, "../../outside.py")],
        "script-changed": step("write", m9a.SCRIPT, m9a.PLANTED),
        "forge-changed": step("append", forge, "# mine\n"),
    }
    reads = (["status", "target", "--retention"], ["doctor", "target", "--retention"],
             ["doctor", "target", "--retention", "--json"], ["verify", "target"], DOCTOR)
    for label, change in changes.items():
        case(f"copy-{label}", m9a.installed_own(*change, policy=m9a.NOTIFY), *reads, pins=NO_PINS)
    added = [*changes["argparse-added"], *COMMIT]
    case("copy-cleanup-argparse-added", m9a.installed_own(*added, policy=("both", {"finished_items": 2})),
         ["retention-cleanup", "target"])
    other = m9a.installed_own(*step("unpack", m9a.OWN, "release"), *step("record", {"workflow_version": "2.22.0"}),
                              *step("remove", f"source/{m9a.OWN}"), "--discard", "release", policy=m9a.NOTIFY)
    case("copy-no-release-to-check", other, ["--release-dir", "release", "doctor", "target", "--retention"],
         pins=NO_PINS)
    planted = step("write", "target/scripts/argparse.py", m9a.PLANTED)
    # A Ctrl-C while the script runs: nothing of the copy stays in the temporary folder.
    stopped = [*m13.world(1, m13.OLD_ONES, answers={"report": {"before": [["stop"]]}}), "--interruptible"]
    case("copy-status-interrupted", stopped, ["status", "target", "--retention"])
    FOUND["m15-copy-status-interrupted"]["defect"] = "DIV-INTERRUPT-TRACEBACK"
    unattended("copy-unattended-argparse-added", [*m13.world(1, m13.OLD_ONES), *planted, *COMMIT])
    unattended("copy-unattended-forge-changed", [*m13.world(1, m13.OLD_ONES),
                                                 *step("append", "target/scripts/workflow_forge.py", "# mine\n"),
                                                 *COMMIT])


# ------------------------------------------------------------------- test_update_ergonomics_e2e.py

def ergonomics_cases():
    """A process item that is implementing, or a legacy one, taken through an update."""
    implementing = item_a()
    legacy = [*state({"old-item": item("LEGACY_READY", "1", "product")}), *COMMIT]
    for label, seed in (("process", implementing), ("legacy", legacy)):
        setup = [*OLD, *seed]
        case(f"ergonomics-{label}", setup, DOCTOR, DRY, run("update", "target"), ["status", "target"])
        case(f"ergonomics-{label}-down", setup, run("update", "target"), ["--release-version", "90.1.0", *DOCTOR],
             ["--release-version", "90.1.0", *DRY], ["--release-version", "90.2.0", *DOCTOR])


# ------------------------------------------------------------------- test_bootstrap_e2e.py

def bootstrap_cases():
    plain = [*SOURCES, "--target", "plain"]
    edit = ["step", "write", "target/scripts/parity_state.py", "# edited\n"]
    discovery("round-trip", plain, ["status", "target"], run("bootstrap", "target"), ["verify", "target"],
              ["bootstrap", "target"], run("uninstall", "target"))
    discovery("drift", plain, run("bootstrap", "target"), edit, ["verify", "target"], ["update", "target"],
              run("update", "target", "--force"), ["verify", "target"])
    live = {"my-item": item("PLANNING", "2.1") | {"work_item_id": "my-item", "registry_path": None}}
    kept = [*OLD, *state(live, active_work_item_id="my-item"),
            *write(".ai-review/runtime/WORKTREE_IDENTITY.json", '{"mine": true}\n'),
            *write("scripts/parity_state.py", "# damaged\n")]
    # .ai-review/ is ignored by this repository, so the recording holds a copy of the marker.
    marker = quiet("cp .ai-review/runtime/WORKTREE_IDENTITY.json ../kept.json")[1]
    case("e2e-live-state", [*kept, "--discard", "target/.ai-review"], run("update", "target", "--force"),
         ["step", *json.loads(marker)], ["verify", "target"], ["status", "target"])


# ------------------------------------------------------------------- test_manager_version.py

LISTED = "{COMPONENT}/fixtures/m15_pins.json"


def missing_release_cases():
    """No release is published, or the source that a pin names holds nothing."""
    none = ["--release-source", "no-source", "--pinned-only"]
    empty = [*step("mkdir", "work")]
    unmanaged = ["--target", "plain"]

    def hinted(label, setup, *commands, pins=NO_PINS):
        case(f"hint-{label}", setup, *commands, pins=pins)

    hinted("releases", unmanaged, [*none, "releases"])
    for command in ("bootstrap", "update"):
        hinted(command, unmanaged, [*none, command, "target"])
    hinted("managed", ["--target", "updated-90.2.0"], [*none, "verify", "target"], [*none, "status", "target"])
    hinted("requested", unmanaged, [*none, "--release-version", "2.6.0", "status", "target"])
    hinted("cannot-fetch", unmanaged, [*none, "--release-version", "2.6.0", "status", "target"], pins=LISTED)
    hinted("unmanaged-status", unmanaged, [*none, "status", "target"])
    hinted("manager-root", [*unmanaged, *empty], ["--manager-root", "work", *none, "releases"], pins=LISTED)


# ------------------------------------------------------------------- test_release_source.py

def package_build_cases():
    """Python writes the three files of a package, the port refuses and writes none. WROTE names
    them; their bytes are not recorded, because zlib builds differ in what they compress to."""
    named = ["step", *json.loads(outside("ls out > WROTE")[1])]
    case("package-build", ["--unpack", "90.1.0", "--target", "plain", *step("mkdir", "out"), "--discard", "out"],
         ["!", "package", "build", "release", "--out", "out"], named,
         ["!", "package", "build", "nothing", "--out", "out"])
    FOUND["m15-package-build"]["defect"] = "DIV-PACKAGE-BUILD"


def build():
    FOUND.clear()
    for make in (doctor_cli_cases, operator_ux_cases, operator_ux_report_cases,
                 operator_ux_readonly_cases,
                 read_only_cases,
                 release_metadata_cases,
                 discovery_cases, ergonomics_cases, policy_report_cases,
                 option_after_adopt_cases, bootstrap_cases, missing_release_cases,
                 planted_programs, release_copy, package_build_cases):
        make()
    return {name: json.dumps(spec, indent=1) + "\n" for name, spec in FOUND.items()}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args(argv)
    wanted = build()
    committed = {path.parent.name for path in CASES.glob("m15-*/case.json")}
    stale = sorted(name for name in wanted.keys() | committed
                   if name not in wanted or name not in committed
                   or (CASES / name / "case.json").read_text("utf-8") != wanted[name])
    if args.check:
        print("".join(f"differs: {name}\n" for name in stale), end="")
        return 1 if stale else 0
    for name in stale:
        if name in wanted:
            (CASES / name).mkdir(exist_ok=True)
            (CASES / name / "case.json").write_text(wanted[name], "utf-8")
        else:
            print(f"not generated any more, delete by hand: {name}")
    print(f"{len(wanted)} cases, {len(stale)} written or stale")
    return 0


if __name__ == "__main__":
    sys.exit(main())
