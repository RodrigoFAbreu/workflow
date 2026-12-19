"""The defect register split per slice (`defects/<slice>.toml`, README.md, "Defect register"):
the merged view, the loader's refusals, and `changed` over the split files."""
import hashlib
import json
import subprocess
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import parity  # noqa: E402

#: The register files Refactor B2 split `defects.toml` into.
B2_FILES = (
    "_shared.toml", "fg.toml", "gp1.toml", "gp2.toml", "p1.toml", "p2.toml", "p3.toml", "p4.toml",
    "p5b2.toml", "p5c.toml", "p5d.toml", "p5e.toml", "p5f.toml", "p6.toml", "p7.toml", "p8.toml",
    "p9a.toml", "p9b.toml", "p9c.toml", "p9d.toml", "pyast.toml", "r1.toml", "refactor_b1.toml",
    "s1.toml", "s2ab.toml", "s2c_alpha.toml", "s2c_beta.toml", "s2c_gamma.toml", "s3a.toml",
    "s3b.toml", "s3c1.toml", "s3c2.toml", "s3c3.toml", "s3c4a.toml", "s3c4b.toml", "s3d.toml",
    "s4b.toml", "s5b.toml", "s5d.toml", "s5g.toml", "s5h.toml", "s5i.toml", "s5j.toml", "s5k.toml",
    "s5l.toml", "s5m.toml", "s5n.toml", "s5o.toml", "s5p.toml", "s5q.toml",
)
#: `defects.toml` as it was before the split.
PRE_B2 = HERE / "tools" / "refactor_b2" / "defects_pre_b2.toml"
#: Entries whose description a later pull request rewrote (text only: kind and cases are still
#: compared), each pinned by the sha256 of its current text. DIV-NONUTF8-ARGV: slice A2a, after
#: #406's review, names slice A1's cases and the step parser; slice FG3 adds its own sentence. DIV-TAR-SUBSET: slice RT2 adds the retention sentence. A later edit of the text changes the
#: hash and fails the test until the hash here is updated with it.
DESCRIPTION_EDITED_AFTER_B2 = {
    "DIV-FLOAT": "87988adc560e080deb10baf878196290d0427ae693ca0c85f8122b8b6cf25631",
    "DIV-NONUTF8-ARGV": "aaf21f7a61baa544071540cf3c27a7f7cbc979e12e418152c4cd004e03c15ca9",
    "DIV-SPAWN-PARENT-FILENAME": "12c5e4f074dab7660137caa46350ac974b74bf454b4c5f805dd09b649b0cce47",
    "DIV-TAR-SUBSET": "b0432738195a1f9bdefbe89ba18d264042e2dc36bd8635db50129e2479426f7b",
}
#: Entries a later slice added to a B2 file (slice BK2: shared spawn and signal records); their
#: cases come from `[[extend]]` tables in the slice's own file.
ADDED_AFTER_B2 = ("DIV-SPAWN-INHERITED-FDS", "DIV-NO-SIGNAL-HANDLERS")


def normalized(entries):
    """{id: entry} with the default kind filled in and the cases sorted: the register as data."""
    out = {}
    for d in entries:
        d = dict(d)
        d.setdefault("kind", "reproduce")
        d["cases"] = sorted(d.get("cases", []))
        out[d["id"]] = d
    return out


