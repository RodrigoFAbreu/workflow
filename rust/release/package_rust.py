#!/usr/bin/env python3
"""Build one Rust program for a release and pack it.

    package_rust.py --component workflow-manager --version 2.0.0 --out DIR [--repo .] [--dev]

Builds the program from a clean checkout and writes to DIR (empty or new):

    <component>-<version>-x86_64-linux.tar.gz   one folder with the program, LICENSES.txt, BUILD.json
    SHA256SUMS

The same commit gives the same bytes in another folder on the same build image. `--dev` allows a
changed checkout; a release never uses it. Run `cargo fetch --locked` first: cargo runs with
`--offline` here and fetches nothing. That is an option of cargo: the build as a whole is not cut off
from the network. The build must have overflow checks (`[profile.release]` in `rust/Cargo.toml`), and
no cargo config file may lie where cargo looks for one: it could change the build unseen.
It publishes nothing. `check_package.py` checks the result and shares no code with this script.

Exit codes: 0 done, 1 refused or failed, 2 usage. Standard library only.
"""

from __future__ import annotations

import argparse
import gzip
import hashlib
import io
import json
import os
import re
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

VERSION = re.compile(r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)")
PLATFORM = "x86_64-linux"
TARGET = "x86_64-unknown-linux-gnu"
COMPONENTS = ("workflow", "workflow-manager", "workflow-controller")
LICENCE_NAME = re.compile(r"(licen[cs]e|notice|copying|copyright|unlicense)", re.IGNORECASE)
#: What of the caller's environment reaches the build. A stray RUSTFLAGS or CFLAGS does not.
KEPT = ("PATH", "HOME", "CARGO_HOME", "RUSTUP_HOME", "RUSTUP_TOOLCHAIN", "CARGO_BUILD_JOBS")


class Refused(Exception):
    pass


def run(argv: list[str], cwd: Path, env: dict[str, str] | None = None) -> str:
    done = subprocess.run(argv, cwd=cwd, env=env, stdout=subprocess.PIPE, text=True)
    if done.returncode != 0:
        raise Refused(f"{argv[0]} {argv[1]} exited {done.returncode}")
    return done.stdout


def checks_overflow(manifest: str) -> bool:
    """The release profile turns the overflow checks on, and no other line of the manifest is about
    them or about `debug-assertions`."""
    table, found = "", []
    for line in manifest.splitlines():
        line = "".join(line.split("#")[0].split())
        if line.startswith("["):
            table = line
        elif "overflow-checks" in line or "debug-assertions" in line:
            found.append((table, line))
    return found == [("[profile.release]", "overflow-checks=true")]


def cargo_configs(rust: Path, cargo_home: str) -> list[str]:
    """The config files that cargo would read for a build in `rust`."""
    folders = [*(folder / ".cargo" for folder in (rust, *rust.parents)), Path(cargo_home)]
    return [str(folder / name) for folder in folders for name in ("config", "config.toml")
            if (folder / name).exists()]


def version_variables(component: str, version: str, commit: str, dirty: bool) -> dict[str, str]:
    """The compile-time variables that each program reads with `option_env!`."""
    if component == "workflow":
        return {"WORKFLOW_RELEASE_VERSION": version}
    if component == "workflow-manager":
        return {"WORKFLOW_MANAGER_VERSION": version}
    given = {
        "WORKFLOW_CONTROLLER_VERSION": version,
        "WORKFLOW_CONTROLLER_COMMIT": commit,
        "WORKFLOW_CONTROLLER_DIRTY": "true" if dirty else "false",
    }
    if not dirty:
        # The program accepts only `v<version>` here (buildinfo.rs), whatever the Git tag is called.
        given["WORKFLOW_CONTROLLER_RELEASE_TAG"] = f"v{version}"
    return given


def build_environment(component: str, version: str, repo: Path, commit: str, dirty: bool,
                      epoch: int, outer: dict[str, str]) -> dict[str, str]:
    env = {name: outer[name] for name in KEPT if name in outer}
    cargo_home = env.setdefault("CARGO_HOME", str(Path(env["HOME"]) / ".cargo"))
    places = [(str(repo), "/src"), (cargo_home, "/cargo")]
    env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(
        [f"--remap-path-prefix={old}={new}" for old, new in places] + ["-Cstrip=symbols"])
    env["CFLAGS"] = " ".join(f"-ffile-prefix-map={old}={new}" for old, new in places)
    env |= {"LC_ALL": "C", "TZ": "UTC", "SOURCE_DATE_EPOCH": str(epoch),
            "CARGO_INCREMENTAL": "0", "CARGO_NET_OFFLINE": "true"}
    return env | version_variables(component, version, commit, dirty)


