#!/usr/bin/env python3
"""Write the m12-* cases: the plan of a retention cleanup, its checks, and `retention-cleanup` itself.

    gen_m12_cases.py           write every case.json
    gen_m12_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record`. A function case has the world of
`fixtures/m12_world.py`; a command case runs through `fixtures/run_case.py`. In both the retention script is
`fixtures/m12_engine.py`, which logs each start and deletes only in the case's own folder; the `real` cases have the
published script (`fixtures/m12_real.py`), with its archives in the case's own home, and need `zstd`.
"""
import argparse
import hashlib
import itertools
import json
import sys
from pathlib import Path

COMPONENT = Path(__file__).resolve().parent.parent
CASES = COMPONENT / "cases"
SHIM = "{RUST_TARGET}/workflow-manager-parity-shim"
ORACLE = "{ORACLE}"
MANAGER = "{RUST_TARGET}/workflow-manager"
PYTHON = ["{PYTHON}", "-s", "-S", "-B", "{COMPONENT}/adapters/manager_cli.py"]
FOUND = {}
MIB, MAX = 2 ** 20, 2 ** 63 - 1
OLD, NEW, GENERATED = "2026-01-01T00:00:00Z", "2026-06-30T00:00:00Z", "2026-06-30T12:00:00Z"


def add(name, spec):
    assert name not in FOUND, name
    FOUND[name] = {"id": name} | spec


def function(label, op, args, world=None, defect=None):
    shim = [SHIM]
    if world is not None or op == "plans":
        shim = ["{PYTHON}", "{COMPONENT}/fixtures/m12_world.py", SHIM]
    spec = {"kind": "function", "function": {
        "python": f"retention_cleanup_wrappers.{op}", "rust_op": f"retention_cleanup.{op}", "rust_shim": shim},
        "args": args}
    if world is not None:
        spec["kwargs"] = {"world": world}
    if defect:
        spec["defect"] = defect
    add(f"m12-{label}", spec)


# ------------------------------------------------------------------- the plan

DIGEST = "0123456789abcdef" * 4


def entry(item, size=2 * MIB, tracked=0, archived=False, present=True, last=OLD):
    found = {"work_item_id": item, "review_folder": {"present": present, "tracked_files": tracked, "bytes": size},
             "archive": {"present": archived, "readable": True}}
    return found if last is None else found | {"last_transition": last}


def report(finished, **changes):
    """`finished` is the newest first, as the engine lists it."""
    size = sum(e["review_folder"]["bytes"] for e in finished)
    return {"schema_version": 1, "kind": "retention-report", "complete": True, "read_errors": [],
            "repository": "o/r", "archive_dir": "/a", "ttl_days": 30, "keep_recent": 3, "finished": finished,
            "kept_recent": [], "not_finished": [], "removing": [], "generated_at": GENERATED,
            "totals": {"finished": len(finished), "finished_folder_bytes": size, "archives": 0,
                       "prunable": 0}} | changes


def ordered(count, **more):
    return [entry(f"item-{n}", **more) for n in range(count, 0, -1)]


def state(thresholds, mode="cleanup", unattended=None):
    policy = {"schema_version": 1, "mode": mode, "thresholds": thresholds}
    found = {"state": "adopted", "mode": mode, "policy": policy, "digest": DIGEST}
    return found | ({"unattended": unattended} if unattended else {})


def keeping(count, cleanup=True):
    return {"cleanup": cleanup, "prune": False, "keep_recent": count, "ttl_days": 30, "prune_max_per_run": 1}


def plan_cases():
    for name in ("none", "i", "f", "a", "if", "ia", "fa", "ifa"):
        function(f"plans-many-{name}", "plans", [{"generate": name}])

    def plans(label, *calls, **shared):
        function(f"plans-{label}", "plans", [[{"state": s, "report": r} | shared for s, r in calls]])

    items, folders, age = "finished_items", "finished_folder_mib", "finished_max_age_days"
    plans("settled", (state({items: 3}), report(ordered(4))), (state({folders: 6}), report(ordered(4))),
          (state({age: 30}), report([entry("new", last=NEW), *ordered(3)])))
    plans("cap", (state({items: 1}), report(ordered(9))), (state({folders: 1}), report(ordered(6))),
          (state({age: 30}), report(ordered(6))), (state({items: 1, folders: 1, age: 1}), report(ordered(12))))
    plans("exhausted", (state({items: 1}), report([entry("trk", tracked=2), entry("a b"), entry("one")])),
          (state({items: 1}), report([entry("trk", tracked=1)])),
          (state({folders: 1}), report([entry("trk", tracked=1), entry("-x"), entry("rest", archived=True)])),
          (state({age: 30}), report([entry("trk", tracked=1), entry("one")])))
    plans("nothing-to-do", (state({}), report(ordered(3))), (state({"archives": 1}), report(ordered(3))),
          (state({items: 4}), report(ordered(3))), (state({items: 1}), report([])),
          (state({items: 9, folders: 9, age: 365}), report([entry("x", last=None), *ordered(3)])))
    plans("nothing-to-do-with-more-lines", (state({}), report([])), (state({items: 9}), report([])),
          (state({items: 1}), report(ordered(2))), extra=["  one", "  two"])
    plans("age-note-before-more-lines", (state({items: 9, age: 365}), report([entry("x", last=None), *ordered(3)])),
          extra=["  one"])
    plans("age-only-passes-over", (state({age: 30}), report(
        [entry("a", last=NEW), entry("b"), entry("c", last=None), entry("d", last=NEW), entry("e", last="soon"),
         entry("f"), entry("g", last="2027-01-01T00:00:00Z")])))
    plans("age-then-count", (state({items: 5, age: 30}), report(
        [entry("a"), entry("b", last=NEW), entry("c", last=NEW), entry("d", last=NEW), entry("e", last=NEW)])))
    plans("already-archived", (state({items: 1}), report([entry("a"), entry("b", archived=True)])))
    plans("folder-gone", (state({items: 1}), report([entry("a", present=False, archived=True), entry("b")])))
    plans("the-same-id-twice", (state({items: 1, age: 1}), report([entry("a"), entry("a"), entry("b"), entry("a")])))
    plans("keep-recent", *((state({items: 1}, unattended=keeping(count)), report(ordered(8), keep_recent=own))
                           for count in (3, 4, 9, 30) for own in (0, 3, 5)))
    plans("keep-recent-not-for-cleanup", (state({items: 1}, unattended=keeping(9, False)), report(ordered(4))))
    plans("around-a-limit", *((state({folders: 4}), report([entry("a", size=size)]))
                              for size in (4 * MIB - 1, 4 * MIB, 4 * MIB + 1)))
    big = [entry(f"big-{n}", size=MAX) for n in range(4)]
    lying = {"finished": 4, "finished_folder_bytes": 0, "archives": 0, "prunable": 0}
    plans("numbers-below-zero", (state({items: 1, folders: 1}), report(big, totals=lying)),
          (state({items: 1, folders: 1}), report([entry("one", size=1)], totals=lying | {"finished": 1})),
          (state({items: 1, folders: 1}), report([entry("one", size=MIB + 1)], totals=lying | {"finished": 1})))
    plans("numbers-largest", (state({folders: 1_048_576}), report(big[:1])),
          (state({folders: 1}), report(big[:1], totals=lying | {"finished": 1, "finished_folder_bytes": MAX})))
    names = ["é", "漢字", "😀", "a\u2028b", "a\x1b[31mb", 'say "x"', "it's", "\\", "a\x7fb", "ok"]
    plans("ids-of-any-character", (state({items: 1}), report([entry(name) for name in names])))
    plans("ids-not-accepted", *((state({items: 1}), report([entry("ok"), entry(name)]))
                                for name in ("Upper", "-lead", "a" * 64, "a" * 65, "runtime", "archive", "x\n", "")))
    old = [entry(f"k{n}") for n in range(3)]
    plans("kept-by-the-script", (state({age: 30}), report([entry("young", last=NEW), entry("k0")], kept_recent=old)),
          (state({items: 1}), report([entry("young", last=NEW), entry("k0")], kept_recent=old)))
    for label, target in (("quoted", "it's here"), ("absolute", "/srv/r"), ("not-utf-8", "b:n\xe9"), ("option", "-r")):
        plans(f"target-{label}", (state({items: 1}), report(ordered(2))), target=target)
    plans("repository-names", *((state({items: 1}, "both"), report(ordered(2), repository=name))
                                for name in ("o/r", "é/漢", "😀/x", 'a"b\\c', "", "a\u2028b")))


