#!/usr/bin/env python3
"""Write the m13-* cases: the selection of a prune, its phase, the audit file and `retention-cleanup --unattended`.

    gen_m13_cases.py           write every case.json
    gen_m13_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record`. A function case has the world of
`fixtures/m13_world.py`; a command case runs through `fixtures/run_case.py`. In both the retention script is
`fixtures/m13_engine.py`, which logs each start and deletes only in the case's own folder; the `real` cases are as in m12.
"""
import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import gen_m12_cases as m12  # noqa: E402
from gen_m12_cases import MIB, NEW, OLD, entry, refused, report  # noqa: E402

COMPONENT = Path(__file__).resolve().parent.parent
CASES = COMPONENT / "cases"
FOUND = {}


def add(name, spec):
    assert name not in FOUND, name
    FOUND[name] = {"id": name} | spec


def function(label, op, args, world=None, defect=None):
    spec = {"kind": "function", "function": {
        "python": f"retention_prune_wrappers.{op}", "rust_op": f"retention_prune.{op}",
        "rust_shim": ["{PYTHON}", "{COMPONENT}/fixtures/m13_world.py", m12.SHIM]}, "args": args}
    if world is not None:
        spec["kwargs"] = {"world": world}
    if defect:
        spec["defect"] = defect
    add(f"m13-{label}", spec)


# ------------------------------------------------------------------- the selection

def archive(name, days=90, modified=OLD, **changes):
    return {"work_item_id": name, "name": f"{name}.tar.zst", "bytes": 5 * MIB, "modified": modified,
            "age_days": days, "item": "finished", "prunable": days > 30} | changes


def gone(item):
    return entry(item, size=0, archived=True, present=False)


def authority(prune=True, cap=5, ttl=30, cleanup=True, keep=3):
    return {"cleanup": cleanup, "prune": prune, "keep_recent": keep, "ttl_days": ttl, "prune_max_per_run": cap}


def aged_out(*items, **changes):
    """A report in which these archives, the oldest first, are of finished items whose folder is gone."""
    archives = [archive(item, modified=f"2026-01-{day:02}T00:00:00Z") for day, item in enumerate(items, 1)]
    found = report([gone(item) for item in items], archives=archives) | changes
    if isinstance(found["finished"], list):
        found["totals"] = found["totals"] | {"finished": len(found["finished"])}
    return found


def selection_cases():
    for name in ("tidy", "odd"):
        function(f"selections-many-{name}", "selections", [{"generate": name}])

    def selections(label, *reports, **limits):
        calls = [{"report": found, "unattended": authority(**limits), "digest": m12.DIGEST, "root": "/r"}
                 for found in reports]
        function(f"selections-{label}", "selections", [calls])

    def one(**changes):
        return aged_out("a", archives=[archive("a", **changes)])

    selections("around-the-ttl", *(one(days=days) for days in (29, 30, 31, 0, -1, 2 ** 63, 2 ** 64, 10 ** 30)))
    selections("odd-ages", *(one(days=31, age_days=days) for days in (
        True, None, "90", {"__float__": "90.0"}, {"__float__": "1e+300"}, [], {})))
    selections("not-by-the-flag", one(days=90, prunable=False), one(days=30, prunable=True))
    for cap in (1, 2, 3, 4):
        selections(f"cap-{cap}-of-3", aged_out("a", "b", "c"), cap=cap)
    selections("order", aged_out("b", "a", "c", archives=[
        archive("c", modified=NEW), archive("b"), archive("a"), archive("a", modified=NEW)]),
        aged_out("a", "b", "c", archives=[archive("a", modified="\U00010000"), archive("b", modified="\uffff"),
                                          archive("c", modified="")]))
    selections("classes", *(one(item=found) for found in ("open", "recent", "unknown", "Finished", None, ["finished"])))
    folders = ({}, {"present": True}, {"present": 0}, {"present": None}, None, [], "no")
    selections("folders", *(aged_out("a", finished=[gone("a") | {"review_folder": folder}]) for folder in folders),
               aged_out("a", finished=[]), aged_out("a", finished=[gone("b")]),
               aged_out("a", finished=[gone("a"), entry("a")]), aged_out("a", finished=[entry("a"), gone("a")]))
    removing = (["a"], ["b"], [["a"]], "a", "xay", "b", {"a": 1}, {"b": "a"}, 5, 0, True, False, None,
                {"__float__": "1.5"})
    selections("removing", *(aged_out("a", removing=found) for found in removing))
    selections("ids", *(aged_out(name) for name in ("Upper", "-lead", "a" * 64, "a" * 65, "runtime", "archive", "x\n",
                                                    "", "a.b", "é", "--apply", "0")))
    selections("odd-reports", {}, {"archives": None}, {"archives": 5}, {"archives": "ab"}, {"archives": {"a": 1}},
               aged_out("a", finished=5), aged_out("a", finished=None), aged_out("a", archives=[None, 1, "a", []]))


