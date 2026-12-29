"""Every reader of the frozen Python goes through `oracle.frozen_scripts()` (README.md, "Which
Python tree"): the reference steps, the authoring tools, the codegen generators, the parity harness
itself and the Rust tests must not read the repository's installed `scripts/`, which moves with
each Workflow install.

A token-level source scan, no subprocess: any string literal with a `scripts` path segment
(`"scripts"`, `'/scripts'`, `"scripts/x.py"`, `f"{REPO}/scripts"`, `"../scripts"`, a split
`concat!(.., "scripts")`), or the name `SCRIPTS_DIR`, fails unless `ALLOWED` names that line with its
reason. Python is read with `tokenize`, Rust with a small lexer that skips comments. A literal that
starts with `{WF}/` is exempt: the harness expands it to the frozen tree on both sides. An `ALLOWED`
entry that no longer matches fails too, so the list stays exact.

Known gap: a triple-quoted block whose `scripts/` stands alone on a line (or next to other words
rather than path separators) is not a clean path segment and is not caught. Spell such a path on one
line, or read it through `oracle.frozen_scripts()`."""
import io
import re
import tokenize
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
RUST = HERE.parent

_PREFIX = re.compile(r'^[A-Za-z]*("""|\'\'\'|"|\')')
_FSTRING_MIDDLE = getattr(tokenize, "FSTRING_MIDDLE", None)


def _names_scripts(literal):
    """True when a string literal's text has `scripts` as a whole path segment."""
    if literal.startswith("{WF}/"):
        return False
    return "scripts" in re.split(r"[/\\]", literal)


def _python_hits(text):
    lines = text.split("\n")
    hits = []
    for tok in tokenize.generate_tokens(io.StringIO(text).readline):
        if tok.type == tokenize.NAME and tok.string == "SCRIPTS_DIR":
            hit = True
        elif tok.type == tokenize.STRING:
            m = _PREFIX.match(tok.string)
            body = tok.string[m.end():-len(m.group(1))] if m else tok.string
            hit = _names_scripts(body)
        elif tok.type == _FSTRING_MIDDLE:
            hit = _names_scripts(tok.string)
        else:
            continue
        if hit:
            hits.append(lines[tok.start[0] - 1].strip())
    return hits


