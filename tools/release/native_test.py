#!/usr/bin/env python3
"""Tests for the opt-in native `scripts/workflow` of a release package (A3a).

Stdlib plus the pinned `zlib_ng`, like `release_test.py`. The staged
executable must run, so every test needs a linux-x86_64 host. By default the
executable is a minimal static ELF that prints a fixed `protocol describe`
body; `WORKFLOW_NATIVE_BINARY` names a real `cargo build --locked --release`
build instead (built with `WORKFLOW_RELEASE_VERSION` set to HEAD's manifest
version). The Manager scenarios install candidate packages built here into
scratch repositories with the `workflow-manager` on `PATH`, offline, through
a directory mirror (`WORKFLOW_MANAGER_RELEASE_SOURCE`) and an empty release
cache; nothing is published.

    python3 tools/release/native_test.py
"""

from __future__ import annotations

import io
import json
import os
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO_ROOT = HERE.parent.parent
sys.path.insert(0, str(HERE))

import package  # noqa: E402
import release  # noqa: E402

ON_NATIVE_HOST = package.host_platform() == package.NATIVE_PLATFORM
MANAGER = shutil.which("workflow-manager")
REAL_BINARY = os.environ.get("WORKFLOW_NATIVE_BINARY") or None
ELF_MACHINE_AARCH64 = 183


def tiny_elf(text: bytes, machine: int = 62) -> bytes:
    """A static ELF64 executable that writes `text` to stdout and exits 0."""
    code = (b"\xb8\x01\x00\x00\x00"                     # mov eax, 1 (write)
            b"\xbf\x01\x00\x00\x00"                     # mov edi, 1 (stdout)
            b"\x48\x8d\x35" + struct.pack("<i", 16)     # lea rsi, [rip + 16] (text)
            + b"\xba" + struct.pack("<I", len(text))    # mov edx, len(text)
            + b"\x0f\x05"                               # syscall
            b"\xb8\x3c\x00\x00\x00"                     # mov eax, 60 (exit)
            b"\x31\xff"                                 # xor edi, edi
            b"\x0f\x05")                                # syscall
    base, header = 0x400000, 64 + 56
    total = header + len(code) + len(text)
    ehdr = (b"\x7fELF\x02\x01\x01\x00" + bytes(8)
            + struct.pack("<HHIQQQIHHHHHH", 2, machine, 1, base + header, 64, 0, 0, 64, 56,
                          1, 0, 0, 0))
    phdr = struct.pack("<IIQQQQQQ", 1, 5, 0, base, base, total, total, 0x1000)
    return ehdr + phdr + code + text


def describe_elf(version: str, machine: int = 62) -> bytes:
    body = {"ok": True, "operation": "describe", "result": {"workflow_release": version}}
    return tiny_elf((json.dumps(body) + "\n").encode(), machine)


def head_version() -> str:
    return release.manifest_version_at(REPO_ROOT, "HEAD")


def previous_python_only() -> tuple[str, str]:
    """The newest first-parent commit whose release version differs from
    HEAD's, and that version: the release before HEAD's, Python-only."""
    current = head_version()
    commits = subprocess.run(
        ["git", "-C", str(REPO_ROOT), "rev-list", "--first-parent", "HEAD", "--",
         package.MANIFEST_NAME], capture_output=True, text=True, check=True).stdout.split()
    for commit in commits:
        version = release.manifest_version_at(REPO_ROOT, commit)
        if version != current:
            return commit, version
    raise AssertionError("no earlier release version in the first-parent history")


def write_binary(path: Path, data: bytes) -> Path:
    path.write_bytes(data)
    path.chmod(0o755)
    return path


def native_binary(scratch: Path) -> Path:
    """The executable to stage: the real build when named, else a tiny ELF
    that reports HEAD's version."""
    if REAL_BINARY:
        return Path(REAL_BINARY)
    return write_binary(scratch / "workflow-native", describe_elf(head_version()))


def run_cli(*argv: str) -> tuple[int, str, str]:
    out, err = io.StringIO(), io.StringIO()
    with redirect_stdout(out), redirect_stderr(err):
        code = release.main(list(argv))
    return code, out.getvalue(), err.getvalue()


