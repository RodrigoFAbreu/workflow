#!/usr/bin/env python3
"""Write the m9a-* cases: `--version`, `releases`, `status`, `verify`, `doctor` and the parser.

    gen_m9a_cases.py           write every case.json
    gen_m9a_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record`. Each case is a command line
run through `fixtures/run_case.py`.
"""
import argparse
import json
import sys
from pathlib import Path

COMPONENT = Path(__file__).resolve().parent.parent
CASES = COMPONENT / "cases"
ORACLE = "{ORACLE}"
MANAGER = "{RUST_TARGET}/workflow-manager"
PYTHON = ["{PYTHON}", "-s", "-S", "-B", "{COMPONENT}/adapters/manager_cli.py"]
PINS = "{COMPONENT}/fixtures/pins.json"
NO_PINS = "{COMPONENT}/fixtures/m9a_no_pins.json"
#: The version of the published Manager, which the Python side reports.
VERSION = "1.23.3"
FOUND = {}
#: Where a case's output holds the temporary directory it ran in, as its recording showed.
TEMPORARY = json.loads(Path(__file__).with_name("m9a_temporary.json").read_text("utf-8"))
WHERES = {"record": "file:target/.workflow-manager/installation.json:$.source.from",
          "out": "stdout:re:/cwd", "err": "stderr:re:/cwd",
          # `verify` checks no destination: a cache named inside the repository is written.
          "cache-in-target": "file:target/cache/90.1.0/SOURCE:$.from"}

#: An installed repository whose release is cached.
INSTALLED = ["--cache", "90.1.0", "--target", "installed-90.1.0"]
UPDATED = ["--cache", "90.2.0", "--target", "updated-90.2.0"]
BOTH = ["--source", "90.1.0", "--source", "90.2.0"]
RECORD = "file:target/.workflow-manager/installation.json:$.source.from"


def step(*parts):
    return ["--step", json.dumps(list(parts))]


def case(label, command, setup=(), pins=None, env=None, checkout=None, rust=None, defect=None):
    """`pins` runs both sides with that pin file, the Rust one with the Manager's version too."""
    name = f"m9a-{label}"
    assert name not in FOUND, name
    python, ours = list(PYTHON), [MANAGER]
    if pins:
        python += ["--pins", pins]
        ours = [MANAGER + "-parity-cli", "--pins", pins, "--manager-version", VERSION]
    if checkout:
        python += ["--checkout", checkout]
    start = ["{PYTHON}", "{COMPONENT}/fixtures/run_case.py", *setup, "--"]
    spec = {"id": name, "kind": "cli",
            "argv": {"python": [*start, *python, ORACLE, *command], "rust": [*start, *(rust or ours), *command]},
            "cwd_tree": True}
    if env:
        spec["env"] = env
    if defect:
        spec["defect"] = defect
    uses = [{"name": "tmp-paths", "where": WHERES[tag]}
            for tag, names in TEMPORARY.items() if name in names]
    if uses:
        spec["normalize"] = uses
    FOUND[name] = spec


# ------------------------------------------------------------------- the parser

COMMANDS = ["releases", "package", "doctor", "status", "verify", "uninstall", "adopt-retention-policy",
            "retention-cleanup", "bootstrap", "update"]


