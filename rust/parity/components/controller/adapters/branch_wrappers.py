#!/usr/bin/env python3
"""The cases of `milestone_branch` (`c15b-*` and `c15c-*`): the wrapper, and the scene that they run in.

1. `call(NAME, ROOT, RUNTIME, ID, *args, auto_merge=True)` runs `controller.milestone_branch.<NAME>`
   for the binding record of the work item ID below the runtime root RUNTIME, as the Rust op
   `milestone_branch.call` does. `step` is `_on_bound_branch`: the whole branch side of a preflight,
   and the trunk start after a close-out. The names in ROOTLESS take only their own arguments. The
   clock moves one second at each look.
   The names in WHOLE find the records themselves, below the key of the repository, which only the
   scene of `trunk_wrappers.py` has; their ID is the requested work item, or null.

2. `branch_wrappers.py SCENE -- COMMAND [ARG ...]` is `release_wrappers.py` with this scene. The
   remote also holds pull requests and workflow runs, kept in `forge.json`, which `gh` answers from
   and changes: a merge really squashes in the bare repository. More ACTIONs:
    {"items": {ID: {...}}, "active": ID}   changes the items of the Workflow state in `repo`; an item
        that is null goes away. "raw": TEXT is the file itself
    {"bind": ID}   the record of a binding, on its new branch `milestone/ID` at HEAD. Also "at":
        COMMIT, the branch point; "more": {...}, fields of the record; "switch": false
    {"record": PATH, "json" or "text": ...}   a file below the bindings' folder; json null removes it
    {"change": ID, "more": {...}}   changes fields of a record
    {"accept": ID, "as": NAME}   the acceptance commit on the branch. Also "trailer": false
    {"pr": {...}}   a pull request; without fields it is the draft that a step makes for `m1`
    {"edit": NUMBER, ...}   changes fields of a pull request. "shown": {...} are fields that reads
        show in place of its own; with "reads": N, only the next N reads
    {"merge": NUMBER, "as": NAME, "method": "merge", "squash" or "rebase"}   a person merges it
    {"run": COMMIT, "status": ..., "conclusion": ...}   a run of `main.yml`; "id" changes that run,
        and with "file": "release.yml" it is one of that workflow
    {"origin": BRANCH, "as": NAME, "files": {...}, "message": TEXT}   somebody pushes a commit; also
        "from": COMMIT. A file that is null goes away
    {"name": NAME, "of": [DIR, REV]}   the object REV gets a name
"""
import dataclasses
import hashlib
import json
import os
import subprocess
import sys
from pathlib import Path

import release_wrappers
from release_wrappers import REPOSITORY, answer, show  # `answer` is for the recorder

URL = f"https://github.com/{REPOSITORY}"
STATE = "docs/ai-workflow/WORKFLOW_STATE.json"
PR_FIELDS = ("number,state,isDraft,headRefName,headRefOid,baseRefName,isCrossRepository,url,mergedAt,mergeCommit,"
             "title,body,mergeStateStatus")
ROOTLESS = {"constants", "plan_title", "squash_body", "invert_branch", "forge_repository_of", "repo_key",
            "stops_after_close", "release_text", "merge_release_text"}
WHOLE = {"preflight", "repository_preflight", "waiting_preflight", "acknowledge", "verify_post_step", "probe",
         "observation", "predict", "binding_entries", "binding_lines"}
#: The functions with another name in the module.
PRIVATE = {name: f"_{name}" for name in (
    "policy_snapshot", "retire_abandoned", "approval_commits", "observe_branch", "ensure_pushed",
    "discover_on_branch", "verified_pr", "milestone_notes", "readiness", "merge_step", "squash_on_trunk",
    "squash_content", "release_wait", "close_out_on_branch", "unmerged_commits_gate",
    "gate_merged_before_acceptance", "branch_tip_for_trunk_side",
    "require_not_checked_out_elsewhere", "forge_repository_of", "invert_branch")}
