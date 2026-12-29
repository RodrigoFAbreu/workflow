#!/usr/bin/env python3
"""Check a packed Rust program, as users get it, before and after its release.

    check_package.py check --dir DIR --component C --version V --commit SHA [--tag TAG]
                           [--changelog FILE] [--pins FILE] [--max-glibc 2.35] [--max-mb N]
                           [--forbid PATH]...
    check_package.py newer --component C --version V --tags FILE [--older-than X.Y.Z]
    check_package.py same DIR DIR

`check` reads only DIR, never the build folder: the two files and the checksum, the content and modes
of the archive, the program's platform, libraries, C library version, symbols, private paths and size,
its licence texts, and what `--version` and `--help` print in an empty home without a network. It
imports nothing from `package_rust.py`. With `--pins`, the Manager lists exactly the pinned releases.
`newer` compares a version with the tags of the published releases (FILE, one per line) and with the
last Python release; for a version that is below on purpose, `--older-than` names the newest one.
`same` compares two builds.

Exit codes: 0 good, 1 a check failed (each is named), 2 usage. Needs `readelf` and `unshare`.
"""

from __future__ import annotations

import argparse
import hashlib
import io
import json
import re
import subprocess
import sys
import tarfile
import tempfile
import time
import zlib
from pathlib import Path

VERSION = re.compile(r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)")
#: The megabytes a program may have: the size measured in a trial, and about half as much again.
MAX_MB = {"workflow": 15, "workflow-manager": 12, "workflow-controller": 24}
#: The last Python releases. The Manager compares its own version with a release's
#: `min_manager_version`, so a lower number would refuse releases that Python accepts.
LAST_PYTHON = {"workflow": "2.29.24", "workflow-manager": "1.23.4", "workflow-controller": "1.35.3"}
#: No commit of the Rust programs is older: 1 January 2026.
FIRST_TIME = 1767225600
#: The message of an overflow check. A build without the checks does not hold it.
OVERFLOW = b"attempt to add with overflow"
LIBRARIES = {"libc.so.6", "libm.so.6", "libgcc_s.so.1", "ld-linux-x86-64.so.2"}
#: Crates whose licence text must be there, whatever the list in the archive says.
LICENSED = {
    "workflow": ("workflow-pyast", "serde_json", "sha2", "foldhash"),
    "workflow-manager": ("workflow-pyast", "workflow-pyvalue", "serde_json", "aws-lc-sys",
                         "rustls", "ureq", "subtle"),
    "workflow-controller": ("workflow-controller", "workflow-pyast", "workflow-pyvalue",
                            "serde_json", "sha2"),
}


class Failed(Exception):
    pass


def require(good: bool, message: str) -> None:
    if not good:
        raise Failed(message)


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def numbers(version: str) -> tuple[int, ...]:
    return tuple(int(part) for part in version.split("."))


def expected_tag(component: str, version: str) -> str:
    # The Workflow's own releases keep `v<version>`: the Manager finds them by that name.
    return f"v{version}" if component == "workflow" else f"rs-{component}-v{version}"


def check_tag(component: str, version: str, tag: str) -> None:
    expected = expected_tag(component, version)
    require(tag == expected, f"the tag is {tag!r}, expected {expected!r}")


def check_newer(component: str, version: str, tags: list[str], older_than: str | None = None) -> None:
    prefix = expected_tag(component, "")
    known = [tag.removeprefix(prefix) for tag in tags if tag.startswith(prefix)]
    known = [v for v in known if VERSION.fullmatch(v)] + [LAST_PYTHON[component]]
    newest = max(known, key=numbers)
    require(VERSION.fullmatch(version) is not None, f"{version!r} is not X.Y.Z")
    require(version not in known, f"{version} is published")
    if older_than is None:
        require(numbers(version) > numbers(newest), f"{version} is not above {newest}")
    else:
        require(older_than == newest and numbers(version) < numbers(newest),
                f"{version} is not older than {older_than}, or the newest is {newest}")


