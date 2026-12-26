#!/usr/bin/env python3
"""Write the m9b-* cases: `bootstrap`, `update` with and without `--dry-run`, `uninstall`,
`adopt-retention-policy` and `package verify`.

    gen_m9b_cases.py           write every case.json
    gen_m9b_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record`. Each case is a command line
run through `fixtures/run_case.py`; `--scrub` there takes the place of normalizers.
"""
import argparse
import hashlib
import json
import sys
from pathlib import Path

COMPONENT = Path(__file__).resolve().parent.parent
CASES = COMPONENT / "cases"
ORACLE = "{ORACLE}"
MANAGER = "{RUST_TARGET}/workflow-manager"
PYTHON = ["{PYTHON}", "-s", "-S", "-B", "{COMPONENT}/adapters/manager_cli.py"]
PINS = "{COMPONENT}/fixtures/pins.json"
NO_PINS = "{COMPONENT}/fixtures/m9a_no_pins.json"
VERSION = "1.23.3"
FOUND = {}

BOTH = ["--source", "90.1.0", "--source", "90.2.0"]
CACHED = ["--cache", "90.1.0", "--cache", "90.2.0", *BOTH]
PLAIN = [*CACHED, "--target", "plain"]
OLD = [*CACHED, "--target", "installed-90.1.0"]
NEW = [*CACHED, "--target", "updated-90.2.0"]
RECORD = "target/.workflow-manager/installation.json"
POLICY = "target/.workflow-manager/retention-policy.json"
ADOPTION = "target/.workflow-manager/retention-adoption.json"


def step(*parts):
    return ["--step", json.dumps(list(parts))]


def then(*parts):
    return ["--then", json.dumps(list(parts))]


def case(label, command, setup=(), pins=None, normalize=None):
    """`pins` runs both sides with that pin file, the Rust one with the Manager's version too."""
    name = f"m9b-{label}"
    assert name not in FOUND, name
    python, ours = PYTHON, [MANAGER]
    if pins:
        python = [*PYTHON, "--pins", pins]
        ours = ["{RUST_TARGET}/workflow-manager-parity-cli", "--pins", pins, "--manager-version", VERSION]
    start = ["{PYTHON}", "{COMPONENT}/fixtures/run_case.py", "--scrub", *setup]
    # The Python program is its words and the tree; the Rust one is its words.
    FOUND[name] = {"id": name, "kind": "cli", "cwd_tree": True, "argv": {
        "python": [*start, "--program", str(len(python) + 1), "--", *python, ORACLE, *command],
        "rust": [*start, "--program", str(len(ours)), "--", *ours, *command]}}
    if normalize:
        FOUND[name]["normalize"] = normalize


# ------------------------------------------------------------------- bootstrap

