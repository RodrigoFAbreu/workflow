"""What runs live: the table of rust/parity/README.md ("What runs live"), row by row."""
import contextlib
import io
import itertools
import json
import subprocess
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

import live_plan
import parity
import parity_ci
from components import Component, workflow

CASES = "rust/parity/cases"
OTHER = "rust/parity/components/alpha/cases"
#: Changed files, and what they reach: (every Workflow case, its cases, every case of alpha, its cases).
CHANGES = {
    "one case": ([f"{CASES}/a/case.json"], (False, {"a"}, False, set())),
    "a case of alpha": ([f"{OTHER}/x/input/f"], (False, set(), False, {"x"})),
    "alpha's fixtures": (["rust/parity/components/alpha/fixtures/f"], (False, set(), True, {"x", "y"})),
    "Rust only": (["rust/crates/workflow-core/src/lib.rs"], (False, set(), False, set())),
    "Python only": (["payload/scripts/workflow_state.py", "scripts/workflow_state.py"], (False, set(), False, set())),
    "the harness and a case": (["rust/parity/parity.py", f"{CASES}/b/note"], (True, {"a", "b"}, True, {"x", "y"})),
    "rust.yml": ([".github/workflows/rust.yml"], (True, {"a", "b"}, True, {"x", "y"})),
    "nothing": ([], (False, set(), False, set())),
    "unreadable": (None, None),
}
BASE = "b" * 40
AUDITS = {"green": None, "stale": "audit-stale", "red:43": "audit-red", "unavailable": "audit-unavailable",
          "": "audit-unavailable", None: "audit-unavailable"}


def cases_of(component, *ids):
    return [SimpleNamespace(id=cid, dir=Path(cid), component=component) for cid in ids]


class TableTest(unittest.TestCase):
    def setUp(self):
        self.components = {"workflow": (workflow(), CASES, ("a", "b")),
                           "alpha": (Component("alpha", Path("/x"), 2, ("c",)), OTHER, ("x", "y"))}

    def live(self, name, change, event, *, audit="green", base=BASE, release=False, forced=False):
        """The live cases of a component, through the code that the shards and the verdict run."""
        component, folder, ids = self.components[name]
        cases, paths = cases_of(component, *ids), CHANGES[change][0]
        dirs = {f"{folder}/{cid}" for cid in ids}

        def changed_cases(target, first, last):
            self.assertEqual((first, last), (base if event == "push" else "HEAD^1", "HEAD"))
            if paths is None:
                raise parity.HarnessError("no diff")
            chosen = (parity.select_changed(paths, folder, dirs, dirs, known={"alpha"}) if name == "workflow" else
                      parity.select_component_changed(paths, folder, dirs, dirs, known={"alpha"}))
            return *chosen, len(ids)

        def own(target, cases, first, last):
            return {cid for cid in ids if any(p.startswith(f"{folder}/{cid}/") for p in paths)}

        args = SimpleNamespace(force_full=forced, bytecode_proof=False, release=release, base=base,
                               manifest=Path("none"), audit=json.dumps({name: audit}))
        reasons = []
        with (patch.object(parity, "changed_cases", changed_cases), patch.object(parity, "changed_own_cases", own),
              patch.object(parity_ci, "fetch_commit"), contextlib.redirect_stdout(io.StringIO()),
              contextlib.redirect_stderr(io.StringIO())):
            changed, whole, manifest = parity_ci.selection(args, component, cases, folder, {"event": event}, reasons)
        self.needs_full = bool(reasons)
        return parity_ci.select_live(cases, manifest, None, "sha1", changed, whole)

    def test_every_combination(self):
        """event x changed files x audit state x release or not x a green base or not."""
        rows = 0
        for name, event, change, audit, release, base in itertools.product(
                self.components, ("push", "pull_request", "schedule", "workflow_dispatch"), CHANGES, AUDITS,
                (False, True), (BASE, "", None)):
            with self.subTest(component=name, event=event, change=change, audit=audit, release=release, base=base):
                rows += 1
                ids = self.components[name][2]
                got = self.live(name, change, event, audit=audit, base=base, release=release)
                reach, reason = CHANGES[change][1], None
                if event == "schedule":
                    reason = "forced-full"
                elif release and event != "pull_request":
                    reason = "release"
                elif AUDITS[audit]:
                    reason = AUDITS[audit]
                elif event == "push" and not base:
                    reason = "no-green-base"
                elif event == "workflow_dispatch":
                    reason = "fingerprint"  # no stamp covers the case
                elif reach is None:
                    reason = "diff-unavailable"
                if reason:
                    want = dict.fromkeys(ids, reason)
                else:
                    every, touched = reach[:2] if name == "workflow" else reach[2:]
                    own = {cid for cid in ids if any(f"/{cid}/" in path for path in CHANGES[change][0])}
                    if every and name == "workflow" and event == "pull_request":
                        touched = own
                        self.assertTrue(self.needs_full)
                    want = {cid: "own-directory" if cid in own else "changed-input" for cid in ids if cid in touched}
                self.assertEqual(got, want)
                # A run on main never leaves out a case that the change can reach.
                if event == "push" and reach:
                    self.assertLessEqual(reach[1] if name == "workflow" else reach[3], got.keys())
        self.assertEqual(rows, 2 * 4 * 9 * 6 * 2 * 3)

    def test_rows_written_out(self):
        everything = {"a", "b"}
        for event, change, options, want in (
                ("push", "one case", {}, {"a"}),
                ("push", "Rust only", {}, set()),
                ("push", "rust.yml", {}, everything),
                ("push", "one case", {"base": ""}, everything),
                ("push", "one case", {"audit": "red:7"}, everything),
                ("push", "one case", {"audit": "stale"}, everything),
                ("push", "Python only", {"release": True}, everything),
                ("push", "unreadable", {}, everything),
                ("schedule", "nothing", {}, everything),
                ("workflow_dispatch", "nothing", {"forced": True, "audit": "red:7"}, everything),
                ("workflow_dispatch", "nothing", {"release": True}, everything),
                ("pull_request", "one case", {}, {"a"}),
                ("pull_request", "the harness and a case", {}, {"b"}),
                ("pull_request", "one case", {"audit": "unavailable"}, everything),
                ("pull_request", "unreadable", {}, everything)):
            with self.subTest(event=event, change=change, options=options):
                self.assertEqual(self.live("workflow", change, event, **options).keys(), want)
        self.assertEqual(self.live("alpha", "rust.yml", "pull_request").keys(), {"x", "y"})

    def test_unknown_states_are_not_green(self):
        for state in ("GREEN", "green ", "0", "43", "red", 0, True, {}, []):
            self.assertEqual(live_plan.audit_reason(state), "audit-unavailable", state)