def check_releases(output: str, pins: str) -> None:
    listed = sorted(line.split()[0] for line in output.splitlines() if line.strip())
    pinned = sorted(json.loads(pins)["releases"])
    require(listed == pinned, f"it lists the releases {listed}, pinned are {pinned}")


def check_changelog(text: str, version: str) -> None:
    """The first `## X.Y.Z` heading is this version, and something is written below it."""
    heading = re.search(r"^## (\S+).*$", text, re.M)
    found = heading.group(1) if heading else None
    require(found == version, f"the newest entry of the changelog is {found!r}, not {version!r}")
    body = re.split(r"^## ", text[heading.end():], maxsplit=1, flags=re.M)[0]
    require(body.strip() != "", f"the changelog says nothing about {version}")


def unpack(packed: bytes) -> bytes:
    """The tar file: one gzip member with a bare header, and nothing after it."""
    require(packed[:8] == b"\x1f\x8b\x08" + bytes(5), "the archive has no plain gzip header")
    member = zlib.decompressobj(wbits=31)
    try:
        plain = member.decompress(packed)
    except zlib.error as error:
        raise Failed(f"the archive cannot be unpacked: {error}") from error
    require(member.eof, "the archive is cut off")
    require(member.unused_data == b"", "the archive has data after its gzip member")
    return plain


def check_plain(plain: bytes, root: str, files: dict[str, bytes], modes: dict[str, int],
                mtime: int) -> None:
    """The tar file is, byte for byte, the plain headers and contents of `files` in the order of
    their names, then zero bytes to a full record. So every program that unpacks it finds the same."""
    expected = bytearray()
    for short in sorted(files):
        entry = tarfile.TarInfo(f"{root}/{short}")
        entry.size, entry.mode, entry.mtime = len(files[short]), modes[short], mtime
        expected += entry.tobuf(tarfile.USTAR_FORMAT) + files[short]
        expected += bytes(-len(files[short]) % tarfile.BLOCKSIZE)
    require(plain.startswith(expected), "the archive has other headers than the plain ones")
    rest = plain[len(expected):]
    require(rest.count(0) == len(rest), "the archive has data after its last entry")
    end = len(expected) + 2 * tarfile.BLOCKSIZE
    require(len(plain) == end + -end % tarfile.RECORDSIZE, "the archive ends too early or too late")


def read_archive(folder: Path, component: str, version: str) -> dict[str, bytes]:
    root = f"{component}-{version}-x86_64-linux"
    name = f"{root}.tar.gz"
    found = sorted(p.name for p in folder.iterdir())
    require(found == ["SHA256SUMS", name], f"the release holds {found}")
    require(not any(p.is_symlink() for p in folder.iterdir()), "a file of the release is a link")
    packed = folder / name
    sums = (folder / "SHA256SUMS").read_text(encoding="ascii")
    require(sums == f"{sha256(packed.read_bytes())}  {name}\n", "SHA256SUMS does not match")
    files: dict[str, bytes] = {}
    modes = {component: 0o755, "LICENSES.txt": 0o644, "BUILD.json": 0o644}
    plain = unpack(packed.read_bytes())
    with tarfile.open(fileobj=io.BytesIO(plain), mode="r:") as tar:
        for entry in tar:
            short = entry.name.removeprefix(f"{root}/")
            require(entry.isreg() and entry.name == f"{root}/{short}" and short in modes
                    and short not in files, f"unexpected entry {entry.name!r}")
            require(entry.mode == modes[short], f"{short} has mode {entry.mode:o}")
            files[short], mtime = tar.extractfile(entry).read(), entry.mtime
    require(set(files) == set(modes), f"the archive holds only {sorted(files)}")
    require(FIRST_TIME <= mtime <= time.time(), f"its files have the time {mtime}")
    check_plain(plain, root, files, modes, mtime)
    return files