def licences(repo: Path, component: str, env: dict[str, str]) -> str:
    """The licence texts of every crate that is in the program, and of Rust's standard library.
    A crate without one is refused, but for our own, which have a text only for derived code."""
    rust = repo / "rust"
    # `cargo metadata` also lists optional crates that are not built, so `cargo tree` chooses.
    listed = run(["cargo", "tree", "--locked", "--offline", "-p", component, "-e", "normal",
                  "--target", TARGET, "--prefix", "none", "--format", "{p}"], rust, env)
    built = {tuple(line.split()[:2]) for line in listed.splitlines() if line.strip()}
    packages = json.loads(run(["cargo", "metadata", "--locked", "--offline", "--format-version",
                               "1"], rust, env))["packages"]
    parts = [f"Licence texts of the parts of {component}.\n"]
    for package in sorted(packages, key=lambda p: (p["name"], p["version"])):
        if (package["name"], "v" + package["version"]) not in built:
            continue
        folder = Path(package["manifest_path"]).parent
        texts = sorted(p for p in folder.rglob("*") if p.is_file() and LICENCE_NAME.match(p.name))
        if package["source"] is None and not texts:
            continue
        if not texts:
            raise Refused(f"{package['name']} {package['version']} has no licence file")
        parts.append(f"\n===== {package['name']} {package['version']} "
                     f"({package['license'] or 'see the text'}) =====\n")
        for text in texts:
            parts.append(f"\n--- {text.relative_to(folder)} ---\n{text.read_text(encoding='utf-8')}\n")
    sysroot = Path(run(["rustc", "--print", "sysroot"], rust, env).strip())
    library = sysroot / "share/doc/rust/COPYRIGHT-library.html"
    if not library.is_file():
        raise Refused(f"the toolchain has no {library.name}")
    parts.append(f"\n===== Rust standard library =====\n\n{library.read_text(encoding='utf-8')}\n")
    return "".join(parts)


def archive(folder: str, files: dict[str, tuple[bytes, int]], epoch: int) -> bytes:
    """A .tar.gz whose bytes depend on its content alone."""
    plain = io.BytesIO()
    with tarfile.open(fileobj=plain, mode="w", format=tarfile.USTAR_FORMAT) as tar:
        for name in sorted(files):
            data, mode = files[name]
            entry = tarfile.TarInfo(f"{folder}/{name}")
            entry.size, entry.mode, entry.mtime = len(data), mode, epoch
            tar.addfile(entry, io.BytesIO(data))
    packed = io.BytesIO()
    with gzip.GzipFile(filename="", fileobj=packed, mode="wb", compresslevel=9, mtime=0) as out:
        out.write(plain.getvalue())
    return packed.getvalue()


def package(component: str, version: str, repo: Path, out: Path, dev: bool) -> Path:
    if VERSION.fullmatch(version) is None:
        raise Refused(f"version {version!r} is not X.Y.Z")
    if out.exists() and any(out.iterdir()):
        raise Refused(f"{out} is not empty")
    repo = repo.resolve()
    commit = run(["git", "rev-parse", "HEAD"], repo).strip()
    epoch = int(run(["git", "log", "-1", "--format=%ct", "HEAD"], repo))
    dirty = run(["git", "status", "--porcelain"], repo) != ""
    if dirty and not dev:
        raise Refused("the checkout has changes")
    env = build_environment(component, version, repo, commit, dirty, epoch, dict(os.environ))
    rust = repo / "rust"
    if not checks_overflow((rust / "Cargo.toml").read_text(encoding="utf-8")):
        raise Refused("rust/Cargo.toml does not turn on the overflow checks of a release build")
    configs = cargo_configs(rust, env["CARGO_HOME"])
    if configs:
        raise Refused(f"cargo would read {', '.join(configs)}")
    pinned = re.search(r'^channel = "([^"]+)"', (rust / "rust-toolchain.toml").read_text(), re.M)
    compiler = run(["rustc", "--version"], rust, env).strip()
    if pinned is None or compiler.split()[1] != pinned.group(1):
        raise Refused(f"{compiler!r} is not the pinned toolchain")
    with tempfile.TemporaryDirectory(prefix="package-rust-") as target:
        run(["cargo", "build", "--release", "--locked", "--offline", "--target", TARGET,
             "--target-dir", target, "-p", component, "--bin", component], rust, env)
        program = (Path(target) / TARGET / "release" / component).read_bytes()
    facts = {
        "component": component,
        "version": version,
        "commit": commit,
        "changed_checkout": dirty,
        "target": TARGET,
        "rustc": compiler,
        "cc": run(["cc", "--version"], rust, env).splitlines()[0],
        "program_sha256": hashlib.sha256(program).hexdigest(),
    }
    name = f"{component}-{version}-{PLATFORM}"
    data = archive(name, {
        component: (program, 0o755),
        "LICENSES.txt": (licences(repo, component, env).encode(), 0o644),
        "BUILD.json": ((json.dumps(facts, indent=2) + "\n").encode(), 0o644),
    }, epoch)
    out.mkdir(parents=True, exist_ok=True)
    packed = out / f"{name}.tar.gz"
    packed.write_bytes(data)
    digest = hashlib.sha256(data).hexdigest()
    (out / "SHA256SUMS").write_text(f"{digest}  {packed.name}\n", encoding="ascii")
    return packed


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--component", required=True, choices=COMPONENTS)
    parser.add_argument("--version", required=True)
    parser.add_argument("--repo", type=Path, default=Path("."))
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--dev", action="store_true", help="allow a changed checkout")
    args = parser.parse_args(argv)
    try:
        print(package(args.component, args.version, args.repo, args.out, args.dev))
    except (Refused, OSError) as error:
        print(f"package_rust.py: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