@unittest.skipUnless(ON_NATIVE_HOST, f"stages a {package.NATIVE_PLATFORM} executable")
class AddNativeTest(unittest.TestCase):
    """`package.add_native` and `release.py build --native-binary`."""

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="native-test-"))
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.source = package.stage(REPO_ROOT, "HEAD", self.tmp / "release")
        self.version = head_version()

    def binary(self, data: bytes) -> Path:
        return write_binary(self.tmp / "candidate", data)

    def assert_refused(self, binary: Path, message: str, **kwargs):
        before = package.tree_listing(self.source)
        with self.assertRaises(package.PackageError) as caught:
            package.add_native(self.source, binary, **kwargs)
        self.assertIn(message, str(caught.exception))
        self.assertEqual(package.tree_listing(self.source), before)

    def test_python_only_build_is_unchanged(self):
        committed = subprocess.run(["git", "-C", str(REPO_ROOT), "show", "HEAD:manifest.json"],
                                   capture_output=True, check=True).stdout
        self.assertEqual((self.source / package.MANIFEST_NAME).read_bytes(), committed)
        self.assertFalse((self.source / package.NATIVE_LOCATION).exists())
        built = package.build(self.source, self.tmp / "direct")
        code, out, err = run_cli("--repo", str(REPO_ROOT), "build", "--commit", "HEAD",
                                 "--out", str(self.tmp / "cli"))
        self.assertEqual(code, release.EXIT_OK, err)
        self.assertNotIn("native=", out)
        self.assertIn(f"archive_sha256={built.archive_sha256}", out.splitlines())
        for name in package.asset_names(self.version):
            self.assertEqual((self.tmp / "cli" / name).read_bytes(),
                             (self.tmp / "direct" / name).read_bytes())
        self.assertEqual((self.tmp / "cli" / f"workflow-{self.version}.manifest.json")
                         .read_bytes(), committed)
        with tarfile.open(built.archive) as tar:
            self.assertNotIn(f"workflow-{self.version}/{package.NATIVE_LOCATION}",
                             tar.getnames())

    def test_stages_the_executable_and_its_record(self):
        data = describe_elf(self.version)
        before = json.loads((self.source / package.MANIFEST_NAME).read_bytes())
        record = package.add_native(self.source, self.binary(data))
        self.assertEqual(record, {
            "target_path": "scripts/workflow", "location": "payload/scripts/workflow",
            "category": "distribution", "rule": "^scripts/workflow$",
            "rationale": package.NATIVE_RATIONALE, "sha256": package.sha256_bytes(data),
            "size": len(data), "executable": True})
        staged = self.source / package.NATIVE_LOCATION
        self.assertEqual(staged.read_bytes(), data)
        self.assertEqual(staged.stat().st_mode & 0o777, 0o755)
        after = json.loads((self.source / package.MANIFEST_NAME).read_bytes())
        targets = [r["target_path"] for r in after["artifacts"]]
        self.assertEqual(targets, sorted(targets))
        self.assertEqual(after["artifacts"], sorted(before["artifacts"] + [record],
                                                    key=lambda r: r["target_path"]))
        self.assertEqual(after["counts"]["artifacts"], before["counts"]["artifacts"] + 1)
        self.assertEqual(after["counts"]["by_category"]["distribution"],
                         before["counts"]["by_category"]["distribution"] + 1)
        del after["artifacts"], after["counts"], before["artifacts"], before["counts"]
        self.assertEqual(after, before)
        self.assertEqual(package.verify_release(self.source), self.version)
        one = package.build(self.source, self.tmp / "one")
        two = package.build(self.source, self.tmp / "two")
        self.assertEqual(one.archive_sha256, two.archive_sha256)
        with tarfile.open(one.archive) as tar:
            member = tar.getmember(f"workflow-{self.version}/{package.NATIVE_LOCATION}")
            self.assertEqual(member.mode, 0o755)
            self.assertEqual(tar.extractfile(member).read(), data)

    def test_build_command_opts_in(self):
        binary = self.binary(describe_elf(self.version))
        code, out, err = run_cli("--repo", str(REPO_ROOT), "build", "--commit", "HEAD",
                                 "--out", str(self.tmp / "out"), "--native-binary", str(binary))
        self.assertEqual(code, release.EXIT_OK, err)
        self.assertIn(f"native=scripts/workflow linux-x86_64 sha256="
                      f"{package.file_sha256(binary)} size={binary.stat().st_size}",
                      out.splitlines())
        manifest = json.loads((self.tmp / "out" / f"workflow-{self.version}.manifest.json")
                              .read_bytes())
        self.assertIn("scripts/workflow", [r["target_path"] for r in manifest["artifacts"]])

    def test_refuses_another_build_host(self):
        self.assert_refused(self.binary(describe_elf(self.version)), "build host",
                            host="darwin-arm64")

    def test_refuses_another_target(self):
        self.assert_refused(self.binary(describe_elf(self.version, ELF_MACHINE_AARCH64)),
                            "not a linux-x86_64 ELF executable")
        self.assert_refused(self.binary(b"#!/bin/sh\necho {}\n"),
                            "not a linux-x86_64 ELF executable")

    def test_refuses_a_describe_of_another_release(self):
        self.assert_refused(self.binary(describe_elf("2.29.22" if self.version != "2.29.22"
                                                     else "2.29.21")),
                            f"build it with WORKFLOW_RELEASE_VERSION={self.version}")
        self.assertFalse((self.source / package.NATIVE_LOCATION).exists())

    def test_refuses_a_python_release_literal_of_another_release(self):
        location = self.source / "payload" / package.RELEASE_CONSTANT_TARGET
        text = location.read_text(encoding="utf-8")
        location.write_text(text.replace(f'WORKFLOW_RELEASE = "{self.version}"',
                                         'WORKFLOW_RELEASE = "0.0.1"'), encoding="utf-8")
        manifest = json.loads((self.source / package.MANIFEST_NAME).read_bytes())
        for record in manifest["artifacts"]:
            if record["target_path"] == package.RELEASE_CONSTANT_TARGET:
                record["sha256"] = package.file_sha256(location)
                record["size"] = location.stat().st_size
        (self.source / package.MANIFEST_NAME).write_bytes(package._manifest_text(manifest))
        self.assert_refused(self.binary(describe_elf(self.version)),
                            "WORKFLOW_RELEASE = '0.0.1'")

    def test_refuses_a_second_executable(self):
        package.add_native(self.source, self.binary(describe_elf(self.version)))
        self.assert_refused(self.binary(describe_elf(self.version)), "already lists")

    @unittest.skipUnless(REAL_BINARY, "WORKFLOW_NATIVE_BINARY names no real build")
    def test_real_build_reports_the_manifest_version(self):
        self.assertEqual(package.native_release(Path(REAL_BINARY)), self.version)
        record = package.add_native(self.source, Path(REAL_BINARY))
        self.assertEqual(record["sha256"], package.file_sha256(Path(REAL_BINARY)))


