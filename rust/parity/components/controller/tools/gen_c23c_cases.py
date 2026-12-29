#!/usr/bin/env python3
"""Write the c23c-* cases: the command `usage`, all its forms, as whole commands.

    gen_c23c_cases.py           write every case.json and input/scene.json
    gen_c23c_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record`. `adapters/cli_usage_wrappers.py` makes the scenes and
says what a run holds.
"""
import argparse
import json
import sys
from datetime import datetime, timezone
from pathlib import Path

COMPONENT = Path(__file__).resolve().parent.parent
CASES = COMPONENT / "cases"
START = ["{PYTHON}", "{COMPONENT}/adapters/cli_usage_wrappers.py", "scene.json"]
PYTHON = ["--pythonpath", "{ORACLE}", "--", "{PYTHON}", "-s", "-S", "-B", "-P", "{COMPONENT}/adapters/cli_usage_clock.py"]
RUST = ["--", "{RUST_TARGET}/workflow-controller-parity-cli"]
FOUND = {}

NOW, HOUR, DAY = 1767323045.0, 3600, 86400
#: The first seconds of 9999-12-31 and of 0001-01-02.
LAST_DAY, SECOND_DAY = 253402214400, -62135510400
FIVE, WEEKLY = "five_hour", "weekly"
SETTINGS = "home/.config/workflow-controller/settings.json"
RECORD = "rt/usage.json"
USAGE = ["usage"]
CHECK, WAIT = ["usage", "--check"], ["usage", "--wait"]
RESERVE = [*CHECK, "--reserve"]
PAUSES = {"pauses": True}


#: Slow cases: each gets a limit of its own (`../test_limits.py`).
LIMITED = frozenset((
    "check-caps",
))


def case(label, note, runs, common=None, defect=None):
    name = f"c23c-{label}"
    assert name not in FOUND, name
    spec = {"id": name, "kind": "cli", "note": note, "cwd_tree": True,
            "argv": {"python": [*START, *PYTHON], "rust": [*START, *RUST]}}
    if defect:
        spec["defect"] = defect
    if label in LIMITED:
        spec["timeout"] = 300
    runs = [{"note": note, **run} for note, run in runs.items()]
    FOUND[name] = spec, {"common": common or {}, "runs": runs}


def both(*words):
    return [list(words), ["--json", *words]]


def later(seconds):
    return {"later": seconds}


def token(letter):
    """A token of a scene's own record."""
    return letter * 32


# ------------------------------------------------------------------ usage.json

def reading(percent, ends_in, provider="claude", window=FIVE, seen=0.0, source="test"):
    return {"provider": provider, "window": window, "percent": percent, "resets_at": NOW + ends_in,
            "observed_at": NOW + seen, "source": source}


def windows(five=None, weekly=None, provider="claude", five_in=HOUR, weekly_in=3 * DAY, seen=0.0):
    found = {}
    if five is not None:
        found[FIVE] = reading(five, five_in, provider, FIVE, seen)
    if weekly is not None:
        found[WEEKLY] = reading(weekly, weekly_in, provider, WEEKLY, seen)
    return {provider: found}


def held(amount=8, weekly=1, provider="claude", made=-600, ends_in=6600, start=10, five_in=HOUR, weekly_in=3 * DAY, **more):
    """A reservation."""
    five_at, weekly_at = (None if at is None else NOW + at for at in (five_in, weekly_in))
    return {"provider": provider, "role": None, "model": None, "repository": None, "run_id": None, "job_id": None,
            "created_at": NOW + made, "renewed_at": NOW + made, "expires_at": NOW + ends_in, "rolled_over": 0,
            FIVE: {"amount": amount, "start": start, "window_resets_at": five_at},
            WEEKLY: {"amount": weekly, "start": 1, "window_resets_at": weekly_at},
            "baseline": {FIVE: {"start": start, "window_resets_at": five_at}, WEEKLY: {"start": 1, "window_resets_at": weekly_at}},
            **more}


def lapsed(**more):
    return {**held(made=-9000, ends_in=-1800, **more), "reason": "expired", "lapsed_at": NOW - 1800}


def spent(five, weekly=1, provider="claude", role="plan", model="m", at=-900, **more):
    """An entry of the ledger."""
    return {"id": "x", "provider": provider, "role": role, "model": model, "repository": None, "run_id": None,
            "started_at": NOW + at - 60, "finished_at": NOW + at, "start_window_resets_at": NOW + HOUR,
            "end_window_resets_at": NOW + HOUR, FIVE: five, WEEKLY: weekly, "five_hour_after_reset": None,
            "weekly_after_reset": None, "reserved_five_hour": 8, "reserved_weekly": 1, "charged": five or 8,
            "delta": "unknown" if five is None else "measured", **more}


def record(readings=None, reservations=None, lapsed=None, ledger=(), settled=None, run=None, repository=None):
    return {RECORD: {"version": 2, "readings": readings or {}, "reservations": reservations or {}, "lapsed": lapsed or {},
                     "ledger": list(ledger), "settled": settled or {},
                     "spend": {"run": run or {}, "repository": repository or {}}}}


def settings(notifications=None, **usage):
    groups = {"usage": usage, "notifications": notifications}
    return {SETTINGS: {name: values for name, values in groups.items() if values}}


def rollout(five, weekly, five_in=HOUR, name="a", at="2026-01-02T03:00:00Z", home="home/.codex"):
    event = {"timestamp": at, "type": "event_msg", "payload": {"type": "token_count", "rate_limits": {
        "primary": {"used_percent": five, "window_minutes": 300, "resets_at": int(NOW + five_in)},
        "secondary": {"used_percent": weekly, "window_minutes": 10080, "resets_at": int(NOW + 3 * DAY)}}}}
    return {f"{home}/sessions/2026/01/02/rollout-{name}.jsonl": json.dumps(event) + "\n"}


def limit_event(five, weekly=None, five_in=HOUR):
    lines = []
    for window, percent, ends_in in ((FIVE, five, five_in), ("seven_day", weekly, 3 * DAY)):
        if percent is not None:
            lines.append({"type": "rate_limit_event", "rate_limit_info": {
                "rateLimitType": window, "utilization": percent / 100, "resetsAt": int(NOW + ends_in), "status": "allowed"}})
    return "".join(json.dumps(line) + "\n" for line in lines)