def sentence_cases():
    right = f"Run the retention cleanup {DIGEST[:12]}."
    other = "Run the retention cleanup ba9876543210."
    texts = [right, right.upper(), right.lower(), f"Yes. {right} Thanks.", f"{right} {right}", f"{right}{right}",
             other, f"{right} {other}", f"{other} {right}", right[:-1], right.replace(".", ""), "",
             right.replace(" ", "  "), right.replace(" ", "\n\t"), right.replace(" ", "\xa0"),
             right.replace(" ", "\u3000"), right.replace(" ", "\x1c"), right.replace(" ", "\u200b"),
             right.replace("retention", "\u0280etention"), right.replace("Run", "ＲＵＮ"), "re" + right, f"x{right}y",
             right.replace("i", "İ"), right.replace("K", "\u212a"), right.replace("0", "٠"),
             f"Run the retention cleanup {DIGEST}.", f"Run the retention cleanup {DIGEST[:11]}.",
             f"Run the retention cleanup {DIGEST[:13]}.", f"Run the retention cleanup {DIGEST[:12]} .",
             f"Run the retention cleanup {DIGEST[:11]}g.", f"run run the retention cleanup {DIGEST[:12]}.",
             f"Adopt the retention policy {DIGEST[:12]}.", f"Run the retention cleanup {right}", None, 1, True, [right],
             {"a": right}]
    function("confirmations", "confirmations", [texts, DIGEST])
    function("confirmations-of-a-short-digest", "confirmations", [[right, "Run the retention cleanup abc."], "abc"])


def small_cases():
    function("constants", "constants", [])
    function("forms", "forms", [["item", "a b", "--apply", "", "é"]])
    calls = [{"target": target} | given for target in ("t", "it's here", "b:n\xe9")
             for given in ({}, {"json": True}, {"unattended": True}, {"unattended": True, "json": True},
                           {"confirm": "x"}, {"confirm": ""}, {"confirm": "x", "json": True},
                           {"confirm": "", "unattended": True}, {"confirm": "x", "unattended": True, "json": True})]
    function("arguments", "arguments", [calls])


# ------------------------------------------------------------------- the checks before a run

ITEMS = {"schema_version": 1, "mode": "cleanup", "thresholds": {"finished_items": 1}}
SCRIPT = {"refusal": ["the checks passed", "none"]}


def preflight_cases():
    def preflights(label, repositories, calls):
        world = [["repository", name, options] for name, options in repositories.items()]
        function(f"preflight-{label}", "preflights", [[{"version": "2.25.5", "script": SCRIPT} | call for call in calls]],
                 world)

    keyed = ITEMS | {"unattended": keeping(3)}
    policies = {
        "none": {"policy": None, "adopted": None}, "bare": {"adopted": None}, "good": {},
        "broken": {"policy": "{", "adopted": None}, "empty": {"policy": {}, "adopted": None},
        "notify": {"policy": ITEMS | {"mode": "notify"}}, "off": {"policy": ITEMS | {"mode": "off"}},
        "both": {"policy": ITEMS | {"mode": "both"}}, "keyed": {"policy": keyed, "adopted": "unattended"},
        "keyed-ordinary": {"policy": keyed},
        "keyed-no-cleanup": {"policy": ITEMS | {"unattended": keeping(3, False)}, "adopted": "unattended"}}
    preflights("policies", policies, [{"target": f"{name}/t", "unattended": unattended}
                                      for name in policies for unattended in (False, True)])
    # Git's log names the repositories that it was asked about.
    asked = [["repository", name, options] for name, options in policies.items()] + [["standin", [], True]]
    function("preflight-policies-git-asked", "preflights", [[
        {"version": "2.25.5", "script": SCRIPT, "target": f"{name}/t", "unattended": True} for name in policies]], asked)
    good = {"r": {}, "it's": {}}
    versions = ["2.25.5", "2.25.4", "2.25.10", "2.26.0", "3.0.0", "2.9.9", "02.25.5", "2.25.5\n", "2.25", "v2.25.5", "",
                None, 2, "2.25.5-rc1", "2.25." + "9" * 40]
    preflights("versions", good, [{"target": "r/t", "version": version, "record_refusal": refusal}
                                  for version in versions for refusal in (None, ["unreadable", "read it"])])
    flags = ["ok", "modified", "unchecked", "no_release", *({"raise": name} for name in
                                                            ("OSError", "ValueError", "RuntimeError", "KeyError"))]
    preflights("script-states", good, [{"target": f"{name}/t", "script_state": flag} for name in good for flag in flags])
    preflights("scripts", good, [{"target": "r/t", "script": script} for script in (
        {"refusal": ["a cause", "a step"]}, {"raise": "OSError"}, {"raise": "ValueError"})])
    preflights("targets", good, [{"target": target} for target in ("r/t/", "./r/../r/t", "{W}/r/t", "it's/t", "absent",
                                                                   "r", "r/t/tracked")])
    preflights("order", {"r": {}, "keyed": {"policy": ITEMS | {"mode": "notify", "unattended": keeping(3)}}}, [
        {"target": "r/t", "version": "1.0.0", "script_state": "modified"},
        {"target": "r/t", "version": None, "script_state": {"raise": "OSError"}},
        {"target": "r/t", "script_state": "modified", "unattended": True},
        {"target": "keyed/t", "unattended": True, "version": None}])

    def git(label, rules, *more):
        world = [["repository", "r", {}], *more, ["standin", rules]]
        function(f"preflight-git-{label}", "preflights",
                 [[{"version": "2.25.5", "script": SCRIPT, "target": "r/t"}]], world)

    for command in ("show", "config", "status"):
        for status in (1, 2, 128):
            git(f"{command}-exit-{status}", [{"when": [command], "exit": status, "stderr": "fatal: no\n"}])
        git(f"{command}-signal", [{"when": [command], "signal": 9}])
    git("status-says-changed", [{"when": ["status"], "stdout": " M tracked\0"}])
    git("show-other-bytes", [{"when": ["show"], "stdout": "{}\n"}])
    function("preflight-git-missing", "preflights",
             [[{"version": "2.25.5", "script": SCRIPT, "target": "r/t"}]],
             [["repository", "r", {}], ["mkdir", "empty"], ["env", "PATH", "{W}/empty"]])
    function("preflight-git-not-executable", "preflights",
             [[{"version": "2.25.5", "script": SCRIPT, "target": "r/t"}]],
             [["repository", "r", {}], ["write", "bad/git", "x"], ["env", "PATH", "{W}/bad"]])

    # What Git is asked, and what is switched off, in this order.
    names = ["b", "a", "B", "a.b", "a=b", "with space", "é", "\\351", "z", "\uffff", "\U00010000"]
    config = "".join(f'[filter "{name}"]\n\tclean = false\n' for name in names if "\\" not in name)
    raw = config.encode("utf-8") + b'[filter "\xe9"]\n\tsmudge = false\n[filter]\n\tplain = 1\n[filter "\xf0\x9f"]\n\tx = 1\n'
    log = [["repository", "r", {}], ["latin1", "gitconfig", raw.decode("latin-1")], ["standin", [], True]]
    function("preflight-git-calls", "preflights", [[{"version": "2.25.5", "script": SCRIPT, "target": "r/t"}]], log)


