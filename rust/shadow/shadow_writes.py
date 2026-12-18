"""S2a's synthetic write probes, using S1's history selection and ledger."""
import base64
from collections import Counter
from dataclasses import dataclass
from functools import lru_cache
import datetime
import hashlib
import json
import os
from pathlib import Path
import pwd
import re
import shutil
import stat
import tempfile
import time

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

BACKLOG_PLAN = r"""
import base64, json, sys
from pathlib import Path
sys.path.insert(0, sys.argv[1])
import workflow_backlog as b
root = Path.cwd()
try:
    decl = b.load_declaration(root)
    if not decl or not (root / decl["file"]).is_file():
        print(json.dumps({"present": False}))
    else:
        page = root / decl["roadmap"]
        result = {"present": True, "next": None, "refusal": None,
                  "roadmap": decl["roadmap"],
                  "page": base64.b64encode(page.read_bytes() if page.is_file() else b"").decode()}
        try:
            _, data, _ = b._read_backlog(root, decl)
            try:
                result["next"] = b.select_next(data)["item"]["id"]
            except b.BacklogError:
                pass
            result["refusal"] = next((i["id"] for i in sorted(data["items"], key=lambda i: i["id"]) if i["status"] == "idea"), None)
        except b.BacklogError:
            pass
        print(json.dumps(result))
except b.BacklogError:
    print(json.dumps({"present": False}))
"""

STAGE_INPUT = """
import os, pathlib, sys
pathlib.Path(sys.argv[1]).write_bytes(sys.stdin.buffer.read())
os.execv(sys.argv[2], sys.argv[2:])
"""

# Build the minimum manifest and, for two-stage plan review, its matching
# archive. Keep historical stage ledgers and binding records as committed.
PREP_VERDICT = r"""
import base64, gzip, io, json, sys, tarfile
from pathlib import Path

sys.path.insert(0, sys.argv[1])
import workflow_fingerprint as fp
import workflow_state as ws

item, stage, two_stage, head = sys.argv[2:]
root = Path.cwd()
entry = json.loads((root / ws.DEFAULT_STATE_PATH).read_bytes())["work_items"][item]
base = entry["base_commit"]
stages = entry.get(stage + "_review_stages") or {}
rcid = stages.get("review_content_id")
bound = (entry.get("plan_review_binding") or {}).get("bound") or {}
if stage == "plan":
    rcid = rcid or bound.get("review_content_id")
if not rcid and two_stage == "True":
    if stage == "plan":
        rcid = fp.compute_review_content_id_plan_stage_for_work_item(root, item)[0]
    else:
        rcid = ws.approval_review_content_id(
            root, stage=stage, base_commit=base, head="HEAD", work_item_type=entry["work_item_type"],
            work_item_id=item, artifacts_path=fp.artifacts_path_for_work_item(item))
bundle = fp.resolve_bundle_dir(root, item, stage=stage)
manifest = bundle / "MANIFEST.md"
files = {}
if manifest.is_file():
    fields = fp.read_plan_stage_manifest_fields(manifest)
    bundle_id = fields.get("bundle_id")
    rcid = rcid or fields.get("review_content_id")
else:
    text = (f"# Bundle Manifest\n\nstage: {stage}\n"
            f"work_item_id: {item}\nwork_item_type: {entry.get('work_item_type')}\n"
            f"base_commit: {base}\ngeneration_head: {head}\n")
    if rcid:
        text += f"review_content_id: {rcid}\n"
    if stage == "plan":
        text += f"plan_revision: {entry.get('plan_revision')}\n"
    bundle_id, _ = fp.compute_bundle_id(bundle, manifest_content_override=text.encode())
    files[manifest.as_posix()] = (text + f"bundle_id: {bundle_id}\n").encode()

archive = bundle.parent / "review-bundle.tar.gz"
if stage == "plan" and two_stage == "True" and not archive.exists():
    buffer = io.BytesIO()
    paths = {p for p in bundle.rglob("*") if p.is_file()} | {manifest}
    with tarfile.open(fileobj=buffer, mode="w") as tar:
        for path in sorted(paths):
            data = files.get(path.as_posix())
            if data is None:
                data = path.read_bytes()
            info = tarfile.TarInfo((Path("current") / path.relative_to(bundle)).as_posix())
            info.size = len(data)
            info.mode = path.stat().st_mode & 0o777 if path.is_file() else 0o644
            tar.addfile(info, io.BytesIO(data))
    files[archive.as_posix()] = gzip.compress(buffer.getvalue(), mtime=0)

fields = ["# Review Decision", "", "Status: APPROVE", f"Work item: {item}",
          f"Reviewed base commit: {base}", f"Reviewed bundle ID: {bundle_id}"]
if two_stage == "True":
    fields.extend((f"Reviewer role: MANUAL_EXTERNAL_{stage.upper()}_REVIEW",
                   f"{fp.FEEDBACK_REVIEW_CONTENT_ID_LABEL} {rcid}"))
fields.extend(("", "## Blocking findings", "", "None.", ""))
print(json.dumps({"payload": "\n".join(fields),
                  "files": {p: base64.b64encode(data).decode() for p, data in files.items()}}))
"""

