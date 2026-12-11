"""Fingerprint identity, input trees and fail-closed probes."""
import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import fingerprint


def example_fingerprint(value="test"):
    fields = dict.fromkeys(fingerprint.FIELDS, value)
    fields.update(dict.fromkeys(fingerprint.INPUTS, fingerprint.canonical_hash(value)))
    return {"id": fingerprint.fingerprint_id(fields), "fields": fields}


class FingerprintTest(unittest.TestCase):
    def test_every_field_is_required_and_affects_the_id(self):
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
            for paths in fingerprint.INPUTS.values():
                for path in paths:
                    entry = repo / path
                    entry.parent.mkdir(parents=True, exist_ok=True)
                    entry.write_text(path)
            commands = {
                "/usr/bin/git --version": "git version test",
                "rustc -V": "rustc test",
            }
            with (patch.dict(os.environ, {"ImageOS": "ubuntu", "ImageVersion": "123", "TZ": "UTC"}),
                  patch.object(fingerprint, "resolved_executable", return_value="/usr/bin/git"),
                  patch.object(fingerprint, "output", side_effect=lambda argv, **_: commands[" ".join(argv)]),
                  patch.object(fingerprint, "git_compression", return_value="zlib 1.3"),
                  patch.object(fingerprint.os, "umask", return_value=0o27) as umask):
                collected = fingerprint.collect(repo)
                umask.assert_any_call(0o27)
                self.assertEqual(collected["fields"]["image_version"], "123")
                self.assertEqual(collected["fields"]["rustc_version"], "rustc test")
                self.assertEqual(collected["fields"]["git_compression"], "zlib 1.3")
                self.assertIn("child=UTC", collected["fields"]["tz"])
                self.assertEqual(collected["fields"]["umask"], "0027")
                for key, paths in fingerprint.INPUTS.items():
                    with self.subTest(input=key):
                        (repo / paths[0]).write_text("changed")
                        self.assertNotEqual(fingerprint.collect(repo)["fields"][key],
                                            collected["fields"][key])
                (repo / "scripts").unlink()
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
