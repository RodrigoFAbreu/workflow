"""Read and validate recording stamps, and choose live cases."""
import json
import re
from pathlib import Path

from fingerprint import fingerprint_id, git_entry, reported_id

MANIFEST = Path(__file__).resolve().with_name("recording-env.json")
SHA = re.compile(r"(?:[a-f0-9]{40}|[a-f0-9]{64})")
RUN = re.compile(r"[1-9][0-9]*")
MAIN_EVENTS = {"push", "schedule", "workflow_dispatch"}
EMPTY = {"source": None, "fingerprints": {}, "stamps": {}}


def unique_object(pairs):
    obj = {}
    for key, value in pairs:
        if key in obj:
            raise ValueError(f"duplicate JSON key {key!r}")
        obj[key] = value
    return obj


def read_json(path):
    return json.loads(path.read_text("utf-8"), object_pairs_hook=unique_object)


def matches(pattern, value):
    return isinstance(value, str) and pattern.fullmatch(value) is not None


def require(condition, message):
    if not condition:
        raise ValueError(message)


def validate_source(source):
    require(isinstance(source, dict) and source.keys() == {"run_id", "head_sha", "event", "ref"},
            "missing or invalid source run")
    require(matches(RUN, source["run_id"]) and matches(SHA, source["head_sha"]),
            "invalid source run id or head SHA")
    require(source["event"] in MAIN_EVENTS and source["ref"] == "refs/heads/main",
            "source must be a push, schedule or dispatch on main")


def validate_manifest(data):
    require(isinstance(data, dict) and data.keys() == EMPTY.keys(), "invalid manifest fields")
    table, stamps = data["fingerprints"], data["stamps"]
    require(isinstance(table, dict) and isinstance(stamps, dict), "invalid fingerprint or stamp table")
    if data == EMPTY:
        return data
    validate_source(data["source"])
    for fid, fields in table.items():
        require(fid == fingerprint_id(fields), f"fingerprint {fid}: id does not match its fields")
    for cid, stamp in stamps.items():
        require(isinstance(stamp, dict) and stamp.keys() == {"fingerprint", "digest"}
                and isinstance(stamp["fingerprint"], str) and stamp["fingerprint"] in table
                and matches(SHA, stamp["digest"]), f"{cid}: invalid recording stamp")
    return data


def load_manifest(path=MANIFEST):
    return validate_manifest(read_json(path))


def case_digest(case, algorithm):
    mode, digest = git_entry(case.dir, algorithm)
    require(mode == b"40000", f"{case.id}: not a case directory")
    return digest.hex()


def live_reasons(cases, manifest, fingerprint, algorithm, *, touched=(), force_full=False):
    """Map the cases that need live both to their reason, in shard order."""
    try:
        fid = reported_id(fingerprint)
    except ValueError:
        fid = None
    stamps = manifest["stamps"]
    stamped_ids = {stamp["fingerprint"] for stamp in stamps.values()}
    reasons = {}
    for case in cases:
        stamp = stamps.get(case.id)
        if force_full:
            reason = "forced-full"
        elif case.id in touched:
            reason = "touched"
        elif not fid or (stamped_ids and fid not in stamped_ids):
            reason = "fingerprint"
        elif stamp is None:
            reason = "unstamped"
        elif stamp["fingerprint"] != fid:
            reason = "fingerprint"
        else:
            try:
                unchanged = stamp["digest"] == case_digest(case, algorithm)
            except (OSError, ValueError, TypeError):
                unchanged = False
            if unchanged:
                continue
            reason = "digest"
        reasons[case.id] = reason
    return reasons
