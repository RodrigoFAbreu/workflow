#!/usr/bin/env python3
"""Write the m5-* cases: `install.py`, `Installation.write` and `child_env.py`.

    gen_m5_cases.py           write every case.json
    gen_m5_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record`. A case's folders are the steps of
`fixtures/m5_world.py`; the state that they are left in is the recorded file TREE.
"""
import argparse
import hashlib
import json
import sys
from pathlib import Path

COMPONENT = Path(__file__).resolve().parent.parent
CASES = COMPONENT / "cases"
SHIM = "{RUST_TARGET}/workflow-manager-parity-shim"
FOUND = {}

RECORD = ".workflow-manager/installation.json"
STATE = "docs/ai-workflow/WORKFLOW_STATE.json"
CONFIG = "docs/ai-workflow/WORKFLOW_CONFIG.json"
MILESTONE = "docs/ACTIVE_MILESTONE.md"
CI = ".github/workflows/workflow-conformance.yml"
PLAN, OLD, NEW = (f".claude/commands/parity-{name}.md" for name in ("plan", "old", "review"))
TOOL, STATE_PY, SCHEMA = "scripts/parity-tool.sh", "scripts/parity_state.py", "docs/ai-workflow/parity.schema.json"
MARKER = "<!-- workflow-manager:end -->"
R1, R2 = ["release", "r1", "90.1.0"], ["release", "r2", "90.2.0"]
ENTRY = {"sha256": "0" * 64, "executable": False}
SOURCE = {"kind": "local", "path": "elsewhere"}


def case(label, op, args, world=None):
    name = f"m5-{label}"
    assert name not in FOUND, name
    FOUND[name] = {
        "id": name, "kind": "function",
        "function": {"python": f"install_wrappers.{op}", "rust_op": f"install.{op}",
                     "rust_shim": ["{PYTHON}", "{COMPONENT}/fixtures/m5_world.py", SHIM]},
        "args": args, "kwargs": {"world": world or [["mkdir", "t"]]}}


def calls(label, world, *made):
    case(label, "run", [list(made)], world)


def do(name, **more):
    return {"do": name} | more


def bootstrap(release="r1", **more):
    return do("bootstrap", release=release, **more)


def update(release="r2", **more):
    return do("update", release=release, report=True, **more)


def plan(release="r2", **more):
    return do("plan", release=release, report=True, **more)


def plain(*steps, target="t"):
    return [R1, ["target", target, "plain"], *steps]


def installed(*steps, target="t"):
    return [R1, R2, ["target", target, "installed-90.1.0"], *steps]


def digest(text):
    return hashlib.sha256(text.encode()).hexdigest()


def sh(script):
    return do("sh", script=script)


def health(release):
    return [do("status", release=release), do("drift", release=release), do("verify", release=release), do("status")]


# ---------------------------------------------------------------- bootstrap

def bootstraps():
    calls("bootstrap-full", plain(), do("status"), bootstrap(source=SOURCE), *health("r1"), bootstrap())
    calls("bootstrap-runtime", plain(), bootstrap(profile="runtime"), *health("r1"))
    calls("bootstrap-empty-repository", [R1, ["mkdir", "t/.git"]], bootstrap(), *health("r1"))
    calls("bootstrap-newer", [R2, ["target", "t", "plain"]], bootstrap("r2"), *health("r2"))
    calls("bootstrap-umask", plain(["umask", "077"]), bootstrap())
    calls("bootstrap-not-a-target", [R1, ["mkdir", "none"], ["write", "file", ""]],
          bootstrap(target="missing"), bootstrap(target="file"), bootstrap(target="none"),
          bootstrap(target="./none//"), bootstrap(target="missing", profile="other"),
          bootstrap(target="missing", profile=""), do("status", target="missing"))
    calls("bootstrap-managed", installed(["target", "damaged", "plain"], ["write", f"damaged/{RECORD}", "{"],
                                         ["target", "null", "installed-90.1.0"],
                                         ["record", "null", [[["workflow_version"], None]]]),
          bootstrap(), bootstrap(force=True), bootstrap(target="damaged"), bootstrap(target="null"))
    calls("bootstrap-again-after-a-stop", plain(["write", f"t/{PLAN}", "Plan the work, then stop at the gate.\n"],
                                                ["chmod", f"t/{PLAN}", "600"],
                                                ["write", f"t/{MILESTONE}", "# Active milestone\n\nNone.\n"],
                                                ["write", f"t/{RECORD}.tmp", "half"]),
          bootstrap(), *health("r1"))
    calls("bootstrap-keeps-state", plain(["write", f"t/{STATE}", "{\"mine\": 1}\n"], ["chmod", f"t/{STATE}", "600"],
                                         ["write", f"t/{MILESTONE}", ""]),
          bootstrap(force=True), *health("r1"))
    calls("bootstrap-through-links", plain(["symlink", "real/commands", "t/.claude/commands"],
                                           ["mkdir", "t/.claude/real/commands"], ["symlink", "t", "link"],
                                           ["write", "t/notes.md", "Notes.\n"], ["rm", "t/CLAUDE.md"],
                                           ["symlink", "notes.md", "t/CLAUDE.md"]),
          bootstrap(target="link/../link"), do("uninstall", target="link"))