def document(ids=("a", "b"), mode="dry-run", removed=(), **changes):
    return {"schema_version": 1, "kind": "retention-prune", "mode": mode, "ttl_days": 30,
            "archives": [archive(item) for item in ids], "result": {"removed": list(removed), "bytes": 0}} | changes


#: Dry runs of `a` and `b` that do not say what was asked.
WRONG_DRY_RUNS = {
    "one-less": document(["a"]), "none": document([]), "one-more": document(["a", "b", "c"]),
    "another": document(["a", "c"]), "twice": document(["a", "a", "b"]), "twice-and-one-less": document(["a", "a"]),
    "another-class": document(archives=[archive("a"), archive("b", item="open")]),
    "another-ttl": document(ttl_days=31), "another-mode": document(mode="apply"),
    "another-kind": document(kind="retention-remove"), "something-removed": document(removed=["a"]),
    "no-id": document(archives=[archive("a"), {"item": "finished"}]),
}
#: Applies of `a` that do not say so.
WRONG_APPLIES = {
    "another": document(["a"], "apply", ["b"]), "two": document(["a"], "apply", ["a", "b"]),
    "none": document(["a"], "apply"), "a-dry-run": document(["a"]), "another-ttl": document(["a"], "apply", ["a"], ttl_days=31),
}


def difference_cases():
    values = (None, True, False, 0, 1, 30, {"__float__": "30.0"}, "30", "x", [], {}, [True], [1], [None], ["a"], ["a", "a"],
              [["a"]], {"a": 1}, {"__float__": "nan"}, "x" * 60, "\x1b[31m\n'\"")
    good = (document(), document(["b", "a"]), document(new=[1]))
    dry = [*good, *WRONG_DRY_RUNS.values(), *values]
    for key in ("kind", "mode", "ttl_days", "result", "archives"):
        dry += [document() | {key: value} for value in values]
        dry.append({name: value for name, value in document().items() if name != key})
    dry += [document(result={"removed": value}) for value in values] + [document(result={})]
    dry += [document(archives=[archive("a"), value]) for value in values]
    dry += [document(archives=[archive("a"), archive("b") | {key: value}]) for key in ("item", "work_item_id") for value in values]
    dry += [document(["z", "\uffff", "\U00010000", "B", "é", "a\nb"]), document(["b", "c", "d"]), document(["A", "B"])]
    function("differences-of-a-dry-run", "differences", [[{"document": found, "ids": ["a", "b"]} for found in dry]])
    function("differences-of-a-dry-run-of-many", "differences", [[
        {"document": document(found), "ids": ["z", "m", "b", "a", "0", "a_1"]}
        for found in ([], ["m"], ["a", "b", "m", "z", "0", "a_1"], ["q", "a", "p"])]])
    apply = [document(["a"], "apply", ["a"]), document([], "apply", ["a"]), *WRONG_APPLIES.values(), *values]
    for key in ("kind", "mode", "ttl_days", "result"):
        apply += [document(["a"], "apply", ["a"]) | {key: value} for value in values]
    apply += [document(["a"], "apply", result={"removed": value}) for value in values]
    function("differences-of-an-apply", "differences",
             [[{"document": found, "ids": ["a", "b"], "apply": "a"} for found in apply]])
    function("differences-by-the-ttl", "differences", [[
        {"document": document(ttl_days=ttl), "ids": ["a", "b"], "ttl": own} for own in (14, 3650)
        for ttl in (14, 3650, True, {"__float__": "14.0"}, 10 ** 30, -14)]])


# ------------------------------------------------------------------- the phase

POLICY = m12.ITEMS | {"unattended": authority()}
WATCHED = {"observer": {}, "audit_where": "/the/file"}


