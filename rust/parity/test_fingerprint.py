"""Fingerprint identity, input trees and fail-closed probes."""
import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import fingerprint
import oracle


REQUIRED_INPUTS = {
    "payload": ("payload",),
    "parity_and_normalizers": ("rust/parity/parity.py",),
    "adapters_and_wrappers": ("rust/parity/adapters",),
    "fixtures": ("rust/parity/fixtures", "rust/parity/cases/_sio"),
    "harness_and_gate": (
        "rust/parity/fingerprint.py", "rust/parity/recordings.py",
        "rust/parity/live_plan.py", "rust/parity/parity_ci.py", "rust/parity/stamp_recordings.py",
        "rust/parity/actions_runs.py",
        "rust/parity/oracle.py", "rust/parity/components.py", "rust/parity/component_uses.py",
        "rust/parity/oracle.json",
        "rust/parity/shard-costs.json", "rust/ci/affected_crates.py",
        ".github/workflows/rust.yml", ".github/workflows/ci.yml",
    ),
    "defects": ("rust/parity/defects",),
    "rust_toolchain": ("rust/rust-toolchain.toml",),
}
REQUIRED_FIELDS = {
    "python_version", "python_build", "python_executable", "python_stdlib",
    "git_version", "git_executable", "git_compression", "image_os", "image_version",
    "git_system_config", "python_site_packages",
    "os", "kernel", "architecture", "locale", "tz", "umask", "rustc_version",
    *REQUIRED_INPUTS, "oracle_scripts",
}


def example_fingerprint(value="test"):
    fields = dict.fromkeys(fingerprint.FIELDS, value)
    fields.update(dict.fromkeys(fingerprint.DIGEST_FIELDS, fingerprint.canonical_hash(value)))
    return {"id": fingerprint.fingerprint_id(fields), "fields": fields}


