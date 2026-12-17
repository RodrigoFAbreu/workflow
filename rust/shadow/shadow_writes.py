"""S2a's synthetic write probes, using S1's history selection and ledger."""
from collections import Counter
from dataclasses import dataclass
import json
import os
from pathlib import Path
import re
import shutil
import stat
import tempfile

import oracle
import parity

PYTHON_CLI = r"""
import os, runpy, sys, traceback

script, prog = sys.argv[1:3]
sys.path.insert(0, os.path.dirname(script))
sys.argv = [prog, *sys.argv[3:]]

def print_exception(exc, stream):
    stream.write("Traceback (most recent call last):\n" + traceback.format_exception_only(exc)[-1])

# The protocol handles unexpected exceptions inside its own entry point.
def print_exc(limit=None, file=None, chain=True):
    print_exception(sys.exception(), file or sys.stderr)

traceback.print_exc = print_exc
try:
    if prog == script:
        runpy.run_path(script, run_name="__main__")
    else:
        import workflow_state
        sys.exit(workflow_state._plan_review_publication_status_cli())
except Exception as exc:
    print_exception(exc, sys.stderr)
    sys.exit(1)
"""

ACCEPTANCE_PHASES = {"AWAITING_FUNCTIONAL_REVIEW", "AWAITING_USER_ACCEPTANCE"}


@dataclass(frozen=True)
class Probe:
    front_end: str
    item: str
    argv: tuple

    @property
    def op(self):
        return self.argv[0]


def plan(state_items, items):
    for item in items:
        entry = state_items[item]
        if not isinstance(entry, dict):
            continue
        phase = entry.get("phase")
        if phase in ACCEPTANCE_PHASES:
            yield Probe("state", item, ("--satisfy-acceptance", item))
        if phase == "MILESTONE_COMPLETE":
            yield Probe("state", item, ("--write-findings-record", item))
            yield Probe("state", item, ("--commit-gate-policy-floor", item))


def add_parser(sub):
    p = sub.add_parser("run-writes", help="replay S2a synthetic writes against historical states")
    p.add_argument("--target", required=True)
    p.add_argument("--rust", required=True, help="workflow binary from cargo build --locked --bin workflow")
    p.add_argument("--build-commit", required=True, help="commit used to build the workflow binary")
    p.add_argument("--scratch", required=True)
    p.add_argument("--state-dir")
    p.add_argument("--last", type=parity.positive_int, required=True)
    p.add_argument("--items", choices=("changed", "all"), default="changed")
    p.add_argument("--ledger")
    p.add_argument("--python")
    p.add_argument("--clock")
    p.set_defaults(range=None, branches=None, live=False)


def frozen_scripts():
    # The shadow run is offline. Hand the verified local tree to the same
    # oracle entry point used by the parity harness, without initiating a fetch.
    if oracle.python_tree_mode() != "oracle":
        raise ValueError("run-writes requires the frozen Python oracle")
    if os.getenv(oracle.SCRIPTS_ENV):
        return oracle.frozen_scripts().resolve()
    pin = oracle.load_pin()
    scripts = oracle.cache_root() / pin.assets[pin.archive] / "scripts"
    if not scripts.is_dir():
        raise ValueError(f"set {oracle.SCRIPTS_ENV} to the locally provisioned frozen scripts directory")
    os.environ[oracle.SCRIPTS_ENV] = str(scripts.resolve())
    try:
        return oracle.frozen_scripts().resolve()
    finally:
        del os.environ[oracle.SCRIPTS_ENV]


def cmd_run_writes(shadow, args):
    scratch, target = Path(args.scratch).resolve(), Path(args.target).resolve()
    shadow.check_scratch(target, scratch)
    sandbox, git = shutil.which("bwrap"), shutil.which("git")
    if not sandbox or not git:
        raise ValueError("run-writes requires bubblewrap and git")
    rust = Path(args.rust).resolve()
    if not rust.is_file() or not os.access(rust, os.X_OK):
        raise ValueError(f"{rust}: expected an executable workflow binary")
    source = shadow.HERE.parents[1]
    commit = shadow._git_read(source, "rev-parse", "--verify", args.build_commit + "^{commit}").stdout.decode().strip()
    constants = shadow._git_read(source, "show", f"{commit}:{shadow.RUST_CONSTANTS}").stdout.decode()
    release = re.search(r'^pub const WORKFLOW_RELEASE: &str = "([^"]+)";', constants, re.M).group(1)
    build = {"commit": commit, "rust_release": release}
    scripts = frozen_scripts()
    scratch.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="write-pair-", dir=scratch) as root:
        runner = WriteReplay(shadow, target, Path(root), scripts, rust, sandbox, git, build)
        return shadow.cmd_run(args, writes=runner)


def snapshot(shadow, clone):
    files, _ = parity.snapshot(clone)
    for path, entry in files.items():
        entry["mode"] = stat.S_IMODE((clone / path).lstat().st_mode)
    head = shadow._git_read(clone, "rev-parse", "HEAD").stdout.strip()
    index = shadow._git_read(clone, "ls-files", "--stage", "-z").stdout
    return files, (head, index)


def tree_digest(shadow, files, git):
    entries = [(p, {k: v for k, v in e.items() if k != "data"}) for p, e in sorted(files.items())]
    return shadow.sha256(json.dumps([entries, [shadow.sha256(b) for b in git]], sort_keys=True))