# ------------------------------------------------------------------- the run

NOTHING = {"effect": False}


def refused(code="busy", message="it is busy", step="wait", warning=""):
    text = f"error: {code}: {message}\n" + (f"next step: {step}\n" if step is not None else "")
    return {"exit": 2, "stderr": warning + text}


def run_cases():
    def runs(label, *calls, defect=None, policy=None, adopted="ordinary"):
        """Each call is (items, answers, more). An item is an id, or (id, already archived, bytes)."""
        world, given = [], []
        for number, (items, answers, more) in enumerate(calls):
            items = [item if isinstance(item, tuple) else (item, False, 3 * MIB) for item in items]
            options = {"items": [item for item, _, _ in items], "engine": {"answers": answers}, "adopted": adopted}
            world.append(["repository", f"c{number:02}", options | ({"policy": policy} if policy else {})])
            given.append({"target": f"c{number:02}/t", "script": f"{{W}}/c{number:02}/engine.py",
                          "items": [list(item) for item in items]} | more)
        function(f"run-{label}", "runs", [given], world, defect)

    runs("complete", ([], {}, {}), (["a"], {}, {}), (["a", "b"], {}, {}), (["a", "b", "c", "d", "e"], {}, {}),
         ([("a", True, 1), ("b", False, MIB - 1), ("c", False, MAX)], {}, {}),
         (["a"], {}, {"closing": ""}), (["a"], {}, {"closing": "; and more"}))
    steps = ("archive", "verify", "remove")
    three = ["a", "b", "c"]
    for step in steps:
        runs(f"{step}-refused", *((three, {f"{step} {item}": refused()}, {}) for item in three))
        runs(f"{step}-refusals", *((["a", "b"], {f"{step} a": answer}, {}) for answer in (
            refused(step=None), refused(step=""), refused("already_archived", "it exists"),
            refused("Already_archived"), refused(warning="warning: the undo could not remove /x\n"),
            refused("already_archived", warning="warning: the undo could not remove /x\n"),
            refused(warning="note: warning: the undo could not remove\n"), refused("brand_new_code_9", "never seen"),
            refused(message="x" * 1000, step="y" * 1000), refused(message="a: b: c"), refused(message=""),
            refused(message="  a \t b  ", step="\t"), refused(message="\x1b[31mred\x00\x7f'\xc2\xa0\xe2\x80\xae\\"),
            refused(message="\xff\xc3", step="\xe2\x82"), refused(message="a\u0085b".encode().decode("latin-1")),
            {"exit": 2, "stderr": "next step: first\nerror: one: two\nerror: three: four\nnext step: last\n"},
            {"exit": 2, "stderr": "error: a: b\x0bnext step: c\x1cwarning: the undo could not remove\n"},
            {"exit": 2, "stderr": "error: a: b\r\nnext step: c\r\n"},
            refused() | {"stdout": '{"result": {"removed": true}}'})))
        runs(f"{step}-other-failures", *((["a", "b"], {f"{step} a": answer}, {}) for answer in (
            refused() | {"exit": 1}, refused() | {"exit": 3}, {"exit": 2}, {"exit": 2, "stderr": "error: a-b: c\n"},
            {"exit": 2, "stderr": "Error: a: b\n"}, {"exit": 2, "stderr": " error: a: b\n"},
            {"exit": 1, "stderr": "\n\nlate\n"}, {"exit": 1, "stderr": "Traceback\n more\n"},
            {"exit": 77, "stderr": "\x1b]0;x\x07" * 200}, {"exit": 1, "stderr": "\xff\n"}, {"signal": 9},
            {"signal": 15, "stderr": "warning: the undo could not remove\n"})))
        wrong = ["", " ", "x", "[]", "null", "1", "NaN", "{", "{}", "{}{}", "\xff", "\xef\xbb\xbf{}", "[" * 100_000]
        runs(f"{step}-not-its-document", *((["a", "b"], {f"{step} a": {"stdout": text}}, {}) for text in wrong))
        changes = [{"work_item_id": "b"}, {"work_item_id": None}, {"work_item_id": "A"}, {"kind": "other"},
                   {"mode": "other"}, {"mode": None}, {"schema_version": 9, "new": [15]}]
        for part, key in (("result", "archived"), ("result", "removed"), ("verify", "matches")):
            changes += [{part: {key: value}} for value in (1, "true", False, None)] + [{part: None}, {part: [True]}]
        runs(f"{step}-document-fields", *((["a"], {f"{step} a": {"change": change}}, {}) for change in changes))
        document = {"archive": '"kind": "retention-archive", "result": {"archived": %s}',
                    "verify": '"kind": "retention-remove", "mode": "dry-run", "verify": {"matches": %s}',
                    "remove": '"kind": "retention-remove", "mode": "apply", "result": {"removed": %s}'}[step]
        texts = ['{"work_item_id": "a", ' + document % "true" + more + "}" for more in (
            "", ', "x": NaN, "y": -Infinity, "z": 1e999', ', "work_item_id": "b"', ', "kind": "other"', ', "\\u0000": 1')]
        texts += [" \n" + texts[0] + "\r\n", '{"work_item_id": "b", ' + texts[0][1:], texts[0] + "\x0b",
                  *('{"work_item_id": "a", ' + document % value + "}" for value in ("false", "1.0", "1"))]
        runs(f"{step}-document-texts", *((["a"], {f"{step} a": {"stdout": text}}, {}) for text in texts))
        runs(f"{step}-too-long", (["a", "b"], {f"{step} a": {"before": [["sleep", 60]]}}, {"timeout": 1}))
        lone = ['{"work_item_id": "a", ' + document % "true" + ', "x": "\\ud800"}', '{"work_item_id": "\\udfff"}']
        runs(f"{step}-lone-surrogate", *((["a", "b"], {f"{step} a": {"stdout": text}}, {}) for text in lone),
             defect="DIV-LONE-SURROGATE")
        # A byte of a file name is an escape, and no escape is a part of an id.
        named = '{"work_item_id": "%s", ' + document % "true" + ', "x": {"\\udcff": ["caf\\udce9.md", "caf\\\\udce9.md"]}}'
        runs(f"{step}-file-names", *((["a", "b"], {f"{step} a": {"stdout": named % item}}, {}) for item in (
            "a", "a\\udce9", "\\udc80a")))

    adoption, policy = "t/.workflow-manager/retention-adoption.json", "t/.workflow-manager/retention-policy.json"
    ways = {"removed": ["remove", policy], "unadopted": ["remove", adoption], "changed": ["write", policy, "{}"],
            "spaced": ["write", policy, json.dumps(ITEMS, indent=3)], "linked": ["link", policy, "../../elsewhere"],
            "record-broken": ["write", adoption, "{"]}
    runs("policy-changes-during", *((["a", "b", "c"], {call: {"before": [way]}}, {}) for way in ways.values()
                                    for call in ("archive a", "remove a", "remove b")))
    runs("policy-other-digest", (["a"], {}, {"digest": DIGEST}), (["a", "b"], {}, {"digest": ""}))
    runs("script-not-started", (["a", "b"], {}, {"script": "{W}/none/x.py"}),
         ([("a", True, 1)], {}, {"script": "{W}/none/x.py"}))
    runs("folder-gone-before-remove", (["a", "b"], {"verify a": {"before": [["part", "t/docs/reviews/a"]]},
                                                    "remove a": {"before": [["remove", "t/docs/reviews/a"]],
                                                                 "exit": 1}}, {}))

    watched = {"observer": {}, "audit_where": "/the/file"}
    failing = [{"at": at, "cause": "no space", "step": "make room"} for at in range(1, 8)]
    runs("observed", (["a", "b"], {}, watched), ([("a", True, 1)], {}, watched),
         (["a"], {"verify a": refused()}, watched), (["a"], {"verify a": {"exit": 1}}, watched),
         (["a"], {}, watched | {"digest": DIGEST}))
    runs("too-long-observed", *((["a", "b"], {f"{step} a": {"before": [["sleep", 60]]}}, watched | {"timeout": 1})
                                for step in steps))
    runs("observer-fails", *((["a", "b", "c"], {}, {"observer": given, "audit_where": "/the/file"}) for given in failing),
         ([("a", True, 1)], {}, {"observer": failing[0]}),
         (["a"], {}, {"observer": {"at": 1, "cause": "no space"}, "audit_where": "/the/file"}),
         (["a"], {}, {"observer": {"at": 1, "cause": "no space", "step": ""}}))
    runs("observer-fails-at-a-stop", *((["a", "b"], {f"{step} a": refused()}, {"observer": failing[at],
                                                                              "audit_where": "/the/file"})
                                       for at, step in enumerate(steps)),
         (["a"], {}, {"digest": DIGEST, "observer": failing[0]}))
    keyed = ITEMS | {"unattended": keeping(3)}
    record = json.dumps({"schema_version": 1})
    runs("unattended", (["a", "b"], {}, {"unattended": True}),
         (["a", "b"], {"remove a": {"before": [["write", adoption, record]]}}, {"unattended": True}),
         policy=keyed, adopted="unattended")
    runs("unattended-not-authorised", (["a"], {}, {"unattended": True}), (["a"], {}, {}), policy=keyed)
    runs("line-not-printed", *((["a", "b"], {}, {"stops_at": at}) for at in (1, 2, 3, 4)),
         *((["a", "b"], {"verify a": refused()}, {"stops_at": at}) for at in (2, 3, 4, 5)))

    world = [["repository", "r", {}], ["repository", "k", {"policy": keyed, "adopted": "unattended"}],
             ["repository", "o", {"policy": keyed}], ["repository", "n", {"policy": None, "adopted": None}]]
    digests = {name: hashlib.sha256(json.dumps(found, sort_keys=True, separators=(",", ":")).encode()).hexdigest()
               for name, found in (("r", ITEMS), ("k", keyed), ("o", keyed), ("n", ITEMS))}
    function("policy-holds", "holds", [[
        {"target": f"{name}/t", "digest": digest, "unattended": unattended, "extra": extra}
        for name, right in digests.items() for digest in (right, DIGEST) for unattended in (False, True)
        for extra in (None, True, False)]], world)


