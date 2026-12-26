#!/usr/bin/env python3
"""Write the m10b-* cases: the printed retention report and the retention alert, as text and as JSON.

    gen_m10b_cases.py           write every case.json
    gen_m10b_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record`. The worlds are those of
`fixtures/m5_world.py`; the releases of the m10b-release-* cases are made from the 90.1.0 one and ship a small
retention script.
"""
import argparse
import hashlib
import json
import sys
from pathlib import Path

COMPONENT = Path(__file__).resolve().parent.parent
CASES = COMPONENT / "cases"
SHIM = "{RUST_TARGET}/workflow-manager-parity-shim"
FOUND = {}
MAX = 2 ** 63 - 1
MIB = 2 ** 20


def case(label, op, args, world=None):
    name = f"m10b-{label}"
    assert name not in FOUND, name
    python = f"retention_alert_wrappers.{op}"
    spec = {"id": name, "kind": "function",
            "function": {"python": python, "rust_op": f"retention_alert.{op}", "rust_shim": [SHIM]}, "args": args}
    if world is not None:
        spec["function"]["rust_shim"] = ["{PYTHON}", "{COMPONENT}/fixtures/m5_world.py", SHIM]
        spec["kwargs"] = {"world": world}
    FOUND[name] = spec


# ------------------------------------------------------------------- reports

GENERATED = "2026-10-27T00:00:00Z"


def entry(item="a", present=True, tracked=0, archived=False, readable=True, last="2026-01-01T00:00:00Z"):
    found = {"work_item_id": item, "review_folder": {"present": present, "tracked_files": tracked, "bytes": 7},
             "archive": {"present": archived, "readable": readable}}
    return found if last is None else found | {"last_transition": last}


def report(*finished, totals=None, **changes):
    sums = {"finished": len(finished), "finished_folder_bytes": 0, "archives": 0, "prunable": 0} | (totals or {})
    return {"schema_version": 1, "kind": "retention-report", "complete": True, "read_errors": [],
            "repository": "o/r", "archive_dir": "/a", "ttl_days": 30, "keep_recent": 3, "finished": list(finished),
            "kept_recent": [], "not_finished": [], "totals": sums, "removing": [], "generated_at": GENERATED} | changes


def without(found, *keys):
    return {key: value for key, value in found.items() if key not in keys}


def failed(*codes, item="f"):
    return [{"work_item_id": f"{item}{n}", "reason": f"query_failed:{code}"} for n, code in enumerate(codes)]


#: What a name can hold: spaces and quotes, wide and combining characters, direction marks, controls and every
#: kind of line end.
NAMES = ["plain", "two words", "it's", 'say "x"', "$(x);|&*?", "-rf", "", "é", "e\u0301", "漢字", "Ｗ", "😀",
         "a\u200fb", "\u202eabc", "a\nb", "a\n", "a\rb", "a\r\nb", "a\x0bb", "a\x0cb", "a\x1cb", "a\x1db",
         "a\x1eb", "a\x85b", "a\u2028b", "a\u2029b", "a\tb", "a\x00b", "a\x1b[31mb", "a\x7fb", "a\\b", "x" * 70,
         "%+,-./:=@_"]
VERSIONS = [None, "", "x", 2, "2.20.0", "2.20.99", "2.21.0", "2.21.1", "2.21.9", "2.22.0", "2.23.9", "2.24.0",
            "2.24.1", "3.0.0", "1.99.99", "02.022.000", "2.24.0\n", "2.24.0\n\n", "2.24", "2.24.0.0",
            "٢.٢٤.٠", "2.100.0", "10.0.0", "2.24." + "0" * 30,
            "v2.22.0", "2.22", "latest", "2.30.1"]
LONG_VERSION = "1." + "1" * 4301 + ".1"

# ------------------------------------------------------------------- what is printed

ARCHIVE_ME = entry("arch")
REMOVE_ME = entry("rem", archived=True)
RESUME_ME = entry("res", present=False, archived=True)
TRACKED = entry("trk", tracked=2)
UNREADABLE = entry("bad", archived=True, readable=False)
GONE = entry("gone", present=False, archived=True)


def views(label, calls):
    case(f"views-{label}", "views", [calls])