class MergedViewTest(unittest.TestCase):
    def test_b2s_files_merge_to_the_register_before_the_split(self):
        files = [("defects/" + n, (HERE / "defects" / n).read_text("utf-8")) for n in B2_FILES]
        merged = [d for d in parity.merge_register(files)["defect"] if d["id"] not in ADDED_AFTER_B2]
        before = tomllib.loads(PRE_B2.read_text("utf-8"))
        self.assertEqual(set(before), {"defect"})

        def comparable(entries):
            out = normalized(entries)
            for i in DESCRIPTION_EDITED_AFTER_B2:
                out[i].pop("description")
            return out
        pinned = {d["id"]: hashlib.sha256(d["description"].encode("utf-8")).hexdigest()
                  for d in merged if d["id"] in DESCRIPTION_EDITED_AFTER_B2}
        self.assertEqual(pinned, DESCRIPTION_EDITED_AFTER_B2)
        self.assertEqual(comparable(merged), comparable(before["defect"]))
        self.assertEqual(sum(len(d.get("cases", [])) for d in before["defect"]),
                         sum(len(d["cases"]) for d in merged))

    def test_the_harness_reads_every_file_and_b2s_are_there(self):
        names = sorted(p.name for p in (HERE / "defects").glob("*.toml"))
        self.assertTrue(set(B2_FILES) <= set(names), set(B2_FILES) - set(names))
        self.assertFalse((HERE / "defects.toml").exists())
        register = parity.load_register()
        merged = parity.merge_register([("defects/" + n, (HERE / "defects" / n).read_text("utf-8")) for n in names])
        self.assertEqual(normalized(register.values()), normalized(merged["defect"]))

    def test_a_shared_entry_lives_in_shared_and_slices_extend_it(self):
        shared = tomllib.loads((HERE / "defects" / "_shared.toml").read_text("utf-8"))
        ids = {d["id"] for d in shared["defect"]}
        self.assertTrue({"DIV-FLOAT", "DIV-NESTING", "DIV-LONE-SURROGATE", "DIV-NONUTF8-ARGV"} <= ids)
        self.assertNotIn("extend", shared)

    def test_every_case_naming_a_defect_is_listed_under_it(self):
        register = parity.load_register()
        listed = {c: i for i, d in register.items() for c in d["cases"]}
        for spec in sorted((HERE / "cases").glob("*/case.json")):
            case = json.loads(spec.read_text("utf-8"))
            if case.get("defect"):
                self.assertEqual(listed.get(case["id"]), case["defect"], case["id"])
        for c, i in listed.items():
            self.assertTrue((HERE / "cases" / c / "case.json").is_file(), "%s lists %s, which is not a case" % (i, c))


class LoaderTest(unittest.TestCase):
    D1 = '[[defect]]\nid = "D1"\nkind = "divergence"\ndescription = "D-007"\nlink = ""\ncases = ["a-1"]\n'

    def merge(self, *texts):
        return parity.merge_register([("f%d.toml" % n, t) for n, t in enumerate(texts)])

    def refused(self, needle, *texts):
        with self.assertRaises(parity.HarnessError) as cm:
            self.merge(*texts)
        self.assertIn(needle, str(cm.exception))

    def test_an_extend_adds_its_cases_to_the_entry(self):
        merged = self.merge(self.D1, '[[extend]]\nid = "D1"\ncases = ["b-2", "b-1"]\n')["defect"]
        self.assertEqual(merged[0]["cases"], ["a-1", "b-1", "b-2"])

    def test_a_case_listed_under_two_ids_or_twice_is_refused(self):
        two = '[[defect]]\nid = "D2"\ndescription = "x"\nlink = ""\ncases = ["a-1"]\n'
        self.refused("case a-1 is listed under D1 and D2", self.D1, two)
        self.refused("case a-1 is listed twice under D1", self.D1, '[[extend]]\nid = "D1"\ncases = ["a-1"]\n')

    def test_an_extend_of_a_missing_or_example_id_is_refused(self):
        self.refused("[[extend]] of D9, which no [[defect]] entry defines", self.D1,
                     '[[extend]]\nid = "D9"\ncases = ["b-1"]\n')
        example = '[[defect]]\nid = "DEF-X"\nexample = true\ndescription = "x"\nlink = ""\ncases = []\n'
        self.refused("an example entry", example, '[[extend]]\nid = "DEF-X"\ncases = ["b-1"]\n')

    def test_an_extend_id_that_is_not_a_string_is_refused(self):
        self.refused("the id of an [[extend]] table is a string", self.D1,
                     '[[extend]]\nid = ["D1"]\ncases = ["b-1"]\n')

    def test_malformed_files_are_refused(self):
        self.refused("already defined in f0.toml", self.D1, self.D1)
        self.refused("is not a [[defect]] or [[extend]] table", self.D1, 'x = 1\n')
        self.refused("holds exactly id and cases", self.D1, '[[extend]]\nid = "D1"\ncases = []\nnote = "x"\n')
        self.refused("cases must be a list of case ids", self.D1, '[[extend]]\nid = "D1"\ncases = "a-2"\n')
        self.refused("without an id", '[[defect]]\ndescription = "x"\n')
        self.refused("cannot read defect register f0.toml", '[[defect]\n')

    def test_a_case_naming_an_unknown_id_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            reg = Path(tmp) / "r.toml"
            reg.write_text(self.D1)
            saved = parity.DEFECTS_FILE
            parity.DEFECTS_FILE = reg
            try:
                with self.assertRaises(parity.HarnessError) as cm:
                    parity.check_defect("a-1", "DIV-NOPE")
                self.assertIn("defect DIV-NOPE is not in the defect register", str(cm.exception))
                self.assertEqual(parity.check_defect("a-1", "D1")["kind"], "divergence")
            finally:
                parity.DEFECTS_FILE = saved

    def test_an_old_single_file_beside_the_directory_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            saved = parity.HERE, parity.DEFECTS_DIR
            parity.HERE, parity.DEFECTS_DIR = Path(tmp), Path(tmp) / "defects"
            try:
                (Path(tmp) / "defects").mkdir()
                (Path(tmp) / "defects" / "a.toml").write_text(self.D1)
                self.assertEqual(list(parity.load_register()), ["D1"])
                (Path(tmp) / "defects.toml").write_text(self.D1)
                with self.assertRaises(parity.HarnessError):
                    parity.load_register()
            finally:
                parity.HERE, parity.DEFECTS_DIR = saved