def check_facts(facts: dict, component: str, version: str, commit: str, program: bytes) -> None:
    expected = {"component": component, "version": version, "commit": commit,
                "changed_checkout": False, "target": "x86_64-unknown-linux-gnu",
                "program_sha256": sha256(program)}
    for name, value in expected.items():
        require(facts.get(name) == value, f"BUILD.json: {name} is {facts.get(name)!r}, "
                                          f"expected {value!r}")
    require(set(facts) == {*expected, "rustc", "cc"}, f"BUILD.json has the keys {sorted(facts)}")


def check_elf(header: str, dynamic: str, versions: str, sections: str, max_glibc: str) -> None:
    """What `readelf -h`, `-d`, `-V` and `-S` say of the program."""
    require("Advanced Micro Devices X86-64" in header, "the program is not for x86_64")
    needed = set(re.findall(r"\(NEEDED\).*\[(.+?)\]", dynamic))
    require(needed <= LIBRARIES, f"it needs {sorted(needed - LIBRARIES)}")
    require("libc.so.6" in needed, "it does not use the system's C library")
    require("RPATH" not in dynamic and "RUNPATH" not in dynamic, "it names library folders")
    used = {numbers(v) for v in re.findall(r"\bGLIBC_([0-9.]+)", versions)}
    require(used != set(), "readelf shows no version of the C library")
    newest = ".".join(map(str, max(used)))
    require(max(used) <= numbers(max_glibc), f"it needs glibc {newest}, more than {max_glibc}")
    require(re.search(r"\.symtab|\.debug_", sections) is None, "it is not stripped")


def check_bytes(program: bytes, forbidden: list[str], max_mb: float) -> None:
    require(len(program) <= max_mb * 1_000_000,
            f"the program has {len(program)} bytes, more than {max_mb} MB")
    for path in ["/home/", "/root/", "/__w/", *forbidden]:
        require(path.encode() not in program, f"the program holds the path {path}")
    require(OVERFLOW in program, "the program was built without overflow checks")


def check_licences(text: str, component: str) -> None:
    _, *parts = re.split(r"^===== (.+) =====$", text, flags=re.M)
    for crate in (*LICENSED[component], "Rust standard library"):
        require(any(f"{heading} ".startswith(f"{crate} ") for heading in parts[::2]),
                f"LICENSES.txt does not list {crate}")
    for heading, below in zip(parts[::2], parts[1::2]):
        require(re.sub(r"^--- .+ ---$", "", below, flags=re.M).strip() != "",
                f"LICENSES.txt has no text for {heading}")


def check_block(program: bytes, version: str, commit: str) -> None:
    """The block that a running Controller reads from a newly installed one, without running it."""
    marker = b"\x01workflow-controller:build-information\x02"
    require(program.count(marker) == 1, f"it holds {program.count(marker)} information blocks")
    start = program.index(marker) + len(marker) + 8
    build = json.loads(program[start:start + int(program[start - 8:start])])["build"]
    expected = {"version": version, "source_commit": commit, "source_dirty": False,
                "build_origin": "release", "release_tag": f"v{version}"}
    for name, value in expected.items():
        require(build.get(name) == value, f"its block says {name} {build.get(name)!r}")


def expected_version_output(component: str, version: str, commit: str) -> str:
    """The first line is what the Python program prints; the Workflow's Python has no `--version`."""
    first = f"{component} {version}\n"
    if component != "workflow-controller":
        return first
    return f"{first}runtime: binary (release v{version}; built from {commit[:12]})\n"


def check_version_output(output: str, component: str, version: str, commit: str) -> None:
    expected = expected_version_output(component, version, commit)
    require(output == expected, f"--version printed {output!r}, expected {expected!r}")