def _rust_tokens(text):
    """Yield (line, kind, value) for each string literal ("str") and identifier ("name") of Rust
    source, skipping comments and char literals."""
    i, n, line = 0, len(text), 1
    while i < n:
        c = text[i]
        if c == "\n":
            line += 1
            i += 1
        elif text.startswith("//", i):
            while i < n and text[i] != "\n":
                i += 1
        elif text.startswith("/*", i):
            depth = 0
            while i < n:
                if text.startswith("/*", i):
                    depth, i = depth + 1, i + 2
                elif text.startswith("*/", i):
                    depth, i = depth - 1, i + 2
                    if depth == 0:
                        break
                else:
                    line += text[i] == "\n"
                    i += 1
        elif c == '"' or (c in "rb" and re.match(r'b?r?#*"', text[i:i + 8]) and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_"))):
            m = re.match(r'b?(r?)(#*)"', text[i:])
            start, raw, hashes = line, m.group(1), m.group(2)
            i += m.end()
            body_start = i
            if raw:
                end = text.index('"' + hashes, i)
                i = end + 1 + len(hashes)
            else:
                while text[i] != '"':
                    i += 2 if text[i] == "\\" else 1
                end, i = i, i + 1
            body = text[body_start:end]
            line += body.count("\n")
            yield start, "str", body
        elif c == "'":
            m = re.match(r"'(?:\\.[^']*|[^\\'])'", text[i:])
            i += m.end() if m else 1
        elif c.isalpha() or c == "_":
            m = re.match(r"[A-Za-z_][A-Za-z0-9_]*", text[i:])
            yield line, "name", m.group(0)
            i += m.end()
        else:
            i += 1


def _rust_hits(text):
    lines = text.split("\n")
    return [lines[line - 1].strip() for line, kind, value in _rust_tokens(text)
            if (kind == "name" and value == "SCRIPTS_DIR") or (kind == "str" and _names_scripts(value))]


_MUTANT_COPY = ("a mutant workspace mirrors the checkout the Rust side builds and runs in, where "
                "{WF} is the checkout; the frozen Python is not read from it")
_FIXTURE_DIR = "the fixture repository's own scripts/ directory, the copy's destination"

_REPO_MODE = "the repo-mode digest (PARITY_PYTHON_TREE=repo, local only) of the installed tree it was asked to record"
_ORACLE = ("oracle.py is the resolver: the layout of the pinned archive and of the cache entry, and the "
           "refused-in-CI repo mode")
_WF_TEXT = "a case command text whose {WF}/scripts is expanded to the frozen tree on both sides"
_FIXTURE_FILE = "a file name inside a generated fixture repository"
_PATH_DATA = "a path string used as classification or call data, not a read of the installed tree"
_MUTANT_TEXT = "mutant source text for the generated bundle command line, not a read"
_CASE_CWD = "runs in the case cwd, where scripts is the symlink to the frozen tree ({WF}/scripts)"
_SELECTION = "the change-selection table (EXTERNAL_INPUTS), which only names paths and reads nothing"
_PYAST = "a --real path prefix; one under scripts/ is read from oracle.frozen_scripts()"
_LEDGER = "the directory's name in the ledger text; the files are read from _frozen_scripts()"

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
    ('parity/parity.py',
     'installed = oracle.scripts_digest(oracle.REPO / "scripts", ignore_bytecode=True)'):
        _REPO_MODE,
    ('parity/fingerprint.py',
     'return oracle.scripts_digest(repo / "scripts", ignore_bytecode=True)'):
        _REPO_MODE,
    ('parity/oracle.py',
     'folder = "scripts"'):
        _ORACLE,
    ('parity/oracle.py',
     'prefix = (pin.package, "payload", "scripts")'):
        _ORACLE,
    ('parity/oracle.py',
     'if scripts.resolve() == (REPO / "scripts").resolve():'):
        _ORACLE,
    ('parity/oracle.py',
     'return REPO / "scripts"'):
        _ORACLE,
    ('parity/tools/a2a/gen_cases.py',
     'pre="mkdir -p scripts && cp {WF}/scripts/prepare-ai-review.sh scripts/ && ")'):
        _WF_TEXT,
    ('parity/tools/checkpoints_5k/gen_cases.py',
     '"scripts/test_ev.py": TEST_EV,'):
        _FIXTURE_FILE,
    ('parity/tools/generators_5j/fuzz.py',
     '"scripts/x.py", ".claude/commands/c.md", "app/Main.kt", "docs/ai-workflow/X.md", ".workflow-manager/installation.json", ".github/ci.yml", "", "a/b", "z", "é"]'):
        _PATH_DATA,
    ('parity/tools/generators_5j/gen_cases.py',
     '"gradlew-bat": ("gradlew.bat", "r", "m"), "prefix-like": ("scripts/x.py", ".claude/commands/c.md", "app/Main.kt"),'):
        _PATH_DATA,
    ('parity/tools/generators_5j/gen_cases.py',
     '"ci-yml": (".github/workflows/ci.yml", "r", "m"), "claude-commands": (".claude/commands/", "scripts/", "docs/ai-workflow/dry-run/"),'):
        _PATH_DATA,
    ('parity/tools/generators_5j/gen_cases.py',
     '("own-empty", ""), ("own-unicode", "\\u00e9"), ("own-prefix", "scripts/")]:'):
        _PATH_DATA,
    ('parity/tools/protocol_p5e/mutants.py',
     '"        \\"regenerate the implementation bundle ({})\\",\\n        \\"./scripts/prepare-ai-review.sh\\""),'):
        _MUTANT_TEXT,
    ('parity/tools/protocol_p7/build_fixtures.py',
     '(repo.root / ".git" / "info" / "exclude").write_text("/scripts/\\n")'):
        _FIXTURE_DIR,
    ('parity/tools/protocol_p7/build_fixtures.py',
     'p = subprocess.run(["bash", "scripts/prepare-ai-review.sh", h._base_of(repo, work_item_id), stage,'):
        _FIXTURE_DIR,
    ('parity/tools/protocol_p9b/recorder.py',
     'exclude.write_text("/scripts/\\n")'):
        _FIXTURE_DIR,
    ('parity/tools/protocol_p9b/recorder.py',
     'p = subprocess.run(["bash", "scripts/prepare-ai-review.sh", h._base_of(repo, work_item_id), stage,'):
        _FIXTURE_DIR,
    ('parity/tools/steps/steps_a2a.py',
     'argv = ["./scripts/prepare-ai-review.sh", base, stage, ctx.work_item_id]'):
        _CASE_CWD,
    ('ci/affected_crates.py',
     '"scripts/": ("workflow-core",),'):
        _SELECTION,
    ('crates/workflow-pyast/tools/gen_parity_cases.py',
     'if parts[:1] != ("scripts",):'):
        _PYAST,
    ('crates/workflow-pyast/tools/gen_parity_cases.py',
     '"scripts/workflow_state.py"))'):
        _PYAST,
    ('crates/workflow/tests/commands/mod.rs',
     '"scripts/prepare-ai-review.sh",'):
        _FIXTURE_FILE,
    ('crates/workflow/tests/git_environment.rs',
     'write_program(&main.join("scripts/prepare-ai-review.sh"), &script);'):
        _FIXTURE_FILE,
    ('crates/workflow/tests/cli.rs',
     '(Some("/r/scripts/workflow_state.py"), "workflow_state.py"),'):
        _PATH_DATA,
    ('crates/workflow/tests/cli.rs',
     'Some("/r/scripts/workflow_fingerprint.py"),'):
        _PATH_DATA,
    ('parity/tools/fg3/gen_cases.py',
     'LAUNCHER_ARGV0 = "scripts/workflow_fingerprint.py"'):
        "the argv[0] text of the launcher form, not a read",
    ('coverage/ledger.py',
     'm = re.fullmatch(r"\\{WF\\}/scripts/(workflow_[a-z_]+)\\.py", str(a))'):
        "a regex over the case argv, whose {WF}/scripts is expanded to the frozen tree; not a read",
    ('crates/workflow-core/tests/git_transitions_5b_calls.rs',
     '"scripts/x_test.py\\0scripts/__pycache__/a.pyc\\0scripts/m.pyc\\0",'):
        _PATH_DATA,
    ('crates/workflow-core/tests/git_transitions_5b_calls.rs',
     '["ls-files", "--others", "-z", "--", "scripts/"]'):
        _PATH_DATA,
    ('crates/workflow-core/tests/git_transitions_5b_calls.rs',
     'git.push(ok("")).push(ok("scripts/new.py\\0"));'):
        _PATH_DATA,
    ('crates/workflow-core/tests/git_transitions_calls.rs',
     'Some(&b"/repo/x/scripts"[..])'):
        _PATH_DATA,
    ('crates/workflow-manager/tests/cli_interrupts.rs',
     'let installed = |name: &str| format!("scripts/{name}");'):
        _PATH_DATA,
    ('crates/workflow-manager/tests/retention_engine.rs',
     'let installed = |name: &str| format!("scripts/{name}");'):
        _PATH_DATA,
    ('crates/workflow-manager/tests/retention_engine.rs',
     'let argparse = "target/scripts/argparse.py";'):
        _PATH_DATA,
    ('crates/workflow-manager/tests/retention_prune.rs',
     'let installed = scratch.0.join("t/scripts/workflow_retention.py");'):
        _PATH_DATA,
    ('coverage/ledger.py',
     'SCRIPTS_DIR = "scripts"  # its name in the ledger text; the files are read from `_frozen_scripts()`'):
        _LEDGER,
    ('coverage/ledger.py',
     'f"the Python test harness: tests `{SCRIPTS_DIR}/{HARNESS_MODULE}.py`\'s own fixtures, "'):
        _LEDGER,
}