LOW = windows(10, 1)
#: 80% with a forecast of 8% reaches the threshold of 85%.
FULL = windows(80, 1)


# -------------------------------------------------------------------- the view

def view_cases():
    see = both(*USAGE)
    case("view-nothing", "Nothing is known: no record, an empty folder, no folder, and how the runtime root is found.", {
        "no record": {"calls": see},
        "no runtime root": {"sh": "rm -r rt", "calls": see},
        "one provider": {"calls": [*both(*USAGE, "--provider", "claude"), *both(*USAGE, "--provider", "codex"),
                                   [*USAGE, "--provider", "all"], [*USAGE, "--json"], [*USAGE, "--outcome", "ok"]]},
        "a runtime root that is a file": {"sh": "rm -r rt; echo x > rt", "calls": [*see, CHECK, [*USAGE, "--renew", "x"]]},
        "from the environment": {"calls": [
            {"args": CHECK, "runtime_dir": False, "env": {"WORKFLOW_CONTROLLER_HOME": "$root/rt2"}},
            {"args": CHECK, "runtime_dir": False, "env": {"XDG_STATE_HOME": "$root/state"}},
            {"args": CHECK, "runtime_dir": False}, {"sh": "find rt2 state home -name 'usage*' | sort"}]},
    })
    case("view-windows", "Each window with its percent, its reset, its age and its source.", {
        "both providers": {"files": {**record(windows(30, 10, seen=-90)), **rollout(12, 4)}},
        "windows that have ended": {"files": record({**windows(99, 98, five_in=-60, weekly_in=-1), **windows(7, None, "codex")})},
        "one that ends now": {"files": record(windows(40, five_in=0))},
        "fractions": {"files": record(windows(12.5, 13.5, five_in=100.75, seen=-59.9))},
        "whole numbers": {"files": record({"claude": {FIVE: {"provider": "claude", "window": FIVE, "percent": 2, "resets_at": 1767330000,
                                                             "observed_at": 1767320000, "source": "test"}}})},
        "seen in the future": {"files": record(windows(30, seen=500))},
        "no time and no source": {"files": record({"claude": {FIVE: {"percent": 30, "resets_at": NOW + 9}, WEEKLY: {
            "percent": 3, "resets_at": NOW + 9, "observed_at": None, "source": None}}})},
        "beyond the calendar": {"files": record({"claude": {FIVE: {**reading(95, 0), "resets_at": 253402300799},
                                                            WEEKLY: {**reading(5, 0), "resets_at": -253402300799, "observed_at": -253402300799}}}),
                                "calls": [*see, CHECK, {"args": USAGE, "env": {"TZ": "XYZ-13"}}, {"args": CHECK, "env": {"TZ": "XYZ-13"}}]},
        "the ends of the calendar": {"files": record({
            "claude": {FIVE: {**reading(1, 0), "resets_at": LAST_DAY - 1}, WEEKLY: {**reading(1, 0), "resets_at": LAST_DAY}},
            "codex": {FIVE: {**reading(1, 0, "codex"), "resets_at": SECOND_DAY - 1},
                      WEEKLY: {**reading(1, 0, "codex"), "resets_at": SECOND_DAY}}}),
            "calls": [USAGE, {"args": USAGE, "env": {"TZ": "XYZ-13"}}]},
        "another zone": {"files": record(LOW), "calls": [{"args": USAGE, "env": {"TZ": "EST5EDT,M3.2.0,M11.1.0"}}]},
        "other thresholds": {"files": {**record({**LOW, **windows(1, 1, "codex")}), **settings(
            pause_at_percent=50, weekly_pause_at_percent=60, codex_pause_at_percent=70, codex_weekly_pause_at_percent=80)}},
    }, {"calls": see})
    many = {token("a"): held(role="plan", model="opus", repository="/r", run_id="r1", job_id="c23c-j"),
            token("b"): held(12.5, 2.5), token("c"): held(provider="codex", role="review", model="gpt"),
            "short": held(role="", model="", repository="", run_id="")}
    case("view-reservations", "The reservations, those that ended since and those that lapsed before.", {
        "live and lapsed": {"files": record(LOW, many, {token("d"): lapsed(role="é" * 3), token("e"): lapsed(provider="codex")})},
        "one ends now": {"files": record(LOW, {token("a"): held(ends_in=0), token("b"): held(ends_in=0.5)})},
        "a window has ended": {"files": record(windows(3, 1, five_in=4 * HOUR), {token("a"): held(five_in=-60)})},
        "given up after a week": {"files": record(LOW, {token("a"): held(made=-9 * DAY, ends_in=-8 * DAY, run_id="r1")})},
    }, {"calls": see})
    ledger = [spent(6), spent(8, 3), spent(None), spent(3, None), spent(40, 2, role="b"), spent(4, 1, model="a"),
              spent(5, role=None, model=None), spent(9, provider="codex", role="review", model="gpt"),
              spent(77, at=-31 * DAY, role="old"), spent(None, None, role="unknown")]
    case("view-forecasts", "What a job of each role and model takes, by the jobs that were measured.", {
        "several groups": {"files": record(ledger=ledger)},
        "of one role": {"files": record(ledger=ledger), "calls": both(*USAGE, "--role", "plan", "--model", "m")},
        "of an unknown role": {"files": record(ledger=ledger), "calls": both(*USAGE, "--role", "nobody")},
        "more than twenty": {"files": record(ledger=[spent(50)] * 3 + [spent(2)] * 20)},
        "other defaults": {"files": {**record(), **settings(default_job_percent=11, codex_default_job_percent=12)}},
    }, {"calls": see})
    ours = {"repository": "$root/repo", "run_id": "r1"}
    spend = {"run": {"claude": {"r1": {"charged": 12.5, "updated_at": NOW - 60}}},
             "repository": {"claude": {"$root/repo": {"charged": 20, "window_resets_at": NOW + HOUR}},
                            "codex": {"$root/repo": {"charged": 9, "window_resets_at": NOW - 1}}}}
    named = [*USAGE, "--repo", "repo", "--run-id", "r1"]
    case("view-caps", "What a run and a repository spent, and their caps.", {
        "spent and outstanding": {"files": record(LOW, {token("a"): held(**ours)}, {token("b"): lapsed(**ours)}, **spend)},
        "with caps": {"files": {**record(LOW, {token("a"): held(**ours)}, **spend), **settings(
            run_cap_percent=30, repository_cap_percent=40, codex_run_cap_percent=50, codex_repository_cap_percent=60)}},
        "caps of the options": {"files": record(LOW, **spend), "calls": both(*named, "--usage-cap", "21", "--usage-codex-cap", "22")},
        "from below the repository": {"files": record(LOW, **spend), "sh": "mkdir repo/below",
                                      "calls": [{"args": [*USAGE, "--repo", "."], "cwd": "repo/below"},
                                                {"args": [*USAGE, "--repo", ""], "cwd": "repo"}]},
        "no repository": {"calls": [*both(*USAGE, "--repo", "."), [*CHECK, "--repo", "missing"]]},
        "empty names": {"files": record(LOW, **spend), "calls": both(*USAGE, "--run-id", "", "--role", "")},
        "names with odd letters": {"files": record(LOW), "calls": both(*USAGE, "--run-id", "é\n\"x\"", "--role", "ß")},
    }, {"calls": both(*named)})


