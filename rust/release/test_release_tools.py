#!/usr/bin/env python3
"""Tests of package_rust.py, check_package.py, publish_draft.sh and the workflow: no cargo, no network,
no release.

    python3 -m unittest discover -s rust/release -p 'test_*.py'

Programs that stand in for cargo, rustc and cc write a small "program" that holds what the build
gave it, so the tests see which variables and options reach a build. `check` gets a real program: a few
lines of C that `cc` compiles here (GitHub's Ubuntu images have it; the packer needs it too).
"""

import contextlib

import gzip
import io
import json
import os
import re
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check_package as check  # noqa: E402
import package_rust as pack  # noqa: E402

REPO = Path(__file__).resolve().parents[2]
#: A commit time that a release may have.
TIME = 1770000000


def workflow_file(repo):
    """The active workflow when there is one, else the one that waits beside the tools."""
    found = [path for path in (repo / ".github/workflows/rust-release.yml",
                               repo / "rust/release/rust-release.yml") if path.exists()]
    if len(found) != 1:
        raise AssertionError(f"expected one rust-release.yml, found {len(found)}")
    return found[0]


def run_main(main, *arguments):
    """(exit code, everything it printed)."""
    out = io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(out):
        code = main([str(argument) for argument in arguments])
    return code, out.getvalue()


CARGO = r'''#!/usr/bin/env python3
import json, os, pathlib, sys
args = sys.argv[1:]
rust = pathlib.Path.cwd()
if args[0] == "build":
    value = lambda name: args[args.index(name) + 1]
    out = pathlib.Path(value("--target-dir"), value("--target"), "release", value("--bin"))
    out.parent.mkdir(parents=True)
    seen = {k: v for k, v in os.environ.items() if k != "PATH"}
    seen["args"] = [a for a in args if a != value("--target-dir")]
    out.write_text(json.dumps(seen, sort_keys=True))
elif args[0] == "tree":
    print("app v0.0.0 (/x)\nplain v0.0.0 (/y)\nused v1.0.0\nused v1.0.0 (*)")
else:
    names = [("app", "0.0.0", None), ("plain", "0.0.0", None), ("used", "1.0.0", "registry"),
             ("unused", "2.0.0", "registry")]
    print(json.dumps({"packages": [
        {"name": n, "version": v, "source": s, "license": "MIT",
         "manifest_path": str(rust / "vendor" / n / "Cargo.toml")} for n, v, s in names]}))
'''
RUSTC = '#!/bin/sh\nif [ "$1" = --version ]; then echo "rustc 1.2.3 (abc 2026-01-01)"; ' \
        'else dirname "$(dirname "$0")"; fi\n'


