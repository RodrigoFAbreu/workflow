#!/usr/bin/env python3
"""Write BK2 cases for recording with parity.py and the frozen oracle."""
import base64
import hashlib
import json
from pathlib import Path
import shutil
import sys

PARITY = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(PARITY))
sys.dont_write_bytecode = True
from oracle import frozen_scripts
from parity import store_tree

CONFIG = "docs/ai-workflow/WORKFLOW_CONFIG.json"
ARTIFACTS = "docs/ai-workflow/registry/alpha-artifacts.json"
FILE, PAGE = "docs/backlog.yaml", "docs/ROADMAP.md"
GEN = "generator.py"
HEAD = "version: 1\nitems:\n"
ITEM = "  - id: alpha\n    title: Alpha\n    order: 1\n    status: next\n"
BASE = HEAD + ITEM
DONE = BASE.replace("status: next", "status: done")
CASES = {}

GENERATOR = """#!/usr/bin/env python3
import os
from pathlib import Path
import sys

action = sys.argv[1]
file, page = Path('docs/backlog.yaml'), Path('docs/ROADMAP.md')
digest = os.environ['WORKFLOW_BACKLOG_SHA256']
line = f'<!-- backlog-sha256: {digest} -->'.encode()
if action == 'error':
    os.write(1, b'  out ')
    os.write(2, b'err \\xff\\n')
    sys.exit(17)
if action == 'signal':
    os.kill(os.getpid(), 15)
if action == 'empty-error':
    sys.exit(3)
if action == 'change':
    file.write_text('mutated')
    page.write_text('mutated')
elif action == 'removed-file':
    file.unlink()
elif action == 'mode-error':
    file.chmod(0o600)
    page.chmod(0o600)
    sys.exit(7)
elif action == 'error-directory':
    if page.is_file():
        page.unlink()
    page.mkdir()
    (page / 'child').write_text('partial')
    sys.exit(9)
elif action == 'error-link':
    file.unlink()
    file.symlink_to('target')
    page.unlink(missing_ok=True)
    page.symlink_to('target')
    sys.exit(7)
elif action == 'mode-success':
    file.chmod(0o600)
    page.write_bytes(line)
    page.chmod(0o751)
elif action == 'no-page':
    page.unlink(missing_ok=True)
elif action == 'directory':
    page.mkdir()
elif action == 'page-permission':
    page.write_bytes(line)
    page.chmod(0)
elif action == 'copied':
    pass
else:
    data = {
        'ok': b'generated\\n' + line + b'\\nfooter\\n',
        'eof': b'generated\\n' + line,
        'only': line,
        'no-marker': b'generated',
        'twice': line + b'\\n' + line,
        'crlf': line + b'\\r\\n',
        'bad-digest': line.replace(digest.encode(), b'0' * 64),
    }[action]
    page.write_bytes(data)
"""


def b64(raw):
    return {"b64": base64.b64encode(raw).decode()}


def cfg(value):
    return json.dumps({"backlog": value})


def files_for(value=None, raw=BASE, page=None):
    files = {CONFIG: cfg({"file": FILE} if value is None else value)}
    if raw is not None:
        files[FILE] = raw
    if page is not None:
        files[PAGE] = page
    return files


def case(label, spec, files, **extra):
    cid = f"bk2-{label}"
    assert cid not in CASES, cid
    CASES[cid] = ({
        "id": cid, "description": label.replace("-", " "),
        "cwd_tree": bool(files), "env": {}, "normalize": [],
        **spec, **extra,
    }, files or {})


def function(op, label, *args, files=None, chmod=None, defect=None, **kwargs):
    extra = {}
    if chmod:
        extra["chmod"] = chmod
    if defect:
        extra["defect"] = defect
    name = {
        "declaration": "load_declaration", "conflict": "check_declaration_conflict",
        "read": "read_backlog", "generator": "run_declared_generator",
    }.get(op, op)
    case(f"{op}-{label}", {
        "kind": "function",
        "function": {
            "python": f"parity_wrappers.bk2_{name}",
            "rust_op": f"bk2.{op}",
            "rust_shim": ["{RUST_TARGET}/workflow-core-parity-shim"],
        },
        "args": args, "kwargs": kwargs,
    }, files, **extra)


