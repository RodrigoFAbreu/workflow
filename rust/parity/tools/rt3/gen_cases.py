#!/usr/bin/env python3
"""Materialize RT3 fixtures and write the case list to the supplied scratch path."""

import errno
import io
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile

PARITY = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(PARITY))
from parity import store_tree  # noqa: E402

NOW = 1_767_225_600_000_000
DAY = 86_400_000_000
DIR = "archives/project/"
ITEM = "repo/.ai-review/item/"
LEFT = DIR + ".removing/item/"
STATE = "repo/docs/ai-workflow/WORKFLOW_STATE.json"
INDEX = DIR + "index.jsonl"
FINAL = DIR + "item.tar.zst"
PARTIAL = DIR + ".item.partial"
SETTINGS = {"pulls": {}}
ITEMS = {}
for i, name in enumerate(("newest", "newer", "new", "item", "another")):
    commit = f"{i:040x}"
    ITEMS[name] = {"phase": "MILESTONE_COMPLETE", "reviewed_implementation_head": commit,
                   "last_transition": f"2025-01-{31-i:02d}"}
    SETTINGS["pulls"][commit] = [{"state": "MERGED", "headRefOid": commit, "number": i+1,
                                 "url": f"https://github.com/owner/project/pull/{i+1}"}]
ITEMS.update({"open": {"phase": "IN_PROGRESS"},
              "family": {**ITEMS["item"], "parent_work_item_id": "open"},
              "anchor": {"phase": "MILESTONE_COMPLETE"},
              "nopr": {**ITEMS["item"], "reviewed_implementation_head": "a" * 40},
              "unmerged": {**ITEMS["item"], "reviewed_implementation_head": "b" * 40},
              "unavailable": {**ITEMS["item"], "reviewed_implementation_head": "c" * 40},
              "bad": 1})
#: The merged pull requests with an address that is not of github.com. What a command refuses before it asks whose an
#: archive is does not depend on it.
ELSEWHERE = {"pulls": {commit: [{**pull, "url": f"https://example.invalid/pr/{pull['number']}"} for pull in pulls]
                       for commit, pulls in SETTINGS["pulls"].items()}}
SETTINGS["pulls"]["b" * 40] = [{"state": "OPEN", "headRefOid": "b"*40, "number": 45}]
SETTINGS["pulls"]["c" * 40] = {"error": "ForgeUnavailableError"}
ELSEWHERE["pulls"] = {**SETTINGS["pulls"], **ELSEWHERE["pulls"]}
#: An index line that names no pull request.
BARE = '{"work_item_id":"item"}\n'

CASES = {}


def line(id, number, size=3, files=1):
    """The index line that `archive` writes for `id`."""
    pull = {"number": number, "url": f"https://github.com/owner/project/pull/{number}"}
    return json.dumps({"archived_at": "2025-12-01T00:00:00Z", "bytes": size, "files": files,
                       "pull_request": pull, "work_item_id": id}, sort_keys=True) + "\n"


def tar_sample(contents=b"abc", nested=False, extra=False, root="item"):
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w|", format=tarfile.PAX_FORMAT) as tar:
        name = tarfile.TarInfo(root)
        name.type = tarfile.DIRTYPE
        tar.addfile(name)
        member = tarfile.TarInfo(f"{root}/a")
        member.size = len(contents)
        tar.addfile(member, io.BytesIO(contents))
        if nested:
            name = tarfile.TarInfo(f"{root}/nested")
            name.type = tarfile.DIRTYPE
            tar.addfile(name)
            member = tarfile.TarInfo(f"{root}/nested/z")
            member.size = 2
            tar.addfile(member, io.BytesIO(b"zz"))
            link = tarfile.TarInfo(f"{root}/via")
            link.type = tarfile.SYMTYPE
            link.linkname = "nested"
            tar.addfile(link)
        if extra:
            member = tarfile.TarInfo(f"{root}/only-archived")
            member.size = 2
            tar.addfile(member, io.BytesIO(b"xx"))
    return subprocess.check_output(["zstd", "-q", "-T1", "-c"], input=buf.getvalue())


def fixture(in_place=True, archive=False, nested=False, index=None, items=None, **files):
    data = {STATE: json.dumps({"work_items": ITEMS if items is None else items}) + "\n", **files}
    if in_place:
        data[ITEM + "a"] = "abc"
        if nested:
            data[ITEM + "nested/z"] = "zz"
    if archive:
        data[FINAL] = tar_sample(nested=nested) if archive is True else archive
        if index is None:
            index = line("item", 4, len(data[FINAL]), 1 + nested)
    if index is not None:
        data[INDEX] = index
    return data