def parser_cases():
    helps = {"top": [], **{c: [c] for c in COMMANDS}, "package-build": ["package", "build"],
             "package-verify": ["package", "verify"]}
    for label, command in helps.items():
        for columns in ("40", "80", "200"):
            case(f"help-{label}-{columns}", [*command, "--help"], setup=["--env", f"COLUMNS={columns}"])
    usage = {
        "nothing": [], "empty-word": [""], "unknown-command": ["stat"], "command-case": ["Status", "target"],
        "no-target-bootstrap": ["bootstrap"],
        "no-target-status": ["status"], "no-target-verify": ["verify"], "no-target-doctor": ["doctor"],
        "extra-word": ["status", "target", "more"], "extra-empty": ["verify", "target", ""],
        "global-after-release-version": ["status", "target", "--release-version", "90.1.0"],
        "global-after-release-source": ["verify", "target", "--release-source=source"],
        "global-after-release-cache": ["releases", "--release-cache", "cache"],
        "global-after-pinned-only": ["doctor", "target", "--pinned-only"],
        "global-after-two": ["status", "target", "--pinned-only", "--release-cache", "c"],
        "global-after-release-dir": ["status", "target", "--release-dir", "release"],
        "global-after-before-command": ["--release-cache", "status", "status", "x", "--pinned-only"],
        "unknown-option": ["status", "target", "--bogus"], "unknown-global": ["--bogus", "status", "target"],
        "option-without-value": ["--release-version"], "option-eats-command": ["--release-version", "status"],
        "flag-with-value": ["status", "target", "--retention=1"], "json-on-status": ["status", "target", "--json"],
        "json-without-retention": ["doctor", "target", "--json"],
        "json-without-retention-abbreviated": ["doctor", "--js", "target"],
        "bad-profile": ["bootstrap", "target", "--profile", "everything"],
        "package-nothing": ["package"], "package-unknown": ["package", "unpack"],
        "package-build-no-out": ["package", "build", "release"], "package-build-nothing": ["package", "build"],
        "ambiguous": ["--release", "x", "releases"], "option-before-help": ["--pinned-only", "--bogus", "--help"],
        "nonutf8-command": ["b:\\xff"], "nonutf8-extra": ["status", "target", "b:t\\xff"],
        "version-after-error": ["--release-version", "--version"],
    }
    for label, command in usage.items():
        case(f"usage-{label}", command)
    case("usage-narrow", ["status"], setup=["--env", "COLUMNS=30"])
    case("parse-abbreviations", ["--pin", "--release-c", "cache", "--release-so", "source", "releases"], pins=PINS,
         setup=BOTH)
    case("parse-equals", ["--release-version=90.1.0", "--release-cache=cache", "status", "target"], setup=INSTALLED)
    case("parse-double-dash", ["status", "--", "target"], setup=INSTALLED)
    case("parse-double-dash-option", ["status", "--", "--retention"])
    case("parse-dash-target", ["verify", "-"])
    case("parse-empty-target", ["status", ""])
    case("parse-repeated-option", ["--release-version", "x", "--release-version", "90.1.0", "verify", "target"],
         setup=INSTALLED)


# ------------------------------------------------------------------- --version

def version_cases():
    case("version", ["--version"], pins=PINS)
    case("version-before-a-command", ["--version", "bogus"], pins=PINS)
    # A binary has no checkout of its own: Python's answers from Git are not given.
    for kind in ("tagged", "dirty"):
        case(f"version-checkout-{kind}", ["--version"], setup=step("checkout", "checkout", kind),
             checkout="checkout", rust=[MANAGER], defect="DIV-VERSION-CHECKOUT")
    case("version-no-checkout", ["--version"], setup=step("mkdir", "checkout"), checkout="checkout", rust=[MANAGER])


# ------------------------------------------------------------------- releases

def releases_cases():
    case("releases-cached-and-not", ["releases"], setup=["--cache", "90.1.0", *BOTH], pins=PINS)
    case("releases-pinned-only", ["--pinned-only", "releases"], setup=BOTH, pins=PINS)
    case("releases-discovered", ["releases"], setup=BOTH, pins=NO_PINS)
    case("releases-discovered-cached", ["releases"], setup=["--cache", "90.1.0", *BOTH], pins=NO_PINS)
    case("releases-none", ["releases"], setup=step("mkdir", "source"), pins=NO_PINS)
    case("releases-source-missing", ["releases"], pins=NO_PINS)
    case("releases-source-damaged", ["releases"], pins=NO_PINS,
         setup=[*BOTH, *step("write", "source/90.2.0/SHA256SUMS", "not sums\n")])
    case("releases-manager-root", ["--manager-root", "root", "releases"], pins=PINS,
         setup=["--unpack", "90.1.0", *step("mkdir", "root/distribution/workflow"),
                *step("move", "release", "root/distribution/workflow/90.3.0")])
    case("releases-manager-root-missing", ["--manager-root", "nowhere", "releases"], pins=NO_PINS,
         setup=step("mkdir", "source"))
    case("releases-release-dir", ["--release-dir", "release", "releases"], pins=NO_PINS, setup=BOTH)
    case("releases-pinned-only-variable", ["releases"], setup=BOTH, pins=NO_PINS,
         env={"WORKFLOW_MANAGER_PINNED_ONLY": "yes"})


# ------------------------------------------------------------------- status and verify

#: What the installation record holds instead of a release name.
RECORDS = {"null": None, "number": 90, "boolean": True, "word": "latest", "empty": "", "list": ["90.1.0"]}