def cli(label, *args, files=None, prelude="", postlude="", repo=True, **extra):
    prefix = []
    if extra.pop("relative_root", False):
        args = ("--repo-root", ".", *args)
    if prelude or postlude:
        prefix = ["sh", "-c", prelude + '\n"$@"\nrc=$?\n' + postlude + '\nexit "$rc"', "sh"]
    spec = {
        "kind": "cli",
        "argv": {
            "python": prefix + ["{PYTHON}", "-P", "{PARITY}/tools/bk2/launch.py",
                                "{WF}/scripts/workflow_backlog.py", *args],
            "rust": prefix + ["{RUST_TARGET}/workflow", "backlog", *args],
        },
    }
    if repo:
        spec["repo"] = {"commits": [{"id": "base", "message": "Fixture\n", "files": {"tracked": "fixture\n"}}]}
    case(f"cli-{label}", spec, files, **extra)


def marker(raw=BASE):
    return f"<!-- backlog-sha256: {hashlib.sha256(raw.encode()).hexdigest()} -->"


def stamp(content, raw=BASE):
    return marker(raw).replace(" -->", f" page-sha256: {hashlib.sha256(content.encode()).hexdigest()} -->")


def generator_files(action, **kw):
    return files_for({"file": FILE, "generator": ["./" + GEN, action]}, **kw) | {GEN: GENERATOR}


def mode_probe():
    return "stat -c '%a %n' docs/backlog.yaml docs/ROADMAP.md > modes.txt"


def parser_cases():
    for label, args in {
        "help": ["--help"],
        "narrow-help": ["--help"],
        "color-help": ["--help"],
        "color-error": ["bad"],
        "no-command": [],
        "bad-command": ["bad"],
        "root-missing": ["--repo-root"],
        "unknown-option": ["--unknown", "status"],
        "trailing-global": ["status", "--repo-root", "."],
        "extra": ["check", "extra"],
        "separator": ["--", "status"],
        "accept-missing-id": ["accept"],
        "preflight-missing-id": ["preflight-accept"],
        "accept-bad-release": ["accept", "alpha", "--release", "?"],
        "accept-bad-before-help": ["accept", "alpha", "--release", "?", "--help"],
        "accept-first-bad-release": ["accept", "alpha", "--release", "?", "--release=ok"],
        "accept-release-missing": ["accept", "alpha", "--release"],
        "generate-bad-replace": ["generate", "--replace=yes"],
    }.items():
        pre = {"narrow-help": "export COLUMNS=40", "color-help": "export PYTHON_COLORS=1",
               "color-error": "export PYTHON_COLORS=1"}.get(label, "")
        cli(label, *args, prelude=pre)
    for command in ["status", "next", "check", "preflight-accept", "accept", "generate"]:
        args = [command, "alpha"] if command in {"preflight-accept", "accept"} else [command]
        cli(command + "-help", command, "-h")
        cli(command + "-undeclared", *args)
    cli("root-explicit", "--repo-root=.", "status", files=files_for())
    cli("root-abbreviation", "--repo=.", "next", files=files_for())
    cli("root-empty", "--repo-root", "", "next", files=files_for())
    cli("root-subdirectory", "next", files=files_for(), prelude="cd docs || exit 97")
    cli("root-nonrepo", "next", files=files_for(), repo=False)
    cli("root-git-spawn-error", "next", files=files_for(), prelude="export PATH=/missing")
    cli("root-git-empty", "next", files=files_for() | {"bin/git": "#!/bin/sh\nexit 0\n"},
        prelude='chmod +x bin/git; cp -R bin "$HOME"; export PATH="$HOME/bin:$PATH"')
    cli("root-git-invalid-utf8", "status", files={"bin/git": "#!/bin/sh\nprintf '\\377'\n"},
        prelude='chmod +x bin/git; cp -R bin "$HOME"; export PATH="$HOME/bin:$PATH"')
    cli("root-deleted", "status", prelude="mkdir gone && cd gone && rmdir ../gone || exit 97")
    cli("root-deleted-during-git", "status",
        files={"bin/git": '#!/bin/sh\nrmdir "$PWD"\nexit 1\n'},
        prelude='chmod +x bin/git; cp -R bin "$HOME"; export PATH="$HOME/bin:$PATH"; mkdir gone && cd gone || exit 97')


