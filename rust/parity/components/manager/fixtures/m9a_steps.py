"""The `--step` setups of `run_case.py`: changes made to a case's working directory before the command.

A step is a JSON list. A path is relative to the working directory; one that starts with `b:` holds
`\\xNN` escapes of bytes.

    ["release", VERSION, {...}]     a synthetic release with the retention scripts in source/; with
                                    "engine" the script is m12_engine.py, or that of m13_engine.py
                                    when it is "prune", or the published one behind m12_real.py when it is
                                    "real"; with "whole_calls" its log has each call to the last word,
                                    the absolute path of target/ as TARGET
    ["unpack", VERSION, FOLDER]     that release's directory, for --release-dir
    ["install", ORACLE, VERSION]    the published Manager bootstraps target/ from source/, committed
    ["policy", ORACLE, MODE, {...}, {...}]
                                    an adopted retention policy with these thresholds, committed; the
                                    last object, optional, is its unattended part
    ["write", PATH, TEXT]  ["append", PATH, TEXT]  ["remove", PATH]  ["mkdir", PATH]
    ["link", PATH, TO]     ["move", FROM, TO]      ["chmod", PATH, "MODE"]
    ["age", PATH]                   the file was last written in 2001
    ["record", {FIELD: VALUE}]      the installation record with these fields
    ["items", COUNT, LENGTH]        target/'s state file with COUNT work items in flight, each id
                                    LENGTH characters long: an output longer than a buffer
    ["manifest", PATH, {...}]       a JSON file with these fields changed
    ["checkout", NAME, KIND]        a Git checkout of the Manager: tagged, dirty or untagged
    ["commit"]
    ["git", ARGUMENT, ...]  Git in target/
    ["fifo", PATH]          ["umask", "MODE"]  of all that follows, the command included
    ["stored", PATH]                PATH.txt names what each archive of an archive store holds, with a digest, and
                                    PATH, which holds the time of the run, is deleted; a byte that is not UTF-8
                                    is shown as \\xNN
"""
import codecs
import hashlib
import io
import json
import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
from pathlib import Path

import generate
import m13_engine

HERE = Path(__file__).resolve().parent
ADAPTER = HERE.parent / "adapters/manager_cli.py"
RECORD = "target/.workflow-manager/installation.json"
MOMENT = "2000-01-01T00:00:00Z"

#: The retention script of a release: it says in runs.log how it was called and prints report.json.
SCRIPT = """import sys
from pathlib import Path

root = Path(sys.argv[sys.argv.index("--repo-root") + 1])
with open(root.parent / "runs.log", "a") as log:
    log.write("the release's script ran: %s\\n" % " ".join(sys.argv[1:]).replace(str(root), "ROOT"))
sys.stdout.write((root / "report.json").read_text("utf-8"))
"""


def decoded(text):
    if not text.startswith("b:"):
        return text
    return os.fsdecode(codecs.escape_decode(text[2:])[0])


def release(version, options):
    like = "90.1.0"
    files = dict(generate.FILES[like])
    script = SCRIPT
    if options.get("engine") == "prune":
        script = m13_engine.text()
    elif options.get("engine") == "real":
        script = (HERE / "m12_real.py").read_text("utf-8")
        for path in sorted((HERE / "workflow-2.29.22").glob("*.py")):
            files[f"scripts/published/{path.name}"] = (generate.DIST, False, path.read_text("utf-8"))
    elif options.get("engine"):
        script = (HERE / "m12_engine.py").read_text("utf-8")
    if options.get("whole_calls"):
        # Not in the engine itself: its digest is in every recording that has an installation.
        short, whole = '" ".join(words)', '" ".join("TARGET" if w == os.path.realpath(root) else w for w in argv)'
        assert short in script
        script = script.replace(short, whole)
    files["scripts/workflow_retention.py"] = (generate.DIST, False, script)
    files["scripts/workflow_forge.py"] = (generate.DIST, False, "# the forge\n")
    generate.FILES[version], generate.TEMPLATES[version] = files, generate.TEMPLATES[like]
    generate.BLOCKS[version] = generate.BLOCKS[like]
    built = generate.tree(version)
    manifest = json.loads(built["manifest.json"][0])
    manifest["manager"]["min_manager_version"] = options.get("needs", "1.13.0")
    built["manifest.json"] = ((json.dumps(manifest, indent=1) + "\n").encode(), False)
    names = {f"workflow-{version}.tar.gz": generate.archive(version, built),
             f"workflow-{version}.manifest.json": built["manifest.json"][0]}
    sums = "".join(f"{hashlib.sha256(data).hexdigest()}  {name}\n" for name, data in sorted(names.items()))
    for name, data in {**names, "SHA256SUMS": sums.encode()}.items():
        write(Path("source") / version / name, data)


def unpack(version, folder):
    with tarfile.open(Path("source") / version / f"workflow-{version}.tar.gz") as tar:
        for member in tar:
            if member.isfile():
                write(Path(folder) / member.name.partition("/")[2], tar.extractfile(member).read())
                (Path(folder) / member.name.partition("/")[2]).chmod(member.mode)