def both_steps():
    lists = [[], [ARCHIVE_ME], [REMOVE_ME], [RESUME_ME], [TRACKED], [UNREADABLE], [GONE], [TRACKED, TRACKED],
             [TRACKED, entry("t2", tracked=1), entry("t3", tracked=1, present=False)],
             [REMOVE_ME, ARCHIVE_ME], [RESUME_ME, REMOVE_ME], [RESUME_ME, TRACKED],
             [entry("u", readable=False)], [entry("g", present=False)], [entry("a", tracked=1, archived=True)],
             [ARCHIVE_ME, entry("second")], [entry("twice", tracked=1), entry("twice")],
             [entry("res", present=False)], [entry("res", present=False, archived=True, readable=False)],
             [entry("res", present=False, archived=True, tracked=1)]]
    calls = [{"report": report(*found, removing=removing), "version": "2.24.0"}
             for found in lists for removing in ([], ["rem"], ["res"], ["rem", "res", "arch"])]
    calls += [{"report": without(report(*found), "removing"), "version": "2.24.0"} for found in lists[:6]]
    views("next-step", calls)
    views("next-step-by-release", [{"report": report(found, removing=["res"]), "version": version}
                                   for found in (ARCHIVE_ME, REMOVE_ME, RESUME_ME, TRACKED)
                                   for version in VERSIONS])
    views("release-too-long", [{"report": report(*found, totals={"prunable": prunable}), "version": LONG_VERSION}
                               for found, prunable in (([], 0), ([], 1), ([ARCHIVE_ME], 0), ([TRACKED], 0))]
          + [{"report": report(ARCHIVE_ME, complete=False), "version": LONG_VERSION}])


def sections():
    errors = [{"path": f"/p/{n}", "error": "denied"} for n in range(8)]
    calls = []
    for complete in (True, False):
        for count in (0, 1, 5, 6, 8):
            calls.append({"report": report(complete=complete, read_errors=errors[:count])})
            calls.append({"report": report(complete=complete, not_finished=failed(*["gh_missing"] * count))})
    calls.append({"report": report(complete=False, read_errors=errors[:2], not_finished=failed("a:b", ""))})
    calls.append({"report": report(not_finished=[{"work_item_id": "n", "reason": "no_pull_request"}])})
    for kept in (0, 1, 3):
        recent = [{"work_item_id": f"k{n}"} for n in range(kept)]
        calls.append({"report": report(kept_recent=recent)})
        calls.append({"report": report(ARCHIVE_ME, kept_recent=recent)})
    for count in (0, 1, 2):
        calls.append({"report": report(totals={"archives": count, "prunable": count})})
    calls.append({"report": report(ARCHIVE_ME, REMOVE_ME, UNREADABLE, UNREADABLE, GONE)})
    calls.append({"report": report(ttl_days=0, totals={"finished_folder_bytes": MAX, "archives": MAX,
                                                       "prunable": MAX}), "version": "2.24.0"})
    for removing in (["r"], ["r"] * 5, ["r"] * 6, ["b", "a"]):
        calls.append({"report": report(removing=removing)})
    calls.append({"report": without(report(), "removing")})
    for call in calls:
        call.setdefault("version", "2.24.0")
    views("section", calls)
    views("prune-line", [{"report": report(totals={"prunable": prunable}), "version": version}
                         for version in VERSIONS for prunable in (0, 2)])


def refusals():
    calls = [{"refusal": [name, name]} for name in NAMES]
    views("refusal", calls)