def declaration_cases():
    for label, raw in {
        "missing": None, "malformed": "(", "not-object": "[]", "no-key": "{}",
        "invalid-utf8": b"\xff", "null": cfg(None), "array": cfg([]),
        "unknown": cfg({"z": 0, "q": 1}), "required": cfg({}),
        "file-type": cfg({"file": 1}), "roadmap-type": cfg({"file": FILE, "roadmap": []}),
        "file-before-roadmap": cfg({"file": "/bad", "roadmap": 1}),
        "same": cfg({"file": PAGE}), "generator-null": cfg({"file": FILE, "generator": None}),
        "generator-empty": cfg({"file": FILE, "generator": []}),
        "generator-type": cfg({"file": FILE, "generator": "echo"}),
        "generator-empty-arg": cfg({"file": FILE, "generator": ["echo", ""]}),
        "generator-nonstring": cfg({"file": FILE, "generator": [1]}),
        "valid": cfg({"file": FILE}),
        "custom": cfg({"file": FILE, "roadmap": "réunion.md", "generator": ["echo", "hello world"]}),
    }.items():
        fixture = {} if raw is None else {CONFIG: raw}
        function("declaration", label, files=fixture)
        cli("declaration-" + label, "status", files=fixture)
    for label, rel in {"empty": "", "absolute": "/foo", "backslash": "a\\b",
                       "control": "a\x7f", "dot": "a/./b", "dotdot": "a/../b",
                       "empty-segment": "a//b", "reserved-git": ".GIT/x",
                       "reserved-review": ".ai-review/x", "not-directory": "regular/child",
                       "symlink": "link", "broken-link": "broken"}.items():
        fixture = {CONFIG: cfg({"file": rel}), "regular": "",
                   "link": {"symlink": "regular"}, "broken": {"symlink": "missing"}}
        function("declaration", label, files=fixture)
        cli("declaration-" + label, "next", files=fixture)
    cli("declaration-roadmap-path", "check", files=files_for({"file": FILE, "roadmap": "/page"}))
    cli("declaration-unreadable", "status", files={CONFIG: "{}"}, chmod={CONFIG: "0o000"})
    for label, data in {
        "missing": None, "bad-json": "(", "nonobject": "[]", "ok": "{}",
        "protected": json.dumps({"plan_stage": {"protected_paths": [FILE, "docs/items/deep.md"],
                                     "protected_prefixes": ["docs/items/", "docs/items/deep/"]},
                     "implementation_stage": {"protected_paths": [PAGE]}}),
        "protected-prefix": json.dumps({"plan_stage": {"protected_prefixes": ["docs/"]}}),
        "invalid-half": '{"plan_stage":[1]}',
        "invalid-prefix": '{"implementation_stage":{"protected_prefixes":[5]}}',
        "invalid-utf8": b"\xff",
    }.items():
        fixture = files_for() | ({} if data is None else {ARTIFACTS: data})
        function("conflict", label, ".", "alpha", files=fixture)
        cli("conflict-" + label, "preflight-accept", "alpha", files=fixture)
    conflict = {ARTIFACTS: json.dumps({"plan_stage": {"protected_paths": [FILE]}})}
    cli("conflict-recovery", "accept", "alpha", files=files_for() | conflict)
    cli("conflict-before-backlog", "accept", "alpha", files=files_for(raw=None) | conflict)
    cli("conflict-unreadable", "preflight-accept", "alpha", files=files_for() | conflict,
        chmod={ARTIFACTS: "0o000"})


