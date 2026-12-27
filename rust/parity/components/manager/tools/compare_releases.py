#!/usr/bin/env python3
"""Run the published Manager and the Rust one over real Workflow releases and compare them.

    compare_releases.py --releases DIR [--only TEXT]... [--jobs N] [--work DIR] [--rust-target DIR]
                        [--program PATH]
    compare_releases.py --releases DIR --list

DIR holds one folder per release, `<version>/`, with `SHA256SUMS`, the manifest and the archive; a
copy of a release cache is such a folder. It is only read, and every command gets it as
`--release-source`, so nothing is downloaded. Each scenario makes two equal repositories and takes
both through the same steps. After each step the exit status, both outputs and every file of the
repository (Git's data with it), the release cache, `HOME` and `XDG_STATE_HOME` are compared.

The `retention-*` scenarios run the release's own retention script: a preview, a confirmed run and
unattended runs, on a repository whose `origin` is only a name. `gh` is a stand-in that reports
every item merged, and `python3` is the interpreter that runs this program (3.11 or later). Both
lie in `<rust-target>/compare-releases-tools`, which must be outside every temporary folder, as the
script refuses a `gh` inside one. The archive store is `~/.local/share/workflow-archive` of the
side's own `HOME`.

The `suites-*` scenarios run the frozen suites of the newest release, under umask 022, in the
repository the Rust Manager bootstrapped, and in one it updated from the release before. Each suite
should run the number of tests the manifest names and fail only its portability exceptions. A suite
that does not is run in the Python Manager's repository too: a different result is a difference, the
same one is printed as a NOTE, as it says something about this machine and not about the Managers: a
suite can need a newer Git than the one on PATH.
`prepare-ai-review.sh` must print its usage, and Git must see no change.

Evened out before the comparison, and nothing else:

- a time written as `YYYY-MM-DDTHH:MM:SSZ`;
- the folder that holds one side's repository;
- the random part of a `.json.XXXXXXXX.tmp` name and the frames of an uncaught Python exception;
- the run id of an audit line;
- the program's own version: the Rust side is `workflow-manager-parity-cli`, told to report the
  published Manager's version, with the pins that are compiled into the Rust Manager. With
  `--program PATH` the Rust side is that program, a shipped `workflow-manager`, with its own pins
  and version;
- Git's index is compared by what it lists, not by its bytes, which hold file times and inodes.

A commit that the script makes has a fixed date, and the times in the install record and in a
retention adoption record are set to a fixed one before it. Exit status: 0 with no difference, 1
with one, 2 when a scenario could not run.
"""
import argparse
import concurrent.futures
import hashlib
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
from pathlib import Path

COMPONENT = Path(__file__).resolve().parent.parent
RUST = COMPONENT.parent.parent.parent
sys.path.insert(0, str(COMPONENT / "fixtures"))
import run_case  # noqa: E402

VERSION = "1.23.3"
PINS = RUST / "crates/workflow-manager/src/published_releases.json"
RECORD = ".workflow-manager/installation.json"
STATE = "docs/ai-workflow/WORKFLOW_STATE.json"
DECLARATIONS = "docs/ai-workflow/registry/item-a-artifacts.json"
FIXED = b"2000-01-01T00:00:00Z"
CLOCK = re.compile(rb":\d\dZ")
PROFILES = ("runtime", "full")
#: The older releases that are updated straight to the newest.
FROM_OLD = ("2.3.1", "2.6.0", "2.9.2", "2.12.0", "2.18.0", "2.22.0", "2.29.0")
DOWN = ((None, "2.12.0"), ("2.19.2", "2.9.2"), ("2.12.0", "2.3.1"), ("2.29.0", "2.25.0"))
RETENTION_SCRIPT = "scripts/workflow_retention.py"
#: The first release `retention-cleanup` runs on.
CLEANUP_FROM = (2, 25, 5)
POLICY = ".workflow-manager/retention-policy.json"
ADOPTION = ".workflow-manager/retention-adoption.json"
ARCHIVES = "home/.local/share/workflow-archive"
#: The modification time of every review folder and, once aged, of every archive.
OLD = 946684800
GH = """#!/usr/bin/env python3
import json, sys
argv = sys.argv[1:]
if argv[:2] == ["pr", "list"]:
    commit, repo = argv[argv.index("--search") + 1], argv[argv.index("--repo") + 1]
    print(json.dumps([{"number": 7, "url": f"https://github.com/{repo}/pull/7", "state": "MERGED",
                       "headRefOid": commit}]))
elif argv[:2] == ["repo", "view"]:
    print(json.dumps({"isInOrganization": False}))
else:
    sys.exit(1)
"""