# --------------------------------------------------------------------- --check

def check_cases():
    ask = both(*CHECK)
    case("check-go", "There is room. In text only `go` or the token is on stdout.", {
        "a reading": {"files": record(LOW)},
        "no reading": {},
        "one window": {"files": record(windows(10))},
        "just below": {"files": record(windows(76.9, 93.9))},
        "windows that have ended": {"files": record(windows(99, 99, five_in=-1, weekly_in=0))},
        "with a repository and a run": {"files": record(LOW), "calls": both(*CHECK, "--repo", "repo", "--run-id", "r1")},
        "codex": {"files": {**record(FULL), **rollout(10, 4)}, "calls": both(*CHECK, "--provider", "codex")},
        "another codex home": {"files": rollout(90, 4, home="other"),
                               "calls": [{"args": [*CHECK, "--provider", "codex"], "env": {"CODEX_HOME": "$root/other"}},
                                         [*CHECK, "--provider", "codex"]]},
        "caps that nobody named": {"files": {**record(LOW), **settings(run_cap_percent=5, repository_cap_percent=5)}},
    }, {"calls": ask})
    case("check-reserve", "A go that keeps the forecast for the caller.", {
        "text": {"files": record(LOW), "calls": [[*RESERVE, "--role", "r", "--model", "m", "--repo", "repo", "--run-id", "r1"], USAGE]},
        "JSON": {"files": record(LOW), "calls": [["--json", *RESERVE], ["--json", *USAGE, "--provider", "claude"]]},
        "codex": {"files": rollout(10, 4), "calls": [[*RESERVE, "--provider", "codex"]]},
        "nothing is known": {"calls": [RESERVE]},
        "other lengths": {"files": {**record(LOW), **settings(reservation_seconds=60, default_job_percent=20)}, "calls": [RESERVE]},
        "no room": {"files": record(FULL), "calls": [RESERVE, ["--json", *RESERVE]]},
        "room for one": {"files": record(windows(70)), "calls": [RESERVE, RESERVE, ["--json", *RESERVE]]},
        "three at once": {"files": record(windows(70)), "calls": [{"changes": False, "sh":
            "for n in 1 2 3; do (./controller usage --check --reserve > out$n 2> err$n; echo $? >> codes) & done; wait; sort codes; "
            "cat out? | wc -w; grep -h stopped err?; grep -c expires_at rt/usage.json"}]},
        "it lapses and is given up": {"files": {**record(LOW), **settings(reservation_seconds=60)}, "calls": [
            [*RESERVE, "--run-id", "r1"], later(600), CHECK, later(8 * DAY), CHECK, [*USAGE, "--release", "$token1"], [*USAGE, "--run-id", "r1"]]},
        "nobody reads the token": {"files": record(LOW), "calls": [{"args": RESERVE, "stdout": "full"}, {"args": RESERVE, "stdout": "closed"}]},
    })
    case("check-hold", "A window is full: exit code 17 with the time of its end.", {
        "five hours": {"files": record(FULL)},
        "a week": {"files": record(windows(10, 94))},
        "both, the later end counts": {"files": record(windows(80, 99))},
        "exactly the threshold": {"files": record(windows(77))},
        "through reservations": {"files": record(windows(50), {token("a"): held(15), token("b"): held(12)})},
        "through a forecast": {"files": record(windows(50), ledger=[spent(40, role="big")]),
                               "calls": [CHECK, *both(*CHECK, "--role", "big", "--model", "m")]},
        "nothing to wait for": {"files": {**record(windows(10, five_in=-5)), **settings(pause_at_percent=5)}},
        "codex, from the files of its home": {"files": {**record(LOW), **rollout(80, 4)},
                                             "calls": [*both(*CHECK, "--provider", "codex"), CHECK]},
        "codex, a week": {"files": record(windows(10, 99, "codex")), "calls": [CHECK, [*CHECK, "--provider", "codex"]]},
        "codex, nothing to wait for": {"files": {**record(windows(1, None, "codex", five_in=-5)), **settings(codex_pause_at_percent=5)},
                                       "calls": both(*CHECK, "--provider", "codex")},
        "its own threshold": {"files": {**record(windows(15)), **rollout(15, 4), **settings(codex_pause_at_percent=20)},
                              "calls": [CHECK, [*CHECK, "--provider", "codex"]]},
    }, {"calls": ask})
    run = ["--run-id", "r1", "--usage-cap", "10"]
    repo = ["--repo", "repo"]
    ours = {"repository": "$root/repo", "run_id": "r1"}
    spend = {"repository": {"claude": {"$root/repo": {"charged": 20, "window_resets_at": NOW + 2 * HOUR}}}}
    codex = ["--provider", "codex"]
    case("check-caps", "A run or a repository has spent what it may: no wait helps.", {
        "a run": {"files": record(LOW, run={"claude": {"r1": {"charged": 5, "updated_at": NOW}}}), "calls": both(*CHECK, *run)},
        "a run with open work": {"files": record(LOW), "calls": [[*RESERVE, *run], *both(*CHECK, *run), [*CHECK, "--run-id", "r2",
                                                                                                         "--usage-cap", "10"]]},
        "a repository, its window known": {"files": {**record(LOW, **spend), **settings(repository_cap_percent=20)}, "calls": both(*CHECK, *repo)},
        "a repository, only its spending known": {"files": {**record(**spend), **settings(repository_cap_percent=20)},
                                                 "calls": both(*CHECK, *repo)},
        "a repository, no window known": {"files": {**record(reservations={token("a"): held(five_in=None, **ours)}),
                                                    **settings(repository_cap_percent=10)}, "calls": both(*CHECK, *repo)},
        "two reservations of a repository": {"files": {**record(LOW), **settings(repository_cap_percent=20)}, "sh": "git init -q other", "calls": [
            [*RESERVE, *repo], [*RESERVE, *repo], [*RESERVE, *repo], [*CHECK, "--repo", "other"], CHECK]},
        "a repository with lapsed work": {"files": {**record(LOW, lapsed={token("a"): lapsed(**ours)}), **settings(repository_cap_percent=12)},
                                          "calls": both(*CHECK, *repo)},
        "a cap before a full window": {"files": record(FULL), "calls": [[*CHECK, "--run-id", "r1", "--usage-cap", "5"]]},
        "codex": {"files": {**record(), **rollout(10, 4), **settings(codex_repository_cap_percent=3)}, "calls": [
            [*CHECK, *codex, "--run-id", "r1", "--usage-codex-cap", "5"], [*CHECK, *codex, *repo], [*CHECK, *codex, *run]]},
    })
    case("check-off", "The budget is off: nothing is evaluated or reserved, whatever the record says.", {
        "a full window": {"files": {**record(FULL), **settings(enabled=False)}, "calls": [*both(*CHECK), RESERVE, WAIT, USAGE]},
        "a damaged record": {"files": {RECORD: "{", **settings(enabled=False)}, "calls": [RESERVE, USAGE]},
        "no repository": {"files": settings(enabled=False), "calls": [[*CHECK, "--repo", "missing"]]},
    })