def collisions():
    own = [["write", f"t/{PLAN}", "Our own.\n"], ["write", f"t/{TOOL}", "Our own.\n"], ["chmod", f"t/{TOOL}", "640"]]
    calls("collision-own-files", plain(*own), bootstrap(), bootstrap(profile="runtime"), bootstrap(force=True))
    calls("collision-folder", plain(["mkdir", f"t/{PLAN}"], *own[1:]), bootstrap(), bootstrap(force=True))
    calls("collision-file-above", plain(["write", "t/scripts", "file"], ["write", "t/docs", "file"]),
          bootstrap(), bootstrap(force=True))
    calls("collision-merged-and-state", plain(["rm", "t/.gitignore"], ["mkdir", "t/.gitignore"], ["rm", "t/CLAUDE.md"],
                                              ["mkdir", "t/CLAUDE.md"], ["mkdir", f"t/{STATE}"]),
          bootstrap(), bootstrap(force=True))
    calls("collision-record", plain(["mkdir", f"t/{RECORD}.tmp"]), bootstrap(), bootstrap(force=True))
    calls("collision-record-folder", plain(["mkdir", f"t/{RECORD}/x"]), do("status"), bootstrap(force=True),
          do("uninstall"))
    calls("collision-manager-folder", plain(["write", "t/.workflow-manager", "file"]), do("status"), bootstrap(),
          do("uninstall"))
    calls("collision-fifo", plain(["mkdir", "t/scripts"], ["fifo", f"t/{TOOL}"]), bootstrap(), bootstrap(force=True))
    calls("collision-update", installed(["write", f"t/{NEW}", "Our own.\n"]), plan(), update(), update(force=True))
    calls("collision-update-same-bytes", installed(["write", f"t/{NEW}", "New in 90.2.0.\n"]), update())
    calls("collision-update-folders", installed(["mkdir", f"t/{NEW}"], ["rm", f"t/{SCHEMA}"], ["mkdir", f"t/{SCHEMA}/x"],
                                                ["rm", f"t/{OLD}"], ["mkdir", f"t/{OLD}"]),
          update(), update(force=True), do("uninstall"))
    calls("collision-update-file-above", installed(["rm", "t/scripts"], ["write", "t/scripts", "file"]),
          update(), update(force=True), do("drift", release="r1"), do("uninstall"))


def merges():
    fragment = "# head\n\none\n  two\n   # not this\nthree\n"
    for label, own in (("missing", None), ("empty", ""), ("no-newline", "build/"), ("newlines", "a\n\n\n"),
                       ("all-there", "three\n  two\none\n"), ("trimmed-line", "one\ntwo\nthree\n"),
                       ("crlf", "one\r\n  two\r\nthree\r\n"), ("other-breaks", "one\u000b  two\u000cthree"),
                       ("not-utf8", "\u00ff\none"), ("some-there", "one\nthree")):
        steps = [["mkdir", "t"]] if own is None else [["latin1", "t/.gitignore", own]]
        calls(f"merge-gitignore-{label}", steps, do("merge_gitignore", data=fragment),
              do("merge_gitignore", data=""), do("merge_gitignore", data="# only\n"))
    calls("merge-gitignore-bad-fragment", [["mkdir", "t"]], do("merge_gitignore", data="\u00ff\n"),
          do("merge_gitignore", data="a\n\u00e9"))
    calls("merge-gitignore-not-a-file", [["mkdir", "t/.gitignore"], ["symlink", "nowhere", "d/.gitignore"]],
          do("merge_gitignore", data="a\n"), do("merge_gitignore", target="d", data="a\n"))
    managed = f"# Rules\n\nStop.\n\n{MARKER}\n\n"
    for label, own in (("missing", None), ("empty", ""), ("own-text", "# Ours\n"), ("leading-newlines", "\n\n\n# Ours"),
                       ("marker", f"old\n{MARKER}\n# Ours\n"), ("marker-only", MARKER), ("marker-twice", f"{MARKER}a{MARKER}b"),
                       ("crlf", f"old\r\n{MARKER}\r\n# Ours\r\n"), ("not-utf8", f"\u00ff{MARKER}\u00e2\u0082x\u00ff"),
                       ("not-utf8-no-marker", "\u00c0\u0080 \u00f0\u009f\u0098 \u00ed\u00a0\u0080")):
        steps = [["mkdir", "t"]] if own is None else [["latin1", "t/CLAUDE.md", own]]
        calls(f"merge-claude-{label}", steps, do("merge_claude_md", data=managed), do("merge_claude_md", data="\n\n"),
              do("merge_claude_md", data="\u00ff"))
    calls("merge-claude-not-a-file", [["mkdir", "t/CLAUDE.md"]], do("merge_claude_md", data=managed))
    calls("managed-section", [["mkdir", "t"]],
          *(do("managed_claude_section", data=data) for data in
            ("", "text", managed, f"{MARKER}x{MARKER}", f"\u00ff{MARKER}\u00ff", "\u00ff")))
    for label, ignored, notes in (("own", "build/\n", f"old\n{MARKER}\nOurs.\n"), ("none", None, None),
                                  ("done", ".ai-review/\n", None), ("not-utf8", "\u00ff\n", "\u00ff\n")):
        steps = [step for name, text in ((".gitignore", ignored), ("CLAUDE.md", notes))
                 for step in ([["rm", f"t/{name}"]] if text is None else [["latin1", f"t/{name}", text]])]
        calls(f"merge-bootstrap-{label}", [R1, R2, ["target", "t", "plain"], *steps], bootstrap(), do("drift", release="r1"),
              update(), update())


