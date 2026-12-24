#!/usr/bin/env python3
"""Write the m2-* cases: `package.py`, without building a package.

    gen_m2_cases.py           write every case.json and input tree
    gen_m2_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record`. No compression library
writes an archive here, because their builds differ in their output.
"""
import argparse
import hashlib
import json
import shutil
import struct
import sys
import tempfile
import zlib  # only for the checksum
from pathlib import Path

COMPONENT = Path(__file__).resolve().parent.parent
CASES = COMPONENT / "cases"
sys.path[:0] = [str(COMPONENT.parents[1]), str(COMPONENT / "fixtures")]
import generate  # noqa: E402
import parity  # noqa: E402

MISSING = object()
FOUND = {}
#: The staging directory's random name, in the text of an `OSError`.
STAGING = [{"name": "tmp-paths", "where": "stdout:re:is not a readable package"},
           {"name": "staging-name", "where": "stdout:re:is not a readable package"}]


def case(label, op, *args, files=None, **extra):
    name = f"m2-{label}"
    assert name not in FOUND, name
    spec = {
        "id": name,
        "kind": "function",
        "function": {"python": "package_wrappers." + op, "rust_op": "package." + op,
                     "rust_shim": ["{RUST_TARGET}/workflow-manager-parity-shim"]},
        "args": list(args),
    }
    if files:
        spec["cwd_tree"] = True
    FOUND[name] = ({**spec, **extra}, files or {})


# --------------------------------------------------------------------- tar

def padded(data):
    return data + bytes(-len(data) % 512)


def header(name, size=0, mode=0o644, kind=b"0", put=(), checksum=None):
    """A ustar header; `put` is [(position, bytes)]."""
    block = bytearray(512)
    fields = [(0, name.encode("utf-8", "surrogateescape")), (100, b"%07o\0" % mode), (108, b"0000000\0" * 2),
              (124, b"%011o\0" % size), (136, b"%011o\0" % 0), (156, kind), (257, b"ustar\00000"), *put]
    for at, data in fields:
        block[at:at + len(data)] = data
    assert len(block) == 512, name
    total = 256 + sum(block[:148]) + sum(block[156:])
    block[148:156] = b"%06o\0 " % total if checksum is None else checksum
    return bytes(block)


def file(name, data, mode=0o644, **fields):
    return header(name, len(data), mode, **fields) + padded(data)


def folder(name, mode=0o755, **fields):
    return header(name, 0, mode, **{"kind": b"5", **fields})


def record(key, value):
    """One pax record; the length counts itself."""
    body = b" " + key.encode() + b"=" + (value if isinstance(value, bytes) else str(value).encode()) + b"\n"
    size = len(body) + len(str(len(body)))
    return str(len(body) + len(str(size))).encode() + body


def extended(data, kind=b"x"):
    return header("././@Ext", len(data), kind=kind) + padded(data)


def pax(*fields, kind=b"x"):
    return extended(b"".join(record(key, value) for key, value in fields), kind)


# -------------------------------------------------------------------- gzip

def member(body, data, flags=0, more=b"", crc=0, size=0):
    """A gzip member of a deflate stream; `crc` and `size` are added to the right ones."""
    return (b"\x1f\x8b\x08" + bytes([flags]) + bytes(4) + b"\x02\xff" + more + body
            + struct.pack("<II", zlib.crc32(data) ^ crc, len(data) + size))


def stored(data, size=65535):
    parts = [data[at:at + size] for at in range(0, len(data), size)] or [b""]
    return b"".join(bytes([part is parts[-1]]) + struct.pack("<HH", len(part), len(part) ^ 0xFFFF) + part
                    for part in parts)


def packed(tar, **fields):
    return member(generate.deflate(tar), tar, **fields)


