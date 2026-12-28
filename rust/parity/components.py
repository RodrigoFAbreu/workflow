#!/usr/bin/env python3
"""The parity components: the Workflow and every folder of rust/parity/components/.

    components.py matrix          the parity job's shard matrix, as JSON
    components.py parallel        how many shards run at once
    components.py binaries [--component NAME]
                                  the {RUST_TARGET}/ binaries the cases run, each built by a
                                  crate its component declares
    components.py test            run the test_*.py of the component folders

A component is self-contained: nothing shared names one, so adding or changing a
component leaves the others' fingerprints and selection alone (README.md, "Components").
"""
import argparse
import json
import os
import re
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path
from statistics import median

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
#: This directory, relative to the repository root.
HARNESS = "rust/parity"
FOLDER = "components"
#: The CI files that decide what every live run does (D-024): a change selects every case.
CI_INPUTS = (
    ".github/workflows/rust.yml",  # the Python version, the runner and the shard commands
    ".github/workflows/ci.yml",    # when and how rust.yml runs
    "rust/ci/affected_crates.py",  # whether the parity jobs run
)
WORKFLOW = "workflow"
NAME = re.compile(r"[a-z][a-z0-9-]*")
CRATE = re.compile(r"[A-Za-z][A-Za-z0-9_-]*")
MAX_SHARDS = 16
#: The most jobs that one CI run may have running at once. After the port: 8 again.
MAX_CI_JOBS = 16
#: The other jobs that can run beside the shards: four of `tests`, `freeze-guard`, and
#: `checks` and `python-checks` of rust.yml. tools/release/release_test.py counts them.
OTHER_CI_JOBS = 7
#: The shards that run at once, however many more jobs there may be.
MAX_PARALLEL_SHARDS = 8
SPEC = "component.json"
REQUIRED_FILES = (SPEC, "oracle.json", "recording-env.json")
#: What the Workflow, whose component folder is rust/parity/ itself, owns there.
WORKFLOW_DIRS = ("cases", "adapters", "defects", "fixtures", "tools")
WORKFLOW_FILES = ("oracle.json", "recording-env.json", "shard-costs.json")


@dataclass(frozen=True)
class Component:
    name: str
    root: Path
    shards: int
    crates: tuple[str, ...]

    @property
    def is_workflow(self):
        return self.name == WORKFLOW

    @property
    def rel(self):
        """The component's folder, relative to the repository root."""
        return HARNESS if self.is_workflow else f"{HARNESS}/{FOLDER}/{self.name}"

    @property
    def cases(self):
        return self.root / "cases"

    @property
    def adapters(self):
        return self.root / "adapters"

    @property
    def defects(self):
        return self.root / "defects"

    @property
    def pin(self):
        return self.root / "oracle.json"

    @property
    def manifest(self):
        return self.root / "recording-env.json"

    @property
    def costs(self):
        return self.root / "shard-costs.json"

    def shard_id(self, index):
        """How a shard is named in artifacts and files: `1`, or `<name>-1`."""
        return str(index) if self.is_workflow else f"{self.name}-{index}"

    def job(self, index):
        return f"parity ({self.label(index)})"

    def label(self, index):
        return str(index) if self.is_workflow else f"{self.name} {index}"

    def artifact(self, index):
        return f"parity-report-{self.shard_id(index)}"

    @property
    def indexes(self):
        return range(1, self.shards + 1)


def require(condition, message):
    if not condition:
        raise ValueError(message)


def workflow(harness=HERE):
    # Ten: a full live run of one shard takes about twenty minutes.
    return Component(WORKFLOW, Path(harness), 10, ("workflow-core", "workflow", "workflow-pyast"))


def load(name, harness=HERE):
    """Read and validate components/<name>/."""
    from recordings import read_json

    require(isinstance(name, str) and NAME.fullmatch(name) is not None and name != WORKFLOW,
            f"{FOLDER}/{name}: a component name matches {NAME.pattern} and is not {WORKFLOW!r}")
    root = Path(harness) / FOLDER / name
    require(root.is_dir() and not root.is_symlink(), f"{root}: not a component folder")
    for required in REQUIRED_FILES:
        path = root / required
        require(path.is_file() and not path.is_symlink(), f"{path}: missing component file")
    cases = root / "cases"
    require(cases.is_dir() and not cases.is_symlink(), f"{cases}: missing cases directory")
    spec = read_json(root / SPEC)
    require(isinstance(spec, dict) and spec.keys() == {"shards", "crates"},
            f"{root / SPEC}: expected exactly the keys shards and crates")
    shards, crates = spec["shards"], spec["crates"]
    require(type(shards) is int and 1 <= shards <= MAX_SHARDS,
            f"{root / SPEC}: shards must be an integer from 1 to {MAX_SHARDS}")
    require(isinstance(crates, list) and crates and all(isinstance(c, str) and CRATE.fullmatch(c) for c in crates)
            and len(set(crates)) == len(crates), f"{root / SPEC}: crates must be a list of distinct crate names")
    return Component(name, root, shards, tuple(crates))


def discover(harness=HERE):
    """{name: Component}, the Workflow first and the others in name order."""
    found = {WORKFLOW: workflow(harness)}
    folder = Path(harness) / FOLDER
    if folder.is_symlink() or folder.exists():
        require(folder.is_dir() and not folder.is_symlink(), f"{folder}: expected a directory")
        for entry in sorted(folder.iterdir()):
            found[entry.name] = load(entry.name, harness)
    return found


def get(name, harness=HERE):
    return workflow(harness) if name == WORKFLOW else load(name, harness)