def targets():
    """label: (setup, the target's name)."""
    installed = lambda *extra: [*INSTALLED, *extra]
    record = "target/.workflow-manager/installation.json"
    found = {
        "intact": (installed(), "target"),
        "updated": (UPDATED, "target"),
        "removed": (installed("--remove", "scripts/parity-tool.sh"), "target"),
        "edited": (installed(*step("append", "target/scripts/parity_state.py", "# mine\n")), "target"),
        "mode": (installed(*step("chmod", "target/scripts/parity-tool.sh", "644")), "target"),
        "file-link": (installed(*step("move", "target/scripts/parity_state.py", "outside"),
                                *step("link", "target/scripts/parity_state.py", "../../outside")), "target"),
        "state-missing": (installed("--remove", "docs/ai-workflow/WORKFLOW_STATE.json"), "target"),
        "claude-edited": (installed(*step("write", "target/CLAUDE.md", "# only mine\n")), "target"),
        "no-git": (installed("--no-git"), "target"),
        "unmanaged": (["--target", "plain"], "target"),
        "unmanaged-no-git": (["--target", "plain", "--no-git"], "target"),
        "not-a-directory": (step("write", "target", "a file\n"), "target"),
        "absent": ([], "target"),
        "link": (installed(*step("link", "other", "target")), "other"),
        "quoted": (installed(*step("link", "my 'own' target", "target")), "my 'own' target"),
        "nonutf8": (installed(*step("link", "b:t\\xff", "target")), "b:t\\xff"),
        "record-broken": (installed(*step("write", record, "{ not json\n")), "target"),
        "record-not-object": (installed(*step("write", record, "[]\n")), "target"),
        "record-without-fields": (installed(*step("write", record, '{"schema_version": 1}\n')), "target"),
        "record-newer": (installed(*step("record", {"schema_version": 99})), "target"),
        "record-older": (installed(*step("record", {"schema_version": 0})), "target"),
        "record-folder": (installed(*step("remove", record), *step("mkdir", record)), "target"),
        "record-unreadable": (installed(*step("chmod", record, "000")), "target"),
        "record-unpublished": (installed(*step("record", {"workflow_version": "99.0.0"})), "target"),
    }
    for label, value in RECORDS.items():
        found[f"record-{label}"] = (installed(*step("record", {"workflow_version": value})), "target")
    return found


def report_cases():
    for command in ("status", "verify"):
        for label, (setup, target) in targets().items():
            case(f"{command}-{label}", [command, target], setup=setup)


# ------------------------------------------------------------------- doctor

#: An installed repository with both releases cached and listed.
CHOICE = ["--cache", "90.1.0", "--cache", "90.2.0", *BOTH, "--target", "installed-90.1.0"]
NEWER = step("release", "91.1.0", {"needs": "9.0.0"})


def doctor(label, setup, options=(), target="target", pins=PINS, env=None, before=()):
    case(f"doctor-{label}", [*before, "doctor", target, *options], setup=setup, pins=pins, env=env)