def damaged_releases():
    def release(label, *changes, after=(), **more):
        world = [["release", "r1", "90.1.0", {"manifest": list(changes), **more}], ["target", "t", "plain"],
                 ["target", "i", "installed-90.1.0"], ["trees", "t", "i"], *after]
        calls(f"release-{label}", world, bootstrap(), plan("r1", target="i"), update("r1", target="i", force=True),
              do("drift", target="i", release="r1"), do("verify", target="i", release="r1"))

    release("changed-file", after=[["write", f"r1/payload/{STATE_PY}", "other"]])
    release("missing-file", after=[["rm", f"r1/payload/{TOOL}"]])
    release("changed-state-template", after=[["write", f"r1/templates/{CONFIG}", "other"], ["rm", f"i/{CONFIG}"]])
    release("changed-fragment", after=[["write", "r1/templates/.gitignore.workflow-fragment", "other\n"]])
    release("changed-section", after=[["write", "r1/templates/CLAUDE.md", "other\n"]])
    release("missing-fragment", after=[["rm", "r1/templates/.gitignore.workflow-fragment"]])
    release("no-fragment", templates={".gitignore.workflow-fragment": None})
    release("no-section", templates={"CLAUDE.md": None})
    # Artifacts are sorted by target path: 0 is parity-old, 1 parity-plan, 2 CLAUDE.md, 3 the ledger.
    release("path-number", [["artifacts", 1, "target_path"], 7])
    release("path-list", [["artifacts", 1, "target_path"], ["a"]])
    release("path-missing", [["artifacts", 1], {"category": "distribution"}])
    release("path-twice", [["artifacts", 1, "target_path"], OLD])
    release("path-parent", [["artifacts", 1, "target_path"], "../out.md"])
    release("path-absolute", [["artifacts", 1, "target_path"], "{W}/out.md"])
    release("path-inside-after-dots", [["artifacts", 1, "target_path"], "scripts/../x/./y//z.md"])
    release("path-root", [["artifacts", 1, "target_path"], "."])
    release("path-empty", [["artifacts", 1, "target_path"], ""])
    release("path-git", [["artifacts", 1, "target_path"], ".git/info/x"])
    release("path-nul", [["artifacts", 1, "target_path"], "a\0b"])
    release("path-is-record", [["artifacts", 1, "target_path"], RECORD])
    release("path-not-ascii", [["artifacts", 1, "target_path"], "docs/\u00fc \u4e2d.md"])
    release("digest-null", [["artifacts", 1, "sha256"], None])
    release("executable-text", [["artifacts", 1, "executable"], "yes"], [["artifacts", 6, "executable"], 0])
    release("no-version", [["workflow_version"], None])
    release("template-path-list", [["templates", 0, "target_path"], ["a"]])


# ------------------------------------------------------------ refused paths

def refused_paths():
    def refused(label, *steps, world=plain, also=()):
        calls(f"refused-{label}", world(*steps, ["mkdir", "out/folder"], ["write", "out/file", "kept\n"],
                                        ["trees", "t", "out", *also]),
              bootstrap(), bootstrap(force=True))

    refused("file-link", ["symlink", "../../out/file", f"t/{TOOL}"])
    refused("file-link-dangling", ["symlink", "../../out/new", f"t/{TOOL}"])
    refused("folder-link", ["symlink", "../out/folder", "t/scripts"])
    refused("folder-link-above", ["symlink", "{W}/out", "t/.claude"])
    refused("folder-link-dangling", ["symlink", "../out/none", "t/scripts"])
    refused("gitignore-link", ["rm", "t/.gitignore"], ["symlink", "../out/file", "t/.gitignore"])
    refused("claude-link", ["rm", "t/CLAUDE.md"], ["symlink", "../out/none", "t/CLAUDE.md"])
    refused("state-link-dangling", ["symlink", "../../../out/none", f"t/{STATE}"])
    refused("state-link-existing", ["symlink", "../../../out/file", f"t/{STATE}"])
    refused("record-link", ["symlink", "../../out/none", f"t/{RECORD}"])
    refused("record-temporary-link", ["symlink", "../../out/file", f"t/{RECORD}.tmp"])
    refused("record-folder-link", ["symlink", "../out/folder", "t/.workflow-manager"])
    refused("several", ["symlink", "../out/folder", "t/.claude"], ["mkdir", f"t/{TOOL}"],
            ["symlink", "../../out/file", f"t/{STATE_PY}"], ["write", "t/docs", "file"])
    refused("link-loop", ["symlink", "scripts", "t/scripts"])
    refused("link-loop-file", ["symlink", "b", f"t/{TOOL}"], ["symlink", "parity-tool.sh", "t/scripts/b"])
    refused("link-to-target", ["symlink", ".", "t/scripts"])
    refused("link-inside", ["mkdir", "t/tools"], ["symlink", "tools", "t/scripts"])
    refused("git-link", ["symlink", "../.git/new", f"t/{TOOL}"])
    refused("git-folder-link", ["symlink", ".git", "t/scripts"])
    refused("git-deeper-link", ["symlink", "../../.git/info/new", f"t/{PLAN}"],
            ["mkdir", "t/.git/info"])
    refused("sibling-with-same-start", ["mkdir", "t-more"], ["symlink", "../t-more", "t/scripts"], also=["t-more"])

    calls("refused-update", installed(["mkdir", "out"], ["move", "t/scripts", "out/scripts"], ["symlink", "../out/scripts", "t/scripts"],
                                      ["rm", f"t/{PLAN}"], ["symlink", "{W}/out/new", f"t/{PLAN}"], ["trees", "t", "out"]),
          plan(), update(), update(force=True), do("uninstall"))

    git_file = [["rm", "t/.git"], ["write", "t/.git", "gitdir: nowhere\n"]]
    calls("refused-git-unknown", [*plain(*git_file), R2, ["target", "i", "installed-90.1.0"], ["rm", "i/.git"],
                                  ["write", "i/.git", ""], ["mkdir", f"i/{NEW}"], ["trees", "t", "i"]],
          bootstrap(), bootstrap(force=True), update(target="i"), update(target="i", force=True),
          do("uninstall", target="i"))
    calls("refused-git-unknown-folder", [R1, R2, ["target", "t", "installed-90.1.0"], ["rm", "t/.git"], ["mkdir", "t/.git"]],
          update(), do("uninstall"))
    separate = [R1, ["mkdir", "t"], ["git", "t", "init", "-q", "--template=", "--separate-git-dir", "{W}/t/data"]]
    calls("refused-git-inside", [*separate, ["symlink", "data/x", "t/scripts"]], bootstrap(), sh("rm t/scripts"),
          bootstrap())
    calls("refused-git-folder-elsewhere", [R1, ["repo", "real", "empty"], ["mkdir", "t"], ["symlink", "../real/.git", "t/.git"],
                               ["symlink", "../real/.git/x", "t/scripts"]], bootstrap(), sh("rm t/scripts"), bootstrap())
    worktree = [R1, R2, ["target", "main", "plain"], ["git", "main", "add", "-A"], ["git", "main", "commit", "-q", "-m", "a"],
                ["git", "main", "worktree", "add", "-q", "{W}/main/linked"], ["trees", "main"]]
    calls("worktree", worktree, bootstrap(target="main/linked"), update(target="main/linked"),
          do("uninstall", target="main/linked"))
    calls("worktree-refused", [*worktree, ["symlink", "../.git/new", "main/linked/scripts"],
                               ["symlink", "../.git/new", "main/linked/docs"]],
          bootstrap(target="main/linked"), bootstrap(target="main", force=True))