PRIVATE["new_pr_problem"] = "_mba_new_pr_problem"


# ------------------------------------------------------------------ the wrapper

def plain(value):
    from controller import milestone_branch as mb

    if isinstance(value, mb.Gate):
        return {"gate": {**dataclasses.asdict(value), "class": mb.classify(value)}}
    if isinstance(value, mb.Proceed):
        return {"proceed": dataclasses.asdict(value)}
    if isinstance(value, mb.Discovery):
        return {"row": value.row, "prs": [dataclasses.asdict(pr) for pr in value.prs], "closed": list(value.closed),
                "excluded": [list(item) for item in value.excluded.items()]}
    return dataclasses.asdict(value) if dataclasses.is_dataclass(value) else value


def constants(mb):
    gates = {}
    for code in sorted(mb.GATE_CODES):
        classes = [mb.classify(mb.Gate(code, None, None, "", waitable=waits)) for waits in (False, True)]
        gates[code] = [*classes, mb.GATE_OCCURRENCE[code]]
    return {
        **{name: sorted(getattr(mb, name)) for name in (
            "STATES", "NON_TERMINAL_STATES", "REFUSAL_STATES", "TERMINAL_STATES", "CLOSE_OUT_STATES",
            "PLAN_STAGE_PHASES")},
        "transitions": sorted([source or "", target] for source, target in mb.TRANSITIONS), "gates": gates,
        "MERGE_ATTEMPTS": mb.MERGE_ATTEMPTS, "MERGEABLE_STATES": mb.MERGEABLE_STATES,
        "HAND_RELEASE": mb.HAND_RELEASE, "DISPOSITIONS": mb.DISPOSITIONS, "STATE_REL_PATH": mb.STATE_REL_PATH}


def rootless(mb, name, args):
    if name == "constants":
        return constants(mb)
    if name == "plan_title":
        raw = bytes.fromhex(args[0]["hex"]) if isinstance(args[0], dict) else args[0].encode("utf-8")
        title, problem = mb.plan_title(raw.decode("utf-8", "surrogateescape"))
        return [title and title.encode("utf-8", "surrogateescape").decode("utf-8", "replace"), problem]
    if name == "squash_body":
        work_item, plan, accepted, branch, block, auto = args
        return mb.squash_body(work_item, plan, accepted=accepted, branch=branch, notes_block=block, auto_merge=auto)
    if name == "repo_key":
        return mb.repo_key(Path(args[0]))
    return getattr(mb, PRIVATE.get(name, name))(*args)


def sleep(seconds):
    subprocess.run(["sleep", repr(seconds)], check=True)


def whole(mb, ctx, name, work_item, args, interrupt):
    def told(found):
        return {"outcome": plain(found), "events": ctx.events}

    if name in ("preflight", "repository_preflight"):
        return told(getattr(mb, name)(ctx, requested_work_item_id=work_item))
    if name == "acknowledge":
        return told(mb.acknowledge(ctx, work_item, *args))
    if name == "verify_post_step":
        return mb.verify_post_step(ctx, work_item, *args)
    if name == "probe":
        found = mb.probe(ctx)
        return {"records": list(found.records), "policy_committed": found.policy_committed, "inactive": found.inactive}
    if name == "predict":
        return mb.predict(ctx, requested_work_item_id=work_item)
    if name == "observation":
        return mb.observation(ctx)
    if name in ("binding_entries", "binding_lines"):
        return getattr(mb, name)(ctx.runtime_root)
    waits, slept = [], []

    def pause(seconds):
        sleep(float(seconds))
        slept.append(float(seconds))
        if len(slept) == interrupt:
            raise KeyboardInterrupt

    try:
        found = told(mb.waiting_preflight(ctx, requested_work_item_id=work_item, sleep=pause,
                                          on_wait=lambda *told: waits.append(told), monotonic=lambda: sum(slept)))
    except mb.WaitInterrupted as stop:
        found = {"outcome": {"interrupted": [stop.code, stop.deadline, stop.message()]}, "events": ctx.events}
    return {**found, "waits": waits}