#: Files of a target repository that these tests make in a temporary directory; `real_scripts` in
#: `protocol.rs` fills one from the frozen tree.
_TARGET_REPO_LINES = {
    'crates/workflow-controller/tests/cli_search.rs': (
        'last["sh"] = json!(format!("{change} repo/scripts/workflow_protocol.py"));',
    ),
    'crates/workflow-controller/tests/cli_step.rs': (
        'let script = "scripts/workflow_protocol.py";',
        'json!("! ls rt/jobs/*.json >&2 || rm -f repo/scripts/workflow_protocol.py");',
    ),
    'crates/workflow-controller/tests/codex_carry.rs': (
        'for name in ["scripts/a.py", "scripts/b.py", NATIVE_EXECUTABLE_KEY] {',
    ),
    'crates/workflow-controller/tests/job_codex_carry.rs': (
        'const GENERATOR_PATH: &str = "scripts/prepare-ai-review.sh";',
        '("scripts/workflow_fingerprint.py", FINGERPRINT),',
        '("scripts/workflow_protocol.py", PROTOCOL),',
        '("scripts/workflow_state.py", "STATE = 1\\n"),',
    ),
    'crates/workflow-controller/tests/job_functional.rs': (
        'answer["sh"] = json!("echo \'# another\' >> repo/scripts/workflow_protocol.py");',
    ),
    'crates/workflow-controller/tests/protocol.rs': (
        'const STATE: &str = "scripts/workflow_state.py";',
        'assert_eq!(keys, ["scripts/a.py", "scripts/b.py", "scripts/workflow"]);',
        'assert_eq!(managed_word(["scripts/a.py", NATIVE]), "managed files");',
        'assert_eq!(managed_word(["scripts/a.py"]), "managed scripts");',
        'target.write("scripts/extra.py", "x");',
        'symlink("extra.py", target.root.join("scripts/link.py")).unwrap();',
        'fs::rename(&path, target.root.join("scripts/real.txt")).unwrap();',
        'let mut managed = json!({"scripts/pkg/mod.py": {}, "scripts/../escape.py": {}});',
        'target.install(&[(PROTOCOL, "print(\'checked\')"), ("scripts/b.py", "")]);',
        '&& named.ends_with("/scripts/workflow\\n")',
        'files.push((format!("scripts/{name}"), fs::read_to_string(path).unwrap()));',
        'for folder in ["scripts", "plant"] {',
    ),
    'crates/workflow-controller/tests/target_repo/mod.rs': (
        'pub const PROTOCOL: &str = "scripts/workflow_protocol.py";',
        'pub const NATIVE: &str = "scripts/workflow";',
        'self.private_set(json!({ "scripts/a.py": script }), options)',
    ),
    'crates/workflow-controller/tests/workflow_contract.rs': (
        'for folder in ["", "scripts/"] {',
        'json!({"scripts/a.py": "import b\\nprint(b.X, b.__cached__)", "scripts/b.py": "X = 1"});',
        'target.write("scripts/b.py", "X = 1");',
        'let forged = target.write("scripts/__pycache__/b.cpython-314.pyc", "forged");',
        'target.write("scripts/a.py", "print(\'the target\')");',
        '.private_set(json!({"scripts/a.py": script}), json!({}))',
        'let long = format!("scripts/{}.py", "x".repeat(300));',
        '.private_set(json!({"scripts/a.py": script, long.clone(): ""}), json!({}))',
        'let args = json!(["run_in_private_copy", target.text(), {"scripts/a.py": script}, "scripts/a.py", []]);',
        'json!(["run_in_private_copy", target.text(), {"scripts/a.py": "print(1)"}, "scripts/a.py", []]),',
        'let args = json!(["run_in_private_copy", target.text(), {"scripts/a.py": ""}, "scripts/a.py", ["a\\0b"]]);',
        'fs::remove_file(target.root.join("scripts/sitecustomize.py")).unwrap();',
        'fs::remove_file(target.root.join("scripts/json.py")).unwrap();',
        'let scripts = target.root.join("scripts");',
        'let probe_file = target.write("scripts/probe.py", PROBE);',
        'let scripts = json!(target.root.join("scripts"));',
        'target.write("scripts/mod.py", "X = 1");',
        'assert!(!target.root.join("scripts/__pycache__").exists());',
        '"scripts/start.py",',
        'json!({ "module_dir": root.join("scripts") }),',
        'target.write("scripts/beside.py", "VALUE = \'found\'");',
    ),
}
ALLOWED.update(((path, line), _PATH_DATA) for path, lines in _TARGET_REPO_LINES.items() for line in lines)


