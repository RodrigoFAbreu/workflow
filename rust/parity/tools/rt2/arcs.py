#!/usr/bin/env python3
"""Measure frozen retention and tar writer branches with CPython sys.monitoring.

Usage: arcs.py CASESDIR SCRATCH OUT.json
"""
import errno
import io
import json
import os
from pathlib import Path
import stat
import sys
import tarfile
import tempfile
from types import CodeType, SimpleNamespace
from unittest.mock import patch

PARITY = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(PARITY))
from oracle import frozen_scripts  # noqa: E402

sys.path[:0] = [str(PARITY / "adapters"), str(frozen_scripts())]
import parity as harness  # noqa: E402
import parity_wrappers as wrappers  # noqa: E402
import workflow_retention as rt  # noqa: E402

RETENTION = [
    rt._Hashing.__init__, rt._Hashing.read, rt._tarinfo, rt._pack, rt._pack_to,
    rt._reap, rt._stderr_of, rt._stderr_of_dead, rt._expected_name, rt._comparable,
    rt._verify, rt._archive_table, rt._hash_folder, rt._differences,
    rt._bad_archive, rt._mismatch, rt._incomplete_note,
]
WALK = [rt._walk_folder, rt._open_file, rt._readlink_at, rt._record, rt._kind_of]
TAR = [
    tarfile.TarInfo.get_info, tarfile.TarInfo.tobuf, tarfile.TarInfo.create_pax_header,
    tarfile.TarInfo._create_pax_generic_header, tarfile.TarInfo._create_header,
    tarfile.TarInfo._create_payload, tarfile.TarFile.addfile, tarfile.TarFile.close,
    tarfile._Stream._Stream__write, tarfile.copyfileobj,
]

MONITOR = sys.monitoring
HITS = set()


def codes_of(code):
    yield code
    for inner in code.co_consts:
        if isinstance(inner, CodeType):
            yield from codes_of(inner)


def identity(code):
    return f"{Path(code.co_filename).stem}:{code.co_qualname}:{code.co_firstlineno}"


def run(case, scratch):
    with tempfile.TemporaryDirectory(prefix="arcs-", dir=scratch) as name:
        tmp = Path(name)
        home, cwd = tmp / "home", tmp / "cwd"
        home.mkdir()
        cwd.mkdir()
        (home / "empty-gitconfig").touch()
        env = harness.hermetic_env(case, home, {"GIT_CEILING_DIRECTORIES": str(tmp)})
        if (case.dir / "input").is_dir():
            harness.materialise_tree(case.dir / "input", cwd)
        spec = case.spec
        if case.kind == "function":
            fn = spec["function"]["python"].split(".")[-1]
            args = spec["args"]
        else:
            fn = spec["argv"]["python"][-1].split(".")[-1]
            args = json.loads(spec["stdin"])["args"]
        harness.apply_chmod(case, cwd)
        old_dir, old_env = os.getcwd(), dict(os.environ)
        try:
            os.chdir(cwd)
            os.environ.clear()
            os.environ.update(env)
            HITS.clear()
            try:
                getattr(wrappers, fn)(*args)
            except Exception:
                pass  # An exception is also an outcome.
            return sorted(HITS)
        finally:
            os.chdir(old_dir)
            os.environ.clear()
            os.environ.update(old_env)
            harness.restore_permissions(tmp)


def fault_runs(scratch):
    """Cover error paths that depend on I/O faults or changes during a walk."""
    original_read = os.read
    original_fstat = os.fstat
    original_open = os.open
    original_add = tarfile.TarFile.addfile

    def denied(*_args, **_kwargs):
        raise OSError(errno.EIO, os.strerror(errno.EIO))

    def resize_metadata(fd):
        st = original_fstat(fd)
        if not stat.S_ISREG(st.st_mode):
            return st
        return SimpleNamespace(st_mode=st.st_mode, st_nlink=st.st_nlink, st_size=st.st_size + 1,
                               st_mtime_ns=st.st_mtime_ns, st_ctime_ns=st.st_ctime_ns)

    def shrink(fd, size):
        return b"" if stat.S_ISREG(original_fstat(fd).st_mode) else original_read(fd, size)

    def grow(fd, size):
        return b"!" if size == 1 and stat.S_ISREG(original_fstat(fd).st_mode) else original_read(fd, size)

    def read_fault(fd, size):
        if stat.S_ISREG(original_fstat(fd).st_mode):
            denied()
        return original_read(fd, size)

    def disk_full(tar, info, source=None):
        if source is not None:
            source.read(info.size)
            raise OSError(errno.ENOSPC, os.strerror(errno.ENOSPC))
        return original_add(tar, info, source)

    def open_fault(name, flags, *args, **kwargs):
        if name == "a":
            denied()
        return original_open(name, flags, *args, **kwargs)

    def open_fallback(name, flags, *args, **kwargs):
        if name == "a" and flags & getattr(os, "O_NOATIME", 0):
            raise PermissionError(errno.EPERM, os.strerror(errno.EPERM), name)
        return original_open(name, flags, *args, **kwargs)

    def walk_vanished(*_args, **_kwargs):
        yield from ()
        raise FileNotFoundError(errno.ENOENT, os.strerror(errno.ENOENT), "item")

    def readlink_vanished(*_args, **_kwargs):
        raise FileNotFoundError(errno.ENOENT, os.strerror(errno.ENOENT), "link")

    rows = {}
    paths = [
        ("stat-changed", patch.object(os, "fstat", resize_metadata), "folder_changed"),
        ("short-read", patch.object(os, "read", shrink), "folder_changed"),
        ("extra-byte", patch.object(os, "read", grow), "folder_changed"),
        ("read-eio", patch.object(os, "read", read_fault), "unreadable"),
        ("open-eio", patch.object(os, "open", open_fault), "folder_changed"),
        ("walk-vanished", patch.object(os, "fwalk", walk_vanished), "folder_changed"),
        ("walk-empty", patch.object(os, "fwalk", return_value=iter(())), "folder_changed"),
        ("link-vanished", patch.object(os, "readlink", readlink_vanished), "folder_changed"),
        ("link-eio", patch.object(os, "readlink", denied), "unreadable"),
        ("open-noatime-fallback", patch.object(os, "open", open_fallback), None),
    ]
    with tempfile.TemporaryDirectory(prefix="arcs-faults-", dir=scratch) as name:
        old = os.getcwd()
        try:
            os.chdir(name)
            Path("item").mkdir()
            Path("item/a").write_bytes(b"abc")
            os.symlink("a", "item/link")
            root = os.open(".", os.O_DIRECTORY)
            try:
                for label, inject, expected in paths:
                    for command, run_folder in (("pack", lambda: rt._pack(root, "item", tar)),
                                                ("hash", lambda: rt._hash_folder(root, "item"))):
                        with tarfile.open(fileobj=io.BytesIO(), mode="w|", format=tarfile.PAX_FORMAT) as tar:
                            HITS.clear()
                            with inject:
                                observed = None
                                try:
                                    run_folder()
                                except rt.RetentionError as exc:
                                    observed = exc.code
                                assert observed == expected, (label, command, observed)
                            rows[f"{command}-{label}"] = sorted(HITS)
                with tarfile.open(fileobj=io.BytesIO(), mode="w|", format=tarfile.PAX_FORMAT) as tar:
                    HITS.clear()
                    with patch.object(tarfile.TarFile, "addfile", disk_full):
                        try:
                            rt._pack(root, "item", tar)
                        except OSError as exc:
                            assert exc.errno == errno.ENOSPC
                        else:
                            raise AssertionError("the tar write should fail")
                    rows["pack-disk-full"] = sorted(HITS)
            finally:
                os.close(root)
        finally:
            os.chdir(old)

    HITS.clear()
    rt._reap(SimpleNamespace(poll=lambda: None, kill=lambda: None, wait=lambda: None,
                             stdin=SimpleNamespace(close=denied), stdout=None, stderr=None))
    rows["reap-close-error"] = sorted(HITS)
    return rows