def entry(phase, kind, governing):
    return {"phase": phase, "governing_workflow_version": governing, "work_item_type": kind,
            "parent_work_item_id": None}


def state(items):
    return json.dumps({"schema_version": 1, "active_work_item_id": None, "work_items": items}, indent=2) + "\n"


LIVE = {
    "process": [("write", STATE, state({"item-a": entry("IMPLEMENTING", "process", "2.1")})),
                ("write", DECLARATIONS, json.dumps({
                    "plan_stage": {"protected_prefixes": ["docs/ai-workflow/"]},
                    "implementation_stage": {"protected_prefixes": ["scripts/"]}}))],
    "legacy": [("write", STATE, state({"old-item": entry("LEGACY_READY", "product", "1")}))],
}


def run(*argv):
    return ("run", list(argv))


def complete(number):
    return {"phase": "MILESTONE_COMPLETE", "work_item_type": "process", "governing_workflow_version": "2.2",
            "reviewed_implementation_head": f"{number:040x}", "last_transition": f"2026-10-{number:02}T00:00:00Z"}


def retention(version):
    """The retention commands: five finished items, then three more once the first archives are old."""
    policy = {"schema_version": 1, "mode": "both", "thresholds": {"finished_items": 1},
              "unattended": {"cleanup": True, "prune": True, "keep_recent": 3, "ttl_days": 30,
                             "prune_max_per_run": 5}}
    status = run("status", "target", "--retention")
    cleanup = ("confirm", ["retention-cleanup", "target"], rb'--confirm "([^"\n]+)"')
    unattended = run("retention-cleanup", "target", "--unattended")
    works = version_key(version) >= CLEANUP_FROM
    commit = ("commit",)
    return [
        ("tools",), run("--release-version", version, "bootstrap", "target"), ("origin",),
        status, ("expect", b"finished work items: 0"), run("doctor", "target", "--retention"),
        ("expect", b"nothing to archive"),
        ("items", 1, 5), ("write", POLICY, json.dumps(policy) + "\n"), commit,
        status, run("verify", "target"), run("doctor", "target"), run("retention-cleanup", "target"),
        ("confirm", ["adopt-retention-policy", "target"], rb"\n  (Adopt the [^\n]+\.)\n"), commit,
        status, cleanup,
        *([("expect", b"2 of 2 items archived and removed")] if works else []),
        status, ("age",), ("items", 6, 8), commit, unattended,
        *([("expect", b"retention prune: done, 2 of 2 archives deleted")] if works else []),
        status, unattended, run("doctor", "target")]


def scenarios(versions, releases):
    """(name, steps). A step's argument `target` is the repository."""
    newest = versions[-1]
    reads = [run("status", "target"), run("verify", "target"), run("doctor", "target")]
    commit = ("commit",)

    def at(version, *profile):
        return [run("--release-version", version, "bootstrap", "target", *profile), commit]

    def move(to, *more):
        return run("--release-version", to, "update", "target", *more)

    yield "releases", [run("releases"), run("--pinned-only", "releases"), run("releases", "--help")]
    for version in versions:
        yield f"package-{version}", [("package", version)]
        for profile in PROFILES:
            yield f"lifecycle-{version}-{profile}", [
                *at(version, "--profile", profile), *reads, run("releases"),
                run("uninstall", "target"), run("status", "target")]
        for label, seed in LIVE.items():
            yield f"live-{label}-{version}", [
                *at(version), *seed, commit, *reads, run("update", "target", "--dry-run"),
                run("update", "target"), commit, run("doctor", "target")]
    for version, successor in zip(versions, versions[1:]):
        yield f"update-{version}-{successor}", [
            *at(version), move(successor, "--dry-run"), move(successor), *reads[:2], commit,
            run("doctor", "target")]
        yield f"changed-{version}-{successor}", [
            *at(version), ("change",), *reads, move(successor, "--dry-run"), move(successor),
            move(successor, "--dry-run", "--force"), move(successor, "--force"), run("verify", "target"),
            ("change",), run("uninstall", "target")]
    for old in FROM_OLD:
        if old in versions and old != newest:
            yield f"jump-{old}-{newest}", [
                *at(old), run("update", "target", "--dry-run"), run("update", "target"), *reads]
    for start, to in DOWN:
        start = start or newest
        if start in versions and to in versions:
            for label, seed in {"clean": [], **LIVE}.items():
                yield f"down-{label}-{start}-{to}", [
                    *at(start), *seed, commit, move(to, "--dry-run"),
                    run("--release-version", to, "doctor", "target"), move(to), *reads]
    for version in versions:
        if RETENTION_SCRIPT in (releases / version / f"workflow-{version}.manifest.json").read_text():
            yield f"retention-{version}", retention(version)
    suites = [("suites", newest), run("verify", "target")]
    yield f"suites-bootstrapped-{newest}", [("tools",), *at(newest), *suites]
    if len(versions) > 1:
        yield f"suites-updated-{versions[-2]}-{newest}", [
            ("tools",), *at(versions[-2]), move(newest), commit, *suites]