def _is_test(path):
    """Unit tests build their own fixtures; the code they exercise is what the scan covers
    (`test_steps_oracle.py`, which runs the frozen Python itself, is scanned)."""
    return (path.name.startswith("test_") or path.name.endswith("_test.py")) and path.name != "test_steps_oracle.py"


def scanned():
    """The files whose `scripts/` references must be frozen-source reads through the helper."""
    yield from sorted(p for p in HERE.glob("*.py") if p.name != Path(__file__).name and not _is_test(p))
    yield from sorted(p for p in (HERE / "adapters").rglob("*.py") if not _is_test(p))
    yield from sorted(p for p in (HERE / "cases").glob("_*/**/*.py") if not _is_test(p))
    yield from sorted(p for p in (HERE / "tools").rglob("*.py") if not _is_test(p))
    yield from sorted(p for p in (RUST / "ci").rglob("*.py") if not _is_test(p))
    yield from sorted(p for p in (RUST / "codegen").glob("*.py") if not _is_test(p))
    yield from sorted(p for p in RUST.glob("crates/*/tools/**/*.py") if not _is_test(p))
    yield from sorted(RUST.glob("crates/*/tests/**/*.rs"))
    yield from sorted(p for p in (RUST / "coverage").glob("*.py") if not _is_test(p))