def stamp(path, age=0, offset=0):
    return {"mtime": path, "us": NOW - age * DAY + offset}


def add(group, name, argv, *, files=None, setup=(), chmod=None, settings=None, path=None,
        defect=None, executable=False, **options):
    cid = f"rt3-{group}-{name}"
    assert cid not in CASES
    env = {}
    if path is not None:
        options["path"] = path
    if executable:
        spec = {"kind": "cli", "argv": {"python": ["{PYTHON}", "{WF}/scripts/workflow_retention.py", *argv],
                                      "rust": ["{RUST_TARGET}/workflow-core-retention-cli", *argv]}}
    else:
        spec = {"kind": "function", "function": {"python": "parity_wrappers.rt3_main",
                "rust_op": "rt3.main", "rust_shim": ["{RUST_TARGET}/workflow-core-parity-shim"]},
                "args": [{"argv": argv, "now": NOW, "setup": setup,
                          "settings": {**SETTINGS, **(settings or {})}, **options}]}
    spec.update(id=cid, description=name.replace("-", " "), cwd_tree=True, env=env)
    if chmod:
        spec["chmod"] = chmod
    if defect:
        spec["defect"] = defect
    CASES[cid] = spec, files or {}


def command(verb, name, *ids, files=None, apply=False, text=False, archive_root="archives",
            setup=(), zstd="zstd", **options):
    argv = [verb, "--repo-root", "repo", "--archive-root", archive_root]
    if apply:
        argv.append("--apply")
    if not text:
        argv.append("--json")
    argv += ids or ("item",)
    add(verb, name, argv, files=fixture() if files is None else files, setup=setup, zstd=zstd, **options)


def failure(point, number=errno.EIO, *, at=1, actions=()):
    return {"point": point, "at": at, **({"errno": number} if number is not None else {}), "actions": actions}