def phase_cases():
    def phases(label, *calls, defect=None, policy=POLICY, adopted="unattended"):
        """Each call is (archives, answers, more); the first may be a whole report."""
        world, given = [], []
        for number, (items, answers, more) in enumerate(calls):
            more = dict(more)
            found = items if isinstance(items, dict) else aged_out(*items)
            listed = found.get("archives")
            named = [a["work_item_id"] for a in listed] if isinstance(listed, list) else []
            options = {"archives": sorted(set(named)), "engine": {"report": found, "answers": answers}, "policy": policy,
                       "adopted": adopted}
            world.append(["repository", f"c{number:02}", options])
            given.append({"target": f"c{number:02}/t", "script": f"{{W}}/c{number:02}/engine.py",
                          "limits": more.pop("limits", authority())} | WATCHED | more)
        function(f"phase-{label}", "phases", [given], world, defect)

    two, three = ("a", "b"), ("a", "b", "c")
    phases("complete", (["a"], {}, {}), (two, {}, {}), (list("edcba"), {}, {}), (list("abcdefg"), {}, {}),
           (three, {}, {"limits": authority(cap=1)}), (two, {}, {"observer": None}))
    kept = aged_out("a", "b", finished=[gone("a"), entry("b")])
    phases("nothing-to-prune", ([], {}, {}), (aged_out("a", archives=[archive("a", 30)]), {}, {}),
           (aged_out("a", "b", "c", finished=[entry("a")], removing=["b"]), {}, {}), (kept, {}, {}),
           (report([]), {}, {}))
    phases("report", *((found, {}, {}) for found in (
        aged_out("a", complete=False), aged_out("a", read_errors=[{"path": "x", "error": "no"}]),
        aged_out("a", not_finished=[{"work_item_id": "q", "reason": "query_failed:timeout"}]), aged_out("a", kind="other"),
        aged_out("a", archives=5), aged_out("a", archives="ab"))),
        *((two, {"report": answer}, {}) for answer in (refused(), refused("new_9", "?"), {"exit": 1}, {"signal": 9},
                                                       {"stdout": "x"})))
    answers = (
        refused(), refused(step=None), refused(step=""), refused("brand_new_code_9", "never seen: at all"),
        refused(message="x" * 1000, step="y" * 1000), refused(message="a: b: c"), refused(message=""),
        refused(message="  a \t b  ", step="\t"), refused(message="\x1b[31mred\x00\x7f'\xc2\xa0\xe2\x80\xae\\"),
        refused(message="\xff\xc3", step="\xe2\x82"), refused(warning="note: more\n"),
        {"exit": 2, "stderr": "next step: first\nerror: one: two\nerror: three: four\nnext step: last\n"},
        refused() | {"exit": 1}, refused() | {"exit": 3}, {"exit": 2}, {"exit": 2, "stderr": "error: a-b: c\n"},
        {"exit": 1, "stderr": "\n\nlate\n"}, {"exit": 1, "stderr": "Traceback\n more\n"}, {"exit": 1, "stderr": "\xff\n"},
        {"exit": 77, "stderr": "\x1b]0;x\x07" * 200}, {"signal": 9}, refused() | {"stdout": json.dumps(document())})
    texts = ("", " ", "x", "[]", "null", "1", "NaN", "{", "{}", "{}{}", "\xff", "\xef\xbb\xbf{}", "[" * 100_000)
    for name, call, wrong in (("dry-run", "dry-run", WRONG_DRY_RUNS), ("apply", "apply a", WRONG_APPLIES),
                              ("second-apply", "apply b", {})):
        label = f"{name}-"
        phases(f"{label}refused", *((three if name == "second-apply" else two, {call: answer}, {}) for answer in answers))
        phases(f"{label}not-its-document", *((two, {call: {"stdout": text, "effect": False}}, {}) for text in texts))
        if wrong:
            phases(f"{label}says-otherwise", *((two, {call: {"stdout": json.dumps(found)}}, {}) for found in wrong.values()))
        phases(f"{label}too-long", (two, {call: {"before": [["sleep", 60]]}}, {"timeout": 1}))
        good = document() if name == "dry-run" else document(["a"], "apply", [call[-1]])
        lone = json.dumps(good)[:-1] + ', "x": "\\ud800"}'
        phases(f"{label}lone-surrogate", (two, {call: {"stdout": lone}}, {}), defect="DIV-LONE-SURROGATE")
        named = json.dumps(good | {"x": {"\udcff": ["/s\udce9/a.tar.zst", "/s\\udce9/a.tar.zst"]}})
        phases(f"{label}file-names", (two, {call: {"stdout": named}}, {}))
        phases(f"{label}spelt-oddly", *((two, {call: {"stdout": text}}, {}) for text in (
            json.dumps(good, indent=3) + "\r\n", json.dumps(good)[:-1] + ', "x": NaN, "y": -Infinity, "z": 1e999}',
            json.dumps(good)[:-1] + ', "result": {"removed": ["z"]}}', '{"kind": "x", ' + json.dumps(good)[1:],
            json.dumps(good).replace('"ttl_days": 30', '"ttl_days": 30.0'),
            json.dumps(good).replace('"ttl_days": 30', '"ttl_days": 3e1'))))

    # Never printed by the script: no id has such a byte.
    phases("file-name-as-an-id", (two, {"apply a": {"stdout": json.dumps(document(["a"], "apply", ["a\udce9"]))}}, {}),
           defect="DIV-LONE-SURROGATE")

    adoption, policy = "t/.workflow-manager/retention-adoption.json", "t/.workflow-manager/retention-policy.json"
    off = json.dumps(m12.ITEMS | {"unattended": authority(prune=False)})
    ways = {"removed": ["remove", policy], "unadopted": ["remove", adoption], "changed": ["write", policy, "{}"],
            "prune-off": ["write", policy, off], "linked": ["link", policy, "../../elsewhere"],
            "record-broken": ["write", adoption, "{"], "ordinary-record": ["write", adoption, json.dumps({"schema_version": 1})]}
    for label, call in (("before-the-dry-run", "report"), ("before-the-first-apply", "dry-run"),
                        ("between-applies", "apply a"), ("after-the-last", "apply b")):
        phases(f"policy-changes-{label}", *((two, {call: {"before": [way]}}, {}) for way in ways.values()))
    phases("policy-other-digest", (two, {}, {"digest": m12.DIGEST}), (two, {}, {"digest": ""}))
    phases("prune-not-allowed", (two, {}, {}), policy=m12.ITEMS | {"unattended": authority(prune=False)})
    phases("cleanup-not-allowed", (two, {}, {}), policy=m12.ITEMS | {"unattended": authority(cleanup=False)})
    phases("adopted-with-the-ordinary-sentence", (two, {}, {}), adopted="ordinary")
    phases("no-unattended-key", (two, {}, {}), policy=m12.ITEMS, adopted="ordinary")

    failing = [{"at": at, "cause": "no space", "step": "make room"} for at in range(1, 6)]
    phases("observer-fails", *((three, {}, {"observer": given}) for given in failing),
           (two, {}, {"observer": {"at": 1, "cause": "no space"}, "audit_where": ""}),
           (two, {}, {"observer": {"at": 1, "cause": "no space", "step": ""}}),
           (two, {}, {"observer": {"at": 2, "cause": "no space"}, "audit_where": ""}),
           (two, {}, {"observer": {"at": 3, "cause": "no space"}}))
    phases("observer-fails-at-a-stop", (two, {"report": refused()}, {"observer": failing[0]}),
           (aged_out("a", complete=False), {}, {"observer": failing[0]}), (two, {}, {"observer": failing[0], "digest": ""}),
           (two, {"dry-run": refused()}, {"observer": failing[1]}), (two, {"apply a": refused()}, {"observer": failing[1]}),
           (two, {"apply b": refused()}, {"observer": failing[2]}),
           (two, {"dry-run": {"before": [ways["prune-off"]]}}, {"observer": failing[1]}))
    phases("line-not-printed", *((three, {}, {"stops_at": at}) for at in (1, 2, 3)),
           *((two, {call: refused()}, {"stops_at": at}) for call, at in (("report", 1), ("dry-run", 1), ("apply b", 1),
                                                                         ("apply b", 2))),
           (two, {}, {"stops_at": 1, "observer": failing[1]}), (two, {}, {"stops_at": 2, "observer": failing[1]}))