def builtin_cases():
    for label, raw in {"valid": BASE, "missing": None, "parse-error": "garbage",
                       "invalid": BASE.replace("order: 1", "order: 0"), "bytes": b"\xff"}.items():
        function("read", label, files=files_for(raw=raw))
        cli("status-" + label, "status", files=files_for(raw=raw))
        cli("next-" + label, "next", files=files_for(raw=raw))
    cli("status-backlog-directory", "status", files=files_for(raw=None) | {FILE + "/child": ""})
    cli("status-backlog-unreadable", "status", files=files_for(), chmod={FILE: "0o000"}, relative_root=True)
    for status in ("idea", "next", "in-progress", "done"):
        fixture = files_for(raw=BASE.replace("status: next", f"status: {status}"))
        cli("status-" + status, "status", files=fixture)
        cli("preflight-" + status, "preflight-accept", "alpha", files=fixture)
        cli("accept-" + status, "accept", "alpha", files=fixture)
    cli("next-blocked", "next", files=files_for(raw=BASE.replace("status: next", "status: idea") +
        ITEM.replace("alpha", "beta").replace("Alpha", "Beta").replace("order: 1", "order: 2") +
        "    depends_on: [alpha]\n"))
    cli("preflight-unknown", "preflight-accept", "unknown", files=files_for())
    cli("accept-unknown", "accept", "unknown", files=files_for())
    cli("accept-release", "accept", "alpha", "--release", "v2.17+test", files=files_for())
    cli("accept-release-abbrev", "accept", "--rel=v1", "--", "alpha", files=files_for())
    cli("accept-release-lf", "accept", "alpha", "--release", "v1\n", files=files_for())
    cli("accept-release-existing", "accept", "alpha", "--release=v2", files=files_for(raw=DONE + "    release: v1 # keep\n"))
    cli("accept-custom-roadmap", "accept", "alpha", files=files_for({"file": FILE, "roadmap": "new/deep/λ.md"}))
    for label, page in {"absent": None, "manual": "Manual\n", "empty": "",
                        "generated-prefix": b"\xff\n<!-- Generated from arbitrary", "embedded-prefix": "  <!-- Generated from arbitrary"}.items():
        fixture = files_for(page=page)
        cli("generate-" + label, "generate", files=fixture)
        cli("accept-page-" + label, "accept", "alpha", files=fixture)
        cli("preflight-page-" + label, "preflight-accept", "alpha", files=fixture)
        cli("check-page-" + label, "check", files=fixture)
    cli("generate-replace", "generate", "--rep", files=files_for(page="Manual\n"))
    for cmd in ("status", "check", "generate", "preflight-accept", "accept"):
        args = [cmd, "alpha"] if "accept" in cmd else [cmd]
        cli(cmd + "-page-directory", *args, files=files_for() | {PAGE + "/child": ""})
        cli(cmd + "-page-permission", *args, files=files_for(page="Manual\n"),
            chmod={PAGE: "0o000"}, relative_root=True)
    cli("generate-render-refusal", "generate", files=files_for({"file": "docs/a-->b", "roadmap": PAGE}, raw=None) |
        {"docs/a-->b": BASE})
    cli("generate-mkdir-error", "generate", files=files_for({"file": FILE, "roadmap": "locked/new/page.md"}) |
        {"locked/anchor": ""}, chmod={"locked": "0o555"}, relative_root=True)
    cli("generate-new-mode", "generate", files=files_for(), prelude="umask 027", postlude=mode_probe())
    cli("accept-done-file-unchanged", "accept", "alpha", files=files_for(raw=DONE),
        prelude=f'before=$(stat -c %i {FILE})',
        postlude=f'test "$before" = "$(stat -c %i {FILE})" && printf "same inode\\n" > identity.txt')
    cli("accept-existing-modes", "accept", "alpha", files=files_for(page="<!-- Generated from placeholder"),
        prelude=f"chmod 751 {FILE}; chmod 640 {PAGE}; umask 077", postlude=mode_probe())

    sys.path.insert(0, str(frozen_scripts()))
    import workflow_backlog as backlog
    data, _ = backlog.parse_backlog(BASE)
    fresh = backlog.render_roadmap(data, FILE, PAGE)
    cli("check-builtin-fresh", "check", files=files_for(page=fresh))
    cli("status-builtin-fresh", "status", files=files_for(page=fresh))
    cli("check-builtin-truncated", "check", files=files_for(page=fresh.rsplit("\n", 2)[0] + "\n"))
    cli("check-builtin-extended", "check", files=files_for(page=fresh + "extra\n"))
    cli("check-builtin-prefix", "check", files=files_for(page=fresh.split("\n", 1)[0]))
    cli("check-builtin-past-eof", "check", files=files_for(page=fresh + "\nextra\n"))