def prepare():
    for verb in ("archive", "remove", "prune"):
        for name, argv in {
            "help": ["--help"], "help-narrow": ["--help"], "missing": [],
            "missing-value": ["--archive-root"], "explicit-boolean": ["--apply=yes", "item"],
            "unknown-flag": ["--wrong", "item"], "dash": ["--", "--apply"],
            "abbreviated": ["--ap", "--ar", "archives", "--rep", "repo", "Bad"],
            "negative": ["-1"], "interleaved": ["one", "--json", "two"],
            "help-after-unknown": ["--wrong", "--help"],
        }.items():
            options = {"columns": "39"} if name == "help-narrow" else {}
            add("cli", f"{verb}-{name}", [verb, *argv], **options)
        add("exec", f"{verb}-help", [verb, "--help"], executable=True)
        add("exec", f"{verb}-invalid-id", [verb, "Bad"], executable=True)

    for ttl in ("0", "3651", "+1", "٣", "123456", "00001"):
        add("cli", "prune-ttl-" + str(len(CASES)), ["prune", "--ttl-days", ttl, "Bad"])
    add("exec", "archive-help-nonutf8", ["archive", "--help", "\udcff"],
        executable=True, defect="DIV-NONUTF8-ARGV")
    add("cli", "archive-ttl-unknown", ["archive", "--ttl-days", "1", "item"])
    add("cli", "root-help", ["--help"])
    add("cli", "root-no-command", [])
    add("cli", "root-unknown", ["clean"])
    add("cli", "traceback", ["archive", "--repo-root", "repo", "item"],
        files=fixture(items={"bad": {**ITEMS["item"], "parent_work_item_id": []}}))

    for name in ("open", "family", "anchor", "nopr", "unmerged", "unavailable", "bad", "new", "absent", "archive", "runtime", "Bad", "a" * 65, "item\n"):
        label = "uppercase" if name == "Bad" else "long-id" if len(name) > 64 else "newline-id" if "\n" in name else name
        command("archive", "selection-" + label, name)
    for verb in ("archive", "remove", "prune"):
        command(verb, "platform", platform=False)
        command(verb, "inside-repository", archive_root="repo/archives",
                files=fixture(**{"repo/archives/project/item.tar.zst": "old"}))
    command("archive", "no-state", files={})
    command("archive", "no-origin", settings={"origin": {"status": 1, "stderr": "missing origin"}})
    command("archive", "review-root-file", files=fixture(in_place=False, **{"repo/.ai-review": "file"}))
    command("archive", "review-root-link", files=fixture(in_place=False, **{"repo/else/x": ""}),
            setup=[{"symlink": "repo/.ai-review", "to": "else"}])
    command("archive", "review-root-denied", chmod={"repo/.ai-review": "0o000"})
    command("archive", "review-folder-missing", files=fixture(in_place=False))
    command("archive", "review-folder-denied", chmod={ITEM: "0o000"})
    command("archive", "archive-root-file", files=fixture(archives="file"))
    command("archive", "archive-dir-file", files=fixture(**{DIR.rstrip("/"): "file"}))
    command("archive", "archive-dir-denied", files=fixture(**{DIR + "keep": ""}), chmod={DIR: "0o000"})
    command("archive", "archive-dir-symlink", files=fixture(**{"archives/else/keep": ""}),
            setup=[{"symlink": DIR.rstrip("/"), "to": "else"}])
    command("archive", "archive-parent-symlink", files=fixture(**{"other/project/keep": ""}),
            setup=[{"symlink": "archives", "to": "other"}])
    command("archive", "archive-root-dot-dot", archive_root="ignored/../archives")
    command("archive", "archive-root-empty", archive_root="")
    command("archive", "archive-root-home-double-slash", archive_root="~//archives", home="fixture-home",
            files=fixture(**{"fixture-home/archives/project/keep": "home archive tree"}))
    command("archive", "archive-dir-breaks-chain", files=fixture(
        **{"archives/nondir": "file"}), archive_root="archives/nondir/next")
    command("archive", "tracked", settings={"item_tracked": {"stdout": ".ai-review/item/a\0"}})
    command("archive", "git-spawn", settings={"item_tracked": {"errno": errno.ENOENT}})
    command("archive", "git-status", settings={"item_tracked": {"status": 1}})
    command("archive", "zstd-missing", zstd=None, path="empty-path")
    command("archive", "hardlink", setup=[{"link": ITEM + "b", "from": ITEM + "a"}])
    command("archive", "unsupported-fifo", apply=True, fifo=ITEM + "pipe")
    command("archive", "index-valid-no-id", files=fixture(index='{"ignored":[true,null,1.5,NaN]}\n{}\n'))
    command("archive", "index-utf8-bom", files=fixture(index=b'\xef\xbb\xbf{"work_item_id":"item"}\n'))
    command("archive", "index-utf16", files=fixture(index='{"work_item_id":"item"}'.encode('utf-16') + b"\n"))
    command("archive", "index-empty", files=fixture(index=""))
    command("archive", "index-surrogate", files=fixture(index='{"note":"\\udcff"}\n'),
            defect="DIV-LONE-SURROGATE")
    command("archive", "index-nesting", files=fixture(index='{"note":' + '[' * 1001 + '0' + ']' * 1001 + '}\n'),
            defect="DIV-NESTING")
    command("archive", "index-integer-limit", files=fixture(index='{"note":' + '1' * 4301 + '}\n'))
    command("archive", "index-half", files=fixture(index='{"work_item_id":"item"}'))
    command("archive", "index-nonobject", files=fixture(index='{}\n["item"]\n'))
    command("archive", "index-invalid-json", files=fixture(index='{"x":}\n'))
    command("archive", "index-faulty-codec", files=fixture(index=b'{"x":"\xff"}\n'))
    command("archive", "index-symlink", files=fixture(**{DIR + "index-target": ""}),
            setup=[{"symlink": INDEX, "to": "index-target"}])
    command("archive", "index-directory", setup=[{"mkdir": INDEX}])
    command("archive", "index-hardlink", files=fixture(index=""), setup=[{"link": DIR + "copy", "from": INDEX}])
    command("archive", "index-unreadable", files=fixture(index=""), chmod={INDEX: "0o000"})
    command("archive", "already-archived-with-line", files=fixture(archive=True))
    command("archive", "already-archived-orphan", files=fixture(**{FINAL: "archive"}))
    command("archive", "already-indexed", files=fixture(index='{"work_item_id":"item"}\n'))
    command("archive", "partial", files=fixture(**{PARTIAL: ""}))
    command("archive", "dry")
    command("archive", "dry-raw-path", files=fixture(in_place=False, **{ITEM + "bad-\udcff": "x"}),
            defect="DIV-NONUTF8-PATH-STR")
    command("archive", "dry-text-empty", text=True, files=fixture(in_place=False), setup=[{"mkdir": ITEM}])
    mixed = fixture(nested=True)
    links = [{"symlink": ITEM + "via", "to": "nested"}]
    # Link mtimes are irrelevant to the preview but affect the tar bytes.
    command("archive", "dry-text-mixed", text=True, files=mixed, setup=links)
    stamp_plain = [stamp(ITEM + "a"), stamp(ITEM)]
    command("archive", "apply-new", apply=True, setup=stamp_plain)
    command("archive", "apply-append-text", apply=True, text=True, setup=stamp_plain,
            files=fixture(index='{"work_item_id":"old"}\n'))
    command("archive", "apply-folder-changed", apply=True, setup=stamp_plain, fault=failure(
        "archive.rescan", None, actions=[{"write": ITEM + "a", "text": "later"}]))
    # another run ended between the selection and the lock: its archive with its line, its line alone, half a line
    own_line = {"write": INDEX, "text": BARE}
    for name, actions in (("archived", [{"write": FINAL, "text": "another run's"}, own_line]), ("indexed", [own_line]),
                          ("half-line", [{"write": INDEX, "text": '{"work_item_id":'}])):
        command("archive", f"another-run-{name}-before-the-lock", apply=True, setup=stamp_plain, settings=ELSEWHERE,
                files=fixture(**{DIR + "keep": ""}), fault=failure("archive.rescan", None, actions=actions))
    # an index that breaks after the check under the lock gets no line, and the archive goes again
    command("archive", "index-half-line-before-the-append", apply=True, setup=stamp_plain, settings=ELSEWHERE,
            files=fixture(index='{"work_item_id":"old"}\n'), fault=failure(
                "index.open", None, actions=[{"write": INDEX, "text": '{"work_item_id":"old"}\nhalf'}]))
    command("archive", "apply-index-no-write", apply=True, setup=stamp_plain, files=fixture(index=""),
            chmod={INDEX: "0o400"})
    command("archive", "apply-temp-no-write", apply=True, setup=stamp_plain, files=fixture(**{DIR + "keep": ""}),
            chmod={DIR: "0o500"})
    command("archive", "busy", apply=True, files=fixture(**{DIR + "keep": ""}), lock=DIR,
            setup=stamp_plain)
    command("archive", "pack-spawn", apply=True, zstd="./no-zstd")
    command("archive", "pack-exit", apply=True, zstd="./fake-zstd",
            files=fixture(**{"fake-zstd": '#!/bin/sh\n[ "$*" = "-q -T1 -c" ] || exit 77\ncat >/dev/null\nprintf failed >&2\nexit 8\n'}),
            chmod={"fake-zstd": "0o755"})
    command("archive", "verify-corrupt", apply=True, zstd="./fake-zstd",
            files=fixture(**{"fake-zstd": '#!/bin/sh\ncase "$*" in\n "-q -T1 -c") cat >/dev/null; echo garbage;;\n "-dc") cat;;\n *) exit 77;;\nesac\n'}),
            chmod={"fake-zstd": "0o755"})
    for point in ("chain.mkdir", "chain.sync_dir", "chain.sync_parent", "partial.open", "partial.sync",
                  "archive.link", "partial.unlink", "archive.sync", "index.open", "index.stat",
                  "index.write", "index.sync", "index.sync_dir", "archive.unlock"):
        command("archive", "undo-" + point.replace(".", "-"), apply=True, setup=stamp_plain,
                fault=failure(point, at=2 if point == "chain.mkdir" else 1))
    for point in ("index.read", "index.write", "index.sync", "archive.unlock"):
        command("archive", "undo-existing-" + point.replace(".", "-"), apply=True, setup=stamp_plain,
                fault=failure(point), files=fixture(index='{"work_item_id":"old"}\n'))
    command("archive", "partial-appeared", apply=True, fault=failure("partial.open", errno.EEXIST))
    command("archive", "final-appeared", apply=True, fault=failure("archive.link", errno.EEXIST))
    command("archive", "index-appeared", apply=True, fault=failure("index.open", errno.EEXIST))
    command("archive", "undo-keeps-populated-parent", apply=True, fault=failure("archive.link", actions=[
        {"write": DIR + "other", "text": "leave me"}]))
    command("archive", "undo-warns-and-continues", apply=True, setup=stamp_plain,
            fault=failure("index.sync", actions=[{"unlink": INDEX}, {"mkdir": INDEX}]))

    command("remove", "not-archived-both")
    command("remove", "not-archived-line", files=fixture(**{FINAL: "archive"}))
    command("remove", "not-archived-file", files=fixture(index='{"work_item_id":"item"}\n'))
    command("remove", "bad-index", files=fixture(archive=True, index="half"))
    command("remove", "missing-folder", files=fixture(in_place=False, archive=True))
    command("remove", "read-error", files=fixture(archive=True), chmod={ITEM: "0o000"})
    command("remove", "tracked", files=fixture(archive=True), settings={"item_tracked": {"stdout": "path\0"}})
    command("remove", "cross-device-selection", files=fixture(archive=True), fault=failure("remove.device", errno.EXDEV))
    command("remove", "cross-device-rename", files=fixture(archive=True), apply=True, fault=failure("remove.rename", errno.EXDEV))
    command("remove", "zstd-missing", files=fixture(archive=True), zstd=None, path="empty-path")
    command("remove", "removing-file", files=fixture(archive=True, **{DIR + ".removing": "file"}))
    command("remove", "dry", files=fixture(archive=True))
    command("remove", "unsupported-fifo", apply=True, files=fixture(archive=True), fifo=ITEM + "pipe")
    command("remove", "unlink-denied", apply=True, files=fixture(archive=True), chmod={ITEM: "0o500"})
    command("remove", "remove-nested-unlink-denied", apply=True, files=fixture(archive=True, nested=True), setup=links,
            chmod={ITEM + "nested": "0o500"})
    command("remove", "nested-not-readable-after-verify", apply=True, files=fixture(archive=True, nested=True), setup=links,
            chmod={ITEM + "nested": "0o700"}, fault=failure(
                "remove.delete", None, actions=[{"chmod": LEFT + "nested", "mode": 0}]))
    command("remove", "leftover-appeared-before-move", apply=True, files=fixture(archive=True),
            fault=failure("remove.before_move", None, actions=[{"mkdir": LEFT}]))
    command("remove", "apply-mixed-text", apply=True, text=True, files=fixture(archive=True, nested=True), setup=links)
    command("remove", "mismatch-dry", files=fixture(archive=tar_sample(b"other")))
    command("remove", "mismatch-restore", apply=True, files=fixture(archive=tar_sample(b"other")))
    command("remove", "mismatch-many", files=fixture(archive=True, **{ITEM + f"extra-{i}": "x" for i in range(13)}))
    command("remove", "bad-archive-dry", files=fixture(archive=b"garbage"))
    command("remove", "bad-archive-keeps-renamed", files=fixture(archive=b"garbage"), apply=True)
    command("remove", "busy", files=fixture(archive=True), lock=DIR, apply=True)

    left = fixture(in_place=False, archive=tar_sample(extra=True), **{LEFT + "a": "abc"})
    command("remove", "leftover-text", files=left, text=True)
    command("remove", "leftover-apply", files=left, apply=True)
    command("remove", "leftover-missing-index", files=fixture(in_place=False, **{LEFT + "a": "abc"}))
    command("remove", "leftover-bad-archive", files=fixture(in_place=False, archive=b"garbage", **{LEFT + "a": "abc"}), apply=True)
    command("remove", "leftover-conflict-file", files=fixture(archive=True, **{LEFT.rstrip("/"): "x"}))
    command("remove", "leftover-conflict-two", files=fixture(archive=True, **{LEFT + "a": "abc"}))
    command("remove", "leftover-dry-mismatch", files=fixture(in_place=False, archive=tar_sample(b"foo", extra=True), **{LEFT + "a": "abc"}))
    command("remove", "leftover-restore-no-review", files=fixture(in_place=False, archive=tar_sample(b"foo", extra=True), **{LEFT + "a": "abc"}), apply=True)
    command("remove", "leftover-restore", files=fixture(in_place=False, archive=tar_sample(b"foo", extra=True), **{LEFT + "a": "abc"}),
            apply=True, setup=[{"mkdir": "repo/.ai-review"}])
    command("remove", "leftover-access-denied", files=left, chmod={LEFT + "a": "0o000"}, apply=True)
    for point in ("remove.reselect", "removing.sync", "removing.sync_parent", "remove.rename",
                  "remove.sync_review", "remove.sync_removing", "remove.examine", "remove.sync_deleted"):
        command("remove", "fault-" + point.replace(".", "-"), files=fixture(archive=True),
                apply=True, fault=failure(point))
    command("remove", "fault-remove-examine-leftover", files=left, apply=True, fault=failure("remove.examine"))
    for point in ("restore.rename", "restore.sync_review", "restore.sync_removing"):
        command("remove", "fault-" + point.replace(".", "-"), apply=True,
                files=fixture(archive=tar_sample(b"other")), fault=failure(point))
    command("remove", "restore-blocked", apply=True, files=fixture(archive=True), fault=failure(
        "remove.rescan", None, actions=[{"write": LEFT + "a", "text": "changed"}, {"mkdir": ITEM}]))
    command("remove", "changed-verified-then-restore", apply=True, files=fixture(archive=True), fault=failure(
        "remove.rescan", None, actions=[{"write": LEFT + "a", "text": "changed"}]))
    command("remove", "changed-after-verification", apply=True, files=fixture(archive=True), fault=failure(
        "remove.delete", None, actions=[{"write": LEFT + "b", "text": "changed"}]))
    # what lies in the place of the moved folder is not that folder: another one with the same files, a link to it
    aside = "archives/project/aside"
    for name, actions in (("folder", [{"mkdir": LEFT}, {"write": LEFT + "a", "text": "abc"}]),
                          ("link", [{"symlink": LEFT.rstrip("/"), "to": "../aside"}])):
        command("remove", f"another-{name}-in-the-moved-place", apply=True, files=fixture(archive=True), fault=failure(
            "remove.examine", None, actions=[{"rename": aside, "from": LEFT.rstrip("/")}, *actions]))
    # an archive is a regular file of the archive directory, not a link to a good one and not a folder
    good = {name: data for name, data in fixture(archive=True, index=BARE).items() if name != FINAL}
    for name, extra, step in (("link", {"outside/good": tar_sample()}, {"symlink": FINAL, "to": "../../outside/good"}),
                              ("folder", {}, {"mkdir": FINAL})):
        for apply in (False, True):
            command("remove", f"archive-is-a-{name}{'-apply' if apply else ''}", apply=apply, files={**good, **extra},
                    setup=[step], settings=ELSEWHERE)
    # a verified file that changed since the comparison stays: other text of the same length, the same text
    # with its old time, a link in its place, and one below a folder
    for name, actions in (("text", [{"write": LEFT + "a", "text": "abd"}, stamp(LEFT + "a")]),
                          ("change-time", [{"write": LEFT + "a", "text": "abc"}, stamp(LEFT + "a")]),
                          ("link", [{"unlink": LEFT + "a"}, {"symlink": LEFT + "a", "to": "../../old"}])):
        command("remove", f"file-{name}-changed-after-verification", apply=True, files=fixture(archive=True),
                setup=[stamp(ITEM + "a")], fault=failure("remove.delete", None, actions=actions))
    command("remove", "nested-file-changed-after-verification", apply=True, files=fixture(archive=True, nested=True),
            setup=links, fault=failure("remove.delete", None, actions=[{"write": LEFT + "nested/z", "text": "zy"}]))
    # a folder that is new since the comparison stays, also where the archive has a file
    command("remove", "folder-added-after-verification", apply=True, files=fixture(archive=True), fault=failure(
        "remove.delete", None, actions=[{"mkdir": LEFT + "b"}]))
    command("remove", "file-became-folder-after-verification", apply=True, files=fixture(archive=True), fault=failure(
        "remove.delete", None, actions=[{"unlink": LEFT + "a"}, {"mkdir": LEFT + "a"}]))
    command("remove", "reselect-leftover-appeared", apply=True, files=fixture(archive=True), fault=failure(
        "remove.reselect", None, actions=[{"mkdir": DIR + ".removing"}, {"rename": LEFT.rstrip("/"), "from": ITEM.rstrip("/")}]))
    command("remove", "reselect-leftover-gone", apply=True, files=left, setup=[{"mkdir": "repo/.ai-review"}], fault=failure(
        "remove.reselect", None, actions=[{"rename": ITEM.rstrip("/"), "from": LEFT.rstrip("/")}]))
    command("remove", "reselect-archive-replaced", apply=True, files=fixture(archive=True), fault=failure(
        "remove.reselect", None, actions=[{"rename": "archives/old", "from": DIR.rstrip("/")},
        {"mkdir": DIR}, {"link": FINAL, "from": "archives/old/item.tar.zst"},
        {"write": INDEX, "text": line("item", 4)}]))

    index = "".join(line(*row) for row in (("old", 11), ("history", 12, 7), ("item", 4, 1), ("open", 13), ("newest", 1)))
    old = fixture(in_place=False, index=index, **{DIR + "old.tar.zst": "old",
                    DIR + "history.tar.zst": "history", DIR + "item.tar.zst": "x"})
    old_setup = [stamp(DIR + f"{id}.tar.zst", 31) for id in ("old", "history", "item")]
    for name, age, offset in (("future", 0, DAY), ("minus-second", 30, 1_000_000), ("equal", 30, 0),
                              ("within-next-day", 31, 1_000_000), ("next-day", 31, 0)):
        command("prune", "ttl-" + name, "old", files=old, setup=[stamp(DIR + "old.tar.zst", age, offset)])
    command("prune", "unknown", "unknown", files=old, setup=old_setup)
    command("prune", "interrupted", "item", files={**old, LEFT + "a": "abc"}, setup=old_setup)
    for id in ("open", "newest"):
        path = DIR + f"{id}.tar.zst"
        command("prune", id, id, files={**old, path: "old"}, setup=[stamp(path, 31)])
    command("prune", "dry-text-sorted", "old", "history", "item", "history", files=old, setup=old_setup, text=True)
    command("prune", "apply-sorted-text", "old", "history", "item", "history", files=old, setup=old_setup, apply=True, text=True)
    command("prune", "apply-json", "history", files=old, setup=old_setup, apply=True)
    command("prune", "preview-stat-failed", "old", "history", files=old, setup=old_setup,
            fault=failure("prune.preview", errno.EACCES))
    command("prune", "preview-file-gone", "old", files=old, setup=old_setup,
            fault=failure("prune.preview", None, actions=[{"unlink": DIR + "old.tar.zst"}]))
    command("prune", "check-stat-failed", "old", "history", files=old, setup=old_setup, apply=True,
            fault=failure("prune.lstat", errno.EACCES, at=4))
    command("prune", "backstop", "old", files=old, setup=old_setup, apply=True, fault=failure("prune.recheck"))
    command("prune", "busy", "old", files=old, setup=old_setup, apply=True, lock=DIR)
    for point in ("prune.unlink", "prune.sync"):
        for i in (1, 2):
            command("prune", f"fault-{point.replace('.', '-')}-{i}", "history", "old", files=old,
                    setup=old_setup, apply=True, fault=failure(point, at=i))
    command("prune", "apply-leftover-appeared", "item", files=old, setup=old_setup, apply=True,
            fault=failure("prune.recheck", None, actions=[{"mkdir": LEFT}]))
    command("prune", "apply-leftover-error", "item", files=old, setup=old_setup, apply=True,
            fault=failure("prune.recheck", None, actions=[{"write": DIR + ".removing", "text": "file"}]))
    command("prune", "apply-file-changed-before-delete", "old", "history", files=old, setup=old_setup, apply=True,
            fault=failure("prune.recheck", None, actions=[{"write": DIR + "old.tar.zst", "text": "changed"}]))
    command("prune", "apply-file-nanoseconds-changed", "old", "history", files=old, setup=old_setup, apply=True,
            fault=failure("prune.check", None, at=2, actions=[stamp(DIR + "old.tar.zst", 31, 1)]))
    command("prune", "apply-file-gone", "old", "history", files=old, setup=old_setup, apply=True,
            fault=failure("prune.check", None, at=2, actions=[{"unlink": DIR + "old.tar.zst"}]))


def main():
    prepare()
    for cid, (spec, files) in CASES.items():
        path = PARITY / "cases" / cid
        if (path / "input").exists():
            shutil.rmtree(path / "input")
        path.mkdir(exist_ok=True)
        (path / "case.json").write_text(json.dumps(spec, indent=2, ensure_ascii=False) + "\n",
                                        encoding="utf-8", errors="backslashreplace")
        store_tree(path / "input", files)
    Path(sys.argv[1]).write_text("".join(cid + "\n" for cid in sorted(CASES)))


if __name__ == "__main__":
    main()