VERDICT_ROWS = {
    ("AWAITING_EXTERNAL_PLAN_REVIEW", "1"): ("plan", False),
    ("AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW", "2.1"): ("plan", True),
    ("AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW", "2.2"): ("plan", True),
    ("AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW", "1"): ("implementation", False),
    ("AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW", "2.1"): ("implementation", False),
    ("AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW", "2.2"): ("implementation", True),
}
SHA = re.compile(r"[0-9a-f]{40}")
ORIGIN = re.compile(r"(?:https://github\.com/|git@github\.com:|ssh://git@github\.com/)"
                    r"([A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+?)(?:\.git)?/?")
INPUT_ARG = "$TMPDIR/shadow-input"

ACCEPTANCE_PHASES = {"AWAITING_FUNCTIONAL_REVIEW", "AWAITING_USER_ACCEPTANCE"}


@dataclass(frozen=True)
class Probe:
    front_end: str
    item: str
    argv: tuple
    payload: str | None = None
    verdict: tuple | None = None
    stale_roadmap: tuple | None = None

    @property
    def op(self):
        return self.argv[0]


def digest(data):
    return hashlib.sha256(data).hexdigest()


def external(item, kind, seed, *, payload=None, verdict=None):
    argv = ("record-external-result", "--work-item", item, "--kind", kind, "--input", INPUT_ARG,
            "--run-ref", f"shadow-s2a-{seed}")
    return Probe("protocol", item, argv, payload, verdict)


def plan(state_items, items, commit, stamp, repository):
    for item in items:
        entry = state_items[item]
        if not isinstance(entry, dict):
            continue
        phase, version = entry.get("phase"), entry.get("governing_workflow_version")
        if phase in ACCEPTANCE_PHASES:
            yield Probe("state", item, ("--satisfy-acceptance", item))
        if phase == "MILESTONE_COMPLETE":
            yield Probe("state", item, ("--write-findings-record", item))
            yield Probe("state", item, ("--commit-gate-policy-floor", item))

        seed = digest(json.dumps([commit, item, entry], sort_keys=True).encode())[:16]
        row = VERDICT_ROWS.get((phase, version))
        if row:
            stage, two_stage = row
            yield external(item, f"{stage}_review_verdict", seed, verdict=(stage, two_stage))

        # Evidence has no phase guard. Use items with an implementation anchor,
        # where a report is plausible even if the historical tip has moved on.
        approval = entry.get("technical_approval")
        approved_head = approval.get("reviewed_content_commit") if isinstance(approval, dict) else None
        anchor = approved_head or entry.get("reviewed_implementation_head")
        if version not in ("1", "2.1", "2.2") or not isinstance(anchor, str) or not SHA.fullmatch(anchor):
            continue
        functional = {"flow_id": f"shadow-s2a-{seed}", "status": "passed", "head": anchor, "ran_at": stamp,
                      "summary": {"synthetic": True}, "log_digest": digest(seed.encode()),
                      "run_ref": f"shadow-s2a-{seed}", "reporter": "shadow-s2a"}
        yield external(item, "functional_evidence", seed, payload=json.dumps(functional, sort_keys=True) + "\n")
        if repository:
            # Offline synthetic response to the fixed query, with no associated PR.
            raw = "[]"
            forge = {"source": "github", "query": "pr-list-v1", "repository": repository, "queried_commit": anchor,
                     "fetched_at": stamp, "fetched_by": {"name": "shadow-s2a", "version": "1"},
                     "raw": raw, "raw_sha256": digest(raw.encode())}
            yield external(item, "pr_review_result", seed, payload=json.dumps({"forge": forge}, sort_keys=True) + "\n")


