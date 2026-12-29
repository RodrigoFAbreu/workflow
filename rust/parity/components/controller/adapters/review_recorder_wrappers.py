#!/usr/bin/env python3
"""Run the recorder against an installed Workflow or a scripted interpreter."""
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path
from unittest import mock

import review_recorder_fixture as fixture
from contract_wrappers import BASIS, document, made, plain

DRIVER = "controller_review_recorder_driver.py"
PIN = {"bundle_id": "d" * 64, "review_content_id": "e" * 64, "recorded_at": "2026-11-07T08:30:00Z"}
DECISION = document("next-action", {
    "row": "fixture", "basis": BASIS, "snapshot": {}, "disposition": "blocked",
    "action": None, "satisfied_by": None, "alternatives": [],
    "reason": {"code": "fixture", "text": "fixture", "remedy": None},
})


def recorder(name, *args, **options):
    from controller import review_recorder

    if name == "driver_source":
        return review_recorder.driver_source().encode("utf-8")
    if name == "causes":
        return review_recorder.CAUSES
    args = list(args)
    args[0] = Path(args[0])
    if name in ("record", "carry_state"):
        args[-1] = Path(args[-1])
    fake = os.environ.get("RECORDER_INTERPRETER")
    if not fake:
        return plain(getattr(review_recorder, name)(*args, **options))
    # Python uses its own interpreter; Rust discovers the same stub on PATH.
    sys.setrecursionlimit(3000)
    with mock.patch.object(sys, "executable", fake):
        return plain(getattr(review_recorder, name)(*args, **options))


INTERPRETER = r'''
import hashlib, json, os, sys, time
from pathlib import Path
if sys.argv[1] == "-I":
    print(*sys.version_info[:2])
    print(sys.argv[0], end="")
    raise SystemExit(0)

private = Path(sys.argv[4])
scripts = private.parent
protocol = private.name == "workflow_protocol.py"
native = scripts / "workflow"
seen = {
    "script": private.name,
    "dir": scripts.name,
    "private": scripts.parent == Path(os.environ["WORKFLOW_CONTROLLER_QUERY_DIR"]),
    "script_sha256": hashlib.sha256(private.read_bytes()).hexdigest(),
    "args": [Path(arg).name if arg.startswith("/") else arg for arg in sys.argv[5:]],
    "real_index": "GIT_INDEX_FILE" not in os.environ,
    "native_handoff": "WORKFLOW_PRIVATE_EXECUTABLE" in os.environ,
    "native": {"mode": oct(native.stat().st_mode & 0o777), "bytes": native.read_bytes().hex()}
              if native.is_file() else None,
}
with Path("../runner.jsonl").open("a") as log:
    print(json.dumps(seen), file=log)

answer = json.loads(Path("../runner.json").read_bytes())["protocol" if protocol else "driver"]
if "change" in answer:
    path, source = answer["change"]
    Path(path).write_text(source)
if "remove" in answer:
    Path(answer["remove"]).unlink()
if answer.get("wait"):
    time.sleep(20)
sys.stdout.buffer.write(bytes.fromhex(answer["out"]))
sys.stderr.buffer.write(bytes.fromhex(answer["err"]))
raise SystemExit(answer["exit"])
'''


def executable(path, text):
    path.write_text(text, encoding="utf-8")
    path.chmod(0o755)
    return path


def response(spec):
    def as_bytes(data):
        data = made(data)
        return (data if isinstance(data, str) else json.dumps(data)).encode("utf-8")

    out = bytes.fromhex(spec["out_hex"]) if "out_hex" in spec else as_bytes(spec.get("out", ""))
    return {**spec, "out": out.hex(), "err": as_bytes(spec.get("err", "")).hex(), "exit": spec.get("exit", 0)}