def call(name, *args, auto_merge=True, wait_seconds=0, poll_seconds=30, interrupt=None):
    from controller import gitrepo, milestone_branch as mb, repo_policy

    if name in ROOTLESS:
        return rootless(mb, name, args)
    root, runtime, work_item, *args = args
    seconds, events, key = iter(range(1, 3600)), [], "key"

    def clock():
        return "2026-01-01T00:%02d:%02dZ" % divmod(next(seconds), 60)

    mb._sleep = sleep
    ctx = mb.Context(repo_root=Path(root), runtime_root=Path(runtime), clock=clock, events=events, auto_merge=auto_merge,
                     wait_seconds=wait_seconds, poll_seconds=poll_seconds)
    if name in WHOLE:
        return whole(mb, ctx, name, work_item, args, interrupt)
    if name == "write_record":
        return mb.write_record(ctx.runtime_root, key, args[0], now="NOW")
    if name == "live_records":
        return mb.live_records(ctx.runtime_root, key)
    if name == "abandoned_records":
        return mb.abandoned_records(ctx.runtime_root, key, work_item)
    if name == "retire_abandoned":
        return mb._retire_abandoned(ctx.runtime_root, key, work_item)
    function = getattr(mb, PRIVATE.get(name, name), None)
    if name in ("worktree_state", "committed_state", "title_problem"):
        return function(ctx, *args)
    if name in ("find_acceptance_commit", "approval_commits", "declared_title"):
        return plain(function(ctx, work_item, *args))
    if name == "policy_snapshot":
        return function(repo_policy.read_committed_policy(ctx.repo_root, args[0]))
    record = mb.read_record(ctx.runtime_root, key, work_item)
    if name == "read_record":
        return record
    if name == "step":
        head = gitrepo.head_state(ctx.repo_root)
        return {"outcome": plain(mb._on_bound_branch(ctx, key, record, head, None)), "events": events}
    head = gitrepo.head_state(ctx.repo_root)
    if name == "observe_branch":
        return function(ctx, key, record, head, sync=args[0])
    if name == "excluded_prs":
        return [list(item) for item in mb.excluded_prs(ctx.runtime_root, key, record).items()]
    if name in ("merge_step", "verified_squash"):
        pr = mb._verified_pr(ctx, record, args[0])
        return plain(function(ctx, key, record, head, pr) if name == "merge_step"
                     else function(ctx, record, pr, *args[1:]))
    if name in ("discover_on_branch", "readiness", "close_out_on_branch"):
        return plain(function(ctx, key, record, head))
    if name in ("discover", "release_wait", "ensure_pushed"):
        return plain(function(ctx, key, record, *args))
    if name == "unmerged_commits_gate":
        return plain(function(ctx, record, args[0], from_trunk=args[1]))
    if name in ("gate_merged_before_acceptance", "abandon_problems"):
        return plain(function(ctx, record, head))
    return plain(function(ctx, record, *args))


# -------------------------------------------------------------------- the scene

