"""Probes of the frozen retention writer and archive comparison."""
import contextlib as _contextlib
import io as _io
import os as _os
from pathlib import Path as _Path
import subprocess as _subprocess
import tarfile as _tarfile
from types import SimpleNamespace as _Namespace

import workflow_retention as _rt


def _raw(value):
    return bytes.fromhex(value["hex"]) if isinstance(value, dict) else _os.fsencode(value)


def _path(value):
    return _os.fsdecode(_raw(value))


def _records(records):
    return [{**record, "path": _raw(record["path"]).hex(),
             "target": None if record["target"] is None else _raw(record["target"]).hex(),
             "ctime_ns": None} for record in records]


def _record(kind="dir", path="", target=None, sha256=None, size=0, mtime_ns=0, ctime_ns=0, mode=0):
    return dict(type=kind, path=_path(path), target=None if target is None else _path(target),
                sha256=sha256, size=size, mtime_ns=mtime_ns, ctime_ns=ctime_ns, mode=mode)


def _refusal(error):
    # The code and next step are observable through the retention commands.
    # Function outcomes represent a surrogate the same way as py_call's exceptions.
    return {"class": type(error).__name__, "code": error.code,
            "message": error.message.encode("utf-8", "replace").decode(),
            "next_step": error.next_step.encode("utf-8", "replace").decode()}


@_contextlib.contextmanager
def _rt2_fixture(config):
    with _contextlib.ExitStack() as stack:
        for directory in config.get("dirs", []):
            _Path(_path(directory)).mkdir(parents=True, exist_ok=True)
        if config.get("large_fixture"):
            with open("item/large", "wb") as file:
                file.truncate(1 << 20)
        for link, target in config.get("links", []):
            _os.symlink(_path(target), _path(link))
        for link, target in config.get("hard", []):
            _os.link(_path(target), _path(link))
        for path in config.get("fifos", []):
            name = _path(path)
            _os.mkfifo(name)
            stack.callback(_os.unlink, name)
        for path, stamp in config.get("stamp", []):
            _subprocess.run(["touch", "-h", "-d", "@" + stamp, "--", _path(path)], check=True)
        for path, mode in config.get("mode", []):
            _os.chmod(_path(path), mode)
        fd = _os.open(".", _os.O_DIRECTORY | _os.O_RDONLY)
        stack.callback(_os.close, fd)
        yield fd


def rt2_header(spec):
    ti = _rt._tarinfo(_path(spec["name"]), spec.get("kind", "file"),
                       _Namespace(st_mode=spec.get("mode", 0), st_mtime_ns=spec.get("mtime_ns", 0),
                                  st_size=spec.get("size", 0)),
                       _path(spec.get("linkname", "")))
    observed = [ti.uid, ti.gid, ti.uname, ti.gname]
    assert observed == [0, 0, "", ""], observed
    for key in ("uid", "gid", "uname", "gname"):
        if key in spec:
            setattr(ti, key, _path(spec[key]) if key.endswith("name") else spec[key])
    return ti.tobuf(_tarfile.PAX_FORMAT)


def rt2_hashing(path, size, requests, closed=False):
    with open(_path(path), "rb") as file:
        hashing = _rt._Hashing(-1 if closed else file.fileno(), size)
        reads = []
        for count in requests:
            try:
                reads.append(hashing.read(count).hex())
            except OSError as exc:
                reads.append(str(exc))
        return [reads, hashing.count, hashing.digest.hexdigest(),
                None if hashing.error is None else hashing.error.strerror]


def rt2_pack(config):
    try:
        with _rt2_fixture(config) as root:
            data = _io.BytesIO()
            with _tarfile.open(fileobj=data, mode="w|", format=_tarfile.PAX_FORMAT) as tar:
                records = _rt._pack(root, _path(config.get("item", "item")), tar)
            if config.get("records"):
                return _records(records)
            return data.getvalue()
    except _rt.RetentionError as exc:
        return exc.message.encode("utf-8", "surrogateescape") if config.get("raw_refusal") else _refusal(exc)


def rt2_hash_folder(config):
    try:
        with _rt2_fixture(config) as root:
            return _records(_rt._hash_folder(root, _path(config.get("item", "item"))))
    except _rt.RetentionError as exc:
        return exc.message.encode("utf-8", "surrogateescape") if config.get("raw_refusal") else _refusal(exc)


def rt2_pack_to(config):
    archive = _Path("rt2-output.zst")
    try:
        with _rt2_fixture(config) as root, archive.open("wb") as file:
            _rt._pack_to(_path(config.get("zstd", "zstd")), file.fileno(), root, _path(config.get("item", "item")))
        return _subprocess.check_output(["zstd", "-dc", archive])
    except _rt.RetentionError as exc:
        return _refusal(exc)
    finally:
        archive.unlink(missing_ok=True)
        if config.get("large_fixture"):
            _Path("item/large").unlink(missing_ok=True)


def rt2_verify(config):
    try:
        with _rt2_fixture(config) as root:
            _rt._verify(_path(config.get("zstd", "zstd")), root, _path(config.get("archive", "arc.zst")),
                        _path(config.get("item", "item")), [_record(**spec) for spec in config["records"]])
    except _rt.RetentionError as exc:
        return exc.message.encode("utf-8", "surrogateescape") if config.get("raw_refusal") else _refusal(exc)


def rt2_archive_table(config):
    try:
        with _rt2_fixture(config) as root:
            table = _rt._archive_table(_path(config.get("zstd", "zstd")), root,
                                       _path(config.get("archive", "arc.zst")), _path(config.get("item", "item")))
        return [[_raw(path).hex(), kind, size, None if target is None else _raw(target).hex(), digest]
                for path, (kind, size, target, digest) in sorted(table.items())]
    except _rt.RetentionError as exc:
        if config.get("raw_refusal"):
            return exc.message.encode("utf-8", "surrogateescape")
        return exc.next_step.encode("utf-8", "surrogateescape") if config.get("raw_next_step") else _refusal(exc)


def rt2_comparable(item, specs):
    records = [_record(**spec) for spec in specs]
    return [[_raw(_rt._expected_name(_path(item), record)).hex(),
             [_raw(values[0]).hex(), *values[1:]]]
            for record in records for values in [_rt._comparable(record)]]


def rt2_differences(table, specs, allow_missing, archive=None, raw_next_step=False):
    records = [_record(**spec) for spec in specs]
    table = {_path(path): (kind, size, None if target is None else _path(target), digest)
             for path, kind, size, target, digest in table}
    diffs, missing = _rt._differences(table, records, allow_missing)
    if archive is not None:
        error = _rt._mismatch(diffs, missing, _path(archive))
        return error.next_step.encode("utf-8", "surrogateescape") if raw_next_step else _refusal(error)
    return [[[_raw(path).hex(), why] for path, why in diffs], missing]


def rt2_stderr(data, dead=False, broken=False):
    class BadPipe:
        def read(self):
            raise OSError("pipe read failed")

    pipe = BadPipe() if broken else _io.BytesIO(bytes.fromhex(data)) if data is not None else None
    proc = _Namespace(stderr=pipe, wait=lambda: None)
    return (_rt._stderr_of_dead if dead else _rt._stderr_of)(proc)