def bootstrap_cases():
    def boot(label, setup=PLAIN, options=(), before=(), target="target", pins=None):
        case(f"bootstrap-{label}", [*before, "bootstrap", target, *options], setup, pins)

    empty = [*CACHED, *step("mkdir", "target"), *step("commit")]
    write = lambda path, text: step("write", f"target/{path}", text)
    boot("plain")
    boot("empty", empty)
    boot("own-claude-and-gitignore", [*empty, *write("CLAUDE.md", "\n\n# mine\n"), *write(".gitignore", "mine")])
    boot("own-claude-with-the-marker",
         [*empty, *write("CLAUDE.md", "old\n<!-- workflow-manager:end -->\n\n# mine\n")])
    boot("own-state", [*PLAIN, *write("docs/ai-workflow/WORKFLOW_STATE.json", "{}\n"),
                       *write("docs/ACTIVE_MILESTONE.md", "# Active milestone\n\nNone.\n")])
    boot("same-bytes-in-the-way", [*PLAIN, *write("scripts/parity_state.py", 'VERSION = "90.2.0"\n')])
    in_the_way = {
        "file": write("scripts/parity_state.py", "mine\n"),
        "folder": step("mkdir", "target/scripts/parity_state.py"),
        "file-for-a-folder": write("scripts", "mine\n"),
        "record-folder": step("mkdir", RECORD),
        "claude-folder": [*step("remove", "target/CLAUDE.md"), *step("mkdir", "target/CLAUDE.md")],
        "link-outside": [*step("mkdir", "outside"), *step("link", "target/scripts", "../outside")],
        "link-into-git": step("link", "target/scripts", ".git"),
        "file-link-outside": [*step("write", "outside", "mine\n"), *step("mkdir", "target/scripts"),
                              *step("link", "target/scripts/parity_state.py", "../../outside")],
        "dangling-link-outside": [*step("mkdir", "target/scripts"),
                                  *step("link", "target/scripts/parity_state.py", "../../nowhere")],
    }
    for label, setup in in_the_way.items():
        boot(f"way-{label}", [*PLAIN, *setup, "--still"])
        boot(f"force-{label}", [*PLAIN, *setup, *([] if label == "file" else ["--still"])], ["--force"])
    boot("link-inside", [*PLAIN, *step("mkdir", "target/tools"), *step("link", "target/scripts", "tools")])
    boot("managed", [*OLD, "--still"])
    boot("managed-force", [*OLD, "--still"], ["--force"])
    boot("record-broken", [*OLD, *step("write", RECORD, "{"), "--still"])
    boot("no-git", [*PLAIN, "--no-git", "--still"])
    boot("missing", [*CACHED, "--still"])
    boot("not-a-folder", [*CACHED, *step("write", "target", "a file\n"), "--still"])
    boot("worktree", [*PLAIN, *step("git", "worktree", "add", "-q", "../wt")], target="wt")
    boot("runtime", options=["--profile", "runtime"])
    boot("full", options=["--profile", "full"])
    boot("unknown-profile", [*PLAIN, "--still"], ["--profile", "all"])
    boot("named-older", before=["--release-version", "90.1.0"])
    boot("named-word", [*PLAIN, "--still"], before=["--release-version", "latest"])
    boot("named-empty", [*PLAIN, "--still"], before=["--release-version", ""])
    boot("named-unpublished", [*PLAIN, "--still"], before=["--release-version", "99.0.0"])
    boot("release-dir", ["--unpack", "90.1.0", "--target", "plain"], before=["--release-dir", "release"])
    boot("release-dir-no-temporary", ["--unpack", "90.1.0", "--target", "plain", "--no-room", "--still"],
         before=["--release-dir", "release"])
    boot("release-dir-missing", ["--target", "plain", "--still"], before=["--release-dir", "release"])
    boot("manager-root", before=["--manager-root", "nowhere"])
    boot("cold", [*BOTH, "--target", "plain"])
    boot("pinned-only", [*PLAIN, "--still"], before=["--pinned-only"], pins=NO_PINS)
    boot("source-missing", ["--target", "plain", "--still"], pins=NO_PINS)
    cold = [*BOTH, "--target", "plain", "--still"]
    damaged = step("write", "source/90.2.0/workflow-90.2.0.tar.gz", "not it")
    boot("archive-damaged", [*cold, *damaged], pins=NO_PINS)
    boot("archive-missing", [*BOTH, "--target", "plain", *step("remove", "source/90.2.0/workflow-90.2.0.tar.gz")],
         pins=NO_PINS)
    newer = [*PLAIN, *step("release", "91.1.0", {"needs": "9.0.0"})]
    boot("needs-newer-skipped", [*newer, "--discard", "source", "--discard", "cache"], pins=NO_PINS)
    boot("needs-newer-named", [*newer, "--still", "--discard", "source", "--discard", "cache"],
         before=["--release-version", "91.1.0"], pins=NO_PINS)
    boot("quoted", [*PLAIN, *step("move", "target", "my 'own' target")], target="my 'own' target")
    boot("newline", [*PLAIN, *step("move", "target", "two\nlines")], target="two\nlines")
    boot("nonutf8", [*PLAIN, *step("move", "target", "b:t\\xff")], target="b:t\\xff")
    boot("full-stdout", [*PLAIN, "--full-stdout"])
    boot("closed-stdout", [*PLAIN, "--closed-stdout"])
    boot("twice", [*PLAIN, *then("still", "bootstrap", "target")])
    # A folder that cannot be written, halfway through the list: what is left, and what verify says.
    halfway = [*PLAIN, *step("mkdir", "target/docs/ai-workflow"),
               *step("chmod", "target/docs/ai-workflow", "555"), "--restore", "target/docs/ai-workflow"]
    boot("halfway", [*halfway, *then("run", "verify", "target"), *then("run", "status", "target")])


# ------------------------------------------------------------------- update

def append(path, text="# mine\n"):
    return step("append", f"target/{path}", text)


def link(path, to, move="outside"):
    return [*step("move", f"target/{path}", move), *step("link", f"target/{path}", to)]


