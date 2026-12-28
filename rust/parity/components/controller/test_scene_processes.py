"""The processes of a scene in adapters/job_resume_wrappers.py, and what the scene says of them at its end."""
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ADAPTERS = Path(__file__).resolve().parent / "adapters"
sys.path.insert(0, str(ADAPTERS))
try:
    import job_resume_wrappers as wrappers
finally:
    sys.path.remove(str(ADAPTERS))


class Processes(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.scene = wrappers.Scene.__new__(wrappers.Scene)
        self.scene.root, self.scene.run, self.scene.names, self.scene.processes = Path(folder.name), {}, {}, {}

    def start(self, **stated):
        process = self.scene.processes["h"] = self.scene.start(stated)
        self.addCleanup(wrappers._end, process)
        return process

    def test_the_end_of_one_that_ends_by_itself_is_waited_for(self):
        process = self.start(sh="echo ready; sleep 0.3", ends=True)
        self.assertEqual(self.scene.alive(), ["process h has ended"])
        # Nobody has collected it: its number is still its own, and its group can get the signal of the end.
        self.assertIsNone(process.returncode)
        self.assertEqual(wrappers._read(f"/proc/{process.pid}/stat").rpartition(")")[2].split()[0], "Z")

    def test_one_that_stays_runs(self):
        self.start(ends=True)
        with mock.patch.object(wrappers, "ENDS_WITHIN", 0.3):
            self.assertEqual(self.scene.alive(), ["process h runs"])

    def test_another_one_is_looked_at_once(self):
        self.start()
        with mock.patch.object(wrappers.time, "sleep", side_effect=AssertionError("it waits")):
            self.assertEqual(self.scene.alive(), ["process h runs"])


if __name__ == "__main__":
    unittest.main()
