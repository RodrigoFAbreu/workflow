import ast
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
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
oracle_spec = importlib.util.spec_from_file_location('state_launcher_oracle', ROOT / 'rust' / 'parity' / 'oracle.py')
oracle = importlib.util.module_from_spec(oracle_spec)
sys.modules[oracle_spec.name] = oracle
oracle_spec.loader.exec_module(oracle)
SCRIPTS = oracle.frozen_scripts()

INTERFACES = {
    'state': {
        'state_transaction': 'repo_root mutator path before_publish on_failure',
        'validate_local_plan_review_preconditions': 'work_item',
        'validate_local_plan_review_preconditions_bound': 'repo_root work_item',
        'validate_local_implementation_review_preconditions': 'work_item',
        'verify_implementation_review_bundle': 'repo_root work_item_id state',
        'review_stage_gate_context': 'repo_root state work_item_id stage',
        'record_local_plan_review': 'state work_item_id verdict bundle_id review_content_id round now audit verdict_text',
        'record_local_implementation_review': 'state work_item_id verdict bundle_id review_content_id round now audit verdict_text',
        'local_review_audit': 'repo_root state work_item_id stage feedback_text feedback_path',
        'commit_pending_applying_review_feedback_entry': 'repo_root work_item_id attribution',
        '_write_review_feedback_atomically': 'path text',
    },
    'fingerprint': {
        'assert_local_generation_matches': 'repo_root manifest_path require_metadata',
        'assert_bundle_not_rejected': 'repo_root work_item_id',
        'assert_feedback_not_owned_by_other_work_item': 'existing_content work_item_id state',
        'ensure_feedback_dir': 'repo_root work_item_id',
        'assert_verdict_well_formed': 'content',
        'resolve_bundle_dir': 'repo_root work_item_id stage',
        'resolve_feedback_dir': 'repo_root work_item_id',
        'compute_bundle_id': 'bundle_dir manifest_content_override',
        'compute_review_content_id_plan_stage_for_work_item': 'repo_root work_item_id base',
        'read_plan_stage_manifest_fields': 'manifest_path',
    },
}

class StateFingerprintLaunchTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.private = self.root / 'private'
        self.private.mkdir()
        for source in SCRIPTS.glob('*.py'):
            shutil.copy(source, self.private / source.name)
        shutil.copy(HERE / 'workflow_launch.py', self.private)
        self.drivers = {}
        for word in INTERFACES:
            source = (SCRIPTS / f'workflow_{word}.py').read_text()
            marker = 'if __name__ == "__main__":\n'
            self.assertEqual(source.count(marker), 1)
            driver = self.private / f'workflow_{word}.py'
            driver.write_text(source[:source.index(marker)] + (HERE / f'workflow_{word}_main.py').read_text())
            self.drivers[word] = driver
        self.binary = self.root / 'scripts' / 'workflow'
        self.binary.parent.mkdir()
        self.binary.write_text("#!/usr/bin/python3\nimport json,os,sys\nprint(json.dumps([sys.argv[1:],os.getcwd(),sys.stdin.read(),os.getenv('MARK'),os.getenv('WORKFLOW_PRIVATE_EXECUTABLE')]))\nprint('fixture stderr',file=sys.stderr)\nsys.exit(int(os.getenv('EXIT','0')))\n")
        self.binary.chmod(0o755)

    def run_driver(self, word, *args, cwd=None, env=None, flags=('-I',), driver=None):
        e = os.environ.copy()
        for name in ('WORKFLOW_PRIVATE_EXECUTABLE', 'GIT_DIR', 'GIT_WORK_TREE'):
            e.pop(name, None)
        e.update(env or {})
        e['GIT_CEILING_DIRECTORIES'] = str(self.root.parent)
        command = [sys.executable, *flags, str(driver or self.drivers[word]), *args]
        if flags == ('-I',):
            command = [sys.executable, *flags, '-c',
                       'import runpy,sys; sys.path.insert(0,sys.argv[1]); sys.argv=sys.argv[2:]; runpy.run_path(sys.argv[0],run_name="__main__")',
                       str(self.private), str(driver or self.drivers[word]), *args]
        return subprocess.run(command, cwd=cwd or self.root,
                              env=e, input='input', text=True, capture_output=True)

    def test_symlinked_launchers_resolve_repository_and_argv(self):
        elsewhere = self.root / 'elsewhere'
        elsewhere.mkdir()
        (elsewhere / 'scripts').mkdir()
        (elsewhere / 'scripts' / 'workflow').symlink_to(self.binary)
        for word in INTERFACES:
            with self.subTest(word=word):
                link = elsewhere / f'workflow_{word}.py'
                link.symlink_to(self.drivers[word])
                direct = self.run_driver(word, 'example', cwd=elsewhere)
                linked = self.run_driver(word, 'example', cwd=elsewhere, driver=link)
                self.assertEqual(direct.returncode, 0, direct.stderr)
                self.assertEqual(linked.returncode, 0, linked.stderr)
                self.assertEqual(json.loads(linked.stdout)[:2], json.loads(direct.stdout)[:2])

    def test_forwarding_and_fallback(self):
        for word in INTERFACES:
            for flags in [('-I',), ('-B', '-E', '-s')]:
                for code in range(4):
                    with self.subTest(word=word, flags=flags, code=code):
                        p = self.run_driver(word, '--example', 'value', flags=flags, env={'EXIT': str(code), 'MARK': 'yes'})
                        self.assertEqual(p.returncode, code, p.stderr)
                        self.assertEqual(json.loads(p.stdout), [[word, '--example', 'value'], str(self.root), 'input', 'yes', None])
                        self.assertEqual(p.stderr, 'fixture stderr\n')

    def test_git_root_and_handoff(self):
        subprocess.run(['git', 'init', '-q', str(self.root)], check=True)
        sub = self.root / 'sub'
        sub.mkdir()
        for word in INTERFACES:
            p = self.run_driver(word, 'arg', cwd=sub)
            self.assertEqual(json.loads(p.stdout)[:2], [[word, 'arg'], str(sub)])
            p = self.run_driver(word, cwd=sub, env={'WORKFLOW_PRIVATE_EXECUTABLE': str(self.binary)})
            self.assertIsNone(json.loads(p.stdout)[-1])
            missing = self.root / 'missing'
            p = self.run_driver(word, cwd=sub, env={'WORKFLOW_PRIVATE_EXECUTABLE': str(missing)})
            self.assertEqual((p.returncode, p.stdout), (1, ''))
            self.assertIn(str(missing), p.stderr)

    def test_handoff_does_not_consult_git(self):
        stub = self.root / 'git'
        marker = self.root / 'git-called'
        stub.write_text('#!/bin/sh\ntouch "$(dirname "$0")/git-called"\nexit 1\n')
        stub.chmod(0o755)
        env = {'PATH': str(self.root) + os.pathsep + os.environ.get('PATH', '')}
        for word in INTERFACES:
            with self.subTest(word=word):
                marker.unlink(missing_ok=True)
                p = self.run_driver(word, env={**env, 'WORKFLOW_PRIVATE_EXECUTABLE': str(self.binary)})
                self.assertEqual(p.returncode, 0, p.stderr)
                self.assertFalse(marker.exists())
                self.run_driver(word, env=env)
                self.assertTrue(marker.exists())

    def test_failure_and_decoys(self):
        self.binary.unlink()
        for decoy in (self.private / 'workflow', self.root / 'workflow'):
            decoy.write_text('#!/bin/sh\nexit 0\n')
            decoy.chmod(0o755)
        for executable in (False, True):
            if executable:
                self.binary.write_text('not executable')
                self.binary.chmod(0o644)
            for word in INTERFACES:
                p = self.run_driver(word, env={'PATH': str(self.root) + os.pathsep + os.environ.get('PATH', '')})
                self.assertEqual((p.returncode, p.stdout), (1, ''))
                self.assertEqual(len(p.stderr.splitlines()), 1)
                self.assertIn(str(self.binary), p.stderr)

    def test_imports_and_literals(self):
        with patch.object(sys, 'path', [str(self.private)] + sys.path):
            for word, names in INTERFACES.items():
                spec = importlib.util.spec_from_file_location('copied_' + word, self.drivers[word])
                module = importlib.util.module_from_spec(spec)
                spec.loader.exec_module(module)
                for name, params in names.items():
                    self.assertEqual(list(inspect.signature(getattr(module, name)).parameters), params.split(), name)
                if word == 'state':
                    frozen_spec = importlib.util.spec_from_file_location('frozen_state', SCRIPTS / 'workflow_state.py')
                    frozen = importlib.util.module_from_spec(frozen_spec)
                    frozen_spec.loader.exec_module(frozen)
                    for name in ('KNOWN_PHASES', 'TERMINAL_PHASES', 'PLAN_REVIEW_READY_PHASES', 'PLAN_REVIEW_NON_READY_PHASES'):
                        self.assertEqual(getattr(module, name), getattr(frozen, name), name)
                    self.assertTrue(hasattr(module, 'PlanReviewBindingInconsistentError'))
        literals = {'_LEFTOVER_STAGING_PREFIXES': ('current.staging-', '.pin.staging-', 'current.old-', '.pin.old-'),
                    'CHANGES_SINCE_REVIEW_FILE': 'CHANGES_SINCE_REVIEW.md', 'STAGE_BASELINE_DIR': 'review-baselines'}
        tree = ast.parse(self.drivers['fingerprint'].read_text())
        found = {}
        for node in tree.body:
            targets = node.targets if isinstance(node, ast.Assign) else [node.target] if isinstance(node, ast.AnnAssign) else []
            for target in targets:
                if isinstance(target, ast.Name) and target.id in literals:
                    found[target.id] = ast.literal_eval(node.value)
        self.assertEqual(found, literals)

    def test_real_binary(self):
        binary = ROOT / 'rust' / 'target' / 'debug' / 'workflow'
        if not binary.exists():
            if os.getenv('CI') == 'true' or os.getenv('GITHUB_ACTIONS') == 'true':
                self.fail(f'missing workflow binary: {binary}')
            self.skipTest('build workflow to run integration cases')
        for word in INTERFACES:
            p = self.run_driver(word, '--help', env={'WORKFLOW_PRIVATE_EXECUTABLE': str(binary)})
            self.assertEqual(p.returncode, 0, p.stderr)
            self.assertIn(f'usage: workflow_{word}.py', p.stdout)
        p = self.run_driver('state', '--invalid', env={'WORKFLOW_PRIVATE_EXECUTABLE': str(binary)})
        self.assertEqual(p.returncode, 2)
        self.assertIn('workflow_state.py', p.stderr)

if __name__ == '__main__':
    unittest.main()