def failing_tests(output):
    """`Class.test` for every FAIL and ERROR line of a unittest run."""
    found = set()
    for line in output.splitlines():
        if line.startswith(("FAIL: ", "ERROR: ")):
            head = line.split(": ", 1)[1].split(" ", 1)[0]
            owner = line.split("(", 1)[1].rstrip(")") if "(" in line else head
            owner = owner.removeprefix("__main__.")
            found.add(owner if owner.endswith("." + head) else f"{owner}.{head}")
    return found


class Side:
    def __init__(self, root: Path, program: list, releases: Path, tools: Path = None):
        self.root, self.program, self.releases = root, program, releases
        self.tools = tools
        #: path -> (the file's identity and times, its digest), so that a file is read once.
        self.read = {}
        for folder in ("target", "cache", "home", "state", "tmp"):
            (root / folder).mkdir(parents=True)
        self.env = {"PATH": "/usr/local/bin:/usr/bin:/bin", "HOME": str(root / "home"),
                    "XDG_STATE_HOME": str(root / "state"),
                    "TMPDIR": str(root / "tmp"), "LANG": "C.UTF-8", "PYTHONDONTWRITEBYTECODE": "1",
                    "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
                    "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@example.invalid",
                    "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@example.invalid",
                    "GIT_AUTHOR_DATE": "2000000000 +0000", "GIT_COMMITTER_DATE": "2000000000 +0000",
                    "http_proxy": "http://127.0.0.1:9", "https_proxy": "http://127.0.0.1:9"}
        self.git("init", "-q", "--template=", "-b", "main")
        self.git("commit", "-q", "--allow-empty", "-m", "start")

    def git(self, *words):
        return subprocess.run([*run_case.GIT, "-C", str(self.root / "target"), *words], env=self.env,
                              check=True, capture_output=True, timeout=60).stdout

    def scrubbed(self, data: bytes) -> bytes:
        """`run_case.scrubbed`, each expression only where its fixed text is: the trees are large."""
        data = data.replace(os.fsencode(self.root), b"/cwd")
        if b".json." in data:
            data = run_case.TEMPORARY.sub(b"<random>", data)
        if b'"run_id"' in data:
            data = run_case.RUN_ID.sub(rb'\1"<run-id>"', data)
        if b"Traceback" in data:
            data = run_case.FRAMES.sub(b"", data)
        if CLOCK.search(data):
            data = run_case.STAMP.sub(b"<utc-now>", data)
        return data

    def manager(self, argv):
        command = [*self.program, "--release-source", str(self.releases), "--release-cache", "cache", *argv]
        done = subprocess.run(command, cwd=self.root, env=self.env, capture_output=True, timeout=600,
                              stdin=subprocess.DEVNULL)
        return done.returncode, self.scrubbed(done.stdout), self.scrubbed(done.stderr)

    def step(self, step):
        """What the step answered: (exit status, stdout, stderr) of a command, else None."""
        kind, *rest = step
        target = self.root / "target"
        if kind == "run":
            return self.manager(rest[0])
        if kind == "package":
            folder = self.releases / rest[0]
            sums = dict(reversed(line.split()) for line in (folder / "SHA256SUMS").read_text().splitlines())
            answers = []
            for path in sorted(folder.glob("*")):
                if path.is_file():
                    answers.append(self.manager(["package", "verify", str(path)]))
                    if path.name in sums:
                        answers.append(self.manager(["package", "verify", str(path), "--sha256",
                                                     sums[path.name]]))
            archive = next(folder.glob("*.tar.gz"))
            answers.append(self.manager(["package", "verify", str(archive), "--sha256", "0" * 64]))
            return (tuple(a[0] for a in answers), b"".join(a[1] for a in answers),
                    b"".join(a[2] for a in answers))
        if kind == "tools":
            self.env["PATH"] = f"{self.tools}:{self.env['PATH']}"
            if shutil.which("gh", path=self.env["PATH"]) != str(self.tools / "gh"):
                raise RuntimeError("the stand-in gh is not the first on the PATH")
        elif kind == "origin":
            self.git("remote", "add", "origin", "https://github.com/octo/example.git")
        elif kind == "confirm":
            argv, pattern = rest
            answers = [self.manager(argv)]
            found = re.search(pattern, answers[0][1])
            if found:
                answers.append(self.manager([*argv, "--confirm", found[1].decode()]))
            return (tuple(a[0] for a in answers), b"".join(a[1] for a in answers),
                    b"".join(a[2] for a in answers))
        elif kind == "items":
            first, last = rest
            write = target / STATE
            write.parent.mkdir(parents=True, exist_ok=True)
            write.write_text(state({f"item-{n}": complete(n) for n in range(1, last + 1)}))
            for number in range(first, last + 1):
                folder = target / ".ai-review" / f"item-{number}"
                folder.mkdir(parents=True)
                (folder / "REVIEW.md").write_text("review\n")
                for path in (folder / "REVIEW.md", folder):
                    os.utime(path, (OLD, OLD))
        elif kind == "age":
            for path in (self.root / ARCHIVES).rglob("*"):
                os.utime(path, (OLD, OLD))
        elif kind == "write":
            path = target / rest[0]
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(rest[1])
        elif kind == "change":
            record = target / RECORD
            if record.is_file():
                managed = sorted(json.loads(record.read_bytes())["managed"])
                name = next((n for n in managed if n.startswith("scripts/")), managed[0])
                if (target / name).is_file():
                    with open(target / name, "ab") as handle:
                        handle.write(b"# changed here\n")
        elif kind == "commit":
            for record in (target / RECORD, target / ADOPTION):
                if record.is_file():
                    record.write_bytes(run_case.STAMP.sub(FIXED, record.read_bytes()))
            self.git("add", "-A")
            self.git("commit", "-q", "--allow-empty", "-m", "step")
        return None

    def suites_env(self):
        """An environment for the release's own programs, with its own folders beside the side's."""
        outside = self.root.parent / f"{self.root.name}-suites"
        env = dict(self.env, HOME=str(outside / "home"), XDG_STATE_HOME=str(outside / "state"),
                   TMPDIR=str(outside / "tmp"), PYTHON_COLORS="0", GIT_CONFIG_SYSTEM=os.devnull)
        for name in ("GIT_AUTHOR_DATE", "GIT_COMMITTER_DATE"):
            del env[name]
        for name in ("home", "state", "tmp"):
            (outside / name).mkdir(parents=True, exist_ok=True)
        return env

    def frozen_suite(self, suite):
        """(tests run, failing tests, exit status, the end of the output) of one suite of this repository."""
        done = subprocess.run(["python3", suite], cwd=self.root / "target/scripts", env=self.suites_env(),
                              capture_output=True, stdin=subprocess.DEVNULL, timeout=3600, umask=0o022)
        output = (done.stdout + done.stderr).decode("utf-8", "replace")
        ran = re.search(r"^Ran (\d+) tests? in ", output, re.MULTILINE)
        return int(ran[1]) if ran else None, failing_tests(output), done.returncode, output[-1500:]

    def tree(self):
        """path -> (mode, digest of the content with the differences evened out)."""
        found = {}
        for folder, folders, files in os.walk(self.root):
            for name in folders + files:
                path = os.path.join(folder, name)
                relative = os.path.relpath(path, self.root)
                if relative == "target/.git/index":
                    continue
                status = os.lstat(path)
                if stat.S_ISLNK(status.st_mode):
                    content = os.readlink(path).encode()
                elif stat.S_ISREG(status.st_mode):
                    content = None
                else:
                    content = b""
                if content is None:
                    held = (status.st_ino, status.st_size, status.st_mtime_ns, status.st_ctime_ns)
                    was = self.read.get(path)
                    if not was or was[0] != held:
                        data = Path(path).read_bytes()
                        if not name.endswith(".gz"):
                            data = self.scrubbed(data)
                        was = self.read[path] = (held, hashlib.sha256(data).hexdigest())
                    digest = was[1]
                else:
                    digest = hashlib.sha256(content).hexdigest()
                key = run_case.TEMPORARY.sub(b"<random>", os.fsencode(relative)).decode("utf-8", "replace")
                found[key] = (stat.filemode(status.st_mode), digest)
        found["<index>"] = ("", hashlib.sha256(self.git("ls-files", "--stage")).hexdigest())
        return found


