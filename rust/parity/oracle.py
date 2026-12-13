#!/usr/bin/env python3
"""Verify and cache the published Python scripts used by Rust parity."""

import argparse
import functools
import hashlib
import json
import os
import re
import shutil
import stat
import sys
import tarfile
import tempfile
import urllib.request
from dataclasses import dataclass
from pathlib import Path, PurePosixPath

PIN = Path(__file__).with_name("oracle.json")
REPO = Path(__file__).resolve().parents[2]
#: The scripts directory a caller already resolved with `frozen_scripts()`, handed to a child that
#: runs in a hermetic environment (no cache root): the parity harness sets it for the reference-step
#: cases (`tools/steps/step.py`). The child verifies the tree again before trusting it.
SCRIPTS_ENV = "PARITY_FROZEN_SCRIPTS"
RELEASES = "https://github.com/RodrigoFAbreu/workflow/releases/download"
SHA256 = re.compile(r"[a-f0-9]{64}")


@dataclass(frozen=True)
class Pin:
    tag: str
    assets: dict[str, str]
    scripts_sha256: str

    @property
    def package(self):
        return f"workflow-{self.tag[1:]}"

    @property
    def archive(self):
        return f"{self.package}.tar.gz"


def load_pin(path=PIN):
    pin = json.loads(path.read_text(encoding="utf-8"))
    if (not isinstance(pin, dict) or pin.keys() != {"tag", "assets", "scripts_sha256"}
            or not isinstance(pin["tag"], str) or not re.fullmatch(r"v\d+\.\d+\.\d+", pin["tag"])
            or not isinstance(pin["assets"], dict)):
        raise ValueError(f"{path}: invalid oracle pin")
    result = Pin(**pin)
    if (result.assets.keys() != {"SHA256SUMS", result.archive, f"{result.package}.manifest.json"}
            or any(not isinstance(value, str) or not SHA256.fullmatch(value)
                   for value in (*result.assets.values(), result.scripts_sha256))):
        raise ValueError(f"{path}: invalid oracle asset names or digests")
    return result


def file_digest(path):
    if not stat.S_ISREG(path.lstat().st_mode):
        raise ValueError(f"{path}: expected a regular file")
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def scripts_digest(root, *, ignore_bytecode=False):
    """SHA-256 of sorted JSON rows for relative paths, types, executable bits and file hashes."""
    if not stat.S_ISDIR(root.lstat().st_mode):
        raise ValueError(f"{root}: expected a scripts directory")
    rows = []
    for directory, dirs, files in os.walk(root, onerror=_raise):
        if ignore_bytecode:
            dirs[:] = [name for name in dirs if name != "__pycache__"]
            files = [name for name in files if not name.endswith(".pyc")]
        for name in dirs + files:
            path = Path(directory) / name
            mode = path.lstat().st_mode
            rel = path.relative_to(root).as_posix()
            if stat.S_ISDIR(mode):
                rows.append([rel, "directory"])
            else:
                rows.append([rel, "file", bool(mode & stat.S_IXUSR), file_digest(path)])
    return hashlib.sha256(json.dumps(sorted(rows), separators=(",", ":")).encode("ascii")).hexdigest()


def _raise(error):
    raise error


def verify_assets(directory, pin):
    for name, digest in pin.assets.items():
        path = directory / name
        if file_digest(path) != digest:
            raise ValueError(f"{path}: SHA-256 mismatch")
    expected = {f"{digest}  {name}" for name, digest in pin.assets.items() if name != "SHA256SUMS"}
    if set((directory / "SHA256SUMS").read_text(encoding="ascii").splitlines()) != expected:
        raise ValueError(f"{directory / 'SHA256SUMS'}: entries differ from the oracle pin")


def extract_scripts(archive, destination, pin):
    prefix = (pin.package, "payload", "scripts")
    with tarfile.open(archive, "r:gz") as tar:
        for member in tar:
            parts = PurePosixPath(member.name).parts
            if parts[:len(prefix)] != prefix:
                continue
            relative = parts[len(prefix):]
            if ".." in relative:
                raise ValueError(f"{archive}: unsafe member {member.name}")
            target = destination.joinpath(*relative)
            if member.isdir():
                target.mkdir(parents=True, exist_ok=True)
            elif member.isfile() and relative:
                target.parent.mkdir(parents=True, exist_ok=True)
                try:
                    output = target.open("xb")
                except FileExistsError:
                    raise ValueError(f"{archive}: duplicate member {member.name}") from None
                with tar.extractfile(member) as source, output:
                    shutil.copyfileobj(source, output)
                target.chmod(0o755 if member.mode & stat.S_IXUSR else 0o644)
            else:
                raise ValueError(f"{archive}: unsupported member {member.name}")


def python_tree_mode():
    mode = os.getenv("PARITY_PYTHON_TREE", "oracle")
    if mode not in {"oracle", "repo"}:
        raise ValueError(f"unknown PARITY_PYTHON_TREE: {mode}")
    if mode == "repo" and "true" in (os.getenv("GITHUB_ACTIONS"), os.getenv("CI")):
        raise ValueError("PARITY_PYTHON_TREE=repo is only available for local debugging")
    return mode


def cache_root():
    return Path(os.getenv("RUNNER_TEMP") or Path.home() / ".cache") / "workflow-parity-oracle"


MAX_ASSET_BYTES = 64 * 1024 * 1024


