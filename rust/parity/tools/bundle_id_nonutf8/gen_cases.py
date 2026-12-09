#!/usr/bin/env python3
"""Writes the `fp-bundle-id-nonutf8-*` function cases into CASESDIR: `case.json` and
`input/arc.tar.gz`; `parity.py record` writes `expected/` (and `record-rust` the `expected-rust/`
of the one divergence case). Each case runs `compute_archived_bundle_id` over a bundle archive
whose `current/` holds entry names that are not valid UTF-8, names spelled with the text
`\\udcXX`, or both: an archive is the input that carries such a name byte for byte (git and the
harness JSON cannot). Python keys an entry by the surrogate-escaped `str` of its name, sorts the
keys by code point and writes a lone surrogate as its own `\\uXXXX` escape in the canonical JSON;
the cases pin that the Rust digest is the same.

Deterministic: the same inputs give byte-identical cases (gzip `mtime=0`, no file name, fixed
member metadata). Reads nothing from the repository.
Usage: gen_cases.py CASESDIR"""
import gzip
import io
import json
import pathlib
import shutil
import sys
import tarfile

SHIM = ["{RUST_TARGET}/workflow-core-parity-shim"]
PREFIX = "fp-bundle-id-nonutf8-"
CASES = {}
MANIFEST = (b"MANIFEST.md", b"stage: plan\n")


def name_str(raw):
    """The `str` tarfile writes back as `raw` (`surrogateescape`, as `os.fsdecode`)."""
    return raw.decode("utf-8", "surrogateescape")


def archive(members):
    """A gzip'd GNU tar of `current/` with `members`: (relative name bytes, content bytes or
    None for a directory, executable flag, symlink target or None)."""
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w", format=tarfile.GNU_FORMAT,
                      encoding="utf-8", errors="surrogateescape") as tf:
        def add(rel, data=None, kind=tarfile.REGTYPE, mode=0o644, target=""):
            info = tarfile.TarInfo(name_str(b"current/" + rel if rel else b"current"))
            info.type, info.mode, info.mtime = kind, mode, 0
            info.uid = info.gid = 0
            info.uname = info.gname = ""
            info.linkname = target
            if data is not None:
                info.size = len(data)
                tf.addfile(info, io.BytesIO(data))
            else:
                tf.addfile(info)

        add(b"", kind=tarfile.DIRTYPE, mode=0o755)
        made = set()
        for rel, data, executable, target in members:
            parts = rel.split(b"/")
            for i in range(1, len(parts)):
                d = b"/".join(parts[:i])
                if d not in made:
                    made.add(d)
                    add(d, kind=tarfile.DIRTYPE, mode=0o755)
            if target is not None:
                add(rel, kind=tarfile.SYMTYPE, mode=0o777, target=name_str(target))
            elif data is None:
                made.add(rel)
                add(rel, kind=tarfile.DIRTYPE, mode=0o755)
            else:
                add(rel, data, mode=0o755 if executable else 0o644)
    out = io.BytesIO()
    with gzip.GzipFile(filename="", mode="wb", fileobj=out, mtime=0, compresslevel=9) as gz:
        gz.write(buf.getvalue())
    return out.getvalue()


def add(label, description, files, defect=None):
    """`files`: [(name bytes, content bytes)], plus `(name, content, True)` for an executable,
    `(name, None)` for an empty directory and `(name, None, False, target)` for a symlink."""
    cid = PREFIX + label
    assert cid not in CASES, cid
    members = [MANIFEST + (False, None)]
    for f in files:
        rel, data = f[0], f[1]
        members.append((rel, data, f[2] if len(f) > 2 else False, f[3] if len(f) > 3 else None))
    case = {
        "id": cid, "kind": "function", "description": description,
        "function": {"python": "parity_wrappers.fp_compute_archived_bundle_id",
                     "rust_op": "fingerprint.compute_archived_bundle_id", "rust_shim": SHIM},
        "args": ["arc.tar.gz", ".scr-tmp"], "cwd_tree": True, "env": {}, "normalize": [],
    }
    if defect:
        case["defect"] = defect
    CASES[cid] = (case, archive(members))