def shown(data: bytes) -> str:
    return data.decode("utf-8", "replace")[-1500:]


def differences(sides, answers):
    found = []
    python, rust = answers
    if python is not None:
        for label, ours, theirs in zip(("exit status", "stdout", "stderr"), rust, python):
            if ours != theirs:
                if label == "exit status":
                    found.append(f"exit status: Python {theirs}, Rust {ours}")
                else:
                    found.append(f"{label}:\n  Python: {shown(theirs)!r}\n  Rust:   {shown(ours)!r}")
    trees = [side.tree() for side in sides]
    paths = sorted(p for p in trees[0].keys() | trees[1].keys() if trees[0].get(p) != trees[1].get(p))
    if paths:
        found.append(f"{len(paths)} paths differ: " + ", ".join(paths[:10]))
    return found


def play(name, steps, programs, releases, work, tools):
    """(name, steps run, what differed at the first differing step or "", notes)."""
    root = work / name
    shutil.rmtree(root, ignore_errors=True)
    sides = [Side(root / label, program, releases, tools) for label, program in zip(("py", "rs"), programs)]
    count, notes = 0, []
    last = None
    for count, step in enumerate(steps, 1):
        if step[0] == "expect":
            if step[1] not in last[1]:
                raise RuntimeError(f"step {count}: the scenario did not reach {step[1]!r}: {shown(last[1] + last[2])}")
            continue
        if step[0] == "suites":
            answers = (None, None)
            problems, short = suites(*sides, step[1])
            notes += short
        else:
            answers, problems = [side.step(step) for side in sides], []
        last = answers[0] or last
        found = problems + differences(sides, answers)
        if found:
            # The later steps would start from two different states.
            return name, count, f"step {count} {step[:2]}: " + "\n".join(found), notes
    shutil.rmtree(root)
    return name, count, "", notes


