#!/usr/bin/env python3
"""Write the m8-* cases: `advice.py` and `coverage.py`.

    gen_m8_cases.py           write every case.json
    gen_m8_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record` (and `record-rust` for a case
of the defect register). The coverage cases build their releases with `fixtures/m8_world.py`.
"""
import argparse
import hashlib
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import gen_m6_cases as m6  # noqa: E402
import gen_m7_cases as m7  # noqa: E402

CASES = Path(__file__).resolve().parent.parent / "cases"
SHIM = "{RUST_TARGET}/workflow-manager-parity-shim"
FOUND = {}

STATE, CONFIG, MILESTONE = m6.STATE, m6.CONFIG, m6.MILESTONE


def case(label, op, rust_op, *args, world=None, defect=None):
    name = f"m8-{label}"
    assert name not in FOUND, name
    spec = {"id": name, "kind": "function",
            "function": {"python": op, "rust_op": rust_op, "rust_shim": [SHIM]}, "args": list(args)}
    if world is not None:
        spec["kwargs"] = {"world": world}
        spec["function"]["rust_shim"] = ["{PYTHON}", "{COMPONENT}/fixtures/m8_world.py", "{ORACLE}", SHIM]
    if defect:
        spec["defect"] = defect
    FOUND[name] = spec


def run(label, calls):
    case(label, "advice_wrappers.run", "advice.run", calls)


# -------------------------------------------------------------- errors and contexts

def args(command="update", **more):
    return {"command": command, "target": "/r/it's here"} | more


RICH = {"release_version": "2.12.0", "release_source": "my mirror", "release_cache": "-c d",
        "release_dir": "./d r//", "profile": "runtime"}
#: A write is withheld: the target holds data and a template is gone.
HELD = {"holds_data": True, "missing_templates": [STATE],
        "data_files": [[STATE, "missing", None], [CONFIG, "malformed", CONFIG + ".bak"],
                       [MILESTONE, "unreadable", None]]}
RECORDED = {"installed_recorded": True, "installed_version": "2.11.0", "release_dir_version": "2.12.0",
            "cache_dir": "/c a"}
COMMANDS = ["bootstrap", "update", "verify", "status", "doctor", "uninstall", "releases", "package"]


def contexts():
    """Every command with the rich options, plain and held, then each option alone."""
    found = [RECORDED | {"args": args(c, **RICH)} | held for c in COMMANDS for held in ({}, HELD)]
    found += [{"args": args("update", dry_run=True, **RICH)} | RECORDED | HELD,
              {"args": args("status", dry_run=True, **RICH)} | RECORDED]
    found += [{"args": a} for a in (
        None, {}, args(), args("bootstrap", profile="full", release_source="", release_cache=""),
        args("doctor", release_dir="/d"), args("update", manager_root="m r"),
        {"command": "releases", "release_version": ""}, {"command": "doctor", "target": "-t", "release_dir": "-d"},
        args("update", target="a\nb é\U0001f600", profile="", release_version="-1"))]
    found += [{"args": args("update", release_dir="d"), "release_dir_version": v, "installed_recorded": True,
               "installed_version": "2.0.0", "cache_dir": ""} for v in ("2.1.0", None, 5, "")]
    found += [{"args": args("bootstrap"), "holds_data": True},
              {"args": args("bootstrap", release_version="2.12.0"), "holds_data": True},
              {"args": args("update"), "holds_data": True, "missing_templates": [CONFIG]},
              {"args": args("update"), "missing_templates": [CONFIG]},
              {"args": args("update"), "holds_data": True, "data_findings": [
                  {"id": "incomplete-inspection", "title": "the inspection could not be completed",
                   "detail": "git failed"}]}]
    return found


