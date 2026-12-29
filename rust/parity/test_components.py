"""Components: discovery, isolation of fingerprints and selection, shards, audit and stamps.

The repository tests copy the harness into a small Git repository holding a synthetic Workflow
and the components `alpha` and `beta`, whose wheels are served from a local directory. `cargo`,
`rustc` and the Rust binaries are stubs."""
import contextlib
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import textwrap
import unittest
import zipfile
from pathlib import Path
from statistics import median
from types import SimpleNamespace
from unittest.mock import patch

import actions_runs
import components
import fingerprint
import oracle
import parity
import parity_ci
import recordings
import regenerate_shard_costs
import stamp_recordings
import test_actions_runs as actions_fixtures
from test_changed import git
from test_fingerprint import example_fingerprint

HERE = Path(__file__).resolve().parent
WORKFLOW_SHARDS = [str(i) for i in range(1, 11)]
WORKFLOW_JOBS = [f"parity ({i})" for i in WORKFLOW_SHARDS]
CRATES = {"workflow": ["workflow-core"], "workflow-core": ["workflow-pyast"], "workflow-pyast": [],
          "alpha-crate": ["workflow-core"], "beta-crate": []}
#: Both sides print the same line but for the build id, which the component normalizes.
PYTHON_SIDE = "import sys, {name}_tool\nprint({name}_tool.greet(sys.argv[1]), 'build=7')\n"
RUST_SIDE = "#!/bin/sh\necho \"{name} says $1 build=9\"\n"


def write(path, text, mode=None):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    if mode:
        path.chmod(mode)


def make_wheel(directory, name, text):
    """A published wheel beside its SHA256SUMS, and the pin that names them."""
    directory.mkdir(parents=True, exist_ok=True)
    wheel = directory / f"{name}_tool-1.0.0-py3-none-any.whl"
    with zipfile.ZipFile(wheel, "w") as out:
        out.writestr(f"{name}_tool/__init__.py", text)
        out.writestr(f"{name}_tool-1.0.0.dist-info/METADATA", f"Name: {name}-tool\nVersion: 1.0.0\n")
    write(directory / "SHA256SUMS", f"{oracle.file_digest(wheel)}  {wheel.name}\n{'0' * 64}  {name}_tool-1.0.0.tar.gz\n")
    with tempfile.TemporaryDirectory() as tmp:
        oracle.extract_wheel(wheel, Path(tmp) / "tree")
        tree = oracle.scripts_digest(Path(tmp) / "tree")
    return {"kind": "wheel", "repository": "owner/" + name, "tag": "v1.0.0", "tree_sha256": tree,
            "assets": {p.name: oracle.file_digest(p) for p in (wheel, directory / "SHA256SUMS")}}


