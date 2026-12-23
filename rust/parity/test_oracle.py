"""Verification and live Python routing for the published parity oracle."""
import io
import json
import os
import re
import subprocess
import sys
import tarfile
import contextlib
import tempfile
import unittest
import warnings
import zipfile
from pathlib import Path
from unittest.mock import patch

import oracle
import parity


class OracleTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.assets = self.root / "assets"
        self.assets.mkdir()
        self.pin_path = self.root / "oracle.json"
        self.cache = self.root / "cache"
        self.archive = self.assets / "workflow-2.29.22.tar.gz"
        manifest = self.assets / "workflow-2.29.22.manifest.json"
        manifest.write_text("{}\n")
        data = b"def value(): return 'published'\n"
        member = tarfile.TarInfo("workflow-2.29.22/payload/scripts/sample.py")
        member.size = len(data)
        member.mode = 0o755
        with tarfile.open(self.archive, "w:gz") as tar:
            tar.addfile(member, io.BytesIO(data))
        scripts = self.root / "scripts"
        scripts.mkdir()
        script = scripts / "sample.py"
        script.write_bytes(data)
        script.chmod(0o755)
        digests = {p.name: oracle.file_digest(p) for p in (manifest, self.archive)}
        sums = self.assets / "SHA256SUMS"
        sums.write_text("".join(f"{digest}  {name}\n" for name, digest in digests.items()))
        digests[sums.name] = oracle.file_digest(sums)
        self.pin = {"tag": "v2.29.22", "assets": digests, "scripts_sha256": oracle.scripts_digest(scripts)}
        self.write_pin()

    def write_pin(self):
        self.pin_path.write_text(json.dumps(self.pin))

    def ensure(self, **source):
        return oracle.ensure(pin_path=self.pin_path, cache=self.cache, **source)

    def test_pin_parsing_and_missing_pin(self):
        pin = oracle.load_pin(self.pin_path)
        self.assertEqual(pin.archive, self.archive.name)
        self.assertEqual(pin.assets, self.pin["assets"])
        self.assertEqual(pin.scripts_sha256, self.pin["scripts_sha256"])
        self.pin["tag"] = "../v2.29.22"
        self.write_pin()
        with self.assertRaisesRegex(ValueError, "invalid oracle pin"):
            self.ensure(from_dir=self.assets)
        self.pin_path.unlink()
        with self.assertRaises(FileNotFoundError):
            self.ensure(from_dir=self.assets)

    def test_tampered_archive_or_manifest_is_refused(self):
        for name in (self.archive.name, "workflow-2.29.22.manifest.json", "SHA256SUMS"):
            with self.subTest(asset=name):
                path = self.assets / name
                original = path.read_bytes()
                path.write_bytes(original + b"\n")
                with self.assertRaisesRegex(ValueError, "SHA-256 mismatch"):
                    self.ensure(from_dir=self.assets)
                path.write_bytes(original)
        self.assertEqual(list(self.cache.iterdir()), [])

    def warned_ensure(self, **source):
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr):
            return self.ensure(**source), stderr.getvalue()

    def test_tampered_scripts_are_evicted_and_rebuilt(self):
        scripts = self.ensure(from_dir=self.assets)
        (scripts / "sample.py").write_text("tampered\n")
        rebuilt, warning = self.warned_ensure(from_dir=self.assets)
        self.assertEqual(rebuilt, scripts)
        self.assertEqual(oracle.scripts_digest(rebuilt), self.pin["scripts_sha256"])
        self.assertIn("WARNING", warning)
        self.assertIn("tree SHA-256 mismatch", warning)
        self.assertEqual([p.name for p in self.cache.iterdir()], [scripts.parent.name])

    def test_rebuild_that_still_mismatches_the_pin_is_refused(self):
        self.ensure(from_dir=self.assets)
        self.pin["scripts_sha256"] = "0" * 64
        self.write_pin()
        with contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaisesRegex(ValueError, "tree SHA-256 mismatch"):
                self.ensure(from_dir=self.assets)
        self.assertEqual(list(self.cache.iterdir()), [])

    def test_symlink_cache_entry_is_unlinked_not_followed(self):
        victim = self.root / "victim"
        victim.mkdir()
        (victim / "keep").write_text("x")
        self.cache.mkdir()
        (self.cache / self.pin["assets"][self.archive.name]).symlink_to(victim)
        rebuilt, warning = self.warned_ensure(from_dir=self.assets)
        self.assertIn("WARNING", warning)
        self.assertEqual(oracle.scripts_digest(rebuilt), self.pin["scripts_sha256"])
        self.assertEqual((victim / "keep").read_text(), "x")

    def test_wrong_tree_pin_does_not_publish_a_cache_entry(self):
        self.pin["scripts_sha256"] = "0" * 64
        self.write_pin()
        with self.assertRaisesRegex(ValueError, "tree SHA-256 mismatch"):
            self.ensure(from_dir=self.assets)
        self.assertEqual(list(self.cache.iterdir()), [])

    def test_partial_cache_is_evicted_and_rebuilt(self):
        entry = self.cache / self.pin["assets"][self.archive.name]
        entry.mkdir(parents=True)
        (entry / "junk").write_text("partial")
        scripts, warning = self.warned_ensure(from_dir=self.assets)
        self.assertIn("WARNING", warning)
        self.assertIn("incomplete oracle cache", warning)
        self.assertEqual(oracle.scripts_digest(scripts), self.pin["scripts_sha256"])
        self.assertFalse((entry / "junk").exists())

    def test_from_archive_and_offline_cache_reuse(self):
        scripts = self.ensure(from_archive=self.archive)
        self.assertTrue(os.access(scripts / "sample.py", os.X_OK))
        self.assertEqual(scripts.parent.name, self.pin["assets"][self.archive.name])
        with patch.object(oracle, "fetch_asset", side_effect=AssertionError("unexpected download")):
            self.assertEqual(self.ensure(), scripts)

    def test_cli_and_function_cases_run_the_oracle(self):
        scripts = self.ensure(from_dir=self.assets)
        specs = {
            "cli": {"argv": {"python": ["{PYTHON}", "-c", "import sys; print(sys.argv[1])",
                                       "{WF}/scripts/sample.py"]}},
            "function": {"function": {"python": "sample.value"}},
        }
        with (patch.dict(os.environ, {"PARITY_PYTHON_TREE": "oracle"}),
              patch.object(oracle, "_ensured", return_value=scripts)):
            for kind, spec in specs.items():
                with self.subTest(kind=kind):
                    path = self.root / kind
                    path.mkdir()
                    (path / "case.json").write_text(json.dumps(dict(id=kind, kind=kind, **spec)))
                    result = parity.run_side(parity.Case(path), "python")
                    expected = f"{scripts}/sample.py\n" if kind == "cli" else "#str\npublished"
                    self.assertEqual(result["stdout"], expected.encode())
        with patch.object(oracle, "_ensured", side_effect=ValueError("broken pin")):
            with patch.dict(os.environ, {"PARITY_PYTHON_TREE": "oracle"}):
                with self.assertRaisesRegex(parity.HarnessError, "broken pin"):
                    parity.python_scripts()

    def test_frozen_scripts_is_the_one_resolution(self):
        scripts = self.ensure(from_dir=self.assets)
        env = {"PARITY_PYTHON_TREE": "oracle", "GITHUB_ACTIONS": "false", "CI": "false"}
        with patch.dict(os.environ, env), patch.object(oracle, "_ensured", return_value=scripts) as ensured:
            os.environ.pop(oracle.SCRIPTS_ENV, None)
            self.assertEqual(oracle.frozen_scripts(), scripts)
            ensured.assert_called_once_with(oracle.cache_root().resolve())
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                self.assertEqual(oracle.main(["scripts-dir"]), 0)
            self.assertEqual(out.getvalue(), f"{scripts}\n")
            os.environ["PARITY_PYTHON_TREE"] = "repo"
            self.assertEqual(oracle.frozen_scripts(), oracle.REPO / "scripts")
            os.environ["CI"] = "true"
            with self.assertRaisesRegex(ValueError, "only available for local debugging"):
                oracle.frozen_scripts()
            with contextlib.redirect_stderr(io.StringIO()) as err:
                self.assertEqual(oracle.main(["scripts-dir"]), 1)
            self.assertIn("only available for local debugging", err.getvalue())

    def test_a_handed_scripts_directory_is_verified_again(self):
        scripts = self.ensure(from_dir=self.assets)
        env = {"PARITY_PYTHON_TREE": "oracle", "GITHUB_ACTIONS": "false", "CI": "false",
               oracle.SCRIPTS_ENV: str(scripts)}
        oracle._verified.cache_clear()
        self.addCleanup(oracle._verified.cache_clear)
        with (patch.dict(os.environ, env), patch.object(oracle, "PIN", self.pin_path),
              patch.object(oracle, "_ensured", side_effect=AssertionError("not resolved again"))):
            self.assertEqual(oracle.frozen_scripts(), scripts)
            tampered = self.root / "tampered"
            tampered.mkdir()
            (tampered / "sample.py").write_text("def value(): return 'installed'\n")
            os.environ[oracle.SCRIPTS_ENV] = str(tampered)
            with self.assertRaisesRegex(ValueError, "tree SHA-256 mismatch"):
                oracle.frozen_scripts()
            os.environ[oracle.SCRIPTS_ENV] = str(oracle.REPO / "scripts")
            with self.assertRaisesRegex(ValueError, "set PARITY_PYTHON_TREE=repo"):
                oracle.frozen_scripts()
            os.environ["PARITY_PYTHON_TREE"] = "repo"
            self.assertEqual(oracle.frozen_scripts(), oracle.REPO / "scripts")
            os.environ["GITHUB_ACTIONS"] = "true"
            with self.assertRaisesRegex(ValueError, "only available for local debugging"):
                oracle.frozen_scripts()

    def test_a_bogus_mode_is_refused_even_with_a_handed_directory(self):
        scripts = self.ensure(from_dir=self.assets)
        env = {"PARITY_PYTHON_TREE": "bogus", "GITHUB_ACTIONS": "false", "CI": "false",
               oracle.SCRIPTS_ENV: str(scripts)}
        with patch.dict(os.environ, env):
            with self.assertRaisesRegex(ValueError, "unknown PARITY_PYTHON_TREE: bogus"):
                oracle.frozen_scripts()
            os.environ.pop(oracle.SCRIPTS_ENV)
            with self.assertRaisesRegex(ValueError, "unknown PARITY_PYTHON_TREE: bogus"):
                oracle.frozen_scripts()

    def test_the_installed_scripts_handed_over_need_the_repo_mode(self):
        handed = {oracle.SCRIPTS_ENV: str(oracle.REPO / "scripts"), "GITHUB_ACTIONS": "false", "CI": "false"}
        with patch.dict(os.environ, {**handed, "PARITY_PYTHON_TREE": "oracle"}):
            with self.assertRaisesRegex(ValueError, "set PARITY_PYTHON_TREE=repo"):
                oracle.frozen_scripts()
        with patch.dict(os.environ, {**handed, "PARITY_PYTHON_TREE": "oracle",
                                     oracle.SCRIPTS_ENV: str(oracle.REPO / "scripts") + "/."}):
            with self.assertRaisesRegex(ValueError, "set PARITY_PYTHON_TREE=repo"):
                oracle.frozen_scripts()
        with patch.dict(os.environ, {**handed, "PARITY_PYTHON_TREE": "repo"}):
            self.assertEqual(oracle.frozen_scripts(), oracle.REPO / "scripts")

    def test_the_child_refuses_the_repo_tree_under_ci(self):
        # What the step child sees once run_side forwards the mode and the CI variables.
        base = {k: v for k, v in os.environ.items() if k not in ("CI", "GITHUB_ACTIONS", "PARITY_PYTHON_TREE")}
        base[oracle.SCRIPTS_ENV] = str(oracle.REPO / "scripts")
        for name in ("CI", "GITHUB_ACTIONS"):
            with self.subTest(var=name):
                done = subprocess.run([sys.executable, "-B", str(Path(oracle.__file__)), "scripts-dir"],
                                      env={**base, "PARITY_PYTHON_TREE": "repo", name: "true"},
                                      capture_output=True, text=True)
                self.assertEqual(done.returncode, 1)
                self.assertIn("only available for local debugging", done.stderr)
        done = subprocess.run([sys.executable, "-B", str(Path(oracle.__file__)), "scripts-dir"],
                              env={**base, "PARITY_PYTHON_TREE": "oracle"}, capture_output=True, text=True)
        self.assertEqual(done.returncode, 1)
        self.assertIn("set PARITY_PYTHON_TREE=repo", done.stderr)

    def test_repo_override_is_local_only(self):
        with patch.dict(os.environ, {"PARITY_PYTHON_TREE": "repo", "GITHUB_ACTIONS": "false", "CI": "false"}):
            self.assertEqual(parity.python_scripts(), parity.REPO / "scripts")
            os.environ["GITHUB_ACTIONS"] = "true"
            with self.assertRaisesRegex(parity.HarnessError, "only available for local debugging"):
                parity.python_scripts()
            os.environ["GITHUB_ACTIONS"] = "false"
            os.environ["CI"] = "true"
            with self.assertRaisesRegex(parity.HarnessError, "only available for local debugging"):
                parity.python_scripts()

    def test_oversized_download_is_refused(self):
        class Stream(io.BytesIO):
            def __enter__(self):
                return self

        pin = oracle.load_pin(self.pin_path)
        destination = self.root / "download"
        with (patch.object(oracle.urllib.request, "urlopen", return_value=Stream(b"x" * 100)),
              patch.object(oracle, "MAX_ASSET_BYTES", 10)):
            with self.assertRaisesRegex(ValueError, "download exceeds 10 bytes"):
                oracle.fetch_asset(pin, pin.archive, destination)
        with (patch.object(oracle.urllib.request, "urlopen", return_value=Stream(b"x" * 10)),
              patch.object(oracle, "MAX_ASSET_BYTES", 10)):
            oracle.fetch_asset(pin, pin.archive, destination)
        self.assertEqual(destination.read_bytes(), b"x" * 10)


