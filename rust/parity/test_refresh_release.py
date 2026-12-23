"""The verify record inputs follow the frozen Workflow release."""
import importlib.util
from pathlib import Path
import shutil
import tempfile
import unittest

TOOL = Path(__file__).parent / 'tools/protocol_p3/refresh_release.py'
spec = importlib.util.spec_from_file_location('refresh_release', TOOL)
refresh = importlib.util.module_from_spec(spec)
spec.loader.exec_module(refresh)


class RefreshReleaseTest(unittest.TestCase):
    def test_committed_inputs_are_current(self):
        self.assertEqual(refresh.refresh(check=True), [])

    def test_check_reports_stale_without_writing(self):
        with tempfile.TemporaryDirectory() as tmp:
            cases = Path(tmp)
            for suffix, _, _ in refresh.CASESPEC:
                case = 'protocol-p3-op-verify-' + suffix
                shutil.copytree(refresh.CASES / case, cases / case, symlinks=True)
            path = cases / 'protocol-p3-op-verify-record-list/case.json'
            data = path.read_bytes().replace(refresh.current_release().encode(), b'0.0.0')
            path.write_bytes(data)
            self.assertEqual(refresh.refresh(cases, check=True), [path])
            self.assertEqual(path.read_bytes(), data)
            self.assertEqual(refresh.refresh(cases), [path])
            self.assertEqual(refresh.refresh(cases, check=True), [])


if __name__ == '__main__':
    unittest.main()
