import importlib.util
import inspect
import json
import os
import re
import tarfile
import io
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
oracle_spec = importlib.util.spec_from_file_location('retention_launcher_oracle', ROOT / 'rust' / 'parity' / 'oracle.py')
oracle = importlib.util.module_from_spec(oracle_spec)
sys.modules[oracle_spec.name] = oracle
oracle_spec.loader.exec_module(oracle)
SCRIPTS = oracle.frozen_scripts()


class RetentionLauncherTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.private = self.root / 'private' / 'scripts'
        self.private.mkdir(parents=True)
        for p in SCRIPTS.glob('*.py'):
            shutil.copy(p, self.private / p.name)
        shutil.copy(HERE / 'workflow_launch.py', self.private)
        self.driver = self.private / 'workflow_retention.py'
        source = self.driver.read_text()
        main = 'if __name__ == "__main__":\n    sys.exit(main())\n'
        self.assertTrue(source.endswith(main))
        self.driver.write_text(source[:-len(main)] + (HERE / 'workflow_retention_main.py').read_text())
        self.binary = self.private / 'workflow'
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
                self.assertEqual(json.loads(p.stdout), [['retention', 'report', '--repo-root', str(self.private.parent), '--json'], str(self.root), 'input', None])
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
        p = self.run_launcher('report', env={'WORKFLOW_PRIVATE_EXECUTABLE': str(self.binary)})
        self.assertEqual(json.loads(p.stdout)[0], ['retention', 'report', '--repo-root', str(self.private.parent)])
        p = self.run_launcher('report', env={'WORKFLOW_PRIVATE_EXECUTABLE': '/absent'})
        self.assertEqual((p.returncode, p.stdout), (1, b''))
        self.assertIn(b'/absent', p.stderr)
        self.assertEqual(self.run_launcher('report', '--repo-root', str(other), '--help').stdout, b'selected')
        self.assertEqual(self.run_launcher('report', '--', '--repo-root', str(other)).returncode, 0)
        self.assertEqual(self.run_launcher('--repo-root', str(other), 'report').returncode, 0)

    def test_absolute_launcher_cutover_default(self):
        outside = self.root / 'unrelated'
        (outside / 'scripts').mkdir(parents=True)
        subprocess.run(['git', 'init', '-q', str(outside)], check=True)
        chosen = outside / 'scripts' / 'workflow'
        chosen.write_text('#!/bin/sh\nprintf cwd-repo\n')
        chosen.chmod(0o755)
        code = ('import sys; sys.path.insert(0, sys.argv[1]); '
                'import workflow_retention as r; print(r._parse(["report"]).repo_root)')
        frozen = subprocess.run([sys.executable, '-I', '-c', code, str(self.private)],
                                cwd=outside, capture_output=True, check=True)
        self.assertEqual(frozen.stdout.decode().strip(), str(self.private.parent))
        p = self.run_launcher('report', cwd=outside)
        self.assertEqual(json.loads(p.stdout)[0], ['retention', 'report', '--repo-root', str(self.private.parent)])
        self.assertEqual(self.run_launcher('report', '--repo-root', str(outside), cwd=outside).stdout, b'cwd-repo')

    def test_probe_exception_uses_script_root(self):
        source = self.driver.read_text()
        marker = 'if __name__ == "__main__":\n'
        self.driver.write_text(source.replace(marker, 'def _parse(argv):\n    raise ValueError("probe failed")\n\n' + marker))
        result = self.run_launcher('report')
        self.assertEqual(json.loads(result.stdout)[0], ['retention', 'report'])
        self.assertEqual(result.returncode, 0)

    def test_symlinked_launcher_names_resolved_repository(self):
        elsewhere = self.root / 'elsewhere'
        elsewhere.mkdir()
        link = elsewhere / 'workflow_retention.py'
        link.symlink_to(self.driver)
        p = self.run_launcher("report", "--json", driver=link, cwd=elsewhere)
        self.assertEqual(p.returncode, 0, p.stderr)
        argv, *_ = json.loads(p.stdout)
        self.assertEqual(argv, ['retention', 'report', '--repo-root', str(self.private.parent.resolve()), '--json'])
        code = ('import sys; sys.path.insert(0, sys.argv[1]); '
                'import runpy; m = runpy.run_path(sys.argv[2]); print(m["_parse"](["report"]).repo_root)')
        frozen = subprocess.run([sys.executable, '-I', '-c', code, str(self.private), str(link)],
                                cwd=elsewhere, capture_output=True, check=True)
        self.assertEqual(frozen.stdout.decode().strip(), str(self.private.parent.resolve()))

    def test_missing_and_decoys(self):
        self.binary.unlink()
        decoy = self.root / 'workflow'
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
        original = load('retention_original', SCRIPTS / 'workflow_retention.py')
        copied = load('retention_copy', self.driver)
        for name, value in vars(original).items():
            if (inspect.isfunction(value) or inspect.isclass(value)) and value.__module__ == original.__name__:
                expected = inspect.signature(value)
                actual = inspect.signature(getattr(copied, name))
                # Function defaults are recreated by the second import.
                params = [p.replace(default=getattr(original, p.default.__name__))
                          if inspect.isfunction(p.default) and p.default.__module__ == copied.__name__
                          else p for p in actual.parameters.values()]
                self.assertEqual(expected, actual.replace(parameters=params), name)
            self.assertTrue(hasattr(copied, name), name)

    def test_real_binary(self):
        binary = ROOT / 'rust' / 'target' / 'debug' / 'workflow'
        if not binary.exists():
            self.skipTest('build workflow to run integration cases')
        self.binary.unlink()
        shutil.copy(binary, self.binary)
        for args in [('--help',), ('report',), ('report', '--json'), ('report', '--json', '--repo-root', str(self.private.parent)), ('archive',), ('archive', 'missing', '--apply'), ('remove', 'missing', '--apply')]:
            launched = self.run_launcher(*args, flags=('-I', '-B'))
            forwarded = [args[0], '--repo-root', str(self.private.parent), *args[1:]] if (args[0] == 'report' or (args[0] in ('archive', 'remove') and len(args) > 1)) and '--repo-root' not in args else list(args)
            direct = subprocess.run([str(self.driver), 'retention', *forwarded], executable=str(self.binary), cwd=self.root, input=b'input', capture_output=True)
            self.assertEqual((launched.returncode, launched.stdout, launched.stderr), (direct.returncode, direct.stdout, direct.stderr), args)
        frozen = self.private / 'frozen.py'
        shutil.copy(SCRIPTS / 'workflow_retention.py', frozen)
        for args in [('report', '--help'), ('prune', '-h'), ('archive',),
                     ('report', '--bad-option'), ('archive', 'missing', '--apply'),
                     ('remove', 'missing', '--apply'), ('prune',), ('prune', '--apply')]:
            launched = self.run_launcher(*args)
            original = subprocess.run([sys.executable, '-I', str(frozen), *args], cwd=self.root, capture_output=True)
            self.assertEqual((launched.returncode, launched.stdout, launched.stderr),
                             (original.returncode, original.stdout, original.stderr), args)
        for name in ('workflow_retention.py', 'renamed.py'):
            driver = self.private / name
            if driver != self.driver:
                shutil.copy(self.driver, driver)
            p = self.run_launcher('archive', '--help', driver=driver)
            self.assertIn(('usage: ' + name + ' archive').encode(), p.stdout)

    def test_real_binary_apply_parity(self):
        binary = ROOT / 'rust' / 'target' / 'debug' / 'workflow'
        if not binary.exists():
            self.skipTest('build workflow to run integration cases')
        if not shutil.which('zstd'):
            self.skipTest('zstd is required for archive and remove integration')
        # The forge resolver requires gh outside both the fixture and temp roots.
        with tempfile.TemporaryDirectory(dir=ROOT, prefix='.retention-gh-') as gh_dir:
            gh = Path(gh_dir) / 'gh'
            gh.write_text("#!/usr/bin/python3\nimport json,sys\n"
                          "print(json.dumps({'isInOrganization': False} if sys.argv[1:3] == ['repo', 'view'] else "
                          "[{'state': 'MERGED', 'headRefOid': sys.argv[sys.argv.index('--search')+1], "
                          "'number': 4, 'url': 'https://github.com/owner/project/pull/4'}]))\n")
            gh.chmod(0o755)
            env = os.environ.copy()
            env.update(PATH=gh_dir + os.pathsep + env.get('PATH', ''), TMPDIR=str(self.root))
            env.pop('WORKFLOW_PRIVATE_EXECUTABLE', None)
            outside = self.root / 'unrelated'
            outside.mkdir()
            subprocess.run(['git', 'init', '-q', str(outside)], check=True)
            before = sorted(str(p.relative_to(outside)) for p in outside.rglob('*'))
            fixture = ROOT / 'rust/parity/cases/rt3-archive-apply-new/input/repo'
            roots = [self.root / name / 'repo' for name in ('launcher', 'direct', 'python')]
            for root in roots:
                shutil.copytree(fixture, root)
                subprocess.run(['git', 'init', '-q', str(root)], check=True)
                subprocess.run(['git', '-C', str(root), 'remote', 'add', 'origin',
                                'https://github.com/owner/project.git'], check=True)
                (root / 'scripts').mkdir()
                shutil.copy(binary, root / 'scripts/workflow')
                for script in self.private.glob('*.py'):
                    shutil.copy(script, root / 'scripts' / script.name)
                if root == roots[2]:
                    shutil.copy(SCRIPTS / 'workflow_retention.py', root / 'scripts/workflow_retention.py')
            def run(root, kind, args):
                cmd = ([sys.executable, '-I', str(root / 'scripts/workflow_retention.py')] if kind == 'launcher' else
                       [str(root / 'scripts/workflow'), 'retention'] if kind == 'direct' else
                       [sys.executable, '-I', str(root / 'scripts/workflow_retention.py')])
                return subprocess.run([*cmd, *args, *(['--repo-root', str(root)] if kind == 'direct' else []),
                                       '--archive-root', str(root.parent / 'archives')],
                                      cwd=outside, env=env, capture_output=True)
            def normalize(data, root):
                data = data.replace(os.fsencode(root.parent), b'<ROOT>')
                return re.sub(rb'\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?(?:Z|\+00:00)', b'<TIME>', data)
            def tree(root):
                result = {}
                for path in sorted(root.parent.rglob('*')):
                    rel = path.relative_to(root.parent)
                    if len(rel.parts) > 1 and rel.parts[0] == 'repo' and rel.parts[1] in ('.git', 'scripts'):
                        continue
                    if path.is_dir():
                        result[str(rel)] = 'dir'
                    elif path.name.endswith('.tar.zst'):
                        raw = subprocess.check_output(['zstd', '-dc', str(path)])
                        with tarfile.open(fileobj=io.BytesIO(raw)) as archive:
                            result[str(rel)] = [(m.name, m.type, archive.extractfile(m).read() if m.isfile() else None)
                                                for m in archive.getmembers()]
                    else:
                        result[str(rel)] = normalize(path.read_bytes(), root)
                return result
            for args in [('report',), ('report', '--json'), ('archive', 'item', '--apply'),
                         ('remove', 'item', '--apply')]:
                results = [run(root, kind, args) for root, kind in zip(roots, ('launcher', 'direct', 'python'))]
                for result in results[:2]:
                    self.assertEqual(result.returncode, 0, (args, result.stderr, result.stdout))
                self.assertEqual((normalize(results[0].stdout, roots[0]), normalize(results[0].stderr, roots[0])),
                                 (normalize(results[1].stdout, roots[1]), normalize(results[1].stderr, roots[1])), args)
                if args[0] in ('archive', 'remove'):
                    self.assertEqual(results[2].returncode, 0, (args, results[2].stderr, results[2].stdout))
                    self.assertEqual(tree(roots[0]), tree(roots[1]), args)
                    self.assertEqual(tree(roots[1]), tree(roots[2]), args)
                    self.assertEqual(before, sorted(str(p.relative_to(outside)) for p in outside.rglob('*')))


if __name__ == '__main__':
    unittest.main()