def backlog_probes(selected):
    if not selected["present"]:
        return []
    probes = [Probe("backlog", "", (op,)) for op in ("status", "next", "check")]
    for item in (selected["next"], selected["refusal"]):
        if item:
            probes.append(Probe("backlog", item, ("preflight-accept", item)))
            for suffix in ((), ("--release", "1.0.0")):
                probes.append(Probe("backlog", item, ("accept", item, *suffix)))
    for suffix in ((), ("--replace",)):
        probes.append(Probe("backlog", "", ("generate", *suffix)))
    if "roadmap" in selected:
        stale = base64.b64decode(selected["page"]) + b"\n<!-- shadow stale roadmap -->\n"
        probes.append(Probe("backlog", "", ("generate", "--replace"),
                            stale_roadmap=(selected["roadmap"], stale)))
    return probes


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
    p.add_argument("--reference-python", help="CPython 3.14 for checking interpreter-dependent differences")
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


def cmd_run_writes(shadow, args, replay_class=None):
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
    match = shadow.rust_release_match(constants)
    if match is None:
        raise ValueError(f"{shadow.RUST_CONSTANTS}: no WORKFLOW_RELEASE at {commit}")
    release = match.group(1)
    build = {"commit": commit, "rust_release": release}
    scripts = frozen_scripts()
    python = shutil.which(args.python or "python3")
    if python is None:
        raise ValueError("the requested Python interpreter was not found")
    args.python = os.path.abspath(python)
    reference = shutil.which(args.reference_python or "python3.14")
    if args.reference_python and (not reference or
            shadow.cpython_key(shadow.cpython_version(reference)) != shadow.REFERENCE_CPYTHON):
        raise ValueError("--reference-python must name CPython 3.14")
    reference = os.path.abspath(reference) if reference else None
    scratch.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="write-pair-", dir=scratch) as root:
        runner = (replay_class or WriteReplay)(shadow, target, Path(root), scripts, rust, sandbox, git, build,
                                               reference, args.python)
        check = runner.run_side([git, "rev-parse", "--git-dir"], runner.python_clone, parity.FIXED_DATE)
        if check["failure"] or check["exit_code"] != 0 or check["stdout"] != b".git\n":
            raise shadow.ShadowError("could not enter the scratch checkout with bubblewrap: "
                                     + (check["stderr"].decode("utf-8", "replace").strip()
                                        or check["failure"] or "unexpected checkout"))
        return shadow.cmd_run(args, writes=runner)


def snapshot(shadow, clone):
    files, _ = parity.snapshot(clone)
    for path, entry in files.items():
        entry["mode"] = stat.S_IMODE((clone / path).lstat().st_mode)
    head = shadow._git_read(clone, "rev-parse", "HEAD", scratch_clone=True).stdout.strip()
    index = shadow._git_read(clone, "ls-files", "--stage", "-z", scratch_clone=True).stdout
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
    if failures:
        return "DIFF", {}, "\n".join(failures), "port-error"
    if not compare(py, rs):
        return "identical", {}, None, "pass"
    normalized, counts = [], Counter()
    case = shadow._Case(clock_uses(py, rs, uses))
    for res in (py, rs):
        result, tally = parity.normalize(case, res, res["root"])
        normalize_basis(shadow, res, result)
        normalize_floor(shadow, res, result)
        normalized.append(result)
        counts.update({k: n for k, n in parity.tally(case, tally).items() if n})
    mismatches = compare(*normalized)
    if not mismatches:
        return "identical-after-normalizers", counts, None, "normalizer:" + "+".join(sorted(counts))
    return "DIFF", counts, "\n".join(mismatches)[:4000], "port-error"


