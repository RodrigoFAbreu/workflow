import importlib.util
import inspect
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]


class RetentionLauncherTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.private = self.root / 'private' / 'scripts'
        self.private.mkdir(parents=True)
        for p in (ROOT / 'scripts').glob('*.py'):
            shutil.copy(p, self.private / p.name)
        shutil.copy(HERE / 'workflow_launch.py', self.private)
        self.driver = self.private / 'workflow_retention.py'
        source = self.driver.read_text()
        main = 'if __name__ == "__main__":\n    sys.exit(main())\n'
        self.assertTrue(source.endswith(main))
        self.driver.write_text(source[:-len(main)] + (HERE / 'workflow_retention_main.py').read_text())
        self.binary = self.root / 'scripts' / 'workflow'
        self.binary.parent.mkdir()
        self.binary.write_text('#!/usr/bin/python3\nimport json,os,sys\nprint(json.dumps([sys.argv[1:],os.getcwd(),sys.stdin.read(),os.getenv("WORKFLOW_PRIVATE_EXECUTABLE")]))\nprint("err",file=sys.stderr)\nsys.exit(int(os.getenv("EXIT","0")))\n')
        self.binary.chmod(0o755)

    def run_launcher(self, *args, cwd=None, env=None, flags=('-I',), driver=None):
        e = os.environ.copy()
        e.pop('WORKFLOW_PRIVATE_EXECUTABLE', None)
        e.update(env or {})
        return subprocess.run([sys.executable, *flags, str(driver or self.driver), *args], cwd=cwd or self.root,
                              env=e, input=b'input', capture_output=True)

    def test_forwarding(self):
        for flags in (('-I',), ('-B', '-E', '-s')):
            for code in (0, 1, 2):
                p = self.run_launcher('report', '--json', flags=flags, env={'EXIT': str(code)})
                self.assertEqual(p.returncode, code)
                self.assertEqual(json.loads(p.stdout), [['retention', 'report', '--json'], str(self.root), 'input', None])
                self.assertEqual(p.stderr, b'err\n')

    def test_roots_and_handoff(self):
        other = self.root / 'other'
        (other / 'scripts').mkdir(parents=True)
        binary = other / 'scripts' / 'workflow'
        binary.write_text('#!/bin/sh\nprintf selected\n')
        binary.chmod(0o755)
        for cmd, pos in [('report', []), ('archive', ['id']), ('remove', ['id']), ('prune', ['id'])]:
            for opt in [('--repo-root', str(other)), ('--repo-root='+str(other),), ('--repo-r='+str(other),), ('--repo-root', '/absent', '--repo-root', 'other')]:
                p = self.run_launcher(cmd, *pos, '--json', *opt)
                self.assertEqual((p.returncode, p.stdout), (0, b'selected'), (cmd, opt, p.stderr))
        p = self.run_launcher('report', '--repo-root', str(other), env={'WORKFLOW_PRIVATE_EXECUTABLE': str(self.binary)})
        self.assertIsNone(json.loads(p.stdout)[-1])
        p = self.run_launcher('report', env={'WORKFLOW_PRIVATE_EXECUTABLE': '/absent'})
        self.assertEqual((p.returncode, p.stdout), (1, b''))
        self.assertIn(b'/absent', p.stderr)
        self.assertEqual(self.run_launcher('report', '--repo-root', str(other), '--help').stdout, b'selected')
        self.assertEqual(self.run_launcher('report', '--', '--repo-root', str(other)).returncode, 0)
        self.assertEqual(self.run_launcher('--repo-root', str(other), 'report').returncode, 0)

    def test_git_and_fallback(self):
        subprocess.run(['git', 'init', '-q', str(self.root)], check=True)
        sub = self.root / 'sub'
        sub.mkdir()
        self.assertEqual(json.loads(self.run_launcher('report', cwd=sub).stdout)[1], str(sub))
        outside = self.root.parent / (self.root.name + '-outside')
        outside.mkdir()
        self.addCleanup(outside.rmdir)
        p = self.run_launcher('report', cwd=outside)
        self.assertEqual(p.returncode, 1)
        self.assertIn(os.fsencode(outside / 'scripts' / 'workflow'), p.stderr)

    def test_absolute_launcher_cutover_default(self):
        outside = self.root / 'unrelated'
        (outside / 'scripts').mkdir(parents=True)
        subprocess.run(['git', 'init', '-q', str(outside)], check=True)
        chosen = outside / 'scripts' / 'workflow'
        chosen.write_text('#!/bin/sh\nprintf cwd-repo\n')
        chosen.chmod(0o755)
        own = self.private / 'workflow'
        own.write_text('#!/bin/sh\nprintf script-repo\n')
        own.chmod(0o755)
        code = ('import sys; sys.path.insert(0, sys.argv[1]); '
                'import workflow_retention as r; print(r._parse(["report"]).repo_root)')
        frozen = subprocess.run([sys.executable, '-I', '-c', code, str(self.private)],
                                cwd=outside, capture_output=True, check=True)
        self.assertEqual(frozen.stdout.decode().strip(), str(self.private.parent))
        self.assertEqual(self.run_launcher('report', cwd=outside).stdout, b'cwd-repo')
        self.assertEqual(self.run_launcher('report', '--repo-root', str(self.private.parent), cwd=outside).stdout,
                         b'script-repo')

    def test_missing_and_decoys(self):
        self.binary.unlink()
        decoy = self.private / 'workflow'
        decoy.write_text('#!/bin/sh\nexit 0\n')
        decoy.chmod(0o755)
        for present in (False, True):
            if present:
                self.binary.write_text('no')
                self.binary.chmod(0o644)
            p = self.run_launcher('report', env={'PATH': str(self.private)})
            self.assertEqual((p.returncode, p.stdout, len(p.stderr.splitlines())), (1, b'', 1))
            self.assertIn(os.fsencode(self.binary), p.stderr)

    def test_import_interface(self):
        sys.path.insert(0, str(self.private))
        self.addCleanup(sys.path.remove, str(self.private))
        def load(name, path):
            spec = importlib.util.spec_from_file_location(name, path)
            module = importlib.util.module_from_spec(spec)
            sys.modules[name] = module
            self.addCleanup(sys.modules.pop, name, None)
            spec.loader.exec_module(module)
            return module
        original = load('retention_original', ROOT / 'scripts' / 'workflow_retention.py')
        copied = load('retention_copy', self.driver)
        for name, value in vars(original).items():
            if inspect.isfunction(value) and value.__module__ == original.__name__:
                self.assertEqual(list(inspect.signature(value).parameters), list(inspect.signature(getattr(copied, name)).parameters), name)
            self.assertTrue(hasattr(copied, name), name)

    def test_real_binary(self):
        binary = ROOT / 'rust' / 'target' / 'debug' / 'workflow'
        if not binary.exists():
            self.skipTest('build workflow to run integration cases')
        self.binary.unlink()
        shutil.copy(binary, self.binary)
        for args in [('--help',), ('report',), ('report', '--json'), ('report', '--json', '--repo-root', str(self.root)), ('archive',), ('archive', 'missing', '--apply'), ('remove', 'missing', '--apply')]:
            launched = self.run_launcher(*args, flags=('-I', '-B'))
            direct = subprocess.run([str(self.driver), 'retention', *args], executable=str(self.binary), cwd=self.root, input=b'input', capture_output=True)
            self.assertEqual((launched.returncode, launched.stdout, launched.stderr), (direct.returncode, direct.stdout, direct.stderr), args)
        for name in ('workflow_retention.py', 'renamed.py'):
            driver = self.private / name
            if driver != self.driver:
                shutil.copy(self.driver, driver)
            p = self.run_launcher('archive', '--help', driver=driver)
            self.assertIn(('usage: ' + name + ' archive').encode(), p.stdout)


if __name__ == '__main__':
    unittest.main()
