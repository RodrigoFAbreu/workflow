import importlib.util
import os
from pathlib import Path
import shutil
import signal
import subprocess
import tempfile
import sys
import tarfile
import unittest

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
LAUNCHER = HERE / 'prepare-ai-review.sh'
BINARY = ROOT / 'rust/target/debug/workflow'
spec = importlib.util.spec_from_file_location('prepare_oracle', ROOT / 'rust/parity/oracle.py')
oracle = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = oracle
spec.loader.exec_module(oracle)
SCRIPTS = oracle.frozen_scripts()
FROZEN = SCRIPTS / 'prepare-ai-review.sh'


class PrepareReviewLaunchTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.binary = self.root / 'scripts/workflow'
        self.binary.parent.mkdir()
        self.binary.write_text('#!/bin/bash\nprintf "%s\\n" "$$|$*|${WORKFLOW_PRIVATE_EXECUTABLE-unset}|$(cat)"\nprintf error >&2\nexit "${EXIT:-0}"\n')
        self.binary.chmod(0o755)

    def run_launch(self, *args, cwd=None, env=None, launcher=LAUNCHER):
        e = os.environ.copy()
        e.pop('WORKFLOW_PRIVATE_EXECUTABLE', None)
        e.update(env or {})
        return subprocess.run([str(launcher), *args], cwd=cwd or self.root, env=e,
                              input='input', text=True, capture_output=True)

    def test_forwarding(self):
        for code in (0, 1, 7):
            p = self.run_launch('a b', 'implementation', env={'EXIT': str(code)})
            self.assertEqual(p.returncode, code)
            self.assertTrue(p.stdout.endswith('|prepare-review a b implementation|unset|input\n'))
            self.assertEqual(p.stderr, 'error')

    def test_discovery_and_handoff(self):
        subprocess.run(['git', 'init', '-q', str(self.root)], check=True)
        sub = self.root / 'sub'
        sub.mkdir()
        self.assertEqual(self.run_launch(cwd=sub).returncode, 0)
        p = self.run_launch(cwd=sub, env={'WORKFLOW_PRIVATE_EXECUTABLE': str(self.binary)})
        self.assertEqual(p.returncode, 0)
        self.assertIn('|unset|', p.stdout)
        p = self.run_launch(cwd=sub, env={'WORKFLOW_PRIVATE_EXECUTABLE': str(self.root / 'missing')})
        self.assertEqual((p.returncode, p.stdout), (1, ''))
        self.assertEqual(p.stderr, f"{self.root / 'missing'}: No such file or directory\n")
        p = self.run_launch(cwd=sub, env={'WORKFLOW_PRIVATE_EXECUTABLE': str(sub)})
        self.assertEqual((p.returncode, p.stdout, p.stderr), (1, '', f'{sub}: Not a regular file\n'))

    def test_missing_and_nonexecutable(self):
        self.binary.unlink()
        decoy = self.root / 'workflow'
        decoy.write_text('#!/bin/sh\nexit 0\n')
        decoy.chmod(0o755)
        copied = self.root / 'launcher' / 'prepare-ai-review.sh'
        copied.parent.mkdir()
        shutil.copy(LAUNCHER, copied)
        shutil.copy(decoy, copied.parent / 'workflow')
        for exists in (False, True):
            if exists:
                self.binary.write_text('no')
                self.binary.chmod(0o644)
            p = self.run_launch(launcher=copied, env={'PATH': str(self.root) + ':' + os.environ['PATH']})
            self.assertEqual((p.returncode, p.stdout), (1, ''))
            reason = 'Permission denied' if exists else 'No such file or directory'
            self.assertEqual(p.stderr, f'{self.binary}: {reason}\n')

    def test_signal_same_pid(self):
        self.binary.write_text('#!/bin/bash\nprintf "%s\\n" "$$"\nkill -TERM "$$"\n')
        p = subprocess.Popen([str(LAUNCHER)], cwd=self.root, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        out, err = p.communicate()
        self.assertEqual((int(out), p.returncode, err), (p.pid, -signal.SIGTERM, ''))

    @unittest.skipUnless(BINARY.exists(), 'build workflow to run integration cases')
    def test_usage_and_failure(self):
        env = {'WORKFLOW_PRIVATE_EXECUTABLE': str(BINARY)}
        for name in (str(LAUNCHER), os.path.relpath(LAUNCHER, self.root)):
            p = self.run_launch(cwd=self.root, env=env, launcher=name)
            self.assertEqual(p.returncode, 1)
            self.assertTrue(p.stderr.startswith('Usage: ' + name + ' '))
        p = subprocess.run([str(BINARY), 'prepare-review'], capture_output=True, text=True)
        self.assertTrue(p.stderr.startswith('Usage: workflow prepare-review '))
        p = self.run_launch('HEAD', 'functional-review', env=env)
        self.assertEqual((p.returncode, p.stdout), (1, ''))
        self.assertIn('not inside a git repository', p.stderr)

    @unittest.skipUnless(BINARY.exists(), 'build workflow to run integration cases')
    def test_bundle_and_pathspec_environment(self):
        subprocess.run(['git', 'init', '-q', '-b', 'main', str(self.root)], check=True)
        subprocess.run(['git', '-C', str(self.root), 'config', 'user.email', 'test@example.com'], check=True)
        subprocess.run(['git', '-C', str(self.root), 'config', 'user.name', 'Test'], check=True)
        (self.root / '.gitignore').write_text('.ai-review/\nscripts/\n')
        (self.root / 'file').write_text('base\n')
        subprocess.run(['git', '-C', str(self.root), 'add', '.'], check=True)
        subprocess.run(['git', '-C', str(self.root), 'commit', '-qm', 'base'], check=True)
        (self.root / 'file').write_text('changed\n')
        env = os.environ.copy()
        env.update({k: '1' for k in ('GIT_GLOB_PATHSPECS', 'GIT_NOGLOB_PATHSPECS', 'GIT_ICASE_PATHSPECS', 'GIT_LITERAL_PATHSPECS')})
        env['WORKFLOW_PRIVATE_EXECUTABLE'] = str(BINARY)
        # Frozen Bash expects its helper scripts at the worktree root.
        for source in SCRIPTS.glob('*.py'):
            shutil.copy(source, self.binary.parent / source.name)
        snapshots = []
        for command in (FROZEN, LAUNCHER):
            p = subprocess.run([str(command), 'HEAD', 'functional-review'], cwd=self.root, env=env, capture_output=True)
            self.assertEqual(p.returncode, 0, p.stderr.decode(errors='replace'))
            tree = self.root / '.ai-review/current'
            snapshot = {str(f.relative_to(tree)): f.read_bytes() for f in tree.rglob('*') if f.is_file()}
            with tarfile.open(self.root / '.ai-review/review-bundle.tar.gz') as archive:
                snapshot.update({'archive/' + m.name: archive.extractfile(m).read()
                                 for m in archive.getmembers() if m.isfile()})
            snapshots.append(snapshot)
            shutil.rmtree(self.root / '.ai-review')
        for snapshot in snapshots:
            for name in ('CHANGED_FILES.txt', 'archive/current/CHANGED_FILES.txt'):
                snapshot[name] = b'\n'.join(b'generated: <time>' if line.startswith(b'generated:') else line for line in snapshot[name].split(b'\n'))
        self.assertEqual(*snapshots)


if __name__ == '__main__':
    unittest.main()