def normalizer_uses(shadow, probe):
    # These are the clock fields written by the selected operation, not
    # wildcards across historical records. Location syntax comes from parity.
    field = f"file:{shadow.STATE_PATH}:$.work_items.{probe.item}"
    uses = []
    if probe.op == "--satisfy-acceptance":
        uses.extend((f"{field}.acceptance_satisfaction.evaluated_at",
                     f"{field}.last_transition", "stdout:$.record.evaluated_at"))
    elif probe.op == "--commit-gate-policy-floor":
        uses.append(f"file:{shadow.STATE_PATH}:$.gate_policy_floor.recorded_at")
    elif probe.front_end == "protocol":
        kind = probe.argv[4]
        if kind == "functional_evidence":
            flow = probe.argv[-1]
            uses.append(f"{field}.gate_evidence.functional.{flow}.recorded_at")
        elif kind == "pr_review_result":
            uses.append(f"{field}.gate_evidence.pr_reported.observed_at")
        elif probe.verdict and probe.verdict[1]:
            stage = probe.verdict[0]
            role = f"MANUAL_EXTERNAL_{stage.upper()}_REVIEW"
            uses.extend((f"{field}.last_transition", f"{field}.{stage}_review_stages.{role}.completed_at",
                         f"file:.ai-review/{probe.item}/review-baselines/{role}/BASELINE.json:$.recorded_at"))
    return [parity.parse_use("s2a", {"name": "utc-now", "where": where}) for where in uses]


def clock_value(result, use):
    started, ended = result["clock"]
    target = use["target"]
    data = result["files"].get(use["file"], {}).get("data") if target == "file" else result[target]
    try:
        value = json.loads(data)
        for key in use["mode"][2:].split("."):
            value = value[key]
        if isinstance(value, str) and value.endswith("Z"):
            stamp = datetime.datetime.fromisoformat(value).timestamp()
            if started <= stamp <= ended:
                return value
    except (ValueError, KeyError, TypeError):
        pass
    return None


def clock_uses(py, rs, uses):
    """Allow clock values from each call's time window with the same format."""
    eligible = []
    for use in uses:
        left, right = clock_value(py, use), clock_value(rs, use)
        if left is not None and right is not None and re.sub(r"\d", "0", left) == re.sub(r"\d", "0", right):
            eligible.append(use)
    return eligible


def normalize_basis(shadow, raw, normalized):
    """Keep comparing the full basis, including its validated state digest.

    A digest over a timestamp changes when the timestamp changes. Verify it
    against the raw state before deriving the corresponding normalized digest.
    """
    if raw["stdout"] == b"" or shadow.STATE_PATH not in raw["files"]:
        return
    original = raw["files"][shadow.STATE_PATH].get("data")
    projected = normalized["files"][shadow.STATE_PATH].get("data")
    if original == projected:
        return
    body = shadow.read_json_text(raw["stdout"])
    result = body.get("result") if isinstance(body, dict) else None
    basis = result.get("basis") if isinstance(result, dict) else None
    if not isinstance(basis, dict):
        return
    item = basis.get("work_item_id")

    def state_identity(data):
        state = json.loads(data)
        obj = {"schema_version": state.get("schema_version"), "work_item_id": item,
               "work_item": state["work_items"][item]}
        return digest(json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode())

    try:
        raw_digest, projected_digest = state_identity(original), state_identity(projected)
    except (ValueError, KeyError, TypeError):
        return
    if basis.get("state_identity") == raw_digest:
        # Use parity's JSON byte spans so all other output bytes remain intact.
        stdout = normalized["stdout"].decode()
        nodes = parity._select(parity._json_spans(stdout)[0], ["result", "basis", "state_identity"])
        if len(nodes) == 1:
            _, start, end, _ = nodes[0]
            normalized["stdout"] = (stdout[:start] + json.dumps(projected_digest) + stdout[end:]).encode()