# ------------------------------------------------------------------- where the audit file is

def place_cases():
    homes = {"home": "/h", "home-with-slashes": "//h//x/", "home-relative": "h/../x", "home-empty": "",
             "home-not-utf-8": "b:/h\xff"}
    for label, home in homes.items():
        function(f"places-{label}", "places", [], [["env", "HOME", home]])
    states = {"absolute": "/s/./x//y/", "relative": "s", "empty": "", "dot": "./s", "tilde": "~/s", "not-utf-8": "b:/\xe9/s",
              "two-slashes": "//s", "above": "/s/../x"}
    for label, state in states.items():
        function(f"places-state-{label}", "places", [], [["env", "HOME", "/h"], ["env", "XDG_STATE_HOME", state]])


# ------------------------------------------------------------------- the command

AUDIT = "user/.local/state/workflow-manager/retention-audit.jsonl"
STATE = "user/.local/state/workflow-manager"
STORE = "user/.local/share/workflow-archive"
ORDER = ["archive", "verify", "remove"]
JSON = ["target", "--unattended", "--json"]
TEXT = JSON[:2]
KEPT = ["--listed", "target"]


def command(label, arguments, setup, defect=None):
    """As in m12, under this slice's name."""
    m12.FOUND.clear()
    m12.command(label, arguments, setup, defect=defect)
    (spec,) = m12.FOUND.values()
    m12.FOUND.clear()
    add(f"m13-unattended-{label}", {key: value for key, value in spec.items() if key != "id"})


def both(label, setup, defect=None):
    command(label, TEXT, setup, defect)
    command(f"{label}-json", JSON, setup, defect)


def world(folders, archives=(), answers=None, unattended=None, thresholds=None, mode="cleanup", **more):
    """The release, the adopted policy, `folders` review folders to clean and `archives` that are old enough."""
    finished = m12.ordered(folders) if isinstance(folders, int) else folders
    found = report([*finished, *(gone(item) for item in archives)], archives=[
        archive(item, modified=f"2026-01-{day:02}T00:00:00Z") for day, item in enumerate(archives, 1)])
    setup = ["--target", "plain", "--env", "HOME={CWD}/user", *m12.step("mkdir", "user"), *m12.step("release", m12.OWN, {"engine": "prune"}),
             *m12.step("install", m12.ORACLE, m12.OWN),
             *m12.step("policy", m12.ORACLE, mode, thresholds or {"finished_items": 1}, unattended or authority())]
    for item in finished:
        setup += m12.write(f"target/docs/reviews/{item['work_item_id']}/notes.md", f"notes of {item['work_item_id']}\n")
    for item in archives:
        setup += m12.write(f"archives/{item}", f"the archive of {item}\n")
    engine = {"report": found | more.pop("report", {}), "answers": answers or {}} | more
    return [*setup, *m12.write("engine.json", engine), "--discard", "source", "--discard", "cache", *KEPT]