def errors():
    def steps(label, *specs, over=None):
        calls = [{"fn": "step", "error": spec, "context": context}
                 for spec in specs for context in (over or contexts())]
        run(f"step-{label}", calls)

    def of(name, **more):
        return {"class": name} | more

    for label, name in (("target-not-found", "TargetNotFoundError"), ("not-a-repository", "NotAGitRepositoryError"),
                        ("already-managed", "AlreadyManagedError"), ("not-managed", "NotManagedError"),
                        ("unknown-profile", "UnknownProfileError"), ("drift", "DriftError"),
                        ("corrupt-record", "CorruptInstallationError"), ("not-installed", "NotInstalledError"),
                        ("os-error", "PermissionError")):
        steps(label, of(name))
    steps("collision-force", of("CollisionError", details=["x"]))
    steps("collision-not-a-directory", of("CollisionError", details=["x", "a directory is in the way"]))
    steps("newer-record", of("UnsupportedInstallationSchemaError", value=2),
          over=contexts()[:6])
    for index, value in enumerate((1, 0, -3, "2", None, {"__float__": "2.0"}, True)):
        steps(f"schema-{index}", of("UnsupportedInstallationSchemaError", value=value), over=contexts()[2:6])
    steps("none-pinned", of("ReleaseNotPublishedError", kind="none-pinned"))
    steps("unpinned", of("ReleaseNotPublishedError", kind="unpinned"))
    steps("not-a-version", of("ReleaseNotPublishedError", kind="not-a-version"))
    record = of("ReleaseNotPublishedError", kind="not-a-version", origin="record")
    null = {"installed_recorded": True, "installed_version": None}
    over = contexts()
    over += [null | {"args": args(c, **RICH)} | held for c in ("update", "status", "doctor") for held in ({}, HELD)]
    over += [null | {"args": args("update", dry_run=True, release_dir="it's d")},
             null | {"args": args("update", release_dir="d")}, {"installed_recorded": False, "args": args("update")}]
    steps("damaged-record-version", record, over=over)
    for kind in ("manager", "archive", "pinned-only", "none-at-floor", "offline"):
        steps(f"floor-{kind}", of("ReleaseFloorError", kind=kind, installed="2.5.0"), over=contexts()[:18])
    steps("floor-needs", of("ReleaseFloorError", kind="manager", installed="2.5.0", needs="9.0.0"),
          of("ReleaseFloorError", kind="manager", installed="it's", needs=""),
          of("ReleaseFloorError", kind="archive", installed="2.5.0", needs="9"), over=contexts()[:4])
    steps("incompatible", of("ReleaseIncompatibleError", needs="9.0.0"), of("ReleaseIncompatibleError", needs=""),
          over=contexts()[:20])
    for version, origin in (("2.13.0", "dir it's"), (None, None), ("", "")):
        label = f"fetch-{'none' if version is None else 'version' if version else 'empty'}"
        steps(f"{label}-url", of("ReleaseUnavailableError", kind="fetch-url", version=version, source=origin))
        steps(f"{label}-directory", of("ReleaseUnavailableError", kind="fetch-directory", version=version,
                                       source=origin), over=contexts()[:4])
    for kind in ("no-version-field", "source-response", "cache-store"):
        steps(kind, of("ReleaseUnavailableError", kind=kind))
    for kind in ("digest", "cache-changed", "pin-file", "local-release", "damaged", "package", "package-build"):
        steps(f"integrity-{kind}", of("ReleaseIntegrityError", kind=kind))
    steps("integrity-manifest-shape", of("ReleaseIntegrityError", kind="manifest-shape"),
          of("ReleaseIntegrityError", kind="manifest-shape", version="2.13.0", newer_manager=True))
    for index, version in enumerate(("2.13.0", "", 0, 7, True, False, ["a", None], {"__float__": "1.5"}, [], "it's")):
        steps(f"manifest-version-{index}",
              of("ReleaseIntegrityError", kind="manifest-shape", version=version), over=contexts()[2:4])
    for kind in ("git", "cache-inside", "cache-entry", "cache-link", "tmp-environment", "no-tmp"):
        steps(f"containment-{kind}", of("ContainmentError", kind=kind))
    steps("no-step", *[of(n, kind=k) for n, k in (
        ("ReleaseNotPublishedError", None), ("ReleaseNotPublishedError", "other"), ("ReleaseUnavailableError", None),
        ("ReleaseUnavailableError", "other"), ("ReleaseIntegrityError", None), ("ReleaseIntegrityError", "other"),
        ("ContainmentError", None), ("ContainmentError", "other"))],
        of("DiscoveryFailure"), of("ValueError"), of("RuntimeError"), over=contexts()[:4])
    steps("os-subclasses", of("OSError"), of("FileNotFoundError"), over=contexts()[:6])


#: Text that a shell takes apart unless it is quoted.
ODD = ["", " ", "-", "-x", "--", "a b", "it's", "''", '"', "\\", "a\nb", "a\tb", "a\rb", "é", "Ａ", "\U0001f600",
       "$(x)", "`x`", "${y}", "a;b", "a&b", "a|b", "a>b", "<", "*", "?", "[x]", "{a,b}", "~", "#c", "!", "^", "a=b",
       "%+,-./:=@_", "a\x7f", "a\x1bb", "\u00a0", "1.2.3"]