def git_folders():
    """Where the Git data of a target is, and which paths that refuses."""
    def recorded(folder, *names):
        return ["record", folder, [[["managed", name], ENTRY] for name in names]]

    refusals = (do("uninstall"), update(force=True))
    calls("git-folder-recorded", installed(["symlink", ".git", "t/into"], recorded("t", ".git/HEAD", "docs/../.git/HEAD",
                                                                                 "into/HEAD", ".git/absent")), *refusals)
    calls("git-folder-links", plain(["rm", "t/.gitignore"], ["symlink", ".git/config", "t/.gitignore"], ["rm", "t/CLAUDE.md"],
                                    ["symlink", ".git/absent", "t/CLAUDE.md"], ["symlink", ".git", "t/.workflow-manager"]),
          bootstrap(), bootstrap(force=True))
    for label, name in (("moved", "data"), ("moved-deeper", "deep/er")):
        calls(f"git-folder-{label}", installed(["mkdir", "t/deep"], ["move", "t/.git", f"t/{name}"],
                                               ["write", "t/.git", f"gitdir: {name}\n"], ["symlink", name, "t/into"],
                                               recorded("t", f"{name}/HEAD", "into/HEAD", f"{name}/objects/x", ".git")),
              *refusals)
    everywhere = [["move", f"t/.git/{name}", f"t/{name}"] for name in ("HEAD", "config", "objects", "refs")]
    calls("git-folder-is-target", plain(*everywhere, ["rm", "t/.git"], ["write", "t/.git", "gitdir: .\n"]), bootstrap(),
          bootstrap(force=True))
    linked = [R1, R2, ["repo", "main", "empty"], ["git", "main", "commit", "-q", "--allow-empty", "-m", "a"],
              ["git", "main", "worktree", "add", "-q", "{W}/t"]]
    calls("git-folder-worktree", [*linked, ["trees", "t", "main"]], bootstrap(), update(), do("drift", release="r2"),
          do("uninstall"), sh("git -C t rev-parse --is-inside-work-tree"))
    state = ["target", "i", "installed-90.1.0"]
    into = [state, ["rm", "i/.git"], ["move", "t/.git", "i/.git"], ["rm", "t"], ["move", "i", "t"]]
    calls("git-folder-worktree-file", [*linked, *into, recorded("t", ".git")], *refusals)
    calls("git-folder-own-inside", [*linked, *into, ["move", "main/.git/worktrees/t", "t/own"],
                                    ["write", "t/own/commondir", "{W}/main/.git\n"], ["write", "t/.git", "gitdir: own\n"],
                                    recorded("t", "own/HEAD")], *refusals)
    calls("git-folder-common-inside", [*installed(), ["git", "t", "commit", "-q", "--allow-empty", "-m", "a"],
                                       ["git", "t", "worktree", "add", "-q", "{W}/side"],
                                       ["move", "t/.git/worktrees/side", "own"], ["move", "t/.git", "t/common"],
                                       ["write", "own/commondir", "{W}/t/common\n"], ["write", "t/.git", "gitdir: {W}/own\n"],
                                       recorded("t", "common/config")], *refusals)
    calls("git-folder-bare", [R1, R2, ["repo", "main", "a"], ["git", ".", "clone", "-q", "--bare", "main", "repo.git"],
                              ["git", "repo.git", "worktree", "add", "-q", "-b", "side", "{W}/repo.git/t"],
                              ["trees", "repo.git/t"]],
          *(dict(call, target="repo.git/t") for call in (bootstrap(), update(), do("uninstall"))))
    calls("git-folder-no-git", [*installed(recorded("t", ".git/HEAD")), ["target", "p", "plain"], ["target", "f", "plain"],
                                ["move", "f/.git", "f/data"], ["write", "f/.git", "gitdir: data\n"],
                                ["trees", "t", "p", "f"], ["mkdir", "empty"], ["env", "PATH", "{W}/empty"]],
          *refusals, bootstrap(target="p"), bootstrap(target="f"), bootstrap(target="f", force=True))
    calls("git-folder-like-names", installed(["write", "t/.gitattributes", "x\n"], ["write", "t/.github/mine.yml", "x\n"],
                                             recorded("t", ".gitattributes", ".github/mine.yml")), do("uninstall"))


def recorded_paths():
    entry = ENTRY

    def recorded(label, *names, steps=()):
        world = installed(["record", "t", [[["managed", name], entry] for name in names]], *steps,
                          ["mkdir", "out/folder"], ["write", "out/file", "kept\n"], ["trees", "t", "out"])
        calls(f"recorded-{label}", world, do("drift", release="r1"), plan(), update(force=True),
              do("uninstall"))

    recorded("parent", "../out/file")
    recorded("parent-missing", "../out/none", "../none/none")
    recorded("absolute", "{W}/out/file")
    recorded("dots-inside", "scripts/../README.md")
    recorded("dots-outside", "scripts/../../out/file")
    recorded("dots-only", "..", ".", "")
    recorded("dots-last", "scripts/..", "docs/ai-workflow/..")
    recorded("git", ".git/config", ".git", ".git/none/none")
    recorded("folder", "docs", "scripts")
    recorded("record", RECORD, f"{RECORD}.tmp")
    recorded("nul", "a\0b")
    recorded("long", "x" * 300)
    recorded("through-folder-link", "link/file", "inside/README.md", steps=[["symlink", "../out", "t/link"],
                                                                        ["symlink", ".", "t/inside"]])
    recorded("link", "link", "dangling", "loop", "loop/x", steps=[
        ["symlink", "../out/file", "t/link"], ["symlink", "../out/none", "t/dangling"], ["symlink", "loop", "t/loop"]])
    recorded("below-a-file", "README.md/x")
    recorded("other-git", "scripts/.git/x")
    calls("recorded-link-to-file", installed(["write", "t/mine", "Mine.\n"], ["rm", f"t/{TOOL}"],
                                             ["symlink", "../mine", f"t/{TOOL}"]),
          do("drift", release="r1"), update(), do("uninstall"))


