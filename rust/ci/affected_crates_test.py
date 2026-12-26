import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import affected_crates as ac  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
DEPS, DIRS = ac.load(ROOT)
ALL = sorted(DEPS)


def git(root, *args):
    subprocess.run(["git", "-C", str(root), "-c", "user.name=t", "-c", "user.email=t@t", *args],
                   check=True, capture_output=True)


class AffectedCratesTest(unittest.TestCase):
    def run_for(self, *paths):
        return ac.affected(list(paths), DEPS, DIRS)

    def test_the_real_workspace_graph(self):
        self.assertEqual(DEPS["workflow-core"], {"workflow-pyast"})
        for name in ("workflow", "workflow-pyvalue"):
            self.assertEqual(DEPS[name], {"workflow-core"})
        self.assertEqual(DEPS["workflow-controller"],
                         {"workflow-core", "workflow-platform", "workflow-pyast", "workflow-pyvalue"})
        self.assertEqual(DEPS["workflow-manager"],
                         {"workflow-core", "workflow-platform", "workflow-pyvalue"})
        self.assertEqual(DEPS["workflow-pyast"], set())
        self.assertEqual(DIRS["workflow-core"], "rust/crates/workflow-core")

    def test_a_leaf_crate_alone(self):
        self.assertEqual(self.run_for("rust/crates/workflow-manager/src/main.rs"),
                         {"crates": ["workflow-manager"], "all": False})

    def test_core_pulls_in_its_dependents(self):
        self.assertEqual(self.run_for("rust/crates/workflow-core/src/lib.rs")["crates"],
                         ["workflow", "workflow-controller", "workflow-core", "workflow-manager",
                          "workflow-platform", "workflow-pyvalue"])

    def test_pyast_pulls_in_core_and_its_dependents(self):
        # workflow-core depends on workflow-pyast (the pyast parity ops, D-017).
        self.assertEqual(self.run_for("rust/crates/workflow-pyast/src/lexer.rs")["crates"], ALL)

    def test_platform_is_apart_from_the_workflow(self):
        # Its HTTPS dependencies must never reach the `workflow` binary or workflow-core.
        # It uses workflow-core's audited system calls (D-020).
        self.assertEqual(DEPS["workflow-platform"], {"workflow-core"})
        for name in ("workflow", "workflow-core", "workflow-pyast"):
            self.assertNotIn("workflow-platform", DEPS[name])
        self.assertEqual(self.run_for("rust/crates/workflow-platform/src/lib.rs")["crates"],
                         ["workflow-controller", "workflow-manager", "workflow-platform"])

    def test_the_trailer_corpus_secret_stays_out_of_the_pull_request_workflows(self):
        # The corpus runs only in trailer-corpus.yml (after a merge, environment-gated):
        # rust.yml and ci.yml, which pull requests run, never name the secret.
        workflows = ROOT / ".github/workflows"
        for name in ("rust.yml", "ci.yml"):
            self.assertNotIn("TRAILER_CORPUS", (workflows / name).read_text(), name)
        corpus = (workflows / "trailer-corpus.yml").read_text()
        triggers = corpus.split("\non:\n", 1)[1].split("\npermissions:", 1)[0]
        self.assertNotIn("pull_request", triggers)
        self.assertIn("    environment: trailer-corpus\n", corpus)

    def test_the_encrypted_trailer_corpus_selects_workflow_core(self):
        got = self.run_for("rust/crates/workflow-core/tests/data/trailer_corpus.jsonl.xz.gpg")
        self.assertIn("workflow-core", got["crates"])
        self.assertFalse(got["all"])

    def test_a_workspace_file_means_all(self):
        for path in ("rust/Cargo.toml", "rust/Cargo.lock", "rust/rust-toolchain.toml",
                     "rust/deny.toml", "rust/rustfmt.toml", "rust/clippy.toml",
                     "rust/.cargo/config.toml", "rust/ci/affected_crates.py",
                     "rust/parity/parity.py", "rust/parity/oracle.json", "rust/coverage/ledger.py",
                     "rust/shadow/test_shadow.py", ".github/workflows/rust.yml"):
            with self.subTest(path=path):
                self.assertEqual(self.run_for(path), {"crates": ALL, "all": True})

    def test_nothing_under_rust_means_empty(self):
        self.assertEqual(self.run_for("docs/README.md", "payload/x", ".github/workflows/ci.yml",
                                      "rust/README.md", "rust/.gitignore", "rust/docs/a.md",
                                      "payload/docs/a.md", "payload/scripts", "scripts",
                                      "scripts.md", "docs/scripts/x.py", "templates/x",
                                      "manifest.json", ".claude/commands/x.md",
                                      "docs/ai-workflow/WORKFLOW_CONFIG.json",
                                      "docs/ai-workflow/WORKFLOW_STATE.json",
                                      "docs/ai-workflow/WORKFLOW_STATE.json.bak"),
                         {"crates": [], "all": False})

    def test_the_python_trees_the_rust_tests_read_select_their_readers(self):
        # workflow-core's gate_policy_tables test regenerates from the installed scripts/.
        # The release source payload/scripts/ has no direct crate readers.
        # workflow-core and every crate that depends on it, directly or not; a crate that
        # does not depend on workflow-core (workflow-pyast) is untouched.
        readers = {"workflow-core"}
        while True:
            more = {name for name, deps in DEPS.items() if deps & readers} - readers
            if not more:
                break
            readers |= more
        expected = {"crates": sorted(readers), "all": False}
        for path in ("scripts/workflow_gate_policy.py", "scripts/sub/x.py",
                     "scripts/workflow_forge.py", "scripts/prepare-ai-review.sh"):
            with self.subTest(path=path):
                result = self.run_for(path)
                self.assertIn("workflow-core", result["crates"])
                self.assertEqual(result, expected)
        self.assertEqual(self.run_for("payload/x", "scripts/x.py", "docs/a.md"), expected)
        self.assertEqual(self.run_for("payload/scripts/workflow_gate_policy.py"),
                         {"crates": [], "all": False})

    def test_the_command_the_controller_writes_for_selects_the_controller(self):
        self.assertEqual(self.run_for("payload/.claude/commands/apply-functional-review.md"),
                         {"crates": ["workflow-controller"], "all": False})

    def test_every_crate_that_reads_outside_rust_is_mapped(self):
        """A crate whose sources reach out of `rust/` (`../../..` from the crate directory) is
        named in EXTERNAL_INPUTS, and every crate named there exists."""
        readers = {c for crates in ac.EXTERNAL_INPUTS.values() for c in crates}
        self.assertLessEqual(readers, set(DEPS))
        reaching = set()
        for name, directory in DIRS.items():
            for source in sorted((ROOT / directory).rglob("*.rs")):
                if "../../.." in source.read_text(encoding="utf-8", errors="replace"):
                    reaching.add(name)
                    break
        self.assertIn("workflow-core", reaching)
        self.assertLessEqual(reaching, readers)
        # The state file is read from a committed snapshot under rust/, never live, so a state
        # commit needs no Rust run (json_golden.rs).
        for directory in DIRS.values():
            for source in sorted((ROOT / directory).rglob("*.rs")):
                self.assertNotIn("../../../docs/", source.read_text(encoding="utf-8",
                                                                     errors="replace"), source)
        self.assertTrue((ROOT / DIRS["workflow-core"] / "tests/data/WORKFLOW_STATE.snapshot.json")
                        .is_file())
        for key in ac.EXTERNAL_INPUTS:
            self.assertFalse(key.startswith("rust/"), key)

    def test_transitive_dependents(self):
        deps = {"a": set(), "b": {"a"}, "c": {"b"}, "d": set()}
        dirs = {n: f"rust/crates/{n}" for n in deps}
        self.assertEqual(ac.affected(["rust/crates/a/x"], deps, dirs)["crates"], ["a", "b", "c"])

    def test_the_cli_all_flag(self):
        out = subprocess.run([sys.executable, str(Path(ac.__file__)), "--all"],
                             capture_output=True, text=True, check=True).stdout
        self.assertEqual(json.loads(out), {"crates": ALL, "all": True})