def direct_reads(text, rust=False):
    """The stripped lines of `text` that name `scripts/` (or `SCRIPTS_DIR`) in code."""
    return _rust_hits(text) if rust else _python_hits(text)


class FrozenReadersTest(unittest.TestCase):
    def test_no_reader_reads_the_installed_scripts(self):
        found = {(path.relative_to(RUST).as_posix(), line)
                 for path in scanned() for line in direct_reads(path.read_text("utf-8"), path.suffix == ".rs")}
        unexpected = sorted(found - ALLOWED.keys())
        self.assertEqual(unexpected, [], "read the frozen Python through oracle.frozen_scripts() "
                                         "(or `oracle.py scripts-dir`, tests/frozen/mod.rs in Rust)")
        self.assertEqual(sorted(ALLOWED.keys() - found), [], "stale ALLOWED entries")

    PY_MUTANTS = (
        'X = REPO / "scripts"',
        "X = REPO / 'scripts'",
        'SOURCE = REPO / "scripts/workflow_state.py"',
        'X = REPO.joinpath("scripts")',
        'X = os.path.join(ROOT, "scripts")',
        "X = os.path.join(ROOT, 'scripts', 'x.py')",
        'X = f"{REPO}/scripts"',
        'X = f"{REPO}/scripts/{name}.py"',
        'X = Path("scripts/workflow_state.py")',
        'sys.path.append("scripts")',
        "sys.path.insert(1, 'scripts')",
        "X = str(REPO) + '/scripts/'",
        'X = REPO / SCRIPTS_DIR',
        'X = os.path.join(ROOT, SCRIPTS_DIR)',
        'files = REPO.glob("scripts/*.py")',
        'subprocess.run([py, "scripts/x.py"], cwd=REPO)',
        'SCRIPTS = Path(__file__).resolve().parents[4] / "scripts"',
        'sys.path[:0] = [R + "/scripts", R + "/rust/parity/adapters"]',
        'X = Path(__file__).parent / "../../scripts"',
        'X = ("a", "scripts")',
    )
    RUST_MUTANTS = (
        'let scripts = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../scripts");',
        'Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../scripts")',
        'let scripts = wf_root().join("scripts");',
        'if !root.join("scripts/workflow_protocol.py").exists() {',
        'let p = format!("{}/scripts", root.display());',
        'let p = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../", "scripts");',
        'const SCRIPTS: &str = "scripts";',
        'let p = root.join(SCRIPTS_DIR);',
        'let p = r#"/repo/scripts/x.py"#;',
    )
    CLEAN = (
        'SCRIPTS = frozen_scripts()',
        '"python": ["{PYTHON}", "{WF}/scripts/workflow_protocol.py", *args],',
        '"""the scripts/ directory (`scripts/workflow_protocol.py`)"""',
        '# REPO / "scripts" is the installed tree',
        'X = "the scripts tree"',
        'X = "scripts.md"',
        'X = "docs/scripts-notes/x.py"',
    )

    def test_each_variant_of_a_direct_read_is_caught(self):
        for line in self.PY_MUTANTS:
            with self.subTest(line=line):
                self.assertNotEqual(direct_reads(line), [])
        for line in self.RUST_MUTANTS:
            with self.subTest(line=line):
                self.assertNotEqual(direct_reads(line, rust=True), [])

    def test_a_reference_to_the_frozen_tree_or_a_comment_is_not_a_read(self):
        for line in self.CLEAN:
            with self.subTest(line=line):
                self.assertEqual(direct_reads(line), [])
        for line in ('let scripts = frozen::scripts()?;',
                     '//! (`scripts/workflow_protocol.py`) is read from the oracle "scripts"',
                     '/* join("scripts") */ let a = 1;',
                     "let c = '\"'; let b = frozen::scripts();",
                     'let p = "{WF}/scripts/x.py";'):
            with self.subTest(line=line):
                self.assertEqual(direct_reads(line, rust=True), [])

    def test_a_mutant_in_a_scanned_file_fails_the_scan(self):
        """End to end: the scanned file set picks up a file in each widened directory."""
        wanted = {"parity/parity.py", "parity/oracle.py", "ci/affected_crates.py", "codegen/gen_exception_vectors.py"}
        self.assertLessEqual(wanted, {p.relative_to(RUST).as_posix() for p in scanned()})
        self.assertTrue(any(p.parts[-3:-1] == ("cases", "_sio") or "adapters" in p.parts for p in scanned()))


if __name__ == "__main__":
    unittest.main()
