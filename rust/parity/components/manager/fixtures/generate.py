#!/usr/bin/env python3
"""Generate the synthetic releases, their pin file and the target states.

    generate.py releases [--check]    releases/<version>/ and pins.json
    generate.py targets [--check]     targets/<state>/, made by the published Manager

`--check` writes nothing and exits 1 when a committed file differs. A version or a state that
recordings use is frozen: a slice that needs something else adds a new one, and nothing else changes.
"""
import argparse
import hashlib
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
COMPONENT = HERE.parent
#: Stands for the working directory of a run in a target's files; `run_case.py` fills it in.
CWD = "@CWD@"

# --------------------------------------------------------------------- content

DIST, CONF, HOST = "distribution", "conformance", "host-evidence"
MARKER = "<!-- workflow-manager:end -->\n"
STATE = json.dumps({"schema_version": 1, "active_work_item_id": None, "work_items": {}}, indent=2) + "\n"
CONFIG = json.dumps({"schema_version": 1, "default_workflow_version": "2.2",
                     "supported_versions": ["1", "2.1", "2.2"]}, indent=2) + "\n"


def schema(*required):
    return json.dumps({"type": "object", "required": list(required)}, indent=2) + "\n"


#: target path: (category, executable, text). The two versions differ in one file of each kind:
#: kept, changed, added, removed and made executable.
FILES = {
    "90.1.0": {
        ".claude/commands/parity-plan.md": (DIST, False, "Plan the work, then stop at the gate.\n"),
        ".claude/commands/parity-old.md": (DIST, False, "90.2.0 drops this command.\n"),
        "CLAUDE.md": (HOST, False, "Never installed.\n"),
        "docs/ai-workflow/PARITY_LEDGER.md": (CONF, False, "Only the full profile installs this.\n"),
        "docs/ai-workflow/parity.schema.json": (DIST, False, schema("id")),
        "scripts/parity-tool.sh": (DIST, True, "#!/bin/sh\necho parity\n"),
        "scripts/parity_state.py": (DIST, False, "VERSION = \"90.1.0\"\n"),
    },
}
FILES["90.2.0"] = {path: entry for path, entry in FILES["90.1.0"].items() if not path.endswith("parity-old.md")} | {
    ".claude/commands/parity-review.md": (DIST, False, "New in 90.2.0.\n"),
    "docs/ai-workflow/parity.schema.json": (DIST, False, schema("id", "title")),
    "scripts/parity_state.py": (DIST, True, "VERSION = \"90.2.0\"\n"),
}


def templates(rules, ignored):
    return {
        ".github/workflows/workflow-conformance.yml": "name: workflow-conformance\non: workflow_dispatch\njobs: {}\n",
        ".gitignore.workflow-fragment": "# --- AI Workflow (managed by workflow-manager) ---\n" + ignored,
        "CLAUDE.md": f"# CLAUDE.md\n\n{rules}\n\n{MARKER}",
        "docs/ACTIVE_MILESTONE.md": "# Active milestone\n\nNone.\n",
        "docs/ai-workflow/WORKFLOW_CONFIG.json": CONFIG,
        "docs/ai-workflow/WORKFLOW_STATE.json": STATE,
    }


TEMPLATES = {"90.1.0": templates("Stop at every gate.", ".ai-review/\n"),
             "90.2.0": templates("Stop and wait at every gate.", ".ai-review/\n__pycache__/\n")}


def signal(name, **detect):
    return {"name": name, "label": f"synthetic {name}", "detect": detect}


#: Every detector kind the Manager knows appears once.
BLOCKS = {
    "90.1.0": {"downgrade_boundary": {"posture": "Synthetic: nothing to lose.", "signals": []},
               "new_work_only": [], "gate_default_change": None},
    "90.2.0": {"downgrade_boundary": {
        "posture": "Synthetic: 90.1.0 does not read what these signals show.",
        "undetectable": "Synthetic: a pasted verdict.",
        "signals": [signal("parity-key", kind="state-key", key="parity"),
                    signal("parity-value", kind="state-value", key="parity_mode", value=2),
                    signal("parity-governing", kind="item-governing", value="2.2"),
                    signal("parity-phase", kind="item-phase", phases=["IMPLEMENTING"]),
                    signal("parity-field", kind="item-field", key="parity", value=True)]},
        "new_work_only": ["Synthetic: only new items get titles."],
        "gate_default_change": "Synthetic: a new default gate."},
}