class Scene:
    def __init__(self, base, command):
        self.base = base
        self.root = base / "target"
        self.kept = base / "kept"
        self.command = command
        self.fake = base / "fake/python3"
        self.log = base / "runner.jsonl"
        self.payload = base / "payload.json"
        self.verdict = base / "verdict.md"

    def restore(self):
        shutil.rmtree(self.root)
        shutil.copytree(self.kept, self.root, symlinks=True)

    def call(self, name, *args, fake=False, **options):
        request = {"op": "review_recorder.call", "args": [name, *map(str, args)], "kwargs": options}
        env = os.environ.copy()
        if fake:
            env.update(RECORDER_INTERPRETER=str(self.fake), WORKFLOW_PRIVATE_EXECUTABLE="/inherited")
            env["PATH"] = str(self.fake.parent) + os.pathsep + env["PATH"]
        run = subprocess.run(self.command, cwd=self.base, input=json.dumps(request).encode(),
                             capture_output=True, timeout=60, env=env)
        if run.returncode or run.stderr:
            raise AssertionError(f"{name}: side exited {run.returncode}: {run.stderr!r}")
        return run.stdout

    def frame(self, raw):
        text = raw.decode("utf-8")
        text = re.sub(r"workflow-controller-query-[a-zA-Z0-9_]+", "<PRIVATE>", text)
        for actual, label in ((str(self.base / "bin/python3"), "<PYTHON>"), (str(self.base), "<ROOT>"),
                              (sys.executable, "<PYTHON>")):
            text = text.replace(actual, label)
        print(text)

    def check(self, stage):
        raw = self.call("check", self.root, stage, fixture.WID)
        self.frame(raw)
        assert raw.startswith(b"#json\n")
        return json.loads(raw.partition(b"\n")[2])

    def record(self, stage, values, text, *, identity=None):
        self.verdict.write_text(text, encoding="utf-8")
        raw = self.call("record", self.root, stage, fixture.WID, self.verdict,
                        state_identity=fixture.identity(self.root) if identity is None else identity,
                        digests=values["digests"])
        self.frame(raw)
        assert raw.startswith(b"#json\n")
        return json.loads(raw.partition(b"\n")[2])

    def edit_item(self, edit):
        state = fixture.state(self.root)
        edit(state["work_items"][fixture.WID])
        fixture.write_json(self.root / fixture.STATE, state)

    def report(self):
        print(json.dumps(fixture.snapshot(self.root)))

    def program(self, name, text):
        return executable(self.base / name, "#!/bin/sh\n" + text + "\n")

    def hooks(self, *names):
        hooks = self.root / ".git/hooks"
        hooks.mkdir(exist_ok=True)
        for name in names:
            self.program(f"target/.git/hooks/{name}", f"echo {name} >> ../hook-ran")

    def writes(self, stage, status, *, large=False, hooks=False):
        before = fixture.snapshot(self.root)
        checked = self.check(stage)
        assert checked["ok"] and fixture.snapshot(self.root) == before
        values = checked["values"]
        assert values["digests"] == fixture.digests(self.root)
        text = fixture.compose(values, status)
        if stage == "plan":
            assert values["gate"]["requires_distinct"]
            assert "Reviewer model: anthropic/claude-test" in text
            assert "Reviewer model:" not in fixture.compose(values, status, model=None)
        if large:
            text = fixture.compose(values, status, filler=" " + "x" * (1024 * 1024 - len(text.encode()) - 64))
        if hooks:
            self.hooks("pre-commit", "prepare-commit-msg", "commit-msg", "post-commit", "reference-transaction")
            operator = self.base / "operator.gitconfig"
            operator.write_text('[hook "marker"]\n\tevent = post-commit\n\tcommand = echo configured >> ../hook-ran\n')
        with mock.patch.dict(os.environ, {"GIT_CONFIG_GLOBAL": str(operator)} if hooks else {}):
            result = self.record(stage, values, text)
        assert result["ok"], result
        assert (self.root / fixture.FEEDBACK).read_bytes() == text.encode()
        assert not (self.base / "hook-ran").exists()
        if stage == "implementation" and status == "REVISE":
            head = fixture.git(self.root, "rev-parse", "HEAD").strip()
            assert result["values"]["committed"] == head
            assert fixture.git(self.root, "show", "--format=", "--name-only", "HEAD").split() == [fixture.STATE]
            assert not fixture.git(self.root, "status", "--porcelain")
            assert fixture.git(self.root, "show", "-s", "--format=%B", "HEAD").strip().endswith("Workflow-Work-Item: wi-1")
            if not hooks:
                self.frame(self.call("commit_pending", self.root, fixture.WID))
        self.report()
        found = fixture.snapshot(self.root)
        written = fixture.written(self.root)
        self.restore()
        fixture.workflow(self.root, fixture.IN_PLACE, stage, status, fixture.TIME, str(values["round"]),
                         str(self.verdict), "yes")
        assert fixture.snapshot(self.root) == found, "the in-place command left different bytes or history"
        assert fixture.written(self.root) == written
        print("matches in-place Workflow writers")

    def guards(self, stage, test):
        root = self.root
        if test == "round":
            self.edit_item(lambda entry: entry["review_round_counts"][stage].update(local=4))
        elif test in ("wrong-phase", "external", "applying"):
            phases = {"wrong-phase": "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW",
                      "external": "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW", "applying": "APPLYING_REVIEW_FEEDBACK"}
            self.edit_item(lambda entry: entry.update(phase=phases[test]))
        elif test == "rejected":
            (root / fixture.AREA / "REJECTED").write_text("withdrawn\n")
        elif test == "foreign":
            self.edit_item(lambda entry: entry.pop("feedback_layout"))
            shutil.rmtree(root / fixture.AREA / "feedback", ignore_errors=True)
            flat = root / ".ai-review/feedback"
            flat.mkdir(exist_ok=True)
            (flat / "REVIEW_FEEDBACK.md").write_text("# Review Decision\n\nStatus: REVISE\nWork item: another-item\n")
        elif test == "bundle":
            manifest = root / fixture.AREA / "current/MANIFEST.md"
            manifest.write_text(manifest.read_text().replace("bundle_id: ", "bundle_id: 0", 1))
        elif test in ("interface-function", "interface-parameter"):
            path = root / "scripts/workflow_state.py"
            source = path.read_text()
            head = source.index("def record_local_plan_review(")
            old, new = ("record_local_plan_review(", "record_local_plan_review_renamed(") if test.endswith("function") else (
                "    verdict_text: str | None = None,\n", "    verdict_body: str | None = None,\n")
            assert old in source[head:]
            path.write_text(source[:head] + source[head:].replace(old, new, 1))
            managed = fixture.managed(root)
            managed["scripts/workflow_state.py"]["sha256"] = hashlib.sha256(path.read_bytes()).hexdigest()
            fixture.install(root, managed, "2.29.22")
        elif test == "staged":
            (root / "stray.txt").write_text("x\n")
            fixture.git(root, "add", "stray.txt")
        elif test == "index-hook":
            self.hooks("post-index-change")
        else:
            raise AssertionError(test)
        before = fixture.snapshot(root)
        raw = self.call("check", root, stage, fixture.WID)
        self.frame(raw)
        assert fixture.snapshot(root) == before
        self.report()

    def before_record(self, stage, test):
        values = self.check(stage)["values"]
        status = "APPROVE" if stage == "plan" else "REVISE"
        text = fixture.compose(values, status)
        identity = fixture.identity(self.root)
        if test == "malformed":
            text = text.replace("Status: APPROVE", "Status: APPROVE\nReview scope: changes")
        elif test == "header":
            text = text.replace(values["bundle_id"], "0" * 64)
        elif test == "stale":
            self.edit_item(lambda entry: entry.update(state_revision=entry["state_revision"] + 1))
        elif test == "script":
            path = self.root / "scripts/workflow_backlog.py"
            path.write_text(path.read_text() + "\n# changed\n")
        elif test == "stage-file":
            (self.root / "stray.txt").write_text("x\n")
            fixture.git(self.root, "add", "stray.txt")
            identity = fixture.identity(self.root)
        elif test == "repository-hook":
            fixture.git(self.root, "config", "hook.planted.event", "post-commit")
            fixture.git(self.root, "config", "hook.planted.command", "true")
        elif test == "stray-state":
            self.edit_item(lambda entry: entry.update(technical_review_block_pins=[PIN]))
            identity = fixture.identity(self.root)
        else:
            raise AssertionError(test)
        self.verdict.write_text(text, encoding="utf-8")
        before = fixture.snapshot(self.root)
        self.frame(self.call("record", self.root, stage, fixture.WID, self.verdict, state_identity=identity,
                             digests=values["digests"]))
        if test == "stray-state":
            assert fixture.state(self.root)["work_items"][fixture.WID]["phase"] == "APPLYING_REVIEW_FEEDBACK"
            assert (self.root / fixture.FEEDBACK).read_bytes() == text.encode()
            assert fixture.snapshot(self.root)["history"] == before["history"]
            self.report()
            self.edit_item(lambda entry: entry.update(technical_review_block_pins=[]))
            self.frame(self.call("commit_pending", self.root, fixture.WID))
            assert fixture.snapshot(self.root)["history"] != before["history"]
        else:
            assert fixture.snapshot(self.root) == before
        self.report()

    def pending(self, test):
        checked = self.check("implementation")["values"]
        self.verdict.write_text(fixture.compose(checked, "REVISE"), encoding="utf-8")
        fixture.workflow(self.root, fixture.IN_PLACE, "implementation", "REVISE", fixture.TIME, str(checked["round"]),
                         str(self.verdict), "no")
        assert fixture.STATE in fixture.git(self.root, "status", "--porcelain")
        if test == "signing":
            signer = self.program("signer", "echo ran >> ../signer-ran; exit 1")
            fixture.git(self.root, "config", "commit.gpgsign", "true")
            fixture.git(self.root, "config", "gpg.program", str(signer))
        if test == "refused":
            self.edit_item(lambda entry: entry.update(technical_review_block_pins=[PIN]))
        before = fixture.snapshot(self.root)
        self.frame(self.call("commit_pending", self.root, fixture.WID, digests=checked["digests"]))
        if test == "refused":
            self.frame(self.call("commit_pending", self.root, fixture.WID, digests={"scripts/workflow_state.py": "0"}))
            assert fixture.snapshot(self.root) == before
        else:
            assert fixture.git(self.root, "show", "--format=", "--name-only", "HEAD").split() == [fixture.STATE]
            assert not fixture.git(self.root, "status", "--porcelain")
            assert "gpgsig" not in fixture.git(self.root, "cat-file", "-p", "HEAD")
            assert not (self.base / "signer-ran").exists()
            after = fixture.snapshot(self.root)
            self.frame(self.call("commit_pending", self.root, fixture.WID))
            assert fixture.snapshot(self.root) == after
        self.report()

    def carry(self, test):
        fixture.workflow(self.root, '''
config = json.loads((root / "docs/ai-workflow/WORKFLOW_CONFIG.json").read_bytes())
ws.state_transaction(root, lambda state: ws.route_work_item(
    state, config, work_item_id="wi-2", work_item_type="product", work_item_kind="product",
    plan_path="docs/ai-workflow/wi-2-PLAN.md", registry_path="docs/ai-workflow/registry/wi-2-registry.json",
    plan_revision=1, now="2026-11-07T08:30:00Z", repo_root=root))
''')
        state = fixture.state(self.root)
        original = state["work_items"][fixture.WID]
        carried = {**original, "last_transition": "2026-11-09T09:09:09Z"}
        fixture.write_json(self.payload, {"before": original, "after": carried})
        if test == "moved":
            self.edit_item(lambda entry: entry.update(last_transition="2026-11-09T01:01:01Z"))
        else:
            state["active_work_item_id"] = fixture.WID
            fixture.write_json(self.root / fixture.STATE, state)
        before = fixture.snapshot(self.root)
        self.frame(self.call("carry_state", self.root, fixture.WID, self.payload))
        if test == "moved":
            self.frame(self.call("carry_state", self.root, fixture.WID, self.payload,
                                 digests={"scripts/workflow_state.py": "0"}))
            assert fixture.snapshot(self.root) == before
        else:
            assert fixture.state(self.root) == {**state, "work_items": {**state["work_items"], fixture.WID: carried}}
            after = fixture.snapshot(self.root)
            self.frame(self.call("carry_state", self.root, fixture.WID, self.payload))
            assert fixture.snapshot(self.root) == after
        self.report()

    def scripted_setup(self):
        fixture.init(self.root)
        scripts = self.root / "scripts"
        scripts.mkdir()
        (scripts / "workflow_protocol.py").write_text("# Scripted protocol\n")
        (scripts / DRIVER).write_text("# Replaced by the recorder\n")
        executable(scripts / "workflow", "#!/bin/sh\necho native\n")
        fixture.install(self.root, {
            f"scripts/{name}": {"sha256": hashlib.sha256((scripts / name).read_bytes()).hexdigest()}
            for name in ("workflow_protocol.py", DRIVER, "workflow")
        }, "2.29.22")
        (self.root / "README.md").write_text("scripted target\n")
        fixture.commit(self.root, "fixture")
        self.fake.parent.mkdir()
        executable(self.fake, f"#!{sys.executable}\n" + INTERPRETER)

    def scripted(self, spec):
        name = spec.get("call", "check")
        stage = spec.get("stage", "plan")
        wid = spec.get("wid", fixture.WID)
        managed = fixture.managed(self.root)
        digests = fixture.digests(self.root)
        options = spec.get("options", {}).copy()
        if name == "record":
            options.setdefault("state_identity", "sha256:aa")
            options.setdefault("digests", digests)
        if spec.get("no_protocol"):
            del managed["scripts/workflow_protocol.py"]
            fixture.install(self.root, managed, "2.29.22")
        if "missing" in spec:
            (self.root / spec["missing"]).unlink()
        if spec.get("bad_record"):
            (self.root / ".workflow-manager/installation.json").write_text("{")
        protocol = {"out": DECISION, **spec.get("protocol", {})}
        driver = spec.get("driver", {"out": {"ok": True}})
        fixture.write_json(self.base / "runner.json", {"driver": response(driver), "protocol": response(protocol)})
        self.log.unlink(missing_ok=True)
        args = [self.root, stage, wid] if name in ("check", "record") else [self.root, wid]
        if name in ("record", "carry_state"):
            args.append(self.verdict if name == "record" else self.payload)
        self.frame(self.call(name, *args, fake=True, **options))
        print(self.log.read_text().strip() if self.log.exists() else "no interpreter call")
        assert not any((self.base / "tmp").iterdir())


