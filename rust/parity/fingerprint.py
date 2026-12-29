"""Canonical identity of the environment that runs live parity."""
import ctypes
import hashlib
import json
import locale
import os
import platform
import re
import shutil
import site
import stat
import subprocess
import sys
import sysconfig
import time
from pathlib import Path

import components
import oracle

REPO = Path(__file__).resolve().parents[2]
CHILD_LOCALE = "C.UTF-8"
CHILD_TZ = "UTC"
#: The Workflow's inputs. `inputs` derives every other component's from them.
INPUTS = {
    "payload": ("payload",),
    "parity_and_normalizers": ("rust/parity/parity.py",),
    "adapters_and_wrappers": ("rust/parity/adapters",),
    "fixtures": ("rust/parity/fixtures", "rust/parity/cases/_sio"),
    "harness_and_gate": (
        "rust/parity/fingerprint.py", "rust/parity/recordings.py", "rust/parity/live_plan.py",
        "rust/parity/parity_ci.py", "rust/parity/stamp_recordings.py", "rust/parity/actions_runs.py",
        "rust/parity/oracle.py", "rust/parity/components.py", "rust/parity/component_uses.py",
        "rust/parity/oracle.json",
        "rust/parity/shard-costs.json", "rust/ci/affected_crates.py",
        ".github/workflows/rust.yml", ".github/workflows/ci.yml",
    ),
    "defects": ("rust/parity/defects",),
    "rust_toolchain": ("rust/rust-toolchain.toml",),
}
DIGEST_FIELDS = {*INPUTS, "oracle_scripts"}
FIELDS = {
    "python_version", "python_build", "python_executable", "python_stdlib",
    "git_version", "git_executable", "git_compression", "image_os", "image_version",
    "git_system_config", "python_site_packages",
    "os", "kernel", "architecture", "locale", "tz", "umask", "rustc_version",
    *DIGEST_FIELDS,
}


def inputs(component, repo=REPO):
    """{digest field: paths}. A component other than the Workflow has the shared files of
    INPUTS plus its own folder, whole except for what recordings and documentation hold."""
    if component.is_workflow:
        return INPUTS
    # `payload` is the Workflow's own tree: these components keep the field with no path in it.
    def owned(path):
        return any(components.path_owner(p, ()) for p in (path, path + "/_"))

    shared = {field: tuple(path for path in paths if path != "payload" and not owned(path))
              for field, paths in INPUTS.items()}
    fields = {"adapters": "adapters_and_wrappers", "fixtures": "fixtures", "defects": "defects",
              "normalizers.py": "parity_and_normalizers"}
    own = {}
    for entry in sorted((repo / component.rel).iterdir()):
        name = entry.name
        if name == "cases":
            own.setdefault("fixtures", []).extend(
                f"{component.rel}/cases/{helper.name}" for helper in sorted(entry.glob("_*")))
        elif name not in {"recording-env.json", "README.md", "__pycache__"} and not re.fullmatch(
                r"test_.*\.py|.*\.pyc", name):
            own.setdefault(fields.get(name, "harness_and_gate"), []).append(f"{component.rel}/{name}")
    return {field: paths + tuple(own.get(field, ())) for field, paths in shared.items()}


def canonical_hash(value):
    encoded = json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=True)
    return hashlib.sha256(encoded.encode("ascii")).hexdigest()


def is_sha256(value):
    return isinstance(value, str) and re.fullmatch(r"[a-f0-9]{64}", value) is not None


def fingerprint_id(fields):
    if (not isinstance(fields, dict) or fields.keys() != FIELDS
            or any(not isinstance(value, str) or not value.strip() for value in fields.values())
            or any(not is_sha256(fields[key]) for key in DIGEST_FIELDS)):
        raise ValueError("incomplete or invalid fingerprint fields")
    return canonical_hash(fields)


def git_object(kind, data, algorithm):
    header = f"{kind} {len(data)}\0".encode("ascii")
    digest = hashlib.new(algorithm, header)
    digest.update(data)
    return digest.digest()


def git_entry(path, algorithm, *, ignore_bytecode=False):
    """Hash a physical tree as Git objects, including modes, links and empty dirs."""
    mode = path.lstat().st_mode
    if stat.S_ISLNK(mode):
        return b"120000", git_object("blob", os.fsencode(os.readlink(path)), algorithm)
    if stat.S_ISREG(mode):
        git_mode = b"100755" if mode & stat.S_IXUSR else b"100644"
        with path.open("rb") as stream:
            size = os.fstat(stream.fileno()).st_size
            digest = hashlib.new(algorithm, f"blob {size}\0".encode("ascii"))
            while chunk := stream.read(1024 * 1024):
                digest.update(chunk)
        return git_mode, digest.digest()
    if not stat.S_ISDIR(mode):
        raise ValueError(f"{path}: unsupported file type")
    entries = []
    for child in path.iterdir():
        if ignore_bytecode and (child.name == "__pycache__" or child.suffix == ".pyc"):
            continue
        child_mode, digest = git_entry(child, algorithm, ignore_bytecode=ignore_bytecode)
        name = os.fsencode(child.name)
        sort_name = name + (b"/" if child_mode == b"40000" else b"")
        entries.append((sort_name, child_mode + b" " + name + b"\0" + digest))
    data = b"".join(entry for _, entry in sorted(entries))
    return b"40000", git_object("tree", data, algorithm)


