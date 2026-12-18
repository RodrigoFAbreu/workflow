import importlib.util
import json
import os
from pathlib import Path
import signal
import shutil
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
oracle_spec = importlib.util.spec_from_file_location("launcher_oracle", ROOT / "rust" / "parity" / "oracle.py")
oracle = importlib.util.module_from_spec(oracle_spec)
sys.modules[oracle_spec.name] = oracle
oracle_spec.loader.exec_module(oracle)
SCRIPTS = oracle.frozen_scripts()
spec = importlib.util.spec_from_file_location("frozen_protocol", SCRIPTS / "workflow_protocol.py")
frozen = importlib.util.module_from_spec(spec)
spec.loader.exec_module(frozen)


class LauncherTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        private = self.root / "private"
        private.mkdir()
        for source in SCRIPTS.glob("*.py"):
            if source.name != "workflow_protocol.py":
                shutil.copy(source, private / source.name)
        shutil.copy(HERE / "workflow_launch.py", private / "workflow_launch.py")
        self.driver = private / "workflow_protocol.py"
        source = (SCRIPTS / "workflow_protocol.py").read_text()
        main = 'if __name__ == "__main__":\n    sys.exit(main())\n'
        self.assertTrue(source.endswith(main))
        self.driver.write_text(source[:-len(main)] + (HERE / "workflow_protocol_main.py").read_text())
        self.binary = self.root / "scripts" / "workflow"
        self.binary.parent.mkdir()
        self.binary.write_text("#!/usr/bin/python3\nimport json,os,signal,sys\nprint(json.dumps([sys.argv,os.getcwd(),sys.stdin.read(),os.getenv('MARK'),os.getenv('WORKFLOW_PRIVATE_EXECUTABLE')]))\nif os.getenv('SIGNAL'): os.kill(os.getpid(),signal.SIGTERM)\nsys.exit(int(os.getenv('EXIT','0')))\n")
        self.binary.chmod(0o755)

    def run_launcher(self, *args, cwd=None, env=None, flags=('-I',), driver=None):
        e = os.environ.copy()
        e.pop('WORKFLOW_PRIVATE_EXECUTABLE', None)
        e.update(env or {})
        return subprocess.run([sys.executable, *flags, str(driver or self.driver), *args], cwd=cwd or self.root,
                              env=e, input='input', text=True, capture_output=True)

    def test_symlinked_launcher_names_resolved_repository(self):
        elsewhere = self.root / 'elsewhere'
        elsewhere.mkdir()
        (elsewhere / 'scripts').mkdir()
        (elsewhere / 'scripts' / 'workflow').symlink_to(self.binary)
        link = elsewhere / 'workflow_protocol.py'
        link.symlink_to(self.driver)
        direct = self.run_launcher('describe', cwd=elsewhere)
        linked = self.run_launcher('describe', cwd=elsewhere, driver=link)
        self.assertEqual(direct.returncode, 0, direct.stderr)
        self.assertEqual(linked.returncode, 0, linked.stderr)
        argv, *_ = json.loads(direct.stdout)
        linked_argv, *_ = json.loads(linked.stdout)
        self.assertEqual(linked_argv, argv)

    def test_forwarding_and_exit_codes(self):
        for code in range(4):
            with self.subTest(code=code):
                p = self.run_launcher('describe', env={'EXIT': str(code), 'MARK': 'value'}, flags=('-B', '-E', '-s'))
                self.assertEqual(p.returncode, code)
                argv, cwd, stdin, mark, private = json.loads(p.stdout)
                self.assertEqual(argv[1:], ['protocol', 'describe'])
                self.assertEqual((cwd, stdin, mark, private), (str(self.root), 'input', 'value', None))
                self.assertEqual(p.stderr, '')

    def test_signal(self):
        self.assertEqual(self.run_launcher('describe', env={'SIGNAL': '1'}).returncode, -signal.SIGTERM)

    def test_root_and_handoff(self):
        other = self.root / 'other'
        (other / 'scripts').mkdir(parents=True)
        (other / 'scripts' / 'workflow').write_text('#!/bin/sh\nprintf selected-other\n')
        (other / 'scripts' / 'workflow').chmod(0o755)
        for args in [('--repo-root', str(other), 'describe'), ('--repo-root='+str(other), 'describe'), ('--repo-r='+str(other), 'describe'),
                     ('--repo-root', '/absent', '--repo-root', str(other), 'describe')]:
            expected = frozen._parser().parse_args(args).repo_root.resolve()
            self.assertEqual(expected, other)
            p = self.run_launcher(*args)
            self.assertEqual((p.returncode, p.stdout), (0, 'selected-other'))
        p = self.run_launcher('--repo-root', str(other), 'describe', env={'WORKFLOW_PRIVATE_EXECUTABLE': str(self.binary)})
        self.assertEqual(json.loads(p.stdout)[-1], None)
        self.assertEqual(self.run_launcher('describe', env={'WORKFLOW_PRIVATE_EXECUTABLE': '/absent'}).returncode, 1)
        self.assertEqual(self.run_launcher('--repo-root', str(other), '--', 'describe').stdout, 'selected-other')
        with self.assertRaises(frozen._ArgumentError):
            frozen._parser().parse_args(['--repo-root', '/absent', 'bogus'])
        self.assertEqual(self.run_launcher('--repo-root', '/absent', 'bogus').returncode, 0)

    def test_explicit_root_wins_over_launcher_directory(self):
        # Python's protocol runs the invoked script's own code against --repo-root; the
        # launcher runs the target's binary and never looks in its own directory.
        other = self.root / 'other'
        (other / 'scripts').mkdir(parents=True)
        (other / 'scripts' / 'workflow').write_text('#!/bin/sh\nprintf selected-other\n')
        (other / 'scripts' / 'workflow').chmod(0o755)
        own = self.driver.parent / 'workflow'
        own.write_text('#!/bin/sh\nprintf selected-own\n')
        own.chmod(0o755)
        p = self.run_launcher('--repo-root', str(other), 'describe', cwd=self.driver.parent)
        self.assertEqual((p.returncode, p.stdout), (0, 'selected-other'))

    def test_errors_and_no_search(self):
        self.binary.unlink()
        for decoy in (self.driver.parent / 'workflow', self.root / 'workflow'):
            decoy.write_text('#!/bin/sh\nexit 0\n')
            decoy.chmod(0o755)
        for make in (False, True):
            if make:
                self.binary.write_text('not executable')
                self.binary.chmod(0o644)
            p = self.run_launcher('describe', env={'PATH': str(self.root)})
            self.assertEqual(p.returncode, 1)
            self.assertEqual(len(p.stderr.splitlines()), 1)
            self.assertIn(str(self.binary), p.stderr)
            try:
                if make:
                    raise PermissionError(13, os.strerror(13), str(self.binary))
                raise FileNotFoundError(2, os.strerror(2), str(self.binary))
            except OSError as exc:
                error = frozen.ProtocolError('internal_error', f'{type(exc).__name__}: {exc}')
            expected = json.dumps(frozen.envelope(frozen._operation_hint(['describe']), error=error), sort_keys=True, ensure_ascii=False) + '\n'
            self.assertEqual(p.stdout.encode(), expected.encode())
        self.binary.unlink()
        self.binary.mkdir()
        self.assertEqual(self.run_launcher('describe').returncode, 1)
        self.binary.rmdir()
        self.binary.write_text('invalid executable format')
        self.binary.chmod(0o755)
        self.assertEqual(self.run_launcher('describe').returncode, 1)

    def test_real_binary(self):
        binary = ROOT / 'rust' / 'target' / 'debug' / 'workflow'
        if not binary.exists():
            if os.getenv('CI') == 'true' or os.getenv('GITHUB_ACTIONS') == 'true':
                self.fail(f'missing workflow binary: {binary}')
            self.skipTest('build workflow to run integration cases')
        for args, code in [(('describe',), 0), (('invalid',), 2), (('--protocol-major', '999', 'describe'), 3)]:
            p = self.run_launcher(*args, env={'WORKFLOW_PRIVATE_EXECUTABLE': str(binary)})
            self.assertEqual(p.returncode, code, p.stderr + p.stdout)
            json.loads(p.stdout)


if __name__ == '__main__':
    unittest.main()