# ---------------------------------------------------------------------- --wait

def script(text):
    """What happens in the next pause."""
    return {"sh": f"cat > clock/next <<'END'\n{text}\nEND"}


#: The first notice was sent. Its line comes from the sender beside the command, that of a duplicate from the command itself.
SENT = "\nuntil grep -q '\"sent\"' rt/notifications.jsonl 2> /dev/null; do sleep 0.01; done"


def refill(percent, ends_in, then="", **more):
    text = json.dumps(record(windows(percent, five_in=ends_in, seen=1), **more)[RECORD])
    return script(f"cat > rt/usage.json <<'RECORD'\n{text}\nRECORD{then}")


def wait_cases():
    short = {**record(windows(80, five_in=5)), **settings(resume_grace_seconds=1)}
    case("wait", "Waiting for the end of a window, in pauses of a second, and asking again after it.", {
        "it goes on": {"files": short, "calls": [WAIT, PAUSES]},
        "JSON": {"files": short, "calls": [["--json", *WAIT], PAUSES]},
        "with a token": {"files": short, "calls": [[*WAIT, "--reserve", "--run-id", "r1", "--repo", "repo"], PAUSES]},
        "there is room": {"files": record(LOW), "calls": [WAIT, PAUSES, ["--json", *WAIT, "--reserve"]]},
        "a fraction": {"files": {**record(windows(80, five_in=2.25)), **settings(resume_grace_seconds=0)}, "calls": [WAIT, PAUSES]},
        "held again": {"files": short, "calls": [refill(90, 15), WAIT, PAUSES]},
        "held again for too long": {"files": {**short, **settings(resume_grace_seconds=1, max_wait_seconds=12)},
                                    "calls": [refill(90, 15), WAIT, PAUSES]},
        "held again by a cap": {"files": {**short, **settings(resume_grace_seconds=1, repository_cap_percent=9)}, "calls": [
            refill(90, 15, repository={"claude": {"$root/repo": {"charged": 5, "window_resets_at": NOW + HOUR}}}),
            [*WAIT, "--repo", "repo"], PAUSES]},
        "another worker is done": {"files": {**record(windows(70, five_in=20), {token("a"): held(10, five_in=20)}),
                                             **settings(resume_grace_seconds=1)},
                                   "calls": [script(f"./controller usage --release {token('a')} --outcome not_started"),
                                             [*WAIT, "--reserve"], PAUSES]},
        "codex": {"files": {**rollout(80, 4, five_in=5), **settings(resume_grace_seconds=1)}, "calls": [[*WAIT, "--provider", "codex"], PAUSES]},
        "the record is damaged meanwhile": {"files": short, "calls": [script("echo '{' > rt/usage.json"), WAIT, PAUSES]},
    })
    case("wait-too-long", "A wait that is longer than it may be, or that has no end, is no wait.", {
        "over the limit": {"files": {**record(FULL), **settings(max_wait_seconds=60)}, "calls": [*both(*WAIT), PAUSES]},
        "exactly the limit": {"files": {**record(windows(80, five_in=5)), **settings(resume_grace_seconds=1, max_wait_seconds=6)},
                              "calls": [WAIT, PAUSES]},
        "a second over": {"files": {**record(windows(80, five_in=6)), **settings(resume_grace_seconds=1, max_wait_seconds=6)},
                          "calls": [WAIT, PAUSES]},
        "a cap": {"calls": [[*WAIT, "--usage-cap", "5", "--run-id", "r1"], PAUSES]},
        "nothing to wait for": {"files": {**record(windows(10, five_in=-5)), **settings(pause_at_percent=5)}, "calls": [WAIT, PAUSES]},
        "codex": {"files": {**rollout(80, 4), **settings(max_wait_seconds=60)}, "calls": [[*WAIT, "--provider", "codex"]]},
    })
    stopped = {"when": "test -e clock/blocked", "then": "INT"}
    case("wait-interrupted", "A Ctrl-C in a pause ends the wait with one line and 130, and nothing is reserved.", {
        "text": {"files": short, "calls": [{"sh": "touch clock/block"}, {"args": [*WAIT, "--reserve"], **stopped}, PAUSES]},
        "JSON": {"files": short, "calls": [{"sh": "touch clock/block"}, {"args": ["--json", *WAIT], **stopped}]},
        "in another zone": {"files": short, "calls": [{"sh": "touch clock/block"},
                                                      {"args": WAIT, "env": {"TZ": "EST5EDT,M3.2.0,M11.1.0"}, **stopped}]},
    })