class ExtractScriptsTest(unittest.TestCase):
    """The extractor refuses unsafe members and writes nothing outside the destination."""
    PREFIX = "workflow-2.29.22/payload/scripts/"

    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.dest = self.root / "out" / "scripts"
        self.pin = oracle.Pin("v2.29.22", {}, "0" * 64)

    def archive(self, *members):
        path = self.root / "a.tar.gz"
        with tarfile.open(path, "w:gz") as tar:
            for name, kind, extra in members:
                info = tarfile.TarInfo(name)
                info.type = kind
                data = b""
                if kind == tarfile.REGTYPE:
                    data = extra
                    info.size = len(data)
                elif kind in (tarfile.SYMTYPE, tarfile.LNKTYPE):
                    info.linkname = extra
                tar.addfile(info, io.BytesIO(data))
        return path

    def snapshot(self):
        return sorted(p.relative_to(self.root).as_posix() for p in self.root.rglob("*")
                      if p.name != "a.tar.gz")

    def assert_refused(self, path, pattern):
        with self.assertRaisesRegex(ValueError, pattern):
            oracle.extract_scripts(path, self.dest, self.pin)
        outside = [n for n in self.snapshot() if n != "out" and not n.startswith("out/")]
        self.assertEqual(outside, [])
        self.assertFalse((self.root / "escape").exists())

    def test_parent_traversal_is_refused(self):
        path = self.archive((self.PREFIX + "../escape", tarfile.REGTYPE, b"x"))
        self.assert_refused(path, "unsafe member")

    def test_links_and_special_files_are_refused(self):
        cases = {
            "symlink": (tarfile.SYMTYPE, "/etc/passwd"),
            "hardlink": (tarfile.LNKTYPE, "workflow-2.29.22/payload/scripts/a.py"),
            "fifo": (tarfile.FIFOTYPE, None),
            "chardev": (tarfile.CHRTYPE, None),
            "blockdev": (tarfile.BLKTYPE, None),
        }
        for label, (kind, extra) in cases.items():
            with self.subTest(label):
                path = self.archive((self.PREFIX + "bad", kind, extra))
                self.assert_refused(path, "unsupported member")

    def test_duplicate_file_member_is_refused(self):
        path = self.archive((self.PREFIX + "a.py", tarfile.REGTYPE, b"1"),
                            (self.PREFIX + "a.py", tarfile.REGTYPE, b"2"))
        with self.assertRaisesRegex(ValueError, "duplicate member"):
            oracle.extract_scripts(path, self.dest, self.pin)
        self.assertEqual((self.dest / "a.py").read_bytes(), b"1")

    def test_absolute_and_foreign_members_are_skipped(self):
        path = self.archive(("/abs", tarfile.REGTYPE, b"x"),
                            ("/" + self.PREFIX + "abs.py", tarfile.REGTYPE, b"x"),
                            ("other/payload/scripts/x.py", tarfile.REGTYPE, b"x"),
                            (self.PREFIX + "ok.py", tarfile.REGTYPE, b"ok"))
        oracle.extract_scripts(path, self.dest, self.pin)
        self.assertEqual(sorted(p.name for p in self.dest.rglob("*")), ["ok.py"])
        self.assertEqual([n for n in self.snapshot() if n != "out" and not n.startswith("out/")], [])