# ------------------------------------------------------------------- update

def updates():
    calls("update-newer", installed(), plan(source=SOURCE), update(source=SOURCE), *health("r2"), update())
    calls("update-same", installed(), update("r1"))
    calls("update-older", [R1, R2, ["target", "t", "updated-90.2.0"]], update("r1"), *health("r1"))
    calls("update-other-profile", installed(), update(profile="runtime"), *health("r2"), update(profile="full"),
          update(profile=""))
    calls("update-profile-refused", installed(["target", "r", "installed-90.1.0"], ["record", "r", [[["profile"], "other"]]],
                                              ["target", "n", "installed-90.1.0"], ["record", "n", [[["profile"], None]]],
                                              ["target", "l", "installed-90.1.0"], ["record", "l", [[["profile"], ["full"]]]]),
          update(profile="other"), *(update(target=t, **more) for t in "rnl" for more in ({}, {"profile": ""})),
          update(target="r", profile="full"), do("status", target="n"), do("status", target="n", release="r1"))
    calls("update-not-managed", [R2, ["target", "t", "plain"], ["mkdir", "none"], ["target", "bad", "plain"],
                                 ["write", f"bad/{RECORD}", "[]"], ["target", "new", "installed-90.1.0"],
                                 ["record", "new", [[["schema_version"], 99]]]],
          *(update(target=t) for t in ("t", "none", "missing", "bad", "new")),
          *(do("status", target=t, release="r2") for t in ("bad", "new")), do("drift", release="r2"))
    edited = [["write", f"t/{SCHEMA}", "mine"], ["write", f"t/{OLD}", "mine"], ["write", f"t/{PLAN}", "mine"]]
    calls("update-edited", installed(*edited), do("drift", release="r1"), plan(), update(), plan(force=True),
          update(force=True), *health("r2"))
    calls("update-edited-before-collision", installed(edited[0], ["mkdir", f"t/{NEW}"], ["symlink", "../x", "t/x"]),
          update(), update(force=True))
    calls("plan-only", installed(edited[0], ["rm", f"t/{STATE}"], ["rm", "t/CLAUDE.md"]), plan(), plan(force=True))
    calls("verify-another-release", installed(["write", f"t/{STATE}", "{\"mine\": 1}\n"]), *health("r2"))
    calls("update-changed-templates", [["target", "t", "installed-90.1.0"], ["release", "r3", "90.3.0", {
        "like": "90.1.0", "templates": {MILESTONE: "Another text.\n", CI: "name: another\n"}}]],
        update("r3"), *health("r3"), update("r3", profile="runtime"), *health("r3"), update("r3", profile="full"))
    calls("update-half-done", installed(["write", f"t/{STATE_PY}", "VERSION = \"90.2.0\"\n"], ["rm", f"t/{OLD}"],
                                        ["write", f"t/{NEW}", "New in 90.2.0.\n"], ["write", f"t/{RECORD}.tmp", "{"]),
          plan(), update(), *health("r2"))
    calls("update-modes", installed(["chmod", f"t/{TOOL}", "644"], ["chmod", f"t/{PLAN}", "755"],
                                    ["chmod", f"t/{STATE_PY}", "600"]),
          do("drift", release="r1"), plan("r1"), update("r1"), update())
    calls("update-deleted", installed(["rm", f"t/{PLAN}"], ["rm", f"t/{OLD}"], ["rm", f"t/{STATE}"], ["rm", "t/.gitignore"],
                                      ["rm", "t/CLAUDE.md"]), do("drift", release="r1"), update(), *health("r2"))
    calls("update-merged-edited", installed(["write", "t/.gitignore", "build/\n"], ["write", "t/CLAUDE.md", f"x{MARKER}\nOurs.\n"]),
          *health("r1"), update(), *health("r2"))
    only = [["record", "t", [[["managed", "gone/deep/er.md"], {"sha256": "0", "executable": False}],
                             [["managed", "gone/deep/other.md"], {"sha256": "0", "executable": False}]]],
            ["write", "t/gone/deep/er.md", "x"], ["write", "t/gone/deep/other.md", "x"]]
    calls("update-prunes", installed(*only), update(force=True))
    calls("update-prunes-not-empty", installed(*only, ["write", "t/gone/mine", ""]), update(force=True))
    calls("update-prunes-to-a-link", installed(*only[:1], ["write", "t/real/deep/er.md", "x"], ["symlink", "real", "t/gone"]),
          update(force=True))
    calls("update-takes-over-state", [R1, ["target", "t", "installed-90.1.0"], ["release", "r3", "90.3.0", {
        "like": "90.1.0", "files": {STATE: ["distribution", False, "owned\n"]}, "templates": {STATE: None}}]],
        plan("r3"), update("r3", force=True), do("drift", release="r3"))
    calls("update-plan-for-another", installed(), do("apply", release="r2", other="r1"), do("apply", release="r2", other="r2"))
    calls("update-version-null", installed(["record", "t", [[["workflow_version"], None]]]),
          *health("r1"), update("r1"))
    calls("update-version-odd", installed(["record", "t", [[["workflow_version"], ""]]], ["target", "n", "installed-90.1.0"],
                                          ["record", "n", [[["workflow_version"], 7]]]),
          do("status", release="r1"), do("status", target="n", release="r1"), do("status", target="n"))
    for label, value in (("number", 1), ("empty", {}), ("text", "x"), ("null", None)):
        calls(f"update-entry-{label}", installed(["record", "t", [[["managed", PLAN], value]]]),
              do("drift", release="r1"), update(), do("uninstall"))
    calls("update-entry-left", installed(["record", "t", [[["managed", OLD], {"sha256": None, "executable": 1}]]]),
          do("drift", release="r1"), do("drift", release="r2"), update(), update(force=True))
    calls("update-umask", installed(["umask", "077"], ["rm", "t/scripts"]), update())