def compare(py, rs):
    differences = parity.compare(py, rs, "python", "rust")
    for path in sorted(py["files"].keys() & rs["files"].keys()):
        a, b = py["files"][path], rs["files"][path]
        if a["mode"] != b["mode"]:
            differences.append(f"files: {path} mode {a['mode']:o} vs {b['mode']:o}")
    for i, label in enumerate(("HEAD", "index")):
        if py["git"][i] != rs["git"][i]:
            differences.append(f"git: {label} differs")
    return differences


def classify(shadow, py, rs, uses):
    failures = [f"{side}: {why}" for side, res in (("python", py), ("rust", rs))
                if (why := shadow.abnormal(res, side))]
    if not failures and not compare(py, rs):
        return "identical", {}, None, "pass"
    normalized, counts = [], Counter()
    for res in (py, rs):
        case = shadow._Case(uses)
        result, tally = parity.normalize(case, res, res["root"])
        normalized.append(result)
        counts.update({k: n for k, n in parity.tally(case, tally).items() if n})
    mismatches = failures + compare(*normalized)
    if not mismatches:
        return "identical-after-normalizers", counts, None, "normalizer:" + "+".join(sorted(counts))
    return "DIFF", counts, "\n".join(mismatches)[:4000], "port-error"


class WriteReplay:
    def __init__(self, shadow, target, root, scripts, rust, sandbox, git, build):
        self.shadow, self.root, self.scripts, self.rust = shadow, root, scripts, rust
        self.sandbox, self.build = sandbox, build
        self.python_clone = shadow.make_clone(target, root, "python")
        self.rust_clone = shadow.make_clone(target, root, "rust")
        self.work = root / "repo"
        self.work.mkdir()
        self.home, self.tmp = root / "home", root / "tmp"
        self.bin = root / "bin"
        self.bin.mkdir()
        (self.bin / "git").symlink_to(Path(git).resolve())
        self.binary_digest = oracle.file_digest(rust)
        self.release = oracle.load_pin().tag.removeprefix("v")
        self.empty_states = []

    def run_side(self, cmd, clone, stamp):
        # Both processes see the same absolute repo path. Only their own
        # checkout, HOME and TMPDIR are writable. Git transport is local only.
        wrapped = [self.sandbox, "--die-with-parent", "--ro-bind", "/", "/", "--dev", "/dev",
                   "--proc", "/proc", "--bind", str(clone), str(self.work),
                   "--bind", str(self.home), str(self.home), "--bind", str(self.tmp), str(self.tmp),
                   "--chdir", str(self.work), "--", *cmd]
        env = {"PATH": str(self.bin), "GIT_ALLOW_PROTOCOL": "file",
               "GIT_AUTHOR_NAME": "Shadow Replay", "GIT_AUTHOR_EMAIL": "shadow@example.invalid",
               "GIT_COMMITTER_NAME": "Shadow Replay", "GIT_COMMITTER_EMAIL": "shadow@example.invalid",
               "GIT_AUTHOR_DATE": stamp, "GIT_COMMITTER_DATE": stamp}
        return self.shadow.run_one(wrapped, clone, self.home, self.tmp, extra_env=env)

    def replay(self, meta, state, items, python, ledger, diffs):
        shadow = self.shadow
        commit = meta["commit"]
        entries = shadow.work_items(state)
        probes = list(plan(entries, items))
        if not probes:
            self.empty_states.append(commit)
        stamp = shadow._git_read(self.python_clone, "show", "-s", "--format=%cI", commit).stdout.decode().strip()
        done = []
        for probe in probes:
            before = None
            results = []
            for side, clone in (("python", self.python_clone), ("rust", self.rust_clone)):
                shadow.checkout(clone, self.root, commit, force=True)
                initial = snapshot(shadow, clone)
                if before is not None and before != initial:
                    raise shadow.ShadowError(f"{commit}: scratch trees differ before {probe.op}")
                before = initial
                script_name = shadow.PROTOCOL_SCRIPT if probe.front_end == "protocol" else shadow.STATE_SCRIPT
                script = self.scripts / Path(script_name).name
                prog = "workflow state" if probe.front_end == "state" else str(script)
                cmd = ([python, "-B", "-c", PYTHON_CLI, str(script), prog, *probe.argv] if side == "python"
                       else [str(self.rust), probe.front_end, *probe.argv])
                res = self.run_side(cmd, clone, stamp)
                files, git = snapshot(shadow, clone)
                res.update(files=files, git=git, deleted=sorted(initial[0].keys() - files.keys()),
                           repo=str(self.work), root=str(self.tmp))
                results.append(res)

            py, rs = results
            cls, used, detail, classification = classify(shadow, py, rs, shadow.NORMALIZER_USES[probe.front_end])
            rec = shadow.make_record(meta, probe.front_end, probe.op, probe.argv, probe.item,
                                     entries[probe.item].get("phase"), py, rs, cls, used, detail)
            rec["write"] = {
                "classification": classification,
                "oracle_release": self.release,
                "rust_binary_sha256": self.binary_digest,
                "inputs": [],
                "tree_before": tree_digest(shadow, *before),
                "tree_after": {side: tree_digest(shadow, res["files"], res["git"])
                               for side, res in zip(("python", "rust"), results)},
            }
            done.append(shadow.append_record(ledger, diffs, rec, py, rs))
        return done

    def summary(self, records, requested):
        return {
            "states_checked": requested,
            "states_without_write_probes": self.empty_states,
            "write_classifications": dict(Counter(r["write"]["classification"] for r in records)),
            "exit_pairs": dict(Counter(f"{r['exit']['python']}/{r['exit']['rust']}" for r in records)),
        }