def write(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    path.chmod(0o644)


def record(changes):
    path = Path(RECORD)
    found = json.loads(path.read_text("utf-8"))
    found.update(changes)
    write(path, (json.dumps(found, indent=2) + "\n").encode())


def oracle_run(oracle, arguments, temporary):
    env = {**os.environ, "HOME": temporary, "TMPDIR": temporary}
    subprocess.run([sys.executable, "-s", "-S", "-B", *arguments], check=True, env=env,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def install(oracle, version, commit):
    with tempfile.TemporaryDirectory() as temporary:
        oracle_run(oracle, [str(ADAPTER), oracle, "--release-source", "source", "--release-cache",
                            temporary + "/cache", "--release-version", version, "bootstrap", "target"], temporary)
    found = json.loads(Path(RECORD).read_text("utf-8"))
    record({"installed_at": MOMENT, "updated_at": MOMENT, "source": {**found["source"], "from": "dir:/the/source"}})
    commit(Path("target"))


ADOPT = """import sys
sys.path.insert(0, sys.argv[1])
from pathlib import Path
from workflow_manager import retention_policy as policy

target = Path("target")
state = policy.usable_policy(target)
sentence = policy.unattended_sentence if "unattended" in state.policy else policy.sentence
policy.apply(target, state, sentence(state.digest))
"""


def policy(oracle, mode, thresholds, unattended, commit):
    found = {"schema_version": 1, "mode": mode, "thresholds": thresholds}
    if unattended:
        found["unattended"] = unattended
    write(Path("target/.workflow-manager/retention-policy.json"), (json.dumps(found) + "\n").encode())
    with tempfile.TemporaryDirectory() as temporary:
        oracle_run(oracle, ["-c", ADOPT, oracle], temporary)
    adopted = Path("target/.workflow-manager/retention-adoption.json")
    text = json.loads(adopted.read_text("utf-8"))
    text["adopted_at"] = MOMENT
    write(adopted, (json.dumps(text, indent=2) + "\n").encode())
    commit(Path("target"))


def stored(folder):
    """The members of each archive, from the program and the format that the script itself uses."""
    lines = []
    for path in sorted(folder.rglob("*.tar.zst")):
        data = subprocess.run(["zstd", "-dcq", str(path)], check=True, stdout=subprocess.PIPE).stdout
        with tarfile.open(fileobj=io.BytesIO(data), encoding="utf-8", errors="surrogateescape") as tar:
            for member in tar:
                name = os.fsencode(member.name).decode("utf-8", "backslashreplace")
                held = hashlib.sha256(tar.extractfile(member).read()).hexdigest()[:16] if member.isfile() else "-"
                lines.append(f"{path.relative_to(folder).as_posix()}: {held} {name}\n")
    write(folder.with_name(f"{folder.name}.txt"), "".join(lines).encode())
    shutil.rmtree(folder)


def items(count, length):
    entry = {"phase": "IMPLEMENTING", "governing_workflow_version": "2.2", "work_item_type": "process"}
    found = {f"item-{number:02}".ljust(length, "x"): entry for number in range(count)}
    state = {"schema_version": 1, "active_work_item_id": None, "work_items": found}
    write(Path("target/docs/ai-workflow/WORKFLOW_STATE.json"), (json.dumps(state) + "\n").encode())


def checkout(name, kind, commit):
    folder = Path(name)
    write(folder / "tracked", b"a file\n")
    commit(folder)
    if kind != "untagged":
        subprocess.run(["git", "-C", name, "tag", "v1.2.3"], check=True)
    if kind == "dirty":
        write(folder / "tracked", b"changed\n")


def apply(text, commit):
    kind, *args = json.loads(text)
    if kind == "release":
        release(args[0], args[1] if len(args) > 1 else {})
    elif kind == "unpack":
        unpack(args[0], args[1])
    elif kind == "install":
        install(args[0], args[1], commit)
    elif kind == "policy":
        policy(args[0], args[1], args[2], args[3] if len(args) > 3 else None, commit)
    elif kind == "manifest":
        manifest = json.loads(Path(args[0]).read_bytes())
        write(Path(args[0]), json.dumps(manifest | args[1], indent=1).encode())
    elif kind == "record":
        record(args[0])
    elif kind == "items":
        items(*args)
    elif kind == "checkout":
        checkout(args[0], args[1], commit)
    elif kind == "commit":
        commit(Path("target"))
    elif kind == "stored":
        stored(Path(decoded(args[0])))
    elif kind == "umask":
        os.umask(int(args[0], 8))
    elif kind == "git":
        # Quiet as in run_case.py: no tidying in the background.
        quiet = ("-c", "maintenance.auto=false", "-c", "gc.auto=0")
        subprocess.run(["git", *quiet, "-C", "target", *args], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    else:
        path = Path(decoded(args[0]))
        if kind == "write":
            write(path, args[1].encode())
        elif kind == "append":
            write(path, path.read_bytes() + args[1].encode())
        elif kind == "remove":
            shutil.rmtree(path) if path.is_dir() and not path.is_symlink() else path.unlink()
        elif kind == "fifo":
            os.mkfifo(path)
        elif kind == "mkdir":
            path.mkdir(parents=True)
        elif kind == "link":
            os.symlink(decoded(args[1]), path)
        elif kind == "move":
            path.rename(decoded(args[1]))
        elif kind == "chmod":
            # Git compares whole seconds: in the second of the file's last change it would not see this one.
            time.sleep(max(0, int(path.stat().st_ctime) + 1.05 - time.time()))
            path.chmod(int(args[1], 8))
        elif kind == "age":
            os.utime(path, (1_000_000_000, 1_000_000_000))
        else:
            raise ValueError(f"no step {kind!r}")