def failures():
    """An error between two writes, and what is on disk after it."""
    closed = [["mkdir", "t/scripts"], ["chmod", "t/scripts", "555"]]
    calls("stopped-bootstrap", plain(*closed), bootstrap(), sh("chmod 755 t/scripts"), bootstrap(), *health("r1"))
    calls("stopped-bootstrap-record", plain(["mkdir", "t/.workflow-manager"], ["chmod", "t/.workflow-manager", "555"]),
          bootstrap(), sh("chmod 755 t/.workflow-manager"), bootstrap())
    calls("stopped-bootstrap-merge", plain(["chmod", "t/CLAUDE.md", "444"]), bootstrap(), do("status"))
    calls("stopped-bootstrap-unreadable", plain(["chmod", "t/.gitignore", "000"]), bootstrap(), do("status"))
    calls("stopped-bootstrap-unreadable-own", plain(["write", f"t/{PLAN}", ""], ["chmod", f"t/{PLAN}", "000"]),
          bootstrap(), bootstrap(force=True))
    calls("stopped-bootstrap-folder-unreadable", plain(["mkdir", "t/scripts"], ["chmod", "t/scripts", "000"]), bootstrap())
    calls("stopped-update-removal", installed(["chmod", "t/.claude/commands", "555"]), update(),
          sh("chmod 755 t/.claude/commands"), update())
    calls("stopped-update-write", installed(["chmod", "t/scripts", "555"], ["chmod", f"t/{STATE_PY}", "444"]), update(),
          sh(f"chmod 755 t/scripts; chmod 644 t/{STATE_PY}"), update(), *health("r2"))
    calls("stopped-update-record", installed(["chmod", "t/.workflow-manager", "555"]), update(),
          do("drift", release="r2"), sh("chmod 755 t/.workflow-manager"), update())
    calls("stopped-uninstall", installed(["chmod", "t/scripts", "555"]), do("uninstall"), sh("chmod 755 t/scripts"),
          do("uninstall"))
    calls("stopped-uninstall-folder", installed(["chmod", "t/docs", "555"]), do("uninstall"))
    calls("stopped-uninstall-record", installed(["chmod", "t/.workflow-manager", "555"]), do("uninstall"), do("status"))
    calls("stopped-drift", installed(["chmod", f"t/{PLAN}", "000"]), do("drift", release="r1"),
          do("status", release="r1"), plan())
    calls("stopped-drift-folder", installed(["rm", f"t/{PLAN}"], ["mkdir", f"t/{PLAN}"]), do("drift", release="r1"))


def rerun():
    """An operation repeated after it stopped behind each of its writes."""
    first = [OLD, PLAN, CI, "docs/ai-workflow/PARITY_LEDGER.md", SCHEMA, TOOL,
             STATE_PY, MILESTONE, CONFIG, STATE, ".gitignore", "CLAUDE.md"]
    second = [f"-{OLD}", NEW, SCHEMA, STATE_PY, ".gitignore", "CLAUDE.md"]

    def script(names):
        steps = [f"cp -a t t{at}" for at in range(len(names) + 1)] + ["cp -a t whole"]
        return "; ".join(steps)

    def stops(names):
        lines = []
        for at, name in enumerate(names):
            for later in range(at + 1, len(names) + 1):
                path = name.lstrip("-")
                lines.append(f"rm t{later}/{path}" if name.startswith("-") else
                             f"mkdir -p t{later}/$(dirname {path}); cp -p whole/{path} t{later}/{path}")
        return "; ".join(lines)

    for label, world, names, made in (("bootstrap", plain(), first, bootstrap()), ("update", installed(), second, update())):
        targets = [f"t{at}" for at in range(len(names) + 1)]
        same = "; ".join(f"diff -r whole {t} || true" for t in targets)
        calls(f"rerun-{label}", [*world, ["trees", targets[0], targets[-2]]], sh(script(names)), dict(made, target="whole"),
              sh(stops(names)), *(dict(made, target=t) for t in targets), sh(same))
    calls("rerun-after-an-edit", installed(["write", f"t/{STATE_PY}", "VERSION = \"90.2.0\"\n"], ["rm", f"t/{OLD}"],
                                           ["write", f"t/{SCHEMA}", "mine"]), update())


def records():
    """`Installation.write`, and what a failed one leaves."""
    write = do("write", fields={"workflow_version": "1.0.0", "profile": "full", "upstream": {"name": "\u00fc"}})
    calls("record-write", [["mkdir", "t"], ["mkdir", "folder"], ["trees", "t", "folder", "none"]],
          write, write, do("write", target="none/deeper", fields={}), do("write", target="folder//.", fields={}))
    calls("record-write-umask", [["mkdir", "t"], ["umask", "027"]], write)
    temporary = f"t/{RECORD}.tmp"
    for label, *steps in (
            ("leftover", ["write", temporary, "half"], ["chmod", temporary, "400"], ["write", f"t/{RECORD}", "old"],
             ["chmod", f"t/{RECORD}", "400"]),
            ("links", ["write", "t/a", "a"], ["symlink", "../a", temporary], ["symlink", "../b", f"t/{RECORD}"]),
            ("on-a-folder", ["mkdir", f"t/{RECORD}"]), ("temporary-folder", ["mkdir", temporary]),
            ("below-a-file", ["write", "t/.workflow-manager", ""]),
            ("read-only", ["mkdir", "t/.workflow-manager"], ["chmod", "t/.workflow-manager", "555"])):
        calls(f"record-write-{label}", [["mkdir", "t"], *steps], write)
    calls("record-damaged", installed(["write", f"t/{RECORD}", "{ truncated"], ["write", f"t/{STATE}", "{\"mine\": 1}\n"]),
          bootstrap("r1"), update("r1"), do("drift", release="r1"), do("verify", release="r1"), do("status", release="r1"),
          do("uninstall"), sh("rm -r t/.workflow-manager"), bootstrap("r1"), *health("r1"))
    calls("record-write-cut", [["write", f"t/{RECORD}", "old"], ["limit", 60]], write)
    calls("stopped-bootstrap-cut", plain(["limit", 60]), bootstrap())
    calls("stopped-bootstrap-record-cut", plain(["limit", 1000]), bootstrap(), do("status"))
    calls("stopped-update-cut", installed(["limit", 90]), update())
    calls("stopped-update-record-cut", installed(["limit", 1000]), update(), do("status", release="r1"))