def doctor_cases():
    both = ["--source", "90.1.0", "--source", "90.2.0"]
    updated = ["--cache", "90.1.0", "--cache", "90.2.0", *both, "--target", "updated-90.2.0"]
    doctor("intact", CHOICE)
    doctor("latest", updated)
    doctor("edited", [*CHOICE, *step("append", "target/scripts/parity_state.py", "# mine\n")])
    doctor("collision", [*CHOICE, *step("write", "target/.claude/commands/parity-review.md", "mine\n")])
    doctor("state-missing", [*CHOICE, "--remove", "docs/ai-workflow/WORKFLOW_STATE.json"])
    doctor("state-damaged", [*CHOICE, *step("write", "target/docs/ai-workflow/WORKFLOW_STATE.json", "{")])
    doctor("no-git", [*CHOICE, "--no-git"])
    doctor("quoted", [*CHOICE, *step("link", "my 'own' target", "target")], target="my 'own' target")
    doctor("nonutf8", [*CHOICE, *step("link", "b:t\\xff", "target")], target="b:t\\xff")
    doctor("downgrade", updated, before=["--release-version", "90.1.0"])
    doctor("explicit-same", CHOICE, before=["--release-version", "90.1.0"])
    doctor("explicit-pinned-only", CHOICE, before=["--pinned-only", "--release-version", "90.1.0"])
    doctor("explicit-unpublished", CHOICE, before=["--release-version", "99.0.0"])
    doctor("explicit-word", CHOICE, before=["--release-version", "latest"])
    doctor("release-dir", [*CHOICE, "--unpack", "90.2.0"], before=["--release-dir", "release"])
    doctor("release-dir-missing", CHOICE, before=["--release-dir", "release"])
    installation = "target/.workflow-manager/installation.json"
    for label, version in (("seven", 7), ("true", True), ("zero", 0), ("null", None), ("empty", ""), ("list", ["9"]),
                           ("word", "x")):
        odd = [*CHOICE, "--unpack", "90.2.0", *step("manifest", "release/manifest.json", {"workflow_version": version})]
        doctor(f"release-version-{label}", odd, before=["--release-dir", "release"])
        doctor(f"release-version-{label}-unread-record", before=["--release-dir", "release"],
               setup=[*odd, *step("manifest", installation, {"workflow_version": None})])
    doctor("manager-root", CHOICE, before=["--manager-root", "nowhere"])
    doctor("unmanaged", ["--target", "plain"])
    doctor("absent", [])
    for label in ("null", "number", "boolean", "word"):
        doctor(f"record-{label}", [*CHOICE, *step("record", {"workflow_version": RECORDS[label]})])
    doctor("record-broken", [*CHOICE, *step("write", "target/.workflow-manager/installation.json", "{")])
    doctor("record-unpublished", [*CHOICE, *step("record", {"workflow_version": "89.0.0"})])
    doctor("cache-inside", ["--target", "installed-90.1.0", *both], before=["--release-cache", "target/cache"])
    doctor("cache-inside-git", ["--target", "installed-90.1.0", *both], before=["--release-cache", "target/.git/c"])
    cold = [*both, "--target", "installed-90.1.0", "--discard", "cache"]
    doctor("cache-empty", cold)
    doctor("source-missing", ["--target", "installed-90.1.0"])
    doctor("offline-cached", INSTALLED)
    doctor("archive-missing", [*cold, *step("remove", "source/90.2.0/workflow-90.2.0.tar.gz")])
    doctor("archive-damaged", [*cold, *step("write", "source/90.2.0/workflow-90.2.0.tar.gz", "not it")])
    doctor("cache-damaged", [*CHOICE, *step("write", "cache/90.2.0/workflow-90.2.0.tar.gz", "not it"),
                             "--discard", "cache"])
    newer = [*CHOICE, *NEWER, "--discard", "source", "--discard", "cache"]
    doctor("needs-newer-skipped", newer)
    doctor("needs-newer-named", newer, before=["--release-version", "91.1.0"])
    doctor("needs-newer-explicit-older", newer, before=["--release-version", "90.2.0"])
    only = ["--target", "updated-90.2.0", *NEWER, "--discard", "source", "--discard", "cache"]
    doctor("floor-needs-newer", only, pins=NO_PINS)
    doctor("floor-none", ["--source", "90.1.0", "--target", "updated-90.2.0", "--discard", "cache"], pins=NO_PINS)
    doctor("floor-pinned-only", updated, before=["--pinned-only"], pins=NO_PINS)
    doctor("floor-offline", ["--target", "updated-90.2.0"], pins=NO_PINS)
    doctor("floor-archive", [*both, "--target", "updated-90.2.0", "--discard", "cache",
                             *step("remove", "source/90.2.0/workflow-90.2.0.tar.gz")])
    # The record names a release above every one offered: the ones below it are cut.
    above = lambda *setup: [*setup, "--target", "installed-90.1.0", *step("record", {"workflow_version": "92.0.0"})]
    cached = ["--cache", "90.1.0", "--cache", "90.2.0"]
    doctor("below-floor-pinned-only", above(*cached, *both), before=["--pinned-only"])
    doctor("below-floor-offline", above(*cached))
    doctor("below-floor-source", above(*cached, *both))
    for command in ("status", "verify"):
        case(f"{command}-needs-newer", ["--release-version", "91.1.0", command, "target"],
             setup=[*INSTALLED, *NEWER, "--discard", "source", "--discard", "cache"], pins=PINS)
        case(f"{command}-release-dir", ["--release-dir", "release", command, "target"],
             setup=["--unpack", "90.1.0", "--target", "installed-90.1.0"])
        case(f"{command}-release-dir-other", ["--release-dir", "release", command, "target"],
             setup=["--unpack", "90.2.0", "--target", "installed-90.1.0"])
        case(f"{command}-release-dir-not-one", ["--release-dir", "nowhere", command, "target"],
             setup=["--target", "installed-90.1.0"])
        case(f"{command}-version-other", ["--release-version", "90.2.0", command, "target"], setup=CHOICE)
        case(f"{command}-version-empty", ["--release-version", "", command, "target"], setup=INSTALLED)
        case(f"{command}-version-word", ["--release-version", "latest", command, "target"], setup=INSTALLED)
        case(f"{command}-unmanaged-named", ["--release-version", "90.1.0", command, "target"],
             setup=["--cache", "90.1.0", "--target", "plain"])
        case(f"{command}-cache-inside", ["--release-cache", "target/cache", command, "target"],
             setup=["--source", "90.1.0", "--target", "installed-90.1.0"])
        case(f"{command}-manager-root", ["--manager-root", "nowhere", command, "target"], setup=INSTALLED)
        case(f"{command}-source-missing", [command, "target"], setup=["--target", "installed-90.1.0"])
        case(f"{command}-source-empty", [command, "target"],
             setup=["--target", "installed-90.1.0", *step("mkdir", "source")])
        case(f"{command}-archive-damaged", [command, "target"],
             setup=["--source", "90.1.0", "--target", "installed-90.1.0", "--discard", "cache",
                    *step("write", "source/90.1.0/workflow-90.1.0.tar.gz", "not it")])
        case(f"{command}-cache-damaged", [command, "target"],
             setup=[*INSTALLED, *step("write", "cache/90.1.0/workflow-90.1.0.tar.gz", "not it"), "--discard", "cache"])
        case(f"{command}-cache-filled", [command, "target"],
             setup=["--source", "90.1.0", "--target", "installed-90.1.0", "--discard", "cache"])
        case(f"{command}-pinned-only-unpinned", ["--pinned-only", command, "target"], setup=INSTALLED)


