"""The frames of adapters/py_call.py, run on the pinned Controller."""
import json
import subprocess
import sys
import unittest
from pathlib import Path

import components
import oracle

ADAPTERS = Path(__file__).resolve().parent / "adapters"


class PyCall(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tree = oracle.component_tree(components.get("controller"))

    def call(self, function, *args):
        done = subprocess.run(
            [sys.executable, "-B", str(ADAPTERS / "py_call.py"), "--path", str(self.tree), "--path", str(ADAPTERS),
             function], input=json.dumps({"args": args}).encode(), capture_output=True, timeout=60)
        return done.returncode, done.stdout.decode("utf-8")

    def test_values(self):
        for value in (None, [True, 10 ** 30, "é"], {"z": 1, "a": {}}, {"__float__": "0.1"}, {"__float__": "nan"},
                      {"___float__": 1, "____float__": 2}):
            text = json.dumps(value, ensure_ascii=False, separators=(",", ":"))
            self.assertEqual(self.call("controller_wrappers.parity_echo", value), (0, "#json\n" + text))
        self.assertEqual(self.call("controller_wrappers.parity_echo", "a\n"), (0, "#str\na\n"))

    def test_a_refusal_carries_class_code_message_and_evidence(self):
        status, text = self.call("controller.errors.ControllerError", "unused")
        self.assertEqual((status, text), (2, ""))  # an object is no result: a wrapper must convert it
        status, text = self.call("controller.conventional_commit.parse", "Bad")
        tag, _, payload = text.partition("\n")
        refusal = json.loads(payload)
        self.assertEqual((status, tag, list(refusal)), (0, "#refusal", ["class", "code", "message", "evidence"]))
        self.assertEqual((refusal["class"], refusal["evidence"]),
                         ("InvalidTitleError", {"subject": "Bad", "problem": "grammar"}))

    def test_another_exception(self):
        status, text = self.call("controller.conventional_commit.parse", 1)
        self.assertEqual((status, text.partition("\n")[0]), (0, "#exception"))
        self.assertIn("AttributeError: ", text)

    def test_a_wrong_case_gives_no_frame(self):
        for args in ([1.5], [{"__float__": "1"}], [{"__float__": 1}], [{"__float__": "1.0", "x": 1}]):
            self.assertEqual(self.call("controller_wrappers.parity_echo", *args), (2, ""))
        for function in ("controller.no_such.f", "controller.errors.no_such", "nothing"):
            self.assertEqual(self.call(function), (2, ""))


if __name__ == "__main__":
    unittest.main()