LIT = b"\\udcff"  # the six characters a byte 0xff used to be keyed by

# --- one name, then the two spellings together -------------------------------------------------
add("byte-ff", "an entry named with the byte 0xff", [(b"\xff", b"raw\n")])
add("byte-ff-ext", "an entry named 0xff followed by .md", [(b"\xff.md", b"raw\n")])
add("literal-udcff", "an entry named with the six characters \\udcff", [(LIT, b"literal\n")])
add("byte-and-literal", "an entry named 0xff and one named \\udcff, distinct contents",
    [(b"\xff", b"raw\n"), (LIT, b"literal\n")])
add("byte-and-literal-same-content", "an entry named 0xff and one named \\udcff, same content",
    [(b"\xff", b"same\n"), (LIT, b"same\n")])
add("byte-and-literal-literal-changed", "as byte-and-literal, the \\udcff entry's content changed",
    [(b"\xff", b"raw\n"), (LIT, b"literal, changed\n")])
add("byte-and-literal-byte-changed", "as byte-and-literal, the 0xff entry's content changed",
    [(b"\xff", b"raw, changed\n"), (LIT, b"literal\n")])
add("byte-and-literal-literal-exec", "as byte-and-literal, the \\udcff entry executable",
    [(b"\xff", b"raw\n"), (LIT, b"literal\n", True)])
add("byte-and-literal-byte-exec", "as byte-and-literal, the 0xff entry executable",
    [(b"\xff", b"raw\n", True), (LIT, b"literal\n")])
add("literal-only-changed", "the \\udcff entry alone, other content", [(LIT, b"literal, changed\n")])
add("literal-uppercase", "an entry named \\uDCFF (upper-case hex) and one named 0xff",
    [(b"\xff", b"raw\n"), (b"\\uDCFF", b"upper\n")])
add("literal-latin1-and-byte", "an entry named \\udce9 and one named with the byte 0xe9",
    [(b"caf\xe9.txt", b"raw\n"), (b"caf\\udce9.txt", b"literal\n")])

# --- several bytes that are not UTF-8 -----------------------------------------------------------
add("several-bytes", "one name holding several bytes that are not UTF-8",
    [(b"a\x80b\xfe\xff.md", b"x\n")])
add("several-names", "several names with bytes that are not UTF-8",
    [(b"\x80", b"1\n"), (b"\xc3", b"2\n"), (b"\xfe\xfe", b"3\n"), (b"caf\xe9.txt", b"4\n")])
add("overlong-nul", "the overlong NUL C0 80", [(b"x\xc0\x80y", b"x\n")])
add("encoded-surrogate", "an encoded surrogate ED A0 80 beside the real U+D7FF",
    [(b"\xed\xa0\x80", b"s\n"), (b"\xed\x9f\xbf", b"d7ff\n")])
add("encoded-low-surrogate", "an encoded low surrogate ED B3 BF beside the byte 0xff",
    [(b"\xed\xb3\xbf", b"s\n"), (b"\xff", b"raw\n")])
add("truncated-sequence", "a truncated four-byte sequence F0 9F 98 then ASCII",
    [(b"\xf0\x9f\x98x", b"t\n"), (b"\xf0\x9f\x98\x80", b"full\n")])
add("beyond-max", "F4 90 80 80, past U+10FFFF", [(b"\xf4\x90\x80\x80", b"b\n")])
add("lone-continuation", "continuation bytes with no lead byte", [(b"\x80\x81\xbf", b"c\n")])
add("mixed-valid-invalid", "valid UTF-8 characters around bytes that are not",
    [("é".encode() + b"\xff" + "😀".encode() + b"\xe9", b"m\n")])

# --- directories ---------------------------------------------------------------------------------
add("nested-dir", "a nested directory and a file named with bytes that are not UTF-8",
    [(b"d\xff/sub\xfe/f\xff.txt", b"n\n"), (b"d\xff/plain.txt", b"p\n")])
add("nested-dir-and-literal", "a 0xff directory beside a \\udcff directory, same file names",
    [(b"d\xff/f.txt", b"raw\n"), (b"d\\udcff/f.txt", b"literal\n")])