# --------------------------------------------------------- --renew and --release

def release_cases():
    ours = {"role": "plan", "model": "m", "repository": "$root/repo", "run_id": "r1"}
    mine = {token("a"): held(**ours)}
    release = [*USAGE, "--release", token("a")]
    again = [*both(*release), USAGE]
    case("release", "A reservation is charged once, by what the windows say since it was made.", {
        "measured": {"files": record(windows(15, 2), mine), "calls": [release, *again]},
        "measured, as JSON": {"files": record(windows(15.25, 2), mine), "calls": [["--json", *release]]},
        "no newer reading": {"files": record(windows(10, 1, seen=-900), mine), "calls": [release, *both(*CHECK, "--role", "plan", "--model", "m")]},
        "no reading": {"files": record(reservations=mine), "calls": [release]},
        "after a reset": {"files": record(windows(3, 2, five_in=6 * HOUR), {token("a"): held(five_in=-60, **ours)}), "calls": [release]},
        "lapsed": {"files": record(windows(14, 1), lapsed={token("a"): lapsed(**ours)}), "calls": [["--json", *release]]},
        "lapsed just now": {"files": record(windows(14, 1), {token("a"): held(ends_in=-1, **ours)}), "calls": [release]},
        "nothing was started": {"files": record(LOW, mine), "calls": [[*release, "--outcome", "not_started"], [*release, "--outcome", "not_started"]]},
        "nothing was started, as JSON": {"files": record(LOW, mine), "calls": [["--json", *release, "--outcome", "not_started"]]},
        "it was given up": {"files": record(LOW, {token("a"): held(made=-9 * DAY, ends_in=-8 * DAY, **ours)}), "calls": [release]},
        "codex": {"files": {**record(LOW, {token("a"): held(provider="codex", **ours)}), **rollout(16, 5)}, "calls": [release]},
        "only the one that is named": {"files": record(windows(15, 2), {**mine, token("b"): held(**ours), token("c"): lapsed()}), "calls": [release]},
        "made by this program": {"files": record(LOW), "calls": [[*RESERVE, "--run-id", "r1"], later(120), [*USAGE, "--release", "$token1"],
                                                                 [*USAGE, "--release", "$token1"], [*USAGE, "--renew", "$token1"]]},
    })
    case("release-unknown", "A token that nobody holds changes nothing: exit code 1.", {
        "text": {"files": record(LOW, mine), "calls": [[*USAGE, "--release", "nobody"], [*USAGE, "--release", "nobody", "--outcome", "not_started"]]},
        "JSON": {"files": record(LOW, mine), "calls": [["--json", *USAGE, "--release", "nobody"]]},
        "empty": {"files": record(LOW, mine), "calls": [[*USAGE, "--release", ""], [*USAGE, "--release="]]},
        "the first letters of one": {"files": record(LOW, mine), "calls": [[*USAGE, "--release", "aaaaaaaa"], [*USAGE, "--release", token("A")]]},
        "no record": {"calls": [[*USAGE, "--release", "nobody"]]},
    })

    def stream(text):
        return {"files": {**record(LOW, mine), "s.jsonl": text}, "sh": f"touch -d @{int(NOW) + 60} s.jsonl"}
    read = [*release, "--stream", "s.jsonl"]
    case("release-stream", "The readings of the worker's own stream, from its first event to its last.", {
        "two readings": {**stream(limit_event(10, 1) + limit_event(19, 2)), "calls": [read]},
        "it started above the reservation's reading": {**stream(limit_event(12, 1) + limit_event(19, 2)), "calls": [["--json", *read]]},
        "it started below it": {**stream(limit_event(4, 1) + limit_event(6, 1)), "calls": [read]},
        "one window": {**stream(limit_event(None, 3)), "calls": [read]},
        "no reading": {**stream('{"type":"result"}\nno json\n'), "calls": [read]},
        "empty": {**stream(""), "calls": [read]},
        "another window": {**stream(limit_event(10) + limit_event(2, five_in=6 * HOUR)), "calls": [read]},
        "missing": {"files": record(LOW, mine), "calls": [[*release, "--stream", "$root/absent"], [*release, "--stream", "repo"],
                                                          [*release, "--stream", ""], ["--json", *release, "--stream", "absent"]]},
        "a link to nothing": {"files": record(LOW, mine), "sh": "ln -s gone s.jsonl", "calls": [read]},
        "of a codex worker": {"files": {**record(LOW, {token("a"): held(provider="codex")}), "s.jsonl": limit_event(3)}, "calls": [
            read, [*read, "--outcome", "not_started"]]},
        "of nobody": {**stream(limit_event(3)), "calls": [[*USAGE, "--release", "nobody", "--stream", "s.jsonl"]]},
        "nothing was started": {**stream(limit_event(30)), "calls": [[*read, "--outcome", "not_started"]]},
    })
    renew = [*USAGE, "--renew", token("a")]
    case("renew", "A reservation is kept longer, and one that lapsed is live again.", {
        "live": {"files": record(LOW, mine), "calls": both(*renew)},
        "lapsed": {"files": record(LOW, lapsed={token("a"): lapsed(**ours)}), "calls": [renew, CHECK]},
        "lapsed, as JSON": {"files": record(LOW, lapsed={token("a"): lapsed()}), "calls": [["--json", *renew]]},
        "lapsed just now": {"files": record(LOW, {token("a"): held(ends_in=0), token("b"): held(ends_in=-5)}), "calls": [renew]},
        "its window has ended": {"files": record(windows(3, five_in=4 * HOUR), {token("a"): held(five_in=-60)}), "calls": [renew]},
        "another length": {"files": {**record(LOW, {token("a"): held(provider="codex")}), **settings(reservation_seconds=100)}, "calls": [renew]},
        "again and again": {"files": {**record(windows(70, five_in=7 * HOUR)), **settings(reservation_seconds=100)}, "calls": [
            RESERVE, later(60), [*USAGE, "--renew", "$token1"], later(60), [*USAGE, "--renew", "$token1"], CHECK, later(100), CHECK]},
        "accounted": {"files": record(LOW, settled={token("a"): NOW - 5}), "calls": both(*renew)},
        "unknown": {"files": record(LOW, {token("b"): held()}), "calls": [*both(*USAGE, "--renew", "nobody"), [*USAGE, "--renew", ""], renew]},
        "the budget is off": {"files": {**record(LOW, mine), **settings(enabled=False)}, "calls": [renew, release]},
    })