def names():
    in_report = []
    for name in NAMES:
        in_report += [
            {"report": report(repository=name, archive_dir=name)},
            {"report": report(complete=False, read_errors=[{"path": name, "error": name}],
                              not_finished=[{"work_item_id": name, "reason": f"query_failed:{name}"}])},
            {"report": report(entry(name), removing=[name])},
            {"report": report(entry(name, archived=True))},
        ]
    for call in in_report:
        call["version"] = "2.24.0"
    views("names-in-the-report", in_report)
    targets = ["t", "two words", "it's", "a\nb", "a\u2028b", "漢字", "e\u0301", "\u202ex", "b:n\xe9", "b:\xff'x",
               "a//b/./c/", "", "-x", "~"]
    views("names-of-the-target", [{"report": found, "version": version, "target": target}
                                  for target in targets
                                  for found, version in ((report(ARCHIVE_ME), "1.0.0"),
                                                         (report(REMOVE_ME, totals={"prunable": 1}), None))])
    case("helpers", "helpers", [
        [GENERATED, "2000-01-01T00:00:00Z", "1999-12-31T23:59:59Z", "0001-01-01T00:00:00Z", "0000-01-01T00:00:00Z",
         "9999-12-31T23:59:59Z", "2026-10-27T24:00:00Z", "2026-10-27T23:60:00Z", "2026-10-27T23:59:60Z",
         "2026-10-27T23:59:61Z", "2024-02-29T00:00:00Z", "2023-02-29T00:00:00Z", "2100-02-29T00:00:00Z",
         "2000-02-29T00:00:00Z", "2026-04-31T00:00:00Z", "2026-13-01T00:00:00Z", "2026-00-10T00:00:00Z",
         "2026-10-00T00:00:00Z", "2026-10-27T00:00:00Z\n", " 2026-10-27T00:00:00Z", "2026-10-27t00:00:00z",
         "2026-10-27T00:00:00+00:00", "2026-10-27T00:00:00", "2026-10-27T00:00:00.0Z", "2026-10-27",
         "٢٠٢٦-10-27T00:00:00Z", "2026-1-27T00:00:00Z", "", None, 5, True, [], {}],
        ["a", "0", "a-b_c", "a" * 64, "a" * 65, "", "-a", "_a", "A", "aB", "a b", "a\n", "a\nb", "é", "a.b", "١",
         "runtime", "archive", "runtimes", "archive-1", "漢"],
        ["t", "it's", "two words", "a\nb", "b:n\xe9", "", "a/b/"]])
    case("sizes", "sizes", [[0, 1, 2, 1023, 1024, 1025, 1075, 1076, 1280, 1792, 2304, 10 ** 6, MIB - 52, MIB - 51,
                             MIB - 1, MIB, MIB + 1, MIB * 5 // 4, MIB * 7 // 4, 2 ** 30 - 52429, 2 ** 30 - 52428,
                             2 ** 30 - 1, 2 ** 30, 2 ** 30 + 1, 2 ** 30 * 5 // 4, 2 ** 30 * 9 // 4, 10 ** 12,
                             2 ** 53 - 1, 2 ** 53 + 1, 2 ** 62 + 2 ** 27 + 1, 10 ** 18, MAX - 1, MAX]])
    case("constants", "constants", [])


# ------------------------------------------------------------------- evaluation

def policy(thresholds, mode="notify"):
    return {"schema_version": 1, "mode": mode, "thresholds": thresholds}


def state(thresholds, mode="notify", name="adopted"):
    return {"state": name, "mode": mode if name == "adopted" else "off", "policy": policy(thresholds, mode),
            "digest": "0123456789abcdef" * 4}


KEYS = ("finished_items", "finished_folder_mib", "finished_max_age_days", "archives", "prunable_archives")
ALL = {"finished_items": 2, "finished_folder_mib": 1, "finished_max_age_days": 30, "archives": 3,
       "prunable_archives": 2}
AT = [("2026-09-27T00:00:00Z", "exact"), ("2026-09-26T23:59:59Z", "over"), ("2026-09-27T00:00:01Z", "under")]


def measured(key, number):
    """A report whose measure of `key` is `number` (an item count for the age)."""
    if key == "finished_items":
        return report(*(entry(f"i{n}") for n in range(number)), entry("gone", present=False))
    if key == "finished_max_age_days":
        return report(*(entry(f"i{n}") for n in range(number)), entry("young", last=GENERATED))
    total = {"finished_folder_mib": "finished_folder_bytes", "prunable_archives": "prunable"}.get(key, key)
    return report(totals={total: number})


def around(key):
    limit = ALL[key]
    if key == "finished_folder_mib":
        return [0, MIB - 1, MIB, MIB + 1, 2 * MIB - 1, 2 * MIB, MAX]
    if key == "finished_max_age_days":
        return [0, 1, 2]
    return [limit - 1, limit, limit + 1]


def lower(found):
    return [found | {"complete": False},
            found | {"read_errors": [{"path": "/x", "error": "denied"}]},
            found | {"not_finished": failed("timeout")}]


