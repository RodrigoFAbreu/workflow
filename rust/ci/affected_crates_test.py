import json
import subprocess
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import affected_crates as ac  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
DEPS = ac.workspace_dependencies(ROOT / "rust" / "crates")
DIRS = ac.crate_dirs(ROOT / "rust" / "crates")


class AffectedCratesTest(unittest.TestCase):
    def run_for(self, *paths):
        return ac.affected(list(paths), DEPS, DIRS)

    def test_the_real_workspace_graph(self):
        self.assertEqual(DEPS["workflow-core"], set())
        for name in ("workflow", "workflow-manager", "workflow-controller"):
            self.assertEqual(DEPS[name], {"workflow-core"})

    def test_a_leaf_crate_alone(self):
        self.assertEqual(self.run_for("rust/crates/workflow-manager/src/main.rs"),
                         {"crates": ["workflow-manager"], "all": False})

    def test_core_pulls_in_its_dependents(self):
        self.assertEqual(self.run_for("rust/crates/workflow-core/src/lib.rs")["crates"],
                         ["workflow", "workflow-controller", "workflow-core", "workflow-manager"])

    def test_a_workspace_file_means_all(self):
        for path in ("rust/Cargo.toml", "rust/Cargo.lock", "rust/rust-toolchain.toml",
                     "rust/deny.toml", "rust/ci/affected_crates.py", "rust/parity/parity.py",
                     ".github/workflows/rust.yml"):
            with self.subTest(path=path):
                result = self.run_for(path)
                self.assertTrue(result["all"])
                self.assertEqual(result["crates"], sorted(DEPS))

    def test_nothing_under_rust_means_empty(self):
        self.assertEqual(self.run_for("docs/README.md", "payload/x", ".github/workflows/ci.yml",
                                      "rust/README.md"),
                         {"crates": [], "all": False})

    def test_transitive_dependents(self):
        deps = {"a": set(), "b": {"a"}, "c": {"b"}, "d": set()}
        dirs = {n: n for n in deps}
        self.assertEqual(ac.affected(["rust/crates/a/x"], deps, dirs)["crates"], ["a", "b", "c"])

    def test_the_cli_all_flag(self):
        out = subprocess.run([sys.executable, str(Path(ac.__file__)), "--all"],
                             capture_output=True, text=True, check=True).stdout
        self.assertEqual(json.loads(out), {"crates": sorted(DEPS), "all": True})


if __name__ == "__main__":
    unittest.main()