def input_digest(repo, paths):
    return canonical_hash({name: git_entry(repo / name, "sha256", ignore_bytecode=True)[1].hex()
                           for name in paths})


def output(argv, *, cwd=None):
    value = subprocess.check_output(argv, cwd=cwd, text=True, timeout=30).strip()
    if not value:
        raise ValueError(f"{argv[0]} returned no version or path")
    return value


def resolved_executable(name):
    path = shutil.which(name)
    if path is None:
        raise ValueError(f"executable not found: {name}")
    return str(Path(path).resolve(strict=True))


def git_compression(git):
    build = output([git, "version", "--build-options"])
    match = re.search(r"(?m)^(zlib(?:-ng)?):\s*(\S[^\n]*)$", build)
    if match:
        return f"{match[1]} {match[2]}"
    # Older Git versions omit this from --build-options. Identify and query
    # the exact dynamic library the runner's Git loader resolves.
    linked = output(["ldd", git])
    libraries = re.findall(r"(?m)^\s*(libz(?:-ng)?\.so\S*)\s+=>\s+(/\S+)", linked)
    if len(libraries) != 1:
        raise ValueError("cannot identify Git's compression library")
    name, path = libraries[0]
    library = ctypes.CDLL(path)
    if hasattr(library, "zlibng_version"):
        kind, version = "zlib-ng", library.zlibng_version
    else:
        kind, version = "zlib", library.zlibVersion
    version.restype = ctypes.c_char_p
    value = version()
    if not value:
        raise ValueError(f"{name} returned no compression library version")
    value = value.decode("ascii")
    if "zlib-ng" in value:
        kind = "zlib-ng"
    return f"{kind} {value}"


def git_system_config(git):
    env = dict(os.environ, LC_ALL="C")
    proc = subprocess.run([git, "config", "--system", "--null", "--includes", "--list"],
                          env=env, capture_output=True, timeout=30)
    if proc.returncode == 0:
        return hashlib.sha256(proc.stdout).hexdigest()
    if proc.returncode == 128 and re.fullmatch(
            rb"fatal: unable to read config file '[^\n]+': No such file or directory\n", proc.stderr):
        return "absent"
    raise ValueError("cannot read the system Git configuration")


def python_site_packages():
    locations = site.getsitepackages()
    if site.ENABLE_USER_SITE:
        locations.append(site.getusersitepackages())
    paths = sorted({str(Path(path).resolve()) for path in locations})
    existing = []
    for path in paths:
        try:
            Path(path).stat()
        except FileNotFoundError:
            continue
        existing.append(path)
    return json.dumps({"paths": paths, "digest": input_digest(Path("/"), existing)},
                      sort_keys=True, separators=(",", ":"))


def runner_image():
    image, version = os.getenv("ImageOS"), os.getenv("ImageVersion")
    if image is None and version is None and os.getenv("GITHUB_ACTIONS") != "true":
        return "local", "local"
    if not image or not version:
        raise ValueError("missing runner image name or version")
    return image, version


def oracle_digest(component, repo=REPO):
    """The tree digest of the Python a component runs."""
    if component.is_workflow and oracle.python_tree_mode() == "repo":
        return oracle.scripts_digest(repo / "scripts", ignore_bytecode=True)
    pin = repo / component.rel / "oracle.json"
    return (oracle.load_pin(pin) if component.is_workflow else oracle.read_pin(pin)).tree_sha256


def collect(repo=REPO, component=None):
    component = component or components.workflow()
    if sys.implementation.name != "cpython" or not all(platform.python_build()):
        raise ValueError("CPython version and build are required")
    git = resolved_executable("git")
    image, version = runner_image()
    mask = os.umask(0)
    os.umask(mask)
    system = platform.uname()
    fields = {
        "python_version": platform.python_version(),
        "python_build": sys.version,
        "python_executable": resolved_executable(sys.executable),
        "python_stdlib": str(Path(sysconfig.get_path("stdlib")).resolve(strict=True)),
        "git_version": output([git, "--version"]),
        "git_executable": git,
        "git_compression": git_compression(git),
        "git_system_config": git_system_config(git),
        "python_site_packages": python_site_packages(),
        "image_os": image,
        "image_version": version,
        "os": system.system,
        "kernel": system.release,
        "architecture": system.machine,
        "locale": f"{locale.setlocale(locale.LC_ALL)}; child={CHILD_LOCALE}",
        "tz": f"{os.environ.get('TZ') or 'system'} {','.join(time.tzname)}; child={CHILD_TZ}",
        "umask": f"{mask:04o}",
        "rustc_version": output(["rustc", "-V"], cwd=repo / "rust"),
        "oracle_scripts": oracle_digest(component, repo),
        **{key: input_digest(repo, paths) for key, paths in inputs(component, repo).items()},
    }
    return {"id": fingerprint_id(fields), "fields": fields}


def probe(repo=REPO, component=None):
    try:
        return collect(repo, component)
    except (OSError, ValueError, TypeError, AttributeError, subprocess.SubprocessError) as exc:
        print(f"WARNING: parity fingerprint unavailable: {exc}", file=sys.stderr)
        return None


def reported_id(report):
    if report is None:
        return None
    if (not isinstance(report, dict) or report.keys() != {"id", "fields"}
            or report["id"] != fingerprint_id(report["fields"])):
        raise ValueError("invalid reported fingerprint")
    return report["id"]