def evaluate(label, calls):
    for call in calls:
        call.setdefault("version", "2.24.0")
    case(f"evaluate-{label}", "evaluate", [calls])


def thresholds():
    for key in KEYS:
        calls = []
        for number in around(key):
            found = measured(key, number)
            calls += [{"state": state({key: ALL[key]}), "report": each} for each in (found, *lower(found))]
        calls.append({"state": state({key: ALL[key]}), "report": None})
        evaluate(key.replace("_", "-"), calls)
    full = report(*(entry(f"i{n}") for n in range(3)),
                  totals={"finished_folder_bytes": 3 * MIB + 7, "archives": 4, "prunable": 2})
    reports = [full, report(), *lower(full), *lower(report()), None]
    pairs = [{a: ALL[a], b: ALL[b]} for n, a in enumerate(KEYS) for b in KEYS[n + 1:]]
    evaluate("together", [{"state": state(found, "both"), "report": each} for found in (ALL, *pairs)
                          for each in reports[:3]] + [{"state": state(ALL), "report": each} for each in reports])
    names = ("absent", "file-missing", "invalid", "not-adopted", "record-invalid", "changed", "adopted")
    evaluate("policy-states", [{"state": state(ALL, mode, name), "report": each}
                               for name in names for mode in ("off", "notify", "cleanup", "both")
                               for each in (full, None)])


def ages():
    calls = []
    for days in (1, 30, 3650):
        ours = [entry(item, last=last) for last, item in AT]
        calls.append({"state": state({"finished_max_age_days": days}), "report": report(*ours)})
    unusable = [None, "", "2026-10-01", "2026-10-01T00:00:00+00:00", "2026-13-01T00:00:00Z", 5, "0000-01-01T00:00:00Z",
                "2026-09-01T24:00:00Z", "2026-09-01T00:00:60Z", "2026-09-01T00:00:00Z\n", "2026-10-28T00:00:00Z"]
    bad = [entry(f"b{n}", last=last) for n, last in enumerate(unusable)]
    for extra in ([], [entry("old")]):
        found = report(*bad, *extra)
        calls += [{"state": state({"finished_max_age_days": 30}), "report": each} for each in (found, *lower(found))]
    for generated in (None, "x", 5, "0000-01-01T00:00:00Z", "2026-10-27T13:45:10Z"):
        found = report(entry("a"), entry("b", last="nonsense"))
        calls.append({"state": state({"finished_max_age_days": 30}), "report": found | {"generated_at": generated}})
    calls.append({"state": state({"finished_max_age_days": 30}), "report": without(report(entry()), "generated_at")})
    calls.append({"state": state({"finished_max_age_days": 30}), "report": report(entry(last=None))})
    newest = report(entry("a"), entry("b"), entry("c"), kept_recent=[{"work_item_id": "b"}, {"work_item_id": "z"}])
    calls.append({"state": state({"finished_max_age_days": 30}), "report": newest})
    calls.append({"state": state({"finished_max_age_days": 30}), "report": without(newest, "kept_recent")
                  | {"kept_recent": []}})
    evaluate("age", calls)
    calls = []

    moment = "2026-10-27T13:45:10Z"
    for days, before in ((10, "2026-10-17"), (30, "2026-09-27")):
        ours = [entry(item, last=f"{before}T13:45:{second}Z")
                for item, second in (("exact", 10), ("over", "09"), ("under", 11))]
        calls.append({"state": state({"finished_max_age_days": days}),
                      "report": report(*ours, generated_at=moment)})
    absent = [entry("gone", present=False), entry("gone-too", present=False, last=None), entry("here")]
    calls.append({"state": state({"finished_max_age_days": 30}), "report": report(*absent)})
    evaluate("age-moments", calls)
    calls = []

    young = GENERATED
    steps = [
        [entry("young", last=young), entry("old")],
        [entry("first"), entry("second")],
        [entry("z-archive"), entry("a-remove", archived=True)],
        [entry("can"), entry("tracked", tracked=1)],
        [entry("can"), entry("bad", archived=True, readable=False)],
        [entry("can"), entry("busy", archived=True)],
        [entry("tracked", tracked=1), entry("tracked2", tracked=1)],
        [entry("young", last=young), entry("tracked", tracked=1)],
        [entry("young", last=young)],
        [entry("can"), entry("Bad Id"), entry("runtime"), entry("archive"), entry("-x")],
        [entry("Bad Id")],
        [entry("can"), entry("twice", tracked=1), entry("twice", last=young)],
        [entry("twice", present=False, archived=True, last=young), entry("twice")],
        [entry("twice"), entry("twice", archived=True, last=young)],
        [entry("res", present=False, archived=True), entry("res", last="2026-01-01T00:00:00Z")],
    ]
    calls = [{"state": state({"finished_max_age_days": 30}), "report": report(*found, removing=removing),
              "version": version}
             for found in steps for removing in ([], ["busy", "res"])
             for version in ("2.24.0", "2.21.0", "2.20.0")]
    calls += [{"state": state(found), "report": report(entry("old"), entry("other", last=young))}
              for found in ({"finished_items": 1, "finished_max_age_days": 30},
                            {"finished_folder_mib": 1, "finished_max_age_days": 30})]
    evaluate("age-step", calls)