def quoting():
    files = [[STATE, "malformed", STATE + ".bak"], [CONFIG, "unreadable", None]]
    run("quoting-data-step", [{"fn": "data_step", "repo": repo, "files": files} for repo in ODD]
        + [{"fn": "data_step", "repo": repo, "files": []} for repo in ("", "./a b/", "-r", "it's")])
    for name, over in (("target", "target"), ("source", "release_source"), ("cache", "release_cache"),
                       ("directory", "release_dir"), ("profile", "profile"), ("version", "release_version")):
        calls = []
        for text in ODD:
            given = {"args": args("update") | {over: text}}
            calls.append({"fn": "step", "error": {"class": "CollisionError", "details": []}, "context": given})
            calls.append({"fn": "step", "error": {"class": "TargetNotFoundError"}, "context": given})
        run(f"quoting-{name}", calls)


def pages():
    def data(*files):
        return {"data_files": list(files)}

    states = [[STATE, "missing", None], [CONFIG, "unreadable", None], [MILESTONE, "malformed", MILESTONE + ".bak.2"],
              ["a b", "malformed", None], ["c", "malformed", ""], ["d", "other", "d.bak"]]
    run("data-files", [{"fn": "data_step", "repo": "/r", "files": files}
                       for files in ([], states[:1], states, *[[f] for f in states])])

    def problem(problems, **context):
        return {"fn": "problem_step", "problems": problems, "context": context}

    lines = [[], ["missing: " + STATE], ["missing: x", "missing: " + CONFIG + " (seed)", "unexpected: a"],
             ["missing: " + STATE, "missing: " + STATE], ["missing: x"], ["missing:" + STATE],
             ["unexpected: a b (x) (y)"], ["unexpected: ", "release: r"], ["release: digest"],
             ["version: 1 != 2"], ["version: 1", "modified: a"], ["modified: a"], ["other"], [""]]
    calls = []
    for spec in (RECORDED | {"args": args("status", **RICH)}, RECORDED | {"args": args("verify", **RICH)} | HELD,
                 {"args": args("status")}, {"args": args("status", release_version="2.0.0")},
                 {"args": args("status", release_version="2.0.0"), "installed_version": "2.1.0"}):
        calls += [problem(found, **spec) for found in lines]
    run("problem-step", calls)

    values = [None, "", "2.11.0", "x", "1.2", "01.2.3", "\u0661.2", "1.\u00b2", "9" * 4301 + ".0", 2, 0, True, False,
              {"__float__": "2.0"}, [], [1, "a"], {"a": None}]
    calls = []
    for value in values:
        base = {"installed_recorded": True, "installed_version": value}
        for more in ({"args": args("status")}, {"args": args("status", release_dir="d"), "release_dir_version": value},
                     {"args": args("status", release_dir="d"), "release_dir_version": "9.9.9"},
                     {"args": args("status"), "installed_local": True},
                     {"args": args("status", release_dir="d"), "installed_local": True, "release_dir_version": value}):
            calls += [problem(found, **(base | more)) for found in (["modified: a"], ["version: v"])]
        calls.append(problem(["modified: a"], **(base | {"args": args("status")} | HELD)))
        calls.append({"fn": "options", "version": value, "context": {
            "args": args("status", **RICH), "release_dir_version": "2.11.0"}})
        calls.append({"fn": "options", "version": "2.11.0", "context": {
            "args": args("status", **RICH), "release_dir_version": value}})
        calls.append({"fn": "success_step", "context": {"args": args("update", release_dir="d"),
                                                        "installed_version": value,
                                                        "release_dir_version": "2.11.0"}})
    run("installed-values", calls)

    calls = [{"fn": fn, "context": context} for fn in ("success_step", "doctor_step", "unmanaged_status_step")
             for context in contexts()]
    run("other-steps", calls)

    tokens = [[], ["x"], ["--release-dir", "d"], ["--release-dir=a=b", "--release-version=1"], ["--release-dirx"],
              ["--pinned-only", "--manager-root"], ["-release-dir"], ["=--release-dir"],
              ["--release-cache", "--release-source", "--release-cache=", "--release-dir", "--release-version"]]
    calls = [{"fn": "global", "unrecognized": t, "command": c} for t in tokens
             for c in (None, "", "releases", "package", "update", "x y")]
    calls.append({"fn": "command_step"})
    calls += [{"fn": "page", "name": n, "anchor": a} for n in ("update.md", "") for a in (None, "", "x")]
    calls += [{"fn": "coverage_step", "title": t} for t in (
        "a release carries no compatibility data", "a release's compatibility data could not be read",
        "the releases in the range could not be enumerated", "", "it's", 'a "b"\n')]
    run("usage-and-pages", calls)

    for label, detail in (("directory", "a directory is in the way"), ("file", "it is a file, not a directory"),
                          ("neither", "it is a file, not a directory ")):
        calls = [{"fn": "not_a_directory", "details": d} for d in ([detail], ["x", detail], [detail, "x"])]
        run(f"not-a-directory-{label}", calls)
    run("not-a-directory-empty", [{"fn": "not_a_directory", "details": d} for d in ([], [""], ["x", "y"])])