def left_as_they_are():
    """Links, Git data and files of the repository's own through whole sequences, and what is left of them."""
    out = [["mkdir", "out"], ["write", "out/file", "kept\n"]]
    calls("update-record-links", installed(*out, ["symlink", "../../out/file", f"t/{RECORD}.tmp"], ["trees", "t", "out"]),
          update(), do("drift", release="r2"))
    calls("update-record-folder-link", installed(["mkdir", "out"], ["move", "t/.workflow-manager", "out/record"],
                                                 ["symlink", "../out/record", "t/.workflow-manager"], ["trees", "t", "out"]),
          plan(), update(), update(force=True))
    calls("refused-claude-link-existing", plain(*out, ["rm", "t/CLAUDE.md"], ["symlink", "../out/file", "t/CLAUDE.md"],
                                                ["trees", "t", "out"]), bootstrap(), bootstrap(force=True))
    # The digest is that of the file, so nothing was edited and only the path speaks against the removal.
    paths = {"a": "../out/file", "b": "{W}/out/file", "c": "link/file"}
    calls("recorded-outside-unedited", [R1, R2, *out, *(["target", name, "installed-90.1.0"] for name in paths),
                                        ["symlink", "../out", "c/link"],
                                        *(["record", name, [[["managed", path], dict(ENTRY, sha256=digest("kept\n"))]]]
                                          for name, path in paths.items()), ["trees", *paths, "out"]],
          *(dict(call, target=name) for name in paths
            for call in (do("drift", release="r1"), plan(), update(), update(force=True), do("uninstall"))))
    calls("update-through-links", plain(["mkdir", "t/tools"], ["symlink", "tools", "t/scripts"], ["rm", "t/CLAUDE.md"],
                                        ["write", "t/AGENTS.md", "# Mine\n"], ["symlink", "AGENTS.md", "t/CLAUDE.md"], R2),
          bootstrap(), update(), do("drift", release="r2"), do("verify", release="r2"), sh("cat t/AGENTS.md"),
          do("uninstall"))
    head = dict(ENTRY, sha256=digest("ref: refs/heads/main\n"))
    names = (".git/HEAD", "x/../.git/HEAD", "into/HEAD", "into/hooks/absent")
    calls("git-folder-unchanged", [*installed(target="i"), ["target", "t", "plain"], ["mkdir", "t/.git/hooks"],
                                   ["symlink", "config", "t/.git/config-link"], ["rm", "t/.gitignore"], ["rm", "t/CLAUDE.md"],
                                   ["symlink", ".git/config", "t/.gitignore"], ["symlink", ".git/config-link", "t/CLAUDE.md"],
                                   ["symlink", ".git/hooks", "t/scripts"], ["mkdir", "i/x"], ["symlink", ".git", "i/into"],
                                   ["record", "i", [[["managed", name], head] for name in names]], ["trees", "t", "i"]],
          sh("cp -a t/.git t.before; cp -a i/.git i.before"), bootstrap(), bootstrap(force=True),
          *(dict(call, target="i") for call in (do("drift", release="r1"), update(), update(force=True), do("uninstall"))),
          sh("diff -r t.before t/.git && diff -r i.before i/.git && echo same"))
    calls("git-folder-no-git-changes", [*installed(), ["target", "f", "installed-90.1.0"], ["move", "f/.git", "f/data"],
                                        ["write", "f/.git", "gitdir: data\n"], ["trees", "t", "f"], ["mkdir", "empty"],
                                        ["env", "PATH", "{W}/empty"]],
          update(), do("drift", release="r2"), do("uninstall"), bootstrap(force=True), do("uninstall", target="f"),
          update(target="f"), update(target="f", force=True))
    calls("update-state-link", plain(*out, R2, ["mkdir", "t/docs"], ["symlink", "../../out/file", f"t/{MILESTONE}"],
                                     ["trees", "t", "out"]), bootstrap(), update(), do("uninstall"))
    calls("uninstall-link-out", installed(*out, ["rm", f"t/{TOOL}"], ["symlink", "../../out/file", f"t/{TOOL}"],
                                          ["rm", f"t/{PLAN}"], ["write", f"t/{PLAN}/mine.txt", "mine\n"],
                                          ["trees", "t", "out"]), do("uninstall"))
    own = [["write", f"t/{STATE}", '{"schema_version": 1, "work_items": {"live": {}}}\n'],
           ["write", f"t/{MILESTONE}", "# My milestone\n"], ["write", "t/.ai-review/runtime/x.json", '{"live": true}\n'],
           ["write", "t/CLAUDE.md", f"x{MARKER}\n\n# Mine\n"]]
    calls("update-own-state", installed(*own, ["write", f"t/{STATE_PY}", "VERSION = \"90.2.0\"\n"], ["release", "r3", "90.3.0", {
        "like": "90.1.0", "templates": {MILESTONE: "Another text.\n"}}]),
        update(), update("r3"), do("drift", release="r3"), update("r1"), *health("r1"), do("uninstall"))
    calls("plan-variants", installed(["target", "s", "installed-90.1.0"], ["rm", f"s/{STATE}"], ["write", "s/CLAUDE.md", "# mine\n"],
                                     ["write", "s/.gitignore", "build/\n"], ["trees", "t", "s"]),
          plan("r1"), plan(), plan(profile="runtime"), plan(target="s"), update(target="s"))
    calls("plan-refused", installed(["rm", f"t/{OLD}"], ["mkdir", f"t/{OLD}"], ["target", "p", "plain"], ["trees", "t", "p"]),
          plan(), plan(force=True), update(force=True), plan(target="p"), plan(target="none"), plan(profile="bogus"))


