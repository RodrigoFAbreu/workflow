#!/usr/bin/env python3
"""Build RT2 fixtures. Record the generated cases separately with parity.py."""
import argparse
import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile

PARITY = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(PARITY))
from parity import store_tree  # noqa: E402

CASES = {}


def add(op, name, args, *, files=None, executable=False, chmod=None, defect=None):
    cid = f"rt2-{op}-{name}"
    assert cid not in CASES
    body = {"id": cid, "kind": "cli" if executable else "function", "description": name,
            "cwd_tree": True, "env": {}, "normalize": []}
    py_name = f"parity_wrappers.rt2_{op}"
    rs_name = f"rt2.{op}"
    shim = "{RUST_TARGET}/workflow-core-parity-shim"
    if executable:
        body["argv"] = {"python": ["{PYTHON}", "{PARITY}/adapters/py_call.py", "--path", "{WF}/scripts",
                                    "--path", "{PARITY}/adapters", py_name], "rust": [shim]}
        body["stdin"] = json.dumps({"op": rs_name, "args": args})
    else:
        body["function"] = {"python": py_name, "rust_op": rs_name, "rust_shim": [shim]}
        body["args"] = args
    if chmod:
        body["chmod"] = chmod
    if defect:
        body["defect"] = defect
    CASES[cid] = body, files or {}


def config(op, name, files=None, *, executable=False, chmod=None, defect=None, **options):
    add(op, name, [options], files=files, executable=executable, chmod=chmod, defect=defect)


def raw(data):
    return {"hex": data.hex()}


def stamped(*names, stamp="1700000000.123456789"):
    return [[name, stamp] for name in names]


def compressed(data):
    return subprocess.check_output(["zstd", "-q", "-T1", "-c"], input=data)


def tar_bytes(*entries, fmt=tarfile.PAX_FORMAT):
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w|", format=fmt) as tar:
        for name, kind, value in entries:
            ti = tarfile.TarInfo(name)
            ti.type = kind
            payload = None
            if kind in (tarfile.REGTYPE, tarfile.AREGTYPE, tarfile.CONTTYPE):
                ti.size = len(value)
                payload = io.BytesIO(value)
            elif kind in (tarfile.SYMTYPE, tarfile.LNKTYPE):
                ti.linkname = value
            tar.addfile(ti, payload)
    return buf.getvalue()


def sample(*entries, fmt=tarfile.PAX_FORMAT):
    return {"arc.zst": compressed(tar_bytes(*entries, fmt=fmt))}


def octal_prefix_sample(*entries):
    data = bytearray(tar_bytes(*entries))
    data[100:108] = b"0o_755\0 "
    data[148:156] = b"        "
    data[148:156] = f"{sum(data[:512]):06o}\0 ".encode()
    return {"arc.zst": compressed(data)}


def pipe(direction, *commands):
    expected = "-q -T1 -c" if direction == "compress" else "-dc"
    check = f'[ "$*" = "{expected}" ] || exit 77'
    return {"fake-zstd": "#!/bin/sh\n" + "\n".join((check, *commands)) + "\n"}