class PublishedOracleTest(unittest.TestCase):
    def test_installed_2_29_22_scripts_match_the_oracle(self):
        installed = parity.REPO / "scripts"
        protocol = (installed / "workflow_protocol.py").read_text()
        version = re.search(r'^WORKFLOW_RELEASE\s*=\s*"([\d.]+)"', protocol, re.MULTILINE)
        self.assertIsNotNone(version)
        if tuple(map(int, version[1].split("."))) > (2, 29, 22):
            self.skipTest(f"installed Workflow {version[1]} has moved past the 2.29.22 parity baseline")
        self.assertEqual(version[1], "2.29.22")
        scripts = oracle.ensure()
        self.assertEqual(oracle.scripts_digest(installed, ignore_bytecode=True),
                         oracle.scripts_digest(scripts))


class WheelTest(unittest.TestCase):
    """The pin and the extraction of a component's published wheel."""

    NAME = "tool-1.2.3-py3-none-any.whl"

    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.assets, self.cache = self.root / "assets", self.root / "cache"
        self.assets.mkdir()
        self.wheel = self.assets / self.NAME
        self.pin_path = self.root / "oracle.json"

    def build(self, *members):
        """Write the wheel; a member is (name or ZipInfo, data)."""
        with warnings.catch_warnings(), zipfile.ZipFile(self.wheel, "w", zipfile.ZIP_DEFLATED) as out:
            warnings.simplefilter("ignore")  # duplicate names
            for name, data in members:
                out.writestr(name, data)

    def extract(self):
        tree = Path(tempfile.mkdtemp(dir=self.root)) / "stage/tree"
        oracle.extract_wheel(self.wheel, tree)
        return tree

    def pin(self, **changes):
        sums = self.assets / "SHA256SUMS"
        sums.write_text(f"{oracle.file_digest(self.wheel)}  {self.NAME}\n{'0' * 64}  tool-1.2.3.tar.gz\n")
        pin = {"kind": "wheel", "repository": "owner/tool", "tag": "v1.2.3",
               "assets": {p.name: oracle.file_digest(p) for p in (self.wheel, sums)},
               "tree_sha256": oracle.scripts_digest(self.extract()), **changes}
        self.pin_path.write_text(json.dumps(pin))
        return pin

    def ensure(self, **source):
        with contextlib.redirect_stderr(io.StringIO()) as self.stderr:
            return oracle.ensure(pin_path=self.pin_path, cache=self.cache, **source)

    @staticmethod
    def info(name, mode=0o100644, **fields):
        info = zipfile.ZipInfo(name)
        info.external_attr = mode << 16
        for key, value in fields.items():
            setattr(info, key, value)
        return info

    def test_whole_wheel_is_extracted_verified_and_reused(self):
        self.build((self.info("tool/", 0o040755), ""), ("tool/__init__.py", "x = 1\n"),
                   (self.info("tool/run", 0o100755), "#!\n"), ("tool-1.2.3.dist-info/RECORD", "r"))
        self.pin()
        tree = self.ensure(from_dir=self.assets)
        self.assertEqual(sorted(p.relative_to(tree).as_posix() for p in tree.rglob("*") if p.is_file()),
                         ["tool-1.2.3.dist-info/RECORD", "tool/__init__.py", "tool/run"])
        self.assertTrue(os.access(tree / "tool/run", os.X_OK))
        self.assertFalse(os.access(tree / "tool/__init__.py", os.X_OK))
        with patch.object(oracle, "fetch_asset", side_effect=AssertionError("unexpected download")):
            self.assertEqual(self.ensure(), tree)
        (tree / "tool/__init__.py").write_text("tampered")
        self.assertEqual(self.ensure(from_dir=self.assets), tree)
        self.assertIn("evicting bad cache entry", self.stderr.getvalue())
        self.assertEqual((tree / "tool/__init__.py").read_text(), "x = 1\n")

    def test_unsafe_members_write_nothing_outside(self):
        for name in ("../evil", "a/../../evil", "/evil", "a//evil", "./evil", "a/./evil", "..\\evil", "a\\b",
                     "C:\\evil", "a/..", "/", ""):
            with self.subTest(name=name):
                self.build(("ok.py", "x"), (self.info(name), "x"))
                before = sorted(self.root.rglob("evil"))
                with self.assertRaisesRegex(ValueError, "unsafe member|unsupported member"):
                    self.extract()
                self.assertEqual(sorted(self.root.rglob("evil")), before)

    def test_nul_in_a_name_is_refused(self):
        self.build(("ok.pyXevil", "x"))
        self.wheel.write_bytes(self.wheel.read_bytes().replace(b"ok.pyXevil", b"ok.py\0evil"))
        with self.assertRaisesRegex(ValueError, "unsafe member"):
            self.extract()

    def test_only_plain_files_and_directories(self):
        for info in (self.info("link", 0o120777), self.info("fifo", 0o010644), self.info("dev", 0o020644),
                     self.info("dir-as-file", 0o040755), self.info("file-as-dir/", 0o100644),
                     self.info("lzma", compress_type=zipfile.ZIP_LZMA)):
            with self.subTest(info.filename):
                self.build((info, "" if info.is_dir() else "target"))
                with self.assertRaisesRegex(ValueError, "unsupported member"):
                    self.extract()

    def test_encrypted_member_is_refused(self):
        self.build(("secret", "x"))
        data = bytearray(self.wheel.read_bytes())
        data[data.index(b"PK\x01\x02") + 8] |= 1  # the central directory's flag bits
        self.wheel.write_bytes(data)
        with self.assertRaisesRegex(ValueError, "unsupported member"):
            self.extract()

    def test_duplicates_and_file_directory_conflicts(self):
        for members in ((("a", "1"), ("a", "2")), (("a", "1"), ("a/b", "2")), (("a/b", "2"), ("a", "1")),
                        (("a", "1"), ("a/", ""))):
            with self.subTest(members=members):
                self.build(*members)
                with self.assertRaisesRegex(ValueError, "duplicate member"):
                    self.extract()

    def test_total_size_is_capped_whatever_the_wheel_declares(self):
        self.build(("a", "x" * 60), ("b", "x" * 60))
        with patch.object(oracle, "MAX_TREE_BYTES", 100), self.assertRaisesRegex(ValueError, "more than 100 bytes"):
            self.extract()
        # A size that lies: the central directory declares one byte for each.
        data = bytearray(self.wheel.read_bytes())
        at = 0
        while (at := data.find(b"PK\x01\x02", at)) >= 0:
            data[at + 24:at + 28] = (1).to_bytes(4, "little")
            at += 4
        self.wheel.write_bytes(data)
        with patch.object(oracle, "MAX_TREE_BYTES", 100), self.assertRaises(ValueError):
            self.extract()

    def test_damaged_wheel_is_a_plain_error(self):
        self.build(("a", "x" * 1000))
        data = bytearray(self.wheel.read_bytes())
        data[len("PK..") + 30] ^= 0xFF
        for damaged in (b"not a zip", bytes(data)):
            self.wheel.write_bytes(damaged)
            with self.assertRaisesRegex(ValueError, "unreadable wheel"):
                self.extract()

    def test_mismatches_publish_no_cache_entry(self):
        self.build(("a.py", "x"))
        pin = self.pin(tree_sha256="0" * 64)
        with self.assertRaisesRegex(ValueError, "tree SHA-256 mismatch"):
            self.ensure(from_dir=self.assets)
        sums = self.assets / "SHA256SUMS"
        for text in ("", f"{'0' * 64}  {self.NAME}\n", sums.read_text() * 2):
            sums.write_text(text)
            pin["assets"]["SHA256SUMS"] = oracle.file_digest(sums)
            self.pin_path.write_text(json.dumps(pin))
            with self.assertRaisesRegex(ValueError, "entries differ from the oracle pin"):
                self.ensure(from_dir=self.assets)
        self.wheel.write_bytes(self.wheel.read_bytes() + b"x")
        with self.assertRaisesRegex(ValueError, "SHA-256 mismatch"):
            self.ensure(from_dir=self.assets)
        self.assertEqual(list(self.cache.iterdir()), [])

    def test_invalid_pins(self):
        self.build(("a.py", "x"))
        good = self.pin()
        self.assertEqual(oracle.read_pin(self.pin_path).releases, "https://github.com/owner/tool/releases/download")
        digest = "0" * 64
        for changes in ({"kind": "sdist"}, {"repository": "owner"}, {"repository": "owner/../x"},
                        {"repository": "owner/.."}, {"tag": "1.2.3"}, {"tag": "v1.2.3/.."}, {"extra": 1},
                        {"tree_sha256": "x"}, {"assets": []}, {"assets": {"SHA256SUMS": digest}},
                        {"assets": {"SHA256SUMS": digest, "../tool-1.2.3-py3-none-any.whl": digest}},
                        {"assets": {"SHA256SUMS": digest, "tool-1.2.4-py3-none-any.whl": digest}},
                        {"assets": {**good["assets"], self.NAME: "x"}}):
            with self.subTest(changes=changes):
                self.pin_path.write_text(json.dumps({**good, **changes}))
                with self.assertRaisesRegex(ValueError, "invalid wheel"):
                    oracle.read_pin(self.pin_path)