class Scene(release_wrappers.Scene):
    MODULE, OP, WATCH = "branch_wrappers", "milestone_branch.call", "runtime"
    #: The key of the repository, and the fields of a record that say where it is.
    key = "key"
    place = {"common_dir": "/elsewhere/.git", "worktree_root": "/elsewhere", "remote_url": f"{URL}.git"}

    def __init__(self, root, real, names):
        super().__init__(root, real, names)
        self.policy["milestone_branches"]["enabled"] = True
        self.policy["release"]["enabled"] = False
        self.forge = self.root / "forge.json"

    @staticmethod
    def changes(entry):
        """Whether a process can change something outside the runtime root."""
        words = entry["argv"][:2] if entry["program"] == "gh" else [release_wrappers.gitops.subcommand(entry["argv"])]
        return words[-1] in ("push", "fetch", "switch", "merge", "create", "ready", "edit")

    def load(self):
        if self.forge.exists():
            return json.loads(self.forge.read_text("utf-8"))
        return {"next": 1, "prs": [], "runs": []}

    def store(self, data):
        self.forge.write_text(json.dumps(data), "utf-8")

    def act(self, action):
        if isinstance(action, list) or "land" in action:
            return super().act(action)
        filled = self.fill(action)
        for name in ("items", "bind", "record", "change", "accept", "pr", "edit", "merge", "run", "origin", "name"):
            if name in filled:
                return getattr(self, f"do_{name}")(filled)
        return super().act(action)

    # ---- the repository and the records

    def do_items(self, action):
        path = self.root / "repo" / STATE
        if "raw" in action:
            text = action["raw"]
        else:
            state = json.loads(path.read_text("utf-8")) if path.exists() else {"work_items": {}}
            for name, fields in action["items"].items():
                if fields is None:
                    del state["work_items"][name]
                else:
                    state["work_items"].setdefault(name, {"parent_work_item_id": None}).update(fields)
            if "active" in action:
                state["active_work_item_id"] = action["active"]
            text = json.dumps(state, indent=2) + "\n"
        self.write({"write": f"repo/{STATE}", "text": text})

    def do_bind(self, action):
        name, branch = action["bind"], f"milestone/{action['bind']}"
        point = action.get("at") or self.git("repo", "rev-parse", "HEAD").strip()
        raw = self.git("repo", "show", f"{point}:.workflow-controller/policy.json")
        if action.get("switch", True):
            self.git("repo", "switch", "-q", "-c", branch)
        self.do_record({"record": f"{name}.json", "json": {
            "schema_version": 1, "work_item_id": name,
            "repository": {**self.place, "remote": "origin", "forge_repository": REPOSITORY},
            "policy": {"sha256": hashlib.sha256(raw.encode("utf-8")).hexdigest(), "raw": raw, "snapshot": json.loads(raw)},
            "trunk": "main", "branch": branch, "branch_point": point, "workflow_base_commit": point,
            "binding_generation": 1, "state": "BRANCH_BOUND", "pr": None, "superseded_prs": [], "merged_head": None,
            "last_observation": None, "updated_at": "SCENE", **action.get("more", {})}})

    @property
    def bindings(self):
        return f"runtime/repositories/{self.key}/milestones"

    def do_record(self, action):
        if action.get("json", "") is None:
            os.unlink(self.root / self.bindings / action["record"])
            return
        text = action["text"] if "text" in action else json.dumps(action["json"], indent=2, sort_keys=True) + "\n"
        self.write({"write": f"{self.bindings}/{action['record']}", "text": text})

    def do_change(self, action):
        path = f"{action['change']}.json"
        record = json.loads((self.root / self.bindings / path).read_text("utf-8"))
        self.do_record({"record": path, "json": {**record, **action["more"]}})

    def do_accept(self, action):
        name = action["accept"]
        self.do_items({"items": {name: {"phase": "MILESTONE_COMPLETE"}}, "active": None})
        trailer = f"\nWorkflow-Work-Item: {name}\n" if action.get("trailer", True) else ""
        super().act({"commit": "repo", "as": action["as"], "message": f"Accept {name}\n{trailer}"})

    # ---- the forge

    def commit_of(self, branch):
        return self.git("origin.git", "rev-parse", "-q", "--verify", f"refs/heads/{branch}", check=False).strip()

    def do_pr(self, action):
        data = self.load()
        number = action["pr"].get("number", data["next"])
        head = action["pr"].get("headRefName", "milestone/m1")
        pr = {"number": number, "state": "OPEN", "isDraft": True, "headRefName": head, "headRefOid": self.commit_of(head),
              "baseRefName": "main", "isCrossRepository": False, "url": f"{URL}/pull/{number}", "mergedAt": None,
              "mergeCommit": None, "title": "m1", "body": "", "checks": None, **action["pr"]}
        data["prs"].append(pr)
        data["next"] = max(data["next"], number + 1)
        self.store(data)

    def do_edit(self, action):
        data = self.load()
        pr = next(pr for pr in data["prs"] if pr["number"] == action["edit"])
        # A pull request that closes keeps the head that it has.
        pr["headRefOid"] = own_view(self, pr)["headRefOid"]
        pr.update({name: value for name, value in action.items() if name != "edit"})
        self.store(data)

    def do_run(self, action):
        data = self.load()
        number = action.get("id", 100 + len(data["runs"]))
        data["runs"] = [run for run in data["runs"] if run["databaseId"] != number]
        data["runs"].append({
            "databaseId": number, "workflowName": "Main", "status": action.get("status", "completed"),
            "conclusion": action.get("conclusion", ""), "attempt": action.get("attempt", 1),
            "url": f"{URL}/actions/runs/{number}", "headSha": action["run"]})
        if "file" in action:
            data["runs"][-1].update(file=action["file"], workflowName="Release")
        self.store(data)

    def do_name(self, action):
        folder, rev = action["of"]
        self.names[action["name"]] = self.git(folder, "rev-parse", rev).strip()

    def do_merge(self, action):
        data = self.load()
        pr = next(pr for pr in data["prs"] if pr["number"] == action["merge"])
        method = action.get("method", "merge")
        subject = action.get("subject", f"{pr['title']} (#{pr['number']})")
        found = merge(self, pr, method, f"{subject}\n\n{pr['body']}")
        if found is None:
            raise SystemExit(f"setup: {action}: a conflict")
        self.store(data)
        self.names[action["as"]] = found

    # ---- commits in the bare repository

    def plumbing(self, *args, index=None, env=None):
        """The real Git in the bare repository, with an index of its own."""
        return self.git("origin.git", *args, more={**({"GIT_INDEX_FILE": str(index)} if index else {}), **(env or {})})

    def commit_tree(self, tree, parents, message, env=None):
        who = {"GIT_AUTHOR_NAME": "GitHub", "GIT_AUTHOR_EMAIL": "noreply@example.invalid",
               "GIT_COMMITTER_NAME": "GitHub", "GIT_COMMITTER_EMAIL": "noreply@example.invalid"}
        self.write({"write": "message", "text": message})
        parents = [word for parent in parents for word in ("-p", parent)]
        return self.plumbing("commit-tree", tree, *parents, "-F", str(self.root / "message"),
                             env={**who, **(env or {})}).strip()

    def do_origin(self, action):
        branch, index = action["origin"], self.root / "index"
        index.unlink(missing_ok=True)
        old = action.get("from") or self.commit_of(branch) or self.commit_of("main")
        self.plumbing("read-tree", old, index=index)
        for path, text in action.get("files", {}).items():
            if text is None:
                self.plumbing("update-index", "--force-remove", path, index=index)
                continue
            self.write({"write": "blob", "text": text})
            blob = self.plumbing("hash-object", "-w", str(self.root / "blob")).strip()
            self.plumbing("update-index", "--add", "--cacheinfo", f"100644,{blob},{path}", index=index)
        tree = self.plumbing("write-tree", index=index).strip()
        found = self.commit_tree(tree, [old], action.get("message", f"change {action['as']}\n"))
        self.plumbing("update-ref", f"refs/heads/{branch}", found)
        self.names[action["as"]] = found

    def state(self):
        lines = super().state()
        folder, own = self.root / "runtime", self.root / "runtime/repositories" / self.key
        for path in sorted(path for path in folder.rglob("*") if path.is_file()):
            text = path.read_text("utf-8", "backslashreplace")
            for line in text.splitlines() if path.suffix == ".jsonl" else [text]:
                lines.append(f"{path.relative_to(own if path.is_relative_to(own) else folder)}: {folded(line)}")
        data = self.load()
        lines += [f"pull request {json.dumps(pr, sort_keys=True, ensure_ascii=False)}" for pr in data["prs"]]
        return lines