@unittest.skipUnless(ON_NATIVE_HOST, f"stages a {package.NATIVE_PLATFORM} executable")
@unittest.skipUnless(MANAGER, "no workflow-manager on PATH")
class ManagerFixtureTest(unittest.TestCase):
    """The installed Manager against a candidate package, never published:
    HEAD with the native executable, and the Python-only release before it."""

    @classmethod
    def setUpClass(cls):
        cls.tmp = Path(tempfile.mkdtemp(prefix="native-manager-"))
        mirror = cls.tmp / "mirror"
        cls.version = head_version()
        commit, cls.previous = previous_python_only()
        with tempfile.TemporaryDirectory(dir=cls.tmp) as scratch:
            scratch = Path(scratch)
            old = package.stage(REPO_ROOT, commit, scratch / "previous")
            package.build(old, mirror / cls.previous)
            source = package.stage(REPO_ROOT, "HEAD", scratch / "candidate")
            cls.record = package.add_native(source, native_binary(cls.tmp))
            package.build(source, mirror / cls.version)
        (cls.tmp / "home").mkdir()
        cls.env = {
            "PATH": os.environ.get("PATH", "/usr/bin:/bin"), "HOME": str(cls.tmp / "home"),
            "LC_ALL": "C", "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1",
            "WORKFLOW_MANAGER_RELEASE_SOURCE": str(mirror),
            "WORKFLOW_MANAGER_RELEASE_CACHE": str(cls.tmp / "cache"),
        }

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.tmp, ignore_errors=True)

    def setUp(self):
        self.target = Path(tempfile.mkdtemp(prefix="target-", dir=self.tmp))
        self.git("init", "-q", "-b", "main")
        self.git("commit", "-q", "--allow-empty", "-m", "init")

    def git(self, *args: str) -> str:
        return subprocess.run(["git", "-c", "user.name=Fixture",
                               "-c", "user.email=fixture@example.invalid", *args],
                              cwd=self.target, env=self.env, capture_output=True, text=True,
                              check=True).stdout

    def manager(self, *args: str, version: str | None = None) -> subprocess.CompletedProcess:
        prefix = ["--release-version", version] if version else []
        return subprocess.run([MANAGER, *prefix, *args], cwd=self.target, env=self.env,
                              capture_output=True, text=True, timeout=300)

    def ok(self, *args: str, version: str | None = None) -> str:
        proc = self.manager(*args, version=version)
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        return proc.stdout

    def managed(self) -> dict:
        record = json.loads((self.target / ".workflow-manager" / "installation.json")
                            .read_text())
        return record["managed"]

    def installed(self) -> Path:
        return self.target / package.NATIVE_TARGET

    def assert_native_installed(self):
        self.assertEqual(self.installed().stat().st_mode & 0o777, 0o755)
        self.assertEqual(package.file_sha256(self.installed()), self.record["sha256"])
        self.assertEqual(self.managed()[package.NATIVE_TARGET],
                         {"sha256": self.record["sha256"], "executable": True})

    def commit_installation(self):
        self.git("add", "-A")
        self.git("commit", "-q", "-m", "install")

    def test_bootstrap_installs_the_executable(self):
        self.ok("bootstrap", ".", version=self.version)
        self.assert_native_installed()
        self.ok("verify", ".")
        self.commit_installation()
        self.assertTrue(self.git("ls-files", "-s", package.NATIVE_TARGET).startswith("100755 "))

    def test_verify_fails_on_a_changed_byte_and_a_lost_execute_bit(self):
        self.ok("bootstrap", ".", version=self.version)
        data = bytearray(self.installed().read_bytes())
        self.installed().chmod(0o644)
        proc = self.manager("verify", ".")
        self.assertNotEqual(proc.returncode, 0)
        self.assertIn(f"not-executable: {package.NATIVE_TARGET}", proc.stdout + proc.stderr)
        self.installed().chmod(0o755)
        data[-1] ^= 0xFF
        self.installed().write_bytes(bytes(data))
        proc = self.manager("verify", ".")
        self.assertNotEqual(proc.returncode, 0)
        self.assertIn(f"modified: {package.NATIVE_TARGET}", proc.stdout + proc.stderr)

    def test_update_from_python_only_adds_it_and_repairs_the_execute_bit(self):
        self.ok("bootstrap", ".", version=self.previous)
        self.assertNotIn(package.NATIVE_TARGET, self.managed())
        self.assertFalse(self.installed().exists())
        self.commit_installation()
        self.ok("update", ".", version=self.version)
        self.assert_native_installed()
        self.ok("verify", ".")
        self.installed().chmod(0o644)
        out = self.ok("update", ".", version=self.version)
        self.assertIn(f"fixed mode {package.NATIVE_TARGET}", out)
        self.assert_native_installed()
        self.ok("verify", ".")

    def test_downgrade_to_python_only_drops_it(self):
        self.ok("bootstrap", ".", version=self.version)
        self.commit_installation()
        self.ok("update", ".", version=self.previous)
        self.assertFalse(self.installed().exists())
        self.assertNotIn(package.NATIVE_TARGET, self.managed())
        self.ok("verify", ".")

    def test_installed_describe_reports_the_manifest_version(self):
        self.ok("bootstrap", ".", version=self.version)
        proc = subprocess.run([str(self.installed()), "protocol", "describe"], cwd=self.target,
                              env=self.env, capture_output=True, text=True, timeout=60)
        self.assertEqual(proc.returncode, 0, proc.stderr)
        manifest = json.loads((self.tmp / "mirror" / self.version
                               / f"workflow-{self.version}.manifest.json").read_bytes())
        self.assertEqual(json.loads(proc.stdout)["result"]["workflow_release"],
                         manifest["workflow_version"])


if __name__ == "__main__":
    unittest.main()
