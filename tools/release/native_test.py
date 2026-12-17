#!/usr/bin/env python3
"""Tests for the opt-in native `scripts/workflow` of a release package (A3a).

Stdlib plus the pinned `zlib_ng`, like `release_test.py`. The staged
executable must run, so every test needs a linux-x86_64 host. By default the
executable is a minimal static ELF that prints the release's own
`workflow_protocol.py describe` output, which a staged executable must
reproduce byte for byte; `WORKFLOW_NATIVE_BINARY` names a real release build
instead (built as `docs/RELEASING.md` describes, with
`WORKFLOW_RELEASE_VERSION` set to HEAD's manifest version). The Manager scenarios install candidate packages built here into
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
from unittest import mock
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
IN_CI = bool(os.environ.get("CI") or os.environ.get("GITHUB_ACTIONS"))
ELF_MACHINE_AARCH64 = 183


def elf_image(code: bytes, tail: bytes = b"", machine: int = 62) -> bytes:
    base, header = 0x400000, 64 + 56
    total = header + len(code) + len(tail)
    ehdr = (b"\x7fELF\x02\x01\x01\x00" + bytes(8)
            + struct.pack("<HHIQQQIHHHHHH", 2, machine, 1, base + header, 64, 0, 0, 64, 56,
                          1, 0, 0, 0))
    phdr = struct.pack("<IIQQQQQQ", 1, 5, 0, base, base, total, total, 0x1000)
    return ehdr + phdr + code + tail


EXIT_CODE = (b"\xb8\x3c\x00\x00\x00"                     # mov eax, 60 (exit)
             b"\x31\xff"                                 # xor edi, edi
             b"\x0f\x05")                                # syscall


def tiny_elf(text: bytes, machine: int = 62, fd: int = 1, status: int = 0) -> bytes:
    """A static ELF64 executable that writes `text` to `fd` and exits `status`."""
    code = (b"\xb8\x01\x00\x00\x00"                     # mov eax, 1 (write)
            b"\xbf" + struct.pack("<I", fd)               # mov edi, fd
            + b"\x48\x8d\x35" + struct.pack("<i", 19)   # lea rsi, [rip + 19] (text)
            + b"\xba" + struct.pack("<I", len(text))    # mov edx, len(text)
            + b"\x0f\x05"                               # syscall
            b"\xb8\x3c\x00\x00\x00"                     # mov eax, 60 (exit)
            b"\xbf" + struct.pack("<I", status)           # mov edi, status
            + b"\x0f\x05")                               # syscall
    return elf_image(code, text, machine)


def exiting_elf(status: int) -> bytes:
    """A static ELF64 executable that prints nothing and exits with `status`."""
    return elf_image(b"\xb8\x3c\x00\x00\x00\xbf" + struct.pack("<I", status)
                     + b"\x0f\x05")


def pausing_elf() -> bytes:
    """A static ELF64 executable that waits for a signal (`pause`)."""
    return elf_image(b"\xb8\x22\x00\x00\x00\x0f\x05" + EXIT_CODE)


def describe_elf(describe: bytes, machine: int = 62) -> bytes:
    """An executable whose `protocol describe` prints `describe`."""
    return tiny_elf(describe, machine)


def describe_bytes(version: str | None = None, **changes) -> bytes:
    """HEAD's describe body with `workflow_release` set to `version` and the
    top-level `changes` applied."""
    body = json.loads(HEAD_DESCRIBE)
    if version is not None:
        body["result"]["workflow_release"] = version
    body.update(changes)
    return (json.dumps(body) + "\n").encode()


def python_describe_of(tree: Path) -> bytes:
    with tempfile.TemporaryDirectory(prefix="native-describe-") as tmp:
        return package.python_describe(tree, Path(tmp) / "python")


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
    return write_binary(scratch / "workflow-native", describe_elf(HEAD_DESCRIBE))


def _head_describe() -> bytes:
    if not ON_NATIVE_HOST:
        return b"{}\n"
    with tempfile.TemporaryDirectory(prefix="native-head-") as tmp:
        return python_describe_of(package.stage(REPO_ROOT, "HEAD", Path(tmp) / "release"))


HEAD_DESCRIBE = _head_describe()


def run_cli(*argv: str) -> tuple[int, str, str]:
    out, err = io.StringIO(), io.StringIO()
    with redirect_stdout(out), redirect_stderr(err):
        code = release.main(list(argv))
    return code, out.getvalue(), err.getvalue()


class HostTest(unittest.TestCase):
    @unittest.skipUnless(IN_CI, "a local run may use another host")
    def test_the_ci_host_stages_the_executable(self):
        self.assertTrue(ON_NATIVE_HOST, f"CI runs the staging tests on {package.NATIVE_PLATFORM},"
                                        f" this host is {package.host_platform()}")


class ElfPlatformTest(unittest.TestCase):
    def test_accepts_the_linux_x86_64_executable_headers(self):
        good = describe_elf(b"{}\n")
        for abi in (0, 3):
            with self.subTest(abi=abi):
                self.assertEqual(package.elf_platform(good[:7] + bytes([abi]) + good[8:]),
                                 "linux-x86_64")
        self.assertEqual(package.elf_platform(good[:16] + struct.pack("<H", 3) + good[18:]),
                         "linux-x86_64")

    def test_refuses_other_headers(self):
        good = describe_elf(b"{}\n")
        cases = {
            "shorter than a header": good[:63],
            "no magic": b"\x7fELG" + good[4:],
            "32-bit": good[:4] + b"\x01" + good[5:],
            "big-endian": good[:5] + b"\x02" + good[6:],
            "OS ABI 9": good[:7] + b"\x09" + good[8:],
            "relocatable": good[:16] + struct.pack("<H", 1) + good[18:],
            "core file": good[:16] + struct.pack("<H", 4) + good[18:],
            "aarch64": good[:18] + struct.pack("<H", ELF_MACHINE_AARCH64) + good[20:],
        }
        for name, data in cases.items():
            with self.subTest(name):
                self.assertIsNone(package.elf_platform(data))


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
        data = describe_elf(HEAD_DESCRIBE)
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
        binary = self.binary(describe_elf(HEAD_DESCRIBE))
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
        self.assert_refused(self.binary(describe_elf(HEAD_DESCRIBE)), "build host",
                            host="darwin-arm64")

    def test_refuses_another_target(self):
        self.assert_refused(self.binary(describe_elf(HEAD_DESCRIBE, ELF_MACHINE_AARCH64)),
                            "not a linux-x86_64 ELF executable")
        self.assert_refused(self.binary(b"#!/bin/sh\necho {}\n"),
                            "not a linux-x86_64 ELF executable")

    def test_refuses_a_describe_of_another_release(self):
        other = "2.29.22" if self.version != "2.29.22" else "2.29.21"
        self.assert_refused(self.binary(describe_elf(describe_bytes(other))),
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
        self.assert_refused(self.binary(describe_elf(HEAD_DESCRIBE)),
                            "WORKFLOW_RELEASE = '0.0.1'")

    def test_refuses_a_second_executable(self):
        package.add_native(self.source, self.binary(describe_elf(HEAD_DESCRIBE)))
        self.assert_refused(self.binary(describe_elf(HEAD_DESCRIBE)), "already lists")

    def rewrite_manifest(self, change, canonical: bool = True):
        path = self.source / package.MANIFEST_NAME
        manifest = json.loads(path.read_bytes())
        change(manifest)
        if canonical:
            path.write_bytes(package._manifest_text(manifest))
        else:
            path.write_text(json.dumps(manifest, indent=4) + "\n", encoding="utf-8")

    def test_refuses_a_describe_that_differs_in_capabilities_only(self):
        body = json.loads(HEAD_DESCRIBE)
        body["result"]["capabilities"]["action_ids"] = ["only.one"]
        self.assert_refused(self.binary(describe_elf((json.dumps(body) + "\n").encode())),
                            "describe differs from scripts/workflow_protocol.py")

    def test_refuses_a_describe_that_differs_in_protocol_only(self):
        self.assert_refused(
            self.binary(describe_elf(describe_bytes(protocol={"name": "workflow-orchestration",
                                                              "version": "9.9"}))),
            "describe differs from scripts/workflow_protocol.py")

    def test_refuses_a_describe_that_differs_in_formatting_only(self):
        compact = json.dumps(json.loads(HEAD_DESCRIBE), separators=(",", ":")) + "\n"
        self.assert_refused(self.binary(describe_elf(compact.encode())),
                            "describe differs from scripts/workflow_protocol.py")

    def test_refuses_a_symlink_and_a_directory(self):
        link = self.tmp / "link"
        link.symlink_to(self.binary(describe_elf(HEAD_DESCRIBE)))
        self.assert_refused(link, "is not a regular file")
        self.assert_refused(self.tmp, "is not a regular file")
        self.assert_refused(self.tmp / "missing", "is not a regular file")

    def test_refuses_a_describe_that_fails(self):
        self.assert_refused(self.binary(exiting_elf(3)), "protocol describe exited 3")

    def test_refuses_a_describe_that_is_not_json(self):
        self.assert_refused(self.binary(describe_elf(b"not json\n")), "printed no workflow_release")

    def test_refuses_a_describe_without_a_release(self):
        self.assert_refused(self.binary(describe_elf(b'{"ok": true, "result": {}}\n')),
                            "printed no workflow_release")
        self.assert_refused(self.binary(describe_elf(b'{"result": {"workflow_release": 7}}\n')),
                            "printed no workflow_release")

    def test_refuses_a_describe_that_does_not_finish(self):
        with mock.patch.object(package, "NATIVE_DESCRIBE_TIMEOUT", 1):
            self.assert_refused(self.binary(pausing_elf()), "did not finish within 1 s")

    def test_refuses_a_describe_that_prints_too_much(self):
        with mock.patch.object(package, "NATIVE_DESCRIBE_MAX_OUTPUT", 64):
            self.assert_refused(self.binary(describe_elf(HEAD_DESCRIBE)),
                                "printed more than 64 bytes")

    def test_refuses_a_release_without_the_protocol_script(self):
        def drop(manifest):
            manifest["artifacts"] = [r for r in manifest["artifacts"]
                                     if r["target_path"] != package.RELEASE_CONSTANT_TARGET]
            manifest["counts"]["artifacts"] -= 1
            manifest["counts"]["by_category"] = {
                k: sum(1 for r in manifest["artifacts"] if r["category"] == k)
                for k in manifest["counts"]["by_category"]}
        location = self.source / "payload" / package.RELEASE_CONSTANT_TARGET
        self.rewrite_manifest(drop)
        location.unlink()
        self.assert_refused(self.binary(describe_elf(HEAD_DESCRIBE)),
                            f"ships no {package.RELEASE_CONSTANT_TARGET}")

    def test_refuses_a_manifest_that_is_not_canonical(self):
        self.rewrite_manifest(lambda manifest: None, canonical=False)
        self.assert_refused(self.binary(describe_elf(HEAD_DESCRIBE)), "not in its canonical layout")

    def test_refuses_artifacts_out_of_order(self):
        self.rewrite_manifest(lambda manifest: manifest["artifacts"].reverse())
        self.assert_refused(self.binary(describe_elf(HEAD_DESCRIBE)), "not in target_path order")

    def test_refuses_counts_that_do_not_match(self):
        def skew(manifest):
            manifest["counts"]["by_category"]["distribution"] += 1
        self.rewrite_manifest(skew)
        self.assert_refused(self.binary(describe_elf(HEAD_DESCRIBE)), "counts do not match")

    def test_rolls_back_when_the_final_check_fails(self):
        real = package.verify_release
        calls = []

        def verify(root):
            calls.append(root)
            if len(calls) > 1:
                raise package.PackageError("final check failed")
            return real(root)

        before = (self.source / package.MANIFEST_NAME).read_bytes()
        with mock.patch.object(package, "verify_release", verify):
            self.assert_refused(self.binary(describe_elf(HEAD_DESCRIBE)), "final check failed")
        self.assertEqual((self.source / package.MANIFEST_NAME).read_bytes(), before)
        self.assertFalse((self.source / package.NATIVE_LOCATION).exists())

    def test_refuses_an_executable_with_the_builders_path(self):
        builder = Path("/builder/checkout")
        data = describe_elf(HEAD_DESCRIBE) + b"\0" + os.fsencode(builder / "src/main.rs") + b"\0"
        self.assert_refused(self.binary(data), "contains the build path /builder/checkout",
                            forbidden_paths=[builder])
        record = package.add_native(self.source, self.binary(describe_elf(HEAD_DESCRIBE)),
                                    forbidden_paths=[builder])
        self.assertEqual(record["target_path"], package.NATIVE_TARGET)

    def test_the_path_check_is_anchored(self):
        crate = b"\0crates/x/src/y.rs\0/rustc/0123abcd/library/core/src/lib.rs\0/cargo-home/x\0"
        elf = self.binary(describe_elf(HEAD_DESCRIBE) + crate)
        for root in ("/src", "/rust", "/build", "/cargo"):
            with self.subTest(root=root):
                self.assertEqual(package.add_native(
                    self.source, elf, forbidden_paths=[Path(root)])["target_path"],
                    package.NATIVE_TARGET)
                (self.source / package.NATIVE_LOCATION).unlink()
                self.rewrite_manifest(self.drop_native)
        for root, tail in (("/src", b"/main.rs"), ("/home/b/.cargo", b"/registry/x.rs"),
                           ("/rust", b"")):
            with self.subTest(refused=root):
                data = describe_elf(HEAD_DESCRIBE) + b"\0" + root.encode() + tail + b"\0"
                self.assert_refused(self.binary(data), f"contains the build path {root}",
                                    forbidden_paths=[Path(root)])

    @staticmethod
    def drop_native(manifest):
        manifest["artifacts"] = [r for r in manifest["artifacts"]
                                 if r["target_path"] != package.NATIVE_TARGET]
        manifest["counts"]["artifacts"] -= 1
        manifest["counts"]["by_category"]["distribution"] -= 1

    def test_describe_failure_reports_its_error_output(self):
        self.assert_refused(self.binary(tiny_elf(b"boom\n", fd=2, status=3)),
                            "protocol describe exited 3: boom")

    def test_build_refuses_a_manifest_changed_after_staging(self):
        binary = self.binary(describe_elf(HEAD_DESCRIBE))
        real = package.add_native

        def staged_then_changed(*args, **kwargs):
            record = real(*args, **kwargs)
            path = args[0] / package.MANIFEST_NAME
            manifest = json.loads(path.read_bytes())
            manifest["artifacts"][-1]["rationale"] += " "
            path.write_bytes(package._manifest_text(manifest))
            return record

        with mock.patch.object(package, "add_native", staged_then_changed):
            code, out, err = run_cli("--repo", str(REPO_ROOT), "build", "--commit", "HEAD",
                                     "--out", str(self.tmp / "out"), "--native-binary",
                                     str(binary))
        self.assertNotEqual(code, release.EXIT_OK)
        self.assertIn("the packaged manifest is not the one add_native wrote", err)

    @unittest.skipUnless(REAL_BINARY, "WORKFLOW_NATIVE_BINARY names no real build")
    def test_real_build_passes_the_path_check(self):
        real = Path(REAL_BINARY)
        for root in (REPO_ROOT, Path("/src"), Path("/rust"), Path("/build")):
            with self.subTest(root=str(root)):
                package.add_native(self.source, real, forbidden_paths=[root])
                (self.source / package.NATIVE_LOCATION).unlink()
                self.rewrite_manifest(self.drop_native)
        self.assert_refused(real, "contains the build path /rustc", forbidden_paths=[Path("/rustc")])

    def test_describe_runs_outside_the_staged_tree(self):
        seen = []
        real = package._describe_output

        def spy(argv, what, cwd):
            seen.append((argv[0], cwd))
            return real(argv, what, cwd)

        with mock.patch.object(package, "_describe_output", spy):
            package.add_native(self.source, self.binary(describe_elf(HEAD_DESCRIBE)))
        self.assertEqual(len(seen), 2)
        for argv0, cwd in seen:
            for path in (Path(argv0), cwd):
                self.assertNotIn(self.source.resolve(), [path.resolve(), *path.resolve().parents])

    def test_build_command_prints_the_source_commit(self):
        binary = self.binary(describe_elf(HEAD_DESCRIBE))
        commit = "0123456789abcdef0123456789abcdef01234567"
        code, out, err = run_cli("--repo", str(REPO_ROOT), "build", "--commit", "HEAD",
                                 "--out", str(self.tmp / "out"), "--native-binary", str(binary),
                                 "--native-source-commit", commit)
        self.assertEqual(code, release.EXIT_OK, err)
        self.assertIn(f"native_source_commit={commit}", out.splitlines())
        manifest = (self.tmp / "out" / f"workflow-{self.version}.manifest.json").read_text()
        self.assertNotIn(commit, manifest)
        for argv in (["--native-source-commit", commit],
                     ["--native-binary", str(binary), "--native-source-commit", "abc"]):
            code, out, err = run_cli("--repo", str(REPO_ROOT), "build", "--commit", "HEAD",
                                     "--out", str(self.tmp / "bad"), *argv)
            self.assertNotEqual(code, release.EXIT_OK)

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