def suites(python, rust, version):
    """(what differs, what falls short of the manifest in both repositories alike)."""
    manifest = json.loads((rust.releases / version / f"workflow-{version}.manifest.json").read_bytes())
    conformance = manifest["manager"]["conformance"]
    excepted = {}
    for record in conformance["portability_exceptions"]:
        excepted.setdefault(record["suite"], set()).add(record["test"])
    problems, notes = [], []
    for suite, count in conformance["suites"].items():
        ran, failing, status, end = rust.frozen_suite(suite)
        expected = excepted.get(suite, set())
        if ran == count and failing == expected and (expected or status == 0):
            continue
        found = (f"{suite}: exit {status}, ran {ran} of the manifest's {count} tests, "
                 f"failing {sorted(failing)}, expected {sorted(expected)}")
        theirs = python.frozen_suite(suite)
        if theirs[:3] == (ran, failing, status):
            notes.append(f"{found}; the same in Python's repository. An older Git on PATH can cause this")
        else:
            problems.append(f"{found}\nPython's repository: exit {theirs[2]}, ran {theirs[0]}, "
                            f"failing {sorted(theirs[1])}\n{end}")
    done = subprocess.run(["./scripts/prepare-ai-review.sh"], cwd=rust.root / "target", env=rust.suites_env(),
                          capture_output=True, stdin=subprocess.DEVNULL, timeout=120, umask=0o022)
    if done.returncode == 0 or b"Usage" not in done.stdout + done.stderr:
        problems.append(f"prepare-ai-review.sh: exit {done.returncode}, no usage")
    changed = [line for line in rust.git("status", "--porcelain").decode().splitlines()
               if "__pycache__" not in line and not line.endswith(".pyc")]
    if changed:
        problems.append(f"Git sees changes: {changed[:10]}")
    return problems, notes