def report_data_steps():
    """The report's three data steps: with one file of the context, all of them, and none."""
    def report(label, **facts):
        inputs = facts.pop("inputs", m7.move("2.12.0"))
        case(f"data-step-{label}", "report_wrappers.report", "compatibility.report",
             [m7.given(inputs, target="/nowhere/a b", holds_data=True, **facts)])

    report("one", missing_templates=[STATE, MILESTONE], problems=[f"{STATE} cannot be read"])
    report("all", missing_templates=[STATE, MILESTONE],
           inputs=m7.move("2.12.0", refusal={"kind": "drift", "message": "drift"}))
    report("none", items=[m7.item("Bad Id", "PLANNING", declarations=None)], missing_templates=[STATE])
    report("collision", missing_templates=[STATE, MILESTONE],
           inputs=m7.move("2.12.0", refusal={"kind": "collision", "message": "in the way"}))


# -------------------------------------------------------------- coverage

def block(**more):
    return {"schema_version": 1} | more


FULL = block(downgrade_boundary={"posture": "p", "signals": [
    {"name": "n", "label": "l", "detect": {"kind": "state-key", "key": "k"}}]},
    new_work_only=["one"], gate_default_change="g", conformance={"suites": {}, "portability_exceptions": []})
RELEASES = {"2.13.0": FULL, "2.14.0": block(), "2.15.0": None, "2.16.0": block(new_work_only=[]),
            "3.0.0": FULL}


def package(version, folder="source"):
    return ["package", folder, version, RELEASES.get(version, FULL)]


def target(version, manager=FULL, folder="t"):
    manifest = {"workflow_version": version, "upstream": {}}
    if manager is not None:
        manifest["manager"] = manager
    return ["json", f"{folder}/manifest.json", manifest]


BASE = [["json", "pins.json", {"schema_version": 1, "repository": "parity/synthetic", "releases": {}}]]


def releases(*versions, folder="source"):
    return [package(v, folder) for v in versions]


def gather(installed="2.12.0", at="t", source="source", discover=True, **more):
    return {"installed": installed, "target": at, "source": source, "cache": "cache", "pins": "pins.json",
            "discover": discover} | more


def coverage(label, world, *calls, defect=None):
    case(f"coverage-{label}", "advice_wrappers.gather", "coverage.gather", list(calls), world=BASE + world,
         defect=defect)


def sources():
    every = releases(*RELEASES)
    targets = [target("3.0.0"), target("2.14.0", folder="u"), target("2.12.0", folder="old"),
               target("2.13.0", folder="v"), target("2.3.1", folder="w")]
    pairs = [gather(), gather("2.3.1", "t"), gather("2.13.0", "u"), gather("2.14.0", "u"), gather("2.16.0", "u"),
             gather("3.0.0", "old"), gather("2.15.0", "w"), gather("2.3.1", "old"), gather("2.12.0", "old"),
             gather("2.13.0", "v"), gather("4.0.0", "v")]
    coverage("directory", every + targets, *pairs)
    coverage("pinned-only", every + targets, *[p | {"discover": False} for p in pairs])
    coverage("no-source-pinned-only", targets, gather(source=None, discover=False), gather("2.13.0", "v", source=None,
                                                                                          discover=False))
    coverage("cached", every + targets + [["cache", "2.13.0", "source"], ["cache", "2.15.0", "source"],
                                          ["rm", "source/2.13.0"], ["rm", "source/2.15.0"]],
             gather(), gather("2.15.0", "u"), gather(discover=False), gather("2.13.0", "u"))
    coverage("cached-other-source", targets + releases("2.13.0", folder="other") + [["cache", "2.13.0", "other"]]
             + releases("2.14.0"), gather(), gather(source="other"), gather(discover=False))
    coverage("cached-damaged", every + targets + [["cache", "2.13.0", "source"], ["cache", "2.14.0", "source"],
                                                  ["cache", "2.15.0", "source"],
                                                  ["write", "cache/2.13.0/tree/manifest.json", "{}"],
                                                  ["rm", "cache/2.14.0/complete"],
                                                  ["rm", "source/2.13.0"], ["rm", "source/2.14.0"],
                                                  ["write", "cache/2.15.0/SHA256SUMS", "x"]], gather())
    coverage("no-source-folder", targets, gather(), gather(source="none"),
             gather(source="t/manifest.json"))
    coverage("source-without-releases", targets + [["mkdir", "source/2.13.0"], ["write", "source/junk", "x"],
                                                   ["write", "source/2.14.0/SHA256SUMS", "x"]], gather())