OLD_ONES = ["old-1", "old-2"]
#: Every call of a run with two folders and two archives, in order.
CALLS = ["report", *(f"{verb} item-{n}" for n in (1, 2) for verb in ORDER), "report again", "dry-run", "apply old-1",
         "apply old-2"]
WITHOUT = authority(prune=False)


def named(call):
    return call.replace(" ", "-")


def run_cases():
    for count in (1, 2, 5):
        both(f"run-{count}-without-prune", world(count, OLD_ONES, unattended=WITHOUT))
        both(f"run-{count}", world(count, OLD_ONES))
        both(f"prunes-{count}-with-nothing-to-clean",
             world(1, [f"old-{n}" for n in range(1, count + 1)], thresholds={"finished_items": 9}))
    tracked = [entry("trk", tracked=2), entry("a b")]
    both("run-five-of-seven", world(7, [f"old-{n}" for n in range(7)]))
    both("run-both-mode", world(1, OLD_ONES[:1], mode="both"))
    both("nothing-at-all", world(1, thresholds={"finished_items": 9}))
    both("nothing-to-do", world(1, OLD_ONES, thresholds={"finished_items": 9}, unattended=WITHOUT))
    both("nothing-to-do-without-a-threshold", world(1, unattended=WITHOUT, thresholds={"archives": 9}))
    both("nothing-eligible", world(tracked, OLD_ONES, unattended=WITHOUT))
    both("nothing-eligible-for-the-kept", world(7, unattended=authority(prune=False, keep=100)))
    both("nothing-eligible-by-age", world(tracked[:1], unattended=WITHOUT, thresholds={
        "finished_items": 1, "finished_folder_mib": 1, "finished_max_age_days": 30}))
    both("nothing-eligible-then-prune", world(tracked, OLD_ONES))
    both("nothing-to-prune", world(1))
    quiet = {"finished_items": 9}
    left = {"finished": [entry("item-1"), entry("kept", present=True), gone("moved")],
            "archives": [archive("kept"), archive("moved"), archive("Bad"), archive("young", 30)]}
    found = report(left["finished"], archives=left["archives"])
    both("skips-archives", [*world(1, ["kept", "moved", "young"], thresholds=quiet, report=found, again=report(
        left["finished"], archives=left["archives"], removing=["moved"]))])
    both("skips-one-and-prunes-one", world(1, ["kept", "moved"], thresholds=quiet, report=found, again=report(
        [entry("kept"), gone("moved")], archives=left["archives"])))
    both("cap-and-ttl", world(1, ["old-1", "old-2", "old-3"], unattended=authority(cap=2, ttl=89)))
    both("ttl-not-reached", world(1, OLD_ONES, unattended=authority(ttl=90)))
    command("run-twice", TEXT, [*world(2, OLD_ONES), "--then", json.dumps(["run", "retention-cleanup", *TEXT]),
                                "--then", json.dumps(["run", "retention-cleanup", *JSON])])
    command("run-whole-calls", TEXT, [json.dumps(["release", m12.OWN, {"engine": "prune", "whole_calls": True}]) if '"release"' in word
                                      else word for word in world(1, OLD_ONES)])
    # The policy allows the prune, but only the unattended run makes it.
    sentence = m12.right([("item-1", False), ("item-2", False)], policy=m12.ITEMS | {"unattended": authority()})
    command("confirmed-never-prunes", ["target", "--confirm", sentence], world(2, OLD_ONES))
    command("preview-never-prunes", ["target"], world(2, OLD_ONES))
    both("own-script-changed", world(1, OLD_ONES, {"remove item-1": {"before": [
        ["write", "target/scripts/workflow_retention.py", "x\n"]]}}))