# ------------------------------------------------------------------- retention

OWN = "91.0.0"
GENERATED = "2026-10-27T00:00:00Z"


def entry(item, last="2026-01-01T00:00:00Z"):
    return {"work_item_id": item, "review_folder": {"present": True, "tracked_files": 0, "bytes": 7},
            "archive": {"present": False, "readable": True}, "last_transition": last}


def report(**changes):
    finished = [entry(name) for name in ("a", "b", "c", "d", "e")]
    totals = {"finished": len(finished), "finished_folder_bytes": 35, "archives": 0, "prunable": 0}
    return {"schema_version": 1, "kind": "retention-report", "complete": True, "read_errors": [], "repository": "o/r",
            "archive_dir": "/a", "ttl_days": 30, "keep_recent": 3, "finished": finished, "kept_recent": [],
            "not_finished": [], "totals": totals, "removing": [], "generated_at": GENERATED} | changes


SCRIPT = "target/scripts/workflow_retention.py"
#: A script of the repository's own: it must never be started.
PLANTED = "open(__file__ + '.ran', 'w').close()\nraise SystemExit('the repository ran')\n"


def installed_own(*extra, found=None, policy=None):
    setup = ["--target", "plain", *step("release", OWN), *step("install", ORACLE, OWN),
             *step("write", "target/report.json", json.dumps(report() if found is None else found))]
    if policy:
        setup += step("policy", ORACLE, *policy)
    return [*setup, *extra, "--discard", "source", "--discard", "cache"]


NOTIFY = ("notify", {"finished_items": 2})
CHANGES = {
    "good": [],
    "script-changed": step("write", SCRIPT, PLANTED),
    "script-missing": step("remove", SCRIPT),
    "script-link": [*step("move", SCRIPT, "outside.py"), *step("link", SCRIPT, "../../outside.py")],
    "folder-link": [*step("move", "target/scripts", "outside"), *step("link", "target/scripts", "../outside")],
    "forge-changed": step("append", "target/scripts/workflow_forge.py", "# mine\n"),
    "planted-module": step("write", "target/scripts/json.py", PLANTED),
}