def ask(program: Path, home: Path, *arguments: str) -> str:
    """Runs the program with an empty home and no network."""
    done = subprocess.run(
        ["unshare", "--user", "--map-current-user", "--net", str(program), *arguments],
        cwd=home, env={"HOME": str(home), "PATH": "/usr/bin:/bin", "LC_ALL": "C.UTF-8"},
        stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=60)
    require(done.returncode == 0,
            f"{' '.join(arguments)} ended with {done.returncode}: {done.stderr.strip()}")
    return done.stdout


def check(args: argparse.Namespace) -> None:
    require(VERSION.fullmatch(args.version) is not None, f"{args.version!r} is not X.Y.Z")
    if args.tag is not None:
        check_tag(args.component, args.version, args.tag)
    if args.changelog is not None:
        check_changelog(args.changelog.read_text(encoding="utf-8"), args.version)
    files = read_archive(args.dir, args.component, args.version)
    program = files[args.component]
    check_facts(json.loads(files["BUILD.json"]), args.component, args.version, args.commit, program)
    check_licences(files["LICENSES.txt"].decode(), args.component)
    if args.component == "workflow-controller":
        check_block(program, args.version, args.commit)
    check_bytes(program, args.forbid, args.max_mb or MAX_MB[args.component])
    with tempfile.TemporaryDirectory(prefix="check-package-") as scratch:
        # The program is alone in its folder, as after an installation.
        path = Path(scratch) / "program" / args.component
        home = Path(scratch) / "home"
        path.parent.mkdir()
        home.mkdir()
        path.write_bytes(program)
        path.chmod(0o755)
        shown = [subprocess.run(["readelf", "-W", option, str(path)], check=True, text=True,
                                capture_output=True, env={"PATH": "/usr/bin:/bin", "LC_ALL": "C"}
                                ).stdout for option in ("-h", "-d", "-V", "-S")]
        check_elf(*shown, args.max_glibc)
        check_version_output(ask(path, home, "--version"), args.component, args.version,
                             args.commit)
        require(ask(path, home, "--help").startswith(f"usage: {args.component} "),
                "--help prints no usage")
        if args.pins is not None:
            listed = ask(path, home, "--pinned-only", "releases")
            check_releases(listed, args.pins.read_text(encoding="utf-8"))
        require(not any(home.iterdir()), "a reading command wrote into the home folder")


def same(one: Path, two: Path) -> None:
    listed = [sorted(p.name for p in folder.iterdir()) for folder in (one, two)]
    require(listed[0] == listed[1] and listed[0] != [], f"the builds hold {listed}")
    for name in listed[0]:
        require((one / name).read_bytes() == (two / name).read_bytes(), f"{name} differs")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command", required=True)
    one = commands.add_parser("check")
    one.add_argument("--dir", type=Path, required=True)
    one.add_argument("--component", required=True, choices=sorted(MAX_MB))
    one.add_argument("--version", required=True)
    one.add_argument("--commit", required=True)
    one.add_argument("--tag")
    one.add_argument("--changelog", type=Path)
    one.add_argument("--pins", type=Path)
    one.add_argument("--max-glibc", default="2.35")
    one.add_argument("--max-mb", type=float)
    one.add_argument("--forbid", action="append", default=[], metavar="PATH")
    newer = commands.add_parser("newer")
    newer.add_argument("--component", required=True, choices=sorted(MAX_MB))
    newer.add_argument("--version", required=True)
    newer.add_argument("--tags", type=Path, required=True)
    newer.add_argument("--older-than", metavar="X.Y.Z")
    two = commands.add_parser("same")
    two.add_argument("one", type=Path)
    two.add_argument("two", type=Path)
    args = parser.parse_args(argv)
    try:
        if args.command == "same":
            same(args.one, args.two)
        elif args.command == "newer":
            check_newer(args.component, args.version, args.tags.read_text().split(), args.older_than)
        else:
            check(args)
    except (Failed, OSError, ValueError, tarfile.TarError, subprocess.SubprocessError) as error:
        print(f"check_package.py: {error}", file=sys.stderr)
        return 1
    print("good")
    return 0


if __name__ == "__main__":
    sys.exit(main())