# ------------------------------------------------------------------- the command

OWN = "91.0.0"
POLICY = "target/.workflow-manager/retention-policy.json"
ADOPTION = "target/.workflow-manager/retention-adoption.json"
RECORD = "target/.workflow-manager/installation.json"


def step(*parts):
    return ["--step", json.dumps(list(parts))]


def command(label, arguments, setup, before=(), defect=None):
    start = ["{PYTHON}", "{COMPONENT}/fixtures/run_case.py", "--scrub", *setup]
    arguments = [*before, "retention-cleanup", *arguments]
    known = {"defect": defect} if defect else {}
    add(f"m12-cleanup-{label}", known | {"kind": "cli", "cwd_tree": True, "argv": {
        "python": [*start, "--program", str(len(PYTHON) + 1), "--", *PYTHON, ORACLE, *arguments],
        "rust": [*start, "--program", "1", "--", MANAGER, *arguments]}})


def write(path, text):
    return step("write", path, text if isinstance(text, str) else json.dumps(text))


def installed(finished, answers=None, thresholds=None, version=OWN, mode="cleanup", unattended=None, reviews=None,
              **changes):
    """A repository with the release, an adopted policy, and the review folders that the report names."""
    setup = ["--target", "plain", *step("release", version, {"engine": True}), *step("install", ORACLE, version),
             *step("policy", ORACLE, mode, thresholds or {"finished_items": 1}, unattended)]
    for item in reviews if reviews is not None else [e["work_item_id"] for e in finished]:
        setup += write(f"target/docs/reviews/{item}/notes.md", f"notes of {item}\n")
    return [*setup, *write("engine.json", {"report": report(finished, **changes), "answers": answers or {}}),
            "--discard", "source", "--discard", "cache"]


