#!/usr/bin/env python3
"""Exact-oracle fuzz of the two readers refactor A marks: `json.loads(bytes)` through
`_parse_state_bytes` (Rust: state_io::loads_raw) and `_read_json_from_working_tree` (Rust:
reconciliation::read_json_from_working_tree). The oracle is the frozen Python: for a document Python
cannot parse, or parses inside the parity domain (no float, no lone surrogate, at most 1,000
levels), the Rust frame must equal Python's byte for byte; for one Python parses outside it, Rust
must raise the reader's refusal (`ValueError` naming D-006, D-007 or D-011) and so fail closed. Depths near the limit, and values
between the harness frame's 127 levels (D-008) and 1,000, are left to the existing pins.
Usage: fuzz.py SHIM WORKDIR SEED COUNT"""
import json, os, pathlib, random, subprocess, sys

WT = pathlib.Path(__file__).resolve().parents[4]
sys.path.append(str(WT / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
sys.path.insert(0, str(frozen_scripts()))
import workflow_state  # noqa: E402

REFUSAL = ("(D-006", "(D-007)", "(D-011)")


def frame(fn):
    """(the call raised, adapters/py_call.py's frame of the call as bytes)."""
    try:
        result = fn()
    except Exception as exc:  # noqa: BLE001 -- the outcome is the comparison
        return True, b"#exception\n" + ("%s: %s" % (type(exc).__name__, exc)).encode("utf-8", "replace")
    return False, encode(result)


def encode(result):
    try:
        if isinstance(result, str):
            return b"#str\n" + result.encode("utf-8")
        text = json.dumps(result, sort_keys=True, ensure_ascii=False, separators=(",", ":"))
        return b"#json\n" + text.encode("utf-8")
    except Exception as exc:  # noqa: BLE001 -- the outcome is the comparison
        return b"#exception\n" + ("%s: %s" % (type(exc).__name__, exc)).encode("utf-8", "replace")


class Pairs(list):
    """An object as `json.loads(..., object_pairs_hook=Pairs)` reads it: every (key, value) pair."""


def in_domain(value):
    """No float, no lone surrogate, at most 1,000 levels (iterative: Python's own recursion limit).
    An object is the `Pairs` of all its pairs, duplicates included."""
    stack = [(value, 1)]
    while stack:
        v, depth = stack.pop()
        if depth > 1000 or isinstance(v, float):
            return False
        if isinstance(v, str) and any(0xD800 <= ord(ch) <= 0xDFFF for ch in v):
            return False
        if isinstance(v, Pairs):
            stack.extend((x, depth + 1) for pair in v for x in pair)
        elif isinstance(v, list):
            stack.extend((x, depth + 1) for x in v)
    return True


def gen(r):
    """One document as bytes, with the payloads the readers refuse mixed into valid shapes."""
    def scalar():
        c = r.random()
        if c < 0.25:
            return json.dumps(r.randint(-10**6, 10**6))
        if c < 0.30:
            return r.choice(["1.5", "-0.0", "1e3", "2E-1", "NaN", "Infinity", "-Infinity", "1.0"])
        if c < 0.33:
            return "1" * r.choice([4300, 4301])
        if c < 0.45:
            return r.choice(['"\\ud800"', '"\\udfff"', '"a\\ud83d"', '"\\ud83d\\ude00"', '"\\u00e9"', '"x\\n"'])
        if c < 0.50:
            return r.choice(["true", "false", "null"])
        return json.dumps("".join(r.choice("ab é€\U0001f600\"\\") for _ in range(r.randint(0, 6))),
                          ensure_ascii=r.random() < 0.5)

    def value(d):
        c = r.random()
        if d > 3 or c < 0.4:
            return scalar()
        if c < 0.7:
            return "[" + ", ".join(value(d + 1) for _ in range(r.randint(0, 3))) + "]"
        return "{" + ", ".join("%s: %s" % (r.choice(['"k"', '"x"', '"\\ud800"', '"\\u00e9"', '"k%d"' % i]), value(d + 1))
                               for i in range(r.randint(0, 3))) + "}"
    text = "{" + ", ".join('"k%d": %s' % (i, value(1)) for i in range(r.randint(0, 4))) + "}"
    c = r.random()
    if c < 0.08:
        n = r.choice([50, 120, 1010, 1500])
        text = '{"deep": ' + "[" * n + "0" + "]" * n + "}"
    elif c < 0.12:
        text = text[: r.randint(0, len(text))]  # truncated: a syntax error
    elif c < 0.15:
        text = r.choice(["[]", "1", '"s"', "null", "1.5"])
    raw = text.encode("utf-8", "surrogatepass")
    c = r.random()
    if c < 0.08:
        raw = raw.replace(b'"k0"', b'"\xed\xa0\x80"', 1) if b'"k0"' in raw else raw + b"\xed\xa0\x80"
    elif c < 0.12:
        raw = b"\xef\xbb\xbf" + raw
    elif c < 0.16:
        raw = text.encode("utf-16-le", "surrogatepass")
    elif c < 0.19:
        raw = raw + b"\xff"
    return raw


def main():
    shim, work, seed, count = sys.argv[1], pathlib.Path(sys.argv[2]), int(sys.argv[3]), int(sys.argv[4])
    work.mkdir(parents=True, exist_ok=True)
    r = random.Random(seed)
    tally = {"equal": 0, "refused": 0, "mismatch": 0}
    for n in range(count):
        raw = gen(r)
        rel = "doc.json"
        (work / rel).write_bytes(raw)
        def domain_of(load):
            """False when Python parses the document and it lies outside the domain."""
            try:
                parsed = load()
            except Exception:  # noqa: BLE001 -- Python raises: the frames must be equal
                return True
            return in_domain(parsed)
        # `json.loads(bytes)` detects the codec; `read_text()` decodes UTF-8 (universal newlines)
        # (every pair kept: a duplicate key's earlier value is read, and refused, too)
        keep = {"object_pairs_hook": Pairs}
        bytes_domain = domain_of(lambda: json.loads(raw, **keep))
        text_domain = domain_of(lambda: json.loads(
            raw.decode("utf-8").replace("\r\n", "\n").replace("\r", "\n"), **keep))
        calls = [
            ("pure_state._parse_state_bytes", [raw.decode("latin-1"), "W"],
             lambda: workflow_state._parse_state_bytes(raw, "W"), bytes_domain),
            ("pure_state._read_json_from_working_tree", [str(work), rel],
             lambda: workflow_state._read_json_from_working_tree(work, rel), text_domain),
        ]
        for op, args, py, domain in calls:
            _, want = frame(py)
            got = subprocess.run([shim], cwd=work, input=json.dumps({"op": op, "args": args, "kwargs": {}}).encode(),
                                 capture_output=True, timeout=120).stdout
            if not domain:
                # Python reads the document (and may raise later, on its shape); Rust refuses it
                ok = got.startswith(b"#exception\nValueError: ") and any(t.encode() in got for t in REFUSAL)
                kind = "refused"
            else:
                ok = want == got
                kind = "equal"
            if ok:
                tally[kind] += 1
            else:
                tally["mismatch"] += 1
                print("MISMATCH", seed, n, op, repr(raw[:120]), "\n  py:", want[:300], "\n  rs:", got[:300], flush=True)
    print(json.dumps({"seed": seed, "inputs": count, **tally}), flush=True)


main()
