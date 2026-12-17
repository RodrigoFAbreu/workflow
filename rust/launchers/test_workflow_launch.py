import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
SCRATCH = Path(os.environ.get("TMPDIR", "/tmp"))


class LauncherTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(dir=SCRATCH)
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.driver = self.root / "driver.py"
        self.driver.write_text("import sys\nsys.path.insert(0, %r)\nimport workflow_launch\nsys.exit(workflow_launch.launch_protocol('2.29.23'))\n" % str(HERE))
        self.binary = self.root / "scripts" / "workflow"
        self.binary.parent.mkdir()
        self.binary.write_text("#!/usr/bin/python3\nimport json,os,signal,sys\nprint(json.dumps([sys.argv,os.getcwd(),sys.stdin.read(),os.getenv('MARK'),os.getenv('WORKFLOW_PRIVATE_EXECUTABLE')]))\nif os.getenv('SIGNAL'): os.kill(os.getpid(),signal.SIGTERM)\nsys.exit(int(os.getenv('EXIT','0')))\n")
        self.binary.chmod(0o755)

    def run_launcher(self, *args, cwd=None, env=None, flags=('-I',)):
        e = os.environ.copy()
        e.pop('WORKFLOW_PRIVATE_EXECUTABLE', None)
        e.update(env or {})
        return subprocess.run([sys.executable, *flags, str(self.driver), *args], cwd=cwd or self.root,
                              env=e, input='input', text=True, capture_output=True)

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
        for args in [('--repo-root', str(other), 'describe'), ('--repo-r='+str(other), 'describe'),
                     ('--repo-root', '/absent', '--repo-root', str(other), 'describe')]:
            p = self.run_launcher(*args)
            self.assertEqual((p.returncode, p.stdout), (0, 'selected-other'))
        p = self.run_launcher('--repo-root', str(other), 'describe', env={'WORKFLOW_PRIVATE_EXECUTABLE': str(self.binary)})
        self.assertEqual(json.loads(p.stdout)[-1], None)
        self.assertEqual(self.run_launcher('describe', env={'WORKFLOW_PRIVATE_EXECUTABLE': '/absent'}).returncode, 1)
        self.assertEqual(self.run_launcher('--repo-root', str(other), '--', 'describe').stdout, 'selected-other')
        self.assertEqual(self.run_launcher('--repo-root', '/absent', 'bogus').returncode, 0)

    def test_errors_and_no_search(self):
        self.binary.unlink()
        decoy = self.driver.parent / 'workflow'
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
            body = json.loads(p.stdout)
            self.assertEqual((body['error']['code'], body['operation'], body['workflow_release']), ('internal_error', 'describe', '2.29.23'))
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
            self.skipTest('build workflow to run integration cases')
        for args, code in [(('describe',), 0), (('invalid',), 2), (('--protocol-major', '999', 'describe'), 3)]:
            p = self.run_launcher(*args, env={'WORKFLOW_PRIVATE_EXECUTABLE': str(binary)})
            self.assertEqual(p.returncode, code, p.stderr + p.stdout)
            json.loads(p.stdout)


if __name__ == '__main__':
    unittest.main()