def main(argv):
    os.umask(0o022)
    scene_file, release_scripts, delimiter, *command = argv
    assert delimiter == "--"
    spec = json.loads(Path(scene_file).read_bytes())
    base = Path(os.environ["HOME"]).resolve() / "scene"
    (base / "tmp").mkdir(parents=True)
    (base / "bin").mkdir()
    (base / "gitconfig").write_text("")
    (base / "bin/python3").symlink_to(sys.executable)
    executable(base / "bin/date", "#!/bin/sh\nprintf '%s\\n' 2026-11-07T09:00:00Z\n")
    os.environ.update(
        TMPDIR=str(base / "tmp"), PATH=str(base / "bin") + os.pathsep + os.environ["PATH"],
        GIT_CONFIG_GLOBAL=str(base / "gitconfig"), GIT_CONFIG_NOSYSTEM="1",
        GIT_AUTHOR_NAME="Recorder", GIT_COMMITTER_NAME="Recorder",
        GIT_AUTHOR_EMAIL="recorder@example.invalid", GIT_COMMITTER_EMAIL="recorder@example.invalid",
        GIT_AUTHOR_DATE="2026-11-07T09:00:00+00:00", GIT_COMMITTER_DATE="2026-11-07T09:00:00+00:00",
    )
    scene = Scene(base, command)
    kind = spec["kind"]
    if kind == "source":
        sys.stdout.buffer.write(scene.call("driver_source"))
        return
    if kind == "causes":
        scene.frame(scene.call("causes"))
        return
    if kind == "scripted":
        scene.scripted_setup()
    else:
        stage = spec["stage"]
        fixture.build(scene.root, Path(release_scripts), stage)
    shutil.copytree(scene.root, scene.kept, symlinks=True)
    for row in spec["calls"]:
        print(f"== {json.dumps(row, ensure_ascii=False)}")
        if kind == "scripted":
            scene.scripted(row)
        elif kind == "writes":
            scene.writes(stage, **row)
        elif kind in ("guards", "before_record"):
            getattr(scene, kind)(stage, row)
        else:
            getattr(scene, kind)(row)
        scene.restore()


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(main, sys.argv[1:])
