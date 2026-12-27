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
oracle_spec = importlib.util.spec_from_file_location('backlog_launcher_oracle', ROOT / 'rust' / 'parity' / 'oracle.py')
oracle = importlib.util.module_from_spec(oracle_spec)
sys.modules[oracle_spec.name] = oracle
oracle_spec.loader.exec_module(oracle)
SCRIPTS = oracle.frozen_scripts()


class BacklogLaunchTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.private = self.root / 'private'
        self.private.mkdir()
        source = (SCRIPTS / 'workflow_backlog.py').read_text()
        marker = 'if __name__ == "__main__":\n'
        self.assertEqual(source.count(marker), 1)
        self.driver = self.private / 'workflow_backlog.py'
        self.driver.write_text(source[:source.index(marker)] + (HERE / 'workflow_backlog_main.py').read_text())
        shutil.copy(HERE / 'workflow_launch.py', self.private)
        self.binary = self.root / 'scripts/workflow'
        self.binary.parent.mkdir()
        self.stub(self.binary, 'root')

    def stub(self, path, label):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text('#!/usr/bin/python3\nimport json,os,sys\nprint(json.dumps([' + repr(label) + ',sys.argv[1:],os.getcwd(),sys.stdin.read(),os.getenv("WORKFLOW_PRIVATE_EXECUTABLE")]))\nprint("err",file=sys.stderr)\nsys.exit(int(os.getenv("EXIT", "0")))\n')
        path.chmod(0o755)

    def test_symlinked_launcher_resolves_repository_and_argv(self):
        elsewhere = self.root / 'elsewhere'
        elsewhere.mkdir()
        self.stub(elsewhere / 'scripts' / 'workflow', 'elsewhere')
        link = elsewhere / 'workflow_backlog.py'
        link.symlink_to(self.driver)
        direct = self.run_driver('status', cwd=elsewhere)
        linked = self.run_driver('status', cwd=elsewhere, driver=link)
        self.assertEqual(direct.returncode, 0, direct.stderr)
        self.assertEqual(linked.returncode, 0, linked.stderr)
        self.assertEqual(json.loads(linked.stdout)[1:3], json.loads(direct.stdout)[1:3])

    def run_driver(self, *args, cwd=None, env=None, flags=('-I',), driver=None):
        e = os.environ.copy()
        for k in ('WORKFLOW_PRIVATE_EXECUTABLE', 'GIT_DIR', 'GIT_WORK_TREE'):
            e.pop(k, None)
        e['GIT_CEILING_DIRECTORIES'] = str(self.root.parent)
        e.update(env or {})
        return subprocess.run([sys.executable, *flags, str(driver or self.driver), *map(str, args)], cwd=cwd or self.root, env=e, input=b'input', capture_output=True)

    def test_forwarding_and_roots(self):
        other = self.root / 'other'
        self.stub(other / 'scripts/workflow', 'other')
        for flags in (('-I',), ('-B', '-E', '-s')):
            for code in (0, 1, 2):
                for args, label in [(['status'], 'root'), (['--repo-root', str(other), 'status'], 'other'), ([f'--repo-root={other}', 'status'], 'other'), (['--repo-root', str(other), 'status', '--help'], 'other'), (['--repo-root', str(other), '--help'], 'other'), (['--repo', str(other), 'status'], 'other'), (['--repo-root', '.', '--repo-root', 'other', 'status'], 'other'), (['--', '--repo-root', str(other), 'status'], 'root'), (['--', 'status'], 'root'), (['--repo-root'], 'root'), (['--repo-root', str(other)], 'other'), (['--repo-root', str(other), 'accept', 'wi', '--release', 'bogus'], 'other'), (['--repo', str(other), 'nosuch'], 'other')]:
                    with self.subTest(flags=flags, code=code, args=args):
                        p = self.run_driver(*args, flags=flags, env={'EXIT': str(code)})
                        self.assertEqual(p.returncode, code, p.stderr)
                        self.assertEqual(json.loads(p.stdout), [label, ['backlog', *args], str(self.root), 'input', None])
                        self.assertEqual(p.stderr, b'err\n')
        subprocess.run(['git', 'init', '-q', str(self.root)], check=True)
        sub = self.root / 'sub'
        sub.mkdir()
        p = self.run_driver('status', cwd=sub)
        self.assertEqual(json.loads(p.stdout)[0], 'root')
        p = self.run_driver('--repo-root=../other', 'status', cwd=sub)
        self.assertEqual(json.loads(p.stdout)[0], 'other')

    def test_handoff_and_failures(self):
        handoff = self.root / 'handoff'
        self.stub(handoff, 'private')
        p = self.run_driver('--repo-root', 'missing', 'status', env={'WORKFLOW_PRIVATE_EXECUTABLE': str(handoff)})
        self.assertEqual(json.loads(p.stdout)[0::4], ['private', None])
        missing = self.root / 'missing'
        p = self.run_driver(env={'WORKFLOW_PRIVATE_EXECUTABLE': str(missing)})
        self.assertEqual((p.returncode, p.stdout, len(p.stderr.splitlines())), (1, b'', 1))
        self.assertIn(os.fsencode(missing), p.stderr)
        self.binary.unlink()
        self.stub(self.private / 'workflow', 'decoy')
        self.stub(self.root / 'workflow', 'decoy')
        for exists in (False, True):
            if exists:
                self.binary.write_text('no')
                self.binary.chmod(0o644)
            p = self.run_driver('status', env={'PATH': str(self.root) + os.pathsep + os.environ.get('PATH', '')})
            self.assertEqual((p.returncode, p.stdout, len(p.stderr.splitlines())), (1, b'', 1))
            self.assertIn(os.fsencode(self.binary), p.stderr)

    def test_import_interface(self):
        modules = []
        for name, path in [('original', SCRIPTS / 'workflow_backlog.py'), ('copied', self.driver)]:
            spec = importlib.util.spec_from_file_location(name, path)
            module = importlib.util.module_from_spec(spec)
            sys.modules[name] = module
            self.addCleanup(sys.modules.pop, name, None)
            spec.loader.exec_module(module)
            modules.append(module)
        for name in ('declared_paths', 'protected_conflicts', '_conflict_error'):
            self.assertEqual(inspect.signature(getattr(modules[0], name)), inspect.signature(getattr(modules[1], name)))
        for name in ('REPRESENTATIVE_ITEM_PAGE', 'DETAIL_PREFIX'):
            self.assertEqual(getattr(modules[0], name), getattr(modules[1], name))

    def test_real_binary(self):
        binary = ROOT / 'rust/target/debug/workflow'
        if not binary.exists():
            self.skipTest('build workflow to run integration cases')
        shutil.copy(binary, self.binary)
        subprocess.run(['git', 'init', '-q', str(self.root)], check=True)
        fixture = ROOT / 'rust/parity/cases/bk2-cli-generate-absent/input/docs'
        shutil.copytree(fixture, self.root / 'docs')
        for args in (['--help'], ['status'], ['accept']):
            p = self.run_driver(*args)
            direct = subprocess.run([str(binary), 'backlog', *args], cwd=self.root, input=b'input', capture_output=True)
            self.assertEqual((p.returncode, p.stdout, p.stderr), (direct.returncode, direct.stdout, direct.stderr), args)
        p = self.run_driver('generate')
        page = self.root / 'docs/ROADMAP.md'
        self.assertEqual(p.returncode, 0, p.stderr)
        generated = page.read_bytes()
        page.unlink()
        direct = subprocess.run([str(binary), 'backlog', 'generate'], cwd=self.root, input=b'input', capture_output=True)
        self.assertEqual((p.returncode, p.stdout, p.stderr, generated), (direct.returncode, direct.stdout, direct.stderr, page.read_bytes()))
        renamed = self.private / 'renamed.py'
        shutil.copy(self.driver, renamed)
        for driver, name in [(self.driver, b'workflow_backlog.py'), (renamed, b'renamed.py')]:
            p = self.run_driver('accept', driver=driver)
            self.assertEqual(p.returncode, 2)
            self.assertIn(b'usage: ' + name + b' accept', p.stderr)


if __name__ == '__main__':
    unittest.main()