def retention_cases():
    for label, change in CHANGES.items():
        case(f"retention-status-{label}", ["status", "target", "--retention"], setup=installed_own(*change))
        case(f"retention-verify-{label}", ["verify", "target"], setup=installed_own(*change, policy=NOTIFY))
        case(f"retention-doctor-{label}", ["doctor", "target", "--retention"],
             setup=installed_own(*change, policy=NOTIFY), pins=NO_PINS)
        case(f"retention-json-{label}", ["doctor", "target", "--retention", "--json"],
             setup=installed_own(*change, policy=NOTIFY))
    policies = {"both": ("both", {"finished_items": 2, "finished_max_age_days": 30}),
                "within": ("notify", {"finished_items": 99}), "cleanup": ("cleanup", {"finished_items": 2}),
                "off": ("off", {"finished_items": 2}), "none": None}
    for label, policy in policies.items():
        case(f"retention-verify-policy-{label}", ["verify", "target"], setup=installed_own(policy=policy))
        case(f"retention-doctor-policy-{label}", ["doctor", "target"], setup=installed_own(policy=policy),
             pins=NO_PINS)
        case(f"retention-doctor-section-{label}", ["doctor", "target", "--retention"],
             setup=installed_own(policy=policy), pins=NO_PINS)
        case(f"retention-json-policy-{label}", ["doctor", "target", "--retention", "--json"],
             setup=installed_own(policy=policy))
    # Without the option and without a policy no script is started, whatever it holds.
    for command in ("status", "doctor"):
        for label in ("good", "script-changed", "script-missing"):
            case(f"retention-{command}-plain-{label}", [command, "target"], setup=installed_own(*CHANGES[label]),
                 pins=NO_PINS if command == "doctor" else None)
    # Only an adopted policy starts the script.
    file, record = (f"target/.workflow-manager/retention-{name}.json" for name in ("policy", "adoption"))
    states = {"not-adopted": step("remove", record), "invalid": step("write", file, "{"),
              "record-invalid": step("write", record, "{}"), "file-missing": step("remove", file),
              "changed": step("write", file, json.dumps({"schema_version": 1, "mode": "both", "thresholds": {"finished_items": 2}}))}
    for label, change in states.items():
        case(f"retention-verify-policy-{label}", ["verify", "target"], setup=installed_own(*change, policy=NOTIFY))
        case(f"retention-doctor-policy-{label}", ["doctor", "target"], setup=installed_own(*change, policy=NOTIFY), pins=NO_PINS)
    young = report(finished=[entry("young", "2026-10-26T00:00:00Z"), entry("old")], totals={
        "finished": 2, "finished_folder_bytes": 14, "archives": 0, "prunable": 0})
    case("retention-verify-one-old-item", ["verify", "target"],
         setup=installed_own(found=young, policy=("notify", {"finished_max_age_days": 30})))
    case("retention-status-script-fails", ["status", "target", "--retention"],
         setup=installed_own(*step("remove", "target/report.json")))
    case("retention-status-report-not-json", ["status", "target", "--retention"],
         setup=installed_own(*step("write", "target/report.json", "nope")))
    unadopted = step("write", "target/.workflow-manager/retention-policy.json", "{}")
    case("retention-status-policy-invalid", ["status", "target", "--retention"], setup=installed_own(*unadopted))
    case("retention-status-policy-adopted", ["status", "target", "--retention"], setup=installed_own(policy=NOTIFY))
    unattended = {"cleanup": True, "prune": True, "keep_recent": 5, "ttl_days": 30, "prune_max_per_run": 3}
    case("retention-status-policy-unattended", ["status", "target", "--retention"],
         setup=installed_own(policy=("both", {"finished_items": 2}, unattended)))
    for label, found in (("incomplete", report(complete=False, read_errors=[{"path": "p", "error": "denied"}])),
                         ("wrong-kind", report(kind="other")), ("not-object", [1])):
        case(f"retention-verify-report-{label}", ["verify", "target"],
             setup=installed_own(found=found, policy=NOTIFY))
        case(f"retention-json-report-{label}", ["doctor", "target", "--retention", "--json"],
             setup=installed_own(found=found, policy=NOTIFY))
    # The installed release cannot be resolved: nothing is started.
    gone = installed_own(*step("remove", "source/91.0.0"), *CHANGES["good"], policy=NOTIFY)
    case("retention-doctor-unresolvable", ["--release-version", "90.1.0", "doctor", "target", "--retention"],
         setup=["--source", "90.1.0", *gone], pins=NO_PINS)
    case("retention-json-unresolvable", ["doctor", "target", "--retention", "--json"], setup=gone)
    # No release is named: only a release directory gets as far as the script check.
    unnamed = installed_own(*step("unpack", OWN, "release"), *step("record", {"workflow_version": None}),
                            "--discard", "release", policy=NOTIFY)
    case("retention-verify-no-release", ["--release-dir", "release", "verify", "target"], setup=unnamed)
    case("retention-json-no-release", ["doctor", "target", "--retention", "--json"], setup=unnamed)
    case("retention-status-no-release", ["--release-dir", "release", "status", "target", "--retention"],
         setup=unnamed)
    case("retention-doctor-no-release", ["--release-dir", "release", "doctor", "target", "--retention"],
         setup=unnamed, pins=NO_PINS)
    named = installed_own(*step("unpack", OWN, "release"), *step("remove", "source/91.0.0"), "--discard", "release",
                          policy=NOTIFY)
    case("retention-verify-release-dir", ["--release-dir", "release", "verify", "target"], setup=named)
    case("retention-status-release-dir", ["--release-dir", "release", "status", "target", "--retention"], setup=named)
    case("retention-doctor-release-dir", ["--release-dir", "release", "doctor", "target", "--retention"], setup=named,
         pins=NO_PINS)
    case("retention-status-unmanaged", ["status", "target", "--retention"], setup=["--target", "plain"])
    case("retention-json-unmanaged", ["doctor", "target", "--retention", "--json"], setup=["--target", "plain"])
    for option, value in (("--release-version", "90.1.0"), ("--release-dir", "release"), ("--manager-root", "x")):
        case(f"retention-json-refuses-{option[2:]}", [option, value, "doctor", "target", "--retention", "--json"],
             setup=["--target", "installed-90.1.0"])
    # That refusal comes before the target is looked at.
    named = ["--release-version", "not-one", "doctor", "target", "--retention", "--json"]
    case("retention-json-refuses-release-version-unmanaged", named, setup=["--target", "plain"])
    case("retention-json-refuses-release-version-record-broken", named,
         setup=[*INSTALLED, *step("write", "target/.workflow-manager/installation.json", "{")])
    case("retention-json-record-word", ["doctor", "target", "--retention", "--json"],
         setup=[*INSTALLED, *step("record", {"workflow_version": "not-a-version"})])
    case("retention-json-record-broken", ["doctor", "target", "--retention", "--json"],
         setup=[*INSTALLED, *step("write", "target/.workflow-manager/installation.json", "{")])
    case("retention-json-cache-inside", ["--release-cache", "target/c", "doctor", "target", "--retention", "--json"],
         setup=["--target", "installed-90.1.0"])