def generator_cases():
    for action in ("ok", "eof", "only", "error", "signal", "empty-error", "change", "removed-file", "no-page", "directory",
                   "no-marker", "twice", "crlf", "bad-digest", "copied", "error-directory", "error-link", "page-permission"):
        page = stamp("") if action == "copied" else ("old page" if action in {"error-link", "change"} else None)
        fixture = generator_files(action, page=page) | {"docs/target": "unchanged"}
        for command in ("generate", "accept"):
            args = [command] if command == "generate" else [command, "alpha"]
            extra = {"relative_root": True} if action == "page-permission" else {}
            cli(command + "-gen-" + action, *args, files=fixture, prelude=f"chmod +x {GEN}", **extra)
    cli("generate-gen-replace-stamped", "generate", "--replace",
        files=generator_files("copied", page=stamp("")), prelude=f"chmod +x {GEN}")
    cli("generate-gen-restore-existing-directory", "generate",
        files=generator_files("error-directory", page="old"), prelude=f"chmod +x {GEN}")
    cli("accept-gen-modes-only-restored", "accept", "alpha",
        files=generator_files("mode-error", raw=DONE, page="old"),
        prelude=f"chmod +x {GEN}; chmod 751 {FILE}; chmod 640 {PAGE}", postlude=mode_probe())
    cli("generate-gen-mode-success", "generate", files=generator_files("mode-success"),
        prelude=f"chmod +x {GEN}", postlude=mode_probe())
    cli("preflight-gen-available", "preflight-accept", "alpha", files=generator_files("ok"),
        prelude=f"chmod +x {GEN}")
    cli("preflight-gen-page-directory", "preflight-accept", "alpha",
        files=generator_files("ok") | {PAGE + "/child": ""}, prelude=f"chmod +x {GEN}")
    for label, argv in {"missing-relative": ["./missing"], "missing-path": ["missing-bk2-gen"],
                        "non-executable": ["./" + GEN], "path-existing": ["true"], "nul": ["echo", "a\0b"],
                        "no-shebang": ["./plain-program"]}.items():
        fixture = files_for({"file": FILE, "generator": argv}) | {GEN: GENERATOR, "plain-program": "exit 97\n"}
        pre = "chmod +x plain-program" if label == "no-shebang" else ""
        cli("preflight-gen-" + label, "preflight-accept", "alpha", files=fixture, prelude=pre)
        cli("generate-gen-" + label, "generate", files=fixture, prelude=pre)
    # PATH walk: CPython skips an entry whose exec fails with anything and tries the next one.
    walk = files_for({"file": FILE, "generator": ["gen", "ok"]})
    path = 'cp -RP a b "$HOME"; export PATH="$HOME/a:$HOME/b:$PATH"'
    for label, first, setup in [
        ("skip-eacces", GENERATOR, "chmod +x b/gen"),
        ("skip-enoexec", "exit 97\n", "chmod +x a/gen b/gen"),
        ("skip-eloop", {"symlink": "gen"}, "chmod +x b/gen"),
    ]:
        cli("generate-gen-path-" + label, "generate",
            files=walk | {"a/gen": first, "b/gen": GENERATOR}, prelude=setup + "; " + path)
    cli("generate-gen-path-first-error", "generate",
        files=files_for({"file": FILE, "generator": ["gen", "ok"]}) | {"a/gen": "exit 97\n", "b/keep": ""},
        prelude='chmod +x a/gen; cp -RP a b "$HOME"; export PATH="$HOME/a:$HOME/b"')
    cli("generate-gen-path-all-missing", "generate",
        files=walk | {"a/keep": "", "b/keep": ""}, prelude=path)
    cli("generate-gen-inherited-fd", "generate",
        files=files_for({"file": FILE, "generator": ["./fds.py"]}) | {
            "fds.py": "#!/usr/bin/env python3\nimport os\nprint(sorted(os.listdir('/proc/self/fd')))\nraise SystemExit(4)\n"},
        prelude="chmod +x fds.py; exec 7>/dev/null")
    for command in ("generate", "accept"):
        args = [command] if command == "generate" else [command, "alpha"]
        cli(command + "-gen-sigint", *args,
            files=files_for({"file": FILE, "generator": ["./sigint.py"]}) | {
                "sigint.py": "#!/usr/bin/env python3\nimport os, signal, time\nos.kill(os.getppid(), signal.SIGINT)\ntime.sleep(2)\n"},
            prelude="chmod +x sigint.py; exec 3>&2 2>sigint-err.txt",
            postlude="tail -n 1 sigint-err.txt >&3; : > sigint-err.txt",
            defect="DIV-NO-SIGNAL-HANDLERS")
    function("generator", "timeout", ".", files=generator_files("no-page"), timeout=True)
    for label, page in {"fresh": stamp("body\n") + "\nbody\n", "no-lf": "body\n" + stamp("body\n"),
                       "missing": None, "unstamped": marker(), "no-stamp": "manual",
                       "crlf": stamp("") + "\r\n", "duplicate": stamp("") + "\n" + stamp(""),
                       "mixed": stamp("") + "\n" + marker(), "wrong-file": stamp("", DONE),
                       "wrong-page": stamp("") + "\nchanged"}.items():
        cli("check-gen-" + label, "check", files=generator_files("error", page=page))
        cli("status-gen-" + label, "status", files=generator_files("error", page=page))


