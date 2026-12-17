"""S3's step replay: map each lane state commit to the A2 step that writes it, then replay that
step on the parent commit with the Python reference step and with the Rust `workflow` binary.

Uses S1's history selection, run index and ledger and S2a's sandbox, independent checkouts and
comparison. The mapping is data (`step_map.json`); see docs/rust-port/SHADOW.md, "S3".
"""
from collections import Counter
import datetime
import json
import re
from pathlib import Path

import shadow_writes as writes

HERE = Path(__file__).resolve().parent
MAP_FILE = HERE / "step_map.json"
PARITY_DIR = HERE.parent / "parity"
STEP_SCRIPT = PARITY_DIR / "tools" / "steps" / "step.py"
PROBE_ROOT = "/nonexistent-shadow-probe"
STATE_PATH = "docs/ai-workflow/WORKFLOW_STATE.json"
STAMP = re.compile(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ")
STAMP_FORMAT = "%Y-%m-%dT%H:%M:%SZ"
CLASSIFICATIONS = ("identical", "normalized", "DIFF", "unmapped", "not-ported", "input-unrecoverable")
GROUPS = ("A2a", "A2b", "A2b2", "A2c", "A2d", "A2e", "A2f")
STAGE_OF_RECORD = {"plan": "plan_approval", "implementation": "technical_approval"}


def load_map(path=MAP_FILE):
    table = json.loads(Path(path).read_text("utf-8"))
    if table.get("schema") != 1:
        raise ValueError(f"{path}: not a schema-1 step map")
    for row in table["steps"]:
        if row["group"] not in GROUPS or not row["inventory"].startswith("A2-INV 2.1 #"):
            raise ValueError(f"{path}: {row['name']}: bad group or inventory citation")
        if row.get("match") and not row.get("inputs"):
            raise ValueError(f"{path}: {row['name']}: a matching row needs an inputs rule")
    return table["steps"]


def label(row):
    return row["name"] + (f" --stage {row['stage']}" if row.get("stage") else "")


# ------------------------------------------------------------------ the commit and its parent


class Commit:
    """What the mapping reads: the message, the Workflow-* trailers, the paths and both states."""

    def __init__(self, shadow, clone, sha):
        read = lambda *a, **k: shadow._git_read(clone, *a, scratch_clone=True, **k)  # noqa: E731
        self.sha = sha
        self.parents = read("rev-list", "--parents", "-n", "1", sha).stdout.decode().split()[1:]
        self.message = read("show", "-s", "--format=%B", sha).stdout.decode("utf-8", "replace")
        self.subject = self.message.split("\n", 1)[0]
        self.committed_at = read("show", "-s", "--format=%cI", sha).stdout.decode().strip()
        raw = read("show", "-s", "--format=%(trailers:only,unfold)", sha).stdout.decode("utf-8", "replace")
        self.trailers = [tuple(p.strip() for p in line.split(":", 1)) for line in raw.splitlines() if ":" in line]
        self.state = self._state(read, sha)
        self.parent_state = None
        self.paths = []
        if len(self.parents) == 1:
            self.parent_state = self._state(read, self.parents[0])
            out = read("diff", "--name-only", "--no-renames", "-z", self.parents[0], sha).stdout
            self.paths = sorted(p for p in out.decode("utf-8", "replace").split("\0") if p)

    @staticmethod
    def _state(read, sha):
        p = read("show", f"{sha}:{STATE_PATH}", check=False)
        try:
            return json.loads(p.stdout) if p.returncode == 0 else None
        except ValueError:
            return None

    def workflow_trailers(self):
        return sorted(t for t in self.trailers if t[0].startswith("Workflow-"))

    def keys(self):
        return sorted({k for k, _ in self.workflow_trailers()})

    def values(self, key):
        return [v for k, v in self.trailers if k == key]

    def item(self, state, wi):
        items = (state or {}).get("work_items") if isinstance(state, dict) else None
        entry = items.get(wi) if isinstance(items, dict) else None
        return entry if isinstance(entry, dict) else None

    def changed_items(self):
        before = (self.parent_state or {}).get("work_items") or {}
        after = (self.state or {}).get("work_items") or {}
        return sorted(i for i in set(before) | set(after) if before.get(i) != after.get(i))


def subject_item(commit, row):
    """The item a row's checks read: the Workflow-Work-Item trailer, or the one changed item."""
    values = commit.values("Workflow-Work-Item")
    if len(values) == 1:
        return values[0]
    if not values and "one_item" in row["match"]["checks"]:
        changed = commit.changed_items()
        return changed[0] if len(changed) == 1 else None
    return None


def check(commit, wi, name):
    kind, _, arg = name.partition(":")
    before, after = commit.item(commit.parent_state, wi), commit.item(commit.state, wi)
    if kind == "state_only":
        return commit.paths == [STATE_PATH]
    if kind == "one_item":
        return len(commit.changed_items()) == 1
    if after is None:
        return False
    phase_before = (before or {}).get("phase")
    if kind == "phase_to":
        return after.get("phase") == arg and phase_before != arg
    if kind == "phase_from":
        return phase_before == arg
    if kind == "phase_unchanged":
        return before is not None and phase_before == after.get("phase")
    if kind in ("policy_record", "human_record"):
        record = after.get(arg)
        confirmation = record.get("user_confirmation") if isinstance(record, dict) else None
        if not isinstance(confirmation, str) or not confirmation:
            return False
        return confirmation.startswith("policy:") == (kind == "policy_record")
    if kind in ("revision_changed", "revision_unchanged"):
        same = before is not None and before.get("implementation_revision") == after.get("implementation_revision")
        return same == (kind == "revision_unchanged")
    if kind == "keys_within":
        changed = {k for k in set(before or {}) | set(after) if (before or {}).get(k) != after.get(k)}
        return bool(changed) and changed <= set(arg.split(","))
    if kind == "stale_approval":
        record = after.get("technical_approval")
        return isinstance(record, dict) and record.get("status") == "STALE" and \
            (before or {}).get("technical_approval") != record
    if kind == "body":
        return sum(line.startswith(arg + ":") for line in commit.message.splitlines()) == 1
    raise ValueError(f"unknown mapping check {name!r}")


def map_commit(commit, table):
    """(row, item, candidates, reason): row None means unmapped."""
    if len(commit.parents) != 1:
        return None, None, [], "a merge commit" if commit.parents else "a root commit"
    keys = commit.keys()
    candidates = []
    for row in table:
        rule = row.get("match")
        if not rule or keys not in [sorted(t) for t in rule["trailers"]]:
            continue
        wi = subject_item(commit, row)
        if rule["trailers"] != [[]] and wi is None:
            continue
        if all(check(commit, wi, c) for c in rule["checks"]):
            candidates.append((row, wi))
    names = [label(r) for r, _ in candidates]
    if len(candidates) == 1:
        return candidates[0][0], candidates[0][1], names, None
    if candidates:
        return None, None, names, "ambiguous: more than one step writes this commit"
    if not keys:
        return None, None, [], "no Workflow trailer and no trailerless step matches"
    return None, None, [], "no step matches the Workflow trailers " + ", ".join(keys)


# ------------------------------------------------------------------------------- the inputs


def utc(stamp):
    return datetime.datetime.fromisoformat(stamp).astimezone(datetime.timezone.utc).strftime(STAMP_FORMAT)


def replay_now(commit, wi):
    """The step's --now: the transition stamp the step wrote, else the committer time."""
    before, after = commit.item(commit.parent_state, wi), commit.item(commit.state, wi)
    stamp = (after or {}).get("last_transition")
    if isinstance(stamp, str) and STAMP.fullmatch(stamp) and stamp != (before or {}).get("last_transition"):
        return stamp, "last_transition"
    return utc(commit.committed_at), "committer_time"


def reconstruct(shadow, clone, commit, row, wi, table):
    """(argv after the global options, None) or (None, why the inputs are unrecoverable)."""
    rule = row["inputs"]
    noun_verb = row["name"].split()
    stage = ["--stage", row["stage"]] if row.get("stage") else []
    if rule.startswith("unrecoverable:"):
        return None, rule.partition(":")[2]
    if rule == "item":
        return [*noun_verb, "--work-item", wi], None
    if rule == "approval":
        argv = [*noun_verb, "--work-item", wi, *stage]
        if row["name"] == "gate approve":
            record = commit.item(commit.state, wi)[STAGE_OF_RECORD[row["stage"]]]
            argv += ["--confirmation", record["user_confirmation"]]
        return argv, None
    if rule.startswith("body_confirmation:"):
        prefix = rule.partition(":")[2] + ":"
        line = next(line for line in commit.message.splitlines() if line.startswith(prefix))
        return [*noun_verb, "--work-item", wi, "--confirmation", line[len(prefix):].strip()], None
    if rule == "record_generation":
        phase = (commit.item(commit.parent_state, wi) or {}).get("phase")
        stages = {"SELF_REVIEWING_IMPLEMENTATION": "implementation", "APPLYING_REVIEW_FEEDBACK": "post-fix"}
        if phase not in stages:
            return None, f"the stage (and any applied PR key) of a generation record from phase {phase!r}"
        return [*noun_verb, "--work-item", wi, "--stage", stages[phase]], None
    if rule == "adoption":
        record = (commit.state or {}).get("gate_policy_adoption")
        confirmation = record.get("confirmation") if isinstance(record, dict) else None
        if not isinstance(confirmation, str) or not confirmation:
            return None, "the adoption record holds no confirmation"
        return [*noun_verb, "--confirmation", confirmation], None
    if rule == "floor":
        # satisfy-gate step 5 runs right after the satisfy commit: the item and stage are its.
        parent = Commit(shadow, clone, commit.parents[0])
        prow, pwi, _, _ = map_commit(parent, table)
        pstage = None
        if prow is not None and prow["name"] == "gate satisfy":
            pstage = prow["stage"]
        elif prow is not None and prow["name"] == "accept finish" and parent.values("Workflow-Gate-Satisfied-By"):
            pstage = "acceptance"
        if pstage is None:
            return None, "the floor commit does not follow a gate satisfy commit naming its item and stage"
        return [*noun_verb, "--work-item", pwi, "--stage", pstage], None
    raise ValueError(f"unknown inputs rule {rule!r}")


# --------------------------------------------------------------------------------- the replay


def outcome(res):
    """The envelope's named result or refusal (evidence for a row that is not a DIFF)."""
    body = res and json_object(res["stdout"])
    if not body:
        return None
    return {"ok": body.get("ok"), "name": body.get("result") if body.get("ok") else body.get("refusal"),
            "message": str(body.get("message"))[:300] if not body.get("ok") else None}


def json_object(data):
    try:
        body = json.loads(data)
    except (ValueError, UnicodeDecodeError):
        return None
    return body if isinstance(body, dict) else None


class StepReplay(writes.WriteReplay):
    mode = "step-replay"

    def __init__(self, shadow, target, root, scripts, rust, sandbox, git, build, reference, python,
                 table=None, step_script=None):
        super().__init__(shadow, target, root, scripts, rust, sandbox, git, build, reference, python)
        self.table = table if table is not None else load_map()
        self.step_script = Path(step_script or STEP_SCRIPT).resolve()
        self.profile.extend(("--ro-bind", str(self.step_script.parents[2]), str(self.step_script.parents[2])))
        self.env = {"PARITY_FROZEN_SCRIPTS": str(scripts)}
        self.python = python
        self.ported = {}

    def commands(self, argv, now, root):
        head = ["--repo-root", root] + (["--now", now] if now else [])
        return ([self.python, "-B", "-s", "-E", str(self.step_script), *head, *argv],
                [str(self.rust), *head, *argv])

    def probe(self, argv, stamp, *, complete=True):
        """Ported when both the Rust binary and the reference parse this argv and stop only at the
        missing repository root: never a hard-coded list. An incomplete argv (the inputs are
        unrecoverable) may also stop at a missing required option of the same step."""
        key = (tuple(argv), complete)
        if key not in self.ported:
            why = []
            for side, cmd in zip(("python", "rust"), self.commands(argv, None, PROBE_ROOT)):
                res = self.run_side(cmd, self.python_clone, stamp, env=self.env)
                body = self.shadow.read_json_text(res["stdout"]) or {}
                message = body.get("message") if isinstance(body.get("message"), str) else ""
                parsed = message == f"--repo-root {PROBE_ROOT} is not a directory" or (
                    not complete and message.startswith("missing required option "))
                if res["failure"] or body.get("step") != " ".join(argv[:2]) or not parsed:
                    why.append(f"{side}: {message or res['failure'] or 'no envelope'}")
            self.ported[key] = "; ".join(why) or None
        return self.ported[key]

    def run_step(self, side, cmd, clone, parent, stamp):
        shadow = self.shadow
        shadow.checkout(clone, self.root, parent, force=True)
        initial = writes.snapshot(shadow, clone)
        res = self.run_side(cmd, clone, stamp, env=self.env)
        files, git = initial
        try:
            files, git = writes.snapshot(shadow, clone)
        except shadow.CloneConfigChanged as exc:
            res["failure"] = str(exc)
        res.update(files=files, git=git, deleted=sorted(initial[0].keys() - files.keys()),
                   repo=str(self.work), root=str(self.tmp), clock=(0, 0))
        return res, initial

    def history_match(self, commit, parent):
        """Does the Python reference reproduce the historical commit (state bytes, tree, Workflow trailers)?"""
        read = lambda *a: self.shadow._git_read(self.python_clone, *a, scratch_clone=True).stdout.strip()  # noqa
        state = self.python_clone / STATE_PATH
        child = self.shadow._git_read(self.python_clone, "show", f"{commit.sha}:{STATE_PATH}",
                                      scratch_clone=True, check=False).stdout
        out = {"state": state.is_file() and state.read_bytes() == child, "committed": False, "tree": None,
               "trailers": None}
        head = read("rev-parse", "HEAD").decode()
        if head != parent:
            out["committed"] = True
            out["tree"] = read("rev-parse", "HEAD^{tree}") == read("rev-parse", f"{commit.sha}^{{tree}}")
            if not out["tree"]:
                paths = read("diff", "--name-only", "--no-renames", "-z", "HEAD", commit.sha).decode("utf-8", "replace")
                out["tree_paths"] = sorted(p for p in paths.split("\0") if p)[:20]
            replayed = Commit(self.shadow, self.python_clone, head)
            out["trailers"] = replayed.workflow_trailers() == commit.workflow_trailers()
        out["match"] = bool(out["state"] and out["committed"] and out["tree"] and out["trailers"])
        return out

    def replay(self, meta, state, items, python, ledger, diffs):
        shadow = self.shadow
        commit = Commit(shadow, self.python_clone, meta["commit"])
        row, wi, candidates, reason = map_commit(commit, self.table)
        info = {"classification": None, "subject": commit.subject, "selection": meta.get("selection"),
                "step": label(row) if row else None, "group": row["group"] if row else None,
                "inventory": row["inventory"] if row else None, "candidates": candidates, "reason": reason,
                "parent": commit.parents[0] if len(commit.parents) == 1 else None,
                "trailers": [f"{k}: {v}" for k, v in commit.workflow_trailers()],
                "now": None, "now_source": None, "history_match": None, "reached_write": None,
                "oracle_release": self.release, "rust_binary_sha256": self.binary_digest}
        argv, py, rs, cls, used, detail = [], None, None, "not-ported", {}, None
        phase = None
        if row is None:
            info["classification"] = "unmapped"
        else:
            phase = (commit.item(commit.parent_state, wi) or {}).get("phase")
            argv, why = reconstruct(shadow, self.python_clone, commit, row, wi, self.table)
            stamp = commit.committed_at
            if argv is None:
                shape = row["name"].split() + (["--work-item", wi] if wi else [])
                missing = self.probe(shape + (["--stage", row["stage"]] if row.get("stage") else []), stamp,
                                     complete=False)
            else:
                missing = self.probe(argv, stamp)
            if missing:
                info.update(classification="not-ported", reason=missing)
                argv = argv or []
            elif argv is None:
                info.update(classification="input-unrecoverable", reason=why)
                argv = []
            else:
                now, info["now_source"] = replay_now(commit, wi)
                info["now"] = now
                pyc, rsc = self.commands(argv, now, str(self.work))
                py, before = self.run_step("python", pyc, self.python_clone, info["parent"], stamp)
                info["history_match"] = self.history_match(commit, info["parent"])
                rs, before_rust = self.run_step("rust", rsc, self.rust_clone, info["parent"], stamp)
                if before != before_rust:
                    raise shadow.ShadowError(f"{commit.sha}: scratch trees differ before the replay")
                info["outcome"] = {side: outcome(res) for side, res in (("python", py), ("rust", rs))}
                cls, used, detail, _ = writes.classify(shadow, py, rs, [])
                info["classification"] = {"identical": "identical", "identical-after-normalizers": "normalized"}.get(
                    cls, "DIFF")
                if cls != "DIFF" and py["exit_code"] == rs["exit_code"] == 2:
                    # Both sides refused the reconstructed argv: a reconstruction gap, not parity evidence.
                    info.update(classification="input-unrecoverable",
                                reason="the reconstructed argv is refused as invalid_request")
                info["reached_write"] = py["exit_code"] == 0 and (
                    py["files"] != before[0] or py["git"] != before[1])
                info["tree_before"] = writes.tree_digest(shadow, *before)
                info["tree_after"] = {side: writes.tree_digest(shadow, res["files"], res["git"])
                                      for side, res in (("python", py), ("rust", rs))}
        rec = shadow.make_record(meta, "step", info["step"] or "unmapped", argv, wi, phase, py, rs, cls, used, detail)
        rec["step"] = info
        return [shadow.append_record(ledger, diffs, rec, py, rs)]

    def summary(self, records, requested):
        groups = {g: Counter() for g in GROUPS}
        unmapped = []
        for r in records:
            info = r["step"]
            if info["classification"] == "unmapped":
                unmapped.append({"commit": r["commit"], "subject": info["subject"], "reason": info["reason"],
                                 "candidates": info["candidates"], "selection": info["selection"]})
                continue
            counts = groups[info["group"]]
            counts["mapped"] += 1
            counts[info["classification"]] += 1
            if info["classification"] in ("identical", "normalized", "DIFF"):
                counts["replayed"] += 1
                counts["history-match"] += bool(info["history_match"]["match"])
                counts["wrote"] += bool(info.get("reached_write"))
                counts["identical_refusal"] += info["classification"] == "identical" and not info.get("reached_write")
        keys = ("mapped", "replayed", "identical", "normalized", "DIFF", "not-ported", "input-unrecoverable",
                "history-match", "wrote", "identical_refusal")
        return {"commits_checked": requested, "unmapped": len(unmapped), "unmapped_commits": unmapped,
                "step_groups": {g: {k: c[k] for k in keys} for g, c in groups.items()},
                "step_classifications": dict(Counter(r["step"]["classification"] for r in records))}

    def exit_status(self, summary):
        return int(bool(summary["step_classifications"].get("DIFF")))


def add_parser(sub):
    p = sub.add_parser("run-steps", help="replay the A2 step behind each historical state commit (S3)")
    p.add_argument("--target", required=True)
    p.add_argument("--rust", required=True, help="workflow binary from cargo build --locked --bin workflow")
    p.add_argument("--build-commit", required=True, help="commit used to build the workflow binary")
    p.add_argument("--scratch", required=True)
    p.add_argument("--state-dir")
    p.add_argument("--last", type=writes.parity.positive_int)
    p.add_argument("--branches", type=writes.parity.positive_int)
    p.add_argument("--ledger")
    p.add_argument("--python")
    p.add_argument("--clock")
    p.set_defaults(range=None, live=False, items="changed", reference_python=None)


def cmd_run_steps(shadow, args):
    if not (args.last or args.branches):
        raise ValueError("run-steps needs --last and/or --branches")
    return writes.cmd_run_writes(shadow, args, replay_class=StepReplay)
