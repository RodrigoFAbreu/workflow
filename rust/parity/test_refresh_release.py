"""The inputs that name the current release follow the frozen Workflow release."""
import importlib.util
import json
from pathlib import Path
import shutil
import tempfile
import unittest
from unittest import mock

TOOL = Path(__file__).parent / 'tools/protocol_p3/refresh_release.py'
spec = importlib.util.spec_from_file_location('refresh_release', TOOL)
refresh = importlib.util.module_from_spec(spec)
spec.loader.exec_module(refresh)


class RefreshReleaseTest(unittest.TestCase):
    def test_committed_inputs_are_current(self):
        self.assertEqual(refresh.refresh(check=True), [])

    def copy(self, cases):
        names = ['protocol-p3-op-verify-' + suffix for suffix, _, _ in refresh.CASESPEC]
        names += ['a2a-gs-pending-' + suffix for suffix, _ in refresh.PENDING_CASES]
        for case in names:
            shutil.copytree(refresh.CASES / case, cases / case, symlinks=True)

    def test_the_inputs_follow_a_new_release(self):
        with tempfile.TemporaryDirectory() as tmp:
            cases = Path(tmp)
            self.copy(cases)
            with mock.patch.object(refresh, 'current_release', lambda: '9.8.7'):
                changed = refresh.refresh(cases)
                self.assertEqual(refresh.refresh(cases, check=True), [])
            self.assertEqual(len(changed), len(refresh.CASESPEC) + len(refresh.PENDING_CASES))
            for suffix, part in refresh.PENDING_CASES:
                name = Path('a2a-gs-pending-' + suffix) / 'case.json'
                old, new = ((root / name).read_text(encoding='utf-8') for root in (refresh.CASES, cases))
                state = json.loads(json.loads(new)['repo'][part][refresh.STATE])
                approval = state['work_items']['wi']['technical_approval']
                self.assertEqual(approval['policy_evidence']['workflow_release'], '9.8.7')
                # Nothing else of the file changes: older records keep their release.
                self.assertEqual(new.count('9.8.7'), 1)
                before, after = new.split('9.8.7')
                self.assertEqual(old, before + refresh.current_release() + after)
            self.assertEqual(len(refresh.refresh(cases)), len(changed))
            for path in changed:
                self.assertEqual(path.read_bytes(), (refresh.CASES / path.relative_to(cases)).read_bytes())

    def test_check_reports_stale_without_writing(self):
        with tempfile.TemporaryDirectory() as tmp:
            cases = Path(tmp)
            self.copy(cases)
            path = cases / 'protocol-p3-op-verify-record-list/case.json'
            data = path.read_bytes().replace(refresh.current_release().encode(), b'0.0.0')
            path.write_bytes(data)
            self.assertEqual(refresh.refresh(cases, check=True), [path])
            self.assertEqual(path.read_bytes(), data)
            self.assertEqual(refresh.refresh(cases), [path])
            self.assertEqual(refresh.refresh(cases, check=True), [])


if __name__ == '__main__':
    unittest.main()