def owner(directory):
    """The component whose cases directory holds (or is) a resolved path. A directory outside
    components/, such as a self-test's temporary one, belongs to the Workflow."""
    try:
        parts = Path(directory).relative_to(HERE / FOLDER).parts
    except ValueError:
        return workflow(HERE)
    require(len(parts) >= 2 and parts[1] == "cases", f"{directory}: not in a component's cases directory")
    return load(parts[0], HERE)


# ---------------------------------------------------------------- changed paths

def _git(repo, *args):
    proc = subprocess.run(["git", "-C", str(repo), *args], stdin=subprocess.DEVNULL, capture_output=True)
    if proc.returncode:
        raise ValueError(f"git {args[0]} failed: {proc.stderr.decode('utf-8', 'replace').strip()}")
    return proc.stdout.decode("utf-8", "surrogateescape")


def known_at(repo, revisions, harness=HARNESS + "/"):
    """The names under components/ that hold a component.json at one of `revisions`."""
    folder, names = f"{harness}{FOLDER}/", set()
    for revision in revisions:
        for path in _git(repo, "ls-tree", "-z", "--name-only", revision, "--", folder).split("\0"):
            name = path[len(folder):]
            if (NAME.fullmatch(name) and name != WORKFLOW
                    and _git(repo, "ls-tree", "-z", "--name-only", revision, "--", f"{path}/{SPEC}")):
                names.add(name)
    return names


def path_owner(path, known, harness=HARNESS + "/"):
    """The name of the component that owns a repository path; None for a shared or stray one."""
    if not path.startswith(harness):
        return None
    first, _, inside = path[len(harness):].partition("/")
    if first == FOLDER:
        name, _, rest = inside.partition("/")
        return name if rest and name in known else None
    if first in (WORKFLOW_DIRS if inside else WORKFLOW_FILES):
        return WORKFLOW
    return None


# ------------------------------------------------------------------- the matrix

def shard_time(component):
    """The estimated milliseconds of one shard, as parity.py divides the cases; 0 without measured times."""
    if not component.costs.is_file():
        return 0
    costs = json.loads(component.costs.read_text("utf-8"))
    usual = median(costs.values())
    return sum(costs.get(path.parent.name, usual) for path in component.cases.glob("*/case.json")) / component.shards


def matrix(found):
    """One entry per shard job; `label` completes the job name and `id` the artifact name.

    GitHub starts the jobs in this order, and not all at once. The component with the longest shards
    is first, so that no long shard starts last."""
    return {"include": [
        {"component": c.name, "shard": i, "shards": c.shards, "label": c.label(i), "id": c.shard_id(i)}
        for c in sorted(found.values(), key=shard_time, reverse=True) for i in c.indexes]}


def parallel(jobs=MAX_CI_JOBS):
    """rust.yml's `max-parallel`: at least one shard, whatever is left of `jobs`."""
    return max(1, min(MAX_PARALLEL_SHARDS, jobs - OTHER_CI_JOBS))


# -------------------------------------------------------------------- binaries

def crate_binaries(repo):
    """{binary: the workspace crates that build it}."""
    out = subprocess.run(["cargo", "metadata", "--format-version", "1", "--no-deps",
                          "--manifest-path", str(Path(repo) / "rust/Cargo.toml")],
                         cwd=Path(repo) / "rust", capture_output=True, text=True, check=True).stdout
    built = {}
    for package in json.loads(out)["packages"]:
        for target in package["targets"]:
            if "bin" in target["kind"]:
                built.setdefault(target["name"], set()).add(package["name"])
    return built


def binaries(component, built):
    """The binaries a component's cases run; each must come from a crate it declares."""
    import parity

    try:
        names = parity.referenced_binaries(parity.discover(str(component.cases)))
    except parity.HarnessError as exc:
        raise ValueError(str(exc)) from exc
    require(names or not component.is_workflow, f"no case under {component.cases} runs a {{RUST_TARGET}}/ binary")
    for name in names:
        require(built.get(name) and built[name] <= set(component.crates),
                f"{component.name}: no crate it declares builds the binary {name} "
                f"(built by {sorted(built.get(name, ()))})")
    return names


def run_tests(found):
    """Run each component folder's own test_*.py; the harness modules are importable."""
    status = 0
    env = dict(os.environ, PYTHONPATH=os.pathsep.join(
        [str(HERE), *filter(None, [os.environ.get("PYTHONPATH")])]))
    for component in found.values():
        if not component.is_workflow and any(component.root.glob("test_*.py")):
            print(f"component tests: {component.name}", flush=True)
            status |= subprocess.run([sys.executable, "-m", "unittest", "discover", "-s", str(component.root),
                                      "-p", "test_*.py"], env=env).returncode
    return int(bool(status))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("matrix")
    sub.add_parser("parallel")
    sub.add_parser("binaries").add_argument("--component")
    sub.add_parser("test")
    args = parser.parse_args(argv)
    try:
        found = discover()
        if args.command == "matrix":
            print(json.dumps(matrix(found), separators=(",", ":")))
        elif args.command == "parallel":
            print(parallel())
        elif args.command == "binaries":
            built = crate_binaries(REPO)
            chosen = found.values() if args.component is None else [get(args.component)]
            for name in sorted({name for component in chosen for name in binaries(component, built)}):
                print(name)
        else:
            return run_tests(found)
    except (OSError, ValueError, KeyError, subprocess.SubprocessError) as exc:
        print(f"ERROR: parity components: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    # Run the importable module, so that every harness module shares one Component class.
    import components

    sys.exit(components.main())