def io_cases():
    for op, raw in [
        ("sha", b"\0\xff"), ("split", b""), ("split", b"a\r\nb\r\nc\v\xff\n\nend"),
        ("markers", b""), ("markers", (marker() + "\n" + stamp("") + "\n" + marker() +
                                        "\r\n" + marker().upper() + "\n " + marker() +
                                        "\n" + stamp("") + "\n" + marker()).encode()),
    ]:
        function("bytes", op + ("-empty" if not raw else "-sample"), op, b64(raw))
    value = b64(b"new")
    for op, label, fixture, kwargs in [
        ("publish-mode", "absent", {}, {}),
        ("publish-mode", "regular", {"target": "old"}, {"chmod": {"target": "0o751"}}),
        ("publish-mode", "symlink", {"target": {"symlink": "other"}, "other": ""}, {}),
        ("snapshot", "absent", {}, {}),
        ("snapshot", "regular", {"target": "old"}, {"chmod": {"target": "0o751"}}),
        ("snapshot", "symlink", {"target": {"symlink": "other"}}, {}),
        ("snapshot", "directory", {"target/child": ""}, {}),
        ("file-snapshot", "already-read", {"target": "old"}, {"raw": value, "chmod": {"target": "0o750"}}),
        ("file-snapshot", "missing", {}, {"raw": value}),
        ("write", "absent", {}, {"raw": value, "mode": 0o640}),
        ("write", "regular", {"target": "old"}, {"raw": value, "chmod": {"target": "0o751"}}),
        ("write", "symlink", {"target": {"symlink": "other"}, "other": "old"}, {"raw": value}),
        ("write", "rename-injected", {}, {"raw": value, "inject": True}),
        ("write", "cleanup-injected", {}, {"raw": value, "inject": "unlink-temp"}),
        ("write", "write-injected", {"target": "old"}, {"raw": value, "inject": "readonly-fd"}),
        ("write", "parent-file", {"target": "old"}, {"raw": value, "mode": 0o640}),
        ("clear", "absent", {}, {}),
        ("clear", "file", {"target": "old"}, {}),
        ("clear", "link", {"target": {"symlink": "other"}, "other": "old"}, {}),
        ("clear", "directory", {"target/child": "old"}, {}),
        ("restore", "remove", {"target/child": "old"}, {"saved": None}),
        ("restore", "from-missing", {}, {"saved": [[110, 101, 119], 0o751]}),
        ("restore", "from-dir", {"target/child": "old"}, {"saved": [[110, 101, 119], 0o751]}),
        ("restore", "from-link", {"target": {"symlink": "other"}, "other": "new"}, {"saved": [[110, 101, 119], 0o751]}),
        ("restore", "same-bytes-mode", {"target": "new"}, {"saved": [[110, 101, 119], 0o751]}),
        ("restore", "same-bytes-mode-and-content", {"target": "new"}, {"saved": [[110, 101, 119], 0o644]}),
        ("restore", "changed-bytes", {"target": "old"}, {"saved": [[110, 101, 119], 0o644]}),
    ]:
        function("file", op + "-" + label, op, "target/page" if label == "parent-file" else "target",
                 files=fixture, **kwargs)
    function("file", "clear-unlink-denied", "clear", "locked/target",
             files={"locked/target": "old"}, chmod={"locked": "0o555"})
    function("file", "clear-directory-link", "clear", "target",
             files={"target": {"symlink": "directory"}, "directory/keep": "old"})
    for op in ("snapshot", "publish-mode"):
        function("file", op + "-lstat-denied", op, "locked/target",
                 files={"locked/target": "old"}, chmod={"locked": "0o000"})