# ------------------------------------------------------------------- refusals and streams


def stream_cases():
    plain = ["--target", "plain"]
    for label, name in (("nonutf8", "b:t\\xff"), ("quoted", "it's \"here\""), ("nonutf8-quoted", "b:it's \\xff")):
        linked = [*plain, *step("link", name, "target")]
        for command in (["status"], ["verify"], ["doctor"]):
            case(f"{command[0]}-unmanaged-{label}", [*command, name], setup=linked)
        case(f"json-unmanaged-{label}", ["doctor", name, "--retention", "--json"], setup=linked)
    odd = step("link", "b:no\\xff", "home")  # an empty folder that exists
    case("releases-nonutf8-source", ["--release-source", "b:no\\xff", "releases"], pins=NO_PINS, setup=odd,
         defect="DIV-SOURCE-NOT-UTF-8")
    case("releases-nonutf8-source-variable", ["releases"], pins=NO_PINS, defect="DIV-SOURCE-NOT-UTF-8",
         setup=[*odd, "--env", "b:WORKFLOW_MANAGER_RELEASE_SOURCE=no\\xff"])
    for command in (["--version"], ["status", "--help"], ["releases"]):
        label = command[0].strip("-")
        case(f"full-stdout-{label}", command, setup=["--full-stdout"], pins=PINS)
    for command in ("status", "verify"):
        case(f"full-stdout-{command}-target", [command, "target"], setup=[*INSTALLED, "--full-stdout"], pins=PINS)
    # A line for stderr that cannot be written stops a command, and the exit status tells it.
    damaged = [*BOTH, *step("write", "source/90.2.0/SHA256SUMS", "not sums\n")]
    case("full-stderr-releases", ["releases"], pins=NO_PINS, setup=[*damaged, "--full-stderr"])
    case("full-stderr-usage", ["status"], setup=["--full-stderr"])
    case("full-stderr-unmanaged", ["verify", "target"], setup=[*plain, "--full-stderr"])
    case("full-stderr-nothing-lost", ["status", "target"], setup=[*plain, "--full-stderr"])
    for command in (["status", "target"], ["releases"]):
        case(f"full-stderr-{command[0]}-manager-root", ["--manager-root", "nowhere", *command],
             setup=[*plain, "--full-stderr"], pins=PINS)
    # A stderr that is closed from the start.
    for label, command, setup in (("notice", ["--manager-root", "nowhere", "verify", "target"], INSTALLED),
                                  ("unmanaged", ["verify", "target"], plain), ("usage", ["status"], [])):
        case(f"closed-stderr-{label}", command, setup=[*setup, "--without-stderr"], pins=PINS,
             defect="DIV-CLOSED-STDERR")
    case("status-record-source-text", ["status", "target"], pins=PINS,
         setup=[*INSTALLED, *step("record", {"source": "a text"})])
    for label, source in (("null", None), ("empty", {})):
        case(f"status-record-source-{label}", ["status", "target"], pins=PINS,
             setup=[*INSTALLED, *step("record", {"source": source})])
    difference_cases()


