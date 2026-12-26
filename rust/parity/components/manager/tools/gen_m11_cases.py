#!/usr/bin/env python3
"""Write the m11-* cases: `retention_policy.py`.

    gen_m11_cases.py           write every case.json and input tree
    gen_m11_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record`.
"""
import argparse
import hashlib
import json
import shutil
import sys
import tempfile
from pathlib import Path

COMPONENT = Path(__file__).resolve().parent.parent
CASES = COMPONENT / "cases"
sys.path.insert(0, str(COMPONENT.parents[1]))
import parity  # noqa: E402

MODULE, WRAPPERS = "workflow_manager.retention_policy.", "retention_policy_wrappers."
#: The operations whose Python side is the function itself.
DIRECT = {"policy_errors", "check_record", "describe", "describe_unattended", "enforcement_lines", "canonical",
          "digest_of", "serialize_record"}
MISSING = object()
FOUND = {}
TARGET = "target"
FOLDER = TARGET + "/.workflow-manager"
POLICY, RECORD = FOLDER + "/retention-policy.json", FOLDER + "/retention-adoption.json"


def number(text):
    return {"__float__": text}


def case(label, op, *args, files=None, chmod=None, defect=None, normalize=None, python=None):
    name = f"m11-{label}"
    assert name not in FOUND, name
    python = python or (MODULE if op in DIRECT else WRAPPERS) + op
    spec = {
        "id": name,
        "kind": "function",
        "function": {"python": python, "rust_op": op if "." in op else "retention_policy." + op,
                     "rust_shim": ["{RUST_TARGET}/workflow-manager-parity-shim"]},
        "args": list(args),
    }
    for key, value in (("cwd_tree", bool(files)), ("chmod", chmod), ("defect", defect), ("normalize", normalize)):
        if value:
            spec[key] = value
    FOUND[name] = (spec, files or {})


def changed(base, **changes):
    """A copy of `base` with keys set, or removed when the value is MISSING."""
    return {key: value for key, value in {**base, **changes}.items() if value is not MISSING}