# -------------------------------------------------------------------- packages

def deflate(data):
    """Raw deflate of `data`: one block with the fixed codes, literals and runs of one byte. zlib
    builds differ in their output, and a digest of the archive is in every recording."""
    bits, size, out = 0, 0, bytearray()

    def put(value, count, *, code):
        nonlocal bits, size
        if code:  # a Huffman code goes in from its first bit
            value = int(f"{value:0{count}b}"[::-1], 2)
        bits, size = bits | value << size, size + count
        while size >= 8:
            out.append(bits & 0xFF)
            bits, size = bits >> 8, size - 8

    put(0b011, 3, code=False)  # the last block, fixed codes
    at = 0
    while at < len(data):
        byte = data[at]
        put(*((0x30 + byte, 8) if byte < 144 else (0x190 + byte - 144, 9)), code=True)
        at += 1
        run = 0
        while at + run < len(data) and data[at + run] == byte:
            run += 1
        while run >= 3:
            length = 258 if run >= 258 else min(run, 10)
            put(*((0xC5, 8) if length == 258 else (length - 2, 7)), code=True)  # lengths 285, 257 to 264
            put(0, 5, code=True)  # the byte before
            at, run = at + length, run - length
    put(0, 7, code=True)  # end of block
    if size:
        put(0, 8 - size, code=False)
    return bytes(out)


def gzip_bytes(data):
    import zlib  # only for the checksum

    return (b"\x1f\x8b\x08" + bytes(5) + b"\x02\xff" + deflate(data)
            + zlib.crc32(data).to_bytes(4, "little") + len(data).to_bytes(4, "little"))


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def tree(version):
    """The release directory: {location: (bytes, executable)}, `manifest.json` included."""
    files, artifacts, listed = {}, [], []
    for target, (category, executable, text) in sorted(FILES[version].items()):
        location = ("fixtures/" if category == HOST else "payload/") + target
        files[location] = (text.encode(), executable)
        artifacts.append({"target_path": target, "location": location, "category": category,
                          "rule": "synthetic", "rationale": "synthetic", "sha256": sha256(text.encode()),
                          "size": len(text.encode()), "executable": executable})
    for target, text in sorted(TEMPLATES[version].items()):
        files["templates/" + target] = (text.encode(), False)
        listed.append({"target_path": target, "location": "templates/" + target, "sha256": sha256(text.encode()),
                       "size": len(text.encode()), "derivation": "synthetic"})
    kinds = [record["category"] for record in artifacts]
    manifest = {
        "schema_version": 1, "workflow_version": version,
        "upstream": {"repository": "parity-synthetic", "tag": f"workflow-v{version}", "commit": "0" * 40},
        "provenance": {"origin": "authored", "base_release": "2.12.0"},
        "categories": {kind: "synthetic" for kind in (DIST, CONF, HOST)},
        "counts": {"artifacts": len(artifacts), "templates": len(listed),
                   "by_category": {kind: kinds.count(kind) for kind in sorted(set(kinds))}},
        "artifacts": artifacts, "templates": listed, "exclusions": [],
        "manager": {"schema_version": 1, "min_manager_version": "1.13.0", **BLOCKS[version],
                    "conformance": {"suites": {}, "portability_exceptions": []}},
    }
    files["manifest.json"] = ((json.dumps(manifest, indent=1) + "\n").encode(), False)
    return files


def archive(version, files):
    """What the Manager's own `package build` packs, compressed by `deflate`."""
    top, members = f"workflow-{version}", {}
    for location, (data, executable) in files.items():
        parts = location.split("/")
        for depth in range(len(parts)):
            members["/".join([top, *parts[:depth]])] = (None, 0o755)
        members[f"{top}/{location}"] = (data, 0o755 if executable else 0o644)
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w", format=tarfile.PAX_FORMAT) as tar:
        for name, (data, mode) in sorted(members.items()):
            info = tarfile.TarInfo(name)
            info.type, info.mode = tarfile.DIRTYPE if data is None else tarfile.REGTYPE, mode
            info.size = len(data or b"")
            tar.addfile(info, io.BytesIO(data or b""))
    return gzip_bytes(buffer.getvalue())