class Packing(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        tools = {"cargo": CARGO, "rustc": RUSTC, "cc": "#!/bin/sh\necho cc 1\n"}
        for name, text in tools.items():
            self.write(self.root / "tools/bin" / name, text).chmod(0o755)
        self.write(self.root / "tools/share/doc/rust/COPYRIGHT-library.html", "library")
        self.repo = self.checkout("one")
        self.outer = dict(os.environ)
        self.addCleanup(self.restore)
        os.environ["PATH"] = f"{self.root}/tools/bin:{os.environ['PATH']}"
        os.environ["CARGO_HOME"] = str(self.root / "cargo-home")

    def restore(self):
        os.environ.clear()
        os.environ.update(self.outer)

    def write(self, path, text):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
        return path

    def checkout(self, name):
        repo = self.root / name
        self.write(repo / "rust/rust-toolchain.toml", '[toolchain]\nchannel = "1.2.3"\n')
        self.write(repo / "rust/Cargo.toml", "[profile.release]\noverflow-checks = true\n")
        self.write(repo / "rust/vendor/app/NOTICE", "derived code")
        self.write(repo / "rust/vendor/used/LICENSE-MIT", "used text")
        self.write(repo / "rust/vendor/used/bundled/c/LICENSE", "bundled text")
        self.write(repo / "rust/vendor/unused/LICENSE", "unused text")
        env = {**os.environ, "GIT_AUTHOR_DATE": f"{TIME} +0000",
               "GIT_COMMITTER_DATE": f"{TIME} +0000", "GIT_CONFIG_GLOBAL": "/dev/null"}
        for command in (["init", "-q"], ["add", "-A"],
                        ["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "x"]):
            subprocess.run(["git", "-C", str(repo), *command], check=True, env=env)
        return repo

    def pack(self, component="workflow-manager", out="out", version="2.0.0", dev=False):
        return pack.package(component, version, self.repo, self.root / out, dev)

    def content(self, packed, name):
        with tarfile.open(packed) as tar:
            found = [m for m in tar.getmembers() if m.name.endswith(f"/{name}")]
            return tar.extractfile(found[0]).read().decode()

    def test_the_content_of_the_archive(self):
        packed = self.pack()
        files = check.read_archive(packed.parent, "workflow-manager", "2.0.0")
        text = files["LICENSES.txt"].decode()
        for part in ("derived code", "used text", "bundled/c/LICENSE", "bundled text",
                     "\n===== used 1.0.0 (MIT) =====\n", "\n===== Rust standard library =====\n"):
            self.assertIn(part, text)
        self.assertNotIn("unused", text)
        self.assertNotIn("plain", text)
        facts = json.loads(files["BUILD.json"])
        check.check_facts(facts, "workflow-manager", "2.0.0", facts["commit"],
                          files["workflow-manager"])

    def test_no_variable_of_the_caller_changes_the_build(self):
        os.environ |= {"RUSTFLAGS": "-Ctarget-cpu=native", "CFLAGS": "-O0", "WORKFLOW_X": "1"}
        seen = json.loads(self.content(self.pack(), "workflow-manager"))
        self.assertNotIn("RUSTFLAGS", seen)
        self.assertNotIn("WORKFLOW_X", seen)
        self.assertNotIn("-O0", seen["CFLAGS"])
        self.assertIn("--remap-path-prefix", seen["CARGO_ENCODED_RUSTFLAGS"])
        for option in ("--locked", "--offline", "--release"):
            self.assertIn(option, seen["args"])
        self.assertEqual(seen["WORKFLOW_MANAGER_VERSION"], "2.0.0")
        fixed = {"LC_ALL": "C", "TZ": "UTC", "SOURCE_DATE_EPOCH": str(TIME), "CARGO_INCREMENTAL": "0",
                 "CARGO_NET_OFFLINE": "true"}
        self.assertEqual({name: seen.get(name) for name in fixed}, fixed)

    def test_the_command_line(self):
        self.addCleanup(os.chdir, os.getcwd())
        os.chdir(self.root)
        given = ("--component", "workflow", "--version", "2.0.0", "--repo", "one", "--out")
        code, said = run_main(pack.main, *given, "out")
        name = "out/workflow-2.0.0-x86_64-linux.tar.gz"
        self.assertEqual((code, said), (0, f"{name}\n"))
        seen = json.loads(self.content(name, "workflow"))
        self.assertEqual(seen["WORKFLOW_RELEASE_VERSION"], "2.0.0")
        self.assertIn(f"--remap-path-prefix={self.repo.resolve()}=/src", seen["CARGO_ENCODED_RUSTFLAGS"])
        self.write(self.repo / "new", "x")
        code, said = run_main(pack.main, *given, "two")
        self.assertEqual((code, said), (1, "package_rust.py: the checkout has changes\n"))
        self.assertEqual(run_main(pack.main, *given, "two", "--dev")[0], 0)

    def test_a_program_that_fails_stops_the_build(self):
        self.write(self.root / "tools/bin/cc", "#!/bin/sh\necho cc 1\nexit 3\n")
        with self.assertRaisesRegex(pack.Refused, "cc --version exited 3"):
            self.pack()

    def test_a_cargo_config_file_is_refused(self):
        for folder in (self.repo / "rust/.cargo", self.repo / ".cargo", self.root / ".cargo",
                       self.root / "cargo-home"):
            for name in ("config", "config.toml"):
                path = self.write(folder / name, "")
                with self.subTest(path), self.assertRaisesRegex(pack.Refused, f"read {path}$"):
                    self.pack(dev=True)
                path.unlink()

    def test_the_controllers_facts(self):
        seen = json.loads(self.content(self.pack("workflow-controller"), "workflow-controller"))
        self.assertEqual(seen["WORKFLOW_CONTROLLER_RELEASE_TAG"], "v2.0.0")
        self.assertEqual(seen["WORKFLOW_CONTROLLER_DIRTY"], "false")

    def test_a_changed_checkout_is_refused_and_never_a_release(self):
        self.write(self.repo / "new", "x")
        with self.assertRaisesRegex(pack.Refused, "has changes"):
            self.pack()
        packed = self.pack("workflow-controller", dev=True)
        self.assertNotIn("RELEASE_TAG", self.content(packed, "workflow-controller"))
        self.assertTrue(json.loads(self.content(packed, "BUILD.json"))["changed_checkout"])

    def test_refusals(self):
        for version in ("v2.0.0", "2.0", "2.0.0.dev0", "02.0.0", ""):
            with self.subTest(version), self.assertRaisesRegex(pack.Refused, "not X.Y.Z"):
                self.pack(version=version)
        self.write(self.root / "full/file", "x")
        with self.assertRaisesRegex(pack.Refused, "not empty"):
            self.pack(out="full")

    def test_another_toolchain_is_refused(self):
        self.write(self.repo / "rust/rust-toolchain.toml", 'channel = "9.9.9"\n')
        with self.assertRaisesRegex(pack.Refused, "pinned toolchain"):
            self.pack(dev=True)

    def test_a_build_without_overflow_checks_is_refused(self):
        for text in ("", "[profile.release]\n", "[profile.release]\noverflow-checks = false\n",
                     "[profile.release]\n# overflow-checks = true\n",
                     "[profile.dev]\noverflow-checks = true\n",
                     "[profile.release]\noverflow-checks = true\n"
                     "[profile.release.package.app]\noverflow-checks = false\n",
                     "[profile.release]\noverflow-checks = true\ndebug-assertions = true\n"):
            self.write(self.repo / "rust/Cargo.toml", text)
            with self.subTest(text), self.assertRaisesRegex(pack.Refused, "overflow checks"):
                self.pack(dev=True)

    def test_a_crate_without_a_licence_is_refused(self):
        (self.repo / "rust/vendor/used/LICENSE-MIT").rename(self.repo / "rust/vendor/used/x")
        (self.repo / "rust/vendor/used/bundled/c/LICENSE").rename(self.repo / "rust/vendor/used/y")
        with self.assertRaisesRegex(pack.Refused, "used 1.0.0 has no licence"):
            self.pack(dev=True)

    def test_a_toolchain_without_its_licences_is_refused(self):
        (self.root / "tools/share/doc/rust/COPYRIGHT-library.html").unlink()
        with self.assertRaisesRegex(pack.Refused, "toolchain has no COPYRIGHT-library.html"):
            self.pack()

    def test_the_bytes_of_an_archive_depend_on_its_content(self):
        files = {"b": (b"2", 0o644), "a": (b"1", 0o755)}
        one = pack.archive("x", files, 5)
        self.assertEqual(one, pack.archive("x", dict(reversed(files.items())), 5))
        with tarfile.open(fileobj=io.BytesIO(one)) as tar:
            self.assertEqual([(m.name, m.mode, m.mtime) for m in tar],
                             [("x/a", 0o755, 5), ("x/b", 0o644, 5)])


def licence_texts(component):
    crates = [f"{crate} 1.0.0 (MIT)" for crate in check.LICENSED[component]]
    return "".join(f"\n===== {crate} =====\n\n--- LICENSE ---\ntext\n"
                   for crate in [*crates, "Rust standard library"])


class Checking(unittest.TestCase):
    HEADER = "Machine: Advanced Micro Devices X86-64"
    DYNAMIC = " (NEEDED) Shared library: [libc.so.6]\n (NEEDED) Shared library: [libgcc_s.so.1]"
    USED = "Name: GLIBC_2.2.5 Name: GLIBC_2.34"

    def refused(self, words, function, *arguments):
        with self.assertRaisesRegex(check.Failed, words):
            function(*arguments)

    def elf(self, header=HEADER, dynamic=DYNAMIC, used=USED, sections=".text", newest="2.35"):
        check.check_elf(header, dynamic, used, sections, newest)

    def test_the_program_file(self):
        self.elf()
        self.refused("x86_64", self.elf, "Machine: AArch64")
        self.refused("libssl", self.elf, self.HEADER, self.DYNAMIC + "\n(NEEDED) [libssl.so.3]")
        self.refused("system's C library", self.elf, self.HEADER, "(NEEDED) [libm.so.6]")
        self.refused("library folders", self.elf, self.HEADER, self.DYNAMIC + "\n(RUNPATH) [/x]")
        self.refused("glibc 2.39", self.elf, self.HEADER, self.DYNAMIC, self.USED + " GLIBC_2.39")
        self.refused("no version", self.elf, self.HEADER, self.DYNAMIC, "")
        self.refused("stripped", self.elf, self.HEADER, self.DYNAMIC, self.USED, ".symtab")

    def test_paths_and_size(self):
        good = check.OVERFLOW
        check.check_bytes(good + b"/src/rust /cargo/x", [], 1)
        self.refused("/home/", check.check_bytes, good + b"x/home/me", [], 1)
        self.refused("/opt/w", check.check_bytes, good + b"/opt/w/x", ["/opt/w"], 1)
        self.refused("more than 1 MB", check.check_bytes, good + b"x" * 1_000_000, [], 1)
        self.refused("without overflow checks", check.check_bytes, b"x", [], 1)

    def test_tags(self):
        check.check_tag("workflow", "2.30.0", "v2.30.0")
        check.check_tag("workflow-manager", "2.0.0", "rs-workflow-manager-v2.0.0")
        for tag in ("v2.0.0", "rs-workflow-manager-v2.0.1", "rs-workflow-controller-v2.0.0"):
            self.refused("the tag is", check.check_tag, "workflow-manager", "2.0.0", tag)

    def test_a_version_is_above_every_tag_and_the_last_python_release(self):
        tags = ["v2.29.23", "rs-workflow-manager-v2.9.0", "rs-workflow-manager-v2.10.0",
                "rs-workflow-manager-vnext", "rs-workflow-controller-v9.0.0"]
        check.check_newer("workflow-manager", "2.10.1", tags)
        self.refused("not above 2.10.0", check.check_newer, "workflow-manager", "2.9.1", tags)
        self.refused("is published", check.check_newer, "workflow-manager", "2.10.0", tags)
        self.refused("not above 1.23.3", check.check_newer, "workflow-manager", "1.0.0", [])
        self.refused("not X.Y.Z", check.check_newer, "workflow-manager", "v3.0.0", [])
        check.check_newer("workflow", "2.30.0", tags)
        # Below on purpose: only with the newest number, and never a number that is published.
        check.check_newer("workflow-manager", "2.9.1", tags, "2.10.0")
        for version, named in (("2.9.1", "2.9.0"), ("2.9.1", ""), ("2.11.0", "2.10.0")):
            self.refused("is not older than", check.check_newer, "workflow-manager", version, tags, named)
        for version in ("2.9.0", "2.10.0"):
            self.refused("is published", check.check_newer, "workflow-manager", version, tags, "2.10.0")

    def test_the_pinned_releases(self):
        pins = '{"releases": {"2.10.0": {}, "2.9.2": {}}}'
        check.check_releases("2.9.2  [cached]\n2.10.0  [not cached]\n", pins)
        self.refused("it lists", check.check_releases, "2.9.2  [cached]\n", pins)

    def test_the_changelog(self):
        text = "# Changes\n\n## 2.0.0 (2026-01-01)\n\nFirst.\n\n## 1.0.0\n\nOld.\n"
        check.check_changelog(text, "2.0.0")
        self.refused("newest entry", check.check_changelog, text, "1.0.0")
        self.refused("newest entry", check.check_changelog, "", "1.0.0")
        self.refused("says nothing", check.check_changelog, "## 2.0.0\n\n## 1.0.0\nx", "2.0.0")

    def test_version_output(self):
        commit = "0123456789abcdef" * 2 + "01234567"
        check.check_version_output("workflow-manager 2.0.0\n", "workflow-manager", "2.0.0", commit)
        for output in ("workflow-manager development build\n", "workflow-manager 2.0.1\n",
                       "workflow-manager 2.0.0", "workflow-manager 2.0.0\nmore\n"):
            self.refused("printed", check.check_version_output, output, "workflow-manager",
                         "2.0.0", commit)
        check.check_version_output("workflow-controller 2.0.0\nruntime: binary (release v2.0.0; "
                                   "built from 0123456789ab)\n", "workflow-controller", "2.0.0",
                                   commit)

    def test_the_block_of_the_controller(self):
        def program(**changed):
            build = {"version": "2.0.0", "source_commit": "c", "source_dirty": False,
                     "build_origin": "release", "release_tag": "v2.0.0"} | changed
            text = json.dumps({"build": build, "generation": 2}).encode()
            return b"x\x01workflow-controller:build-information\x02%08d%sx" % (len(text), text)

        check.check_block(program(), "2.0.0", "c")
        self.refused("0 information", check.check_block, b"", "2.0.0", "c")
        self.refused("2 information", check.check_block, program() * 2, "2.0.0", "c")
        self.refused("source_dirty", check.check_block, program(source_dirty=True), "2.0.0", "c")
        self.refused("release_tag", check.check_block, program(release_tag=None), "2.0.0", "c")

    def test_facts_and_licences(self):
        good = {"component": "workflow", "version": "1.0.0", "commit": "c",
                "changed_checkout": False, "target": "x86_64-unknown-linux-gnu",
                "program_sha256": check.sha256(b"p"), "rustc": "r", "cc": "c"}
        check.check_facts(good, "workflow", "1.0.0", "c", b"p")
        for name, value in (("commit", "d"), ("changed_checkout", True), ("program_sha256", "0")):
            self.refused(name, check.check_facts, good | {name: value}, "workflow", "1.0.0", "c",
                         b"p")
        for facts in (good | {"more": 1}, {k: v for k, v in good.items() if k != "cc"}):
            self.refused("the keys", check.check_facts, facts, "workflow", "1.0.0", "c", b"p")
        text = licence_texts("workflow")
        check.check_licences(text, "workflow")
        self.refused("not list workflow-pyast", check.check_licences, "", "workflow")
        self.refused("not list Rust standard", check.check_licences, text.replace("== Rust", "== "), "workflow")
        self.refused("not list sha2", check.check_licences, text.replace("sha2 ", "sha2-x "), "workflow")
        self.refused("no text for more", check.check_licences,
                     text + "===== more 1.0.0 (MIT) =====\n\n--- LICENSE ---\n\n", "workflow")

    def test_the_two_files_of_a_release(self):
        with tempfile.TemporaryDirectory() as scratch:
            folder = Path(scratch)
            root = "workflow-1.0.0-x86_64-linux"

            def write(files, extra="", time=TIME):
                data = pack.archive(root, files, time)
                (folder / f"{root}.tar.gz").write_bytes(data)
                (folder / "SHA256SUMS").write_text(
                    f"{check.sha256(data)}  {root}.tar.gz\n{extra}")

            good = {"workflow": (b"p", 0o755), "LICENSES.txt": (b"l", 0o644),
                    "BUILD.json": (b"{}", 0o644)}
            write(good)
            self.assertEqual(check.read_archive(folder, "workflow", "1.0.0")["workflow"], b"p")
            other = {"mode": good | {"workflow": (b"p", 0o644)},
                     "unexpected entry": good | {"more": (b"", 0o644)},
                     "holds only": {"workflow": (b"p", 0o755)}}
            for words, files in other.items():
                write(files)
                self.refused(words, check.read_archive, folder, "workflow", "1.0.0")
            for time in (0, 1, 4000000000):
                write(good, time=time)
                self.refused("have the time", check.read_archive, folder, "workflow", "1.0.0")
            write(good)
            for name in ("SHA256SUMS", f"{root}.tar.gz"):
                (folder / name).rename(folder.parent / f"{folder.name}-{name}")
                (folder / name).symlink_to(folder.parent / f"{folder.name}-{name}")
                self.refused("is a link", check.read_archive, folder, "workflow", "1.0.0")
                (folder.parent / f"{folder.name}-{name}").replace(folder / name)
            write(good, "more\n")
            self.refused("SHA256SUMS", check.read_archive, folder, "workflow", "1.0.0")
            (folder / "new").write_text("")
            self.refused("the release holds", check.read_archive, folder, "workflow", "1.0.0")

    def test_an_archive_that_programs_read_differently_is_refused(self):
        root = "workflow-1.0.0-x86_64-linux"

        def entry(name, data, mode=0o644, kind=tarfile.REGTYPE):
            info = tarfile.TarInfo(name)
            info.size, info.mode, info.type, info.mtime = len(data), mode, kind, TIME
            return info.tobuf(tarfile.USTAR_FORMAT) + data + bytes(-len(data) % 512)

        def pax(name, value):
            record = f" {name}={value}\n"
            size = next(n for n in range(200) if n == len(str(n)) + len(record))
            return entry("x", f"{size}{record}".encode(), kind=tarfile.XHDTYPE)

        def bad_checksum(header):
            return header[:148] + b"1234567\0" + header[156:]

        def fixed_checksum(data):
            header = data[:148] + b" " * 8 + data[156:512]
            return header[:148] + b"%06o\0 " % sum(header) + data[156:]

        def squeeze(data):
            return gzip.compress(data, mtime=0)

        build, texts = entry(f"{root}/BUILD.json", b"{}"), entry(f"{root}/LICENSES.txt", b"l")
        program = entry(f"{root}/workflow", b"p", 0o755)
        good = build + texts + program
        end = bytes(10240 - len(good))
        other = entry(f"{root}/workflow", b"p", 0o755).replace(b"0000000\0" * 2, b"0001750\0" * 2, 1)
        more = entry(f"{root}/workflow", b"other", 0o755)
        long_name = entry("././@LongLink", f"{root}/workflow".encode() + b"\0", kind=b"L")
        cases = {
            "bad checksum, then more": squeeze(good + bad_checksum(entry("x", b"")) + more + end),
            "bad checksum": squeeze(good + bad_checksum(entry("x", b"")) + end),
            "one zero block, then more": squeeze(good + bytes(512) + more + end),
            "more after the end": squeeze(good + end + more + end),
            "a byte after the end": squeeze(good + end + b"x" + bytes(511)),
            "no end": squeeze(good),
            "a byte at the end of the record": squeeze(good + end[:-1] + b"x"),
            "more inside the record": squeeze(good + bytes(1024) + more + bytes(10240 - len(good + more) - 1024)),
            "a second gzip member": squeeze(good + end) + squeeze(more + end),
            "a second gzip member with the end": squeeze(good) + squeeze(end),
            "bytes after the gzip member": squeeze(good + end) + b"x",
            "zero bytes after the gzip member": squeeze(good + end) + bytes(8),
            "a cut gzip member": squeeze(good + end)[:-1],
            "another checksum in gzip": squeeze(good + end)[:-8] + bytes(8),
            "a name in the gzip header": b"\x1f\x8b\x08\x08" + bytes(5) + b"\x03n\0"
                                         + squeeze(good + end)[10:],
            "pax name": squeeze(build + texts + pax("path", f"{root}/workflow") + program + end),
            "pax size": squeeze(build + texts + pax("size", "1") + program + end),
            "pax sparse name": squeeze(build + texts + pax("GNU.sparse.name", "x") + program + end),
            "pax comment": squeeze(build + texts + pax("comment", "x") + program + end),
            "GNU long name": squeeze(build + texts + long_name + program + end),
            "another order": squeeze(program + build + texts + end),
            "contiguous file": squeeze(
                build + texts + entry(f"{root}/workflow", b"p", 0o755, tarfile.CONTTYPE) + end),
            "an owner": squeeze(build + texts + fixed_checksum(other) + end),
            "a time in the gzip header": gzip.compress(good + end, mtime=1),
            "zero bytes after the record": squeeze(good + end + bytes(10240)),
            "no full record": squeeze(good + bytes(1024)),
            "bytes in the padding": squeeze(good[:-1] + b"x" + end),
        }
        with tempfile.TemporaryDirectory() as scratch:
            folder = Path(scratch)

            def read(data):
                (folder / f"{root}.tar.gz").write_bytes(data)
                (folder / "SHA256SUMS").write_text(f"{check.sha256(data)}  {root}.tar.gz\n")
                return check.read_archive(folder, "workflow", "1.0.0")

            self.assertEqual(read(squeeze(good + end))["workflow"], b"p")
            with self.assertRaisesRegex(check.Failed, "cannot be unpacked"):
                read(cases["another checksum in gzip"])
            for name, data in cases.items():
                with self.subTest(name), self.assertRaises((check.Failed, tarfile.TarError)):
                    read(data)

    def test_two_builds(self):
        with tempfile.TemporaryDirectory() as scratch:
            one, two = Path(scratch, "one"), Path(scratch, "two")
            one.mkdir()
            two.mkdir()
            self.refused("the builds hold", check.same, one, two)
            (one / "a").write_text("1")
            (two / "a").write_text("1")
            check.same(one, two)
            (two / "a").write_text("2")
            self.refused("a differs", check.same, one, two)


#: The program that `check` gets. WRITES leaves a file in its home.
PROGRAM = r"""
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
const char held[] = HELD;
int main(int count, char **words) {
    const char *last = words[count - 1];
    if (WRITES && chdir(getenv("HOME")) == 0) fclose(fopen("left", "w"));
    if (strcmp(last, "--version") == 0) fputs(VERSION, stdout);
    else if (strcmp(last, "--help") == 0) fputs(HELP, stdout);
    else if (count == 3 && strcmp(words[1], "--pinned-only") == 0) fputs(RELEASES, stdout);
    else return 9;
    return ENDS;
}
"""
#: How `check` starts the program: without a network. Ubuntu 24.04 can forbid that to a user, so the
#: tests start it without these words where the system refuses them.
ALONE = ["unshare", "--user", "--map-current-user", "--net"]


class CheckedProgram(unittest.TestCase):
    """The whole of `check`, on a program that is compiled here."""

    COMMIT = "0123456789abcdef" * 2 + "01234567"

    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        (self.root / "pins").write_text('{"releases": {"2.9.2": {}}}')
        (self.root / "changelog").write_text("## 2.0.0\n\nFirst.\n")
        really, may = subprocess.run, subprocess.run([*ALONE, "true"], capture_output=True).returncode == 0

        def run(argv, **options):
            if argv[0] not in ("cc", "readelf"):
                self.assertEqual(argv[:len(ALONE)], ALONE)
                argv = argv if may else argv[len(ALONE):]
            return really(argv, **options)

        patched = mock.patch.object(subprocess, "run", run)
        patched.start()
        self.addCleanup(patched.stop)

    def block(self, version="2.0.0"):
        build = {"version": version, "source_commit": self.COMMIT, "source_dirty": False,
                 "build_origin": "release", "release_tag": f"v{version}"}
        text = json.dumps({"build": build}).encode()
        return b"\x01workflow-controller:build-information\x02%08d%s" % (len(text), text)

    def check(self, *options, component="workflow-manager", version="2.0.0", facts=None, licences=None, **program):
        """What `check` says of a package: (exit code, its words)."""
        shown = check.expected_version_output(component, version, self.COMMIT)
        given = {"HELD": check.OVERFLOW, "WRITES": 0, "ENDS": 0, "VERSION": shown,
                 "HELP": f"usage: {component} x\n", "RELEASES": "2.9.2  [cached]\n"} | program
        source, built, folder = self.root / "program.c", self.root / "built", self.root / "package"
        source.write_text(PROGRAM)
        defines = [f"-D{name}={value if type(value) is int else self.literal(value)}"
                   for name, value in given.items()]
        subprocess.run(["cc", "-s", *defines, "-o", str(built), str(source)], check=True)
        data = built.read_bytes()
        facts = {"component": component, "version": version, "commit": self.COMMIT, "changed_checkout": False,
                 "target": pack.TARGET, "rustc": "r", "cc": "c", "program_sha256": check.sha256(data)} | (facts or {})
        texts = licence_texts(component) if licences is None else licences
        name = f"{component}-{version}-x86_64-linux"
        packed = pack.archive(name, {component: (data, 0o755), "LICENSES.txt": (texts.encode(), 0o644),
                                     "BUILD.json": (json.dumps(facts).encode(), 0o644)}, TIME)
        folder.mkdir(exist_ok=True)
        for old in folder.iterdir():
            old.unlink()
        (folder / f"{name}.tar.gz").write_bytes(packed)
        (folder / "SHA256SUMS").write_text(f"{check.sha256(packed)}  {name}.tar.gz\n")
        return run_main(check.main, "check", "--dir", folder, "--component", component, "--version", version,
                        "--commit", self.COMMIT, *options)

    @staticmethod
    def literal(value):
        """A C string of these bytes."""
        data = value if type(value) is bytes else value.encode()
        return '"' + "".join(f"\\{byte:03o}" for byte in data) + '"'

    def test_good_programs(self):
        self.assertEqual(self.check("--tag", "rs-workflow-manager-v2.0.0", "--pins", self.root / "pins",
                                    "--changelog", self.root / "changelog", "--forbid", "/opt/w"), (0, "good\n"))
        self.assertEqual(self.check(component="workflow-controller", HELD=check.OVERFLOW + self.block()),
                         (0, "good\n"))

    def test_every_check_is_made(self):
        for words, options, spoiled in (
                ("'2.0' is not X.Y.Z", (), {"version": "2.0"}),
                ("the tag is", ("--tag", "v2.0.0"), {}),
                ("newest entry of the changelog", ("--changelog", self.root / "changelog"), {"version": "2.0.1"}),
                ("BUILD.json: commit", (), {"facts": {"commit": "x"}}),
                ("LICENSES.txt does not list", (), {"licences": ""}),
                ("0 information blocks", (), {"component": "workflow-controller"}),
                ("holds the path /opt/w", ("--forbid", "/opt/w"), {"HELD": check.OVERFLOW + b"/opt/w/x"}),
                ("without overflow checks", (), {"HELD": "x"}),
                ("more than 0.001 MB", ("--max-mb", "0.001"), {}),
                ("more than 2.2", ("--max-glibc", "2.2"), {}),
                ("--version printed", (), {"VERSION": "workflow-manager 2.0.1\n"}),
                ("--version ended with 3", (), {"ENDS": 3}),
                ("--help prints no usage", (), {"HELP": "x\n"}),
                ("it lists the releases", ("--pins", self.root / "pins"), {"RELEASES": "2.9.1\n"}),
                ("wrote into the home folder", (), {"WRITES": 1})):
            with self.subTest(words):
                code, said = self.check(*options, **spoiled)
                self.assertEqual((code, said[:18]), (1, "check_package.py: "), said)
                self.assertIn(words, said)

    def test_the_other_commands(self):
        for name in ("one", "two"):
            (self.root / name).mkdir()
            (self.root / name / "a").write_text("1")
        self.assertEqual(run_main(check.main, "same", self.root / "one", self.root / "two"), (0, "good\n"))
        (self.root / "two/a").write_text("2")
        self.assertEqual(run_main(check.main, "same", self.root / "one", self.root / "two")[0], 1)


class Programs(unittest.TestCase):
    def test_each_tool_ends_with_the_code_of_its_main(self):
        given = ["--component", "workflow", "--version", "x"]
        for name, arguments in (("package_rust.py", [*given, "--out", "/dev/null/x"]),
                                ("check_package.py", ["newer", *given, "--tags", "/dev/null"]),
                                ("shipped_cases.py", [*given[:2], "--program", "/dev/null"])):
            done = subprocess.run([sys.executable, str(REPO / "rust/release" / name), *arguments], capture_output=True)
            self.assertEqual(done.returncode, 1, name)


def version_violations(repo):
    """Where the source holds a version other than the placeholder."""
    rust = repo / "rust"
    found = []
    for manifest in [rust / "Cargo.toml", *sorted(rust.glob("crates/*/Cargo.toml"))]:
        table = None
        stated = []
        for line in manifest.read_text(encoding="utf-8").splitlines():
            if line.startswith("["):
                table = line.strip()
            elif table in ("[package]", "[workspace.package]") and re.match(r"version\b", line):
                stated.append(line.strip())
        wanted = 'version = "0.0.0"' if manifest.parent == rust else "version.workspace = true"
        if stated != [wanted]:
            found.append(f"{manifest.relative_to(repo)}: {stated}")
    return found


#: The contexts GitHub admits in the `env` of a workflow and of a job. `runner`, `steps`, `job` and
#: `env` exist only in a step: GitHub refuses the whole workflow or leaves the value empty.
ENV_CONTEXTS = {
    0: {"github", "secrets", "inputs", "vars"},
    4: {"github", "needs", "strategy", "matrix", "vars", "secrets", "inputs"},
}
STRING_LITERAL = re.compile(r"'(?:[^']|'')*'")
#: A context root: not a property (`.name`) and not a function call (`name(`).
CONTEXT = re.compile(r"(?<![\w.-])([A-Za-z_][\w-]*)(?![\w-])(?!\s*\()")


def expressions(text):
    """The body of each `${{ }}`, its string literals blanked: a `}}` in one does not end it."""
    bodies, start = [], text.find("${{")
    while start != -1:
        end = start + 3
        while end < len(text) and not text.startswith("}}", end):
            literal = STRING_LITERAL.match(text, end)
            end = literal.end() if literal else end + 1
        bodies.append(STRING_LITERAL.sub("''", text[start + 3:end]))
        start = text.find("${{", end + 2)
    return bodies


def env_entries(text):
    """(indent of the `env:`, job or None, name, value text) of every `env` block. It reads the
    block style of these workflows (two spaces for each level), not every YAML."""
    lines = [line for line in text.splitlines() if not line.lstrip().startswith("#")]
    job = None
    for number, line in enumerate(lines):
        key = re.match(r"  ([\w-]+):\s*$", line)
        if key:
            job = key.group(1)
        found = re.match(r"( *)(?:- )?env:(.*)$", line)
        if not found:
            continue
        indent = len(line) - len(line.lstrip(" -"))
        name, value = "env", [found.group(2)]
        for below in lines[number + 1:]:
            depth = len(below) - len(below.lstrip(" "))
            if below.strip() and depth <= indent:
                break
            entry = re.match(r"([\w-]+):(.*)$", below.strip())
            if entry and depth == indent + 2:
                yield indent, job, name, "\n".join(value)
                name, value = entry.group(1), [entry.group(2)]
            else:
                value.append(below)
        yield indent, job, name, "\n".join(value)


def env_violations(text):
    """Every workflow or job `env` entry that uses a context GitHub does not admit there."""
    found = []
    for indent, job, name, value in env_entries(text):
        if indent >= 8:  # a step: every context that these workflows could need
            continue
        where = f"env.{name}" if indent == 0 else f"jobs.{job}.env.{name}"
        if indent not in ENV_CONTEXTS:
            found.append(f"{where}: an env at an unknown level")
            continue
        used = {root for body in expressions(value) for root in CONTEXT.findall(body)}
        for context in sorted(used - ENV_CONTEXTS[indent] - {"true", "false", "null"}):
            found.append(f"{where}: {context}")
    return found


def setting_violations(workflow, rulesets, environments, branch):
    """Where the settings data differs from what the release workflow needs, or from the form of
    GitHub's REST API. `rulesets` are the ruleset for all and the one for creation; `environments`
    has the bodies by the environment's name."""
    found = []
    named = re.findall(r"^    environment: *(\S+) *$", workflow, re.M)
    if named != list(environments):
        found.append(f"environment: the workflow has {named}, the data {list(environments)}")
    prefixes = (set(re.findall(r'\btag="([a-z]+-)', workflow))
                | set(re.findall(r"startsWith\([^)]*tag_name, '([^']*)'\)", workflow)))
    wanted = {"ref_name": {"include": [f"refs/tags/{p}*" for p in sorted(prefixes)], "exclude": []}}
    for ruleset in rulesets:
        if set(ruleset) != {"name", "target", "enforcement", "conditions", "bypass_actors", "rules"}:
            found.append(f"tag rule: the fields {sorted(ruleset)}")
        elif (ruleset["target"], ruleset["enforcement"]) != ("tag", "active") \
                or ruleset["conditions"] != wanted:
            found.append(f"tag rule: the workflow makes {wanted}, the data has {ruleset}")
    every, creation = rulesets
    if not {"deletion", "update"} <= {rule["type"] for rule in every["rules"]} \
            or every["bypass_actors"]:
        found.append("tag rule: a tag can be moved or deleted")
    environment = next(iter(environments.values()))
    if set(environment) != {"wait_timer", "prevent_self_review", "reviewers",
                            "deployment_branch_policy"}:
        found.append(f"environment: the fields {sorted(environment)}")
        return found
    reviewers = environment["reviewers"]
    if len(reviewers) != 1 or set(reviewers[0]) != {"type", "id"} or reviewers[0]["type"] != "User" \
            or type(reviewers[0]["id"]) is not int:
        found.append("environment: not one person has to approve")
        return found
    owner = [{"actor_id": reviewers[0]["id"], "actor_type": "User", "bypass_mode": "always"}]
    if creation["rules"] != [{"type": "creation"}] or creation["bypass_actors"] != owner:
        found.append("tag rule: not only the reviewer creates a tag")
    branches = re.findall(r"github\.ref == 'refs/heads/([^']+)'", workflow)
    if environment["deployment_branch_policy"] != {"protected_branches": False,
                                                   "custom_branch_policies": True} \
            or [branch] != [{"name": name, "type": "branch"} for name in branches]:
        found.append(f"environment: the workflow runs on {branches}, the data has {branch}")
    return found


#: Stands in for `gh`. WORLD (JSON) says what GitHub would answer; LOG gets each call.
GH = r'''
import hashlib, json, os, pathlib, shutil, subprocess, sys
args = sys.argv[1:]
words = " ".join(args)
world = json.loads(os.environ["WORLD"])
with open(os.environ["LOG"], "a") as log:
    log.write(f"gh {words}\n")
if any(part in words for part in world["fails"]):
    sys.exit("gh: HTTP 500")
def option(name):
    return args[args.index(name) + 1] if name in args else None
if args[:2] == ["attestation", "verify"]:
    digest = hashlib.sha256(pathlib.Path(args[2]).read_bytes()).hexdigest()
    given = {name: option("--" + name) for name in world["signed"]}
    sys.exit(0 if digest == world["signed_sha256"] and given == world["signed"] else 1)
if args[:2] == ["release", "download"]:
    folder = pathlib.Path(option("--dir") or ".")
    folder.mkdir(exist_ok=True)
    for file in pathlib.Path(world["assets"]).iterdir():
        shutil.copy(file, folder)
    sys.exit()
if args[:2] in (["release", "create"], ["release", "edit"]):
    sys.exit()
if args[:2] == ["run", "view"] and "--log" in args:
    sys.exit(print(world["log"]))
if args[:2] == ["run", "view"]:
    answer = world["run"]
elif args[:2] == ["release", "list"]:
    answer = [r for r in world["releases"] if not (r["isDraft"] and "--exclude-drafts" in args)]
elif args[0] == "api":
    path = next(a for a in args[1:] if a.startswith("repos/")).split("/", 3)[3]
    if path.startswith("git/matching-refs/"):
        start = "refs/" + path.removeprefix("git/matching-refs/")
        answer = [{"ref": ref} for ref in world["refs"] if ref.startswith(start)]
    elif path == "releases?per_page=100":
        answer = world["drafts"]
    else:
        answer = world["api"][path]
else:
    sys.exit("gh: not known here: " + words)
text = json.dumps(answer)
if option("--jq"):
    sys.exit(subprocess.run(["jq", "-r", option("--jq")], input=text, text=True).returncode)
print(text)
'''
#: Stands in for `python3`: it logs the call; `check` ends with CHECK, `newer` really runs.
PYTHON = '''#!/bin/sh
echo "python3 $*" >> "$LOG"
if [ "$2" = check ]; then exit "$CHECK"; fi
exec "$PYTHON" "$@"
'''


class Source(unittest.TestCase):
    """The version is written nowhere in the source: the build gives it."""

    def test_every_version_is_the_placeholder(self):
        self.assertEqual(version_violations(REPO), [])

    def test_the_release_build_has_overflow_checks(self):
        self.assertTrue(pack.checks_overflow((REPO / "rust/Cargo.toml").read_text()))

    def test_a_version_in_the_source_is_reported(self):
        with tempfile.TemporaryDirectory() as scratch:
            repo = Path(scratch)
            manifest = repo / "rust/Cargo.toml"
            crate = repo / "rust/crates/a/Cargo.toml"
            crate.parent.mkdir(parents=True)
            manifest.write_text('[workspace.package]\nversion = "0.0.0"\n')
            crate.write_text('[package]\nversion.workspace = true\n')
            self.assertEqual(version_violations(repo), [])
            manifest.write_text('[workspace.package]\nversion = "2.0.0"\n')
            crate.write_text('[package]\nversion = "2.0.0"\n')
            self.assertEqual(len(version_violations(repo)), 2)


class WorkflowText:
    """The release workflow as text: the standard library has no YAML reader."""

    TEXT = workflow_file(REPO).read_text(encoding="utf-8")

    def job(self, name):
        jobs = self.TEXT.split("\njobs:", 1)[1]
        return jobs.split(f"\n  {name}:\n", 1)[1].split("\n\n  ", 1)[0]

    def step(self, job, name):
        """The script of a job's step, as GitHub gives it to bash."""
        script = self.job(job).split(f"- name: {name}\n", 1)[1].split("        run: |\n", 1)[1]
        lines = []
        for line in script.splitlines():
            if line.strip() and not line.startswith(" " * 10):
                break
            lines.append(line[10:])
        return "\n".join(lines)


#: Lines that each job must have as they stand here. "" is what comes before the jobs.
LINES = {
    "": ("name: Rust release", "workflow_dispatch:", "types: [published]", "type: boolean", "default: true",
         "options: [workflow-manager, workflow-controller]", "shell: bash",
         'CARGO_DENY_VERSION: "0.22.3"', 'CARGO_AUDIT_VERSION: "0.23.0"',
         "COMPONENT: ${{ inputs.component }}", "VERSION: ${{ inputs.version }}",
         "OLDER_THAN: ${{ inputs.older-than }}"),
    "gate": ("if: github.event_name == 'workflow_dispatch' && github.ref == 'refs/heads/main'",),
    "build": (
        "needs: gate", "runs-on: ubuntu-22.04", "folder: [a, another-folder]", "path: ${{ matrix.folder }}",
        '(cd "$FOLDER/rust" && rustup toolchain install --profile minimal && cargo fetch --locked)',
        'python3 "$FOLDER/rust/release/package_rust.py" --component "$COMPONENT" --version "$VERSION" '
        '--repo "$FOLDER" --out "$RUNNER_TEMP/out"',
        "name: package-${{ matrix.folder }}", "if-no-files-found: error"),
    "check": (
        "needs: build", "runs-on: ubuntu-22.04",
        "python3 -m unittest discover -s rust/release -p 'test_*.py'",
        'python3 rust/release/check_package.py same "$both/package-a" "$both/package-another-folder"',
        'if [ "$COMPONENT" = workflow-manager ]; then more=(--pins '
        "rust/crates/workflow-manager/src/published_releases.json); fi",
        'python3 rust/release/check_package.py check --dir "$both/package-a" --component "$COMPONENT" \\',
        '--version "$VERSION" --commit "$GITHUB_SHA" --changelog "rust/crates/$COMPONENT/CHANGELOG.md" \\',
        '--forbid "$GITHUB_WORKSPACE" --forbid "$HOME" "${more[@]}"',
        "run: python3 rust/parity/oracle.py ensure",
        'tar -xzf "$RUNNER_TEMP/packages/package-a/$COMPONENT-$VERSION-x86_64-linux.tar.gz" '
        '-C "$RUNNER_TEMP/shipped" --strip-components 1',
        'python3 rust/release/shipped_cases.py --component "$COMPONENT" '
        '--program "$RUNNER_TEMP/shipped/$COMPONENT"',
        "id: digest", "id: checked", 'echo "checked sha256=$SHA256"', 'echo "sha256=$SHA256" >> "$GITHUB_OUTPUT"'),
    "supply-chain": (
        "needs: [gate, check]", "cargo deny check", "cargo audit",
        'cargo install --locked --version "$CARGO_DENY_VERSION" cargo-deny',
        'cargo install --locked --version "$CARGO_AUDIT_VERSION" cargo-audit'),
    "attest": (
        "needs: [gate, build, check, supply-chain]", "if: ${{ !inputs.dry-run }}", "environment: rust-release",
        "name: package-a",
        "subject-path: ${{ runner.temp }}/package/${{ inputs.component }}-${{ inputs.version }}-x86_64-linux.tar.gz"),
    "draft": (
        "needs: [gate, build, check, supply-chain, attest]", "if: ${{ !inputs.dry-run }}", "name: package-a",
        "concurrency:", "group: rust-release-${{ inputs.component }}",
        '"$COMPONENT-$VERSION-x86_64-linux.tar.gz" SHA256SUMS'),
    "read-back": (
        "if: github.event_name == 'release' && startsWith(github.event.release.tag_name, 'rs-')",
        "runs-on: ubuntu-22.04",
        'python3 rust/release/check_package.py check --dir "$RUNNER_TEMP/published" --component "$component" \\',
        '--version "$version" --commit "$(git rev-parse HEAD)" --tag "$TAG"'),
}


class ReleaseWorkflow(WorkflowText, unittest.TestCase):
    """Text checks of the release workflow."""

    def test_each_job_has_its_steps_and_conditions(self):
        for job, wanted in LINES.items():
            text = self.job(job) if job else self.TEXT.split("\njobs:\n", 1)[0]
            lines = [line.strip() for line in text.splitlines()]
            for line in wanted:
                with self.subTest(job=job, line=line):
                    self.assertIn(line, lines)

    def test_no_step_may_fail_or_be_left_out(self):
        self.assertNotIn("continue-on-error", self.TEXT)
        self.assertNotIn("|| true", self.TEXT)
        self.assertEqual(re.findall(r"^ *(?:- )?if: .*", self.TEXT, re.M),
                         [f"    {line}" for lines in LINES.values() for line in lines if line.startswith("if: ")])

    def test_a_checkout_keeps_no_credentials(self):
        self.assertEqual(self.TEXT.count("actions/checkout@"), 5)
        self.assertEqual(self.TEXT.count("\n          persist-credentials: false\n"), 5)

    def test_the_file_is_either_active_or_waits_beside_the_tools(self):
        with tempfile.TemporaryDirectory() as scratch:
            places = [Path(scratch, folder, "rust-release.yml") for folder in ("rust/release", ".github/workflows")]
            for path in places:
                path.parent.mkdir(parents=True)
                path.write_text("")
            self.assertRaises(AssertionError, workflow_file, Path(scratch))
            for one, other in (places, places[::-1]):
                one.unlink()
                self.assertEqual(workflow_file(Path(scratch)), other)
                one.write_text("")

    def permissions(self, name):
        block = self.job(name).split("\n    permissions:\n", 1)[1]
        return {line.strip() for line in re.match(r"(?:      .*\n)+", block).group().splitlines()}

    def test_signing_and_writing_are_two_jobs(self):
        self.assertEqual(self.permissions("attest"),
                         {"contents: read", "id-token: write", "attestations: write"})
        self.assertEqual(self.permissions("draft"), {"contents: write"})
        self.assertEqual(self.permissions("read-back"), {"contents: read", "attestations: read"})
        self.assertEqual(self.TEXT.count(": write"), 3)
        self.assertIn("\npermissions:\n  contents: read\n", self.TEXT)
        self.assertEqual(self.TEXT.count("attest-build-provenance"), 1)
        self.assertIn("attest-build-provenance", self.job("attest"))

    def test_the_draft_waits_for_every_check_and_for_the_owner(self):
        self.assertIn("needs: [gate, build, check, supply-chain]", self.job("attest"))
        self.assertIn("environment: rust-release", self.job("attest"))
        self.assertIn("needs: [gate, build, check, supply-chain, attest]", self.job("draft"))
        for name in ("attest", "draft"):
            self.assertIn("if: ${{ !inputs.dry-run }}", self.job(name))

    def run_step(self, job, name, scratch, **env):
        (scratch / "checked").unlink(missing_ok=True)
        return subprocess.run(["bash", "-eo", "pipefail", "-c", self.step(job, name)], capture_output=True, text=True,
                              env={"PATH": os.environ["PATH"], "HOME": str(scratch), "RUNNER_TEMP": str(scratch),
                                   "COMPONENT": "workflow-manager",
                                   "VERSION": "2.0.0", "GITHUB_OUTPUT": str(scratch / "output"), **env}).returncode

    def test_the_draft_takes_only_the_archive_that_was_checked(self):
        self.assertIn("archive_sha256: ${{ steps.checked.outputs.sha256 }}", self.job("check"))
        for job, use in (("attest", "attest-build-provenance"), ("draft", "gh release create")):
            text = self.job(job)
            self.assertIn("SHA256: ${{ needs.check.outputs.archive_sha256 }}", text)
            self.assertLess(text.index("This is the archive that was checked"), text.index(use))
            self.assertNotIn("*", text)
        self.assertIn("\n    needs: [gate, check]\n", "\n" + self.job("supply-chain"))
        name = "workflow-manager-2.0.0-x86_64-linux.tar.gz"
        with tempfile.TemporaryDirectory() as text:
            scratch = Path(text)
            checked, taken = scratch / "packages/package-a", scratch / "package"
            for folder in (checked, taken):
                folder.mkdir(parents=True)
                (folder / name).write_bytes(b"checked")
                (folder / "SHA256SUMS").write_text(f"{check.sha256(b'checked')}  {name}\n")
            (scratch / "output").touch()
            self.assertEqual(self.run_step("check", "Note the archive's digest", scratch), 0)
            digest = (scratch / "output").read_text().strip().removeprefix("sha256=")
            self.assertEqual(digest, check.sha256(b"checked"))
            still, same = "The archive is still the one that was checked", "This is the archive that was checked"
            self.assertEqual(self.run_step("check", still, scratch, SHA256=digest), 0)
            for job in ("attest", "draft"):
                self.assertEqual(self.run_step(job, same, scratch, SHA256=digest), 0)
                self.assertNotEqual(self.run_step(job, same, scratch, SHA256=""), 0)
            (taken / name).write_bytes(b"other")  # replaced, with the old sums
            for job in ("attest", "draft"):
                self.assertNotEqual(self.run_step(job, same, scratch, SHA256=digest), 0)
            for folder in (checked, taken):  # replaced, with sums that fit
                (folder / name).write_bytes(b"other")
                (folder / "SHA256SUMS").write_text(f"{check.sha256(b'other')}  {name}\n")
            self.assertNotEqual(self.run_step("check", still, scratch, SHA256=digest), 0)
            for job in ("attest", "draft"):
                self.assertNotEqual(self.run_step(job, same, scratch, SHA256=digest), 0)
            (taken / name).write_bytes(b"checked")  # only the sums differ
            for job in ("attest", "draft"):
                self.assertNotEqual(self.run_step(job, same, scratch, SHA256=digest), 0)

    def test_nothing_publishes_or_changes_a_release(self):
        for words in ("--draft=false", "gh release edit", "gh release upload", "--clobber",
                      "gh release delete", "git push", "git tag -", "--latest\n", "--latest "):
            self.assertNotIn(words, self.TEXT)
        self.assertIn("--draft", self.job("draft"))
        self.assertIn("--latest=false", self.job("draft"))

    def test_no_pull_request_or_push_starts_it(self):
        triggers = self.TEXT.split("\non:\n", 1)[1].split("\npermissions:", 1)[0]
        for word in ("pull_request", "push:", "schedule"):
            self.assertNotIn(word, triggers)

    def test_inputs_reach_a_script_only_through_the_environment(self):
        for block in self.TEXT.split("run: ")[1:]:
            script = block.split("\n      - ", 1)[0].split("\n\n  ", 1)[0]
            self.assertNotIn("${{", script)

    def test_every_action_is_pinned_to_a_commit(self):
        waits = workflow_file(REPO).parent.name == "release"
        for line in self.TEXT.splitlines():
            if "uses:" in line and not (waits and "SHA-TO-FILL-IN" in line):
                self.assertRegex(line, r"@[0-9a-f]{40} # v\d+")

    def test_env_uses_only_contexts_that_github_admits_there(self):
        self.assertTrue([e for e in env_entries(self.TEXT) if e[0] == 0])
        self.assertTrue([e for e in env_entries(self.TEXT) if e[0] == 4])
        self.assertEqual(env_violations(self.TEXT), [])

    def test_a_context_of_a_step_in_an_env_is_reported(self):
        job = self.TEXT.replace("    env:\n      GH_TOKEN", "    env:\n      CACHE: ${{ runner.temp }}/c\n"
                                "      GH_TOKEN")
        self.assertEqual(env_violations(job), ["jobs.read-back.env.CACHE: runner"])
        top = self.TEXT.replace("\nenv:\n", "\nenv:\n  A: ${{ format('}}{0}', steps.x) }}\n"
                                "  B: ${{ matrix.folder }}\n  C: ${{ contains(github.ref, 'env') }}\n")
        self.assertEqual(env_violations(top), ["env.A: steps", "env.B: matrix"])

    def settings(self):
        data = Path(__file__).resolve().parent / "repository"
        every, creation, environment, branch = (json.loads((data / f"{name}.json").read_text()) for name in (
            "ruleset-rs-tags", "ruleset-rs-tags-creation", "environment-rust-release", "environment-rust-release-branch"))
        return [every, creation], {"rust-release": environment}, branch

    def test_the_settings_data_is_what_the_workflow_uses(self):
        self.assertEqual(setting_violations(self.TEXT, *self.settings()), [])

    def test_settings_that_differ_from_the_workflow_are_reported(self):
        (every, creation), environments, branch = self.settings()
        body = environments["rust-release"]
        everybody = {"protected_branches": False, "custom_branch_policies": False}
        good = {"workflow": self.TEXT, "every": every, "creation": creation, "body": body, "branch": branch}
        for words, change in (
                ("environment:", {"workflow": self.TEXT.replace("environment: rust-release", "environment: release")}),
                ("tag rule:", {"workflow": self.TEXT.replace('tag="rs-', 'tag="rust-')}),
                ("moved or deleted", {"every": every | {"rules": [{"type": "deletion"}]}}),
                ("moved or deleted", {"every": every | {"bypass_actors": creation["bypass_actors"]}}),
                ("tag rule:", {"every": every | {"target": "branch"}}),
                ("tag rule:", {"creation": creation | {"enforcement": "disabled"}}),
                ("only the reviewer", {"creation": creation | {"bypass_actors": []}}),
                ("only the reviewer", {"creation": creation | {"rules": [{"type": "update"}]}}),
                ("fields", {"body": body | {"required_reviewers": ["the owner"]}}),
                ("runs on", {"body": body | {"deployment_branch_policy": everybody}}),
                ("runs on", {"branch": branch | {"name": "dev"}}),
                ("has to approve", {"body": body | {"reviewers": []}}),
                ("has to approve", {"body": body | {"reviewers": ["the owner"]}})):
            with self.subTest(change=change if "workflow" not in change else words):
                now = good | change
                found = setting_violations(now["workflow"], [now["every"], now["creation"]],
                                           {"rust-release": now["body"]}, now["branch"])
                self.assertIn(words, "\n".join(found))


class Steps(WorkflowText, unittest.TestCase):
    """The scripts of the workflow, of the README and of the owner, with stand-ins for `gh` and `check`."""

    README = (Path(__file__).resolve().parent / "README.md").read_text(encoding="utf-8")
    TAG = "rs-workflow-manager-v2.0.0"
    ARCHIVE = "workflow-manager-2.0.0-x86_64-linux.tar.gz"
    PUBLISH = "bash rust/release/publish_draft.sh workflow-manager 2.0.0 7"
    GITHUB = "RodrigoFAbreu/workflow"

    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        for name, text in (("gh", f"#!{sys.executable}\n{GH}"), ("python3", PYTHON)):
            path = self.root / "bin" / name
            path.parent.mkdir(exist_ok=True)
            path.write_text(text)
            path.chmod(0o755)
        assets = self.root / "assets"
        assets.mkdir()
        with tarfile.open(assets / self.ARCHIVE, "w:gz") as tar:
            tar.addfile(tarfile.TarInfo("unpacked"))
        self.sha256 = check.sha256((assets / self.ARCHIVE).read_bytes())
        (assets / "SHA256SUMS").write_text(f"{self.sha256}  {self.ARCHIVE}\n")
        self.repo = self.root / "repo"
        changelog = self.repo / "rust/crates/workflow-manager/CHANGELOG.md"
        changelog.parent.mkdir(parents=True)
        changelog.write_text("## 2.0.0\n")
        tools = self.repo / "rust/release"
        tools.mkdir()
        for name in ("check_package.py", "publish_draft.sh"):
            (tools / name).write_bytes(Path(check.__file__).with_name(name).read_bytes())
        self.git("init", "-q")
        self.git("add", "-A")
        self.git("commit", "-qm", "one")
        self.commit = self.git("rev-parse", "HEAD")
        self.git("update-ref", "refs/remotes/origin/main", "HEAD")
        self.git("tag", self.TAG)
        self.world = {
            "fails": [], "assets": str(assets), "signed_sha256": self.sha256,
            "signed": {"repo": self.GITHUB, "signer-workflow": f"{self.GITHUB}/.github/workflows/rust-release.yml",
                       "source-ref": "refs/heads/main", "source-digest": self.commit},
            "releases": [{"tagName": "v9.0.0", "isDraft": False}],
            "refs": ["refs/tags/v9.0.0"],
            "drafts": [self.draft(), {"tag_name": self.TAG + "1", "draft": True, "assets": []}],
            "run": {"workflowName": "Rust release", "headBranch": "main", "event": "workflow_dispatch",
                    "conclusion": "success", "headSha": self.commit},
            "log": f"gate\tx\tchecked sha256={'0' * 64}\ncheck\tx\tnow checked sha256={self.sha256}",
            "api": {**self.gate_answers(), "releases/latest": {"tag_name": "v9.0.0"}, f"releases/tags/{self.TAG}": {"immutable": True},
                    "immutable-releases": {"enabled": True}, f"commits/tags/{self.TAG}": {"sha": self.commit}},
        }

    def draft(self, **changed):
        """The draft as the list of releases has it."""
        assets = [{"name": file.name, "digest": f"sha256:{check.sha256(file.read_bytes())}"}
                  for file in sorted((self.root / "assets").iterdir(), reverse=True)]
        return {"tag_name": self.TAG, "draft": True, "target_commitish": self.commit, "assets": assets} | changed

    def gate_answers(self, tip=None, ci="success", job="success", step="success"):
        def runs(file, event, number):
            path = f"actions/workflows/{file}/runs?head_sha={self.commit}&event={event}&per_page=100"
            return {path: {"workflow_runs": [{"id": number}]}}

        full = {"name": "Record verified full parity coverage", "conclusion": step}
        return {"commits/main": {"sha": tip or self.commit}, **runs("ci.yml", "push", 1),
                **runs("rust.yml", "workflow_dispatch", 2),
                "actions/runs/1/jobs?per_page=100": {"jobs": [{"name": "aggregate", "conclusion": ci, "steps": []}]},
                "actions/runs/2/jobs?per_page=100": {"jobs": [{"name": "verdict", "conclusion": job, "steps": [full]}]}}

    def git(self, *arguments):
        return subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@t", *arguments], cwd=self.repo,
                              check=True, capture_output=True, text=True,
                              env={**os.environ, "GIT_CONFIG_GLOBAL": "/dev/null"}).stdout.strip()

    def script(self, text, check_ends=0, cwd=None, older_than="", **changed):
        """(exit code, the calls of `gh` and `python3`)."""
        log = self.root / "log"
        log.write_text("")
        with tempfile.TemporaryDirectory(dir=self.root) as temp:
            package = Path(temp) / "package"
            package.mkdir()
            done = subprocess.run(
                ["bash", "-eo", "pipefail", "-c", text], cwd=cwd or self.repo, capture_output=True, text=True,
                env={"PATH": f"{self.root}/bin:{os.environ['PATH']}", "PYTHON": sys.executable, "TMPDIR": temp,
                     "PYTHONDONTWRITEBYTECODE": "1",
                     "LOG": str(log), "WORLD": json.dumps(self.world | changed), "CHECK": str(check_ends),
                     "HOME": temp, "RUNNER_TEMP": temp, "GITHUB_REPOSITORY": self.GITHUB, "GITHUB_SHA": self.commit,
                     "COMPONENT": "workflow-manager", "VERSION": "2.0.0", "TAG": self.TAG, "OLDER_THAN": older_than})
        return done.returncode, log.read_text().splitlines()

    def refused(self, text, before=None, **changed):
        """The script stops, and no call begins with `before`."""
        code, calls = self.script(text, **changed)
        self.assertNotEqual(code, 0)
        if before is not None:
            self.assertEqual([c for c in calls if c.startswith(before)], [])

    def block(self, start):
        """The code block of the README that holds `start`, for the stand-in's repository."""
        found = [b for b in re.findall(r"^```bash\n(.*?)^```$", self.README, re.M | re.S) if start in b]
        self.assertEqual(len(found), 1, start)
        first = f"repo={self.GITHUB} component=workflow-manager version=2.0.0 run=7 tag=" + self.TAG + "\n"
        return first + found[0]

    def test_the_gate_takes_a_new_version(self):
        text = self.step("gate", "The version is new and in the changelog")
        self.assertEqual(self.script(text)[0], 0)
        release = {"tagName": "rs-workflow-manager-v3.0.0", "isDraft": False}
        # A higher number counts when it is published. A tag alone or a draft does not.
        self.refused(text, releases=[release])
        self.assertEqual(self.script(text, releases=[release | {"isDraft": True}],
                                     refs=["refs/tags/rs-workflow-manager-v999999.0.0", f"refs/tags/{self.TAG}1"])[0], 0)
        self.refused(text, refs=[f"refs/tags/{self.TAG}"])
        for part in ("release list", "matching-refs"):
            self.refused(text, fails=[part])
        (self.repo / "rust/crates/workflow-manager/CHANGELOG.md").write_text("## 2.0.1\n")
        self.refused(text)

    def test_the_gate_wants_mains_tip_with_all_its_tests(self):
        text = self.step("gate", "This commit is main's tip and was fully tested")
        self.assertEqual(self.script(text)[0], 0)
        self.assertIn('echo "$1 run $run of $GITHUB_SHA passed $3 $4"', text)  # the run's number is in the log
        for change in ({"tip": "0" * 40}, {"ci": "failure"}, {"job": "failure"}, {"step": "skipped"}):
            with self.subTest(change):
                self.refused(text, api=self.gate_answers(**change))
        for part in ("commits/main", "ci.yml", "rust.yml", "runs/1/jobs", "runs/2/jobs"):
            self.refused(text, fails=[part])
        ci, rust = ((REPO / ".github/workflows" / name).read_text(encoding="utf-8") for name in ("ci.yml", "rust.yml"))
        self.assertIn("\n  aggregate:\n", ci)
        self.assertIn("\n  verdict:\n", rust)
        self.assertIn("- name: Record verified full parity coverage\n", rust)

    def test_a_version_below_the_newest_is_refused_everywhere(self):
        gate = self.step("gate", "The version is new and in the changelog")
        draft = self.step("draft", "Create the draft")
        publish = {"": self.PUBLISH} | {n: f"{self.PUBLISH} --older-than {n}" for n in ("2.10.0", "2.9.0")}
        published = [{"tagName": f"rs-workflow-manager-v{v}", "isDraft": False} for v in ("2.10.0", "2.9.0", "next")]
        higher = [{"tagName": "rs-workflow-controller-v3.0.0", "isDraft": False},
                  {"tagName": "rs-workflow-manager-v3.0.0", "isDraft": True},
                  {"tagName": "rs-workflow-manager-v1.99.0", "isDraft": False}]
        for number, releases, good in (("", published, False), ("2.9.0", published, False),
                                       ("2.10.0", published, True), ("", higher, True)):
            for text, call in ((gate, None), (draft, "gh release create"), (publish[number], "gh release edit")):
                with self.subTest(number=number, call=call, good=good):
                    if good:
                        self.assertEqual(self.script(text, older_than=number, releases=releases)[0], 0)
                    else:
                        self.refused(text, call, older_than=number, releases=releases)

    def test_the_draft_needs_a_name_that_nothing_has(self):
        text, create = self.step("draft", "Create the draft"), "gh release create"
        code, calls = self.script(text)
        self.assertEqual((code, calls[-1][:len(create)]), (0, create))
        for part in ("--draft ", "--latest=false", f"--target {self.commit}", self.TAG, f" {self.ARCHIVE} SHA256SUMS"):
            self.assertIn(part, calls[-1])
        self.refused(text, create, refs=[f"refs/tags/{self.TAG}"])
        for is_draft in (True, False):
            self.refused(text, create, releases=[{"tagName": self.TAG, "isDraft": is_draft}])
        for part in ("release list", "matching-refs"):
            self.refused(text, create, fails=[part])

    def test_the_latest_release_stays_one_of_the_workflow(self):
        text = self.step("read-back", "The latest release is one of the Workflow")
        self.assertEqual(self.script(text)[0], 0)
        self.refused(text, api={"releases/latest": {"tag_name": self.TAG}})
        self.refused(text, fails=["releases/latest"])

    def test_the_tag_is_a_commit_of_main(self):
        text = self.step("read-back", "The tag is a commit of main")
        self.assertEqual(self.script(text)[0], 0)
        self.git("commit", "--allow-empty", "-qm", "two")
        self.git("update-ref", "refs/remotes/origin/main", "HEAD")
        self.refused(text)  # the checkout is not the tag's commit
        self.git("tag", "-f", self.TAG)
        self.assertEqual(self.script(text)[0], 0)
        self.git("update-ref", "refs/remotes/origin/main", "HEAD~1")
        self.refused(text)  # not on main
        job = self.job("read-back")
        self.assertIn("ref: refs/tags/${{ github.event.release.tag_name }}\n          fetch-depth: 0\n", job)
        self.assertLess(job.index("The tag is a commit of main"), job.index("python3"))

    def signatures(self, text, then):
        """Every signature but the right one stops the script before `then`."""
        self.refused(text, then, signed_sha256="0" * 64)
        for name in self.world["signed"]:
            self.refused(text, then, signed=self.world["signed"] | {name: "other"})
        self.refused(text, then, fails=["attestation"])

    def test_the_published_release_is_verified_before_it_is_run(self):
        text, checks = self.step("read-back", "Read the published release back"), "python3"
        code, calls = self.script(text)
        self.assertEqual(code, 0)
        self.assertEqual([c.split()[1] for c in calls], ["api", "release", "attestation", "rust/release/check_package.py"])
        self.signatures(text, checks)
        self.refused(text, check_ends=1)
        self.refused(text, checks, api={f"releases/tags/{self.TAG}": {"immutable": False}})
        self.refused(text, checks, fails=["release download"])
        self.refused(text.replace("$TAG", "rs-other-v2.0.0"), "gh")

    def test_the_owner_checks_and_publishes_with_one_command(self):
        text, checks, publish = self.PUBLISH, "python3", "gh release edit"
        code, calls = self.script(text)
        self.assertEqual(code, 0)
        self.assertEqual(calls[-1], f"gh release edit {self.TAG} --repo {self.GITHUB} --draft=false --latest=false")
        self.assertIn("releases?per_page=100", calls[-2])
        checked = [c for c in calls if c.startswith(f"{checks} rust/release/check_package.py check ")]
        self.assertEqual(len(checked), 1)
        self.assertIn(f"--commit {self.commit} --tag {self.TAG}", checked[0])
        self.signatures(text, checks)
        self.refused(text, publish, check_ends=1)
        self.refused(text, checks, log=f"check\tx\tchecked sha256={'0' * 64}")
        self.refused(text, checks, log=f"gate\tx\tchecked sha256={self.sha256}")
        self.refused(text, checks, refs=[f"refs/tags/{self.TAG}"])
        self.refused(text, checks, api=self.world["api"] | {"immutable-releases": {"enabled": False}})
        self.assertEqual(self.script(text.replace("rust/", f"{self.repo}/rust/", 1), cwd=self.root)[0], 0)
        for name in self.world["run"]:
            self.refused(text, "gh release download", run=self.world["run"] | {name: "other"})
        for part in ("run view", "immutable", "matching-refs", "release download"):
            self.refused(text, checks, fails=[part])
        good = self.draft()
        one, two = good["assets"]
        for name, drafts in {
                "none": [], "two": [good, good], "published": [self.draft(draft=False)],
                "another commit": [self.draft(target_commitish="main")],
                "another file": [self.draft(assets=[one | {"digest": "sha256:" + "0" * 64}, two])],
                "other sums": [self.draft(assets=[one, two | {"digest": "sha256:" + "0" * 64}])],
                "a file more": [self.draft(assets=[one, two, two | {"name": "x"}])],
                "a file less": [self.draft(assets=[one])]}.items():
            with self.subTest(name):
                self.refused(text, publish, drafts=drafts)
        for part in ("release list", "releases?per_page"):
            self.refused(text, publish, fails=[part])
        for more in ("--older-than", "--other 1.0.0", "--older-than 1.0.0 x"):
            self.refused(f"{text} {more}", "gh")
        (self.repo / "new").write_text("")
        self.refused(text, checks)

    def test_the_readme_publishes_with_that_command_only(self):
        self.assertIn('bash rust/release/publish_draft.sh "$component" "$version" "$run"\n', self.README)
        self.assertNotIn("--draft=false", self.README)

    def test_a_user_verifies_before_unpacking(self):
        text = self.block("tar -xzf")

        def download(expected, **changed):
            with tempfile.TemporaryDirectory(dir=self.root) as folder:
                code, _ = self.script(text, cwd=folder, **changed)
                self.assertEqual((code == 0, Path(folder, "unpacked").exists()), (expected, expected))

        download(True)
        download(False, signed_sha256="0" * 64)
        for name in self.world["signed"]:
            download(False, signed=self.world["signed"] | {name: "other"})
        for part in ("release download", "commits/tags", "attestation"):
            download(False, fails=[part])
        (self.root / "assets/SHA256SUMS").write_text(f"{'0' * 64}  {self.ARCHIVE}\n")
        download(False)

    def test_every_settings_file_is_applied(self):
        text = self.block("rulesets\" --input")
        named = re.findall(r'--input "\$data/([^"]+)"', text)
        folder = Path(__file__).resolve().parent / "repository"
        self.assertEqual(sorted(named), sorted(p.name for p in folder.iterdir()))
        self.assertIn("data=rust/release/repository\n", text)


if __name__ == "__main__":
    unittest.main()