def updates():
    """label: (setup, the options before the command, the options after it, the pins)."""
    found = {}

    def add(label, setup=OLD, before=(), after=(), pins=None):
        found[label] = (list(setup), list(before), list(after), pins)

    add("newest")
    add("same", NEW)
    add("named-same", OLD, ["--release-version", "90.1.0"])
    add("named-newer", OLD, ["--release-version", "90.2.0"])
    add("named-older", NEW, ["--release-version", "90.1.0"])
    add("named-word", OLD, ["--release-version", "latest"])
    add("named-unpublished", OLD, ["--release-version", "99.0.0"])
    add("release-dir", ["--unpack", "90.2.0", "--target", "installed-90.1.0"], ["--release-dir", "release"])
    add("to-runtime", OLD, after=["--profile", "runtime"])
    add("edited", [*OLD, *append("scripts/parity_state.py")])
    add("edited-force", [*OLD, *append("scripts/parity_state.py")], after=["--force"])
    add("edited-leaving", [*OLD, *append(".claude/commands/parity-old.md")])
    add("edited-leaving-force", [*OLD, *append(".claude/commands/parity-old.md")], after=["--force"])
    add("half-applied", [*OLD, *step("write", "target/scripts/parity_state.py", 'VERSION = "90.2.0"\n')])
    add("deleted", [*OLD, "--remove", "docs/ai-workflow/parity.schema.json", "--remove",
                    ".claude/commands/parity-old.md"])
    add("state-missing", [*OLD, "--remove", "docs/ai-workflow/WORKFLOW_STATE.json"])
    add("mode", [*NEW, *step("chmod", "target/scripts/parity-tool.sh", "644")])
    add("claude-own", [*OLD, *step("write", "target/CLAUDE.md", "# only mine\n")])
    add("claude-gone", [*OLD, "--remove", "CLAUDE.md"])
    add("claude-kept-tail", [*OLD, *append("CLAUDE.md", "\n# mine\n")])
    add("gitignore-own", [*OLD, *step("write", "target/.gitignore", "mine\n")])
    add("gitignore-gone", [*OLD, "--remove", ".gitignore"])
    add("in-the-way", [*OLD, *step("write", "target/.claude/commands/parity-review.md", "mine\n")])
    add("in-the-way-force", [*OLD, *step("write", "target/.claude/commands/parity-review.md", "mine\n")],
        after=["--force"])
    add("gitignore-folder", [*OLD, *step("remove", "target/.gitignore"), *step("mkdir", "target/.gitignore")], after=["--force"])
    add("folder-in-the-way", [*OLD, *step("mkdir", "target/.claude/commands/parity-review.md")], after=["--force"])
    add("file-link", [*OLD, *link("scripts/parity_state.py", "../../outside")])
    add("file-link-force", [*OLD, *link("scripts/parity_state.py", "../../outside")], after=["--force"])
    add("file-link-inside", [*OLD, *link("scripts/parity_state.py", "../kept", "target/kept")])
    add("leaving-link", [*OLD, *link(".claude/commands/parity-old.md", "../../../outside")], after=["--force"])
    add("folder-link", [*OLD, *link("scripts", "../outside")])
    add("folder-link-inside", [*OLD, *link("scripts", "tools", "target/tools")])
    add("folder-link-git", [*OLD, *link("scripts", ".git/kept", "target/.git/kept")], after=["--force"])
    add("own-files", [*OLD, *step("write", "target/.claude/commands/mine.md", "mine\n")])
    add("no-git", [*OLD, "--no-git"])
    add("unmanaged", PLAIN)
    add("unmanaged-named", PLAIN, ["--release-version", "90.2.0"])
    add("absent", CACHED)
    add("record-broken", [*OLD, *step("write", RECORD, "{ not json\n")])
    add("record-not-object", [*OLD, *step("write", RECORD, "[]\n")])
    add("record-without-fields", [*OLD, *step("write", RECORD, '{"schema_version": 1}\n')])
    add("record-newer-schema", [*OLD, *step("record", {"schema_version": 99})])
    for label, value in {"null": None, "number": 90, "boolean": True, "word": "latest", "empty": "",
                         "list": ["90.1.0"]}.items():
        setup = [*OLD, *step("record", {"workflow_version": value})]
        add(f"record-{label}", setup)
        add(f"record-{label}-named", setup, ["--release-version", "90.2.0"])
    add("record-unpublished", [*OLD, *step("record", {"workflow_version": "89.0.0"})])
    add("record-above", [*OLD, *step("record", {"workflow_version": "92.0.0"})])
    add("record-above-pinned-only", [*OLD, *step("record", {"workflow_version": "92.0.0"})], ["--pinned-only"],
        pins=NO_PINS)
    add("record-profile", [*OLD, *step("record", {"profile": "everything"})])
    add("record-managed-outside", [*OLD, *step("record", {"managed": {"../x": {"sha256": "0",
                                                                               "executable": False}}})])
    add("record-managed-outside-force", [*OLD, *step("record", {"managed": {"../x": {"sha256": "0",
                                                                                     "executable": False}}})],
        after=["--force"])
    add("record-managed-git-force", [*OLD, *step("record", {"managed": {".git/HEAD": {"sha256": "0",
                                                                                    "executable": False}}})],
        after=["--force"])
    add("record-managed-entry", [*OLD, *step("record", {"managed": {"scripts/parity_state.py": []}})])
    newer = step("release", "91.1.0", {"needs": "9.0.0"})
    discard = ["--discard", "source", "--discard", "cache"]
    add("needs-newer-skipped", [*OLD, *newer, *discard], pins=NO_PINS)
    add("needs-newer-named", [*OLD, *newer, *discard], ["--release-version", "91.1.0"], pins=NO_PINS)
    add("floor-needs-newer", [*NEW, *newer, *discard], pins=NO_PINS)
    add("floor-none", ["--source", "90.1.0", "--target", "updated-90.2.0", "--discard", "cache"], pins=NO_PINS)
    add("floor-offline", ["--target", "updated-90.2.0"], pins=NO_PINS)
    add("floor-archive", [*BOTH, "--target", "updated-90.2.0", "--discard", "cache",
                          *step("remove", "source/90.2.0/workflow-90.2.0.tar.gz")])
    add("skips-a-release", [*BOTH, "--target", "installed-90.1.0", "--discard", "cache",
                            *step("release", "91.0.0"),
                            *step("remove", "source/91.0.0/workflow-91.0.0.tar.gz"),
                            "--discard", "source"], pins=NO_PINS)
    add("source-missing", ["--target", "installed-90.1.0"], pins=NO_PINS)
    add("quoted", [*OLD, *step("move", "target", "my 'own' target")])
    add("nonutf8", [*OLD, *step("move", "target", "b:t\\xff")])
    add("unmanaged-newline", [*PLAIN, *step("move", "target", "two\nlines")])
    return found