def adopted(policy, unattended):
    """The file and the record of an adopted policy, as steps before a call."""
    text = json.dumps(policy, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
    digest = m12.hashlib.sha256(text.encode()).hexdigest()
    kind = "unattended " if unattended else ""
    record = {"schema_version": 1, "sha256": digest, "adopted_at": OLD, "policy": policy,
              "confirmation": f"Adopt the {kind}retention policy {digest[:12]}."}
    return [["write", m12.POLICY, json.dumps(policy)], ["write", m12.ADOPTION, json.dumps(record)]]


def stop_cases():
    two = lambda answers, **more: world(2, OLD_ONES, answers, **more)  # noqa: E731
    for call in CALLS:
        both(f"refused-at-{named(call)}", two({call: refused("brand_new_code_9", "never seen: at all", "ask")}))
        if call != "report":
            both(f"failed-at-{named(call)}", two({call: {"exit": 1, "stderr": "Traceback\n"}}))
    away = json.dumps(m12.ITEMS | {"unattended": WITHOUT})
    for call in CALLS[:-1]:
        both(f"policy-changes-at-{named(call)}", two({call: {"before": [["write", m12.POLICY, "{}\n"]]}}))
        both(f"prune-switched-off-at-{named(call)}", two({call: {"before": [["write", m12.POLICY, away]]}}))
    same = m12.ITEMS | {"unattended": authority()}
    other = m12.ITEMS | {"unattended": authority(cap=4)}
    for call in ("remove item-1", "remove item-2", "report again", "dry-run", "apply old-1"):
        command(f"another-policy-adopted-at-{named(call)}", TEXT, two({call: {"before": adopted(other, True)}}))
        command(f"ordinary-record-at-{named(call)}", TEXT, two({call: {"before": adopted(same, False)}}))
    command("same-policy-adopted-at-dry-run", TEXT, two({"dry-run": {"before": adopted(same, True)}}))
    # The removal's dry run is read, not only its exit code: no folder goes and no archive after it.
    both("verify-says-otherwise", two({"verify item-1": {"change": {"verify": {"matches": False}}}}))
    both("policy-changes-at-the-last-apply", two({"apply old-2": {"before": [["write", m12.POLICY, "{}\n"]]}}))
    for label, found in WRONG_DRY_RUNS.items():
        text = json.dumps(found).replace('"a"', '"old-1"').replace('"b"', '"old-2"')
        both(f"dry-run-says-{label}", world(1, OLD_ONES, {"dry-run": {"stdout": text}}))
    for label, found in WRONG_APPLIES.items():
        text = json.dumps(found).replace('"a"', '"old-1"').replace('"b"', '"old-2"')
        both(f"apply-says-{label}", world(1, OLD_ONES, {"apply old-1": {"stdout": text, "effect": False}}))
    both("fresh-report-incomplete", two({"report again": {"change": {"complete": False}}}))
    both("fresh-report-of-another-kind", two({"report again": {"change": {"kind": "other"}}}))
    quiet = {"thresholds": {"finished_items": 9}}
    for call in ("report again", "dry-run", "apply old-1", "apply old-2"):
        both(f"only-prune-refused-at-{named(call)}", two({call: refused()}, **quiet))
    both("only-prune-policy-changes", two({"dry-run": {"before": [["remove", m12.POLICY]]}}, **quiet))


def authority_cases():
    base = world(2, OLD_ONES)
    for label, change in m12.REFUSALS.items():
        command(f"not-allowed-{label}", TEXT, [*base, *change])
    command("not-allowed-script-json", JSON, [*base, *m12.REFUSALS["script"]])
    command("not-allowed-with-confirm", [*TEXT, "--confirm", "x"], base)
    command("not-allowed-json-alone", ["target", "--json"], base)
    command("not-allowed-record-broken", TEXT, [*base, *m12.write(m12.RECORD, "{")])
    both("not-allowed-without-the-key", [*world(2, OLD_ONES), *m12.step("policy", m12.ORACLE, "cleanup", {"finished_items": 1})])
    both("not-allowed-without-cleanup", world(2, OLD_ONES, unattended=authority(cleanup=False)))
    ordinary = adopted(m12.ITEMS | {"unattended": authority()}, False)
    both("not-allowed-by-the-ordinary-sentence", [
        *base, *(word for change in ordinary for word in m12.step(*change)), *m12.step("commit")])
    old = [*m12.step("record", {"workflow_version": "2.25.4"}), *m12.step("commit")]
    odd = [*m12.step("record", {"workflow_version": "091.0.0"}), *m12.step("commit")]
    command("not-allowed-not-adopted", TEXT, [*base, *m12.step("remove", m12.ADOPTION)])
    command("not-allowed-without-git", TEXT, [*base, *m12.step("mkdir", "empty"), "--env", "PATH={CWD}/empty"])
    gone_script = [*m12.step("remove", "target/scripts/workflow_retention.py"), *m12.step("commit")]
    for label, change in {"old-release": old, "version-spelt-oddly": odd, "script-gone": gone_script,
                          "release-gone": m12.step("remove", f"source/{m12.OWN}"),
                          "no-git-repository": m12.step("remove", "target/.git")}.items():
        command(f"not-allowed-{label}", TEXT, [*base, *change])


# ------------------------------------------------------------------- the audit file

def audit_cases():
    base = world(1, OLD_ONES[:1])
    earlier = m12.write(AUDIT, "an earlier line\n")

    def state(value):
        return ["--env", f"XDG_STATE_HOME={value}"]

    refusals = {
        "in-the-repository": state("{CWD}/target/state"),
        "in-the-repository-through-a-link": [*m12.step("link", "state", "target"), *state("{CWD}/state")],
        "in-the-repository-by-its-folder": [*m12.step("mkdir", "user/.local/state"), *m12.step("mkdir", "target/x"),
                                            *m12.step("link", STATE, "../../../target/x")],
        "in-the-repository-above": state("{CWD}/other/../target"),
        "in-the-store": state("{CWD}/" + STORE),
        "in-the-store-through-a-link": [*m12.step("mkdir", STORE), *m12.step("link", "state", STORE), *state("{CWD}/state")],
        "in-the-linked-store": [*m12.step("mkdir", "user/.local/share"), *m12.step("mkdir", "disk"),
                                *m12.step("link", STORE, "../../../disk"), *state("{CWD}/disk/state")],
        "folder-is-a-file": m12.write(STATE, "x"), "base-is-a-file": m12.write("user/.local/state", "x"),
        "base-is-read-only": [*m12.step("mkdir", "user/.local/state"), *m12.step("chmod", "user/.local/state", "555"),
                              "--restore", "user/.local/state"],
        "folder-is-a-dangling-link": [*m12.step("mkdir", "user/.local/state"), *m12.step("link", STATE, "nowhere")],
        "folder-is-a-loop": [*m12.step("mkdir", "user/.local/state"), *m12.step("link", STATE, "workflow-manager")],
        **{f"folder-{mode}": [*m12.step("mkdir", STATE), *m12.step("chmod", STATE, mode)] for mode in ("775", "757", "1777")},
        **{f"file-{mode}": [*earlier, *m12.step("chmod", AUDIT, mode)] for mode in ("620", "602", "666")},
        "file-is-read-only": [*earlier, *m12.step("chmod", AUDIT, "400"), "--restore", AUDIT],
        "file-is-a-link": [*m12.step("mkdir", STATE), *m12.write("elsewhere", "kept\n"),
                           *m12.step("link", AUDIT, "../../../../elsewhere")],
        "file-is-a-dangling-link": [*m12.step("mkdir", STATE), *m12.step("link", AUDIT, "../../../../elsewhere")],
        "file-is-a-link-to-a-device": [*m12.step("mkdir", STATE), *m12.step("link", AUDIT, "/dev/null")],
        "file-is-a-folder": m12.step("mkdir", AUDIT),
        "file-is-a-fifo": [*m12.step("mkdir", STATE), *m12.step("fifo", AUDIT), "--then", json.dumps(["remove", AUDIT])],
    }
    for label, change in refusals.items():
        command(f"audit-{label}", TEXT, [*base, *change])
    command("audit-in-the-repository-json", JSON, [*base, *refusals["in-the-repository"]])
    command("audit-before-the-checks", TEXT, [*base, *m12.REFUSALS["no-policy"], *refusals["file-is-a-link"]])

    accepted = {
        "beside-the-repository": state("{CWD}/target-state"), "relative-variable": state("state"), "empty-variable": state(""),
        "earlier-lines": earlier, "without-a-last-newline": m12.write(AUDIT, "torn"),
        "own-modes-stay": [*earlier, *m12.step("chmod", AUDIT, "644"), *m12.step("chmod", STATE, "755")],
        "folder-through-a-link": [*m12.step("mkdir", "disk"), *m12.step("mkdir", "user/.local/state"),
                                  *m12.step("link", STATE, "../../../disk")],
        "folder-above-open-to-all": [*m12.step("mkdir", "user/.local/state"), *m12.step("chmod", "user/.local/state", "777")],
        **{f"umask-{mask}": m12.step("umask", mask) for mask in ("000", "077", "277")},
    }
    for label, change in accepted.items():
        command(f"audit-{label}", TEXT, [*base, *change])
    both("audit-not-utf-8", [*base, "--env", "b:XDG_STATE_HOME={CWD}/s\\xff"])
    moved = m12.step("move", "target", "b:t\\xe9")
    listed = base[:-2]
    for label, arguments in (("", TEXT), ("-json", JSON)):
        command(f"target-not-utf-8{label}", ["b:t\\xe9", *arguments[1:]], [*listed, *moved, "--then", json.dumps(
            ["move", "b:t\\xe9", "target"]), *KEPT])


def home_cases():
    """The refusal of a HOME that is no absolute path has its line in the audit file, which is below that HOME too."""
    both("home-relative", [*world(2, OLD_ONES), "--env", "HOME=user"], defect="DIV-HOME-NOT-ABSOLUTE")
    command("home-relative-state-elsewhere", TEXT, [*world(2, OLD_ONES), "--env", "HOME=user", "--env",
                                                    "XDG_STATE_HOME={CWD}/state"], defect="DIV-HOME-NOT-ABSOLUTE")


def no_room_cases():
    """The line that follows the call fails."""
    room = {"before": [["no-room"]]}
    marks = ["--interruptible"]
    for call in CALLS:
        both(f"no-line-after-{named(call)}", [*world(2, OLD_ONES, {call: room}), *marks])
    for call in CALLS[1:]:
        both(f"no-line-for-the-stop-at-{named(call)}", [*world(2, OLD_ONES, {call: refused() | room}), *marks])
    both("no-line-for-a-refused-report", [*world(2, OLD_ONES, {"report": refused() | room}), *marks])
    both("no-line-for-nothing-eligible", [*world([entry("trk", tracked=1)], OLD_ONES, {"report": room}), *marks])
    both("no-line-for-a-changed-policy", [*world(2, OLD_ONES, {"dry-run": {"before": [
        ["no-room"], ["remove", m12.POLICY]]}}), *marks])


# ------------------------------------------------------------------- the published script

def real_cases():
    """An unattended run with it, the document of the same run, and a second one, whose prune phase finds nothing old."""
    home = ["--env", "HOME={CWD}/user", *m12.step("mkdir", "user")]
    for label, arguments in (("", TEXT), ("-json", JSON)):
        run = m12.later("run", "retention-cleanup", *arguments)
        command(f"real-names{label}", arguments, [*m12.real(authority()), *home, *run, *m12.later("stored", STORE)])


# ------------------------------------------------------------------- what is outside the run

def lost(label, setup, name="stdout"):
    """A run whose first line is lost, before the prune phase. With --json that line is not on stdout."""
    command(label, TEXT, setup, "DIV-PRUNE-LOST-LINE" if name == "stdout" else None)
    command(f"{label}-json", JSON, setup)


def outside_cases():
    for call in CALLS:
        both(f"interrupted-at-{named(call)}", [*world(2, OLD_ONES, {call: {"before": [["stop"]]}}), "--interruptible"],
             defect="DIV-INTERRUPT-TRACEBACK" if call == "report" else None)
    for name, step in (("stdout", "close"), ("stderr", "close-errors")):
        marks = [f"--closing-{name}", "--discard", f"close-{name}", "--discard", f"closed-{name}"]
        for call in CALLS:
            both(f"{name}-closes-at-{named(call)}", [*world(2, OLD_ONES, {call: {"before": [[step]]}}), *marks])
        both(f"{name}-closes-at-a-refused-apply", [*world(2, OLD_ONES, {"apply old-1": refused() | {"before": [[step]]}}),
                                                   *marks])
        lost(f"{name}-closes-and-nothing-to-clean", [*world(1, OLD_ONES, {"report": {"before": [[step]]}}, thresholds={
            "finished_items": 9}), *marks], name)
        lost(f"{name}-closes-and-nothing-eligible", [*world([entry("trk", tracked=1)], OLD_ONES, {"report": {
            "before": [[step]]}}), *marks], name)
    both("stderr-closes-at-a-refused-report", [*world(2, OLD_ONES, {"report": refused() | {"before": [["close-errors"]]}}),
                                               *marks])
    # The first line of all names a release without a pin (DIV-SNAPSHOT-LEFT).
    full = ["--full-stderr", "--discard", "tmp"]
    both("full-stderr", [*world(2, OLD_ONES), *full])
    both("full-stderr-and-nothing-to-clean", [*world(1, OLD_ONES, thresholds={"finished_items": 9}), *full])
    both("full-stderr-and-refused", [*world(2, OLD_ONES), *m12.REFUSALS["mode"], *full])
    both("full-stderr-and-no-audit-file", [*world(2, OLD_ONES), *m12.step("mkdir", AUDIT), *full])
    for option in ("--full-stdout", "--closed-stdout"):
        both(f"{option[2:]}", [*world(1, OLD_ONES), option])
        lost(f"{option[2:]}-and-nothing-to-clean", [*world(1, OLD_ONES, thresholds={"finished_items": 9}), option])
    command("full-stdout-unbuffered", TEXT, [*world(1, OLD_ONES, thresholds={"finished_items": 9}), "--env",
                                             "PYTHONUNBUFFERED=1", "--full-stdout"], defect="DIV-OUTPUT-UNBUFFERED")


def build():
    FOUND.clear()
    for make in (selection_cases, difference_cases, phase_cases, place_cases, run_cases, stop_cases, authority_cases,
                 audit_cases, home_cases, no_room_cases, outside_cases, real_cases):
        make()
    return {name: json.dumps(spec, indent=1) + "\n" for name, spec in FOUND.items()}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args(argv)
    wanted = build()
    committed = {path.parent.name for path in CASES.glob("m13-*/case.json")}
    stale = sorted(name for name in wanted.keys() | committed
                   if name not in wanted or name not in committed
                   or (CASES / name / "case.json").read_text("utf-8") != wanted[name])
    if args.check:
        print("".join(f"differs: {name}\n" for name in stale), end="")
        return 1 if stale else 0
    for name in stale:
        if name in wanted:
            (CASES / name).mkdir(exist_ok=True)
            (CASES / name / "case.json").write_text(wanted[name], "utf-8")
        else:
            print(f"not generated any more, delete by hand: {name}")
    print(f"{len(wanted)} cases, {len(stale)} written or stale")
    return 0


if __name__ == "__main__":
    sys.exit(main())