class Bits:
    """A deflate stream by hand."""

    def __init__(self):
        self.value, self.size = 0, 0

    def number(self, value, count):
        self.value, self.size = self.value | value << self.size, self.size + count
        return self

    def code(self, text):
        for bit in text:
            self.number(int(bit), 1)
        return self

    def bytes(self):
        return self.value.to_bytes((self.size + 7) // 8, "little")


def dynamic(lengths, literals=257, distances=1):
    """The start of a last block with dynamic codes. `lengths` are code-length symbols and, for 16
    to 18, their repeat; the code for them has every symbol, with four or five bits."""
    bits = Bits().number(0b101, 3).number(literals - 257, 5).number(distances - 1, 5).number(15, 4)
    sizes = {symbol: 4 if symbol < 13 else 5 for symbol in range(19)}
    for symbol in (16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15):
        bits.number(sizes[symbol], 3)
    for item in lengths:
        symbol, repeat = item if isinstance(item, tuple) else (item, None)
        bits.code(f"{symbol:04b}" if symbol < 13 else f"{symbol + 13:05b}")
        if repeat is not None:
            base, count = {16: (3, 2), 17: (3, 3), 18: (11, 7)}[symbol]
            bits.number(repeat - base, count)
    return bits


def zeros(count):
    """A stream of at least `count` zeros, two bits for each 258 of them."""
    lengths = [2, (18, 138), (18, 117), 2, (18, 28), 1, 1]
    bits = dynamic(lengths, literals=286).code("10")
    copies = count // 258 + 1
    bits.number(0, 2 * copies).code("11")
    return bits.bytes(), bytes(1 + 258 * copies)


# ----------------------------------------------------------------- package

FILES = {"payload/a.md": (b"text\n", False), "payload/run.sh": (b"#!/bin/sh\n", True), "templates/T": (b"t\n", False)}


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def document(files, **changes):
    def listed(folder):
        return [{"target_path": name, "location": name, "category": "distribution", "sha256": sha256(data),
                 "size": len(data), "executable": executable}
                for name, (data, executable) in files.items() if name.startswith("templates") == folder]

    found = {"workflow_version": "9.0.1", "upstream": {}, "artifacts": listed(False), "templates": listed(True), **changes}
    return {key: value for key, value in found.items() if value is not MISSING}


def members(files=None, manifest=None, top="workflow-9.0.1", **changes):
    """{relative name: the member's blocks} of a package."""
    files = FILES if files is None else files
    if manifest is None:
        manifest = json.dumps(document(files, **changes)).encode()
    found = {"": folder(top), "manifest.json": file(f"{top}/manifest.json", manifest)}
    for name, (data, executable) in files.items():
        for depth in range(1, name.count("/") + 1):
            parent = "/".join(name.split("/")[:depth])
            found[parent] = folder(f"{top}/{parent}")
        found[name] = file(f"{top}/{name}", data, 0o755 if executable else 0o644)
    return found


def tar(entries, end=bytes(1024)):
    return b"".join(entries.values() if isinstance(entries, dict) else entries) + end


TOP = "workflow-9.0.1/"
GOOD = members()
START = tar({"": GOOD[""]}, b"")


def extract(label, archive, dest="dest", *version, files=None, **extra):
    """Extracts `archive`: bytes, or the members of one."""
    data = archive if isinstance(archive, bytes) else packed(tar(archive))
    case(label, "extract", "p.tar.gz", dest, *version, files={"p.tar.gz": data, **(files or {})}, **extra)


def with_member(label, *blocks, **extra):
    """A good package with something behind its members."""
    extract(label, [*GOOD.values(), *blocks], **extra)


def replaced(label, name, *blocks, **extra):
    extract(label, list({**GOOD, name: b"".join(blocks)}.values()), **extra)


# ------------------------------------------------------------------- cases

def names():
    case("constants", "constants")
    for label, version in {"plain": "2.29.17", "empty": "", "odd": "\u00e9/../x"}.items():
        case(f"names-{label}", "names", version)
    files = {"b.tar.gz": b"archive", "a.json": b"{}", "d/a.json": b"other", "\u00e9": b"", "Z": b"z", "\U0001f600": b"s", "\uffff": b"f"}
    for label, path in {"plain": "b.tar.gz", "empty-file": "\u00e9", "spelled": "./d//a.json", "missing": "none", "directory": "d",
                        "below-file": "Z/x", "current": "", "nul": "a\0b"}.items():
        case(f"file-sha256-{label}", "file_sha256", path, files=files)
    for label, paths in {"plain": ["b.tar.gz", "d/a.json"], "none": [], "order": ["\uffff", "\U0001f600", "\u00e9", "Z", "a.json"],
                         "same-name": ["d/a.json", "Z", "a.json"], "missing": ["none", "a.json"], "directory": ["Z", "d"],
                         "dots": ["d/..", "d/."], "current": [".", "/"], "same-name-missing": ["x/none", "none"]}.items():
        case(f"sums-{label}", "sha256sums_text", paths, files=files)


#: `GOOD` as zlib 1.3.1 packs it at level 9, with dynamic codes.
DYNAMIC = (
    "ed584d739b3010e5dc5fe1d26b6bf489a0bf23b74e26b342ab98141b0f883aa9c7ffbd6b374d1312677270f0217a07c0bb42f8f9496f17"
    "6fdaeea76fdacdb772cee63c79173082d1fa70268ccfcfaf39134c26339d4c80a10fd0d1e3938f89cd13fdb325ac6a8f7d98dff4edea94"
    "fae74a1dd39f0b2546fa0b938b64c6a2feef8e6dfa6f055cfdc2aeafdb55fa7d961e1643fa75960eeb3e74084b0a6e77f419ba507ba842"
    "4f811fdb947eba6b0c576b088bfd6d6bb86b5a7019cc976e7f77d35610eea71ce72883d76d77b7cfb99a9e52dbe1309672fd0284cef719"
    "5b625e20b70812b5e56505b915be2cac91a0151d1d80071acd54a14a269095654147035ca091f2305bfd1b692e4d97788bd510c036fb80"
    "87a6472275944637ace6fde21891ffd9b751818299dc49270a273892c371610543f0c6596fb46225e4c2182e9592c4447b414424b19792"
    "69b0fe1115cec65c4237e0ee92a20197eb86becfcb023d64b38b31ad51ea6d9c3c16e8106d59541571b3a5acbc70dad02e16244fa1ac2b"
    "d1825456396f2aa410b12d689cb1c6b0c7f28897e5b9dc2511d3f9fffde23e77fde7b954b1fe9f4fff834b9f54ff57ea3f418febbfd22c"
    "d6ff2910f0367c8a3618fdffe9feffdbdc4ce5ff7cdcff4ba64cdcff53e0cbe7ccd6abac5f441388fb9f670f6f01e7edff04bd1dc5feef"
    "9cfa6717a7d5fff5feefd9ff3fd2e4d1ff27e9ffa2ef474444447c48fc01")


def accepted():
    whole = tar(GOOD)
    extract("extract", GOOD, "dest", "9.0.1")
    extract("extract-any-version", GOOD)
    extract("extract-null-version", GOOD, "dest", None)
    extract("deflate-stored", member(stored(whole), whole))
    extract("deflate-stored-small", member(stored(whole, 500), whole))
    extract("deflate-dynamic", member(bytes.fromhex(DYNAMIC), whole))
    empty = member(stored(b""), b"")
    extract("gzip-members", empty + packed(whole[:700]) + bytes(5) + empty + packed(whole[700:]) + bytes(700))
    extract("gzip-header-fields", packed(whole, flags=31, more=b"\x04\0\0abcname\0a note\0hc"))
    extract("tar-files-only", [GOOD[name] for name in ("payload/run.sh", "templates/T", "manifest.json", "payload/a.md")])
    extract("tar-no-end", packed(tar(GOOD, b"")))
    extract("tar-ends-at-zeros", packed(whole + b"anything"))
    extract("tar-ends-at-bad-header", packed(tar(GOOD, b"x" * 512 + file(TOP + "more", b"x"))))
    extract("tar-ends-inside-header", packed(tar(GOOD, folder(TOP + "more")[:300])))
    extract("tar-ends-at-negative-size", packed(tar(GOOD, header(TOP + "more", put=[(124, b"\xff" * 12)]))))
    long = "payload/" + "/".join(["d" * 20] * 2)
    files = {**FILES, long + "/file.md": (b"long\n", False)}
    entries = members(files)
    name, data = f"{TOP}{long}/file.md", b"long\n"
    directory = f"{TOP}{long}"
    ustar = file("d" * 20 + "/file.md", data, put=[(345, directory.rpartition("/")[0].encode())])
    for label, blocks in {
            "ustar-prefix": ustar,
            "pax-path": pax(("path", name)) + file("short", data),
            "pax-path-slashes": pax(("path", name + "//")) + file("short", data),
            "solaris-path": extended(record("path", name), b"X") + file("short", data),
            "gnu-long-name": extended(name.encode() + b"\0rest", b"L") + file("short", data),
            "gnu-long-name-and-link": extended(b"link\0", b"K") + extended(name.encode(), b"L") + file("short", data),
            "pax-over-gnu": pax(("path", name)) + extended(b"other", b"L") + file("short", data),
            "gnu-over-pax": extended(name.encode(), b"L") + pax(("path", "other")) + file("short", data),
            "pax-size": pax(("path", name), ("size", 5)) + header("short", 0) + padded(data),
            "pax-odd-numbers": pax(("path", name), ("size", " +0_5\t"), ("mtime", "x"), ("uid", "-"), ("gid", "\u0663")) + file("short", data),
            "pax-size-other-digits": pax(("path", name), ("size", "\u0665")) + file("short", data),
            "pax-unknown": pax(("path", "first"), ("comment", b"\xff"), ("hdrcharset", "BINARY"), ("linkpath", "x"), ("path", name)) + file("short", data),
            "pax-empty-value": pax(("comment", ""), ("path", name)) + file("short", data),
            "pax-hdrcharset": pax(("hdrcharset", "x"), ("path", name)) + file("short", data)}.items():
        # The archive leaves the directories out, as it may.
        extract(f"name-{label}", [*(b for n, b in entries.items() if "ddd" not in n), blocks])
    a, target = TOP + "payload/a.md", "payload/a.md"
    text = FILES[target][0]
    for label, blocks in {
            "old-type": file(a, text, kind=b"\0"),
            "size-base-256": header(a, put=[(124, b"\x80" + bytes(10) + b"\5")]) + padded(text),
            "numbers-spelled": header(a, put=[(100, b"  644 \0\0"), (108, b"0o1_7\0\0\0"), (116, bytes(8)), (124, b"+5         \0")]) + padded(text),
            "checksum-signed": file(a, text, put=[(265, b"\xff\xff")], checksum=b"%06o\0 " % (
                256 + sum(struct.unpack("512b", file(a, text, put=[(265, b"\xff\xff"), (148, bytes(8))], checksum=bytes(8))[:512])))),
            "global-headers": pax(("path", a), ("comment", "x"), kind=b"g") + pax(("comment", "y"), kind=b"g") + file("x", text) + pax(("path", ""), kind=b"g"),
            "sparse-0-0": pax(("GNU.sparse.size", 5), ("GNU.sparse.offset", 0), ("GNU.sparse.numbytes", 2), ("GNU.sparse.offset", 2),
                              ("GNU.sparse.numbytes", 3), ("GNU.sparse.name", a)) + file("x", text),
            "sparse-0-1": pax(("GNU.sparse.map", "0,2,2,3,9"), ("GNU.sparse.realsize", 5), ("GNU.sparse.name", a)) + file("x", text),
            "sparse-1-0": pax(("GNU.sparse.major", 1), ("GNU.sparse.minor", 0), ("GNU.sparse.realsize", 5), ("GNU.sparse.name", a))
            + file("x", padded(b"1\n0\n5\n") + text)}.items():
        if label == "global-headers":  # they stay in force, so this member is the last
            extract("member-" + label, [*(b for n, b in GOOD.items() if n != target), blocks])
        else:
            replaced("member-" + label, target, blocks)
    replaced("member-old-directory", "payload", header(TOP + "payload/", mode=0o755, kind=b"\0"))
    replaced("member-directory-slashes", "payload", folder(TOP + "payload//"))
    replaced("member-directory-with-size", "payload", folder(TOP + "payload", put=[(124, b"%011o\0" % 512)]))
    replaced("member-long-name-old-file", target, extended(a.encode() + b"/", b"L") + file("x", text, kind=b"\0"))
    data = b"a" + bytes(1000) + b"b"
    holes = {**FILES, "payload/holes": (data, False)}
    entries = members(holes)
    entries["payload/holes"] = pax(("GNU.sparse.map", "0,1,1001,1"), ("GNU.sparse.size", len(data)), ("GNU.sparse.name", TOP + "payload/holes")) + file("x", b"ab")
    extract("member-sparse-hole", entries)


def damaged_gzip():
    whole = tar(GOOD)
    good = packed(whole)
    for label, data in {
            "empty": b"", "one-byte": b"\x1f", "text": b"not a gzip file", "quotes": b"'\"", "test-suite": b"\x1f\x8b not really gzip",
            "method": b"\x1f\x8b\x07" + bytes(9), "header-cut": good[:9], "extra-cut": b"\x1f\x8b\x08\x04" + bytes(6) + b"\x05\0abc",
            "name-cut": b"\x1f\x8b\x08\x08" + bytes(6) + b"name", "header-crc-cut": b"\x1f\x8b\x08\x02" + bytes(6) + b"x",
            "header-only": good[:10], "data-cut-early": good[:60], "data-cut-late": good[:-60], "trailer-missing": good[:-8],
            "trailer-cut": good[:-3], "crc-and-cut": packed(whole[:512], crc=1)[:-3], "crc": packed(whole, crc=1), "length": packed(whole, size=1), "crc-and-length": packed(whole, crc=1, size=1),
            "no-data": member(stored(b""), b""), "trailing-text": good + b"more", "trailing-zeros-text": good + bytes(3) + b"m",
            "trailing-half-magic": good + b"\x1f", "second-method": packed(whole[:512]) + b"\x1f\x8b\x09" + bytes(9),
            "second-crc-first": packed(whole[:512], crc=1) + b"text", "first-crc-in-header": packed(whole[:100], crc=1) + packed(whole[100:]),
            "plain-tar": whole}.items():
        extract(f"gzip-{label}", data)
    # The same errors in the first read, between two members and inside a file's contents.
    symbol = [2, (18, 138), (18, 117), 2]  # codes 10 for a zero byte and 11 for the end, and a hole at 0
    streams = {
        "block-type": b"\x07", "stored-lengths": b"\x01\5\0\5\0", "stored-lengths-cut": b"\x01\5\0\5", "stored-cut": b"\x01\5\0\xfa\xffab",
        "too-many-symbols": Bits().number(0b101, 3).number(30, 5).number(0, 9).bytes(),
        "too-many-distances": Bits().number(0b101, 3).number(0, 5).number(30, 5).number(0, 4).bytes(),
        "code-lengths-over": Bits().number(0b101, 3).number(0, 14).number(0o1111, 12).bytes(),
        "code-lengths-incomplete": Bits().number(0b101, 3).number(0, 14).number(1, 12).bytes(),
        "code-lengths-none": Bits().number(0b101, 3).number(0, 14).number(0, 12 + 260).bytes(),
        "repeat-first": dynamic([(16, 3)]).bytes(), "repeat-first-cut": dynamic([]).code("11101").bytes()[:-1],
        "repeat-too-far": dynamic([(18, 138), (18, 138)]).bytes(),
        "no-end-of-block": dynamic([1, 1, (18, 138), (18, 117), 1]).bytes()[:-1] + dynamic([1, 1, (18, 138), (18, 118)]).bytes()[-1:],
        "literals-over": dynamic([1, 1, (18, 138), (18, 116), 1, 1]).bytes(),
        "literals-incomplete": dynamic([2, (18, 138), (18, 117), 2, 1]).bytes(),
        "distances-over": dynamic([1, (18, 138), (18, 117), 1, 1, 1, 1], distances=3).bytes(),
        "distances-incomplete": dynamic([1, (18, 138), (18, 117), 1, 2], distances=1).bytes(),
        "single-code": dynamic([(18, 138), (18, 118), 1, 0]).code("1").number(0, 16).bytes(),
        "distance-none": dynamic([2, (18, 138), (18, 117), 2, 1, 0], literals=258).code("100").number(0, 16).bytes(),
        "distance-single": dynamic([2, (18, 138), (18, 117), 2, 1, 1], literals=258).code("1001").number(0, 16).bytes(),
        "literal-286": Bits().number(0b011, 3).code("11000110").bytes(),
        "distance-30": Bits().number(0b011, 3).code("00110000" "0000001" "11110").bytes(),
        "distance-too-far": Bits().number(0b011, 3).code("00110000" "0000001" "00001").bytes(),
        "distance-first": Bits().number(0b011, 3).code("0000001" "00000").bytes(),
    }
    start = packed(START)
    into = packed(START + header(TOP + "a", 2000) + b"part")
    for label, stream in streams.items():
        extract(f"deflate-first-{label}", b"\x1f\x8b\x08" + bytes(7) + stream)
    for label in ("block-type", "stored-cut", "distance-too-far"):
        extract(f"deflate-header-{label}", start + b"\x1f\x8b\x08" + bytes(7) + streams[label])
        extract(f"deflate-contents-{label}", into + b"\x1f\x8b\x08" + bytes(7) + streams[label])
    # Padding is read outside of the place that rewords zlib's errors.
    padding = packed(START + header(TOP + "a", 5) + b"part.")
    extract("deflate-padding-block-type", padding + b"\x1f\x8b\x08" + bytes(7) + b"\x07")
    extract("gzip-padding-crc", member(generate.deflate(START), START) + packed(file(TOP + "a", b"part.")[:517], crc=1))
    # zlib reads on behind the limit of a read, up to the next byte to write: with a bad symbol there
    # the first read fails, and with a byte before it the first read gives everything.
    for label, size in {"at-limit": 131072, "behind-limit": 131073}.items():
        lead = START + header(TOP + "a", size)
        body, left = Bits().number(0b010, 3), size - len(lead) - 1
        for byte in lead + b"\0" + bytes(left % 258):
            body.code(f"{0x30 + byte:08b}")
        for _ in range(left // 258):
            body.code("11000101" "00000")
        extract(f"deflate-{label}", b"\x1f\x8b\x08" + bytes(7) + body.code("11000110").bytes())


def damaged_tar():
    whole = tar(GOOD)
    for label, data in {"zeros": bytes(1024), "one-block": bytes(512), "short": bytes(100), "header-cut": START[:300]}.items():
        extract(f"tar-{label}", packed(data))
    text = FILES["payload/a.md"][0]
    behind = folder("/behind")  # refused where the archive did not end before it
    # Each as the first member and behind another one, where most of them end the archive.
    for label, blocks in {
            "bad-checksum": header(TOP + "a", checksum=b"000000\0 "), "checksum-text": header(TOP + "a", checksum=b"x" * 8),
            "bad-mode": header(TOP + "a", put=[(100, b"8")]), "mode-not-ascii": header(TOP + "a", put=[(100, b"\xe9")]),
            "bad-uid": header(TOP + "a", put=[(108, b"x")]), "bad-size": header(TOP + "a", put=[(124, b"1__0\0")]),
            "bad-device": header(TOP + "a", put=[(329, b"z")]), "negative-size": header(TOP + "a", put=[(124, b"-0000000001\0")]),
            "negative-size-directory": folder(TOP + "a", put=[(124, b"-0000000001\0")]),
            "contents-cut": header(TOP + "a", 600) + b"part", "padding-cut": header(TOP + "a", 5) + b"part.",
            "extended-negative-size": header("x", put=[(124, b"\xff" * 12)], kind=b"x"),
            "extended-at-end": pax(("path", "a")), "extended-cut": header("x", 2000, kind=b"L") + b"name",
            "extended-then-zeros": pax(("path", "a")) + bytes(1024), "extended-then-cut": pax(("path", "a")) + START[:9],
            "extended-then-bad": pax(("path", "a")) + b"x" * 512, "extended-twice-then-bad": pax(("path", "a")) * 2 + b"x" * 512,
            "extended-negative-pax-size": pax(("size", -1)) + file(TOP + "a", text),
            "extended-inner-negative-size": extended(b"n", b"L") + pax(("size", -1)) + file(TOP + "a", text),
            "sparse-old": header(TOP + "a", kind=b"S", put=[(386, (b"%011o\0" % 0) * 8), (483, b"%011o\0" % 5)]),
            "sparse-old-bad-number": header(TOP + "a", kind=b"S", put=[(410, b"x")]),
            "sparse-old-more": header(TOP + "a", kind=b"S", put=[(482, b"\1")]) + bytes(504) + b"\1" + bytes(7) + bytes(512),
            "sparse-old-more-cut": header(TOP + "a", kind=b"S", put=[(482, b"\1")]) + bytes(400),
            "sparse-old-more-short": header(TOP + "a", kind=b"S", put=[(482, b"\1")]) + bytes(504),
            "sparse-old-more-bad": header(TOP + "a", kind=b"S", put=[(482, b"\1")]) + b"x" * 512}.items():
        extract(f"tar-first-{label}", packed(blocks))
        extract(f"tar-later-{label}", packed(START + blocks + behind * (len(blocks) % 512 == 0 and label != "extended-at-end")))
    for label, data in {
            "no-digits": b"path=a\n", "no-space": b"9path=a\n", "digits-21": b"000000000000000000010 path=a\n",
            "digits-20": b"0" * 18 + b"28 path=a\n", "length-short": b"4 a=\n", "length-long": b"600 path=a\n", "length-huge": b"9" * 20 + b" path=a\n",
            "length-wrong": b"9 path=a\n", "no-newline": b"10 path=ab", "no-equals": b"8 path\n", "no-keyword": b"5 =a\n",
            "length-in-digits": b"00000005 a=\n", "text-behind": record("path", "a") + b"x", "nul-behind": record("path", TOP + "b") + b"\0x"}.items():
        extract(f"pax-{label}", packed(START + extended(data) + file(TOP + "a", text) + behind))
    major = [("GNU.sparse.major", 1), ("GNU.sparse.minor", 0)]
    for label, blocks in {
            "map-text": pax(("GNU.sparse.map", "0,x")) + file(TOP + "a", text), "map-empty": pax(("GNU.sparse.map", "")) + file(TOP + "a", text),
            "map-not-utf-8": pax(("GNU.sparse.map", b"0,\xff'")) + file(TOP + "a", text),
            "map-past-end": pax(("GNU.sparse.map", "0,5,5,9000"), ("GNU.sparse.realsize", 9005)) + file(TOP + "a", text),
            "map-digits-4301": pax(("GNU.sparse.map", "9" * 4301)) + file(TOP + "a", text),
            "map-place-huge": pax(("GNU.sparse.map", f"0,{2 ** 70},1,5"), ("GNU.sparse.realsize", 5)) + file(TOP + "a", text),
            "map-seek-huge": pax(("GNU.sparse.map", f"{-2 ** 70},{2 ** 70 + 5}"), ("GNU.sparse.realsize", 5)) + file(TOP + "a", text),
            "offset-text": pax(("GNU.sparse.size", 5), ("GNU.sparse.offset", "x")) + file(TOP + "a", text),
            "numbytes-not-utf-8": pax(("GNU.sparse.size", 5), ("GNU.sparse.numbytes", b"\xff")) + file(TOP + "a", text),
            "size-text": pax(("GNU.sparse.size", "x")) + file(TOP + "a", text), "realsize-text": pax(("GNU.sparse.realsize", "1.5")) + file(TOP + "a", text),
            "realsize-global": pax(("GNU.sparse.realsize", ""), kind=b"g") + file(TOP + "a", text),
            "lines-none": pax(*major) + file(TOP + "a", text), "lines-text": pax(*major) + file(TOP + "a", b"x'\n"),
            "lines-not-ascii": pax(*major) + file(TOP + "a", "\u0661\n".encode()), "lines-long-text": pax(*major) + file(TOP + "a", b"'" * 300 + b"\n"),
            "lines-few": pax(*major) + file(TOP + "a", b"2\n0\n5\n"), "lines-negative": pax(*major) + file(TOP + "a", b"-1\n")}.items():
        extract(f"sparse-{label}", packed(START + blocks + behind))
    extract("tar-seek-huge", [GOOD[""], pax(("size", 5), kind=b"g"), header(TOP + "a", put=[(124, b"\x80\xff" + bytes(10))]) + padded(text)])
    extract("tar-global-negative-size", [GOOD[""], pax(("size", -5), kind=b"g"), file(TOP + "a", text)])
    extract("tar-skipped-past-end", packed(START + folder(TOP + "a") + pax(("size", 9000)) + folder(TOP + "b") + header(TOP + "c", 1024)))
    assert len(whole) % 512 == 0


def refused():
    x = b"x"
    for label, blocks in {
            "absolute": file("/tmp/a", x), "dots": file(TOP + "../a", x), "dots-inside": file(TOP + "payload/../../a", x), "dot": file("./" + TOP + "a", x),
            "double-slash": file(TOP + "/a", x), "backslash": file(TOP + "a\\b", x), "empty": file("", x), "slash": folder("/"),
            "nul": pax(("path", TOP + "a\0b")) + file("x", x), "not-utf-8": pax(("path", b"/\xff\xed\xa0\x80'")) + file("x", x),
            "header-not-utf-8": file("/\udcff\u00e9", x), "quote": file("/it's", x), "unprintable": file("/\u200b\x01\x7f", x),
            "other-top": file("elsewhere/a", x), "top-prefix": folder("workflow-9.0"), "duplicate": GOOD["payload/a.md"], "duplicate-directory": folder(TOP + "payload/"),
            "duplicate-top": GOOD[""], "file-as-directory": file(TOP + "payload/", x), "directory-as-file": folder(TOP + "payload/a.md"),
            "symlink": header(TOP + "l", kind=b"2", put=[(157, b"payload/a.md")]), "hard-link": header(TOP + "l", kind=b"1", put=[(157, b"payload/a.md")]),
            "character-device": header(TOP + "l", kind=b"3"), "block-device": header(TOP + "l", kind=b"4"), "fifo": header(TOP + "l", kind=b"6"),
            "contiguous": header(TOP + "l", kind=b"7"), "unknown-type": header(TOP + "l", kind=b"Z"), "link-as-top": header(TOP, kind=b"2"),
            "directory-mode": folder(TOP + "d", 0o700), "directory-mode-sticky": folder(TOP + "d", 0o1755), "file-mode": file(TOP + "f", x, 0o600),
            "file-mode-setuid": file(TOP + "f", x, 0o4755), "mode-negative": file(TOP + "f", x, put=[(100, b"-000644\0")]),
            "mode-base-256": file(TOP + "f", x, put=[(100, b"\x80" + b"\xff" * 7)]), "mode-base-256-negative": file(TOP + "f", x, put=[(100, b"\xff" * 8)]),
            "too-large": header(TOP + "f", 256 * 1024 * 1024), "too-large-pax": pax(("size", "9" * 60)) + header(TOP + "f"),
            "too-large-base-256": header(TOP + "f", put=[(124, b"\x80" + b"\xff" * 11)]),
            # Which of several comes first.
            "unsafe-link": header("/l", kind=b"2"), "outside-mode": folder("other", 0o700), "duplicate-link": header(TOP + "payload/a.md", kind=b"2"),
            "link-mode": header(TOP + "l", kind=b"2", mode=0o777), "mode-too-large": header(TOP + "f", 1 << 30, 0o600),
            }.items():
        with_member(f"member-{label}", blocks)
    extract("member-top-is-file", [file("workflow-9.0.1", x)])
    extract("member-top-is-file-mode", [file("workflow-9.0.1/", x, 0o600)])
    extract("member-largest", [GOOD[""], header(TOP + "f", 256 * 1024 * 1024), bytes(512)])

    def manifest(label, data=None, **changes):
        extract(f"manifest-{label}", members(manifest=data, **changes))

    deep = b"[" * 1001 + b"]" * 1001
    for label, data in {
            "text": b"not json", "empty": b"", "list": b"[]", "string": b'"workflow_version"', "number": b"1", "null": b"null", "comma": b'{"a": 1,}',
            "not-utf-8": b'{"it\'s": \xff}', "not-utf-8-end": b'"\xe2\x82', "utf-16": '{"a": 1}'.encode("utf-16"), "utf-16-cut": "{".encode("utf-16") + b"x",
            "utf-32-cut": "{".encode("utf-32") + b"xy", "bom": b"\xef\xbb\xbf{}", "bom-not-utf-8": b"\xef\xbb\xbf{\xff",
            "digits-4301": b"9" * 4301, "no-version": b"{}"}.items():
        manifest(label, data)
    manifest("utf-16-whole", json.dumps(document(FILES)).encode("utf-16"))
    extract("manifest-lone-surrogate", members(manifest=json.dumps(document(FILES, note="\ud800")).encode()), defect="DIV-LONE-SURROGATE")
    extract("manifest-deep", members(manifest=json.dumps(document(FILES)).encode()[:-1] + b', "deep": ' + deep + b"}"), defect="DIV-NESTING")
    for label, version in {"null": None, "number": 9, "float": 9.0, "list": ["9.0.1"], "other": "9.0.2", "quote": "it's"}.items():
        manifest(f"version-{label}", workflow_version=version)
    for label, version in {"number": 9, "null": None, "float": 1e16, "list": ["a"]}.items():
        extract(f"manifest-version-{label}-top", members(workflow_version=version, top=f"workflow-{version}"))
    extract("version-other", GOOD, "dest", "1.0.0")
    extract("version-empty", GOOD, "dest", "")
    extract("version-before-top", members(top="workflow-1"), "dest", "it's")
    extract("top-other", members(top="workflow-1.0.0"))
    extract("top-before-mode", [folder("other"), file("other/manifest.json", json.dumps(document(FILES)).encode(), 0o755)])
    replaced("manifest-mode", "manifest.json", file(TOP + "manifest.json", json.dumps(document(FILES)).encode(), 0o755))
    replaced("manifest-missing", "manifest.json")
    extract("manifest-is-directory", [GOOD[""], folder(TOP + "manifest.json")])
    good = document(FILES)["artifacts"][0]
    for label, value in {"missing": MISSING, "null": None, "number": 1, "text": "ab", "object": {"a": 1}, "nulls": [None], "lists": [[]]}.items():
        manifest(f"artifacts-{label}", artifacts=value)
    manifest("templates-missing", templates=MISSING)
    manifest("templates-true", templates=True)
    manifest("artifacts-number-templates-missing", artifacts=1, templates=MISSING)
    for label, location in {"missing": MISSING, "null": None, "list": ["it's"], "float": 1.5, "empty": "", "absolute": "/a", "dots": "a/../b", "slash": "payload/a.md/",
                            "backslash": "a\\b", "nul": "a\0", "manifest": "manifest.json", "twice": "templates/T", "not-ascii": "\u00e9\u200b"}.items():
        row = {key: value for key, value in {**good, "location": location}.items() if value is not MISSING}
        manifest(f"location-{label}", artifacts=[row, *document(FILES)["artifacts"][1:]])
    for key, values in {"sha256": {"missing": MISSING, "null": None, "upper": good["sha256"].upper()},
                        "size": {"missing": MISSING, "float": 5.0, "other": 6, "text": "5", "null": None},
                        "executable": {"missing": MISSING, "true": True, "text": "no", "empty": "", "nan": float("nan"), "zero": 0}}.items():
        for label, value in values.items():
            row = {name: found for name, found in {**good, key: value}.items() if found is not MISSING}
            manifest(f"record-{key}-{label}", artifacts=[row, *document(FILES)["artifacts"][1:]])
    manifest("record-size-true", artifacts=[{**good, "size": True}, *document(FILES)["artifacts"][1:]])
    manifest("no-upstream", upstream=MISSING)
    manifest("no-files", json.dumps(document({})).encode())
    extract("only-a-manifest", members({}))
    extract("files-differ", [*(b for n, b in members(files={**FILES, "payload/\u00e9'": (x, False)}).items() if n != "payload/a.md"),
                             file(TOP + "\uffff", x), pax(("path", TOP + "\U0001f600")) + file("x", x), file(TOP + "b\udcff", x), file(TOP + "B", x)])
    replaced("files-missing", "payload/a.md")
    replaced("contents-differ", "payload/a.md", file(TOP + "payload/a.md", b"tExt\n"))
    replaced("contents-longer", "payload/a.md", file(TOP + "payload/a.md", b"text\n\n"))
    replaced("mode-executable", "payload/a.md", file(TOP + "payload/a.md", b"text\n", 0o755))
    replaced("mode-not-executable", "payload/run.sh", file(TOP + "payload/run.sh", b"#!/bin/sh\n"))
    with_member("directories-differ", folder(TOP + "z"), folder(TOP + "payload/\u00e9"), folder(TOP + "payload/b\udcff"))
    with_member("files-before-directories", folder(TOP + "z"), file(TOP + "y", x))
    rows = {"a": (x, False), "a/b": (x, False)}
    extract("file-below-file", [GOOD[""], file(TOP + "manifest.json", json.dumps(document(rows)).encode()),
                                file(TOP + "a", x), file(TOP + "a/b", x)], normalize=STAGING)
    long = {"n" * 256: (x, False)}
    extract("name-too-long", [GOOD[""], file(TOP + "manifest.json", json.dumps(document(long)).encode()),
                              pax(("path", TOP + "n" * 256)) + file("x", x)], normalize=STAGING)


def destinations():
    extract("dest-directory", GOOD, "out", files={"out/x": b"x"})
    extract("dest-file", GOOD, "out", files={"out": b"x"})
    extract("dest-dangling-link", GOOD, "out", files={"out": {"symlink": "none"}})
    extract("dest-link", GOOD, "out", files={"out": {"symlink": "d"}, "d/x": b"x"})
    extract("dest-current", GOOD, "")
    extract("dest-parents", GOOD, "./a//b/out/")
    extract("dest-parents-refused", b"", "a/b/out")
    extract("dest-below-file", GOOD, "f/out", files={"f": b"x"})
    extract("dest-below-file-twice", GOOD, "f/a/out", files={"f": b"x"})
    extract("dest-below-link", GOOD, "l/out", files={"l": {"symlink": "d"}, "d/x": b"x"})
    extract("dest-nul", GOOD, "a\0b")
    extract("dest-not-ascii", GOOD, "\u00e9 x")
    extract("dest-exists-and-no-archive", GOOD, "out", files={"out/x": b"x", "p.tar.gz": b""})
    extract("dest-parent-closed", GOOD, "d/x/out", files={"d/x/y": b""}, chmod={"d": "0o000"})
    for label, archive in {"missing": "none", "directory": "d", "nul": "a\0", "spelled": ".//p.tar.gz", "below-file": "p.tar.gz/x", "current": "."}.items():
        case(f"archive-{label}", "extract", archive, "dest", files={"p.tar.gz": packed(tar(GOOD)), "d/x": b"x"})
    extract("archive-closed", GOOD, chmod={"p.tar.gz": "0o000"})


def limits():
    """What Python reads and the port refuses."""
    stream, data = zeros(17 * 1024 * 1024)
    pad = bytes(-len(data) % 512)
    extract("limit-long-link", packed(header("x", len(data), kind=b"K")) + member(stream, data) + packed(pad + tar(GOOD)),
            defect="DIV-ARCHIVE-LIMITS")
    link = extended(b"link\0", b"K")
    body, left = Bits().number(0b011, 3), 304 * len(link)
    for byte in link:
        body.code(f"{0x30 + byte:08b}")
    while left:
        length = 258 if left >= 258 else min(left, 10)
        body.code("11000101" if length == 258 else f"{length - 2:07b}").code("10011").number(255, 8)  # 1,024 back
        left -= length
    extract("limit-chain", member(body.code("0000000").bytes(), link * 305) + packed(tar(GOOD)), defect="DIV-ARCHIVE-LIMITS")
    steps = ",".join(f"{at},150000,{at + 150000},-150000" for at in range(0, 102 * 150000, 150000))
    stream, data = zeros(150000)
    sparse = pax(("GNU.sparse.map", steps), ("GNU.sparse.realsize", 102 * 150000)) + header(TOP + "a", len(data))
    extract("limit-steps-back", packed(START + sparse) + member(stream, data) + packed(bytes(-len(data) % 512 + 1024)),
            defect="DIV-ARCHIVE-LIMITS")


def write(folder):
    for name, (spec, files) in FOUND.items():
        target = folder / name
        shutil.rmtree(target / "input", ignore_errors=True)
        target.mkdir(parents=True, exist_ok=True)
        (target / "case.json").write_text(json.dumps(spec, indent=2, ensure_ascii=False) + "\n", "utf-8")
        if files:
            parity.store_tree(target / "input", files)


def contents(folder):
    """Every generated file below `folder`: a link's target, or the bytes."""
    found = {}
    for name in sorted(path.name for path in folder.glob("m2-*")):
        for path in [folder / name / "case.json", *(folder / name / "input").rglob("*")]:
            if path.is_symlink():
                found[path.relative_to(folder)] = path.readlink()
            elif path.is_file():
                found[path.relative_to(folder)] = path.read_bytes()
    return found


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true")
    options = parser.parse_args()
    for group in (names, accepted, damaged_gzip, damaged_tar, refused, destinations, limits):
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