def normalize_floor(shadow, raw, normalized):
    """Compare a newly recorded floor commit modulo its normalized UTC stamp."""
    if "floor_commit" not in raw:
        return
    header, tree, blob = raw["floor_commit"]
    output = shadow.read_json_text(raw["stdout"])
    head, index = raw["git"]
    if not isinstance(output, dict) or output.get("commit") != head.decode():
        return
    if normalized["files"][shadow.STATE_PATH]["data"] == raw["files"][shadow.STATE_PATH]["data"]:
        return
    path = shadow.STATE_PATH.encode()
    projected_tree, projected_index = project_blob(tree, path, blob), project_blob(index, path, blob)
    if projected_tree is None or projected_index is None:
        return
    normalized["git"] = (header + b"\0" + projected_tree, projected_index)
    stdout = normalized["stdout"].decode()
    nodes = parity._select(parity._json_spans(stdout)[0], ["commit"])
    if len(nodes) == 1:
        _, start, end, _ = nodes[0]
        normalized["stdout"] = (stdout[:start] + '"<floor-commit>"' + stdout[end:]).encode()


def project_blob(listing, path, blob):
    """Replace the verified state blob while preserving Git entry metadata."""
    rows = listing.split(b"\0")
    for i, row in enumerate(rows):
        metadata, _, name = row.partition(b"\t")
        keys = metadata.split()
        if name == path and blob in keys:
            keys[keys.index(blob)] = b"<state-blob>"
            rows[i] = b" ".join(keys) + b"\t" + path
            return b"\0".join(rows)
    return None


def write_input(clone, rel, data, *, replace=False):
    path = clone / rel
    if clone not in path.resolve().parents or path.is_symlink() or (path.exists() and (not replace or not path.is_file())):
        raise ValueError(f"{rel}: cannot create synthetic input inside the checkout")
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("wb" if replace else "xb") as file:
        file.write(data)


@lru_cache(maxsize=None)
def registered_pins(op):
    """Eligible CLI recordings from the shared divergence register."""
    pins = []
    for defect in parity.load_register().values():
        if defect["kind"] != "divergence" or defect.get("example"):
            continue
        for case_id in defect["cases"]:
            directory = parity.CASES_DIR / case_id
            spec = json.loads((directory / "case.json").read_text())
            if op not in spec.get("argv", {}).get("rust", []):
                continue
            case = parity.Case(directory)
            if case.divergence:
                pins.append((case, parity.read_expected(case), parity.read_expected(case, case.expected_rust)))
    return pins


def file_signature(entry):
    if entry is None:
        return None
    return tuple(entry.get(k) for k in ("type", "target", "unreadable", "exec", "data"))


def difference_signature(py, rs):
    """The pair of streams/exits and the exact asymmetric paths/contents.

    Each full tree has already been compared; paths common to both results
    may differ from the pin's fixture without matching away a new discrepancy.
    """
    prefix = tuple((r["stdout"], r["stderr"], r["exit_code"]) for r in (py, rs))
    a, b = py["files"], rs["files"]
    files = {}
    for path in a.keys() | b.keys():
        left, right = file_signature(a.get(path)), file_signature(b.get(path))
        if left != right:
            files[path] = (left, right)
    deleted = (set(py["deleted"]) - set(rs["deleted"]), set(rs["deleted"]) - set(py["deleted"]))
    return prefix, files, deleted


