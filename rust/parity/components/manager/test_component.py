"""The Manager's fixtures and command cases: reproducible, like a real release, and offline."""
import gzip
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import components
import oracle
import parity

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE / "fixtures"), str(HERE / "adapters")]
import generate  # noqa: E402
import network_guard  # noqa: E402
import run_case  # noqa: E402

RUN = [sys.executable, str(HERE / "fixtures/run_case.py")]
LOCAL = {run_case.SOURCE: "source", run_case.CACHE: "cache"}


class Fixture(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.manager = [sys.executable, "-s", "-S", "-B", str(HERE / "adapters/manager_cli.py"),
                       str(oracle.component_tree(components.get("manager")))]

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.cwd = Path(temporary.name).resolve()

    def start(self, *command, **env):
        base = {"PATH": os.environ["PATH"], "HOME": str(self.cwd), "GIT_CONFIG_GLOBAL": "/dev/null"}
        base |= {f"GIT_{who}_{what}": "parity@example.invalid" for who in ("AUTHOR", "COMMITTER")
                 for what in ("NAME", "EMAIL")}
        return subprocess.run([str(part) for part in command], cwd=self.cwd, env=base | env, capture_output=True,
                              text=True, timeout=60)

    def lines(self, name):
        path = self.cwd / name
        return path.read_text("utf-8").splitlines() if path.exists() else []


class GeneratedCases(unittest.TestCase):
    def test_the_committed_cases_are_the_generated_ones(self):
        done = subprocess.run([sys.executable, "-B", str(HERE / "tools/gen_m1_cases.py"), "--check"],
                              capture_output=True, text=True, timeout=60)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)


class SyntheticRelease(Fixture):
    def test_the_committed_files_are_the_generated_ones(self):
        self.assertEqual(generate.main(["releases", "--check"]), 0)
        self.assertEqual(generate.main(["targets", "--check"]), 0)

    def test_the_releases_stay_small(self):
        size = sum(path.stat().st_size for path in (HERE / "fixtures/releases").rglob("*") if path.is_file())
        self.assertLess(size, 50_000)

    def test_deflate_is_read_back_by_zlib(self):
        for data in (b"", b"a", bytes(range(256)) * 2, b"x" * 3, b"ab" + b"\0" * 1000 + b"\xff" * 270, b"\0" * 262):
            self.assertEqual(gzip.decompress(generate.gzip_bytes(data)), data)

    def test_a_package_is_what_the_manager_builds_and_accepts(self):
        for version in generate.FILES:
            release, built = self.cwd / version, self.cwd / f"out-{version}"
            run_case.unpack(version, release)
            done = self.start(*self.manager, "package", "build", release, "--out", built, **LOCAL)
            self.assertEqual(done.returncode, 0, done.stderr)
            ours, archive = run_case.package(version), f"workflow-{version}.tar.gz"
            self.assertEqual(gzip.decompress((built / archive).read_bytes()),
                             gzip.decompress((ours / archive).read_bytes()))
            manifest = f"workflow-{version}.manifest.json"
            self.assertEqual((built / manifest).read_bytes(), (ours / manifest).read_bytes())
            done = self.start(*self.manager, "package", "verify", ours / archive, **LOCAL)
            self.assertEqual(done.returncode, 0, done.stderr)

    def test_a_seeded_cache_entry_is_the_managers_own(self):
        run, found = self.cwd / "run", []
        for number, command in enumerate((
                ["--source", "90.1.0", "--target", "plain", "--", *self.manager, "--release-version", "90.1.0",
                 "bootstrap", "target"],
                ["--cache", "90.1.0", "--", "touch", "cache/90.1.0/added"])):  # a changed entry is not deleted
            run.mkdir()
            done = self.start("env", "-C", run, *RUN, *command)
            self.assertEqual(done.returncode, 0, done.stderr)
            found.append({path: entry for path, entry in run_case.digests(run / "cache").items()
                          if path.name != "added"})
            run.rename(self.cwd / str(number))
        self.assertEqual(*found)


class RunCase(Fixture):
    def test_a_drifted_target_differs_from_its_commit(self):
        (self.cwd / "target/scripts").mkdir(parents=True)
        (self.cwd / "target/scripts/parity_state.py").write_text("edited\n", "utf-8")
        done = self.start(*RUN, "--target", "installed-90.1.0", "--remove", "README.md", "--",
                          "git", "--no-optional-locks", "-C", "target", "status", "--porcelain")
        self.assertEqual((done.returncode, done.stdout), (0, " D README.md\n M scripts/parity_state.py\n"), done.stderr)
        self.assertNotIn("@CWD@", (self.cwd / "target/.workflow-manager/installation.json").read_text("utf-8"))
        self.assertEqual(self.lines("CHANGED"), [])

    def test_a_committed_and_an_unversioned_target(self):
        done = self.start(*RUN, "--target", "updated-90.2.0", "--remove", "README.md", "--committed", "--",
                          "git", "--no-optional-locks", "-C", "target", "status", "--porcelain")
        self.assertEqual((done.returncode, done.stdout), (0, ""), done.stderr)

    def test_no_git(self):
        done = self.start(*RUN, "--target", "plain", "--no-git", "--", "test", "!", "-e", "target/.git")
        self.assertEqual(done.returncode, 0, done.stderr)

    def test_what_the_snapshot_cannot_show_is_reported(self):
        done = self.start(*RUN, "--source", "90.1.0", "--cache", "90.1.0", "--unpack", "90.2.0", "--target", "plain",
                          "--", "sh", "-c", "rm -r cache/90.1.0/tree; echo >> source/90.1.0/SHA256SUMS; "
                          "touch target/.git/x; chmod 600 target/README.md; exit 3")
        self.assertEqual(done.returncode, 3, done.stderr)
        changed = self.lines("CHANGED")
        for path in ("cache/90.1.0/tree/manifest.json", "source/90.1.0/SHA256SUMS", "target/.git/x"):
            self.assertIn(path, changed)
        self.assertIn("600 target/README.md", self.lines("MODES"))
        self.assertEqual([(self.cwd / name).exists() for name in ("source", "release")], [True, False])

    def test_an_impossible_setup_is_never_a_result(self):
        for options in (["--source", "1.0.0"], ["--target", "nothing"], ["--target", "plain", "--remove", "x"]):
            self.assertEqual(self.start(*RUN, *options, "--", "true").returncode, 97)
        self.assertEqual(self.start(*RUN, "--", "./no-such-binary").returncode, 97)