def policy_digest(thresholds=None, mode="cleanup", policy=None):
    policy = policy or {"schema_version": 1, "mode": mode, "thresholds": thresholds or {"finished_items": 1}}
    text = json.dumps(policy, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
    return hashlib.sha256(text.encode()).hexdigest()


def right(items, thresholds=None, mode="cleanup", repository="o/r", policy=None):
    """The sentence for a plan of (id, already archived)."""
    body = {"repository": repository, "policy": policy_digest(thresholds, mode, policy),
            "items": [[item, "remove only" if archived else "archive then remove"] for item, archived in items]}
    found = json.dumps(body, sort_keys=True, separators=(",", ":"))
    return f"Run the retention cleanup {hashlib.sha256(found.encode()).hexdigest()[:12]}."


TWO = ordered(2)
OF_TWO = right([("item-1", False), ("item-2", False)])
#: The checks in their order, each with what makes it refuse.
REFUSALS = {
    "unmanaged": step("remove", RECORD),
    "no-policy": [*step("remove", POLICY), *step("remove", ADOPTION)],
    "mode": step("policy", ORACLE, "notify", {"finished_items": 1}),
    "uncommitted": [*step("git", "rm", "-q", "--cached", ADOPTION.removeprefix("target/")),
                    *step("git", "commit", "-q", "-m", "without the record")],
    "changed-file": step("append", "target/README.md", "more\n"),
    "no-version": [*step("record", {"workflow_version": None}), *step("commit")],
    "script": [*step("append", "target/scripts/workflow_retention.py", "# mine\n"), *step("commit")],
    "report": step("remove", "engine.json"),
    "incomplete": write("engine.json", {"report": report(TWO, complete=False)}),
    "removing": write("engine.json", {"report": report(TWO, removing=[f"r{n}" for n in range(7)])}),
}


def refusal_cases():
    quiet = ["--still", "--discard", "target"]
    base = installed(TWO)
    confirm = ["target", "--confirm", OF_TWO]
    for label, change in REFUSALS.items():
        command(f"refused-{label}", ["target"], [*base, *change, *quiet])
        command(f"refused-{label}-confirmed", confirm, [*base, *change, *quiet])
    # The changes of the last three exclude each other.
    pairs = [(a, b) for a, b in itertools.combinations(REFUSALS, 2)
             if not {a, b} <= {"report", "incomplete", "removing"} and {a, b} != {"no-policy", "mode"}]
    # A step that needs the policy or commits everything comes first.
    first = ("mode", "no-version", "script", "no-policy", "unmanaged", "uncommitted", "changed-file")
    for number, pair in enumerate(pairs):
        steps = sorted(pair, key=lambda name: first.index(name) if name in first else len(first))
        command(f"refused-{pair[0]}-and-{pair[1]}", confirm if number % 2 else ["target"],
                [*base, *(part for name in steps for part in REFUSALS[name]), *quiet])

    more = {
        "old-release": installed(TWO, version="2.25.4"),
        "version-spelt-oddly": [*base, *step("record", {"workflow_version": "091.0.0"}), *step("commit")],
        "release-gone": [*base, *step("remove", f"source/{OWN}")],
        "script-gone": [*base, *step("remove", "target/scripts/workflow_retention.py"), *step("commit")],
        "script-linked": [*base, *step("move", "target/scripts/workflow_retention.py", "elsewhere.py"),
                          *step("link", "target/scripts/workflow_retention.py", "../../elsewhere.py"), *step("commit")],
        "forge-changed": [*base, *step("append", "target/scripts/workflow_forge.py", "# mine\n"), *step("commit")],
        "policy-changed": [*base, *write(POLICY, {"schema_version": 1, "mode": "both", "thresholds": {}}), *step("commit")],
        "policy-broken": [*base, *write(POLICY, "{"), *step("commit")],
        "policy-unknown-key": [*base, *write(POLICY, {"schema_version": 1, "mode": "off", "thresholds": {}, "x": 1}),
                               *step("commit")],
        "policy-not-adopted": [*base, *step("remove", ADOPTION)],
        "policy-gone": [*base, *step("remove", POLICY)],
        "adoption-empty": [*base, *write(ADOPTION, "{}")],
        "mode-off": [*base, *step("policy", ORACLE, "off", {"finished_items": 1})],
        "policy-adopted-again": [*base, *step("policy", ORACLE, "cleanup", {"finished_items": 2}),
                                 *step("git", "reset", "-q", "--soft", "HEAD~1")],
        "policy-not-committed": [*base, *step("git", "rm", "-q", "--cached", POLICY.removeprefix("target/")),
                                 *step("git", "commit", "-q", "-m", "without the policy")],
        "policy-staged-only": [*base, *step("policy", ORACLE, "both", {"finished_items": 1}),
                               *step("git", "reset", "-q", "--soft", "HEAD~1")],
        "no-commit": [*base, *step("git", "update-ref", "-d", "HEAD")],
        "no-repository": [*base, *step("remove", "target/.git")],
        "staged-file": [*base, *write("target/new.txt", "x"), *step("git", "add", "new.txt")],
        "deleted-file": [*base, *step("remove", "target/README.md")],
        "report-refused": installed(TWO, {"report": refused()}),
        "report-other-kind": installed(TWO, kind="other"),
        "report-without-the-forge": installed(TWO, complete=False, not_finished=[
            {"work_item_id": f"n{n}", "reason": "query_failed:gh_missing"} for n in range(3)]),
        "report-read-errors": installed(TWO, read_errors=[{"path": "x", "error": "no"}]),
        "report-one-not-asked": installed(TWO, not_finished=[{"work_item_id": "a", "reason": "query_failed:timeout"}]),
        "report-nothing-asked": installed([], complete=False, read_errors=[{"path": "x", "error": "no"}], not_finished=[
            {"work_item_id": "o", "phase": "IMPLEMENTING", "reason": "open_phase"},
            *({"work_item_id": f"q{n}", "phase": "MILESTONE_COMPLETE", "reason": "query_failed:gh_missing"}
              for n in range(2))]),
        "report-one-removing": installed(TWO, removing=["r"]),
        "report-odd-removing": installed(TWO, removing=["a b", "é", "x" * 200]),
        "record-broken": [*base, *write(RECORD, "{")],
        "removed-from-the-index": [*base, *step("git", "rm", "-q", "--cached", ADOPTION.removeprefix("target/"))],
    }
    for label, setup in more.items():
        command(f"refused-{label}", confirm, [*setup, *quiet])
    command("refused-no-target", ["absent"], [*base, *quiet])
    for label, arguments in (("confirm-and-unattended", ["--unattended", "--confirm", "x"]), ("json", ["--json"]),
                             ("json-confirmed", ["--json", "--confirm", OF_TWO])):
        command(f"refused-{label}", ["target", *arguments], [*base, *quiet])
        command(f"refused-{label}-unmanaged", ["target", *arguments], ["--target", "plain", *quiet])


def home_cases():
    """A HOME that is no absolute path, and an empty one."""
    for label, arguments in (("", ["target"]), ("-confirmed", ["target", "--confirm", OF_TWO])):
        command(f"home-relative{label}", arguments, [*installed(TWO), "--env", "HOME=home", "--listed", "target"],
                defect="DIV-HOME-NOT-ABSOLUTE")
    # The script check comes first.
    command("home-relative-and-script", ["target"], [*installed(TWO), *REFUSALS["script"], "--env", "HOME=home", "--still",
                                                     "--discard", "target"])
    command("home-empty", ["target", "--confirm", OF_TWO], [*installed(TWO), "--env", "HOME=", "--listed", "target"])


def marking(name, answer="cat"):
    return f"#!/bin/sh\necho {name} >> ../marks\n{answer}\n"


def program_cases():
    """What a repository's configuration would start must leave no mark."""
    # A second write gives the file another time, so that Git reads it again.
    again = [*write("target/README.md", "a readme\n"), *step("commit"), *step("chmod", "target/README.md", "600"),
             *step("remove", "target/README.md"), *write("target/README.md", "a readme\n")]
    base = [*installed(TWO), *write("target/.gitattributes", "README.md filter=mark\n"), *again]
    clean = "sh -c 'echo clean >> ../marks; cat'"
    # A file with the committed content but another time makes `git status` write the index, which starts
    # post-index-change. Otherwise that depends on the second in which the case was set up.
    written = step("age", "target/.gitattributes")
    configured = {
        "clean": step("git", "config", "filter.mark.clean", clean),
        "clean-required": [*step("git", "config", "filter.mark.clean", clean),
                           *step("git", "config", "filter.mark.required", "true")],
        "process": step("git", "config", "filter.mark.process", "sh -c 'echo process >> ../marks'"),
        "fsmonitor": [*write("target/.git/monitor", marking("fsmonitor", "exit 1")),
                      *step("chmod", "target/.git/monitor", "755"),
                      *step("git", "config", "core.fsmonitor", ".git/monitor")],
        "hooks": [part for hook in ("post-index-change", "pre-commit", "reference-transaction", "post-checkout")
                  for part in (*write(f"target/.git/hooks/{hook}", marking(hook, "exit 0")),
                               *step("chmod", f"target/.git/hooks/{hook}", "755"))] + written,
        "hooks-path": [*write("hooks/post-index-change", marking("hook", "exit 0")),
                       *step("chmod", "hooks/post-index-change", "755"),
                       *step("git", "config", "core.hooksPath", "../hooks"), *written],
        "parameters": [*step("git", "config", "filter.mark.clean", "cat"), "--env",
                       f"GIT_CONFIG_PARAMETERS='filter.mark.clean={clean.replace(chr(39), chr(39) + chr(92) + chr(39) * 2)}'"],
        "home": write("home/.gitconfig", f'[filter "mark"]\n\tclean = "{clean}"\n'),
        "odd-name": [*write("target/.gitattributes", "README.md filter=a=b.c\n"), *again,
                     *step("git", "config", "filter.a=b.c.clean", clean)],
        "mixed-name": [*write("target/.gitattributes", "README.md filter=Mixed.Case\n"), *again,
                       *step("git", "config", "filter.Mixed.Case.clean", clean),
                       *step("git", "config", "filter.Mixed.Case.process", "sh -c 'echo process >> ../marks'"),
                       *step("git", "config", "filter.Mixed.Case.required", "true")],
        "own-attributes": [*write("target/.gitattributes", "\n"), *again,
                           *write("target/.git/info/attributes", "README.md filter=mark\n"),
                           *step("git", "config", "filter.mark.clean", clean)],
    }
    # Of the same size, so that Git has to read it.
    changed = [*step("remove", "target/README.md"), *write("target/README.md", "a README\n")]
    for label, setup in configured.items():
        command(f"starts-no-{label}", ["target"], [*base, *setup, "--still", "--discard", "target"])
        command(f"starts-no-{label}-changed-file", ["target"],
                [*base, *setup, *changed, "--still", "--discard", "target"])
    for label in ("mode", "no-version"):
        command(f"starts-no-fsmonitor-{label}", ["target"],
                [*installed(TWO), *REFUSALS[label], *configured["fsmonitor"], "--still", "--discard", "target"])
    sub = [*installed(TWO), *step("checkout", "sub", "untagged"),
           *step("git", "-c", "protocol.file.allow=always", "submodule", "add", "-q", "../sub", "sub"),
           *step("commit"), *write("target/.git/modules/sub/info/attributes", "tracked filter=mark\n"),
           *step("git", "-C", "sub", "config", "filter.mark.clean", clean.replace("../", "../../")),
           *step("remove", "target/sub/tracked"), *write("target/sub/tracked", "a file\n")]
    kept = ["--still", "--discard", "target", "--discard", "sub"]
    command("starts-no-submodule-filter", ["target"], [*sub, *kept])
    command("submodule-changed", ["target"], [*sub, *write("target/sub/tracked", "other\n"), *kept])
    command("submodule-moved", ["target"],
            [*sub, *step("git", "-C", "sub", "commit", "-q", "--allow-empty", "-m", "next"), *kept])


def preview_cases():
    quiet = ["--still", "--discard", "target"]
    many = ordered(7)
    skipped = [entry("trk", tracked=2), entry("a b"), entry("one")]
    keyed = ITEMS | {"unattended": keeping(5)}
    found = hashlib.sha256(json.dumps(keyed, sort_keys=True, separators=(",", ":")).encode()).hexdigest()
    ordinary = {"schema_version": 1, "sha256": found, "adopted_at": OLD, "policy": keyed,
                "confirmation": f"Adopt the retention policy {found[:12]}."}
    aged = [entry("new", last=NEW), entry("unknown", last=None), entry("old")]
    calls = {
        "settled": installed(ordered(4), thresholds={"finished_items": 3}),
        "cap": installed(many), "exhausted": installed(skipped),
        "exhausted-nothing-eligible": installed([entry("trk", tracked=2)]),
        "nothing-to-do": installed(TWO, thresholds={"finished_items": 9}),
        "nothing-to-lower": installed(TWO, thresholds={"archives": 5}),
        "archived": installed([entry("b"), entry("a", archived=True)]),
        "aged": installed(aged, thresholds={"finished_max_age_days": 30, "finished_folder_mib": 90}),
        "both-mode": installed(TWO, mode="both"),
        "unattended": installed(ordered(6), unattended=keeping(5)),
        "unattended-nothing-to-do": installed([], unattended=keeping(5)),
        "unattended-ordinary-record": [*installed(ordered(6), unattended=keeping(5)), *write(ADOPTION, ordinary),
                                       *step("commit")],
        "untracked-file": [*installed(TWO), *write("target/new.txt", "x")],
        "ignored-mode-bits": [*installed(TWO), *step("git", "config", "core.fileMode", "false")],
    }
    for label, setup in calls.items():
        command(f"preview-{label}", ["target"], [*setup, *quiet])
    command("preview-of-a-quoted-name", ["my 'own' target"],
            [*installed(TWO), *step("move", "target", "my 'own' target"), "--discard", "my 'own' target"])
    command("preview-of-a-quoted-name-not-utf-8", ["b:my 'own' \\xff"],
            [*installed(TWO), *step("move", "target", "b:my 'own' \\xff"), "--discard", "b:my 'own' \\xff"])
    unpacked = [*installed(TWO), *step("unpack", OWN, "release"), "--discard", "release", *quiet]
    command("preview-with-a-release-directory", ["target"], unpacked, before=["--release-dir", "release"])
    command("refused-only-a-release-directory", ["target"], [*unpacked, *step("remove", f"source/{OWN}")],
            before=["--release-dir", "release"])
    command("preview-full-stdout", ["target"], [*installed(TWO), "--full-stdout", *quiet])
    command("preview-closed-stdout", ["target"], [*installed(TWO), "--closed-stdout", *quiet])


def confirmed_cases():
    quiet = ["--still", "--discard", "target"]
    wrong = {
        "wrong": "Run the retention cleanup 000000000000.", "empty": "", "no-sentence": "yes",
        "of-another-plan": right([("item-2", False), ("item-1", False)]),
        "of-one-item": right([("item-1", False)]),
        "of-another-policy": right([("item-1", False), ("item-2", False)], {"finished_items": 2}),
        "of-another-repository": right([("item-1", False), ("item-2", False)], repository="o/other"),
        "mixed": f"{OF_TWO} Run the retention cleanup 000000000000.",
        "of-the-policy": f"Run the retention cleanup {policy_digest({'finished_items': 1})[:12]}.",
        "adoption": OF_TWO.replace("Run the retention cleanup", "Adopt the retention policy"),
        "not-utf-8": f"b:\\xff {OF_TWO[:-1]}",
    }
    for label, text in wrong.items():
        command(f"sentence-{label}", ["target", "--confirm", text], [*installed(TWO), *quiet])
    grown = write("engine.json", {"report": report(ordered(3))})
    command("sentence-old", ["target", "--confirm", OF_TWO], [*installed(TWO), *grown, *quiet])
    old = {"finished_max_age_days": 30}
    two_old, seven_old = [entry("new", last=NEW), *ordered(2)], ordered(7)
    command("sentence-old-after-an-item-aged", ["target", "--confirm", right([("item-1", False), ("item-2", False)], old)],
            [*installed(two_old, thresholds=old),
             *write("engine.json", {"report": report(two_old, generated_at="2026-08-30T00:00:00Z")}), *quiet])
    command("run-by-age", ["target", "--confirm", right([(f"item-{n}", False) for n in range(1, 6)], old)],
            installed([entry("new", last=NEW), *seven_old], thresholds=old))
    command("sentence-nothing-planned", ["target", "--confirm", "x"],
            [*installed(TWO, thresholds={"finished_items": 9}), *quiet])
    for label, text in (("right", OF_TWO), ("double", f"Yes: {OF_TWO} {OF_TWO.upper()}"),
                        ("spaced", OF_TWO.replace(" ", " \n ")), ("among-bytes", f"b:\\xff {OF_TWO} \\xe9")):
        command(f"sentence-{label}", ["target", "--confirm", text], installed(TWO))
    one, five = ordered(1), ordered(5)
    of_five = right([(f"item-{n}", False) for n in range(1, 6)])
    command("run-one", ["target", "--confirm", right([("item-1", False)])], installed(one))
    command("run-first-release", ["target", "--confirm", OF_TWO], installed(TWO, version="2.25.5"))
    command("run-five", ["target", "--confirm", of_five], installed(five))
    whole = [json.dumps(["release", OWN, {"engine": True, "whole_calls": True}]) if '"release"' in word else word
             for word in installed(TWO)]
    command("run-whole-calls", ["target", "--confirm", OF_TWO], whole)
    command("preview-whole-calls", ["target"], whole)
    command("run-five-of-seven", ["target", "--confirm", of_five], installed(ordered(7)))
    command("run-archived", ["target", "--confirm", right([("item-1", True), ("item-2", False)])],
            installed([entry("item-2"), entry("item-1", archived=True)]))
    command("run-unattended-policy", ["target", "--confirm", right(
        [("item-1", False)], policy=ITEMS | {"unattended": keeping(4)})], installed(TWO, unattended=keeping(4)))
    command("run-twice", ["target", "--confirm", OF_TWO],
            [*installed(TWO), "--then", json.dumps(["run", "retention-cleanup", "target", "--confirm", OF_TWO])])
    stops = {"refused": refused(), "failed": {"exit": 1, "stderr": "Traceback\n"}, "unknown-refusal": refused("new_9", "?"),
             "wrong-document": {"stdout": "{}"}}
    for call in ("archive", "verify", "remove"):
        for item in (1, 2, 3, 5):
            command(f"run-stops-at-{call}-{item}", ["target", "--confirm", of_five],
                    installed(five, {f"{call} item-{item}": refused()}))
        for label, answer in stops.items():
            command(f"run-{call}-{label}", ["target", "--confirm", OF_TWO], installed(TWO, {f"{call} item-1": answer}))
    command("run-remove-in-part", ["target", "--confirm", OF_TWO],
            installed(TWO, {"remove item-1": {"before": [["part", "target/docs/reviews/item-1"]], "effect": False,
                                              "signal": 9}}))
    for label, way in (("changed", ["write", POLICY, "{}\n"]), ("removed", ["remove", POLICY]),
                       ("linked", ["link", POLICY, "../../other.json"])):
        command(f"run-policy-{label}", ["target", "--confirm", OF_TWO],
                installed(TWO, {"remove item-1": {"before": [way]}}))
    command("run-policy-changed-at-the-report", ["target", "--confirm", OF_TWO],
            installed(TWO, {"report": {"before": [["write", POLICY, "{}\n"]]}}))
    command("run-own-script-changed", ["target", "--confirm", OF_TWO],
            installed(TWO, {"archive item-1": {"before": [["write", "target/scripts/workflow_retention.py", "x\n"]]}}))
    command("run-full-stdout", ["target", "--confirm", OF_TWO], [*installed(TWO), "--full-stdout"])
    command("run-closed-stdout", ["target", "--confirm", OF_TWO], [*installed(TWO), "--closed-stdout"])
    # The damaged entry is thrown away with a line on stderr. Without it nothing may be removed.
    damaged = [*write(f"cache/{OWN}/SHA256SUMS", "not sums\n"), *write(f"cache/{OWN}/complete", "x\n")]
    command("run-damaged-cache", ["target", "--confirm", OF_TWO], [*installed(TWO), *damaged])
    command("run-full-stderr", ["target", "--confirm", OF_TWO], [*installed(TWO), *damaged, "--full-stderr"])
    command("preview-full-stderr", ["target"], [*installed(TWO), *damaged, "--full-stderr"])
    # So with the line that names a release without a pin (DIV-SNAPSHOT-LEFT).
    lost = ["--full-stderr", "--discard", "tmp"]
    command("run-full-stderr-notice", ["target", "--confirm", OF_TWO], [*installed(TWO), *lost])
    command("refused-full-stderr", ["target", "--confirm", "no"], [*installed(TWO), *lost])
    marks = ["--closing-stdout", "--discard", "close-stdout", "--discard", "closed-stdout"]
    for call in ("report", "archive item-1", "verify item-1", "remove item-1", "archive item-2", "remove item-2"):
        command(f"run-stdout-closes-at-{call.replace(' ', '-')}", ["target", "--confirm", OF_TWO],
                [*installed(TWO, {call: {"before": [["close"]]}}), *marks])
    command("run-stdout-closes-at-a-refusal", ["target", "--confirm", OF_TWO],
            [*installed(TWO, {"verify item-1": refused() | {"before": [["close"]]}}), *marks])
    for call in ("report", *(f"{verb} item-{n}" for n in (1, 2) for verb in ("archive", "verify", "remove"))):
        command(f"interrupted-at-{call.replace(' ', '-')}", ["target", "--confirm", OF_TWO],
                [*installed(TWO, {call: {"before": [["stop"]]}}), "--interruptible"],
                defect="DIV-INTERRUPT-TRACEBACK" if call == "report" else None)


# ------------------------------------------------------------------- the published script

ORIGIN = "https://github.com/octo/example.git"
STATE_FILE = "target/docs/ai-workflow/WORKFLOW_STATE.json"
STORE = "home/.local/share/workflow-archive"
REAL_TWO = right([("item-1", False), ("item-2", False)], {"finished_items": 2}, repository="octo/example")
#: Files whose names a wrong reading of the first would take for one another, and a folder.
NAMES = ["caf\\xe9.md", "caf\\xc3\\xa9.md", "caf\\xef\\xbf\\xbd.md", "caf\\\\udce9.md", "caf.md", "\\xff\\x80/\\xf0\\x9f.md"]


def real(unattended=None):
    """Three review folders that the published script may clean, the oldest with these names. Of six finished items
    the script keeps the three newest, and the policy allows one folder."""
    items = {f"item-{n}": {"phase": "MILESTONE_COMPLETE", "work_item_type": "process", "governing_workflow_version": "2.2",
                           "reviewed_implementation_head": f"{n:040x}", "last_transition": f"2026-01-{n:02}T00:00:00Z"}
             for n in range(1, 7)}
    state = {"schema_version": 1, "active_work_item_id": None, "work_item_type": None, "work_items": items}
    setup = ["--target", "plain", *step("release", OWN, {"engine": "real"}), *step("install", ORACLE, OWN),
             *step("policy", ORACLE, "cleanup", {"finished_items": 2}, unattended), *write(STATE_FILE, state),
             *step("git", "remote", "add", "origin", ORIGIN), *step("commit")]
    for n in (1, 2, 3):
        setup += write(f"target/.ai-review/item-{n}/REVIEW.md", f"review {n}\n")
    for number, name in enumerate(NAMES):
        setup += write(f"b:target/.ai-review/item-1/{name}", f"file {number}\n")
    return [*setup, "--discard", "source", "--discard", "cache", "--listed", "target"]


def later(*parts):
    return ["--then", json.dumps(list(parts))]


def twice(label, setup, *arguments, defect=None):
    """The same run two times."""
    command(f"real-{label}", arguments, [*real(), *setup[0], *later("run", "retention-cleanup", *arguments), *setup[1]],
            defect=defect)


def real_cases():
    confirm, stored = ["--confirm", REAL_TWO], later("stored", STORE)
    twice("names", ([], stored), "target", *confirm)
    twice("target-not-utf-8", (step("move", "target", "b:t\\xe9"), [*stored, *later("move", "b:t\\xe9", "target")]),
          "b:t\\xe9", *confirm)
    twice("store-in-a-folder-not-utf-8", (
        [*step("mkdir", "home/.local/share"), *step("mkdir", "b:s\\xe9"), *step("link", STORE, "b:../../../s\\xe9")],
        [*later("remove", STORE), *later("move", "b:s\\xe9", STORE), *stored]), "target", *confirm)
    # Not a name in a review folder: the report itself holds these.
    twice("home-not-utf-8", ([*step("mkdir", "b:h\\xe9"), "--env", "b:HOME={CWD}/h\\xe9"], []), "target", *confirm,
          defect="DIV-LONE-SURROGATE")
    twice("other-file-in-the-store", (write(f"b:{STORE}/example/caf\\xe9.tar.zst", "x"), ["--discard", "home"]),
          "target", *confirm, defect="DIV-LONE-SURROGATE")


def build():
    FOUND.clear()
    for make in (small_cases, plan_cases, sentence_cases, preflight_cases, run_cases, refusal_cases, home_cases, program_cases,
                 preview_cases, confirmed_cases, real_cases):
        make()
    return {name: json.dumps(spec, indent=1) + "\n" for name, spec in FOUND.items()}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args(argv)
    wanted = build()
    committed = {path.parent.name for path in CASES.glob("m12-*/case.json")}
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