TARGETS = {"quoted": "my 'own' target", "nonutf8": "b:t\\xff", "unmanaged-newline": "two\nlines"}
#: Updates that refuse: the real run is checked to change nothing too.
REFUSED = ("edited", "edited-leaving", "in-the-way", "folder-in-the-way", "gitignore-folder", "file-link", "file-link-force",
           "folder-link", "folder-link-git", "unmanaged", "unmanaged-named", "absent", "record-broken",
           "record-not-object", "record-without-fields", "record-newer-schema", "record-null", "record-number",
           "record-boolean", "record-word", "record-empty", "record-list", "record-above",
           "record-above-pinned-only", "record-profile", "record-managed-outside", "named-word",
           "named-unpublished", "needs-newer-named", "floor-none", "floor-offline", "floor-archive", "source-missing",
           "record-managed-entry", "record-managed-outside-force", "record-list-named", "record-managed-git-force",
           "unmanaged-newline")


def update_cases():
    for label, (setup, before, after, pins) in updates().items():
        command = [*before, "update", TARGETS.get(label, "target"), *after]
        case(f"update-{label}", command, [*setup, *(["--still"] if label in REFUSED else [])], pins)
        # Nothing in the repository, .git, the cache or the home folder changes.
        case(f"dry-{label}", [*command, "--dry-run"], [*setup, "--still"], pins)
    # The dry run and the update of one repository name the same changes, one kind a case.
    kinds = {"added": "newest", "removed": "newest", "updated": "newest", "fixed": "mode",
             "created": "state-missing", "appended": "gitignore-own", "replaced": "claude-kept-tail",
             "prepended": "claude-own"}
    for kind, label in kinds.items():
        setup, before, after, pins = updates()[label]
        command = [*before, "update", "target", *after]
        case(f"both-{kind}", [*command, "--dry-run"], [*setup, "--still", *then("run", *command)], pins)
    for label, (setup, after) in {"twice": (OLD, []), "twice-force": ([*OLD, *append("scripts/parity_state.py")],
                                                                     ["--force"])}.items():
        case(f"update-{label}", ["update", "target", *after],
             [*setup, *then("run", "update", "target", *after)])
    case("update-full-stdout", ["update", "target"], [*OLD, "--full-stdout"])
    case("update-closed-stdout", ["update", "target"], [*OLD, "--closed-stdout"])
    for label, version in (("seven", 7), ("true", True), ("zero", 0), ("null", None), ("empty", ""), ("list", ["9"]),
                           ("word", "x")):
        odd = ["--cache", "90.1.0", "--target", "installed-90.1.0", "--unpack", "90.2.0",
               *step("manifest", "release/manifest.json", {"workflow_version": version})]
        command = ["--release-dir", "release", "update", "target"]
        case(f"both-release-version-{label}", [*command, "--dry-run"], [*odd, "--still", *then("run", *command)], PINS)
    case("dry-full-stdout", ["update", "target", "--dry-run"], [*OLD, "--still", "--full-stdout"])
    case("dry-closed-stdout", ["update", "target", "--dry-run"], [*OLD, "--still", "--closed-stdout"])
    case("dry-edited-closed-stdout", ["update", "target", "--dry-run"],
         [*OLD, *append("scripts/parity_state.py"), "--still", "--closed-stdout"])
    case("dry-cache-inside", ["--release-cache", "target/cache", "update", "target", "--dry-run"],
         [*BOTH, "--target", "installed-90.1.0", "--still"])
    case("dry-cache-inside-git", ["--release-cache", "target/.git/c", "update", "target", "--dry-run"],
         [*BOTH, "--target", "installed-90.1.0", "--still"])
    case("dry-cold", ["update", "target", "--dry-run"], [*BOTH, "--target", "installed-90.1.0"])
    case("update-cold", ["update", "target"], [*BOTH, "--target", "installed-90.1.0"])
    # A write that fails halfway: what is left, the output, and what verify says.
    read_only = {
        "folder": ["target/.claude/commands", "555"],
        "file": ["target/scripts/parity_state.py", "444"],
        "record": [RECORD, "444"],
        "record-folder": ["target/.workflow-manager", "555"],
    }
    for label, (path, mode) in read_only.items():
        setup = [*OLD, *step("chmod", path, mode), "--restore", path]
        case(f"update-read-only-{label}", ["update", "target"], [*setup, *then("run", "verify", "target")])
        case(f"dry-read-only-{label}", ["update", "target", "--dry-run"], [*setup, "--still"])