def git(repo, *args):
    subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True)


class ChangedRegisterTest(unittest.TestCase):
    """`changed` reads the merged register at both revisions, across the split too."""

    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.repo = Path(self._tmp.name) / "repo"
        self.cases = self.repo / "rust/parity/cases"
        for cid in ("a-1", "a-2", "b-1", "c-1"):
            (self.cases / cid).mkdir(parents=True)
            (self.cases / cid / "case.json").write_text(json.dumps({"id": cid, "kind": "cli", "argv": {
                "python": ["x"], "rust": None}}))
        self.write("defects.toml", LoaderTest.D1)
        git(self.repo, "init", "-q", "-b", "main")
        self.commit()

    def write(self, rel, text):
        path = self.repo / "rust/parity" / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def commit(self):
        git(self.repo, "add", "-A")
        git(self.repo, "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "x")

    def changed(self):
        every, reasons, ids, _ = parity.changed_cases(self.cases, "HEAD^1", "HEAD")
        return every, ids, reasons

    def test_splitting_the_file_unchanged_selects_nothing_and_an_extend_selects_its_cases(self):
        (self.repo / "rust/parity/defects.toml").unlink()
        self.write("defects/_shared.toml", LoaderTest.D1.replace('["a-1"]', "[]"))
        self.write("defects/a.toml", '[[extend]]\nid = "D1"\ncases = ["a-1"]\n')
        self.commit()
        self.assertEqual(self.changed()[:2], (False, []))
        self.write("defects/b.toml", '[[extend]]\nid = "D1"\ncases = ["b-1"]\n')
        self.commit()
        every, ids, reasons = self.changed()
        self.assertEqual((every, ids), (False, ["a-1", "b-1"]))
        self.assertIn("listed by the changed defect register entries D1", reasons[-1])

    def test_a_register_that_does_not_merge_or_another_file_selects_every_case(self):
        self.write("defects/a.toml", '[[extend]]\nid = "D9"\ncases = ["b-1"]\n')
        (self.repo / "rust/parity/defects.toml").unlink()
        self.commit()
        self.assertTrue(self.changed()[0])
        self.write("defects/a.toml", '[[extend]]\nid = "D1"\ncases = ["b-1"]\n')
        self.write("defects/_shared.toml", LoaderTest.D1)
        self.commit()
        self.assertTrue(self.changed()[0])  # the base did not merge
        self.write("defects/README.md", "x\n")
        self.commit()
        self.assertTrue(self.changed()[0])


if __name__ == "__main__":
    unittest.main()
