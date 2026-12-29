"""Slow cases have a time limit of their own.

The harness's default (120 s a side) is too short on a slow CI machine for a case of which one side
takes more than about 40 s here. `shard-costs.json` has the milliseconds of both sides of a case
(`both` and `check`), of which about three quarters are the Python side.
"""
import json
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
#: A case whose cost is above this has a `timeout` of at least LIMIT_SECONDS: 3/4 of it is 40 s.
SLOW_COST_MS = 53_000
LIMIT_SECONDS = 300


def without_a_limit(costs, cases):
    """The slow cases of the folder `cases` whose case.json states no limit of at least LIMIT_SECONDS."""
    found = []
    for case, ms in sorted(costs.items()):
        path = cases / case / "case.json"
        if ms > SLOW_COST_MS and path.is_file():
            if json.loads(path.read_text("utf-8")).get("timeout", 0) < LIMIT_SECONDS:
                found.append(case)
    return found


class LimitsTest(unittest.TestCase):
    def test_every_slow_case_has_a_limit_of_its_own(self):
        costs = json.loads((HERE / "shard-costs.json").read_text("utf-8"))
        self.assertGreater(max(costs.values()), SLOW_COST_MS)
        self.assertEqual(without_a_limit(costs, HERE / "cases"), [],
                         "give these `\"timeout\": %d`, in their generator if they have one" % LIMIT_SECONDS)

    def test_what_counts_as_without_a_limit(self):
        costs = {"c0-echo-text": SLOW_COST_MS + 1}
        self.assertEqual(without_a_limit(costs, HERE / "cases"), ["c0-echo-text"])
        self.assertEqual(without_a_limit(dict.fromkeys(costs, SLOW_COST_MS), HERE / "cases"), [])


if __name__ == "__main__":
    unittest.main()