# -------------------------------------------------------------- jobs and errors

def job(name, base="finished", letter="a", accounting="open", figures=None, **more):
    block = {"token": token(letter), "provider": "claude", "accounting": accounting, **(figures or {})}
    return {name: {"base": base, "set": {"usage": {"json": block}, **{key.replace("__", "."): value for key, value in more.items()}}}}


def job_cases():
    pending = {"five_hour_end": 17, "weekly_end": 2, "end_window_resets_at": NOW + HOUR, "weekly_end_resets_at": NOW + 3 * DAY,
               "five_hour_first": 10, "five_hour_first_resets_at": NOW + HOUR, "weekly_first": 1,
               "weekly_first_resets_at": NOW + 3 * DAY, "end_observed_at": NOW - 30}
    bound = {token(letter): held(job_id=f"c23c-{letter}", run_id="r1") for letter in "abcdef"}
    jobs = {**job("c23c-a", accounting="pending", figures=pending), **job("c23c-b", letter="b"),
            **job("c23c-c", "launched", letter="c"), **job("c23c-d", "planned", letter="d", status="INTERRUPTED"),
            **job("c23c-e", letter="e", accounting="done")}
    files = record(LOW, bound, {token("9"): lapsed(job_id="c23c-gone")})
    odd = {**job("c23c-a", accounting="pending", figures=pending)}
    case("jobs", "The view and the gate first charge the jobs that ended without it, several at once.", {
        "the view": {"records": jobs, "files": files, "calls": [USAGE, ["--json", *USAGE]]},
        "a check": {"records": jobs, "files": files, "calls": [CHECK]},
        "a wait": {"records": jobs, "files": files, "calls": [[*WAIT, "--reserve"]]},
        "a renewal and a release leave them": {"records": jobs, "files": files, "calls": [
            [*USAGE, "--renew", token("c")], [*USAGE, "--release", token("c")]]},
        "a job file that cannot be read": {"files": {**record(LOW, {token("a"): held(job_id="c23c-a")}), "rt/jobs/c23c-a.json": "{"},
                                           "calls": [USAGE]},
        "the room comes from a job that ended": {"records": odd, "files": record(windows(60, 1), {token("a"): held(20, job_id="c23c-a")}),
                                                 "calls": [CHECK]},
    })
    forms = [USAGE, ["--json", *USAGE], CHECK, WAIT, [*USAGE, "--renew", token("a")], [*USAGE, "--release", token("a")]]
    case("damaged", "A usage record or settings that cannot be read end every form with exit code 20.", {
        "no JSON": {"files": {RECORD: "{"}},
        "a newer version": {"files": {RECORD: {"version": 3}}},
        "a list": {"files": {RECORD: []}},
        "a missing section": {"files": {RECORD: {"version": 2, "readings": {}}}, "calls": [USAGE, CHECK]},
        "a folder": {"sh": "mkdir rt/usage.json", "calls": [USAGE, CHECK]},
        "settings": {"files": {SETTINGS: {"usage": {"pause_at_percent": 0}}}, "calls": forms},
        "another settings file": {"files": {**record(FULL), "mine.json": {"usage": {"enabled": False}}}, "calls": [["--settings", "mine.json", *CHECK]]},
    }, {"calls": forms})
    holder = "mkdir -p rt; : > rt/usage.lock; exec python3 -c 'import fcntl, os, time; f = os.open(\"rt/usage.lock\", os.O_RDWR); " \
             "fcntl.flock(f, 2); print(\"ready\", flush=True); time.sleep(300)'"
    waits = "ls -l /proc/$pid:command/fd 2>/dev/null | grep -q \"$root/rt/usage.lock\""
    case("lock", "Another process holds the lock of the usage record: a command waits for it.", {
        f"Ctrl-C: {' '.join(args)}": {"files": record(LOW, mine_of("a")), "processes": {"h": {"sh": holder}},
                                      "calls": [{"args": args, "when": waits, "then": "INT"}]}
        for args in (CHECK, RESERVE, [*USAGE, "--renew", token("a")], [*USAGE, "--release", token("a")], USAGE)
    } | {"it is released": {"files": record(LOW), "processes": {"h": {"sh": holder, "ends": True}},
                            "calls": [{"args": CHECK, "when": waits, "then": "kill -KILL $pid:h"}]}})
    case("output", "Output that nobody reads or that takes nothing.", {
        "the view": {"files": record(LOW), "calls": [{"args": args, "stdout": how} for how in ("closed", "full") for args in both(*USAGE)]},
        "the gate": {"files": record(LOW), "calls": [{"args": args, "stdout": "full"} for args in both(*CHECK)]},
    })


def mine_of(letter):
    return {token(letter): held()}


# --------------------------------------------------------------------- the hub