# ------------------------------------------------------------------- uninstall

def uninstall_cases():
    def remove(label, setup=OLD, target="target", before=()):
        case(f"uninstall-{label}", [*before, "uninstall", target], setup)

    bare = ["--target", "installed-90.1.0"]
    remove("intact", bare)
    remove("updated", ["--target", "updated-90.2.0"])
    remove("edited", [*bare, *append("scripts/parity_state.py"), *append("CLAUDE.md")])
    remove("partly-missing", [*bare, "--remove", "scripts/parity-tool.sh", "--remove",
                              ".claude/commands/parity-plan.md"])
    remove("own-files", [*bare, *step("write", "target/scripts/mine.py", "mine\n"),
                         *step("write", "target/.claude/commands/mine.md", "mine\n"),
                         *step("write", "target/.workflow-manager/mine", "mine\n")])
    remove("no-git", [*bare, "--no-git"])
    remove("unmanaged", ["--target", "plain", "--still"])
    remove("absent", ["--still"])
    remove("record-broken", [*bare, *step("write", RECORD, "{"), "--still"])
    remove("record-null-version", [*bare, *step("record", {"workflow_version": None})])
    remove("record-outside", [*bare, *step("write", "outside", "mine\n"),
                              *step("record", {"managed": {"../outside": {"sha256": "0", "executable": False}}}),
                              "--still"])
    remove("record-git", [*bare, *step("record", {"managed": {".git/HEAD": {"sha256": "0", "executable": False}}}),
                          "--still"])
    remove("folder-link", [*bare, *link("scripts", "../outside"), "--still"])
    remove("folder-link-inside", [*bare, *link("scripts", "tools", "target/tools")])
    remove("file-link", [*bare, *link("scripts/parity_state.py", "../../outside")])
    remove("record-folder-link", [*bare, *link(".workflow-manager", "../outside")])
    remove("read-only", [*bare, *step("chmod", "target/scripts", "555"), "--restore", "target/scripts",
                         *then("run", "verify", "target")])
    remove("twice", [*bare, *then("still", "uninstall", "target")])
    remove("quoted", [*bare, *step("move", "target", "my 'own' target")], "my 'own' target")
    remove("nonutf8", [*bare, *step("move", "target", "b:t\\xff")], "b:t\\xff")
    remove("full-stdout", [*bare, "--full-stdout"])
    remove("closed-stdout", [*bare, "--closed-stdout"])


# ------------------------------------------------------------------- adopt-retention-policy