def match_defect(shadow, op, py, rs):
    if any(shadow.abnormal(res, side) for side, res in (("python", py), ("rust", rs))):
        return None
    if py["git"] != rs["git"] or any(
        py["files"][p]["mode"] != rs["files"][p]["mode"]
        for p in py["files"].keys() & rs["files"].keys()
    ):
        return None
    for case, want_py, want_rs in registered_pins(op):
        norm = [parity.normalize(case, res, res["root"])[0] for res in (want_py, want_rs, py, rs)]
        if difference_signature(*norm[:2]) == difference_signature(*norm[2:]):
            return case.defect, case.id
    return None


class WriteReplay:
    def __init__(self, shadow, target, root, scripts, rust, sandbox, git, build, reference, python):
        self.shadow, self.root, self.scripts, self.rust = shadow, root, scripts, rust
        self.sandbox, self.build, self.reference = sandbox, build, reference
        origin = shadow._git_read(target, "remote", "get-url", "origin", check=False)
        match = ORIGIN.fullmatch(origin.stdout.decode("utf-8", "replace").strip())
        self.repository = match[1] if match else None
        clone_origin = f"https://github.com/{self.repository}.git" if self.repository else None
        self.python_clone = shadow.make_clone(target, root, "python", origin=clone_origin)
        self.rust_clone = shadow.make_clone(target, root, "rust", origin=clone_origin)
        self.work = root / "repo"
        self.work.mkdir()
        self.home, self.tmp = root / "home", root / "tmp"
        self.bin = root / "bin"
        self.bin.mkdir()
        (self.bin / "git").symlink_to(Path(git).resolve())
        account_home = Path(pwd.getpwuid(os.getuid()).pw_dir).resolve()
        self.profile = ["--unshare-all", "--new-session", "--die-with-parent",
                        "--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc",
                        "--tmpfs", "/tmp", "--tmpfs", str(account_home)]
        runtime = Path("/run/user") / str(os.getuid())
        if runtime.is_dir():
            self.profile.extend(("--tmpfs", str(runtime)))
        executables = (Path(p).resolve() for p in (git, python, reference) if p)
        for path in dict.fromkeys((self.bin, scripts, rust,
                                   *(p for p in executables if account_home in p.parents))):
            self.profile.extend(("--ro-bind", str(path), str(path)))
        self.binary_digest = oracle.file_digest(rust)
        self.release = oracle.load_pin().tag.removeprefix("v")
        self.empty_states = []
        self.no_backlog_states = []

    mode = "synthetic-write"

    def run_side(self, cmd, clone, stamp, *, stdin=None, env=None):
        before = self.shadow.clone_config(clone)
        if before is None:
            raise self.shadow.CloneConfigChanged("scratch clone Git configuration is unavailable")
        env = {"PATH": str(self.bin), "GIT_ALLOW_PROTOCOL": "file",
               "GIT_AUTHOR_NAME": "Shadow Replay", "GIT_AUTHOR_EMAIL": "shadow@example.invalid",
               "GIT_COMMITTER_NAME": "Shadow Replay", "GIT_COMMITTER_EMAIL": "shadow@example.invalid",
               "GIT_AUTHOR_DATE": stamp, "GIT_COMMITTER_DATE": stamp, **(env or {})}
        with tempfile.TemporaryFile(dir=self.root) as info:
            fd = info.fileno()
            wrapped = [self.sandbox, *self.profile, "--info-fd", str(fd),
                       "--bind", str(clone), str(self.work),
                       "--bind", str(self.home), str(self.home), "--bind", str(self.tmp), str(self.tmp),
                       "--chdir", str(self.work), "--", *cmd]
            result = self.shadow.run_one(wrapped, clone, self.home, self.tmp, extra_env=env,
                                         stdin=stdin, pass_fds=(fd,))
            info.seek(0)
            try:
                status = json.load(info)
                pid = status.get("child-pid") if isinstance(status, dict) else None
                started = type(pid) is int and pid > 0
            except ValueError:
                started = False
        if not result["failure"]:
            if result["exit_code"] and result["stderr"].lstrip().startswith(b"bwrap:"):
                result["failure"] = "bubblewrap failed"
            elif not started:
                result["failure"] = "bubblewrap did not report a child start"
        if self.shadow.clone_config(clone) != before:
            self.shadow.restore_clone_config(clone, before)
            result["failure"] = "scratch clone Git configuration changed"
        return result

    def prepare_verdict(self, probe, python, stamp, commit):
        stage, two_stage = probe.verdict
        result = self.run_side([python, "-B", "-P", "-c", PREP_VERDICT, str(self.scripts),
                                probe.item, stage, str(two_stage), commit], self.python_clone, stamp)
        if result["failure"] or result["exit_code"] != 0:
            raise self.shadow.ShadowError(f"{commit}: could not synthesize {stage} review for {probe.item}: "
                                          + (result["failure"] or result["stderr"].decode("utf-8", "replace")))
        prepared = json.loads(result["stdout"])
        return prepared["payload"], {p: base64.b64decode(b) for p, b in prepared["files"].items()}

    def execute(self, side, probe, clone, commit, python, stamp, payload, inputs):
        shadow = self.shadow
        shadow.checkout(clone, self.root, commit, force=True)
        for path, data in inputs.items():
            write_input(clone, path, data, replace=probe.stale_roadmap is not None)
        initial = snapshot(shadow, clone)
        script_name = (shadow.PROTOCOL_SCRIPT if probe.front_end == "protocol" else
                       "workflow_backlog.py" if probe.front_end == "backlog" else shadow.STATE_SCRIPT)
        script = self.scripts / Path(script_name).name
        prog = "workflow state" if probe.front_end == "state" else str(script)
        argv = [str(self.tmp / "shadow-input") if a == INPUT_ARG else a for a in probe.argv]
        cmd = ([python, "-B", "-P", "-c", PYTHON_CLI, str(script), prog, *argv] if side == "python"
               else [str(self.rust), probe.front_end, *argv])
        if payload is not None:
            cmd = [python, "-B", "-P", "-c", STAGE_INPUT, str(self.tmp / "shadow-input"), *cmd]
        stdin = payload.encode() if payload is not None else None
        started = int(time.time())
        res = self.run_side(cmd, clone, stamp, stdin=stdin)
        res["clock"] = (started, time.time())
        files, git = initial
        try:
            files, git = snapshot(shadow, clone)
            if probe.op == "--commit-gate-policy-floor" and initial[1][0] != git[0] and shadow.STATE_PATH in files:
                commit_body = shadow._git_read(clone, "cat-file", "commit", "HEAD", scratch_clone=True)
                commit_tree = shadow._git_read(clone, "ls-tree", "-r", "-z", "HEAD", scratch_clone=True)
                state_blob = shadow._git_read(clone, "hash-object", "--no-filters", shadow.STATE_PATH,
                                              scratch_clone=True)
                res["floor_commit"] = (commit_body.stdout.partition(b"\n")[2], commit_tree.stdout,
                                       state_blob.stdout.strip())
        except shadow.CloneConfigChanged as exc:
            res["failure"] = str(exc)
        res.update(files=files, git=git, deleted=sorted(initial[0].keys() - files.keys()),
                   repo=str(self.work), root=str(self.tmp))
        return res, initial

    def replay(self, meta, state, items, python, ledger, diffs):
        shadow = self.shadow
        commit = meta["commit"]
        entries = shadow.work_items(state)
        stamp = shadow._git_read(self.python_clone, "show", "-s", "--format=%cI", commit, scratch_clone=True)
        stamp = stamp.stdout.decode().strip()
        utc_stamp = datetime.datetime.fromisoformat(stamp).astimezone(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
        probes = list(plan(entries, items, commit, utc_stamp, self.repository))
        if (self.scripts / "workflow_backlog.py").is_file():
            selection = self.run_side([python, "-B", "-P", "-c", BACKLOG_PLAN, str(self.scripts)],
                                      self.python_clone, stamp)
            if selection["failure"] or selection["exit_code"]:
                raise shadow.ShadowError(f"{commit}: backlog selection failed: " +
                    (selection["failure"] or selection["stderr"].decode("utf-8", "replace")))
            selected = json.loads(selection["stdout"])
            probes.extend(backlog_probes(selected))
            if not selected["present"]:
                self.no_backlog_states.append(commit)
        if not probes:
            self.empty_states.append(commit)
        done = []
        for probe in probes:
            payload, inputs = probe.payload, {}
            if probe.stale_roadmap:
                inputs = dict([probe.stale_roadmap])
            if probe.verdict:
                shadow.checkout(self.python_clone, self.root, commit, force=True)
                payload, inputs = self.prepare_verdict(probe, python, stamp, commit)
            py, before = self.execute("python", probe, self.python_clone, commit, python, stamp, payload, inputs)
            rs, before_rust = self.execute("rust", probe, self.rust_clone, commit, python, stamp, payload, inputs)
            if before != before_rust:
                raise shadow.ShadowError(f"{commit}: scratch trees differ before {probe.op}")

            uses = normalizer_uses(shadow, probe)
            cls, used, detail, classification = classify(shadow, py, rs, uses)
            evidence = {}
            if cls == "DIFF" and not any(shadow.abnormal(res, side)
                                         for side, res in (("python", py), ("rust", rs))):
                defect = match_defect(shadow, probe.op, py, rs)
                if defect:
                    classification = f"defect:{defect[0]}"
                    evidence["case"] = defect[1]
                elif self.reference and shadow.cpython_key(meta["cpython"]) != shadow.REFERENCE_CPYTHON:
                    ref, ref_before = self.execute("python", probe, self.python_clone, commit, self.reference,
                                                   stamp, payload, inputs)
                    ref_class, ref_used, _, _ = classify(shadow, ref, rs, uses)
                    if before == ref_before and ref_class != "DIFF":
                        classification = "python-version"
                        evidence["reference"] = {
                            "cpython": shadow.cpython_version(self.reference), "class": ref_class,
                            "normalizers": ref_used, "exit": ref["exit_code"], "sha256": shadow._digests(ref),
                            "tree_after": tree_digest(shadow, ref["files"], ref["git"]),
                        }
            rec = shadow.make_record(meta, probe.front_end, probe.op, probe.argv, probe.item,
                                     entries.get(probe.item, {}).get("phase"), py, rs, cls, used, detail)
            rec["write"] = {
                "classification": classification,
                "oracle_release": self.release,
                "rust_binary_sha256": self.binary_digest,
                "inputs": ([{"path": INPUT_ARG, "sha256": digest(payload.encode())}] if payload is not None else [])
                          + [{"path": path, "sha256": digest(data)} for path, data in sorted(inputs.items())],
                "tree_before": tree_digest(shadow, *before),
                "tree_after": {side: tree_digest(shadow, res["files"], res["git"])
                               for side, res in (("python", py), ("rust", rs))},
                "head_moved": {side: res["git"][0] != before[1][0]
                               for side, res in (("python", py), ("rust", rs))},
                **evidence,
            }
            done.append(shadow.append_record(ledger, diffs, rec, py, rs))
        return done

    def exit_status(self, summary):
        return int(bool(summary["write_classifications"].get("port-error")))

    def summary(self, records, requested):
        operations = {}
        for record in records:
            op = record["op"]
            if op == "record-external-result":
                op = f"{op}/{record['argv'][4]}"
            counts = operations.setdefault(op, {"tree_changed": 0, "head_moved": 0})
            if record["front_end"] == "backlog":
                counts["rows"] = counts.get("rows", 0) + 1
            write = record["write"]
            counts["tree_changed"] += any(d != write["tree_before"] for d in write["tree_after"].values())
            counts["head_moved"] += any(write["head_moved"].values())
        return {
            "states_checked": requested,
            "states_without_write_probes": self.empty_states,
            "states_without_backlog": len(self.no_backlog_states),
            "commits_without_backlog": self.no_backlog_states,
            "write_classifications": dict(Counter(r["write"]["classification"] for r in records)),
            "exit_pairs": dict(Counter(f"{r['exit']['python']}/{r['exit']['rust']}" for r in records)),
            "write_operations": operations,
        }