def notice_cases():
    on = {f"usage_{name}": {"enabled": True} for name in ("paused", "resumed", "released", "reservation_expired")}
    every = {"events": {"events": on}}
    short = record(windows(80, five_in=5))
    two = {token("a"): held(ends_in=-5, run_id="r1", repository="$root/repo", job_id="c23c-gone"),
           token("b"): held(ends_in=-5, run_id="r2", repository="$root/repo", job_id="c23c-gone")}
    case("notices", "What a SignalHub is told: a pause, its end, a release and a reservation that lapsed.", {
        "a pause and its end": {"files": {**short, **settings(every, resume_grace_seconds=1)}, "calls": [[*WAIT, "--repo", "repo"]]},
        "one hold, met twice by one command": {"files": {**short, **settings(resume_grace_seconds=1)}, "calls": [refill(90, 15, then=SENT), WAIT]},
        "the same pause twice": {"files": record(FULL), "calls": [CHECK, later(60), CHECK]},
        "a cap": {"files": record(LOW), "calls": [[*CHECK, "--usage-cap", "5", "--run-id", "r1", "--repo", "repo"]]},
        "one window, two repositories": {"files": record(FULL), "sh": "git init -q other",
                                         "calls": [[*CHECK, "--repo", "repo"], [*CHECK, "--repo", "other"]]},
        "a repository without a window": {"files": {**record(reservations={token("a"): held(five_in=None, repository="$root/repo")}),
                                                    **settings(repository_cap_percent=10)},
                                          "calls": [[*CHECK, "--repo", "repo"], later(60), [*CHECK, "--repo", "repo"]]},
        "a release": {"files": {**record(windows(15, 2), {token("a"): held(repository="$root/repo", run_id="r1")}), **settings(every)},
                      "calls": [[*USAGE, "--release", token("a")]]},
        "a release that is not enabled": {"files": record(windows(15, 2), mine_of("a")), "calls": [[*USAGE, "--release", token("a")]]},
        "a renewal": {"files": {**record(LOW, two), **settings(every)}, "calls": [[*USAGE, "--renew", token("a")]]},
        "the view": {"files": {**record(LOW, two), **settings(every)}, "calls": both(*USAGE)},
        "the view with nothing to tell": {"files": {**record(LOW), **settings(every)}, "calls": [USAGE]},
        "turned off": {"files": {**record(FULL), **settings({"enabled": False})}, "calls": [CHECK]},
    }, {"hub": True})
    def paused(ends_in=HOUR, at=-60, window=FIVE, **more):
        return {"at": datetime.fromtimestamp(NOW + at, timezone.utc).isoformat(), "event": "usage_paused", "forecast": 8.0, "percent": 80,
                "provider": "claude", "reason": "", "repository": None, "resume_at": None if ends_in is None else NOW + ends_in,
                "run_id": None, "token": None, "window": window, **more}

    def log(*lines):
        return {"rt/usage-events.jsonl": "".join((line if isinstance(line, str) else json.dumps(line, sort_keys=True)) + "\n" for line in lines)}

    def ask(args=()):
        return {"sh": f"./controller {' '.join([*CHECK, *args])} 2> /dev/null; tail -n 1 rt/usage-events.jsonl"}
    first = NOW + HOUR - 100
    known = paused(HOUR - 100, occurrence=first)
    other = [paused(9 * HOUR + n, repository="/other", window=WEEKLY, occurrence=NOW + 9 * HOUR + n) for n in range(55)]
    cap = {**record(reservations={token("a"): held(five_in=None, repository="$root/repo", ends_in=9 * HOUR)}), **settings(repository_cap_percent=10)}
    repo = ("--repo", "repo")

    def full(*lines):
        return {**record(FULL), **log(*lines)}

    case("pause-identity", "Which pauses are one hold, by what the last lines of the event file say.", {
        "a time that creeps": {"files": full(known, *(paused(HOUR - 100 + n, occurrence=first) for n in range(1, 60))), "calls": [ask(), later(1), ask()]},
        "between a few others": {"files": full(known, *other[:40])},
        "between too many others": {"files": full(known, *other)},
        "another window": {"files": full(paused(-9 * HOUR, occurrence=NOW - 9 * HOUR))},
        "a line without the identity": {"files": full(paused(HOUR - 100))},
        "damaged lines": {"files": full(known, "no json", '{"event": "usage_paused"', "\u0000\u0001")},
        "no time": {"files": {**record(windows(10, five_in=-5)), **settings(pause_at_percent=5)}, "calls": [ask(), later(10), ask()]},
        "a cap without a window": {"files": cap, "calls": [ask(repo), later(600), ask(repo), later(5 * HOUR + 1), ask(repo)]},
        "a cap after a new start": {"files": cap, "calls": [ask(repo), later(600), {"sh": (
            "echo '" + json.dumps({"at": "2026-01-02T03:10:00+00:00", "event": "usage_resumed", "provider": "claude", "repository": "$root/repo"})
            + "' >> rt/usage-events.jsonl")}, ask(repo), later(100), ask(repo)]},
        "a cap of a run": {"files": record(LOW), "calls": [ask(("--usage-cap", "5", "--run-id", "r1"))]},
    }, {"calls": [ask()]})
    opened = {"sh": "chmod 644 home/.config/signalhub/api-key"}
    case("notices-open-key", "Others can read the key file: a gate, a renewal and a release warn, the view does not.", {
        "the view": {"calls": [opened, *both(*USAGE)]},
        "the others": {"calls": [opened, *both(*CHECK), WAIT, [*USAGE, "--renew", "nobody"], [*USAGE, "--release", "nobody"]]},
        "a refused stream": {"files": record(LOW, mine_of("a")), "calls": [opened, [*USAGE, "--release", token("a"), "--stream", "absent"]]},
    }, {"hub": True})


# ------------------------------------------------------------------- --refresh