def releases():
    """{path below fixtures/: (bytes, executable)} of the packages and the pin file."""
    out, pins = {}, {}
    for version in FILES:
        files = tree(version)
        packed, manifest = archive(version, files), files["manifest.json"][0]
        names = {f"workflow-{version}.tar.gz": packed, f"workflow-{version}.manifest.json": manifest}
        sums = "".join(f"{sha256(data)}  {name}\n" for name, data in sorted(names.items())).encode()
        for name, data in {**names, "SHA256SUMS": sums}.items():
            out[f"releases/{version}/{name}"] = (data, False)
        pins[version] = {"archive": f"workflow-{version}.tar.gz", "sha256": sha256(packed),
                         "manifest_sha256": sha256(manifest)}
    pin_file = {"schema_version": 1, "repository": "parity/synthetic", "releases": pins}
    out["pins.json"] = ((json.dumps(pin_file, indent=2) + "\n").encode(), False)
    return out


# --------------------------------------------------------------------- targets

PLAIN = {"README.md": "A repository of its own.\n", "CLAUDE.md": "# Our notes\n\nKeep this text.\n",
         ".gitignore": "build/\n"}
#: state: the Manager commands that make it, one after the other, from `plain`.
STATES = {
    "plain": (),
    "installed-90.1.0": (("--release-version", "90.1.0", "bootstrap", "target"),),
    "updated-90.2.0": (("--release-version", "90.1.0", "bootstrap", "target"),
                       ("--release-version", "90.2.0", "update", "target")),
}


def target(commands):
    """The files of the target after `commands` of the published Manager."""
    sys.path.insert(0, str(COMPONENT.parents[1]))
    import components
    import oracle

    manager = [sys.executable, "-s", "-S", "-B", str(COMPONENT / "adapters/manager_cli.py"),
               str(oracle.component_tree(components.get("manager")))]
    with tempfile.TemporaryDirectory() as temporary:
        cwd = Path(temporary)
        (cwd / "target/.git").mkdir(parents=True)  # all that these two commands look for
        for name, text in PLAIN.items():
            (cwd / "target" / name).write_text(text, "utf-8")
        env = {"PATH": os.environ["PATH"], "LC_ALL": "C.UTF-8", "HOME": temporary, "TMPDIR": temporary,
               "WORKFLOW_MANAGER_RELEASE_SOURCE": str(HERE / "releases"), "WORKFLOW_MANAGER_RELEASE_CACHE": "cache"}
        for command in commands:
            subprocess.run([*manager, *command], cwd=cwd, env=env, check=True, capture_output=True)
        out = {}
        for path in sorted((cwd / "target").rglob("*")):
            rel = path.relative_to(cwd / "target")
            if path.is_file() and rel.parts[0] != ".git":
                data = path.read_bytes()
                if rel.as_posix() == ".workflow-manager/installation.json":
                    text = re.sub(r'("(?:installed|updated)_at": ")[^"]*', r"\g<1>2000-01-01T00:00:00Z", data.decode())
                    data = text.replace(str(HERE / "releases"), CWD + "/source").encode()
                out[rel.as_posix()] = (data, os.access(path, os.X_OK))
        return out


def targets():
    return {f"targets/{state}/{name}": entry
            for state, commands in STATES.items() for name, entry in target(commands).items()}


# ------------------------------------------------------------------------ main

def committed(folders):
    paths = [path for name in folders for path in ((HERE / name).rglob("*") if (HERE / name).is_dir()
                                                   else [HERE / name])]
    return {path.relative_to(HERE).as_posix(): (path.read_bytes(), os.access(path, os.X_OK))
            for path in paths if path.is_file()}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("what", choices=("releases", "targets"))
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args(argv)
    wanted, folders = ((releases(), ("releases", "pins.json")) if args.what == "releases"
                       else (targets(), ("targets",)))
    if args.check:
        found = committed(folders)
        stale = sorted(path for path in wanted.keys() | found.keys() if wanted.get(path) != found.get(path))
        print("".join(f"stale: {path}\n" for path in stale), end="", file=sys.stderr)
        return int(bool(stale))
    for name in folders:
        shutil.rmtree(HERE / name, ignore_errors=True)
    for path, (data, executable) in wanted.items():
        (HERE / path).parent.mkdir(parents=True, exist_ok=True)
        (HERE / path).write_bytes(data)
        (HERE / path).chmod(0o755 if executable else 0o644)
    return 0


if __name__ == "__main__":
    sys.exit(main())
