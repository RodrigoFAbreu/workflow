"""Many reports for the prune selection, made from a name: the case holds the name only.

`calls(NAME)` is the same list on every machine, as JSON arguments with a float spelled as
`py_call.py` reads it. `brief` is what a case records of each result.
"""
import hashlib
import json

from m12_plans import DIGEST, Pick

TTL = 30
MOMENTS = ("2026-01-01T00:00:00Z", "2026-01-01T00:00:00Z", "2026-02-01T00:00:00Z", "2025-12-31T23:59:59Z", "",
           "\uffff", "\U00010000", "\ue000", "z", "Z")
REFUSED = ("-x", "../a", "a b", "", "Index", "a\nb", "a/b", "é", "runtime", "archive", ".x", "a" * 65)


def number(text):
    return {"__float__": text}


WRONG = (None, True, False, 0, 1, "", "x", [], {}, ["x"], {"x": 1}, number("1.5"), number("nan"), number("inf"))
AGES = (TTL - 1, TTL, TTL + 1, TTL + 1, 90, 90, 365, 2 ** 63, 2 ** 64, 2 ** 64 + 1, 10 ** 40, -1, -(2 ** 70), 0)


def archive(pick, count, odd):
    item = f"item-{pick.below(count + 2):02}"
    found = {"work_item_id": pick.of(REFUSED) if pick.chance(0.07) else item,
             "item": "finished" if pick.chance(0.85) else pick.of(("open", "recent", "unknown", "Finished", "")),
             "age_days": pick.of(AGES) if pick.chance(0.4) else TTL + 1 + pick.below(40),
             "modified": pick.of(MOMENTS), "prunable": pick.chance(0.5), "name": f"{item}.tar.zst", "bytes": 1}
    for key in ("work_item_id", "item", "age_days", "modified"):
        if pick.chance(odd):
            if pick.chance(0.3):
                del found[key]
            else:
                found[key] = pick.of(WRONG)
    return pick.of(WRONG) if pick.chance(odd / 2) else found


def folder(pick, number_of, odd):
    review = {"present": pick.chance(0.15), "tracked_files": 0, "bytes": 0}
    if pick.chance(odd):
        review = pick.of(({}, {"present": 0}, {"present": None}, {"present": "false"}, {"present": number("0.0")}, *WRONG))
    found = {"work_item_id": f"item-{number_of:02}", "review_folder": review}
    if pick.chance(odd / 3):
        del found["review_folder"]
    return pick.of(WRONG) if pick.chance(odd / 3) else found


def call(pick, count, odd):
    finished = [folder(pick, n, odd) for n in range(count + 2) if not pick.chance(0.08)]
    finished += [folder(pick, pick.below(count + 2), odd) for _ in range(pick.of((0, 0, 0, 1, 2)))]
    report = {"repository": pick.of(("o/r", "é/漢", 'a"b\\c')), "finished": finished,
              "archives": [archive(pick, count, odd) for _ in range(count)]}
    kind = pick.below(8)
    if kind < 3:
        report["removing"] = [f"item-{pick.below(count + 2):02}" for _ in range(kind)]
    elif kind == 3 and odd:
        report["removing"] = pick.of((*WRONG, 5, number("2.5"), "item-01 item-02", {"item-01": None}, [["item-01"], 7]))
    if pick.chance(odd / 4):
        report[pick.of(("finished", "archives"))] = pick.of((*WRONG, "ab", {"item-01": 1}))
    if pick.chance(odd / 4):
        del report[pick.of(("finished", "archives", "repository"))]
    ttl = pick.of((TTL, TTL, TTL, 14, 3650))
    cap = pick.of((1, 2, 3, 5, max(1, count), 100))
    return {"report": report, "digest": DIGEST, "root": "/r",
            "unattended": {"cleanup": True, "prune": True, "keep_recent": 3, "ttl_days": ttl, "prune_max_per_run": cap}}


def calls(name):
    """`name` is `tidy`, reports as the engine writes them, or `odd`, with wrong types in every place."""
    pick = Pick(f"prune {name}")
    return [call(pick, count, 0.12 if name == "odd" else 0) for count in range(16) for _ in range(60)]


def brief(results):
    """Of each result how it ended, the numbers and a digest of all of it."""
    shown = []
    for result in results:
        text = json.dumps(result, ensure_ascii=False, separators=(",", ":"))
        found = result.get("json")
        words = f"{len(found['entries'])} and {found['capped']}, {len(found['skipped'])} skipped" if found else \
            result["exception"]
        shown.append(f"{words} {hashlib.sha256(text.encode('utf-8')).hexdigest()[:16]}")
    return shown
