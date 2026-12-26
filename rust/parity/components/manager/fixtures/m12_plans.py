"""Many policies and reports for the planner, made from a name: the case holds the name only.

`calls(NAME)` is the same list on every machine. `brief` is what a case records of each result.
"""
import hashlib
import json
import random

MIB, MAX = 2 ** 20, 2 ** 63 - 1
KEYS = ("finished_items", "finished_folder_mib", "finished_max_age_days")
#: What a name's letters stand for.
LETTERS = dict(zip("ifa", KEYS))
GENERATED = "2026-06-30T12:00:00Z"
DAYS = ("2026-06-30T12:00:00Z", "2026-06-01T12:00:00Z", "2026-05-31T12:00:00Z", "2026-05-31T11:59:59Z",
        "2026-05-31T12:00:01Z", "2026-01-01T00:00:00Z", "2027-01-01T00:00:00Z", "soon", None)
REFUSED = ("-x", "../a", "a b", "", "Index", "a\nb", "a/b", "é", "report", ".x")
SIZES = (0, 1, MIB - 1, MIB, MIB + 1, 3 * MIB, 40 * MIB)
DIGEST = "0123456789abcdef" * 4


class Pick(random.Random):
    """Only `random()` is promised to stay the same between versions of Python."""

    def of(self, values):
        return values[int(self.random() * len(values))]

    def chance(self, share):
        return self.random() < share

    def below(self, count):
        return int(self.random() * count)


def entry(pick, number, uniform):
    identifier = f"item-{number:02}"
    if pick.chance(0.06):
        identifier = pick.of(REFUSED)
    elif pick.chance(0.03):
        identifier = "item-00"
    found = {"work_item_id": identifier,
             "review_folder": {"present": pick.chance(0.9), "tracked_files": int(pick.chance(0.1)),
                               "bytes": MAX if pick.chance(0.01) else pick.of(SIZES)},
             "archive": {"present": pick.chance(0.25), "readable": pick.chance(0.95)}}
    moment = uniform or pick.of(DAYS)
    if moment is not None:
        found["last_transition"] = moment
    return found


def call(pick, count, keys):
    uniform = pick.of(DAYS[:-1]) if pick.chance(0.2) else None
    finished = [entry(pick, number, uniform) for number in range(count)]
    size = sum(e["review_folder"]["bytes"] for e in finished)
    mib = pick.of((1, 2, 3, 10, 50, max(1, size // MIB), 1_048_576))
    size = pick.of((size, size, size, size, max(0, size - 1), size + 1, 0, mib * MIB, mib * MIB - 1, MAX))
    limits = {"finished_items": pick.of((1, 1, 2, 3, 5, 8, max(1, count), count + 1)), "finished_folder_mib": mib,
              "finished_max_age_days": pick.of((1, 29, 30, 30, 31, 180, 3650))}
    policy = {"schema_version": 1, "mode": pick.of(("cleanup", "both")),
              "thresholds": {key: limits[key] for key in keys} | ({"archives": 1} if pick.chance(0.3) else {})}
    engine = pick.of((0, 1, 3, 3, 3))
    state = {"state": "adopted", "mode": policy["mode"], "policy": policy, "digest": DIGEST}
    if pick.chance(0.4):
        state["unattended"] = {"cleanup": pick.chance(0.8), "prune": False,
                               "keep_recent": pick.of((3, 3, 4, 5, 8, 20)), "ttl_days": 30, "prune_max_per_run": 1}
    report = {"schema_version": 1, "kind": "retention-report", "complete": True, "read_errors": [],
              "repository": "o/r", "archive_dir": "/a", "ttl_days": 30, "keep_recent": engine, "finished": finished,
              "kept_recent": [], "not_finished": [], "removing": [],
              "totals": {"finished": count, "finished_folder_bytes": min(size, MAX), "archives": 0, "prunable": 0}}
    if not pick.chance(0.04):
        report["generated_at"] = GENERATED
    return {"state": state, "report": report, "target": "t", "extra": ["  extra"] if pick.chance(0.2) else []}


def calls(name):
    """`name` is the letters of the thresholds that are set, or `none`."""
    pick = Pick(f"plans {name}")
    keys = [LETTERS[letter] for letter in name if name != "none"]
    return [call(pick, count, keys) for count in range(15) for _ in range(40)]


def brief(results):
    """Of each result the outcome, the number of items and a digest of all of it."""
    shown = []
    for result in results:
        text = json.dumps(result, ensure_ascii=False, separators=(",", ":"))
        shown.append(f"{result['outcome']} {len(result['items'])} of {result['candidates']} "
                     f"{hashlib.sha256(text.encode('utf-8')).hexdigest()[:16]}")
    return shown
