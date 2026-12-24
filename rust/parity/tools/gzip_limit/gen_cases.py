#!/usr/bin/env python3
"""Writes the `fp-man-archived-limit-*` function cases into CASESDIR: `case.json` and
`input/arc.tar.gz`; `parity.py record` writes `expected/`. Each case runs
`compute_archived_bundle_id` over a bundle archive whose decompressed bytes end exactly where one
of Python's 128 KiB reads ends, so the end of the stream, or the damage just before it, belongs
to that read.

Deterministic for one zlib (fixed member metadata, `mtime=0`). Reads nothing from the repository.
Usage: gen_cases.py CASESDIR"""
import gzip
import io
import json
import pathlib
import sys
import tarfile
import zlib

READ = 128 * 1024
MANIFEST = b"stage: plan\n"


def bundle(size):
    """A tar of `current/` whose last member's data end at `size`, without end blocks."""
    out = io.BytesIO()
    with tarfile.open(fileobj=out, mode="w", format=tarfile.GNU_FORMAT) as tar:
        def add(name, data, kind=tarfile.REGTYPE, mode=0o644):
            info = tarfile.TarInfo(name)
            info.type, info.mode, info.size = kind, mode, len(data)
            tar.addfile(info, io.BytesIO(data))
        add("current", b"", tarfile.DIRTYPE, 0o755)
        add("current/MANIFEST.md", MANIFEST)
        add("current/zeros.bin", bytes(size - tar.offset - tarfile.BLOCKSIZE))
        assert tar.offset == size
    return out.getvalue()[:size]


def packed(tar):
    return gzip.compress(tar, mtime=0)


def damaged(tar):
    """`tar` packed with an empty last block, the type of which one flipped bit makes invalid."""
    packer = zlib.compressobj(9, zlib.DEFLATED, 31)
    data = packer.compress(tar) + packer.flush(zlib.Z_SYNC_FLUSH)
    end = packer.flush()
    assert end[:2] == b"\x03\x00"
    return data + b"\x07" + end[1:]


# Five reads are 64 records of 10,240 bytes, the size `tar -czf` pads to.
WHOLE = bundle(5 * READ - 1024) + bytes(1024)
CASES = {
    "no-end-blocks": ("a tar without end blocks that ends with a read", packed(bundle(READ))),
    "whole": ("a tar as `tar -czf` writes it that ends with a read", packed(WHOLE)),
    "whole-damaged-end": ("the same with a damaged last deflate block: the read that reaches "
                          "the end raises", damaged(WHOLE)),
}


def main(argv):
    if len(argv) != 2:
        sys.exit(__doc__)
    for label, (description, archive) in CASES.items():
        case = {
            "id": "fp-man-archived-limit-" + label, "kind": "function", "description": description,
            "function": {"python": "parity_wrappers.fp_compute_archived_bundle_id",
                         "rust_op": "fingerprint.compute_archived_bundle_id",
                         "rust_shim": ["{RUST_TARGET}/workflow-core-parity-shim"]},
            "args": ["arc.tar.gz", ".scr-tmp"], "cwd_tree": True, "env": {}, "normalize": [],
        }
        folder = pathlib.Path(argv[1]) / case["id"]
        (folder / "input").mkdir(parents=True, exist_ok=True)
        (folder / "input" / "arc.tar.gz").write_bytes(archive)
        (folder / "case.json").write_text(json.dumps(case, indent=2) + "\n")
    print(len(CASES), "cases")


if __name__ == "__main__":
    main(sys.argv)