def digest(policy):
    text = json.dumps(policy, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
    return hashlib.sha256(text.encode()).hexdigest()


def policy_of(mode, unattended=False):
    found = {"schema_version": 1, "mode": mode, "thresholds": {"finished_items": 2, "finished_folder_mib": 5}}
    if unattended:
        found["unattended"] = {"cleanup": True, "prune": False, "keep_recent": 3, "ttl_days": 30,
                               "prune_max_per_run": 2}
    return found


def policy_step(policy):
    return step("write", POLICY, json.dumps(policy) + "\n")


def sentences(policy):
    short = digest(policy)[:12]
    return f"Adopt the retention policy {short}.", f"Adopt the unattended retention policy {short}."


def adopt_cases():
    bare = ["--target", "installed-90.1.0"]

    def adopt(label, setup, confirm=None, target="target"):
        options = [] if confirm is None else ["--confirm", confirm]
        refused = [] if confirm is not None else ["--still"]
        case(f"adopt-{label}", ["adopt-retention-policy", target, *options], [*setup, *refused])

    states = {
        "no-file": [],
        "empty-object": step("write", POLICY, "{}"),
        "not-json": step("write", POLICY, "{"),
        "too-large": step("write", POLICY, " " * 5000),
        "folder": step("mkdir", POLICY),
        "link": [*step("write", "outside", "{}"), *step("link", POLICY, "../../outside")],
    }
    for label, setup in states.items():
        adopt(f"{label}-preview", [*bare, *setup])
        adopt(f"{label}-confirm", [*bare, *setup, "--still"], "Adopt the retention policy 000000000000.")
    for mode in ("off", "notify", "cleanup", "both"):
        for keyed in (False, True):
            if keyed and mode in ("off", "notify"):
                continue
            policy = policy_of(mode, keyed)
            name = f"{mode}-unattended" if keyed else mode
            ordinary, unattended = sentences(policy)
            right = unattended if keyed else ordinary
            setup = [*bare, *policy_step(policy)]
            adopt(f"{name}-preview", setup)
            adopt(f"{name}-right", setup, f"Yes. {right} Thanks.")
    plain, keyed = policy_of("notify"), policy_of("both", True)
    ordinary, unattended = sentences(plain)
    keyed_ordinary, keyed_unattended = sentences(keyed)
    old = sentences(policy_of("off"))[0]
    for label, policy, confirm in (
            ("wrong", plain, "yes"), ("empty-confirm", plain, ""), ("old-digest", plain, old),
            ("wrong-kind", plain, unattended), ("keyed-ordinary", keyed, keyed_ordinary),
            ("keyed-mixed", keyed, f"{keyed_ordinary} {keyed_unattended}"),
            ("keyed-old", keyed, sentences(policy_of("cleanup", True))[1]),
            ("nonutf8", plain, f"b:{ordinary} \\xff"), ("long", plain, ordinary + " " * 20000)):
        adopt(label, [*bare, *policy_step(policy), "--still"], confirm)
    setup = [*bare, *policy_step(plain)]
    adopt("record-folder", [*setup, *step("mkdir", ADOPTION), "--still"], ordinary)
    adopt("record-link", [*setup, *step("write", "outside", "mine\n"), *step("link", ADOPTION, "../../outside"),
                          "--still"], ordinary)
    adopt("directory-link", [*setup, *link(".workflow-manager", "../outside"), "--still"], ordinary)
    adopt("read-only", [*setup, *step("chmod", "target/.workflow-manager", "555"),
                        "--restore", "target/.workflow-manager", "--still"], ordinary)
    adopt("again", [*setup, *then("run", "adopt-retention-policy", "target", "--confirm", ordinary),
                    *then("still", "adopt-retention-policy", "target")], ordinary)
    # The file changes between the preview and the confirmation.
    case("adopt-changed-after-preview", ["adopt-retention-policy", "target"],
         [*setup, *then("write", POLICY, json.dumps(policy_of("both")) + "\n"),
          *then("still", "adopt-retention-policy", "target", "--confirm", ordinary)])
    # The states that a record gives, each previewed; the file is adopted first.
    for label, policy in (("adopted", plain), ("adopted-unattended", keyed)):
        right = sentences(policy)[1 if "unattended" in policy else 0]
        first = [*bare, *policy_step(policy)]
        case(f"adopt-{label}-preview", ["adopt-retention-policy", "target", "--confirm", right],
             [*first, *then("still", "adopt-retention-policy", "target")])
        case(f"adopt-{label}-changed-preview", ["adopt-retention-policy", "target", "--confirm", right],
             [*first, *then("write", POLICY, json.dumps(policy_of("both")) + "\n"),
              *then("still", "adopt-retention-policy", "target")])
    adopt("record-invalid-preview", [*setup, *step("write", ADOPTION, "{}\n")])
    adopt("record-only-preview", [*bare, *step("write", ADOPTION, "{}\n")])
    adopt("unmanaged", ["--target", "plain", "--still"], ordinary)
    adopt("record-broken", [*setup, *step("write", RECORD, "{"), "--still"], ordinary)
    adopt("quoted", [*setup, *step("move", "target", "my 'own' target")], None, "my 'own' target")
    adopt("nonutf8-target", [*setup, *step("move", "target", "b:t\\xff")], ordinary, "b:t\\xff")
    case("adopt-closed-stdout", ["adopt-retention-policy", "target"], [*setup, "--closed-stdout", "--still"])
    case("adopt-full-stdout", ["adopt-retention-policy", "target", "--confirm", ordinary],
         [*setup, "--full-stdout"])


# ------------------------------------------------------------------- package

def package_cases():
    archive = "source/90.1.0/workflow-90.1.0.tar.gz"
    sha = hashlib.sha256((COMPONENT / "fixtures/releases/90.1.0/workflow-90.1.0.tar.gz").read_bytes()).hexdigest()
    source = ["--source", "90.1.0"]

    def verify(label, options=(), setup=source, path=archive, before=()):
        case(f"package-{label}", [*before, "package", "verify", path, *options], setup)

    damaged = [*source, *step("write", archive, "not it")]
    verify("right")
    verify("digest", ["--sha256", sha])
    verify("digest-upper", ["--sha256", sha.upper()])
    verify("digest-wrong", ["--sha256", "0" * 64])
    verify("digest-empty", ["--sha256", ""])
    verify("digest-nonutf8", ["--sha256", "b:\\xff"])
    # The digest is compared before anything is unpacked.
    verify("digest-wrong-damaged", ["--sha256", sha], damaged)
    verify("damaged", setup=damaged)
    verify("empty", setup=[*source, *step("write", archive, "")])
    verify("missing", path="nowhere.tar.gz")
    verify("missing-with-digest", ["--sha256", sha], path="nowhere.tar.gz")
    verify("folder", path="source")
    verify("folder-with-digest", ["--sha256", sha], path="source")
    verify("quoted", setup=[*source, *step("move", archive, "my 'own' archive")], path="my 'own' archive")
    verify("nonutf8", setup=[*source, *step("move", archive, "b:t\\xff")], path="b:t\\xff")
    verify("twice", setup=[*source, *then("run", "package", "verify", archive)])
    verify("closed-stdout", setup=[*source, "--closed-stdout"])
    verify("temporary-missing", setup=[*source, "--env", "TMPDIR=nowhere"])
    verify("no-temporary", setup=[*source, "--no-room"])


# ------------------------------------------------------------------- in one repository

def sequence_cases():
    edit = ["append", "target/scripts/parity_state.py", "# mine\n"]
    case("sequence-life", ["--release-version", "90.1.0", "bootstrap", "target"], [
        *PLAIN, *then("run", "verify", "target"), *then(*edit), *then("still", "update", "target", "--dry-run"),
        *then("still", "update", "target"), *then("run", "update", "target", "--force"),
        *then("run", "verify", "target"), *then("run", "uninstall", "target"), *then("run", "status", "target")])
    case("sequence-again", ["bootstrap", "target", "--profile", "runtime"], [
        *PLAIN, *then("run", "uninstall", "target"), *then("run", "bootstrap", "target"),
        *then("still", "update", "target", "--dry-run"), *then("run", "update", "target"),
        *then("run", "--release-version", "90.1.0", "update", "target"), *then("run", "verify", "target")])


# ------------------------------------------------------------------- what the coverage ledger names

def release_cases():
    """Pinned releases, `--release-dir`, the `--manager-root` alias and the cache."""
    def boot(label, setup, before=(), pins=PINS):
        case(f"bootstrap-{label}", [*before, "bootstrap", "target"], setup, pins)

    verify = then("run", "verify", "target")
    boot("pins", [*PLAIN, *verify, *then("run", "releases")])
    case("sequence-pins-newest", ["--release-version", "90.1.0", "bootstrap", "target"],
         [*PLAIN, *then("run", "update", "target"), *verify], PINS)
    offline = ["--cache", "90.1.0", "--target", "plain"]
    boot("pins-offline", [*offline, *verify, *then("run", "releases")])
    damaged = step("append", "cache/90.2.0/tree/manifest.json", " ")
    boot("broken-cache", [*PLAIN, *damaged, *verify])
    # The fetched release replaces the damaged one: only the first of two commands says so.
    case("verify-broken-cache-twice", ["verify", "target"], [*NEW, *damaged, *verify], PINS)
    # The copy of the cached release ends within its first file.
    case("bootstrap-cache-copy-cut-short", ["bootstrap", "target"], [*PLAIN, "--file-limit", "512"], PINS,
         normalize=[{"name": "temporary-name", "where": "stderr:re:discarding cache entry"}])
    entry = "cache/90.2.0"
    boot("cache-undeletable", [*PLAIN, *step("write", f"{entry}/complete", "0" * 64 + "\n"),
                               *step("chmod", f"{entry}/tree", "555"), "--restore", f"{entry}/tree"])
    unpacked = ["--unpack", "90.1.0", "--target", "plain"]
    directory = ["--release-dir", "release"]
    altered = step("append", "release/manifest.json", " ")
    boot("release-dir-pinned", [*unpacked, *then("run", "status", "target")], directory)
    # A line for stderr that cannot be written stops the command before it installs anything.
    boot("full-stderr-broken-cache", [*PLAIN, *step("append", "cache/90.2.0/tree/manifest.json", " "), "--full-stderr"])
    case("bootstrap-full-stderr-release-dir-pinned", [*directory, "bootstrap", "target"],
         [*unpacked, "--full-stderr", "--discard", "tmp"], PINS)  # DIV-SNAPSHOT-LEFT
    boot("full-stderr-named-older", [*PLAIN, "--full-stderr"], ["--release-version", "90.1.0"])
    case("full-stderr-update-edited", ["update", "target"],
         [*OLD, *append("scripts/parity_state.py"), "--full-stderr"], PINS)
    boot("release-dir-altered", [*unpacked, *altered, "--still"], directory)
    boot("release-dir-other", [*unpacked, "--still"], [*directory, "--release-version", "90.2.0"])
    boot("release-dir-local", [*unpacked, *then("run", *directory, "status", "target"), *verify], directory, NO_PINS)
    boot("unpublished-pinned-only", [*PLAIN, "--still"], ["--pinned-only", "--release-version", "99.0.0"])
    alias = "root/distribution/workflow"
    checkout = [*unpacked, *step("mkdir", alias), *step("move", "release", f"{alias}/90.1.0")]
    named = ["--manager-root", "root", "--release-version", "90.1.0"]
    boot("alias-local", [*checkout, *then("run", "--manager-root", "root", "releases")], named, NO_PINS)
    boot("alias-altered", [*checkout, *step("append", f"{alias}/90.1.0/manifest.json", " "), "--still"], named)
    case("bootstrap-release-cache", ["--release-cache", "other", "bootstrap", "target"],
         [*PLAIN, *then("run", "--release-cache", "other", "releases")], PINS)
    boot("alias-absent", [*PLAIN, *step("mkdir", "root")], ["--manager-root", "root"])
    boot("unreachable", ["--target", "plain", "--source", "90.2.0",
                         *step("remove", "source/90.2.0"), "--still"], pins=PINS)
    reports = [*then("run", "status", "target"), *verify]
    edited = then("write", "target/scripts/parity_state.py", "# clobbered\n")
    case("sequence-older-reports", ["--release-version", "90.1.0", "bootstrap", "target"],
         [*PLAIN, *reports, *edited, *reports], PINS)
    lifecycle = [part for command in ("verify", "status", "update", "verify", "uninstall")
                 for part in then("run", command, "target")]
    case("sequence-lifecycle", ["bootstrap", "target"], [*PLAIN, *lifecycle], PINS)


def refusal_cases():
    case("update-edited-named", ["--release-version", "90.2.0", "--release-cache", "cache", "update", "target"],
         [*OLD, *append("scripts/parity_state.py"), "--still"])
    case("bootstrap-way-file-and-folder", ["bootstrap", "target"],
         [*PLAIN, *step("write", "target/scripts/parity_state.py", "mine\n"),
          *step("mkdir", "target/scripts/parity-tool.sh"), "--still"])
    for force in ((), ("--force",)):
        suffix = "-force" if force else ""
        for ancestor in (".claude", "scripts"):
            name = ancestor.strip(".")
            written = step("write", f"target/{ancestor}", "a file\n")
            if not (ancestor == "scripts" and force):  # bootstrap-force-file-for-a-folder has that one
                case(f"bootstrap-file-at-{name}{suffix}", ["bootstrap", "target", *force],
                     [*PLAIN, *written, "--still"])
            case(f"update-file-at-{name}{suffix}", ["update", "target", *force],
                 [*OLD, *step("remove", f"target/{ancestor}"), *written, "--still"])
        case(f"bootstrap-file-at-record-folder{suffix}", ["bootstrap", "target", *force],
             [*PLAIN, *step("write", "target/.workflow-manager", "a file\n"), "--still"])
    case("update-folder-link-force", ["update", "target", "--force"],
         [*OLD, *link("scripts", "../outside"), "--still"])
    case("update-folder-at-a-release-file-force", ["update", "target", "--force"],
         [*OLD, *step("remove", "target/scripts/parity_state.py"), *step("mkdir", "target/scripts/parity_state.py"), "--still"])
    case("update-record-tmp-folder", ["update", "target"], [*OLD, *step("mkdir", RECORD + ".tmp"), "--still"])
    leftover = step("write", RECORD + ".tmp", "left over\n")
    case("update-record-tmp-left", ["update", "target"], [*OLD, *leftover])
    case("bootstrap-record-tmp-left", ["bootstrap", "target"], [*PLAIN, *leftover])
    # The findings of a refusal in the dry run's report, with all Workflow data and without.
    edit = [*append("scripts/parity_state.py"), *step("commit")]
    case("dry-edited-committed", ["update", "target", "--dry-run"], [*OLD, *edit, "--still"])
    case("dry-edited-data-missing", ["update", "target", "--dry-run"],
         [*OLD, *step("remove", "target/docs/ai-workflow/WORKFLOW_CONFIG.json"), *edit, "--still"])


def confirmation_cases():
    bare = ["--target", "installed-90.1.0"]
    plain, changed, keyed = policy_of("notify"), policy_of("both"), policy_of("both", True)
    ordinary, unattended = sentences(plain)

    def adopt(label, policy, confirm, *extra):
        case(f"adopt-{label}", ["adopt-retention-policy", "target", "--confirm", confirm],
             [*bare, *policy_step(policy), *extra])

    short = digest(plain)[:12]
    adopt("other-words", plain, f"Yes:   ADOPT\n the  Retention policy {short.upper()}. thanks")
    adopt("sentence-twice", plain, f"{ordinary} {ordinary}")
    again = ["run", "adopt-retention-policy", "target", "--confirm"]
    rewrite = then("write", POLICY, json.dumps(changed) + "\n")
    adopt("re-adopted", plain, ordinary, *rewrite, *then(*again, sentences(changed)[0]))
    adopt("old-after-adoption", plain, ordinary, *rewrite, *then("still", *again[1:], ordinary))
    adopt("keyed-wrong-digest", keyed, unattended, "--still")
    adopt("keyed-no-sentence", keyed, "yes please", "--still")
    adopt("unkeyed-mixed", plain, f"{ordinary} {unattended}", "--still")
    refused = policy_of("both", True)
    refused["unattended"]["keep_recent"] = 2
    adopt("keyed-schema", refused, sentences(refused)[1], "--still")


def build():
    FOUND.clear()
    for make in (bootstrap_cases, update_cases, uninstall_cases, adopt_cases, package_cases, sequence_cases,
                 release_cases, refusal_cases, confirmation_cases):
        make()
    return {name: json.dumps(spec, indent=1) + "\n" for name, spec in FOUND.items()}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args(argv)
    wanted = build()
    committed = {path.parent.name for path in CASES.glob("m9b-*/case.json")}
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
