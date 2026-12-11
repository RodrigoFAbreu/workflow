"""Verification and live Python routing for the published parity oracle."""
import io
import json
import os
import re
import tarfile
import tempfile
import unittest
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

    def test_tampered_scripts_are_refused_even_with_good_assets(self):
        scripts = self.ensure(from_dir=self.assets)
        (scripts / "sample.py").write_text("tampered\n")
        with self.assertRaisesRegex(ValueError, "tree SHA-256 mismatch"):
            self.ensure(from_dir=self.assets)

    def test_wrong_tree_pin_does_not_publish_a_cache_entry(self):
        self.pin["scripts_sha256"] = "0" * 64
        self.write_pin()
        with self.assertRaisesRegex(ValueError, "tree SHA-256 mismatch"):
            self.ensure(from_dir=self.assets)
        self.assertEqual(list(self.cache.iterdir()), [])

    def test_partial_cache_is_refused(self):
        entry = self.cache / self.pin["assets"][self.archive.name]
        entry.mkdir(parents=True)
        with self.assertRaisesRegex(ValueError, "incomplete oracle cache"):
            self.ensure(from_dir=self.assets)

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
              patch.object(parity, "_verified_scripts", return_value=scripts)):
            for kind, spec in specs.items():
                with self.subTest(kind=kind):
                    path = self.root / kind
                    path.mkdir()
                    (path / "case.json").write_text(json.dumps(dict(id=kind, kind=kind, **spec)))
                    result = parity.run_side(parity.Case(path), "python")
                    expected = f"{scripts}/sample.py\n" if kind == "cli" else "#str\npublished"
                    self.assertEqual(result["stdout"], expected.encode())
        with patch.object(parity, "_verified_scripts", side_effect=ValueError("broken pin")):
            with patch.dict(os.environ, {"PARITY_PYTHON_TREE": "oracle"}):
                with self.assertRaisesRegex(parity.HarnessError, "broken pin"):
                    parity.python_scripts()

    def test_repo_override_is_local_only(self):
        with patch.dict(os.environ, {"PARITY_PYTHON_TREE": "repo", "GITHUB_ACTIONS": "false"}):
            self.assertEqual(parity.python_scripts(), parity.REPO / "scripts")
            os.environ["GITHUB_ACTIONS"] = "true"
            with self.assertRaisesRegex(parity.HarnessError, "only available for local debugging"):
                parity.python_scripts()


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