def damaged_releases():
    def sums(version, manifest, asset=None):
        data = manifest.encode("utf-8")
        name = f"workflow-{version}"
        digest = hashlib.sha256(data if asset is None else asset).hexdigest()
        return [["write", f"source/{version}/{name}.manifest.json", manifest],
                ["write", f"source/{version}/{name}.tar.gz", "not read"],
                ["write", f"source/{version}/SHA256SUMS",
                 f"{'0' * 64}  {name}.tar.gz\n{digest}  {name}.manifest.json\n"]]

    def manifest(version, **more):
        return json.dumps({"workflow_version": version} | more)

    shapes = {
        "2.13.0": "{", "2.13.1": "[]", "2.13.2": "{}", "2.13.3": manifest("9.9.9"), "2.13.4": manifest("2.13.4"),
        "2.13.5": manifest("2.13.5", manager=None), "2.13.6": manifest("2.13.6", manager={"schema_version": 2}),
        "2.13.7": manifest("2.13.7", manager={"schema_version": 1, "new_work_only": "x"}),
        "2.13.8": manifest("2.13.8", manager=block(downgrade_boundary={"posture": "p", "signals": [
            {"name": "n", "label": "l", "detect": {"kind": "later"}}]})),
        "2.13.9": '{"workflow_version": "2.13.9", "n": ' + "9" * 4301 + "}", "2.13.10": "\ufeff{}",
    }
    world = [step for version, text in shapes.items() for step in sums(version, text)]
    world += sums("2.14.0", manifest("2.14.0"), asset=b"other")
    world += releases("2.15.0", "2.16.0", "2.17.0") + [
        ["write", "source/2.15.0/SHA256SUMS", "nonsense\n"],
        ["rm", "source/2.16.0/workflow-2.16.0.manifest.json"], ["mkdir", "source/2.16.0/workflow-2.16.0.manifest.json"],
        ["chmod", "source/2.17.0/SHA256SUMS", "000"], target("3.0.0")]
    coverage("damaged-manifests", world, gather())
    coverage("target-block", [target("2.13.0", {"schema_version": 3}), target("2.14.0", None, folder="u"),
                              target("2.15.0", "x", folder="v")], gather(at="t"), gather(at="u"), gather(at="v"))
    coverage("deadline", releases("2.13.0", "2.14.0") + [target("3.0.0")], gather(seconds=0))


def outside_the_domain():
    """Manifests that Python reads and the port refuses: the report is not made."""
    for label, more, defect in (("surrogate", '"x": "\\ud800"', "DIV-LONE-SURROGATE"),
                                ("deep", '"x": ' + "[" * 1001 + "]" * 1001, "DIV-NESTING")):
        data = '{"workflow_version": "2.13.0", ' + more + "}"
        digest = hashlib.sha256(data.encode()).hexdigest()
        folder, name = "source/2.13.0", "workflow-2.13.0"
        world = [["write", f"{folder}/{name}.manifest.json", data], ["write", f"{folder}/{name}.tar.gz", "not read"],
                 ["write", f"{folder}/SHA256SUMS", f"{'0' * 64}  {name}.tar.gz\n{digest}  {name}.manifest.json\n"],
                 target("3.0.0")]
        coverage(f"manifest-{label}", world, gather(), defect=defect)