def difference_cases():
    """Cases of the register's entries about names, streams and URLs."""
    # A strict UTF-8 locale: Python cannot print a name that is not UTF-8, after it has done the work.
    strict = ["--scrub", "--strict-locale"]
    linked = [*INSTALLED, *step("link", "b:t\\xff", "target"), *strict]
    case("path-bytes-status", ["status", "b:t\\xff"], setup=[*linked, "--listed", "target"], pins=PINS, defect="DIV-PATH-BYTE-TEXT")
    case("path-bytes-update", ["--release-version", "90.2.0", "update", "b:t\\xff"], pins=PINS,
         setup=["--cache", "90.2.0", *linked, "--listed", "target"], defect="DIV-PATH-BYTE-TEXT")
    # More than the 128 KiB that Python holds back for stdout.
    long = [*CHOICE, *step("items", 10, 20000), "--listed", "target", "--scrub"]
    for label, command, stream in (("doctor-full", "doctor", "--full-stdout"),
                                   ("doctor-closed", "doctor", "--closed-stdout"),
                                   ("status-full", "status", "--full-stdout")):
        case(f"long-stdout-{label}", [command, "target"], setup=[*long, stream], pins=PINS,
             defect="DIV-OUTPUT-UNBUFFERED")
    case("closed-stdout-help", ["status", "--help"], setup=["--env", "COLUMNS=80", "--without-stdout"],
         defect="DIV-CLOSED-STDERR")
    latin = [*INSTALLED, *step("link", "caf\u00e9", "target"), "--env", "PYTHONIOENCODING=latin-1", "--scrub",
             "--listed", "target"]
    for command in ("status", "verify"):
        case(f"io-encoding-{command}", [command, "caf\u00e9"], setup=latin, pins=PINS, defect="DIV-IO-ENCODING")
    # A relative release source in a working folder whose name is not UTF-8.
    moved = ["--source", "90.1.0", *step("mkdir", "b:w\\xff"), *step("move", "source", "b:w\\xff/src"),
             "--discard", "b:w\\xff", "--scrub", "--inside", "b:w\\xff"]
    case("relative-source-nonutf8-folder", ["--release-source", "src", "releases"], setup=moved, pins=NO_PINS,
         defect="DIV-SOURCE-NOT-UTF-8")
    case("relative-source-variable-nonutf8-folder", ["releases"], pins=NO_PINS,
         setup=[*moved, "--env", "WORKFLOW_MANAGER_RELEASE_SOURCE=src"], defect="DIV-SOURCE-NOT-UTF-8")
    # A port above 65535: 65537 is port 1 to Python, where nothing listens.
    case("source-url-port", ["--release-version", "90.1.0", "--release-source", "http://127.0.0.1:65537/{version}",
                             "status", "target"], setup=["--target", "plain"], pins=PINS, defect="DIV-URL-PORT")


# ------------------------------------------------------------------- main

def generate():
    parser_cases()
    version_cases()
    releases_cases()
    report_cases()
    doctor_cases()
    retention_cases()
    stream_cases()
    return {name: json.dumps(spec, indent=2) + "\n" for name, spec in FOUND.items()}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    options = parser.parse_args()
    wanted = generate()
    stale = [p.parent.name for p in CASES.glob("m9a-*/case.json") if p.parent.name not in wanted]
    for name, text in wanted.items():
        path = CASES / name / "case.json"
        if not path.is_file() or path.read_text(encoding="utf-8") != text:
            stale.append(name)
            if not options.check:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text, encoding="utf-8")
    if options.check and stale:
        print(f"stale: {' '.join(sorted(stale))}; run tools/gen_m9a_cases.py", file=sys.stderr)
        return 1
    print(f"{len(wanted)} m9a cases")
    return 0


if __name__ == "__main__":
    sys.exit(main())