class UnportedCases(unittest.TestCase):
    def test_the_recordings_are_what_python_does(self):
        """`check` and `both` skip a case that has no Rust side, so only this compares it."""
        for case in parity.discover(str(HERE / "cases")):
            if parity.rust_argv(case) is None:
                with self.subTest(case=case.id):
                    want, live = parity.read_expected(case), parity.run_side(case, "python")
                    sides = [parity.normalize(case, result, result["root"])[0] for result in (want, live)]
                    self.assertEqual(parity.compare(*sides, "recorded", "live"), [])


class Offline(Fixture):
    def test_run_case_refuses_a_source_on_another_machine(self):
        for source in ("https://github.com/{version}", "http://example.invalid/{version}", "ftp://localhost/{version}"):
            for option in (["--release-source", source], [f"--release-source={source}"], [f"--release-so={source}"]):
                self.assertEqual(self.start(*RUN, "--", "true", *option).returncode, 97, option)
            self.assertEqual(self.start(*RUN, "--", "true", **{run_case.SOURCE: source}).returncode, 97)
        self.assertEqual(self.start(*RUN, "--", "true", **{run_case.SOURCE: ""}).returncode, 97)
        for source in ("source", "http://127.0.0.1:1/{version}", "file:///x/{version}"):
            run_case.require_local(["true", "--release-source", source], {run_case.SOURCE: source})

    def test_the_manager_ends_before_it_reaches_the_default_source(self):
        """Without run_case.py: listing the releases, and fetching a pinned one."""
        (self.cwd / "repository/.git").mkdir(parents=True)
        for command in (["releases"], ["--release-version", "2.12.0", "bootstrap", "repository"]):
            done = self.start(*self.manager, *command)
            self.assertEqual(done.returncode, 97, done.stderr)
            self.assertRegex(done.stderr, r"SETUP-FAILED: the network was used: socket\.getaddrinfo \S*github\.com")

    def test_a_served_run_gets_a_proxy_here_and_keeps_both_guards(self):
        served = [*RUN, "--served", "parity/synthetic", "90.1.0", "--"]
        done = self.start(*served, "sh", "-c", 'echo "$https_proxy $WORKFLOW_MANAGER_RELEASE_SOURCE"',
                          https_proxy="http://example.invalid")
        self.assertRegex(done.stdout, r"\Ahttp://127\.0\.0\.1:\d+ \n\Z", done.stderr)
        self.assertEqual(self.start(*served, "true", "--release-source", "https://github.com/{version}").returncode, 97)
        script = "import network_guard, socket; network_guard.install(); socket.getaddrinfo('example.invalid', 1)"
        for name in ("home", "tmp"):
            (self.cwd / name).rmdir()
        done = self.start(*served, sys.executable, "-c", script, PYTHONPATH=HERE / "adapters")
        self.assertEqual(done.returncode, 97, done.stderr)

    def test_loopback(self):
        for host, local in (("127.0.0.1", True), ("::1", True), ("localhost", True), (None, True), (b"::1", True),
                            ("127.0.0.1.example.invalid", False), ("140.82.112.3", False), ("0.0.0.0", False)):
            self.assertEqual(network_guard.is_loopback(host), local, host)

    def test_every_command_case_runs_through_both_guards(self):
        manager = "{COMPONENT}/adapters/manager_cli.py"
        for path in sorted((HERE / "cases").glob("*/case.json")):
            case = json.loads(path.read_text("utf-8"))
            if case["kind"] != "cli":
                continue
            with self.subTest(case=case["id"]):
                python, rust = case["argv"]["python"], case["argv"]["rust"]
                cut = python.index("--")
                self.assertEqual(python[:2], ["{PYTHON}", "{COMPONENT}/fixtures/run_case.py"])
                self.assertEqual(python[cut + 1:cut + 6], ["{PYTHON}", "-s", "-S", "-B", manager])
                if rust is not None:
                    setup, arguments = self.taken_apart(rust)
                    self.assertEqual(setup, self.taken_apart(python)[0], "both sides need the same setup")
                    if arguments is not None:
                        self.assertEqual(arguments, self.taken_apart(python)[1], "and the same arguments")

    @staticmethod
    def taken_apart(argv):
        """The setup without the count of `--program`, and the arguments behind the program that
        it counts; None without a count."""
        cut = argv.index("--")
        setup, command = argv[:cut], argv[cut + 1:]
        if "--program" not in setup:
            return setup, None
        at = setup.index("--program") + 1
        return setup[:at] + setup[at + 1:], command[int(setup[at]):]


if __name__ == "__main__":
    unittest.main()
