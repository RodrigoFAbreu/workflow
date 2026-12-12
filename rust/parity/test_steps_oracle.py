"""The Python reference steps (`tools/steps/`, slice A2a) copy two passages of the frozen sources
that no function exposes. A change to either copy or to the frozen text fails here."""
import ast
import re
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
FROZEN = HERE.parents[1] / "scripts" / "workflow_state.py"
ORACLE = HERE / "tools" / "steps" / "steps_a2a.py"


def function(path, name):
    source = path.read_text("utf-8")
    for node in ast.walk(ast.parse(source)):
        if isinstance(node, ast.FunctionDef) and node.name == name:
            return source, node
    raise AssertionError("%s has no function %s" % (path.name, name))


def preflight(path, name):
    """The two `FloorCommitPreflightError` raises of a function, each with the test of the `if`
    that guards it, as normalised source text."""
    source, fn = function(path, name)

    def norm(node):
        text = ast.get_source_segment(source, node)
        text = text.replace("ws.", "").replace("work_item_id", "wi")
        return re.sub(r"\s+", " ", text).strip()

    out = []
    for node in ast.walk(fn):
        if isinstance(node, ast.If):
            for stmt in node.body:
                call = stmt.exc if isinstance(stmt, ast.Raise) else None
                if isinstance(call, ast.Call) and getattr(call.func, "id", getattr(call.func, "attr", None)) \
                        == "FloorCommitPreflightError":
                    out.append((norm(node.test), norm(call)))
    return sorted(out)


class AcceptancePreflightTest(unittest.TestCase):
    def test_the_copied_preflight_is_the_frozen_commands(self):
        frozen = preflight(FROZEN, "_commit_gate_policy_floor_cli")
        copy = preflight(ORACLE, "policy_floor_commit")
        self.assertEqual(len(frozen), 2, frozen)
        self.assertEqual(copy, frozen)


if __name__ == "__main__":
    unittest.main()