add("nested-dir-literal-changed", "as nested-dir-and-literal, the \\udcff directory's file changed",
    [(b"d\xff/f.txt", b"raw\n"), (b"d\\udcff/f.txt", b"literal, changed\n")])
add("nested-empty-dir", "an empty directory named 0xff (no entry) beside a file",
    [(b"e\xff", None), (b"f.txt", b"f\n")])
add("dir-slash-sort", "a/b, a-b and a+0x80 (a '/' sorts before every surrogate)",
    [(b"a/b", b"1\n"), (b"a-b", b"2\n"), (b"a\x80", b"3\n"), (b"a0", b"4\n")])

# --- the order of the keys: code points, not UTF-8 bytes or UTF-16 units --------------------------
add("order-bmp-surrogate-astral",
    "U+D7FF, 0xff (U+DCFF), U+E000, U+FFFD, U+FFFF and U+1F600: code-point order",
    [("퟿".encode(), b"1\n"), (b"\xff", b"2\n"), ("".encode(), b"3\n"),
     ("�".encode(), b"4\n"), ("￿".encode(), b"5\n"), ("😀".encode(), b"6\n")])
add("order-surrogate-vs-astral", "0x80 (U+DC80) against U+10000 and U+10FFFF",
    [(b"\x80", b"1\n"), ("\U00010000".encode(), b"2\n"), ("\U0010ffff".encode(), b"3\n")])
add("order-surrogate-run", "the bytes 0x80, 0xbf, 0xc0, 0xff, each alone, in reverse archive order",
    [(b"\xff", b"1\n"), (b"\xc0", b"2\n"), (b"\xbf", b"3\n"), (b"\x80", b"4\n")])
add("order-prefix", "a name, the same name followed by 0xff and followed by U+FFFF",
    [(b"p", b"1\n"), (b"p\xff", b"2\n"), (b"p" + "￿".encode(), b"3\n"),
     (b"p" + "😀".encode(), b"4\n"), (b"p~", b"5\n"), (b"p\x7f", b"6\n")])
add("order-literal-vs-byte", "the six characters \\udcff and the byte 0xff after a common prefix",
    [(b"k\\udcff", b"1\n"), (b"k\xff", b"2\n"), (b"k\\", b"3\n"), (b"k]", b"4\n")])
add("order-latin1-vs-byte", "U+00FF (C3 BF) beside the byte 0xff",
    [("ÿ".encode(), b"1\n"), (b"\xff", b"2\n")])

# --- escaping in the canonical JSON ---------------------------------------------------------------
add("escapes-around-byte", "a quote, a backslash and DEL beside a byte that is not UTF-8",
    [(b'q"\xff', b"1\n"), (b"b\\\xff", b"2\n"), (b"d\x7f\xff", b"3\n")])

# --- errors that name the entry -------------------------------------------------------------------
add("foreign-field-byte-name", "a bundle_id line in a file named 0xff.md: repr in the error",
    [(b"\xff.md", b"bundle_id: " + b"a" * 64 + b"\n")])
add("foreign-field-literal-name", "a bundle_id line in a file named \\udcff.md: repr in the error",
    [(LIT + b".md", b"bundle_id: " + b"a" * 64 + b"\n")])
add("foreign-field-quote-byte-name", "a bundle_id line in a file whose name holds ' and 0xff",
    [(b"it's\xff", b"bundle_id: " + b"b" * 64 + b"\n")])
add("symlink-byte-name-str-divergence",
    "a symlink named 0xff: UnsupportedPathTypeError shows str(rel), the \\udcXX text in Rust",
    [(b"\xff", None, False, b"MANIFEST.md")], defect="DIV-NONUTF8-PATH-STR")


def main(argv):
    if len(argv) != 2:
        sys.exit(__doc__)
    root = pathlib.Path(argv[1])
    for cid, (case, arc) in CASES.items():
        d = root / cid
        if d.exists():
            shutil.rmtree(d)
        (d / "input").mkdir(parents=True)
        (d / "input" / "arc.tar.gz").write_bytes(arc)
        (d / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=False) + "\n")
    print(len(CASES), "cases")


if __name__ == "__main__":
    main(sys.argv)