def next_steps():
    full = report(entry("arch"), entry("trk", tracked=1), totals={"finished_folder_bytes": 2 * MIB, "archives": 4})
    prunable = full | {"totals": full["totals"] | {"prunable": 2}}
    calls = [{"state": state(found), "report": each, "version": version}
             for found in ({"archives": 3}, {"prunable_archives": 1}, {"finished_items": 1, "archives": 3},
                           {"finished_items": 1, "finished_folder_mib": 1, "archives": 3, "prunable_archives": 1})
             for each in (full, prunable, full | {"complete": False}, prunable | {"complete": False})
             for version in ("2.24.0", "2.23.0", None)]
    calls += [{"state": state({"archives": 3}), "report": full, "target": target}
              for target in ("t", "it's here", "a\nb", "b:n\xe9")]
    calls += [{"state": state({"finished_items": 1}), "report": report(entry("a"), complete=complete),
               "version": LONG_VERSION} for complete in (True, False)]
    evaluate("steps", calls)
    calls = []
    for name in NAMES:
        found = report(entry(name), entry(name + "2", archived=True), totals={"prunable": 1})
        calls.append({"state": state({"finished_items": 1, "finished_max_age_days": 30, "prunable_archives": 1}),
                      "report": found})
    evaluate("names", calls)


# ------------------------------------------------------------------- the gate, both renderings

