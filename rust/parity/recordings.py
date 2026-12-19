"""Read and validate recording stamps, and choose live cases."""
import json
import re
import subprocess
import tempfile
from pathlib import Path

from fingerprint import fingerprint_id, git_entry, reported_id

MANIFEST = Path(__file__).resolve().with_name("recording-env.json")
PROOF = MANIFEST.with_name("bytecode-proof.json")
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


def write_manifest(path, data):
    """Atomically write canonical JSON with one compact line per stamp."""
    with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", newline="\n",
                                     dir=path.parent, delete=False) as stream:
        pending = Path(stream.name)
        try:
            stream.write("{\n")
            keys = sorted(data)
            for i, key in enumerate(keys):
                stream.write("  " + json.dumps(key) + ": ")
                if key == "stamps":
                    stamps = data[key]
                    if stamps:
                        stream.write("{\n")
                        items = sorted(stamps.items())
                        for j, (cid, stamp) in enumerate(items):
                            stream.write("    " + json.dumps(cid) + ": "
                                         + json.dumps(stamp, sort_keys=True, separators=(",", ":"))
                                         + ("," if j + 1 < len(items) else "") + "\n")
                        stream.write("  }")
                    else:
                        stream.write("{}")
                else:
                    value = json.dumps(data[key], indent=2, sort_keys=True)
                    stream.write(value.replace("\n", "\n  "))
                stream.write(("," if i + 1 < len(keys) else "") + "\n")
            stream.write("}\n")
            stream.close()
            pending.chmod(0o644)
            pending.replace(path)
        finally:
            pending.unlink(missing_ok=True)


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


def validate_proof(data):
    require(isinstance(data, dict) and data.keys() == {"source", "result"}
            and data["result"] == "success", "PARITY_BYTECODE=1 requires a recorded green bytecode proof")
    validate_source(data["source"])
    require(data["source"]["event"] == "workflow_dispatch", "bytecode proof must be dispatched on main")
    return data["source"]


def require_bytecode_proof():
    proof = subprocess.run(
        ["git", "-C", str(PROOF.parent), "show", f"HEAD:./{PROOF.name}"],
        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=30,
    )
    return validate_proof(json.loads(proof.stdout, object_pairs_hook=unique_object)
                          if proof.returncode == 0 else None)


def validate_manifest(data):
    require(isinstance(data, dict) and data.keys() == EMPTY.keys(), "invalid manifest fields")
    table, stamps = data["fingerprints"], data["stamps"]
    require(isinstance(table, dict) and isinstance(stamps, dict), "invalid fingerprint or stamp table")
    if data == EMPTY:
        return data
    if not stamps:
        source = data["source"]
        run_id = source.get("run_id") if isinstance(source, dict) else "unknown"
        require(source is None,
                f"manifest cites source run {run_id} but has no stamps; reset it to the empty manifest")
    validate_source(data["source"])
    for fid, fields in table.items():
        require(fid == fingerprint_id(fields), f"fingerprint {fid}: id does not match its fields")
    for cid, stamp in stamps.items():
        require(isinstance(stamp, dict) and stamp.keys() == {"fingerprint", "digest"}
                and isinstance(stamp["fingerprint"], str) and stamp["fingerprint"] in table
                and matches(SHA, stamp["digest"]), f"{cid}: invalid recording stamp")
    require(table.keys() == {stamp["fingerprint"] for stamp in stamps.values()},
            "unreferenced fingerprint table entry")
    return data


def changed_stamps(before, after):
    """Find the cases referring to entries changed between two Git trees."""
    try:
        # Compare raw fields so a format migration still selects changed cases.
        base, head = (json.loads(value, object_pairs_hook=unique_object) if value is not None else EMPTY
                      for value in (before, after))
        old, new = base["stamps"], head["stamps"]
        old_fields, new_fields = base["fingerprints"], head["fingerprints"]
        if base["source"] != head["source"]:
            return old.keys() | new.keys()
        return {cid for cid in old.keys() | new.keys()
                if old.get(cid) != new.get(cid)
                or old_fields.get(old[cid]["fingerprint"]) != new_fields.get(new[cid]["fingerprint"])}
    except (ValueError, KeyError, TypeError, AttributeError):
        return None  # The change selector treats an unreadable manifest as a global input.


def audit_reason(snapshot, manifest):
    if snapshot == "0":
        return None
    if not matches(RUN, snapshot):
        return "audit-unavailable"
    source = manifest["source"]
    if source and int(snapshot) > int(source["run_id"]):
        return "audit-red"
    return None


def load_manifest(path=MANIFEST):
    return validate_manifest(read_json(path))


def case_digest(case, algorithm):
    mode, digest = git_entry(case.dir, algorithm)
    require(mode == b"40000", f"{case.id}: not a case directory")
    return digest.hex()


def live_reasons(cases, manifest, fingerprint, algorithm, *, touched=(), force_full=False, audit=None):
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
        elif audit:
            reason = audit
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