class ScratchWorkspaceTest(unittest.TestCase):
    """A scratch repository with a real `cargo metadata` and a real git diff."""

    def setUp(self):
        self.root = Path(tempfile.mkdtemp(prefix="affected-"))
        self.addCleanup(shutil.rmtree, self.root, ignore_errors=True)
        self.write("rust/Cargo.toml", '[workspace]\nresolver = "2"\nmembers = ["crates/*"]\n\n'
                   '[workspace.dependencies]\n'
                   'core = { path = "crates/core", package = "core" }\n'
                   'base = { path = "crates/base" }\n')
        self.write("rust/crates/base/Cargo.toml",
                   '[package]\nname = "base"\nversion = "0.0.0"\nedition = "2021"\n')
        self.write("rust/crates/base/src/lib.rs", "")
        self.write("rust/crates/core/Cargo.toml",
                   '[package]\nname = "core"\nversion = "0.0.0"\nedition = "2021"\n')
        self.write("rust/crates/core/src/lib.rs", "")
        # Inherits its dependency from the workspace table.
        self.write("rust/crates/app/Cargo.toml",
                   '[package]\nname = "app"\nversion = "0.0.0"\nedition = "2021"\n\n'
                   '[dependencies]\nbase = { workspace = true }\n')
        self.write("rust/crates/app/src/lib.rs", "")
        self.write("rust/crates/solo/Cargo.toml",
                   '[package]\nname = "solo"\nversion = "0.0.0"\nedition = "2021"\n')
        self.write("rust/crates/solo/src/lib.rs", "")
        self.write("payload/x", "x")
        git(self.root, "init", "-q")
        git(self.root, "add", "-A")
        git(self.root, "commit", "-qm", "base")
        self.deps, self.dirs = ac.load(self.root)

    def write(self, rel, text):
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def test_a_workspace_inherited_path_dependency_is_followed(self):
        self.assertEqual(self.deps["app"], {"base"})
        self.assertEqual(ac.affected(["rust/crates/base/src/lib.rs"], self.deps, self.dirs),
                         {"crates": ["app", "base"], "all": False})
        self.assertEqual(ac.affected(["rust/crates/solo/src/lib.rs"], self.deps, self.dirs)["crates"],
                         ["solo"])

    def changed(self):
        git(self.root, "add", "-A")
        git(self.root, "commit", "-qm", "change")
        return ac.changed_files(self.root, "HEAD^1", "HEAD")

    def test_a_rename_out_of_a_crate_still_counts_the_crate(self):
        git(self.root, "mv", "rust/crates/base/src/lib.rs", "docs_lib.rs")
        changed = self.changed()
        self.assertEqual(sorted(changed), ["docs_lib.rs", "rust/crates/base/src/lib.rs"])
        self.assertEqual(ac.affected(changed, self.deps, self.dirs)["crates"], ["app", "base"])

    def test_a_rename_into_rust_counts(self):
        git(self.root, "mv", "payload/x", "rust/crates/solo/x")
        changed = self.changed()
        self.assertEqual(sorted(changed), ["payload/x", "rust/crates/solo/x"])
        self.assertEqual(ac.affected(changed, self.deps, self.dirs)["crates"], ["solo"])

    def test_a_rename_of_a_workspace_file_out_of_rust_means_all(self):
        git(self.root, "mv", "rust/Cargo.toml", "Cargo.toml.moved")
        self.assertTrue(ac.affected(self.changed(), self.deps, self.dirs)["all"])

    def test_a_non_ascii_path_is_listed_unquoted(self):
        self.write("rust/crates/solo/é.rs", "")
        self.write("rust/é.toml", "")
        changed = self.changed()
        self.assertEqual(sorted(changed), ["rust/crates/solo/é.rs", "rust/é.toml"])
        self.assertTrue(ac.affected(changed, self.deps, self.dirs)["all"])
        self.assertEqual(ac.affected(["rust/crates/solo/é.rs"], self.deps, self.dirs),
                         {"crates": ["solo"], "all": False})

    def test_an_unknown_reader_is_refused(self):
        # The real mapping names workflow-core, which this scratch workspace lacks.
        with self.assertRaisesRegex(ValueError, "workflow-core"):
            ac.affected(["scripts/x.py"], self.deps, self.dirs)
        self.assertEqual(ac.affected(["payload/x"], self.deps, self.dirs),
                         {"crates": [], "all": False})

    def test_a_mapped_input_selects_its_reader_and_dependents_over_a_real_diff(self):
        mapping = {"payload/scripts/": ("base",), "scripts/": ("solo",),
                   "docs/state.json": ("core",)}
        with mock.patch.dict(ac.EXTERNAL_INPUTS, mapping, clear=True):
            self.write("payload/scripts/workflow_state.py", "x")
            self.assertEqual(ac.affected(self.changed(), self.deps, self.dirs),
                             {"crates": ["app", "base"], "all": False})
            # A rename out of a mapped tree still counts it.
            git(self.root, "mv", "payload/scripts/workflow_state.py", "notes.py")
            self.assertEqual(ac.affected(self.changed(), self.deps, self.dirs),
                             {"crates": ["app", "base"], "all": False})
            self.write("scripts/x.py", "x")
            self.write("docs/state.json", "{}")
            self.assertEqual(ac.affected(self.changed(), self.deps, self.dirs),
                             {"crates": ["core", "solo"], "all": False})
            self.write("docs/state.json.bak", "{}")
            self.assertEqual(ac.affected(self.changed(), self.deps, self.dirs),
                             {"crates": [], "all": False})

    def test_the_cli_reads_a_range(self):
        self.write("rust/crates/base/src/new.rs", "")
        git(self.root, "add", "-A")
        git(self.root, "commit", "-qm", "change")
        out = subprocess.run([sys.executable, str(Path(ac.__file__)), "--root", str(self.root),
                              "--base", "HEAD^1", "--head", "HEAD"],
                             capture_output=True, text=True, check=True).stdout
        self.assertEqual(json.loads(out), {"crates": ["app", "base"], "all": False})


if __name__ == "__main__":
    unittest.main()
