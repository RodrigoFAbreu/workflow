"""Every reader of the frozen Python goes through `oracle.frozen_scripts()` (README.md, "Which
Python tree"): the reference steps, the authoring tools, the codegen generators and the Rust tests
must not read the repository's installed `scripts/`, which moves with each Workflow install.

A source scan, no subprocess: a line that joins `scripts` onto a repository path (`REPO /
"scripts"`, `parents[4] / "scripts"`, `R + "/scripts"`, `"/../../../scripts"`, `root.join("scripts/`,
`os.path.join(ROOT, SCRIPTS_DIR)`, `sys.path.insert(0, 'scripts')`) fails unless `ALLOWED` names
it with its reason. An `ALLOWED` entry that no longer matches fails too, so the list stays exact."""
import re
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
RUST = HERE.parent

DIRECT_READS = (
    re.compile(r'/\s*"scripts"'),                       # REPO / "scripts", parents[4] / "scripts"
    re.compile(r'''["']/scripts["']'''),                # R + "/scripts"
    re.compile(r'\.\./scripts\b'),                      # concat!(..., "/../../../scripts")
    re.compile(r'''join\(\s*["']scripts'''),            # root.join("scripts/..."), join("scripts")
    re.compile(r'join\(\s*\w+\s*,\s*SCRIPTS_DIR\b'),    # os.path.join(ROOT, SCRIPTS_DIR)
    re.compile(r'''insert\(\s*0\s*,\s*["']scripts["']'''),  # sys.path.insert(0, 'scripts')
)

_MUTANT_COPY = ("a mutant workspace mirrors the checkout the Rust side builds and runs in, where "
                "{WF} is the checkout; the frozen Python is not read from it")
_FIXTURE_DIR = "the fixture repository's own scripts/ directory, the copy's destination"

#: (path relative to rust/, the stripped line) -> why that reference is not a frozen-source read.
ALLOWED = {
    ("parity/tools/external_review_p5d/run_mutants.py",
     'subprocess.run(["rsync", "-a", "--delete", str(WT / "scripts") + "/", str(WS / "scripts") + "/"], check=True)'):
        _MUTANT_COPY,
    ("parity/tools/protocol_p1/run_mutants.py",
     'subprocess.run(["rsync", "-a", "--delete", str(WT / "scripts") + "/", str(WS / "scripts") + "/"], check=True)'):
        _MUTANT_COPY,
    ("parity/tools/protocol_p3/run_mutants.py",
     'subprocess.run(["rsync", "-a", "--delete", str(WT / "scripts") + "/", str(WS / "scripts") + "/"], check=True)'):
        _MUTANT_COPY,
    ("parity/tools/protocol_p4/run_mutants.py",
     'subprocess.run(["rsync", "-a", "--delete", str(WT / "scripts") + "/", str(WS / "scripts") + "/"], check=True)'):
        _MUTANT_COPY,
    ("parity/tools/protocol_p5a/run_mutants.py",
     'subprocess.run(["rsync", "-a", "--delete", str(WT / "scripts") + "/", str(WS / "scripts") + "/"], check=True)'):
        _MUTANT_COPY,
    ("parity/tools/protocol_p5c/run_mutants.py",
     'subprocess.run(["rsync", "-a", "--delete", str(WT / "scripts") + "/", str(WS / "scripts") + "/"], check=True)'):
        _MUTANT_COPY,
    ("parity/tools/protocol_p5e/run_mutants.py",
     'subprocess.run(["rsync", "-a", "--delete", str(WT / "scripts") + "/", str(WS / "scripts") + "/"], check=True)'):
        _MUTANT_COPY,
    ("parity/tools/protocol_p8/run_mutants.py",
     'subprocess.run(["rsync", "-a", "--delete", str(WT / "scripts") + "/", str(WS / "scripts") + "/"], check=True)'):
        _MUTANT_COPY,
    ("parity/tools/revising_plan_p5b2/run_mutants.py",
     'subprocess.run(["rsync", "-a", "--delete", str(WT / "scripts") + "/", str(WS / "scripts") + "/"], check=True)'):
        _MUTANT_COPY,
    ("parity/tools/protocol_p6/run_mutants.py",
     'shutil.copytree(REPO / "scripts", work / "scripts", dirs_exist_ok=True,'):
        _MUTANT_COPY,
    ("parity/tools/protocol_p9a/run_mutants.py",
     'shutil.copytree(REPO / "scripts", work / "scripts", dirs_exist_ok=True,'):
        _MUTANT_COPY,
    ("parity/tools/protocol_p7/build_fixtures.py", 'scripts = repo.root / "scripts"'): _FIXTURE_DIR,
    ("parity/tools/protocol_p9b/recorder.py", 'scripts = repo.root / "scripts"'): _FIXTURE_DIR,
}


def scanned():
    """The files whose `scripts/` references must be frozen-source reads through the helper."""
    yield from sorted((RUST / "parity" / "tools").rglob("*.py"))
    yield from sorted((RUST / "codegen").glob("*.py"))
    yield from sorted(RUST.glob("crates/*/tools/*.py"))
    yield from sorted(RUST.glob("crates/*/tests/**/*.rs"))
    yield RUST / "coverage" / "ledger.py"
    yield HERE / "test_steps_oracle.py"


def direct_reads(text):
    """The stripped lines of `text` that read `scripts/` from a repository path."""
    return [line.strip() for line in text.splitlines() if any(p.search(line) for p in DIRECT_READS)]


class FrozenReadersTest(unittest.TestCase):
    def test_no_reader_reads_the_installed_scripts(self):
        found = {(path.relative_to(RUST).as_posix(), line)
                 for path in scanned() for line in direct_reads(path.read_text("utf-8"))}
        unexpected = sorted(found - ALLOWED.keys())
        self.assertEqual(unexpected, [], "read the frozen Python through oracle.frozen_scripts() "
                                         "(or `oracle.py scripts-dir`, tests/frozen/mod.rs in Rust)")
        self.assertEqual(sorted(ALLOWED.keys() - found), [], "stale ALLOWED entries")

    def test_each_removed_direct_read_is_caught(self):
        for line in ('SCRIPTS = Path(__file__).resolve().parents[4] / "scripts"',
                     'sys.path[:0] = [str(REPO / "scripts"), str(REPO / "rust/parity")]',
                     'SOURCE = g.REPO / "scripts" / "workflow_protocol.py"',
                     'sys.path[:0] = [R + "/scripts", R + "/rust/parity/adapters"]',
                     'let scripts = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../scripts");',
                     'Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../scripts")',
                     'let scripts = wf_root().join("scripts");',
                     'if !root.join("scripts/workflow_protocol.py").exists() {',
                     'for f in sorted(os.listdir(os.path.join(ROOT, SCRIPTS_DIR))):',
                     '"import json, sys; sys.path.insert(0, \'scripts\'); import workflow_state as w; \\'):
            with self.subTest(line=line):
                self.assertEqual(direct_reads(line), [line])
        for line in ('SCRIPTS = frozen_scripts()', 'let scripts = frozen::scripts()?;',
                     '"python": ["{PYTHON}", "{WF}/scripts/workflow_protocol.py", *args],',
                     '"argv": {"python": ["{PYTHON}", "{PARITY}/cases/_sio/runner.py", "{WF}/scripts"]}',
                     '//! (`scripts/workflow_protocol.py`). Skipped with a message when the Python source',
                     '["ls-files", "--others", "-z", "--", "scripts/"]'):
            with self.subTest(line=line):
                self.assertEqual(direct_reads(line), [])


if __name__ == "__main__":
    unittest.main()