class FetchTest(unittest.TestCase):
    """The base of a push lies outside a checkout with two commits."""

    def setUp(self):
        self.tmp = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.origin = self.tmp / "origin"
        self.git(self.tmp, "init", "-qb", "main", str(self.origin))
        self.commits = []
        for i in range(5):
            case = self.origin / CASES / f"c{i}"
            case.mkdir(parents=True)
            (case / "case.json").write_text(json.dumps({"id": f"c{i}", "kind": "cli", "argv": {
                "python": ["{PYTHON}", "-V"], "rust": None}}))
            self.git(self.origin, "add", "-A")
            self.git(self.origin, "commit", "-qm", str(i))
            self.commits.append(self.git(self.origin, "rev-parse", "HEAD"))
        self.clone = self.tmp / "clone"
        self.git(self.tmp, "clone", "-q", "--depth=2", f"file://{self.origin}", str(self.clone))

    def git(self, folder, *args):
        return subprocess.run(["git", "-C", str(folder), "-c", "user.name=t", "-c", "user.email=t@example.invalid",
                               *args], check=True, capture_output=True, text=True).stdout.strip()

    def diff(self, base):
        cases = parity.discover(str(self.clone / CASES))
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()) as err:
            found = parity_ci.read_diff(self.clone / CASES, cases, "push", base)
        self.err = err.getvalue()
        return found

    def test_the_diff_covers_every_commit_since_the_base(self):
        self.assertEqual(self.git(self.clone, "rev-list", "--count", "HEAD"), "2")
        found = self.diff(self.commits[1])
        self.assertEqual((found.every, found.ids, found.own), (False, {"c2", "c3", "c4"}, {"c2", "c3", "c4"}))
        self.assertEqual(self.diff(self.commits[3]).ids, {"c4"})  # the parent needs no fetch

    def test_a_base_that_cannot_be_fetched_gives_no_diff(self):
        self.assertIsNone(self.diff("a" * 40))
        self.assertIn("could not be fetched", self.err)
        for base in ("", None, "HEAD^1", "--upload-pack=x", "a" * 39):
            self.assertIsNone(self.diff(base), base)
            self.assertIn("not a commit id", self.err)


if __name__ == "__main__":
    unittest.main()