def folded(text):
    """A record on one line, without the policy that never changes."""
    try:
        record = json.loads(text)
    except ValueError:
        return repr(text)
    if isinstance(record, dict) and isinstance(record.get("policy"), dict):
        kept = json.dumps(record["policy"], sort_keys=True).encode("utf-8")
        record["policy"] = hashlib.sha256(kept).hexdigest()[:16]
    # Written with sorted keys and an indentation of two, or not as the Controller writes it.
    form = "" if text == json.dumps(json.loads(text), indent=2, sort_keys=True) + "\n" else " (another form)"
    sort = text != json.dumps(json.loads(text), sort_keys=True)
    return json.dumps(record, sort_keys=sort, ensure_ascii=False) + (form if sort else "")


# --------------------------------------------------------------- the model of gh

def merge(scene, pr, method, message):
    """Merges in the bare repository; None is a conflict. Changes `pr`."""
    base, head = scene.commit_of(pr["baseRefName"]), own_view(scene, pr)["headRefOid"]
    index = scene.root / "index"
    index.unlink(missing_ok=True)
    fork = scene.git("origin.git", "merge-base", base, head).strip()
    scene.plumbing("read-tree", "-i", "-m", "--aggressive", fork, base, head, index=index)
    if scene.plumbing("ls-files", "--unmerged", index=index):
        return None
    tree = scene.plumbing("write-tree", index=index).strip()
    if method == "rebase":
        name, email, date, message = scene.git("origin.git", "log", "-1", "--format=%an%x00%ae%x00%ad%x00%B", "--date=raw",
                                               head).split("\0")
        env = {"GIT_AUTHOR_NAME": name, "GIT_AUTHOR_EMAIL": email, "GIT_AUTHOR_DATE": date}
        found = scene.plumbing("commit-tree", tree, "-p", base, "-m", message.rstrip("\n"), env=env).strip()
    else:
        found = scene.commit_tree(tree, [base, head] if method == "merge" else [base], message)
    scene.plumbing("update-ref", f"refs/heads/{pr['baseRefName']}", found)
    pr.update(state="MERGED", headRefOid=head, mergedAt="2026-01-02T00:00:00Z", mergeCommit={"oid": found})
    return found