def divergence_cases():
    function("generator", "parent-spawn-error", ".", files=generator_files("no-page"),
             parent_spawn_error=True)
    function("generator", "child-spawn-error", ".", files=generator_files("no-page"),
             child_spawn_error=True, defect="DIV-SPAWN-PARENT-FILENAME")
    cli("nonutf8-argv", "accept", "alpha\udcff", files=files_for(), defect="DIV-NONUTF8-ARGV")
    cli("declaration-float", "status", files=files_for() | {
        CONFIG: '{"metadata":0.5,"backlog":{"file":"docs/backlog.yaml"}}',
    }, defect="DIV-FLOAT")
    cli("conflict-float", "preflight-accept", "alpha", files=files_for() | {
        ARTIFACTS: '{"metadata":0.5}',
    }, defect="DIV-FLOAT")
    cli("declaration-surrogate", "next", files=files_for() | {
        CONFIG: r'{"metadata":"\ud800","backlog":{"file":"docs/backlog.yaml"}}',
    }, defect="DIV-LONE-SURROGATE")
    cli("declaration-nesting", "check", files=files_for() | {
        CONFIG: '{"other":' + "[" * 1001 + "0" + "]" * 1001 + '}',
    }, defect="DIV-NESTING")


def main():
    parser_cases()
    declaration_cases()
    builtin_cases()
    generator_cases()
    io_cases()
    divergence_cases()
    for cid, (spec, files) in sorted(CASES.items()):
        root = PARITY / "cases" / cid
        root.mkdir(exist_ok=True)
        (root / "case.json").write_text(json.dumps(spec, indent=2) + "\n")
        if (root / "input").exists():
            shutil.rmtree(root / "input")
        store_tree(root / "input", files)
    print(f"{len(CASES)} BK2 cases")


if __name__ == "__main__":
    main()