def digest(found):
    canonical = json.dumps(found, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
    return hashlib.sha256(canonical.encode("utf-8")).hexdigest()


def adopted(found, folder="t"):
    """The steps that write a policy and its adoption record."""
    name = digest(found)
    record = {"schema_version": 1, "sha256": name, "adopted_at": "2000-01-01T00:00:00Z",
              "confirmation": f"Adopt the retention policy {name[:12]}.", "policy": found}
    return [["json", f"{folder}/.workflow-manager/retention-policy.json", found],
            ["json", f"{folder}/.workflow-manager/retention-adoption.json", record]]


def alerts(label, world, calls):
    for call in calls:
        call.setdefault("version", "2.24.0")
    case(f"alerts-{label}", "alerts", [calls], [["mkdir", "t"], *world])


def gate():
    full = report(*(entry(f"i{n}") for n in range(3)), entry("gone", present=False, archived=True),
                  entry("aaa", present=False, archived=True), totals={"finished_folder_bytes": 3 * MIB + 7,
                                                                      "archives": 4, "prunable": 2},
                  removing=["z", "a"])
    quiet = report()
    clear = report(entry("a", last=GENERATED))
    outcomes = [{"report": full}, {"report": quiet}, {"report": clear}, *({"report": r} for r in lower(full)),
                *({"report": r} for r in lower(quiet)), {"report": without(full, "removing")},
                {"refusal": ["the script's output is not UTF-8 text", "run it"]},
                *({"raise": name} for name in ("KeyError", "OSError", "RuntimeError"))]
    states = ["ok", "modified", "unchecked", "no_release", {"raise": "PermissionError"}, {"raise": "ValueError"}]
    for mode in ("notify", "both"):
        calls = [{"outcome": outcome} for outcome in outcomes]
        calls += [{"outcome": outcomes[0], "script_state": flag} for flag in states]
        calls += [{"outcome": outcomes[0], "version": version} for version in (None, "2.20.0", LONG_VERSION)]
        calls += [{"outcome": {"report": quiet}, "version": LONG_VERSION}]
        alerts(mode, adopted(policy(ALL, mode)), calls)
    silent = [{"outcome": {"report": full}}, {"outcome": {"raise": "KeyError"}, "script_state": {"raise": "KeyError"}}]
    for mode in ("off", "cleanup"):
        alerts(f"mode-{mode}", adopted(policy(ALL, mode)), silent)
    alerts("no-policy", [], silent)
    good = adopted(policy(ALL))
    changed = [*good, ["json", "t/.workflow-manager/retention-policy.json", policy({"archives": 1})]]
    alerts("not-adopted", [good[0]], silent)
    alerts("changed", changed, silent)
    alerts("invalid", [["write", "t/.workflow-manager/retention-policy.json", "{"], good[1]], silent)
    alerts("record-without-a-file", [good[1]], silent)
    alerts("record-refused", [good[0], ["write", "t/.workflow-manager/retention-adoption.json", "[]"]], silent)
    one = [{"outcome": {"report": report(entry("a"), totals={"finished_folder_bytes": size})}}
           for size in (MIB - 1, MIB, 2 * MIB - 1, MAX)]
    alerts("folder-in-mib", adopted(policy({"finished_folder_mib": 1})), one)
    alerts("folder-in-mib-incomplete", adopted(policy({"finished_items": 1, "finished_folder_mib": 1})), [
        {"outcome": {"report": report(entry("a"), complete=done, totals={"finished_folder_bytes": size})}}
        for done in (True, False) for size in (MIB - 1, MIB)])
    alerts("age", adopted(policy({"finished_max_age_days": 30})),
           [{"outcome": {"report": found}} for found in (
               report(entry("a"), entry("b", last=None)), report(entry("a", last=None)),
               report(entry("a"), complete=False), report(entry("a", last=GENERATED), complete=False),
               without(report(entry("a")), "generated_at"), report(entry("a", tracked=1)))])
    named = [{"outcome": {"report": report(entry(name), entry(name + "r", archived=True, present=False),
                                           removing=[name], totals={"prunable": 1})}} for name in NAMES]
    named += [{"outcome": {"refusal": [name, name]}} for name in NAMES]
    named += [{"outcome": {"report": report(entry("a"), complete=False,
                                            read_errors=[{"path": name, "error": name}])}} for name in NAMES[:4]]
    alerts("names", adopted(policy({"finished_items": 1, "finished_max_age_days": 30, "prunable_archives": 1})), named)
    calls = [{"outcome": {"report": full}}, {"outcome": {"report": full}, "version": "1.0.0"},
             {"outcome": {"report": quiet | {"complete": False}}}, {"outcome": {"raise": "KeyError"}},
             *({"outcome": {"report": full}, "script_state": flag} for flag in ("modified", "no_release")),
             {"outcome": {"report": report(totals={"archives": 9})}},
             # Text that looks like the escape of a byte of the path.
             {"outcome": {"report": report(entry("\ufdd0e9 \\udce9 \\ufdd0e9"), totals={"prunable": 1})}},
             {"outcome": {"refusal": ["b:\\udce9", "workflow-manager \ufdd0e9"]}}]
    for label, target in (("quoted", "it's here"), ("wide", "漢字 e\u0301\u202e"), ("line-ends", "a\nb\u2028c\x85d"),
                          ("not-utf-8", "b:n\xe9 it's \xff"), ("not-utf-8-plain", "b:\x80")):
        chosen = adopted(policy(ALL, "both"), target)
        alerts(f"target-{label}", [["mkdir", target], *chosen], [call | {"target": target} for call in calls])
    link = [["mkdir", "b:d\xe9/real"], *adopted(policy(ALL), "b:d\xe9/real"),
            ["symlink", "b:d\xe9/real", "alias"], ["symlink", "t", "also"], *adopted(policy(ALL))]
    alerts("target-through-a-link", link, [call | {"target": target} for target in ("alias", "also", "t/.", "{W}/t")
                                           for call in calls[:3]])


# ------------------------------------------------------------------- with a release

SCRIPT = "scripts/workflow_retention.py"
FORGE = "scripts/workflow_forge.py"
#: Says which two files ran, and reports one item to archive.
RUNS = '''import json, os, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import workflow_forge
print(json.dumps({
    "schema_version": 1, "kind": "retention-report", "complete": True, "read_errors": [], "repository": __file__,
    "archive_dir": workflow_forge.__file__, "ttl_days": 30, "keep_recent": 3, "kept_recent": [], "not_finished": [],
    "finished": [{"work_item_id": workflow_forge.ITEM, "review_folder": {"present": True, "tracked_files": 0,
                  "bytes": 1}, "archive": {"present": False, "readable": True}}],
    "totals": {"finished": 1, "finished_folder_bytes": 1, "archives": 0, "prunable": 0}}))
'''
ITEM = 'ITEM = "one"\n'


def shipped(folder="r", script=RUNS, forge=ITEM, **changes):
    files = {SCRIPT: None if script is None else ["distribution", False, script],
             FORGE: None if forge is None else ["distribution", False, forge]}
    return ["release", folder, "90.3.0", {"like": "90.1.0", "files": files} | changes]


def release_case(label, calls, world=(), releases=(), install="r"):
    steps = [shipped(), *releases, ["target", "t", "plain"], *world]
    first = [] if install is None else [{"do": "bootstrap", "release": install}]
    case(f"release-{label}", "release_calls", [[*first, *calls]], steps)


def sh(script):
    return {"do": "sh", "script": script}


def used(**call):
    """Every way a command gets the script, from release `r` unless the call says else."""
    call = {"release": "r"} | call
    return [call | {"do": do} for do in ("script", "fetch")]


def with_a_release():
    alerting = adopted(policy({"finished_items": 1}))
    release_case("own-copy", [*used(), {"do": "states", "release": "r"}, {"do": "alert", "release": "r"},
                              *used(target="t/."), *used(target="{W}/t"), *used(installed="x"),
                              *used(installed=7), sh("ln -s t alias"), *used(target="alias")], alerting)
    release_case("no-script", [sh(f"rm t/{SCRIPT}"), *used(), {"do": "alert", "release": "r"}, *used(installed=None),
                               sh(f"mkdir t/{SCRIPT}"), *used()], alerting)
    for label, path in (("scripts", "scripts"), ("script", SCRIPT), ("module", FORGE)):
        link = sh(f"mv t/{path} kept && ln -s \"$PWD/kept\" t/{path}")
        release_case(f"link-{label}", [link, *used(), *used(installed=None), {"do": "alert", "release": "r"}],
                     alerting)
    release_case("link-to-nothing", [sh(f"rm t/{SCRIPT} && ln -s nowhere t/{SCRIPT}"), *used()])
    release_case("no-release", [*used(installed=None), {"do": "alert", "release": "r", "installed": None}], alerting)
    for label, path in (("script", SCRIPT), ("module", FORGE)):
        release_case(f"changed-{label}", [sh(f"echo '# changed' >> t/{path}"), *used(),
                                          {"do": "states", "release": "r"}, {"do": "alert", "release": "r"}],
                     alerting)
    release_case("missing-module", [sh(f"rm t/{FORGE}"), *used(), {"do": "states", "release": "r"}])
    release_case("module-is-a-folder", [sh(f"rm t/{FORGE} && mkdir t/{FORGE}"), *used(),
                                        {"do": "states", "release": "r"}, {"do": "alert", "release": "r"}], alerting)
    copied = [sh("mkdir t/scripts && cp r/payload/scripts/* t/scripts/")]
    release_case("unmanaged", [*copied, {"do": "states", "release": "r"}, *used(), {"do": "alert", "release": "r"}],
                 alerting, install=None)
    release_case("added-files-are-not-used", [sh("echo 'raise SystemExit(9)' > t/scripts/json.py"),
                                              sh("cp t/scripts/json.py t/scripts/workflow_extra.py"), *used()])
    others = [shipped("without", None, None), shipped("moduleless", forge=None),
              shipped("other", forge='ITEM = "two"\n')]
    release_case("another-release", [call for name in ("without", "moduleless", "other")
                                     for call in (*used(release=name), {"do": "states", "release": name},
                                                  {"do": "alert", "release": name})], alerting, releases=others)
    release_case("without-a-script", [*used(), {"do": "states", "release": "r2"}, sh(f"mkdir -p t/scripts"),
                                      sh(f"touch t/{SCRIPT}"), *used(), {"do": "states", "release": "r2"}],
                 releases=[shipped("r2", None, None)], install="r2")
    causes = [{"raise": name} for name in ("KeyError", "OSError", "RuntimeError", "ValueError")]
    broken = [["write", "text/manifest.json", "{"], ["write", "shape/manifest.json", "[]"],
              ["write", "bare/manifest.json", '{"workflow_version": "90.3.0", "upstream": {}}'], ["mkdir", "empty"]]
    release_case("cannot-be-read", [call for given in (*causes, "text", "shape", "bare", "empty", "none")
                                    for call in (*used(release=given), {"do": "alert", "release": given})],
                 [*alerting, *broken])
    record = ".workflow-manager/installation.json"
    for label, assignments in (("profile", [[["profile"], "other"]]),
                               ("entry", [[["managed", SCRIPT], "x"], [["managed", FORGE], 1]]),
                               ("managed", [[["managed"], {}]]), ("schema", [[["schema_version"], 2]])):
        script = ("import json\np = 't/" + record + "'\nd = json.load(open(p))\nfor k, v in " + repr(assignments)
                  + ":\n    at = d\n    for part in k[:-1]:\n        at = at[part]\n    at[k[-1]] = v\n"
                  + "json.dump(d, open(p, 'w'))\n")
        release_case(f"record-{label}", [{"do": "sh", "script": f"python3 - <<'END'\n{script}END"}, *used(),
                                         {"do": "states", "release": "r"}, {"do": "alert", "release": "r"}], alerting)
    release_case("record-unreadable", [sh(f"echo '{{' > t/{record}"), *used(), {"do": "states", "release": "r"},
                                       {"do": "alert", "release": "r"}, sh(f"rm t/{record}"), *used(),
                                       {"do": "states", "release": "r"}, {"do": "alert", "release": "r"}], alerting)
    release_case("linked-copy", [sh(f"mv r/payload/{SCRIPT} r/payload/real.py"),
                                 sh(f"ln -s ../real.py r/payload/{SCRIPT}"), *used()])
    for label, name in (("quoted", "it's here"), ("not-utf-8", "t\\377"), ("line-end", "a\\012b")):
        shown = {"quoted": "it's here", "not-utf-8": "b:t\xff", "line-end": "a\nb"}[label]
        move = sh(f"mv t \"$(printf \"{name}\")\"")
        release_case(f"target-{label}", [move, *used(target=shown), {"do": "alert", "release": "r", "target": shown},
                                         sh(f"echo x >> \"$(printf \"{name}\")\"/{SCRIPT}"), *used(target=shown),
                                         {"do": "alert", "release": "r", "target": shown}], alerting)
    printed = json.dumps({"schema_version": 1, "kind": "retention-report", "complete": True, "read_errors": [],
                          "repository": "a\u2028b", "archive_dir": "/a", "ttl_days": 30, "keep_recent": 3,
                          "finished": [], "kept_recent": [], "not_finished": [],
                          "totals": {"finished": 0, "finished_folder_bytes": 0, "archives": 0, "prunable": 0}})
    release_case("name-refused-by-the-check", [*used(release="named"), {"do": "alert", "release": "named"}],
                 alerting, releases=[shipped("named", f"print({printed!r})\n")], install="named")


def generate():
    if not FOUND:
        for group in (both_steps, sections, refusals, names, thresholds, ages, next_steps, gate, with_a_release):
            group()
    return {name: json.dumps(spec, indent=1) + "\n" for name, spec in FOUND.items()}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    options = parser.parse_args()
    wanted = generate()
    stale = [p.parent.name for p in CASES.glob("m10b-*/case.json") if p.parent.name not in wanted]
    for name, text in wanted.items():
        path = CASES / name / "case.json"
        if not path.is_file() or path.read_text(encoding="utf-8") != text:
            stale.append(name)
            if not options.check:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text, encoding="utf-8")
    if options.check and stale:
        print(f"stale: {' '.join(sorted(stale))}; run tools/gen_m10b_cases.py", file=sys.stderr)
        return 1
    print(f"{len(wanted)} m10b cases")
    return 0


if __name__ == "__main__":
    sys.exit(main())