class Repository:
    """A Git repository with a copy of the harness and synthetic components."""

    def __init__(self, root):
        self.tmp = Path(root).resolve()
        self.root = self.tmp / "repo"
        self.harness = self.root / "rust/parity"
        self.harness.mkdir(parents=True)
        for path in HERE.glob("*.py"):
            if not path.name.startswith("test_"):
                shutil.copy(path, self.harness)
        for name in ("rust/ci/affected_crates.py", "rust/rust-toolchain.toml",
                     ".github/workflows/rust.yml", ".github/workflows/ci.yml"):
            (self.root / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(HERE.parents[1] / name, self.root / name)
        write(self.root / "rust/Cargo.toml", "[workspace]\n")
        write(self.root / "payload/file", "payload\n")
        self.stubs()
        self.workflow()
        self.component("alpha", ["alpha-crate"])
        git(self.root, "init", "-qb", "main")
        self.base = self.commit("base")

    def stubs(self):
        metadata = {"packages": [
            {"name": name, "manifest_path": str(self.root / f"rust/crates/{name}/Cargo.toml"),
             "dependencies": [{"name": dep, "path": "x"} for dep in needs],
             "targets": [{"name": name.replace("-crate", "-cli"), "kind": ["bin"]}]}
            for name, needs in CRATES.items()]}
        write(self.tmp / "bin/cargo", f"#!/bin/sh\ncat <<'JSON'\n{json.dumps(metadata)}\nJSON\n", 0o755)
        write(self.tmp / "bin/rustc", "#!/bin/sh\necho rustc stub\n", 0o755)
        for name in CRATES:
            write(self.root / f"rust/crates/{name}/src/lib.rs", "// source\n")
        write(self.root / ".gitignore", "/rust/target\n")

    def workflow(self):
        for name in ("adapters", "fixtures", "tools", "cases/_sio"):
            write(self.harness / name / "file.txt", name + "\n")
        write(self.harness / "defects/_shared.toml", "")
        write(self.harness / "shard-costs.json", '{"wf-1": 5}')
        self.manifest(self.harness)
        assets = self.tmp / "assets/workflow"
        script = self.tmp / "scripts/wf.py"
        write(script, "print('workflow build=7')\n")
        script.chmod(0o644)
        assets.mkdir(parents=True)
        write(assets / "workflow-1.0.0.manifest.json", "{}\n")
        with tarfile.open(assets / "workflow-1.0.0.tar.gz", "w:gz") as tar:
            tar.add(script, "workflow-1.0.0/payload/scripts/wf.py")
        digests = {p.name: oracle.file_digest(p) for p in sorted(assets.iterdir())}
        write(assets / "SHA256SUMS", "".join(f"{v}  {k}\n" for k, v in digests.items()))
        digests["SHA256SUMS"] = oracle.file_digest(assets / "SHA256SUMS")
        write(self.harness / "oracle.json", json.dumps({
            "tag": "v1.0.0", "assets": digests, "scripts_sha256": oracle.scripts_digest(script.parent)}))
        for i in range(1, 5):
            self.case(self.harness, f"wf-{i}", ["{PYTHON}", "{WF}/scripts/wf.py"], ["{RUST_TARGET}/workflow"])
        write(self.root / "rust/target/debug/workflow", "#!/bin/sh\necho workflow build=7\n", 0o755)

    @staticmethod
    def manifest(folder):
        recordings.write_manifest(folder / "recording-env.json", recordings.EMPTY)

    @staticmethod
    def case(folder, cid, python, rust, **fields):
        write(folder / "cases" / cid / "case.json", json.dumps({
            "id": cid, "kind": "cli", "argv": {"python": python, "rust": rust}, **fields}))

    def component(self, name, crates, shards=1):
        folder = self.harness / "components" / name
        write(folder / "component.json", json.dumps({"shards": shards, "crates": crates}))
        self.manifest(folder)
        self.wheel(name, f"def greet(who):\n    return '{name} says ' + who\n")
        shutil.copytree(HERE / "adapters", folder / "adapters",
                        ignore=lambda _, names: [n for n in names if n != "py_call.py"])
        write(folder / "fixtures/side.py", "import sys\nsys.path.insert(0, sys.argv.pop(1))\n"
              + PYTHON_SIDE.format(name=name))
        write(folder / "normalizers.py", 'NORMALIZERS = {"build-id": r"build=[0-9]+"}\n')
        write(folder / "defects/base.toml", f'[[defect]]\nid = "X-1"\ncases = ["{name}-2"]\ndescription = "d"\n')
        write(folder / "README.md", "notes\n")
        for i in (1, 2):
            self.case(folder, f"{name}-{i}", ["{PYTHON}", "{COMPONENT}/fixtures/side.py", "{ORACLE}", str(i)],
                      ["{RUST_TARGET}/%s-cli" % name, str(i)], **({"defect": "X-1"} if i == 2 else {}),
                      normalize=[{"name": "build-id", "where": "stdout:re:says"}])
        write(self.root / f"rust/target/debug/{name}-cli", RUST_SIDE.format(name=name), 0o755)
        return folder

    def wheel(self, name, text):
        write(self.harness / f"components/{name}/oracle.json",
              json.dumps(make_wheel(self.tmp / "assets" / name, name, text)))

    def commit(self, message):
        git(self.root, "add", "-A")
        git(self.root, "commit", "-qm", message)
        return self.head()

    def head(self):
        return subprocess.check_output(["git", "-C", str(self.root), "rev-parse", "HEAD"], text=True).strip()

    def change(self, path, text="changed\n"):
        """Commit one changed file on top of HEAD; returns the new commit."""
        write(self.root / path, text)
        return self.commit(path)

    def run(self, script, *args, code=0, **env):
        clean = {k: v for k, v in os.environ.items()
                 if k not in ("CI", "TZ", "RUSTUP_TOOLCHAIN") and not k.startswith(("GITHUB_", "PARITY_", "GH_"))}
        done = subprocess.run([sys.executable, "-B", str(self.harness / script), *map(str, args)], cwd=self.root,
                              env={**clean, "PATH": f"{self.tmp / 'bin'}:{os.environ['PATH']}",
                                   "RUNNER_TEMP": str(self.tmp), **env}, capture_output=True, text=True)
        if done.returncode != code:
            raise AssertionError(f"{script} {args}: exit {done.returncode}\n{done.stdout}\n{done.stderr}")
        return done

    def ensure(self, *names):
        for name in names:
            self.run("oracle.py", "ensure", "--component", name, "--from-dir", self.tmp / "assets" / name)

    def record(self):
        for name, component in components.discover(self.harness).items():
            self.ensure(name)
            self.run("parity.py", "record", component.cases)

    def digests(self):
        """{component: its fingerprint's repository inputs}."""
        return {name: {**{field: fingerprint.input_digest(self.root, paths)
                          for field, paths in fingerprint.inputs(component, self.root).items()},
                       "oracle_scripts": fingerprint.oracle_digest(component, self.root)}
                for name, component in components.discover(self.harness).items()}

    def selected(self, base, name):
        """(every, case ids) that a main push selects for a component."""
        folder = self.harness if name == "workflow" else self.harness / "components" / name
        out = self.tmp / "selected"
        done = self.run("parity.py", "changed", base, "HEAD", folder / "cases", "--out", out)
        return done.stdout.strip() == "all", out.read_text().split()

    def jobs(self):
        """The parity job names of the matrix."""
        return [f"parity ({job['label']})"
                for job in json.loads(self.run("components.py", "matrix").stdout)["include"]]


class RepositoryTest(unittest.TestCase):
    def setUp(self):
        self.enterContext(patch.dict(os.environ, {"PARITY_PYTHON_TREE": "oracle"}))
        self.repo = Repository(self.enterContext(tempfile.TemporaryDirectory()))


class IsolationTest(RepositoryTest):
    def test_adding_beta_touches_no_other_component(self):
        repo = self.repo
        before = repo.digests()
        self.assertEqual(repo.jobs(), [*WORKFLOW_JOBS, "parity (alpha 1)"])
        repo.component("beta", ["beta-crate"], shards=2)
        repo.commit("add beta")
        after = repo.digests()
        self.assertEqual({name: after[name] for name in before}, before)
        for name in before:
            self.assertEqual(repo.selected(repo.base, name), (False, []))
        self.assertEqual(repo.selected(repo.base, "beta"), (True, ["beta-1", "beta-2"]))
        self.assertEqual(repo.jobs(), [*WORKFLOW_JOBS, "parity (alpha 1)", "parity (beta 1)", "parity (beta 2)"])
        # Deleting it again selects nothing either.
        base = repo.head()
        shutil.rmtree(repo.harness / "components/beta")
        repo.commit("remove beta")
        self.assertEqual(repo.selected(base, "workflow"), (False, []))
        self.assertEqual(repo.selected(base, "alpha"), (False, []))

    def test_a_change_in_alpha_selects_only_alpha(self):
        repo = self.repo
        repo.component("beta", ["beta-crate"])
        repo.ensure("alpha")
        base = repo.commit("add beta")
        everything, partly = (True, ["alpha-1", "alpha-2"]), {
            "defects/base.toml": (False, []), "component.json": (False, []),  # only a line break: the same content
            "tools/gen.py": (False, []), "fixtures/side.py": (False, ["alpha-1", "alpha-2"])}
        fields = {"adapters/new.py": "adapters_and_wrappers", "normalizers.py": "parity_and_normalizers",
                  "defects/base.toml": "defects", "oracle.json": "harness_and_gate",
                  "component.json": "harness_and_gate", "tools/gen.py": "harness_and_gate",
                  "fixtures/side.py": "fixtures", "cases/_helper/x": "fixtures"}
        for path, field in fields.items():
            with self.subTest(path=path):
                before = repo.digests()
                if path == "oracle.json":
                    repo.wheel("alpha", "def greet(who):\n    return 'other'\n")
                    repo.commit("repin")
                    repo.ensure("alpha")
                else:
                    text = (repo.harness / "components/alpha" / path)
                    repo.change(f"rust/parity/components/alpha/{path}",
                                (text.read_text() if text.exists() else "") + "\n")
                after = repo.digests()
                changed = {(name, key) for name in after for key in after[name] if after[name][key] != before[name][key]}
                self.assertEqual(changed, {("alpha", field)} | (
                    {("alpha", "oracle_scripts")} if path == "oracle.json" else set()))
                self.assertEqual(repo.selected(base, "alpha"), partly.get(path, everything))
                self.assertEqual(repo.selected(base, "workflow"), (False, []))
                self.assertEqual(repo.selected(base, "beta"), (False, []))
                base = repo.head()

    def test_alphas_own_case_stamp_and_inert_files(self):
        repo = self.repo
        before = repo.digests()
        folder = "rust/parity/components/alpha/"
        base = repo.base
        for path, text, expected in (
                ("cases/alpha-1/expected/stdout", "x", (False, ["alpha-1"])),
                ("README.md", "x", (False, [])), ("test_alpha.py", "", (False, [])),
                ("cases/shared.txt", "x", (True, ["alpha-1", "alpha-2"])),
                ("recording-env.json", json.dumps({
                    "source": {"run_id": "1"}, "fingerprints": {"f": {}},
                    "stamps": {"alpha-2": {"fingerprint": "f"}}}), (False, ["alpha-2"])),
                ("recording-env.json", "not json", (True, ["alpha-1", "alpha-2"]))):
            with self.subTest(path=path, expected=expected):
                head = repo.change(folder + path, text)
                self.assertEqual(repo.selected(base, "alpha"), expected)
                self.assertEqual(repo.selected(base, "workflow"), (False, []))
                base = head
        self.assertEqual(repo.digests(), before)

    def test_shared_workflow_owned_and_stray_paths(self):
        repo, base = self.repo, self.repo.base
        everything = {"workflow": (True, ["wf-1", "wf-2", "wf-3", "wf-4"]), "alpha": (True, ["alpha-1", "alpha-2"])}
        nothing = {"workflow": (False, []), "alpha": (False, [])}
        only_workflow = {**nothing, "workflow": everything["workflow"]}
        for path, selected in (
                ("rust/parity/parity.py", everything), ("rust/parity/components.py", everything),
                (".github/workflows/rust.yml", everything), (".github/workflows/ci.yml", everything),
                ("rust/ci/affected_crates.py", everything), ("rust/parity/unknown.txt", everything),
                ("rust/parity/unknown/file", everything),
                ("rust/parity/oracle.json", only_workflow), ("rust/parity/fixtures/f", only_workflow),
                ("rust/parity/shard-costs.json", only_workflow),
                ("rust/parity/tools/x.py", nothing), ("payload/file", nothing),
                ("rust/parity/cases/wf-2/expected/x", {**nothing, "workflow": (False, ["wf-2"])}),
                ("rust/parity/README.md", nothing), ("rust/parity/test_x.py", nothing),
                ("rust/crates/workflow-core/src/lib.rs", nothing), ("docs/x.md", nothing),
                ("rust/parity/components/stray", everything),
                ("rust/parity/components/Bad/component.json", everything),
                ("rust/parity/components/nospec/x", everything)):
            with self.subTest(path=path):
                target = repo.root / path
                kept = target.read_text() if target.exists() else None
                write(target, (kept or "") + "\n# changed\n")
                head = repo.commit(path)
                if path in ("rust/parity/components/stray", "rust/parity/components/Bad/component.json",
                            "rust/parity/components/nospec/x"):
                    # Selected as every case, and the discovery refuses the tree outright.
                    self.assertIn("ERROR", repo.run("components.py", "matrix", code=1).stderr)
                    self.assertIn("ERROR", repo.run("oracle.py", "ensure", code=1).stderr)
                for name, expected in selected.items():
                    self.assertEqual(repo.selected(base, name), expected, name)
                git(repo.root, "revert", "--no-edit", head)
                base = repo.head()

    def test_binaries_belong_to_a_declared_crate(self):
        repo = self.repo
        self.assertEqual(repo.run("components.py", "binaries").stdout.split(), ["alpha-cli", "workflow"])
        self.assertEqual(repo.run("components.py", "binaries", "--component", "alpha").stdout.split(), ["alpha-cli"])
        write(repo.harness / "components/alpha/component.json", '{"shards": 1, "crates": ["beta-crate"]}')
        self.assertIn("no crate it declares builds the binary alpha-cli",
                      repo.run("components.py", "binaries", code=1).stderr)

    def test_component_tests_run_with_the_harness_importable(self):
        repo = self.repo
        body = "import unittest, parity\nclass T(unittest.TestCase):\n    def test(self):\n        self.assertTrue(%s)\n"
        write(repo.harness / "components/alpha/test_alpha.py", body % True)
        self.assertIn("component tests: alpha", repo.run("components.py", "test").stdout)
        write(repo.harness / "components/alpha/test_alpha.py", body % False)
        repo.run("components.py", "test", code=1)


class EndToEndTest(RepositoryTest):
    """Shards and verdict as rust.yml runs them, with stub Rust binaries."""

    def setUp(self):
        super().setUp()
        self.repo.record()
        self.repo.base = self.repo.commit("record")
        self.reports = self.repo.tmp / "reports"

    def env(self, event, ref):
        return {"GITHUB_EVENT_NAME": event, "GITHUB_REF": ref, "GITHUB_RUN_ID": "42",
                "GITHUB_SHA": self.repo.head()}

    def pipeline(self, event="push", ref="refs/heads/main", *flags):
        """Run the matrix's shards; returns the function that runs the verdict."""
        shutil.rmtree(self.reports, ignore_errors=True)
        env = self.env(event, ref)
        found = components.discover(self.repo.harness)
        flags = [*flags, "--audit", json.dumps(dict.fromkeys(found, "green"))]
        for job in json.loads(self.repo.run("components.py", "matrix").stdout)["include"]:
            out = self.repo.tmp / f"out-{job['id']}"
            out.unlink(missing_ok=True)
            self.repo.run("parity_ci.py", "shard", self.reports, "--component", job["component"], "--shard",
                          f"{job['shard']}/{job['shards']}", *flags, **env, GITHUB_OUTPUT=str(out))

        def verdict(code=0):
            out, self.summary = self.repo.tmp / "verdict", self.repo.tmp / "summary"
            for path in (out, self.summary):
                path.write_text("")
            done = self.repo.run("parity_ci.py", "verdict", self.reports, *flags, code=code, **env,
                                 GITHUB_OUTPUT=str(out), GITHUB_STEP_SUMMARY=str(self.summary))
            self.stdout = done.stdout
            return dict(line.split("=") for line in out.read_text().splitlines()) if code == 0 else done.stderr
        return verdict

    def report(self, name):
        return json.loads((self.reports / name).read_text())

    def shard_full(self, shard):
        return (self.repo.tmp / f"out-{shard}").read_text().strip()

    def test_every_component_runs_full_live(self):
        verdict = self.pipeline("schedule")
        self.assertEqual(sorted(p.name for p in self.reports.glob("*.json")),
                         sorted(f"{command}-{shard}.json" for command in ("both", "check")
                                for shard in (*WORKFLOW_SHARDS, "alpha-1")))
        both = self.report("both-alpha-1.json")
        self.assertEqual(both["component"], "alpha")
        self.assertEqual(both["live"], dict.fromkeys(("alpha-1", "alpha-2"), "forced-full"))
        self.assertEqual(both["summary"], {"PASS": 2})
        self.assertNotEqual(both["fingerprint"]["id"], self.report("both-1.json")["fingerprint"]["id"])
        self.assertEqual(self.report("both-1.json")["component"], "workflow")
        self.assertEqual({self.shard_full(s) for s in (*WORKFLOW_SHARDS, "alpha-1")}, {"full=true"})
        self.assertEqual(verdict(), {"full": "true", "proof": "false"})

    def test_the_verdict_refuses_missing_repeated_and_unknown_reports(self):
        verdict = self.pipeline("schedule")
        path = self.reports / "both-alpha-1.json"
        text = path.read_text()
        path.unlink()
        self.assertIn("missing parity reports", verdict(code=1))
        path.write_text(text)
        write(self.reports / "again.json", text)
        self.assertIn("unexpected or repeated shard report", verdict(code=1))
        for field, value, error in (("shard", "2/2", "unexpected or repeated"), ("component", "gamma", "unknown component"),
                                    ("component", None, "unknown component")):
            write(self.reports / "again.json", json.dumps({**json.loads(text), field: value}))
            self.assertIn(error, verdict(code=1))
        (self.reports / "again.json").unlink()
        report = json.loads(text)
        del report["component"]  # an alpha report passed off as the Workflow's
        path.write_text(json.dumps(report))
        self.assertIn("unexpected or repeated", verdict(code=1))
        path.write_text(text)
        verdict()

    def test_a_pull_request_of_one_component_runs_no_live_workflow_case(self):
        repo = self.repo
        side = "rust/parity/components/alpha/fixtures/side.py"
        for changes, live in (
                ({"rust/crates/alpha-crate/src/lib.rs": "// changed\n"}, {}),
                ({"rust/parity/components/alpha/cases/alpha-1/note": "x"}, {"alpha-1": "own-directory"}),
                ({side: (repo.root / side).read_text() + "\n",
                  "rust/parity/components/alpha/cases/alpha-2/note": "x"},
                 {"alpha-1": "changed-input", "alpha-2": "own-directory"})):
            with self.subTest(changes=list(changes)):
                for path, text in changes.items():
                    write(repo.root / path, text)
                repo.commit("alpha only")
                verdict = self.pipeline("pull_request", "refs/pull/1/merge")
                checked = {}
                for shard in components.workflow().indexes:
                    self.assertEqual(self.report(f"both-{shard}.json")["live"], {})
                    checked.update((cid, status) for cid, status, _ in self.report(f"check-{shard}.json")["cases"])
                self.assertEqual(checked, dict.fromkeys(("wf-1", "wf-2", "wf-3", "wf-4"), "PASS"))
                self.assertEqual(self.report("both-alpha-1.json")["live"], live)
                self.assertEqual(verdict()["full"], "false")
                # Alpha's whole corpus ran live here when its shared input changed, so nothing asks for more.
                self.assertNotIn("a force_full run", self.stdout + self.summary.read_text())

    def test_a_shared_change_asks_for_a_full_run_of_the_workflow_only(self):
        self.repo.change("rust/parity/new-input.txt")
        self.assertEqual(self.pipeline("pull_request", "refs/pull/1/merge")()["full"], "false")
        self.assertIn("::warning title=Full parity run needed::workflow: a force_full run", self.stdout)
        self.assertNotIn("alpha: a force_full run", self.stdout)
        self.assertEqual(self.report("both-alpha-1.json")["live"], dict.fromkeys(("alpha-1", "alpha-2"), "changed-input"))

    def test_push_and_pull_request_select_per_component(self):
        self.repo.change("rust/parity/components/alpha/cases/alpha-1/note", "x")
        verdict = self.pipeline("pull_request", "refs/pull/1/merge")
        self.assertEqual(self.report("both-alpha-1.json")["live"], {"alpha-1": "own-directory"})
        self.assertEqual(self.report("both-1.json")["live"], {})
        self.assertEqual(verdict()["full"], "false")
        verdict = self.pipeline("push", "refs/heads/main", "--base", self.repo.base)
        self.assertEqual(self.report("both-alpha-1.json")["live"], {"alpha-1": "own-directory"})
        self.assertEqual(self.report("both-1.json")["live"], {})
        self.assertEqual(verdict()["full"], "false")
        self.assertEqual(self.pipeline("push")()["full"], "true")  # no green commit before it: everything ran live

    def test_a_proof_dispatch_runs_other_components_in_full_only(self):
        # The proof itself compiles the standard library, so only alpha's shard runs here.
        env = self.env("workflow_dispatch", "refs/heads/main")
        self.repo.run("parity_ci.py", "shard", self.reports, "--component", "alpha", "--shard", "1/1",
                      "--bytecode-proof", "--audit", '{"alpha":"green"}',
                      **env, PARITY_BYTECODE="1")
        report = self.report("both-alpha-1.json")
        self.assertEqual((report["bytecode"], set(report["live"].values())), (False, {"forced-full"}))
        self.assertNotIn("outputs", report)
        self.assertFalse((self.reports / "bytecode").exists())

    def test_a_failing_rust_binary_and_a_foreign_oracle_fail(self):
        write(self.repo.root / "rust/target/debug/alpha-cli", "#!/bin/sh\necho wrong\n", 0o755)
        self.repo.run("parity_ci.py", "shard", self.reports, "--component", "alpha", "--shard", "1/1", "--force-full",
                      "--audit", '{"alpha":"green"}', code=1, **self.env("workflow_dispatch", "refs/heads/topic"))
        self.assertEqual(self.report("check-alpha-1.json")["summary"], {"FAIL": 2})

    def test_a_component_case_cannot_read_the_workflows_files(self):
        folder = self.repo.harness / "components/alpha"
        for text in ("{PARITY}/fixtures/file.txt", "{WF}/scripts/wf.py"):
            self.repo.case(folder, "alpha-1", ["{PYTHON}", text], None)
            self.assertIn("names the Workflow's files", self.repo.run("parity.py", "list", folder / "cases", code=2).stderr)

    def test_function_case_uses_the_components_adapters_and_oracle(self):
        folder = self.repo.harness / "components/alpha"
        write(folder / "cases/alpha-fn/case.json", json.dumps({
            "id": "alpha-fn", "kind": "function", "args": ["you"],
            "function": {"python": "alpha_tool.greet", "rust_op": "x", "rust_shim": None}}))
        self.repo.run("parity.py", "record", folder / "cases/alpha-fn")
        self.assertEqual((folder / "cases/alpha-fn/expected/stdout").read_text(), "#str\nalpha says you")


class DiscoveryTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.folder = self.root / "components/alpha"
        self.write({"shards": 3, "crates": ["a-crate"]})
        for name in ("oracle.json", "recording-env.json"):
            write(self.folder / name, "{}")
        (self.folder / "cases").mkdir()

    def write(self, spec):
        write(self.folder / "component.json", spec if isinstance(spec, str) else json.dumps(spec))

    def test_no_components_directory_is_only_the_workflow(self):
        shutil.rmtree(self.root / "components")
        found = components.discover(self.root)
        self.assertEqual(list(found), ["workflow"])
        workflow = found["workflow"]
        self.assertEqual([workflow.job(i) for i in workflow.indexes], WORKFLOW_JOBS)
        self.assertEqual([workflow.artifact(i) for i in workflow.indexes], [f"parity-report-{i}" for i in WORKFLOW_SHARDS])
        self.assertEqual(workflow.rel, "rust/parity")
        self.assertEqual(components.workflow().cases, parity.CASES_DIR)
        self.assertEqual(components.workflow().costs, parity.SHARD_COSTS_FILE)
        self.assertEqual(components.workflow().manifest, recordings.MANIFEST)

    def test_paths_and_names(self):
        alpha = components.discover(self.root)["alpha"]
        self.assertEqual((alpha.shards, alpha.crates, alpha.rel), (3, ("a-crate",), "rust/parity/components/alpha"))
        self.assertEqual((alpha.job(3), alpha.artifact(3), alpha.shard_id(3)),
                         ("parity (alpha 3)", "parity-report-alpha-3", "alpha-3"))
        self.assertEqual(alpha.cases, self.folder / "cases")

    def refused(self, pattern=""):
        with self.assertRaisesRegex(ValueError, pattern):
            components.discover(self.root)

    def test_invalid_specs(self):
        good = {"shards": 1, "crates": ["a"]}
        for spec in ({**good, "extra": 1}, {"shards": 1}, [], "{", {**good, "shards": 0}, {**good, "shards": True},
                     {**good, "shards": 17}, {**good, "shards": "1"}, {**good, "crates": []}, {**good, "crates": "a"},
                     {**good, "crates": ["a", "a"]}, {**good, "crates": ["-p x"]}, {**good, "crates": [1]},
                     '{"shards": 1, "shards": 1, "crates": ["a"]}'):
            with self.subTest(spec=spec):
                self.write(spec)
                self.refused()

    def test_missing_files_stray_files_bad_names_and_links(self):
        for name in ("component.json", "oracle.json", "recording-env.json", "cases"):
            with self.subTest(missing=name):
                (self.folder / name).rename(self.root / "aside")
                self.refused("missing")
                (self.root / "aside").rename(self.folder / name)
        components.discover(self.root)
        for name in ("Alpha", "1a", "a_b", "workflow", ".hidden", "a b"):
            with self.subTest(name=name):
                shutil.copytree(self.folder, self.root / "components" / name)
                self.refused("a component name")
                shutil.rmtree(self.root / "components" / name)
        write(self.root / "components/stray", "")
        self.refused("not a component folder")
        (self.root / "components/stray").unlink()
        (self.root / "components/link").symlink_to(self.folder)
        self.refused("not a component folder")

    def test_owner_of_a_directory(self):
        with patch.object(components, "HERE", self.root):
            self.assertEqual(components.owner(self.folder / "cases/x").name, "alpha")
            self.assertEqual(components.owner(self.root / "cases/x").name, "workflow")
            self.assertEqual(components.owner(Path("/tmp/elsewhere")).name, "workflow")
            with self.assertRaises(ValueError):
                components.owner(self.folder / "fixtures")

    def test_uniform_costs_without_a_table(self):
        self.root = self.root.resolve()
        for i in range(5):
            write(self.root / f"components/alpha/cases/c{i}/case.json", json.dumps(
                {"id": f"c{i}", "kind": "cli", "argv": {"python": ["x"], "rust": None}}))
        with patch.object(components, "HERE", self.root):
            cases = parity.discover(str(self.root / "components/alpha/cases"))
        self.assertEqual([[c.id for c in parity.select_shard(cases, (i, 2))] for i in (1, 2)],
                         [["c0", "c2", "c4"], ["c1", "c3"]])
        write(self.folder / "shard-costs.json", '{"c0": 100}')
        write(self.folder / "bad", "")
        self.assertEqual([c.id for c in parity.select_shard(cases, (1, 2), {"c0": 100, "c1": 1})], ["c0", "c4"])
        write(self.folder / "shard-costs.json", "[]")
        with self.assertRaises(parity.HarnessError):
            parity.select_shard(cases, (1, 2))

    def test_normalizers_extend_and_never_replace(self):
        alpha = components.discover(self.root)["alpha"]
        path = self.folder / "normalizers.py"

        def rules(text):
            path.write_text(text)
            parity.component_normalizers.cache_clear()
            return parity.component_normalizers(alpha)

        self.addCleanup(parity.component_normalizers.cache_clear)
        for bad in ('NORMALIZERS = {"pid": "x"}', 'NORMALIZERS = {"py-runtime-exception": "x"}', "x = 1", "1/0",
                    'NORMALIZERS = {"Bad Name": "x"}', 'NORMALIZERS = {"a": "("}', 'NORMALIZERS = {"a": 3}'):
            with self.subTest(bad=bad), self.assertRaises(parity.HarnessError):
                rules(bad)
        found = rules(textwrap.dedent('''
            import re
            NORMALIZERS = {"token": r"tok-[0-9]+",
                           "sorted-list": lambda text: re.subn(r"[a-z],[a-z]", "<pair>", text)}
            '''))
        self.assertFalse((self.folder / "__pycache__").exists())
        ctx = {"root": "/r", "repo": "/p", "rules": found}
        self.assertEqual(parity._norm_lines("token", b"a tok-1 tok-22\ntok-3\n", "a", ctx), (b"a <token> <token>\ntok-3\n", 2))
        self.assertEqual(parity._norm_json("token", b'{"k": "tok-9", "l": "tok-9 "}', "$.*", ctx),
                         (b'{"k": "<token>", "l": "tok-9 "}', 1))
        self.assertEqual(parity._norm_json("sorted-list", b'{"k": "a,b"}', "$.k", ctx), (b'{"k": "<pair>"}', 1))
        use = {"name": "token", "where": "stdout:re:x"}
        self.assertEqual(parity.parse_use("c", use, alpha)["name"], "token")
        for component in (None, components.workflow()):
            with self.assertRaisesRegex(parity.HarnessError, "unknown normalizer"):
                parity.parse_use("c", use, component)


class AuditOutputTest(unittest.TestCase):
    def test_audit_output_is_read_per_component(self):
        self.assertEqual(parity_ci.component_audit('{"workflow":"green","alpha":"red:43"}', "alpha"), "red:43")
        for text in ("", "0", "43", "[]", "{", '{"workflow":"0"}', '{"alpha":0}', '{"alpha":null}',
                     '{"alpha":"0","alpha":"0"}'):
            with self.subTest(text=text):
                self.assertEqual(parity_ci.component_audit(text, "alpha"), "unavailable")


class ComponentAuditTest(unittest.TestCase):
    """The audit rule, one component at a time (test_actions_runs.py covers the Workflow alone)."""

    def setUp(self):
        self.actions = actions_runs.Actions("owner/repo")
        self.alpha = components.Component("alpha", Path("/x"), 2, ("a",))
        self.workflow = components.workflow()

    @staticmethod
    def jobs():
        jobs = actions_fixtures.ActionsTest.unrelated_failure_jobs()
        for i in (1, 2):
            jobs.append({"name": f"caller / parity (alpha {i})", "conclusion": "success",
                         "steps": [{"name": actions_runs.FULL_SHARD_MARKER, "conclusion": "success"}]})
        return jobs

    def ignored(self, jobs):
        return tuple(self.actions.unrelated_to_parity(jobs, c) for c in (self.workflow, self.alpha))

    def test_a_red_run_counts_only_for_the_component_that_failed(self):
        self.assertEqual(self.ignored(self.jobs()), (True, True))
        for name, expected in (("parity (1)", (False, True)), ("parity (alpha 2)", (True, False))):
            for change in ("failure", "missing", "repeated", "unmarked"):
                with self.subTest(name=name, change=change):
                    jobs = self.jobs()
                    job = next(j for j in jobs if j["name"] == "caller / " + name)
                    if change == "failure":
                        job["conclusion"] = "failure"
                    elif change == "missing":
                        jobs.remove(job)
                    elif change == "repeated":
                        jobs.append(dict(job))
                    else:
                        job["steps"] = []
                    self.assertEqual(self.ignored(jobs), expected)

    def test_extra_foreign_and_unreadable_shards(self):
        for name, expected in (("parity (5)", (False, True)), ("parity (alpha 3)", (True, False)),
                               ("parity (beta 1)", (True, True)), ("parity (${{ matrix.label }})", (False, False))):
            with self.subTest(name=name):
                self.assertEqual(self.ignored(self.jobs() + [{"name": name, "conclusion": "failure"}]), expected)

    def test_the_shared_conditions_hold_for_every_component(self):
        for index, step in ((1, 0), (-3, 0)):  # stamp validation; "Require every job"
            jobs = self.jobs()
            jobs[index]["steps"][step]["conclusion"] = "cancelled"
            self.assertEqual(self.ignored(jobs), (False, False))

    def test_a_run_before_the_component_existed_is_red_for_it_only(self):
        self.assertEqual(self.ignored(actions_fixtures.ActionsTest.unrelated_failure_jobs()), (True, False))

    def test_reported_full_reads_historical_and_component_reports(self):
        source = {"run_id": "44", "head_sha": "a" * 40, "event": "schedule", "ref": "refs/heads/main"}

        def reports(name, historical=False):
            shards = getattr(self, name).shards
            for command in ("both", "check"):
                for i in range(1, shards + 1):
                    data = {"command": command, "shard": f"{i}/{shards}", "source": source, "fingerprint": example_fingerprint(),
                            "bytecode": False, "cases": [[f"c{i}", "PASS", 0]], "summary": {"PASS": 1}, "exit_code": 0,
                            "live": {f"c{i}": "forced-full"}}
                    if not historical:
                        data["component"] = name
                    yield f"{name}-{command}-{i}.json", data

        def full(component, *groups, artifacts):
            def download(_, directory):
                for group in groups:
                    for name, data in group:
                        (directory / name).write_text(json.dumps(data))
            jobs = [{"name": component.job(1), "steps": [{"name": "Parity shard"}]}]
            with (patch.object(self.actions, "pages", return_value=[{"name": a, "expired": False} for a in artifacts]),
                  patch.object(self.actions, "download_reports", side_effect=download)):
                return self.actions.reported_full(actions_fixtures.ActionsTest.run_data(44), jobs, component)

        old = [self.workflow.artifact(i) for i in self.workflow.indexes]
        new = old + ["parity-report-alpha-1", "parity-report-alpha-2"]
        self.assertTrue(full(self.workflow, reports("workflow", historical=True), artifacts=old))
        self.assertTrue(full(self.workflow, reports("workflow"), reports("alpha"), artifacts=new))
        self.assertTrue(full(self.alpha, reports("workflow"), reports("alpha"), artifacts=new))
        self.assertIsNone(full(self.alpha, reports("workflow", historical=True), artifacts=old))


class ComponentStampTest(RepositoryTest):
    SOURCE = {"run_id": "42", "event": "workflow_dispatch", "ref": "refs/heads/main"}

    def write_reports(self, head):
        self.reports = self.repo.tmp / "stamp-reports"
        self.reports.mkdir()
        for name, ids in (("workflow", ["wf-1", "wf-2", "wf-3", "wf-4"]), ("alpha", ["alpha-1", "alpha-2"])):
            for command in ("both", "check"):
                data = {"component": name, "command": command, "shard": "1/1", "source": {**self.SOURCE, "head_sha": head},
                        "fingerprint": example_fingerprint(), "bytecode": False, "exit_code": 0,
                        "cases": [[cid, "PASS", 1.5] for cid in ids], "summary": {"PASS": len(ids)}}
                if command == "both":
                    data["live"] = dict.fromkeys(ids, "forced-full")
                write(self.reports / f"{command}-{name}.json", json.dumps(data))

    def stamp(self, *args, code=0):
        out = io.StringIO()
        with (patch.dict(os.environ, {"GITHUB_TOKEN": "", "GH_TOKEN": "", "GITHUB_ACTIONS": ""}),
              contextlib.redirect_stdout(out), contextlib.redirect_stderr(out)):
            self.assertEqual(stamp_recordings.main(["--worktree", str(self.repo.root), *args]), code, out.getvalue())
        return out.getvalue()

    def test_refresh_one_component_and_check_all(self):
        self.write_reports(self.repo.base)
        given = ["--shards", "1", "--run-id", "42", "--head-sha", self.repo.base, "--event", "workflow_dispatch",
                 "--ref", "refs/heads/main", "--offline-reports", str(self.reports)]
        self.stamp("--component", "alpha", *given)
        folder = self.repo.harness / "components/alpha"
        self.assertEqual(set(recordings.load_manifest(folder / "recording-env.json")["stamps"]), {"alpha-1", "alpha-2"})
        self.assertEqual(recordings.load_manifest(self.repo.harness / "recording-env.json"), recordings.EMPTY)
        self.stamp(*given)
        self.assertEqual(len(recordings.load_manifest(self.repo.harness / "recording-env.json")["stamps"]), 4)
        out = self.stamp("--check")
        self.assertIn("recording manifest: 4 current stamps", out)
        self.assertIn("recording manifest (alpha): 2 current stamps", out)
        write(folder / "cases/alpha-1/extra", "x")
        self.assertIn("stale recording stamp", self.stamp("--check", code=1))
        self.assertIn("covers every component", self.stamp("--check", "--component", "alpha", code=1))
        self.assertIn("unknown component", self.stamp("--component", "gamma", *given, code=1))
        self.assertIn("the workflow's", self.stamp("--component", "alpha", "--record-bytecode-proof", "--run-id", "42", code=1))

    def test_a_source_without_the_components_shards_is_refused(self):
        alpha = components.Component("alpha", Path("/x"), 1, ("a",))
        source = {**self.SOURCE, "head_sha": "a" * 40}
        actions = actions_runs.Actions("owner/repo")
        verdict = {"name": "verdict", "steps": [{"name": actions_runs.FULL_MARKER, "conclusion": "success"}]}
        shard = {"name": "parity (alpha 1)", "conclusion": "success",
                 "steps": [{"name": actions_runs.FULL_SHARD_MARKER, "conclusion": "success"}]}
        with (patch.object(actions, "source_run", return_value=({"conclusion": "success"}, source)),
              patch.object(actions, "jobs", return_value=[verdict]) as jobs):
            stamp_recordings.require_verified(actions, source, actions_runs.FULL_MARKER, components.workflow())
            with self.assertRaisesRegex(ValueError, "no full shards of alpha"):
                stamp_recordings.require_verified(actions, source, actions_runs.FULL_MARKER, alpha)
            jobs.return_value = [verdict, shard]
            stamp_recordings.require_verified(actions, source, actions_runs.FULL_MARKER, alpha)

    def test_costs_come_from_the_components_reports(self):
        self.write_reports(self.repo.base)
        self.assertEqual(regenerate_shard_costs.run_costs(self.reports, "alpha"), {"alpha-1": 3000, "alpha-2": 3000})
        self.assertEqual(len(regenerate_shard_costs.run_costs(self.reports)), 4)


class WorkflowFileTest(unittest.TestCase):
    """rust.yml: names, markers and the way values reach the shell."""

    def setUp(self):
        self.text = (HERE.parents[1] / ".github/workflows/rust.yml").read_text("utf-8")

    def test_every_case_of_the_repository_is_in_one_shard(self):
        """The real corpora with their real costs; and a Controller that has grown to 3,100 cases,
        most of them without a measured cost."""
        for name, component in components.discover().items():
            ids = sorted(path.name for path in component.cases.iterdir()
                         if (path / "case.json").is_file())
            self.assertTrue(ids, name)
            costs = parity._read_shard_costs(component)
            grown = [*ids, *(f"new-{i}" for i in range(3100 - len(ids)))]
            for corpus in (ids, grown):
                cases = [SimpleNamespace(id=cid, component=component) for cid in corpus]
                shards = [[case.id for case in parity.select_shard(cases, (i, component.shards), costs)]
                          for i in component.indexes]
                with self.subTest(component=name, cases=len(cases)):
                    self.assertEqual(sorted(cid for shard in shards for cid in shard), sorted(corpus))
                    usual = sorted(costs.values())[len(costs) // 2]
                    loads = [sum(costs.get(cid, usual) for cid in shard) for shard in shards]
                    self.assertLess(max(loads), 1.1 * min(loads))
                    self.assertLess(max(loads) / 4000, 60 * 60)  # four processes, half of the job's time

    def test_the_component_with_the_longest_shards_starts_first(self):
        found = components.discover()
        jobs = components.matrix(found)["include"]
        times = [components.shard_time(found[job["component"]]) for job in jobs]
        self.assertGreater(min(times), 0)
        self.assertEqual(times, sorted(times, reverse=True))
        self.assertEqual(sorted((job["component"], job["shard"]) for job in jobs),
                         sorted((name, index) for name, c in found.items() for index in c.indexes))
        # The estimate is the load that parity.py gives a shard.
        for name, component in found.items():
            costs = parity._read_shard_costs(component)
            cases = [SimpleNamespace(id=path.parent.name, component=component)
                     for path in component.cases.glob("*/case.json")]
            usual = median(costs.values())
            first = sum(costs.get(case.id, usual) for case in parity.select_shard(cases, (1, component.shards), costs))
            self.assertAlmostEqual(components.shard_time(component) / first, 1, delta=0.05, msg=name)

    def test_the_shards_take_the_places_that_the_other_jobs_leave(self):
        self.assertEqual(components.parallel(), 8)
        for jobs, shards in ((8, 1), (7, 1), (0, 1), (9, 2), (14, 7), (15, 8), (100, 8)):
            self.assertEqual(components.parallel(jobs), shards, jobs)

    def test_no_component_is_named_and_the_shard_names_come_from_the_matrix(self):
        self.assertIn("    name: parity (${{ matrix.label }})\n", self.text)
        self.assertIn("          name: parity-report-${{ matrix.id }}\n", self.text)
        for name in components.discover():
            if name != components.WORKFLOW:
                self.assertNotRegex(self.text, r"\b%s\b" % name)
        labels = [job["label"] for job in components.matrix({"workflow": components.workflow()})["include"]]
        self.assertEqual(labels, WORKFLOW_SHARDS)

    def test_every_marker_the_tools_read_is_a_step(self):
        for marker in (actions_runs.FORCE_MARKER, actions_runs.PLAN_MARKER, actions_runs.FULL_MARKER, actions_runs.FULL_SHARD_MARKER,
                       actions_runs.PROOF_MARKER, actions_runs.REQUIRE_STEP, actions_runs.COVERAGE_STEP,
                       "Validate recording stamps", "Parity shard"):
            self.assertEqual(self.text.count(f"- name: {marker}\n"), 1, marker)

    def test_a_cached_build_is_never_newer_than_the_sources(self):
        steps = re.split(r"^      - ", self.text, flags=re.MULTILINE)
        restored = [i for i, step in enumerate(steps) if step.startswith("uses: actions/cache@") and "rust/target" in step]
        self.assertEqual(len(restored), 3)  # checks, python-checks, parity-shim
        for i in restored:
            self.assertIn("run: git ls-files -z -- :/ ':!parity' | xargs -0 touch\n", steps[i + 1])

    def test_no_expression_is_expanded_inside_a_script(self):
        lines, script = self.text.splitlines(), None
        for line in lines:
            indent = len(line) - len(line.lstrip())
            if script is not None and line.strip() and indent <= script:
                script = None
            if line.lstrip("- ").startswith("run:"):
                script = indent
            if script is not None:
                self.assertNotIn("${{", line)

    def test_the_repositorys_components_are_valid(self):
        found = components.discover()
        self.assertEqual(next(iter(found)), "workflow")
        for component in found.values():
            oracle.read_pin(component.pin)
            recordings.load_manifest(component.manifest)
            parity.component_normalizers(component)


if __name__ == "__main__":
    unittest.main()