class FingerprintTest(unittest.TestCase):
    def test_every_field_is_required_and_affects_the_id(self):
        self.assertEqual(fingerprint.INPUTS, REQUIRED_INPUTS)
        self.assertEqual(fingerprint.FIELDS, REQUIRED_FIELDS)
        original = example_fingerprint()
        fields = original["fields"]
        self.assertEqual(fingerprint.fingerprint_id(dict(reversed(list(fields.items())))), original["id"])
        for key in fields:
            with self.subTest(field=key):
                changed = dict(fields)
                changed.pop(key)
                with self.assertRaises(ValueError):
                    fingerprint.fingerprint_id(changed)
                with self.assertRaises(ValueError):
                    fingerprint.fingerprint_id(dict(fields, **{key: ""}))
                replacement = example_fingerprint("other")["fields"][key]
                self.assertNotEqual(fingerprint.fingerprint_id(dict(fields, **{key: replacement})),
                                    original["id"])

    def test_collect_reads_runtime_and_all_code_inputs(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            for paths in REQUIRED_INPUTS.values():
                for path in paths:
                    entry = repo / path
                    entry.parent.mkdir(parents=True, exist_ok=True)
                    entry.write_text(path)
            pin_path = repo / "rust/parity/oracle.json"
            pin_path.write_bytes(oracle.PIN.read_bytes())
            commands = {
                "/usr/bin/git --version": "git version test",
                "rustc -V": "rustc test",
            }
            with (patch.dict(os.environ, {"ImageOS": "ubuntu", "ImageVersion": "123", "TZ": "UTC",
                                             "PARITY_PYTHON_TREE": "oracle",
                                             "GITHUB_ACTIONS": "false", "CI": "false"}),
                  patch.object(fingerprint, "resolved_executable", return_value="/usr/bin/git"),
                  patch.object(fingerprint, "output", side_effect=lambda argv, **_: commands[" ".join(argv)]),
                  patch.object(fingerprint, "git_compression", return_value="zlib 1.3"),
                  patch.object(fingerprint, "git_system_config", return_value="absent"),
                  patch.object(fingerprint, "python_site_packages", return_value="site packages"),
                  patch.object(fingerprint.os, "umask", return_value=0o27) as umask):
                collected = fingerprint.collect(repo)
                umask.assert_any_call(0o27)
                self.assertEqual(collected["fields"]["image_version"], "123")
                self.assertEqual(collected["fields"]["rustc_version"], "rustc test")
                self.assertEqual(collected["fields"]["git_compression"], "zlib 1.3")
                self.assertIn("child=UTC", collected["fields"]["tz"])
                self.assertEqual(collected["fields"]["umask"], "0027")
                self.assertEqual(collected["fields"]["git_system_config"], "absent")
                self.assertEqual(collected["fields"]["python_site_packages"], "site packages")
                pinned = oracle.load_pin(pin_path).scripts_sha256
                self.assertEqual(collected["fields"]["oracle_scripts"], pinned)
                scripts = repo / "scripts"
                scripts.mkdir()
                (scripts / "local.py").write_text("local edit")
                self.assertEqual(fingerprint.collect(repo), collected)
                with patch.dict(os.environ, {"PARITY_PYTHON_TREE": "repo"}):
                    local = fingerprint.collect(repo)
                    self.assertEqual(local["fields"]["oracle_scripts"],
                                     oracle.scripts_digest(scripts, ignore_bytecode=True))
                    self.assertNotEqual(local["fields"]["oracle_scripts"], pinned)
                    self.assertNotEqual(local["id"], collected["id"])
                    (scripts / "__pycache__").mkdir()
                    (scripts / "__pycache__" / "local.pyc").write_bytes(b"bytecode")
                    self.assertEqual(fingerprint.collect(repo), local)
                pin = json.loads(pin_path.read_text())
                pin["scripts_sha256"] = "0" * 64
                pin_path.write_text(json.dumps(pin))
                repinned = fingerprint.collect(repo)
                self.assertEqual(repinned["fields"]["oracle_scripts"], "0" * 64)
                self.assertNotEqual(repinned["id"], collected["id"])
                pin_path.write_bytes(oracle.PIN.read_bytes())
                for key, paths in REQUIRED_INPUTS.items():
                    for path in paths:
                        if path == "rust/parity/oracle.json":
                            continue  # its digest change is the repin above
                        with self.subTest(input=path):
                            (repo / path).write_text("changed")
                            self.assertNotEqual(fingerprint.collect(repo)["fields"][key],
                                                collected["fields"][key])
                            (repo / path).write_text(path)
                pin_path.unlink()
                self.assertIsNone(fingerprint.probe(repo))

    def test_report_id_must_match_complete_fields(self):
        report = example_fingerprint()
        self.assertEqual(fingerprint.reported_id(report), report["id"])
        with self.assertRaises(ValueError):
            fingerprint.reported_id({**report, "id": "0" * 64})
        self.assertIsNone(fingerprint.reported_id(None))

    def test_runner_image_requires_both_fields_on_ci(self):
        with patch.dict(os.environ, {}, clear=True):
            self.assertEqual(fingerprint.runner_image(), ("local", "local"))
            os.environ["GITHUB_ACTIONS"] = "true"
            with self.assertRaises(ValueError):
                fingerprint.runner_image()
            os.environ["ImageOS"] = "ubuntu"
            with self.assertRaises(ValueError):
                fingerprint.runner_image()
            os.environ["ImageVersion"] = "v1"
            self.assertEqual(fingerprint.runner_image(), ("ubuntu", "v1"))
            with patch.object(fingerprint, "collect", side_effect=subprocess.TimeoutExpired("git", 30)):
                self.assertIsNone(fingerprint.probe())

    def test_git_compression_from_build_options_or_the_linked_library(self):
        for kind in ("zlib", "zlib-ng"):
            with patch.object(fingerprint, "output", return_value=f"git version 1\n{kind}: 2.3.4"):
                self.assertEqual(fingerprint.git_compression("/git"), f"{kind} 2.3.4")

        class Zlib:
            @staticmethod
            def zlibVersion():
                return b"1.3"

        with (patch.object(fingerprint, "output", side_effect=["git version 1", " libz.so.1 => /lib/libz.so.1 (0x123)"]),
              patch.object(fingerprint.ctypes, "CDLL", return_value=Zlib()) as load):
            self.assertEqual(fingerprint.git_compression("/git"), "zlib 1.3")
            load.assert_called_once_with("/lib/libz.so.1")
        with patch.object(fingerprint, "output", return_value="git version 1"):
            with self.assertRaises(ValueError):
                fingerprint.git_compression("/git")


    def test_system_git_config_distinguishes_absence_and_errors(self):
        for result, expected in (
                (subprocess.CompletedProcess([], 0, b"a.b\nx\0", b""), fingerprint.hashlib.sha256(b"a.b\nx\0").hexdigest()),
                (subprocess.CompletedProcess([], 128, b"", b"fatal: unable to read config file '/etc/gitconfig': No such file or directory\n"), "absent"),
                (subprocess.CompletedProcess([], 128, b"", b"Permission denied"), None)):
            with self.subTest(result=result), patch.object(fingerprint.subprocess, "run", return_value=result) as run:
                if expected is None:
                    with self.assertRaises(ValueError):
                        fingerprint.git_system_config("/git")
                else:
                    self.assertEqual(fingerprint.git_system_config("/git"), expected)
                self.assertEqual(run.call_args.args[0], ["/git", "config", "--system", "--null", "--includes", "--list"])

    def test_site_packages_digest_ignores_bytecode_and_tracks_installed_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            packages = Path(tmp) / "site-packages"
            packages.mkdir()
            with (patch.object(fingerprint.site, "getsitepackages", return_value=[str(packages)]),
                  patch.object(fingerprint.site, "ENABLE_USER_SITE", False)):
                empty = fingerprint.python_site_packages()
                self.assertIn(str(packages), empty)
                (packages / "package.py").write_text("version = 1")
                installed = fingerprint.python_site_packages()
                self.assertNotEqual(installed, empty)
                (packages / "package.pyc").write_bytes(b"cache")
                cache = packages / "__pycache__"
                cache.mkdir()
                (cache / "unrelated").write_bytes(b"cache")
                self.assertEqual(installed, fingerprint.python_site_packages())