def odd_ends():
    world = releases("2.13.0", "2.14.0")
    odd = {"two": 2, "null": None, "empty": "", "words": "next", "padded": "02.13.0", "digits": "\u0662.13",
           "short": "2.13", "v": "v3.0.0", "long": "9" * 4301 + ".0.0"}
    world += [target(value, folder=name) for name, value in odd.items()]
    world += [target("3.0.0"), ["json", "bad/manifest.json", {"upstream": {}}]]
    coverage("odd-targets", world, *[gather(at=name) for name in odd], gather(at="none"), gather(at="bad"))
    installed = [None, "", "x", "2.13", "2.14.0", "02.14.0", "\u0662.14.0", "9" * 4301]
    coverage("odd-installed", world, *[gather(value) for value in installed])
    coverage("padded-both", world, gather("2.13.0", "padded"), gather("02.13.0", "padded"))
    # Two spellings of one version: Python orders them as its set happens to.
    coverage("version-tie", releases("2.13.0") + [target("2.13.00", folder="t")], gather(),
             defect="DIV-M8-VERSION-TIES")


def web():
    github = "https://api.github.com/repos/parity/synthetic/releases?per_page=100"
    default = "https://github.com/RodrigoFAbreu/workflow/releases/download/v{version}/"

    def release(version, **changes):
        names = ("SHA256SUMS", f"workflow-{version}.tar.gz", f"workflow-{version}.manifest.json")
        return {"tag_name": f"v{version}", "immutable": True, "assets": [{"name": n} for n in names]} | changes

    def served(version, template=default, manager=block()):
        data = json.dumps({"workflow_version": version, "manager": manager})
        name = f"workflow-{version}"
        digest = hashlib.sha256(data.encode()).hexdigest()
        base = template.replace("{version}", version)
        return {f"{base}{name}.manifest.json": data,
                f"{base}SHA256SUMS": f"{'0' * 64}  {name}.tar.gz\n{digest}  {name}.manifest.json\n"}

    listing = [release("2.13.0"), release("2.14.0", immutable=False), release("2.15.0", assets=[]),
               release("2.16.0"), release("2.11.0", immutable=False), release("3.1.0", assets=[]),
               release("2.13.0", assets=[])]
    answers = served("2.13.0") | {github: json.dumps(listing)}
    world = [target("3.0.0"), target("2.12.0", folder="old")]
    coverage("listing", world, gather(source=default, web=answers), gather("3.0.0", "old", source=default, web=answers),
             gather("3.0.0", source=default, web=answers), gather(source=default, discover=False, web=answers))
    truncated = [release(f"1.0.{n}") for n in range(99)] + [release("2.13.0")]
    coverage("listing-truncated", world, gather(source=default, web=answers | {github: json.dumps(truncated)}))
    for label, answer in (("unavailable", None), ("discovery", {"discovery": "offline"}),
                          ("expired", {"expired": "too slow"}), ("malformed", "{"), ("object", "{}")):
        found = {} if answer is None else {github: answer}
        coverage(f"listing-{label}", world, gather(source=default, web=found))
    template = "https://example.invalid/{version}/"
    coverage("template", world, gather(source=template, web=served("3.0.0", template)),
             gather("2.13.0", source=template, web=served("2.13.0", template)))


def pinned():
    pin = {"archive": "workflow-2.13.0.tar.gz", "sha256": "0" * 64, "manifest_sha256": "1" * 64}
    pins = {"schema_version": 1, "repository": "parity/synthetic",
            "releases": {"2.13.0": pin, "2.14.0": pin | {"archive": "workflow-2.14.0.tar.gz"}}}
    world = [["json", "more.json", pins], target("3.0.0")] + releases("2.13.0")
    coverage("pins", world, gather(pins="more.json"), gather(pins="more.json", discover=False),
             gather(pins="more.json", source="none"))


def generate():
    if not FOUND:
        for group in (errors, quoting, pages, report_data_steps, sources, damaged_releases, outside_the_domain,
                      odd_ends, web, pinned):
            group()
    return {name: json.dumps(spec, indent=1) + "\n" for name, spec in FOUND.items()}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    options = parser.parse_args()
    wanted = generate()
    stale = [p.parent.name for p in CASES.glob("m8-*/case.json") if p.parent.name not in wanted]
    for name, text in wanted.items():
        path = CASES / name / "case.json"
        if not path.is_file() or path.read_text(encoding="utf-8") != text:
            stale.append(name)
            if not options.check:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text, encoding="utf-8")
    if options.check and stale:
        print(f"stale: {' '.join(sorted(stale))}; run tools/gen_m8_cases.py", file=sys.stderr)
        return 1
    print(f"{len(wanted)} m8 cases")
    return 0


if __name__ == "__main__":
    sys.exit(main())