def own_view(scene, pr):
    view = {name: pr.get(name) for name in PR_FIELDS.split(",")}
    if pr["state"] == "OPEN":
        view["headRefOid"] = scene.commit_of(pr["headRefName"]) or pr["headRefOid"]
        view["mergeStateStatus"] = pr.get("mergeStateStatus") or ("DRAFT" if pr["isDraft"] else "CLEAN")
    else:
        view["mergeStateStatus"] = "UNKNOWN"
    return view


def read(scene, data, pr):
    """What a read of the pull request shows."""
    view = own_view(scene, pr)
    if "shown" in pr and pr.get("reads", 1) > 0:
        view.update(pr["shown"])
        if "reads" in pr:
            pr["reads"] -= 1
            scene.store(data)
    return view


def run_gh(scene, argv):
    """The answer of `gh`, and its effect. Only what `forge` sends is known."""
    unknown = show(err=f"the model of gh does not know {argv}\n", status=release_wrappers.gitops.FAILED)
    if argv[0] == "release":
        return release_wrappers.run_gh(scene, argv)
    if argv[-2:] != ["--repo", REPOSITORY]:
        return unknown
    data = scene.load()
    group, verb, *rest = argv[:-2]
    if (group, verb) == ("run", "list"):
        options = dict(zip(rest[::2], rest[1::2]))
        if options["--branch"] != "main" or options["--event"] != "push" or options["--workflow"] not in (
                "main.yml", "release.yml"):
            return unknown
        fields = options["--json"].split(",")
        runs = [{name: run[name] for name in fields} for run in data["runs"]
                if run["headSha"] == options["--commit"] and run.get("file", "main.yml") == options["--workflow"]]
        return show(json.dumps(runs[::-1]) + "\n")
    if group != "pr":
        return unknown
    if verb == "list":
        if rest[0] != "--head" or rest[2:6] != ["--state", "all", "--json", PR_FIELDS]:
            return unknown
        return show(json.dumps([read(scene, data, pr) for pr in data["prs"][::-1] if pr["headRefName"] == rest[1]]) + "\n")
    if verb == "create":
        options = dict(zip(rest[1::2], rest[2::2]))
        if rest[0] != "--draft" or set(options) != {"--head", "--base", "--title", "--body"}:
            return unknown
        head, base = options["--head"], options["--base"]
        if any(pr["state"] == "OPEN" and pr["headRefName"] == head for pr in data["prs"]):
            return show(err="a pull request already exists\n", status=1)
        count = scene.git("origin.git", "rev-list", "--count", f"refs/heads/{base}..refs/heads/{head}", check=False)
        if count.strip() in ("", "0"):
            return show(err=f"GraphQL: No commits between {base} and {head} (createPullRequest)\n", status=1)
        scene.do_pr({"pr": {"headRefName": head, "baseRefName": base, "title": options["--title"], "body": options["--body"]}})
        return show(f"{URL}/pull/{data['next']}\n")
    pr = next((pr for pr in data["prs"] if str(pr["number"]) == rest[0]), None)
    if pr is None:
        return show(err="GraphQL: Could not resolve to a PullRequest\n", status=1)
    if verb == "view" and rest[1:] == ["--json", PR_FIELDS]:
        return show(json.dumps(read(scene, data, pr)) + "\n")
    if verb == "checks" and rest[1:] == ["--json", "name,state,bucket"]:
        if pr["checks"] is None:
            return show(err=f"no checks reported on the '{pr['headRefName']}' branch\n", status=1)
        buckets = [bucket for _, bucket in pr["checks"]]
        checks = [{"name": name, "state": bucket.upper(), "bucket": bucket} for name, bucket in pr["checks"]]
        return show(json.dumps(checks) + "\n", status=1 if "fail" in buckets else 8 if "pending" in buckets else 0)
    if pr["state"] == "MERGED" and verb == "merge":
        return show(err=f"! Pull request {REPOSITORY}#{pr['number']} was already merged\n")
    if pr["state"] != "OPEN":
        return show(err=f"Pull request #{pr['number']} is closed\n", status=1)
    if verb == "ready" and len(rest) == 1:
        pr["isDraft"] = False
        out = ""
    elif verb == "edit":
        for flag, value in zip(rest[1::2], rest[2::2]):
            pr[{"--title": "title", "--body": "body"}[flag]] = value
        out = pr["url"] + "\n"
    elif verb == "merge" and [rest[1], rest[2], rest[4], rest[6]] == ["--squash", "--match-head-commit", "--subject",
                                                                      "--body"] and len(rest) == 8:
        view = own_view(scene, pr)
        if pr["isDraft"]:
            return show(err="GraphQL: Pull Request is still a draft (mergePullRequest)\n", status=1)
        if view["headRefOid"] != rest[3]:
            return show(err="GraphQL: Head branch was modified. Review and try the merge again. (mergePullRequest)\n",
                        status=1)
        if view["mergeStateStatus"] not in ("CLEAN", "HAS_HOOKS"):
            return show(err=f"X Pull request #{pr['number']} is not mergeable\n", status=1)
        if merge(scene, pr, "squash", f"{rest[5]}\n\n{rest[7]}") is None:
            return show(err=f"X Pull request #{pr['number']} is not mergeable: a conflict\n", status=1)
        out = ""
    else:
        return unknown
    scene.store(data)
    return show(out)


if __name__ == "__main__":
    release_wrappers.run_as_script(release_wrappers.main, sys.argv[1:], Scene)