def fetch_asset(pin, name, destination):
    """Download one asset, refusing more than MAX_ASSET_BYTES before it is verified."""
    url = f"{RELEASES}/{pin.tag}/{name}"
    total = 0
    with urllib.request.urlopen(url, timeout=60) as source, destination.open("wb") as output:
        while chunk := source.read(1024 * 1024):
            total += len(chunk)
            if total > MAX_ASSET_BYTES:
                raise ValueError(f"{url}: download exceeds {MAX_ASSET_BYTES} bytes")
            output.write(chunk)


def verify_scripts(scripts, pin):
    if scripts_digest(scripts) != pin.scripts_sha256:
        raise ValueError(f"{scripts}: tree SHA-256 mismatch")


def verify_entry(entry, pin):
    if not stat.S_ISDIR(entry.lstat().st_mode):
        raise ValueError(f"{entry}: expected an oracle cache directory")
    try:
        verify_assets(entry, pin)
        scripts = entry / "scripts"
        verify_scripts(scripts, pin)
    except FileNotFoundError as exc:
        raise ValueError(f"{entry}: incomplete oracle cache ({exc.filename} is missing)") from exc
    return scripts


def evict(entry, cache):
    """Move a bad cache entry aside inside the cache, then delete it (a symlink is unlinked)."""
    graveyard = Path(tempfile.mkdtemp(prefix=".evicted-", dir=cache))
    try:
        try:
            entry.rename(graveyard / "entry")
        except FileNotFoundError:
            return  # another process evicted it first
    finally:
        shutil.rmtree(graveyard)  # a symlink inside is removed, never followed


def ensure(*, pin_path=PIN, cache=None, from_dir=None, from_archive=None):
    if from_dir is not None and from_archive is not None:
        raise ValueError("choose either from_dir or from_archive")
    pin = load_pin(pin_path)
    source_dir = from_archive.parent if from_archive is not None else from_dir
    cache = (cache if cache is not None else cache_root()).resolve()
    entry = cache / pin.assets[pin.archive]
    if entry.exists() or entry.is_symlink():
        try:
            scripts = verify_entry(entry, pin)
        except (ValueError, OSError) as exc:
            print(f"WARNING: parity oracle: evicting bad cache entry {entry} and rebuilding: {exc}",
                  file=sys.stderr)
            evict(entry, cache)
        else:
            if source_dir is None:
                return scripts
    cache.mkdir(parents=True, exist_ok=True)
    # Publish only a complete entry. Concurrent ensures can verify the winner.
    with tempfile.TemporaryDirectory(prefix=".extract-", dir=cache) as tmp:
        stage = Path(tmp) / "entry"
        stage.mkdir()
        for name in pin.assets:
            if source_dir is None:
                fetch_asset(pin, name, stage / name)
            else:
                source = from_archive if from_archive is not None and name == pin.archive else source_dir / name
                shutil.copyfile(source, stage / name)
        verify_assets(stage, pin)
        scripts = stage / "scripts"
        extract_scripts(stage / pin.archive, scripts, pin)
        verify_scripts(scripts, pin)
        try:
            stage.rename(entry)
        except OSError:
            if not entry.exists() and not entry.is_symlink():
                raise
            return verify_entry(entry, pin)
    return entry / "scripts"


@functools.lru_cache(maxsize=None)
def _ensured(cache):
    return ensure(cache=cache)


@functools.lru_cache(maxsize=None)
def _verified(scripts):
    verify_scripts(scripts, load_pin(PIN))
    return scripts


def frozen_scripts():
    """The frozen Python the Rust port must match: the verified oracle `scripts/` by default, or
    `REPO/scripts` under `PARITY_PYTHON_TREE=repo` (local debugging only, refused under CI).

    Every reader of the frozen source goes through this (the parity harness, the reference steps,
    the codegen generators and their Rust tests, the authoring tools), so installing a newer
    Workflow release in this repository changes none of them. It also turns bytecode writing off:
    a `__pycache__` written into the oracle tree would fail its digest."""
    sys.dont_write_bytecode = True
    mode = python_tree_mode()
    handed = os.getenv(SCRIPTS_ENV)
    if handed:
        scripts = Path(handed)
        if scripts.resolve() == (REPO / "scripts").resolve():
            if mode != "repo":
                raise ValueError(f"{SCRIPTS_ENV} names the installed scripts/: set PARITY_PYTHON_TREE=repo "
                                 "(local debugging only)")
            return scripts
        return _verified(scripts)
    if mode == "repo":
        return REPO / "scripts"
    return _ensured(cache_root().resolve())


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=("ensure", "scripts-dir"),
                        help="ensure: verify or fetch the pinned release and print its scripts/; "
                             "scripts-dir: print the frozen scripts/ (frozen_scripts())")
    source = parser.add_mutually_exclusive_group()
    source.add_argument("--from-dir", type=Path, help="directory containing the three release assets")
    source.add_argument("--from-archive", type=Path, help="archive beside its SHA256SUMS and manifest")
    args = parser.parse_args(argv)
    try:
        if args.command == "scripts-dir":
            if args.from_dir is not None or args.from_archive is not None:
                parser.error("scripts-dir takes no --from-dir or --from-archive")
            print(frozen_scripts())
        else:
            print(ensure(from_dir=args.from_dir, from_archive=args.from_archive))
    except (OSError, ValueError, tarfile.TarError) as exc:
        print(f"ERROR: parity oracle: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