def stand_ins(folder: Path):
    """The `gh` and `python3` of the retention scenarios."""
    folder.mkdir(parents=True, exist_ok=True)
    real = folder.resolve()
    for root in ("/tmp", "/var/tmp", "/dev/shm", tempfile.gettempdir()):
        if real.is_relative_to(Path(root).resolve()):
            raise SystemExit(f"{real} is in a temporary folder: give --rust-target outside it")
    if sys.version_info < (3, 11):
        raise SystemExit("the retention scenarios need Python 3.11 or later")
    folder.chmod(0o755)
    (folder / "gh").write_text(GH)
    (folder / "gh").chmod(0o755)
    (folder / "python3").unlink(missing_ok=True)
    (folder / "python3").symlink_to(os.path.realpath(sys.executable))
    return real


def version_key(name):
    return tuple(int(part) for part in name.split("."))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--releases", type=Path, required=True)
    parser.add_argument("--only", action="append", default=[], metavar="TEXT",
                        help="run only the scenarios whose name starts with TEXT; repeatable")
    parser.add_argument("--jobs", type=int, default=3)
    parser.add_argument("--work", type=Path, help="scratch folder; a differing scenario is kept in it")
    parser.add_argument("--rust-target", type=Path, default=RUST / "target/debug")
    parser.add_argument("--program", type=Path, help="compare this shipped Rust program")
    parser.add_argument("--list", action="store_true")
    args = parser.parse_args(argv)

    releases = args.releases.resolve()
    versions = sorted((p.name for p in releases.iterdir() if (p / "SHA256SUMS").is_file()), key=version_key)
    if not versions:
        parser.error(f"{releases} holds no release")
    chosen = [(name, steps) for name, steps in scenarios(versions, releases)
              if not args.only or any(name.startswith(text) for text in args.only)]
    if args.list:
        print("\n".join(name for name, _ in chosen))
        return 0

    oracle = subprocess.run([sys.executable, str(RUST / "parity/oracle.py"), "ensure", "--component", "manager"],
                            check=True, capture_output=True, text=True, timeout=600).stdout.split()[-1]
    if args.program:
        shipped = [str(args.program.resolve())]
        if not os.access(shipped[0], os.X_OK):
            parser.error(f"{shipped[0]} is not a program")
    else:
        rust = args.rust_target.resolve() / "workflow-manager-parity-cli"
        if not rust.is_file():
            parser.error(f"{rust} is not built: cargo build -p workflow-manager --bins")
        shipped = [str(rust), "--pins", str(PINS), "--manager-version", VERSION]
    programs = ([sys.executable, "-s", "-S", "-B", str(COMPONENT / "adapters/manager_cli.py"), oracle], shipped)

    tools = stand_ins(args.rust_target.resolve() / "compare-releases-tools")
    work = (args.work or Path(tempfile.mkdtemp(prefix="compare-releases-"))).resolve()
    work.mkdir(parents=True, exist_ok=True)
    different, broken, total, short = [], [], 0, 0
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        running = {pool.submit(play, name, steps, programs, releases, work, tools): name
                   for name, steps in chosen}
        for future in concurrent.futures.as_completed(running):
            try:
                name, count, found, notes = future.result()
            except Exception as error:  # one scenario must not end the others
                broken.append(running[future])
                print(f"BROKEN {running[future]}: {type(error).__name__}: {error}", flush=True)
                continue
            total += count
            short += len(notes)
            for note in notes:
                print(f"NOTE {name}: {note}", flush=True)
            if found:
                different.append(name)
                print(f"DIFFERENT {name}: {found}", flush=True)
    print(f"{len(versions)} releases, {len(chosen)} scenarios, {total} steps: "
          f"{len(different)} different, {len(broken)} broken")
    if short:
        print(f"{short} frozen suite results fall short of the manifest in both repositories alike")
    for name in sorted(different):
        print(f"  different: {name}")
    if different:
        print(f"the differing repositories are under {work}")
    return 2 if broken else 1 if different else 0


if __name__ == "__main__":
    sys.exit(main())
