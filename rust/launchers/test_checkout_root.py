"""Which `scripts/workflow` a launcher selects without an explicit root, and that it starts nothing else."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
SCRIPTS = HERE.parents[1] / 'scripts'
MAIN = 'if __name__ == "__main__":\n'
# The launchers that look for the root, each with arguments for its program.
LOOKING = {'state': ['--help'], 'fingerprint': ['HEAD'], 'backlog': ['status'], 'prepare-review': ['HEAD']}
# These take the root from their arguments, their own place or the current folder.
OTHERS = {'protocol': ['describe'], 'retention': ['report']}


class CheckoutRootTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.base = Path(self.tmp.name).resolve()
        package = self.base / 'package/scripts'
        package.mkdir(parents=True)
        for source in SCRIPTS.glob('*.py'):
            shutil.copy(source, package)
        shutil.copy(HERE / 'workflow_launch.py', package)
        self.commands = {'prepare-review': [str(HERE / 'prepare-ai-review.sh')]}
        for word in ('state', 'fingerprint', 'backlog', 'protocol', 'retention'):
            driver = package / f'workflow_{word}.py'
            body = driver.read_text().split(MAIN)[0]
            driver.write_text(body + (HERE / f'workflow_{word}_main.py').read_text())
            self.commands[word] = [sys.executable, '-B', str(driver)]
        self.stub(self.base / 'package')

    def stub(self, folder):
        """A binary under `folder` that prints its own path."""
        binary = folder / 'scripts/workflow'
        binary.parent.mkdir(parents=True, exist_ok=True)
        binary.write_text('#!/bin/bash\nprintf %s "$0"\n')
        binary.chmod(0o755)
        return folder

    def git(self, *args):
        env = {name: value for name, value in os.environ.items() if not name.startswith('GIT_')}
        command = ['git', '-c', 'user.name=a', '-c', 'user.email=a@b', *map(str, args)]
        return subprocess.run(command, env=env, check=True, capture_output=True, text=True).stdout

    def run_launcher(self, word, cwd, env=None):
        e = {name: value for name, value in os.environ.items() if not name.startswith('GIT_')}
        e.pop('WORKFLOW_PRIVATE_EXECUTABLE', None)
        e.update({'PWD': str(cwd), **(env or {})})
        return subprocess.run([*self.commands[word], *{**LOOKING, **OTHERS}[word]], cwd=cwd, env=e,
                              capture_output=True, text=True)

    def assert_root(self, cwd, root, env=None):
        for word in LOOKING:
            with self.subTest(word=word, cwd=str(cwd)):
                done = self.run_launcher(word, cwd, env)
                self.assertEqual((done.returncode, done.stderr), (0, ''))
                selected = done.stdout
                self.assertTrue(selected.endswith('/scripts/workflow'), selected)
                self.assertEqual(os.path.realpath(selected), f'{root}/scripts/workflow')

    def test_the_root_of_a_checkout(self):
        main = self.stub(self.base / 'main')
        self.git('init', '-q', main)
        self.git('-C', main, 'add', '.')
        self.git('-C', main, 'commit', '-qm', 'one')
        linked = self.base / 'linked'
        self.git('-C', main, 'worktree', 'add', '-q', '--detach', linked)
        for root in (main, linked):
            deep = root / 'a/b'
            deep.mkdir(parents=True)
            for cwd in (root, deep):
                self.assertEqual(self.git('-C', cwd, 'rev-parse', '--show-toplevel'), f'{root}\n')
                self.assert_root(cwd, root)
        link = self.base / 'link'
        link.symlink_to(main / 'a/b')
        self.assert_root(link, main)

    def test_the_nearest_checkout(self):
        outer = self.stub(self.base / 'outer')
        (outer / '.git').mkdir()
        inner = self.stub(outer / 'inner')
        (inner / '.git').write_text('gitdir: elsewhere\n')
        (inner / 'deep').mkdir()
        self.assert_root(inner / 'deep', inner)
        os.mkfifo(self.stub(outer / 'other') / '.git')
        self.assert_root(outer / 'other', outer)

    def test_names_of_folders(self):
        for name in ('with  space', 'new\nline', 'end\n', '\n', '-n', '*', '\\', "$(x)'\""):
            root = self.stub(self.base / 'names' / name)
            (root / '.git').mkdir()
            (root / name).mkdir()
            self.assert_root(root, root)
            self.assert_root(root / name, root)

    def test_the_current_folder_without_a_checkout(self):
        plain = self.stub(self.base / 'plain')
        self.assert_root(plain, plain)
        link = self.base / 'link'
        link.symlink_to(plain)
        self.assert_root(link, plain)
        for word in LOOKING:
            done = self.run_launcher(word, '/')
            self.assertEqual((done.returncode, done.stdout), (1, ''))
            self.assertEqual(done.stderr, '/scripts/workflow: No such file or directory\n')

    @unittest.skipIf(os.geteuid() == 0, 'the folders of the system belong to this user')
    def test_the_checkout_of_another_user(self):
        root = self.stub(self.base / 'main')
        deep = self.stub(root / 'deep')
        (root / '.git').symlink_to('/usr')
        self.assertNotEqual((root / '.git').stat().st_uid, os.geteuid())
        self.assert_root(deep, deep)

    def test_only_the_folders_count(self):
        main = self.stub(self.base / 'main')
        self.git('init', '-q', main)
        other = self.stub(self.base / 'other')
        self.git('init', '-q', other)
        for env in ({'GIT_DIR': str(other / '.git')},
                    {'GIT_DIR': str(other / '.git'), 'GIT_WORK_TREE': str(other)},
                    {'GIT_CEILING_DIRECTORIES': str(main)}):
            (main / 'sub').mkdir(exist_ok=True)
            self.assert_root(main / 'sub', main, env)
        self.assert_root(main / '.git', main)
        bare = self.stub(main / 'bare')
        self.git('init', '-q', '--bare', bare)
        self.assert_root(bare, main)

    def test_no_other_program_is_started(self):
        root = self.stub(self.base / 'main')
        (root / '.git').mkdir()
        started = self.base / 'started'
        for name in ('git', 'pwd', 'dirname', 'readlink', 'realpath'):
            program = root / 'bin' / name
            program.parent.mkdir(exist_ok=True)
            program.write_text(f"#!/bin/bash\necho {name} >> '{started}'\nexit 97\n")
            program.chmod(0o755)
        path = {'PATH': f"{root / 'bin'}:{os.environ['PATH']}"}
        for word in {**LOOKING, **OTHERS}:
            for handoff in ({}, {'WORKFLOW_PRIVATE_EXECUTABLE': str(root / 'scripts/workflow')}):
                with self.subTest(word=word, handoff=bool(handoff)):
                    started.unlink(missing_ok=True)
                    done = self.run_launcher(word, root, {**path, **handoff})
                    self.assertEqual((done.returncode, done.stderr), (0, ''))
                    self.assertTrue(done.stdout.endswith('/scripts/workflow'))
                    self.assertFalse(started.exists())


if __name__ == '__main__':
    unittest.main()