def uninstalls():
    calls("uninstall", installed(), do("uninstall"), do("uninstall"), do("status"))
    calls("uninstall-after-changes", installed(["write", f"t/{PLAN}", "mine"], ["rm", f"t/{OLD}"], ["write", "t/scripts/mine", ""],
                                               ["write", "t/.workflow-manager/mine", ""], ["rm", f"t/{SCHEMA}"],
                                               ["mkdir", f"t/{SCHEMA}"]), do("uninstall"))
    calls("uninstall-none", [["target", "t", "plain"], ["target", "bad", "plain"], ["write", f"bad/{RECORD}", "{"]],
          do("uninstall"), do("uninstall", target="bad"), do("uninstall", target="missing"))
    calls("uninstall-manager-folder-link", installed(["mkdir", "t/kept"], ["move", "t/.workflow-manager", "t/kept/w"],
                                                     ["symlink", "kept/w", "t/.workflow-manager"]),
          do("uninstall"), do("status"))
    calls("uninstall-folder-links", installed(["move", "t/scripts", "t/real"], ["symlink", "real", "t/scripts"]),
          do("uninstall"))
    calls("uninstall-bootstrap-again", plain(), bootstrap(), do("uninstall"), bootstrap(), *health("r1"))
    # Nothing is left beside the record, which it names itself: the folder of the repository stays.
    calls("uninstall-leaves-the-empty-folder", installed(["record", "t", [[["managed"], {RECORD: ENTRY}]]]),
          sh("mv t/.workflow-manager kept && rm -r t && mkdir t && mv kept t/.workflow-manager"), do("uninstall"),
          sh("ls -d t && ls -A t"))
    calls("uninstall-not-a-repository", installed(["rm", "t/.git"]), update(), do("uninstall"))
    name = "b:caf\u00e9"
    calls("target-not-utf8", [R1, R2, ["mkdir", f"{name}/.git"], ["trees", name]], bootstrap(target=name),
          update(target=name), do("drift", target=name, release="r2"), do("uninstall", target=name))
    calls("target-current-folder", [R1, ["target", "t", "plain"], ["cwd", "t"]],
          *(bootstrap("../r1", target=t) for t in (".", "", "../t")), do("uninstall", target="."))
    calls("record-head", [["mkdir", "t"]], *(do("record_head", version=version, profile=profile) for version, profile in
                                             (("1.0.0", "full"), (None, "full"), ("", None), (7, "x"), (["a"], "x"))))


def environments():
    case("constants", "constants", [])

    def path(label, value, *steps, target="t"):
        case(f"child-env-{label}", "child_env", [target], [["mkdir", "t/bin"], ["mkdir", "out/bin"], *steps,
                                                           ["env", "PATH", value]])

    path("missing", None)
    path("empty", "")
    path("absolute", "/nowhere:{W}/out/bin:{W}:/nowhere")
    path("empty-entries", ":/nowhere::{W}/out/bin:")
    path("relative", "bin:./out/bin:../x:{W}/out/bin")
    path("inside", "{W}/t:{W}/t/bin:{W}/t/none/none:{W}/out/bin")
    path("only-inside", "{W}/t/bin:")
    path("dots", "{W}/out/../t/bin:{W}/t/../out/bin:{W}/out/none/../../t")
    path("links", "{W}/into:{W}/t/away:{W}/loop:{W}/into/..", ["symlink", "t/bin", "into"],
         ["symlink", "../out/bin", "t/away"], ["symlink", "loop", "loop"])
    path("same-start", "{W}/t-more/bin:{W}/t")
    path("target-link", "{W}/t/bin:{W}/link/bin:{W}/out/bin", ["symlink", "t", "link"], target="link")
    path("target-missing", "{W}/none/bin:{W}/out/bin", target="none")
    path("target-dots", "{W}/t/bin:{W}/out/bin", target="out/../t/")
    path("not-utf8", "b:/nowhere/\u00ff:x\u00ff")


def advice():
    details = ("it leads outside the repository", "it leads into the repository's .git",
               "it is a file, and Git cannot say which folder it names", "a directory is in the way",
               "the repository has its own file here")
    for label, command in (("bootstrap", "bootstrap"), ("update", "update"), ("uninstall", "uninstall")):
        steps = [{"fn": "step", "error": {"class": "CollisionError", "details": given},
                  "context": {"args": {"command": command, "target": target, "release_version": None,
                                       "release_source": None, "release_cache": None, "release_dir": None,
                                       "manager_root": None, "profile": None, "dry_run": False}, "holds_data": True}}
                 for given in ([d] for d in details) for target in ("a repo//x/.",)]
        steps += [{**steps[0], "error": {"class": "CollisionError", "details": list(details[at:])}} for at in range(4)]
        name = f"m5-advice-{label}"
        FOUND[name] = {"id": name, "kind": "function",
                       "function": {"python": "advice_wrappers.run", "rust_op": "advice.run", "rust_shim": [SHIM]},
                       "args": [steps]}
    # Data that was not committed comes before a collision, but not before a refused path.
    calls("advice-uncommitted-data", installed(["rm", f"t/{STATE}"], ["write", "out/file", ""], ["rm", f"t/{TOOL}"],
                                               ["symlink", "../../out/file", f"t/{TOOL}"]), plan(), plan(force=True))


def generate():
    if not FOUND:
        for group in (bootstraps, collisions, merges, damaged_releases, refused_paths, git_folders, recorded_paths, updates, failures, rerun, records,
                      uninstalls, left_as_they_are, environments, advice):
            group()
    return {name: json.dumps(spec, indent=1) + "\n" for name, spec in FOUND.items()}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    options = parser.parse_args()
    wanted = generate()
    stale = [p.parent.name for p in CASES.glob("m5-*/case.json") if p.parent.name not in wanted]
    for name, text in wanted.items():
        path = CASES / name / "case.json"
        if not path.is_file() or path.read_text(encoding="utf-8") != text:
            stale.append(name)
            if not options.check:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text, encoding="utf-8")
    if options.check and stale:
        print(f"stale: {' '.join(sorted(stale))}; run tools/gen_m5_cases.py", file=sys.stderr)
        return 1
    print(f"{len(wanted)} m5 cases")
    return 0


if __name__ == "__main__":
    sys.exit(main())
