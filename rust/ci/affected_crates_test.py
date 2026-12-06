import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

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
        self.assertEqual(DEPS["workflow-core"], set())
        for name in ("workflow", "workflow-manager", "workflow-controller"):
            self.assertEqual(DEPS[name], {"workflow-core"})
        self.assertEqual(DEPS["workflow-pyast"], set())
        self.assertEqual(DIRS["workflow-core"], "rust/crates/workflow-core")

    def test_a_leaf_crate_alone(self):
        self.assertEqual(self.run_for("rust/crates/workflow-manager/src/main.rs"),
                         {"crates": ["workflow-manager"], "all": False})

    def test_core_pulls_in_its_dependents(self):
        self.assertEqual(self.run_for("rust/crates/workflow-core/src/lib.rs")["crates"],
                         ["workflow", "workflow-controller", "workflow-core", "workflow-manager"])

    def test_pyast_alone(self):
        # workflow-pyast depends on nothing and nothing depends on it yet (D-017).
        self.assertEqual(self.run_for("rust/crates/workflow-pyast/src/lexer.rs"),
                         {"crates": ["workflow-pyast"], "all": False})

    def test_a_workspace_file_means_all(self):
        for path in ("rust/Cargo.toml", "rust/Cargo.lock", "rust/rust-toolchain.toml",
                     "rust/deny.toml", "rust/rustfmt.toml", "rust/clippy.toml",
                     "rust/.cargo/config.toml", "rust/ci/affected_crates.py",
                     "rust/parity/parity.py", ".github/workflows/rust.yml"):
            with self.subTest(path=path):
                self.assertEqual(self.run_for(path), {"crates": ALL, "all": True})

    def test_nothing_under_rust_means_empty(self):
        self.assertEqual(self.run_for("docs/README.md", "payload/x", ".github/workflows/ci.yml",
                                      "rust/README.md", "rust/.gitignore", "rust/docs/a.md"),
                         {"crates": [], "all": False})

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