def digest(policy):
    text = json.dumps(policy, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
    return hashlib.sha256(text.encode()).hexdigest()


def ordinary(policy):
    return f"Adopt the retention policy {digest(policy)[:12]}."


def unattended(policy):
    return f"Adopt the unattended retention policy {digest(policy)[:12]}."


THRESHOLDS = {"finished_items": 10, "finished_folder_mib": 500, "archives": 20, "prunable_archives": 5}
GOOD = {"schema_version": 1, "mode": "both", "thresholds": THRESHOLDS}
SETTINGS = {"cleanup": True, "prune": True, "keep_recent": 5, "ttl_days": 30, "prune_max_per_run": 3}
KEYED = changed(GOOD, unattended=SETTINGS)
OTHER = changed(GOOD, thresholds={"archives": 21})
AGED = changed(GOOD, thresholds={"finished_max_age_days": 30, **THRESHOLDS})
STAMP = "2026-11-18T10:00:00Z"


def record(policy, confirmation=None, **changes):
    return changed({"schema_version": 1, "sha256": digest(policy), "adopted_at": STAMP,
                    "confirmation": ordinary(policy) if confirmation is None else confirmation, "policy": policy},
                   **changes)


# ------------------------------------------------------------------ the schema

def schema():
    def errors(label, policy):
        case(f"errors-{label}", "policy_errors", policy)

    def settings(label, **changes):
        errors(f"unattended-{label}", changed(GOOD, unattended=changed(SETTINGS, **changes)))

    case("constants", "constants")
    for mode in ("off", "notify", "cleanup", "both"):
        errors(f"mode-{mode}", changed(GOOD, mode=mode))
        errors(f"no-thresholds-{mode}", {"schema_version": 1, "mode": mode})
        errors(f"unattended-mode-{mode}", changed(KEYED, mode=mode))
    for label, value in {"list": [1], "null": None, "text": "x", "empty": {}, "true": True, "nan": number("nan")}.items():
        errors(f"is-{label}", value)
    for label, value in {"two": 2, "zero": 0, "negative": -1, "true": True, "float": number("1.0"), "text": "1", "null": None,
                         "missing": MISSING, "long": 10 ** 60}.items():
        errors(f"schema-{label}", changed(GOOD, schema_version=value))
    for label, value in {"upper": "BOTH", "space": "off ", "empty": "", "null": None, "integer": 1, "list": ["off"],
                         "dict": {"off": 1}, "missing": MISSING, "escape": "x\x1b[31m" + "y" * 100}.items():
        errors(f"mode-{label}", changed(GOOD, mode=value))
        errors(f"unattended-mode-{label}", changed(KEYED, mode=value))
    for label, value in {"list": [1], "null": None, "empty": {}, "false": False}.items():
        errors(f"thresholds-{label}", changed(GOOD, thresholds=value))
    tops = {"finished_items": 100000, "finished_folder_mib": 1048576, "finished_max_age_days": 3650,
            "archives": 100000, "prunable_archives": 100000}
    errors("thresholds-lowest", changed(GOOD, thresholds=dict.fromkeys(tops, 1)))
    errors("thresholds-highest", changed(GOOD, thresholds=tops))
    errors("thresholds-zero", changed(GOOD, thresholds=dict.fromkeys(tops, 0)))
    errors("thresholds-above", changed(GOOD, thresholds={key: top + 1 for key, top in tops.items()}))
    errors("thresholds-types", changed(GOOD, thresholds={
        "archives": True, "finished_items": number("10.0"), "prunable_archives": "10", "finished_folder_mib": None,
        "finished_max_age_days": [10]}))
    errors("thresholds-long", changed(GOOD, thresholds={"archives": 10 ** 60, "finished_items": -10 ** 60}))
    errors("thresholds-unknown", changed(GOOD, thresholds={"Archives": 1, "ttl_days": 3, "it's": 1, "archives": 1}))
    for label, days in {"highest": 3650, "above": 3651, "true": True, "float": number("1.5"), "text": "30"}.items():
        errors(f"age-only-{label}", {"schema_version": 1, "mode": "cleanup", "thresholds": {"finished_max_age_days": days}})
    errors("age-only-above-off", {"schema_version": 1, "mode": "off", "thresholds": {"finished_max_age_days": 3651}})
    errors("unknown-keys", changed(GOOD, extra=1, Mode="off", **{"\u00e9\u2028": 1, "k" * 41: 1}))
    errors("all", {"zz": 1, "schema_version": 2, "mode": "x", "thresholds": {"a": 1, "archives": 0}, "unattended": 1,
                   "aa": 1})
    settings("valid")
    for key in SETTINGS:
        settings(f"no-{key}", **{key: MISSING})
        settings(f"{key}-one", **{key: 1})
        settings(f"{key}-true", **{key: True})
    for key, (low, high) in {"keep_recent": (3, 100000), "ttl_days": (14, 3650), "prune_max_per_run": (1, 100)}.items():
        settings(f"{key}-lowest", **{key: low})
        settings(f"{key}-highest", **{key: high})
        settings(f"{key}-below", **{key: low - 1})
        settings(f"{key}-above", **{key: high + 1})
        settings(f"{key}-float", **{key: number(f"{low}.0")})
    settings("neither", cleanup=False, prune=False)
    settings("neither-half", cleanup=False, prune=0)
    settings("cleanup-only", prune=False)
    settings("prune-only", cleanup=False)
    settings("types", cleanup="true", prune=None, keep_recent="5", ttl_days=None, prune_max_per_run=[5])
    settings("types-other", cleanup=number("1.0"), prune=0, keep_recent=False, ttl_days={}, prune_max_per_run=0)
    settings("unknown", Prune=True, **{"\n": 1})
    for label, value in {"null": None, "list": [], "empty": {}, "true": True}.items():
        errors(f"unattended-is-{label}", changed(GOOD, unattended=value))

    for label, value in {"at-limit": "x" * 38, "over-limit": "x" * 39, "quotes": "'\"" * 30, "wide": "\U0001f600" * 60,
                         "escapes": "\n\x7f\u00a0\u200b\ue000\\" * 9, "list": list(range(20)), "list-short": [None, True],
                         "dict": {"a": {"b'": [number("1e+16")]}}, "integer": 10 ** 50}.items():
        case(f"shown-{label}", "retention.shown", value, python="workflow_manager.retention.shown")


# ------------------------------------------------------- digests and sentences

def digests():
    odd = {"b": [1, number("1.0"), True, None, -0, number("-0.0"), 10 ** 40, number("1e+16"), number("nan"), number("-inf")],
           "a": {"\uffff": 1, "\U0001f600": 2, "Z": {}, "": []}, "\u00e9\u2028": "\"\\/\x00\x1f\x7f\b\f\n\r\t\u20ac"}
    for label, value in {"good": GOOD, "reordered": dict(reversed(GOOD.items())), "unattended": KEYED, "odd": odd, "age": AGED,
                         "empty": {}}.items():
        case(f"canonical-{label}", "canonical", value)
        case(f"digest-{label}", "digest_of", value)
        case(f"serialize-{label}", "serialize_record", value)
    for label, value in {"full": digest(GOOD), "short": "abc", "empty": "", "wide": "\u00e9" * 14}.items():
        case(f"sentences-{label}", "sentences", value)

    name, plain, auto = digest(GOOD), ordinary(GOOD), unattended(GOOD)
    short, wrong = name[:12], ordinary(OTHER)
    texts = {
        "plain": plain, "unattended": auto, "both": plain + " " + auto, "twice": plain + plain, "empty": "",
        "no-sentence": "yes please", "other-digest": wrong, "right-and-wrong": plain + " " + wrong,
        "wrong-and-right": wrong + plain, "unattended-and-wrong": auto + " " + unattended(OTHER),
        "no-full-stop": plain[:-1], "short-prefix": plain[:-2] + ".", "long-prefix": plain[:-1] + "a.",
        "wrong-then-malformed": plain + " " + wrong[:-1], "space-before-stop": plain[:-1] + " .",
        "whole-digest": f"Adopt the retention policy {name}.", "words-around": f"I agree: \u00ab{plain}\u00bb thanks",
        "joined-before": "re" + plain, "joined-after": plain + "x", "upper": plain.upper(),
        "spacing": f"Yes:   ADOPT\n the\t Retention\r\npolicy  {short.upper()}. thanks",
        "unicode-spaces": f"adopt\u00a0the\u2003retention\u3000policy\u2028{short}.",
        "control-spaces": f"adopt\x1cthe\x1dretention\x1epolicy\x1f{short}.", "next-line": f"adopt\x85the\x0bretention\x0cpolicy {short}.",
        "zero-width": f"adopt\u200bthe retention policy {short}.", "bom": f"adopt the retention policy\ufeff {short}.",
        "dotted-i": plain.replace("i", "\u0130"), "dotless-i": plain.replace("i", "\u0131"),
        "long-s": plain.replace("p", "\u1e57", 1), "fullwidth-digits": f"Adopt the retention policy {''.join(chr(ord(c) + 0xfee0) for c in short)}.",
        "arabic-digits": "Adopt the retention policy \u0660" + short[1:] + ".", "fullwidth-stop": plain[:-1] + "\uff0e",
        "sigma": "\u03a3\u0391\u03a3 " + plain, "prefix-twice": "Adopt the retention policy " + plain,
        "null": None, "integer": 1, "list": [plain], "dict": {plain: 1},
    }
    for label, value in texts.items():
        case(f"holds-{label}", "holds", value, name)
        if label not in ("sigma", "zero-width", "bom", "integer", "dict"):
            case(f"record-says-{label}", "check_record", record(GOOD, value))
    case("holds-no-digest", "holds", plain, "")
    case("holds-short-digest", "holds", plain, short)
    keyed = {"ordinary": ordinary(KEYED), "unattended": unattended(KEYED), "both": ordinary(KEYED) + unattended(KEYED),
             "unattended-and-wrong": unattended(KEYED) + ordinary(GOOD), "ordinary-and-wrong": ordinary(KEYED) + auto,
             "neither": "yes", "null": None}
    for label, value in keyed.items():
        case(f"record-keyed-{label}", "check_record", record(KEYED, value))


# ------------------------------------------------------------------ the record

def records():
    def check(label, value):
        case(f"record-{label}", "check_record", value)

    good = record(GOOD)
    check("good", good)
    for label, value in {"list": [], "null": None, "text": "x", "empty": {}}.items():
        check(f"is-{label}", value)
    for key in good:
        check(f"no-{key}", changed(good, **{key: MISSING}))
        check(f"{key}-null", changed(good, **{key: None}))
    check("unknown-key", changed(good, Policy=1, **{"\x1b": 2}))
    check("unknown-and-missing", changed(good, extra=1, sha256=MISSING, schema_version=2))
    for label, value in {"two": 2, "true": True, "float": number("1.0"), "text": "1"}.items():
        check(f"schema-{label}", changed(good, schema_version=value))
    for label, value in {"zeros": "0" * 64, "upper": digest(GOOD).upper(), "short": digest(GOOD)[:12], "integer": 1,
                         "other": digest(OTHER)}.items():
        check(f"sha256-{label}", changed(good, sha256=value))
    check("policy-other", changed(good, policy=OTHER))
    check("policy-invalid", changed(good, policy=changed(GOOD, mode="x", extra=1), sha256="x", confirmation="x"))
    check("policy-text", changed(good, policy="x"))
    check("all", {"policy": GOOD, "confirmation": unattended(GOOD), "adopted_at": 1, "sha256": 1, "schema_version": 0})
    # The record of `room` more letters is as large as the limit.
    room = 16384 - len(json.dumps(good, indent=2)) - 1
    check("at-limit", record(GOOD, ordinary(GOOD) + "x" * room))
    check("over-limit", record(GOOD, ordinary(GOOD) + "x" * (room + 1)))
    check("over-limit-escaped", record(GOOD, ordinary(GOOD) + "\u00e9" * (room // 6 + 1)))
    check("over-limit-and-stamp", record(GOOD, ordinary(GOOD) + "x" * room, adopted_at="x"))

    for label, value in {
            "good": STAMP, "newline": STAMP + "\n", "no-z": STAMP[:-1], "lower-z": STAMP[:-1] + "z", "lower-t": STAMP.replace("T", "t"),
            "space": STAMP.replace("T", " "), "offset": STAMP[:-1] + "+00:00", "fraction": STAMP[:-1] + ".0Z",
            "arabic-digit": "\u0662" + STAMP[1:], "month-0": "2026-00-01T00:00:00Z", "month-13": "2026-13-01T00:00:00Z",
            "day-0": "2026-01-00T00:00:00Z", "day-31": "2026-04-31T00:00:00Z", "leap": "2024-02-29T00:00:00Z",
            "no-leap": "2026-02-29T00:00:00Z", "february-30": "2026-02-30T00:00:00Z", "century": "1900-02-29T00:00:00Z", "leap-century": "2000-02-29T00:00:00Z",
            "hour-24": "2026-01-01T24:00:00Z", "last-second": "2026-12-31T23:59:59Z", "minute-60": "2026-01-01T00:60:00Z",
            "second-60": "2026-01-01T00:00:60Z", "second-61": "2016-12-31T23:59:61Z", "nines": "2026-99-99T99:99:99Z",
            "year-0": "0000-01-01T00:00:00Z", "year-1": "0001-01-01T00:00:00Z", "year-999": "0999-02-28T00:00:00Z",
            "year-9999": "9999-12-31T23:59:59Z", "short": "2026-1-01T00:00:00Z", "week": "2026-W01-1T00:00:00Z",
            "empty": "", "integer": 20261118, "null": None}.items():
        case(f"timestamp-{label}", "is_timestamp", value, python=MODULE + "_is_timestamp")


# --------------------------------------------------------------------- reading

def written(value):
    raw = isinstance(value, (bytes, str)) or "symlink" in value
    return value if raw else json.dumps(value)


def tree(policy=None, adoption=None, **more):
    files = {POLICY: policy, RECORD: adoption, TARGET + "/README.md": "x\n"}
    return {path: written(value) for path, value in files.items() if value is not None} | more


def loading():
    def load(label, policy=None, adoption=None, target=TARGET, more=None, **options):
        case(f"load-{label}", "load", target, files=tree(policy, adoption, **more or {}), **options)

    good, keyed = record(GOOD), record(KEYED, unattended(KEYED))
    load("absent")
    load("file-missing", None, good)
    load("not-adopted", GOOD)
    load("adopted", GOOD, good)
    off = {"schema_version": 1, "mode": "off"}
    load("adopted-off", off, record(off))
    for mode in ("notify", "cleanup"):
        policy = changed(GOOD, mode=mode)
        load(f"not-adopted-{mode}", policy)
        load(f"adopted-{mode}", policy, record(policy))
    load("unattended-invalid", changed(GOOD, unattended=changed(SETTINGS, ttl_days=13)))
    load("adopted-reordered", dict(reversed(GOOD.items())), good)
    load("adopted-unattended", KEYED, keyed)
    load("adopted-ordinary-only", KEYED, record(KEYED))
    load("adopted-both-sentences", KEYED, record(KEYED, ordinary(KEYED) + unattended(KEYED)))
    load("changed", OTHER, good)
    load("changed-key-added", KEYED, good)
    load("changed-key-removed", GOOD, keyed)
    load("invalid-beside-record", "{", good)
    load("record-invalid", GOOD, changed(good, sha256="0" * 64, adopted_at="x"))

    start = '{"schema_version":1,"mode":"off"'
    texts = {
        "empty": "", "blank": " \n", "null": "null", "open": "{", "list": "[]", "trailing-comma": start + ",}", "extra": start + "} x",
        "single-quotes": "{'a': 1}", "bad-escape": '{"a": "\\x"}', "control": '{"a": "\n"}', "crlf": '{\r\n"a": 1\r\n"b"}',
        "bom": "\ufeff" + start + "}", "not-utf8": b'{"a": "\xff"}', "surrogate-bytes": b'{"a": "\xed\xa0\x80"}',
        "utf16": (start + "}").encode("utf-16"), "nul": start + "}\0", "duplicate": start + ',"mode":"off"}',
        "duplicate-escaped": start + ',"mod\\u0065":"off"}', "duplicate-nested": start + ',"thresholds":{"archives":1,"archives":2}}',
        "duplicate-unattended": json.dumps(KEYED).replace('"prune":', '"cleanup": false, "prune":'),
        "duplicate-before-error": '[{"a":1,"b":1,"a":1,"b":1}, }', "error-before-duplicate": '{"a":1,"a":2',
        "duplicate-odd": '{"\\n\u00e9' + "k" * 40 + '":1,"\\n\u00e9' + "k" * 40 + '":2}',
        "nan": start + ',"thresholds":{"archives":NaN}}', "infinity": "Infinity", "minus-infinity": "[-Infinity]",
        "constant-in-text": '{"NaN\\"Infinity": "-Infinity"}', "constant-before-error": "[NaN}", "error-before-constant": "[1 NaN]",
        "constant-as-key": "{NaN: 1}", "constant-after-value": "1 NaN", "constant-after-minus": "[--Infinity]",
        "constant-after-open-duplicate": '{"a":1,"a":NaN}', "duplicate-before-constant": '[{"a":1,"a":2}, "\u00e9", NaN]',
        "constant-after-lines": '[1,\n"\u00e9", NaN]', "constant-lower": "[nan]", "overflow": start + ',"thresholds":{"archives":1e999}}',
        "float": '{"schema_version":1.0,"mode":"off"}', "minus-zero": '{"schema_version":-0,"mode":"off"}',
        "leading-zero": '{"schema_version":01,"mode":"off"}', "digits": '{"schema_version":' + "9" * 4000 + ',"mode":"off"}',
        "surrogate": '{"schema_version":1,"mode":"off\\ud800"}', "surrogate-key": '{"\\udfff":1}', "surrogate-pair": '{"\\ud83d\\ude00":1}',
        "surrogate-then-error": '["\\ud800",]', "surrogate-then-constant": '["\\ud800", NaN]',
        "surrogate-then-duplicate": '["\\ud800", {"a":1,"a":1}]', "deep-496": "[" * 496 + "]" * 496,
        "deep-497": "[" * 497 + "]" * 497, "deep-dict-496": '{"a":' * 496 + "1" + "}" * 496, "deep-dict-497": '{"a":' * 497 + "1" + "}" * 497,
        "deep-empty-dict-497": '{"a":' * 496 + "{}" + "}" * 496, "deep-1500": "[" * 1500 + "]" * 1500, "deep-open": "[" * 4000,
        "at-limit": start + "}" + " " * (4096 - len(start) - 1), "over-limit": start + "}" + " " * (4096 - len(start)),
        "over-limit-invalid": "x" * 5000,
    }
    for label, text in texts.items():
        load(f"policy-{label}", text)
    for label in ("empty", "list", "duplicate", "nan", "bom", "not-utf8", "surrogate", "deep-496", "deep-497"):
        load(f"record-{label}", GOOD, texts[label])
    load("record-digits", GOOD, '{"schema_version": ' + "9" * 4301 + "}")
    load("record-over-limit", GOOD, " " * 16385)
    load("record-at-limit", GOOD, json.dumps(good) + " " * (16384 - len(json.dumps(good))))
    load("record-deep-1500", GOOD, "[" * 1500 + "]" * 1500)
    load("record-deep-duplicate", GOOD, '[{"a":1,"a":2},' + "[" * 1500 + "]" * 1501)
    load("record-late-duplicate", GOOD, "[" * 1500 + '{"a":1,"a":2}' + "]" * 1500, defect="DIV-POLICY-DEEP-PROBLEM")
    load("policy-surrogate-key-duplicate", '{"\\ud800":1,"a":1,"a":2}', defect="DIV-POLICY-SURROGATE-KEY")

    real = "elsewhere/real.json"
    load("policy-link", {"symlink": "../../" + real}, more={real: json.dumps(GOOD)})
    load("policy-link-dangling", {"symlink": "none"})
    load("record-link", GOOD, {"symlink": "../../" + real}, more={real: json.dumps(good)})
    load("record-link-dangling", GOOD, {"symlink": "none"})
    load("record-link-alone", None, {"symlink": "none"})
    load("policy-directory", more={POLICY + "/x": "x"})
    load("record-directory", GOOD, more={RECORD + "/x": "x"})
    link = {FOLDER: {"symlink": "../elsewhere"}, TARGET + "/README.md": "x"}
    case("load-folder-link", "load", TARGET, files=link | {"elsewhere/retention-policy.json": json.dumps(GOOD)})
    case("load-folder-link-dangling", "load", TARGET, files=link)
    case("load-folder-is-file", "load", TARGET, files={FOLDER: "x"})
    case("load-target-link", "load", "link", files=tree(GOOD, good) | {"link": {"symlink": TARGET}})
    case("load-target-loop", "load", "loop", files={"loop": {"symlink": "loop"}})
    load("target-missing", GOOD, target="none")
    load("target-is-file", GOOD, target=POLICY)
    load("target-spelled", GOOD, target="./target/.//../target/")
    load("target-long", GOOD, target="x" * 300)
    load("target-nul", GOOD, target="tar\0get")
    load("policy-unreadable", GOOD, good, chmod={POLICY: "0o000"})
    load("record-unreadable", GOOD, good, chmod={RECORD: "0o000"})
    load("folder-unsearchable", GOOD, good, chmod={FOLDER: "0o000"})


# -------------------------------------------------------------------- adoption

TIMES = [{"name": "utc-now", "where": "stdout:$.adopted_at"}, {"name": "utc-now", "where": f"file:{RECORD}:$.adopted_at"}]


def adoption():
    def adopt(label, policy, text, before=None, target=TARGET, more=None, written=False, **options):
        case(f"adopt-{label}", "adopt", target, text, files=tree(policy, before, **more or {}),
             normalize=TIMES if written else None, **options)

    for label, target in {"absent": TARGET, "spelled": "./target//.", "quoted": "it's a target"}.items():
        case(f"usable-{label}", "usable_policy", target, files={TARGET + "/x": "x"})
    case("usable-good", "usable_policy", TARGET, files=tree(GOOD))
    case("usable-record-refused", "usable_policy", TARGET, files=tree(GOOD, "x"))
    case("usable-record-only", "usable_policy", TARGET, files=tree(None, "x"))
    case("usable-one-problem", "usable_policy", TARGET, files=tree(changed(GOOD, mode="nope")))
    case("usable-six-problems", "usable_policy", TARGET, files=tree(dict.fromkeys("abcd", 1)))

    plain, auto = ordinary(GOOD), unattended(KEYED)
    adopt("good", GOOD, plain, written=True)
    adopt("unattended", KEYED, auto, written=True)
    adopt("words", GOOD, f"Yes:   ADOPT\n the  Retention policy {digest(GOOD)[:12].upper()}. \u00e9\U0001f600\x7f", written=True)
    adopt("twice", GOOD, plain + " " + plain, written=True)
    adopt("replaces", GOOD, plain, record(OTHER), written=True)
    adopt("replaces-refused-record", GOOD, plain, "x" * 20000, written=True)
    adopt("record-unreadable", GOOD, plain, "x", chmod={RECORD: "0o000"}, written=True)
    adopt("odd-order", dict(reversed(GOOD.items())), plain, written=True)
    refused = {"empty": "", "no-sentence": "yes please", "other-digest": ordinary(OTHER), "right-and-wrong": plain + " " + ordinary(OTHER),
               "no-full-stop": plain[:-1], "long-prefix": plain[:-1] + "a.", "unattended-sentence": unattended(GOOD),
               "unattended-other": unattended(OTHER), "mixed": plain + unattended(GOOD), "over-limit": plain + " x" * 16384}
    for label, text in refused.items():
        adopt(f"refused-{label}", GOOD, text)
    for label, text in {"ordinary": ordinary(KEYED), "ordinary-other": plain, "mixed": auto + ordinary(KEYED), "neither": "yes",
                        "wrong": unattended(GOOD), "right-and-wrong": auto + unattended(GOOD),
                        "over-limit": auto + "\u00e9" * 4000}.items():
        adopt(f"keyed-refused-{label}", KEYED, text)
    adopt("no-file", None, plain)
    adopt("invalid-file", "{", plain)
    adopt("record-link", GOOD, plain, {"symlink": "../README.md"})
    adopt("record-link-dangling", GOOD, plain, {"symlink": "none"})
    adopt("record-directory", GOOD, "", more={RECORD + "/x": "x"})
    adopt("quoted-target", GOOD, "", target="it's a target", more={"it's a target": {"symlink": TARGET}})
    case("adopt-mode", "adopted_mode", TARGET, plain, files=tree(GOOD), normalize=TIMES[1:])

    # `apply` alone: what it is given is no longer what the files say.
    held = {"state": "not-adopted", "policy": GOOD, "digest": digest(GOOD)}

    def direct(label, fields, text, files, target=TARGET, **options):
        case(f"apply-{label}", "apply", target, fields, text, files=files, **options)

    direct("policy-gone", held, plain, {FOLDER + "/x": "x"}, normalize=TIMES)
    direct("folder-link", held, plain, {FOLDER: {"symlink": "../elsewhere"}, "elsewhere/x": "x"})
    direct("folder-link-before-record", held, "", {FOLDER: {"symlink": "../elsewhere"}, "elsewhere/retention-adoption.json/x": "x"})
    direct("folder-is-file", held, plain, {FOLDER: "x"})
    direct("target-long", held, plain, tree(GOOD), target="x" * 300)
    direct("target-nul", held, plain, tree(GOOD), target="tar\0get")
    direct("folder-unsearchable", held, plain, tree(GOOD), chmod={FOLDER: "0o000"})
    direct("folder-missing-refused", held, "", {TARGET + "/x": "x"})
    direct("no-policy", {"state": "absent"}, plain, tree(GOOD))
    direct("digest-of-another", changed(held, digest=digest(OTHER)), ordinary(OTHER), tree(GOOD))
    direct("invalid-policy", changed(held, policy=changed(GOOD, extra=1)), plain, tree(GOOD))
    # `..` after a link: the temporary file goes where the path leads as text, the record where the system finds it.
    direct("target-up-from-link", held, plain, normalize=[TIMES[0], {"name": "utc-now", "where": f"file:real/{RECORD}:$.adopted_at"}],
           files=tree(GOOD) | {"link": {"symlink": "real/sub"}, "real/sub/x": "x", f"real/{FOLDER}/x": "x"}, target="link/../target")


# -------------------------------------------------------------------- printing

def printing():
    settings = {"both": SETTINGS, "cleanup": changed(SETTINGS, prune=False), "prune": changed(SETTINGS, cleanup=False)}
    case("describe-unattended-neither", "describe_unattended", changed(SETTINGS, cleanup=False, prune=False))
    for label, value in settings.items():
        case(f"describe-unattended-{label}", "describe_unattended", value)
        case(f"enforcement-{label}", "enforcement_lines", value)
    ages = {"finished_max_age_days": 30}
    for label, value in {"good": GOOD, "none": {"mode": "off"}, "empty": {"thresholds": {}}, "age": {"thresholds": ages},
                         "order": {"thresholds": ages | dict(reversed(THRESHOLDS.items()))}}.items():
        case(f"describe-{label}", "describe", value)
    targets = {"plain": "/t", "relative": "a//b/.", "empty": "", "space": "a b", "quote": "it's", "accent": "\u00e9",
               "safe": "%+,-./09:=@AZ_az", "tilde": "~/x", "newline": "a\nb", "dollar": "$HOME;*"}
    for label, target in targets.items():
        case(f"command-{label}", "adopt_command", target)
        case(f"paths-{label}", "paths", target)
    states = ("absent", "file-missing", "invalid", "not-adopted", "record-invalid", "changed", "adopted")
    for state in states:
        case(f"step-{state}", "step_for", state, "/a b")
        problems = {"state": state, "problems": ["a problem", "p2"]}
        held = {"policy": KEYED, "digest": digest(KEYED), "adopted_at": STAMP}
        if state != "adopted":
            case(f"block-{state}", "block", problems, "/t")
        case(f"block-{state}-keyed", "block", problems | held, "/a b")
        case(f"lines-{state}", "unattended_lines", problems | held, "/a b")
        case(f"lines-{state}-adopting", "unattended_lines", problems | held, "/a b", True)
        if state in ("not-adopted", "changed", "adopted"):
            kept = changed(KEYED, unattended=changed(SETTINGS, prune=False))
            case(f"lines-{state}-without-prune", "unattended_lines", problems | held | {"policy": kept}, "/a b")
    for count in (0, 5, 6, 12):
        case(f"block-problems-{count}", "block", {"state": "invalid", "problems": [f"p{i}" for i in range(count)]}, "/t")
    for mode in ("off", "cleanup", "both"):
        case(f"block-adopted-{mode}", "block", {"state": "adopted", "mode": mode, "policy": changed(GOOD, mode=mode),
                                                "digest": digest(GOOD), "adopted_at": STAMP}, "/t")
    for label, value in settings.items():
        held = {"state": "adopted", "mode": "both", "policy": changed(GOOD, unattended=value), "digest": digest(GOOD),
                "adopted_at": STAMP, "unattended": value}
        case(f"block-adopted-unattended-{label}", "block", held, "/t")
        case(f"lines-authorised-{label}", "unattended_lines", held, "/t", True)
    case("lines-no-key", "unattended_lines", {"state": "not-adopted", "policy": GOOD}, "/t")
    case("lines-no-policy", "unattended_lines", {"state": "invalid"}, "/t")


def write(folder):
    for name, (spec, files) in FOUND.items():
        target = folder / name
        shutil.rmtree(target / "input", ignore_errors=True)
        target.mkdir(parents=True, exist_ok=True)
        (target / "case.json").write_text(json.dumps(spec, indent=2, ensure_ascii=False) + "\n", "utf-8")
        if files:
            parity.store_tree(target / "input", files)


def contents(folder):
    """Every generated file below `folder`: a link's target or the bytes."""
    found = {}
    for case_folder in folder.glob("m11-*"):
        for path in [case_folder / "case.json", *(case_folder / "input").rglob("*")]:
            if path.is_symlink():
                found[path.relative_to(folder)] = path.readlink()
            elif path.is_file():
                found[path.relative_to(folder)] = path.read_bytes()
    return found


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true")
    options = parser.parse_args()
    for group in (schema, digests, records, loading, adoption, printing):
        group()
    if not options.check:
        write(CASES)
        return 0
    with tempfile.TemporaryDirectory() as folder:
        write(Path(folder))
        ours, committed = contents(Path(folder)), contents(CASES)
    different = sorted({str(path) for path in ours.keys() | committed.keys() if ours.get(path) != committed.get(path)})
    print("\n".join(different) or f"{len(FOUND)} cases are as generated")
    return 1 if different else 0


if __name__ == "__main__":
    sys.exit(main())