def refresh_cases():
    ask = both(*USAGE, "--refresh")
    claude = {"-p": {"stdout": limit_event(12, 3)}}
    event = rollout(7, 2)
    codex = {"exec": {"rollout": next(iter(event.values()))}, "app-server": {}}
    fakes = {"claude": claude, "codex": codex}
    known = record({**windows(50, 20, seen=-600), **windows(60, 30, "codex", seen=-600)})
    one = [*USAGE, "--refresh", "--provider"]
    started = {"sh": "grep -o '\"kind\": *\"[^\"]*\"' launched.jsonl; rm -f launched.jsonl"}
    case("refresh", "Each provider is asked once, and the view shows what it said.", {
        "both": {"calls": ask},
        "one of them": {"calls": [[*one, "claude"], started, [*one, "codex"], started, [*one, "all"], started]},
        "over an older reading": {"files": known, "calls": ask},
        "a window that ended while the probe ran": {"fakes": {**fakes, "claude": {"-p": {
            "stdout": limit_event(99, five_in=10), "changes": {"clock/now": repr(NOW + 20)}}}}, "calls": [["--json", *one, "claude"]]},
        "no probe without the option": {"files": known, "calls": [USAGE, started]},
        "after the jobs": {"records": job("c23c-a"), "files": record(LOW, {token("a"): held(job_id="c23c-a")}), "calls": [[*one, "claude"]]},
    }, {"fakes": fakes})
    failed = {"exit": 3, "stdout": "", "stderr": "no turn today\n"}
    case("refresh-failed", "A probe that read nothing: exit code 1, its cause, and the view all the same.", {
        "claude fails": {"files": known, "fakes": {**fakes, "claude": {"-p": failed}}, "calls": ask},
        "codex fails": {"files": known, "fakes": {**fakes, "codex": {**codex, "exec": {**failed, "reading": False}}}, "calls": ask},
        "no reading": {"fakes": {**fakes, "claude": {"-p": {"stdout": "{}\n"}}}, "files": known, "calls": [[*one, "claude"]]},
        "a stored 99 whose window has ended": {"files": record(windows(99, five_in=-60)),
                                               "fakes": {**fakes, "claude": {"-p": {"stdout": "{}\n"}}}, "calls": both(*one, "claude")},
        "no time of the stored reading": {"files": record({"claude": {FIVE: {"percent": 30, "resets_at": NOW + 9}}}),
                                          "fakes": {**fakes, "claude": {"-p": failed}}, "calls": both(*one, "claude")},
        "no program": {"files": known, "calls": [{"sh": "rm bin/claude"}, {"args": [*one, "claude"], "env": {"PATH": "$root/bin:/nonexistent"}}]},
        "no login": {"calls": [{"sh": "rm home/.claude/.credentials.json"}, [*one, "claude"]]},
        "a damaged record": {"files": {RECORD: "{"}, "calls": [[*one, "claude"]]},
    }, {"fakes": fakes})
    others = [["--check"], ["--wait"], ["--check", "--reserve"], ["--renew", "t"], ["--release", "t"], ["--stream", "x"],
              ["--outcome", "ok"], ["--outcome", "not_started"]]
    case("refresh-refused", "A probe belongs to the view alone: with another option it is a usage error, and nothing starts.", {
        "every other form": {"calls": [*([*USAGE, "--refresh", *other] for other in others), started]},
    }, {"fakes": fakes})
    case("refresh-interrupted", "A Ctrl-C while a probe runs ends the command, and nothing of the probe stays.", {
        "claude": {"calls": [[*one, "claude"], started, {"sh": "find rt/usage-probe -mindepth 1; pgrep -c -f \"$root/[b]in/claude\" || true"}]},
    }, {"fakes": {"claude": {"-p": {"signal": True}}}, "files": known})


def other_cases():
    case("real-time", "The clock of the machine.", {
        "nothing is known": {"calls": [CHECK, RESERVE, ["--json", *USAGE, "--provider", "claude"], [*USAGE, "--renew", "$token1"],
                                       [*USAGE, "--release", "$token1", "--outcome", "not_started"]]},
        "a full window that ended long ago": {"files": record(FULL), "calls": [WAIT, {"sh": "cat rt/usage-events.jsonl 2>/dev/null || echo none"}]},
    }, {"now": None})


def surrogate_cases():
    odd = "$(printf 'a\\377')"
    calls = [{"sh": f"./controller usage {args} 2> err; echo exit $?; grep -v '^ ' err || true", "changes": True} for args in (
        f'--check --run-id "{odd}"', f'--check --reserve --role "{odd}" --model "{odd}"', f'--json --run-id "{odd}"',
        f'--renew "{odd}"', f'--release "{odd}"', f'--release "{odd}" --outcome not_started')]
    case("not-utf-8", "Names that are not UTF-8.", {
        "names": {"files": record(LOW), "calls": calls},
        "a repository": {"files": record(LOW), "calls": [
            {"sh": f'mkdir "{odd}"; git init -q "{odd}"; ./controller usage --check --repo "{odd}" 2> err; echo exit $?; grep -v "^ " err | sed "s/ in position.*//"', "changes": True}]},
    }, defect="DIV-CONTROLLER-CLI-USAGE-SURROGATES")


def scene_text(scene):
    runs = ",\n".join("  " + json.dumps(run, ensure_ascii=False) for run in scene["runs"])
    return f'{{\n "common": {json.dumps(scene["common"], ensure_ascii=False)},\n "runs": [\n{runs}\n ]\n}}\n'


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true")
    check = parser.parse_args().check
    for build in (view_cases, check_cases, wait_cases, release_cases, job_cases, notice_cases, refresh_cases, other_cases, surrogate_cases):
        build()
    wanted = {}
    for name, (spec, scene) in FOUND.items():
        wanted[CASES / name / "case.json"] = json.dumps(spec, indent=2, ensure_ascii=False) + "\n"
        wanted[CASES / name / "input/scene.json"] = scene_text(scene)
    known = {path.name for path in CASES.glob("c23c-*")}
    wrong = sorted(str(path.relative_to(CASES)) for path, text in wanted.items()
                   if not path.exists() or path.read_text("utf-8") != text)
    wrong += sorted(known - FOUND.keys())
    if check:
        print("\n".join(wrong) or f"{len(FOUND)} cases are as the generator makes them")
        return 1 if wrong else 0
    if known - FOUND.keys():
        print("no longer made:", *sorted(known - FOUND.keys()))
    for path, text in wanted.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, "utf-8")
    print(f"{len(FOUND)} cases")
    return 0


if __name__ == "__main__":
    sys.exit(main())