def prepare():
    f, d, l = tarfile.REGTYPE, tarfile.DIRTYPE, tarfile.SYMTYPE
    root = ("item/", d, None)
    a = ("item/a", f, b"abc")
    ln = ("item/link", l, "a")
    bad_name = raw(b"item/\xff")
    bad_target = raw(b"\xfe")
    config("pack", "raw-refusal", files={"item/\udcfe": "x"}, hard=[[bad_name, raw(b"item/\xfe")]], raw_refusal=True)
    config("hash_folder", "raw-refusal", files={"item/\udcfe": "x"}, hard=[[bad_name, raw(b"item/\xfe")]], raw_refusal=True)
    config("archive_table", "raw-next-step", item=raw(b"item\xff"), raw_next_step=True)
    marker_name = "item/\U000f0000\U000f01ff".encode() + b"\xff"
    config("hash_folder", "marker-and-raw-name", files={"item/target": "x"}, hard=[[raw(marker_name), "item/target"]], raw_refusal=True)
    root_record = {"kind": "dir"}
    a_record = {"kind": "file", "path": "a", "size": 3,
                "sha256": hashlib.sha256(b"abc").hexdigest()}
    link_record = {"kind": "symlink", "path": "link", "target": "a"}

    for label, spec in {
        "plain": {"name": "item/a", "mode": 0o104751, "mtime_ns": 10_999_999_999, "size": 512},
        "directory": {"name": "item", "kind": "dir", "mode": 0o2750},
        "directory-slash": {"name": "item/", "kind": "dir"},
        "link": {"name": "item/z", "kind": "symlink", "linkname": "a", "mode": 0o120777},
        "name-100": {"name": "a" * 100},
        "name-101": {"name": "a" * 101},
        "utf8": {"name": "é" * 90 + "\N{SNOWMAN}", "kind": "symlink", "linkname": "é"},
        "binary-path": {"name": bad_name, "mtime_ns": -1},
        "binary-target": {"name": "item/l", "kind": "symlink", "linkname": bad_target},
        "long-link": {"name": "item/l", "kind": "symlink", "linkname": "t" * 101},
        "numeric-limits": {"name": "item", "size": 8**11 - 1, "uid": 8**7 - 1, "gid": 0,
                           "mtime_ns": (8**11 - 1) * 10**9},
        "numeric-pax": {"name": "item", "size": 8**11, "uid": 8**7, "gid": -1,
                        "mtime_ns": 8**11 * 10**9, "uname": "n" * 33, "gname": "Grüp"},
        "mtime-above-i64": {"name": "item", "mtime_ns": 9634176639469516898},
        "text-32": {"name": "item", "uname": "n" * 32, "gname": "g" * 32},
        "pax-full-block": {"name": "a" * 502},
        "pax-length-carry": {"name": "a" * 1000, "kind": "symlink", "linkname": "z" * 990},
    }.items():
        add("header", label, [spec])

    add("hashing", "bounded", ["input", 4, [2, 0, None, 100, -1]], files={"input": "abcdef"})
    add("hashing", "early-end", ["input", 7, [-1, None]], files={"input": "abc"})
    add("hashing", "os-error", ["input", 3, [0, 3, -1], True], files={"input": "abc"})
    add("stderr", "trim-replace-cap", [(b"\t " + b"\xff" + "é".encode() * 201 + b"\n").hex()])
    add("stderr", "dead", [b"\nreason\t".hex(), True])
    add("stderr", "none", [None])
    add("stderr", "io-error", ["", False, True])

    config("pack", "empty", dirs=["item"], stamp=stamped("item"), mode=[["item", 0o751]])
    config("pack", "boundaries", {f"item/{n:05}": b"x" * n for n in (0, 1, 511, 512, 513, 16383, 16384, 16385)},
           stamp=stamped("item", *(f"item/{n:05}" for n in (0, 1, 511, 512, 513, 16383, 16384, 16385))))
    config("pack", "year-2400", {"item/a": b"x"}, stamp=stamped("item", "item/a", stamp="13569465600.5"))
    config("pack", "trailer-record-boundary", {"item/a": b"x" * (17 * 512)},
           stamp=stamped("item", "item/a"))
    long_path = raw(b"item/" + b"n" * 108)
    wide = "item/é"
    mixed_files = {"item/z": b"data", "item/sub/a": b"nested", b"item/\xff": b"bytes", wide: b"utf8"}
    mixed = dict(links=[["item/dir-link", "sub"], [long_path, bad_target], ["item/broken", "missing"]],
                 stamp=stamped("item", "item/sub", "item/z", "item/sub/a", bad_name, wide,
                               "item/dir-link", long_path, "item/broken", stamp="-0.5"),
                 mode=[["item/z", 0o4751], ["item/sub", 0o2755]])
    config("pack", "mixed", mixed_files, **mixed)
    config("pack", "records", mixed_files, records=True, **mixed)
    config("hash_folder", "mixed", mixed_files, **mixed)
    config("pack_to", "real-pipe", mixed_files, executable=True, **mixed)
    config("pack_to", "empty", executable=True, dirs=["item"], stamp=stamped("item"))
    for op in ("pack", "hash_folder"):
        config(op, "missing")
        config(op, "not-directory", {"item": b"file"})
        config(op, "root-symlink", dirs=["elsewhere"], links=[["item", "elsewhere"]])
        config(op, "fifo", dirs=["item"], fifos=["item/fifo"])
        config(op, "hardlink", {"item/a": b"a"}, hard=[["item/b", "item/a"]])
        config(op, "folder-denied", dirs=["item"], mode=[["item", 0]])
        config(op, "child-folder-denied", dirs=["item/sub"], mode=[["item/sub", 0]])
        config(op, "file-denied", {"item/a": b"data"}, mode=[["item/a", 0]])

    config("pack_to", "missing-zstd", executable=True, dirs=["item"], zstd="./no-zstd")
    fake = dict(zstd="./fake-zstd", chmod={"fake-zstd": "0o755"}, executable=True)
    config("pack_to", "exit-status", pipe("compress", 'cat >/dev/null', 'printf " failure  \\n" >&2', 'exit 9'),
           dirs=["item"], **fake)
    config("pack_to", "literal-marker-stderr", pipe("compress", 'cat >/dev/null', 'printf "\U000f0000\U000f01ff" >&2', 'exit 9'), dirs=["item"], **fake)
    config("pack_to", "broken-pipe", pipe("compress", 'printf " closed  \\n" >&2', 'exec 0<&-', 'exit 9'),
           executable=True, zstd="./fake-zstd", chmod={"fake-zstd": "0o755"},
           dirs=["item"], large_fixture=True)
    config("pack_to", "walk-refusal", executable=True, zstd="zstd")
    config("pack_to", "signal-exit", pipe("compress", 'cat >/dev/null', 'kill -TERM "$$"'), dirs=["item"], **fake)

    for op in ("verify", "archive_table"):
        records = {"records": [root_record, a_record, link_record]} if op == "verify" else {}
        config(op, "valid", sample(root, a, ln), **records)
        config(op, "octal-prefix-underscore", octal_prefix_sample(root, a, ln), **records)
        config(op, "missing-input", **records)
        config(op, "missing-zstd", sample(root), zstd="./no-zstd", executable=True, **records)
        config(op, "symlink-input", {"elsewhere": b"file"}, links=[["arc.zst", "elsewhere"]], **records)
        config(op, "corrupt-compression", {"arc.zst": b"not compressed"}, executable=True, **records)
        config(op, "bad-header", {"arc.zst": compressed(b"N" * 512)}, **records)
        config(op, "truncated-header", {"arc.zst": compressed(b"bad")}, **records)
        full = tar_bytes(root, a, ln)
        config(op, "truncated-member", {"arc.zst": compressed(full[:1025])}, **records)
        config(op, "bad-following-header", {"arc.zst": compressed(full[:1536] + b"X" * 512)}, **records)
        config(op, "zstd-exit", {**sample(root, a, ln), **pipe("decompress", 'zstd -dc', 'printf " status text  \\n" >&2', 'exit 13')},
               **fake, **records)
        config(op, "empty-archive", sample(), **({"records": []} if op == "verify" else {}))
        config(op, "pipe-drain", {"arc.zst": compressed(full + b"\x00" * (1 << 20))}, **records)
        large = b"x" * ((1 << 20) + 1)
        large_rec = {**a_record, "size": len(large), "sha256": hashlib.sha256(large).hexdigest()}
        config(op, "multi-chunk", sample(root, ("item/a", f, large)),
               **({"records": [root_record, large_rec]} if op == "verify" else {}))

    config("verify", "missing-member", sample(root), records=[root_record, a_record])
    config("verify", "raw-refusal", sample(root, ("item/a\udcff\udcc3", f, b"abc")),
           records=[root_record, {**a_record, "path": raw(b"a\xfe")}], raw_refusal=True)
    config("archive_table", "raw-refusal", None,
           archive=raw(b"arc\xff.zst"), raw_refusal=True)
    config("verify", "wrong-name", sample(root, ("item/b", f, b"abc")), records=[root_record, a_record])
    config("verify", "inherited-stderr-refusal",
           {**sample(root, ("item/b", f, b"abc")),
            **pipe("decompress", 'sleep 10 </dev/null >/dev/null &', 'zstd -dc')},
           records=[root_record, a_record], **fake)
    CASES["rt2-verify-inherited-stderr-refusal"][0]["timeout"] = 3
    config("verify", "wrong-root-kind", sample(("item", f, b"")), records=[root_record])
    config("verify", "wrong-file-kind", sample(root, ("item/a", l, "abc")), records=[root_record, a_record])
    config("verify", "wrong-size", sample(root, ("item/a", f, b"abcd")), records=[root_record, a_record])
    config("verify", "wrong-target", sample(root, ("item/link", l, "b")), records=[root_record, link_record])
    config("verify", "wrong-link-kind", sample(root, ("item/link", f, b"a")), records=[root_record, link_record])
    config("verify", "wrong-content", sample(root, ("item/a", f, b"xyz")), records=[root_record, a_record])
    config("verify", "extra-member", sample(root, a), records=[root_record])
    config("archive_table", "outside", sample(root, ("outside", f, b"")))
    config("archive_table", "duplicate", sample(root, a, a))
    config("archive_table", "unsupported-type", sample(root, ("item/hard", tarfile.LNKTYPE, "item/a")))
    config("archive_table", "binary", sample(root, ("item/\udcff", l, "\udcfe")))
    config("archive_table", "gnu-long", sample(root, ("item/" + "q" * 170, l, "l" * 130), fmt=tarfile.GNU_FORMAT))
    config("archive_table", "pax-long", sample(root, ("item/" + "q" * 170, l, "l" * 130)))
    for sparse in ("gnu-sparse-member", "pax-sparse-record"):
        source = PARITY / "cases" / f"fp-man-archived-{sparse}" / "input" / "arc.tar.gz"
        config("archive_table", sparse, {"arc.zst": compressed(gzip.decompress(source.read_bytes()))},
               item="current", defect="DIV-TAR-SUBSET")

    add("comparable", "all-kinds", ["item", [root_record, {**a_record, "ctime_ns": 33},
                                            {**link_record, "mtime_ns": -5},
                                            {"kind": "file", "path": raw(b"\xff")}]])
    t = [["", "dir", 100, None, None], ["a", "file", 3, None, a_record["sha256"]],
         ["link", "symlink", 99, "a", None]]
    add("differences", "equal", [t, [root_record, a_record, link_record], False])
    t += [["not-here", "file", 3, None, "hash"], ["k", "dir", 0, None, None],
          ["other", "file", 3, None, "orig"]]
    records = [root_record, {**a_record, "size": 4}, {**link_record, "target": "b"},
               {"kind": "file", "path": "k"}, {"kind": "file", "path": "other", "size": 3, "sha256": "new"},
               {"kind": "dir", "path": "new"}]
    add("differences", "all-reasons", [t, records, False])
    add("differences", "allow-missing", [t, records, True])
    add("differences", "sorted-byte-names", [[], [{"path": raw(b"\xff")}, {"path": "é"}, {"path": "a"}], False])
    add("differences", "mismatch-single", [[], [root_record], False, "archive.zst"])
    add("differences", "mismatch-with-missing", [t, records, True, "archive.zst"])
    add("differences", "raw-mismatch-next-step", [t, records, True, raw(b"root\xff/archive.zst"), True])
    add("differences", "mismatch-ten", [[], [{"path": f"{i:02}"} for i in range(10)], False, "archive.zst"])
    add("differences", "mismatch-first-ten", [[], [{"path": f"{i:02}"} for i in range(11)], False, "archive.zst"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cases-dir", type=Path, default=PARITY / "cases")
    parser.add_argument("ids", nargs="*")
    args = parser.parse_args()
    prepare()
    for cid in args.ids or CASES:
        case, files = CASES[cid]
        folder = args.cases_dir / cid
        folder.mkdir(parents=True, exist_ok=True)
        (folder / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
        if files:
            store_tree(folder / "input", files)
    print(f"{len(args.ids or CASES)} cases")


if __name__ == "__main__":
    main()