def summary(group, seen):
    totals = [0, 0, 0, 0]
    for code in sorted(group, key=identity):
        label = identity(code)
        possible = {line for _, _, line in code.co_lines()
                    if line is not None and line != code.co_firstlineno}
        branches = {(start, end) for start, left, right in code.co_branches() for end in (left, right)}
        missing = sorted(line for line in possible if ("line", label, line) not in seen)
        absent = sorted(arc for arc in branches if ("arc", label, *arc) not in seen)
        nlines = len(possible) - len(missing)
        narcs = len(branches) - len(absent)
        sites = {offset: line for start, end, line in code.co_lines() for offset in range(start, end, 2)}
        print(f"{label} {nlines}/{len(possible)} lines, {narcs}/{len(branches)} arcs"
              f" | lines {missing} | arcs {[(start, end, sites.get(start)) for start, end in absent]}")
        for i, value in enumerate((nlines, len(possible), narcs, len(branches))):
            totals[i] += value
    return totals


def main():
    cases_dir, scratch, out = map(Path, sys.argv[1:])
    groups = {name: {code for fn in functions for code in codes_of(fn.__code__)}
              for name, functions in (("retention", RETENTION), ("walk", WALK), ("tarfile", TAR))}
    codes = {code: identity(code) for group in groups.values() for code in group}

    def hit_line(code, line):
        HITS.add(("line", codes[code], line))

    def hit_arc(code, start, end):
        HITS.add(("arc", codes[code], start, end))

    def hit_raise(code, _offset, exc):
        HITS.add(("raise", codes[code], type(exc).__name__))

    tool = MONITOR.COVERAGE_ID
    MONITOR.use_tool_id(tool, "rt2-arcs")
    events = MONITOR.events
    MONITOR.register_callback(tool, events.LINE, hit_line)
    MONITOR.register_callback(tool, events.BRANCH_LEFT, hit_arc)
    MONITOR.register_callback(tool, events.BRANCH_RIGHT, hit_arc)
    MONITOR.register_callback(tool, events.RAISE, hit_raise)
    MONITOR.set_events(tool, events.RAISE)
    # RAISE is global, so restrict recorded exceptions to the selected code objects.
    def raise_if_target(code, offset, exc):
        if code in codes:
            hit_raise(code, offset, exc)

    MONITOR.register_callback(tool, events.RAISE, raise_if_target)
    for code in codes:
        MONITOR.set_local_events(tool, code, events.LINE | events.BRANCH_LEFT | events.BRANCH_RIGHT)
    rows = {case.id: run(case, scratch) for case in harness.discover(cases_dir) if case.id.startswith("rt2-")}
    faults = fault_runs(scratch)
    out.write_text(json.dumps({"cases": rows, "fault_probes": faults}, indent=2) + "\n")

    seen = {tuple(hit) for hits in rows.values() for hit in hits}
    supplemental = {tuple(hit) for hits in faults.values() for hit in hits}
    for group, group_codes in groups.items():
        lines, total_lines, arcs, total_arcs = summary(group_codes, seen)
        print(f"{group}: {len(rows)} cases, {lines}/{total_lines} body lines, {arcs}/{total_arcs} branch arcs")
        lines, total_lines, arcs, total_arcs = summary(group_codes, seen | supplemental)
        print(f"{group} including {len(faults)} fault probes: "
              f"{lines}/{total_lines} body lines, {arcs}/{total_arcs} branch arcs")


if __name__ == "__main__":
    main()
