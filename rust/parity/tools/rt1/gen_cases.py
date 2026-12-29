#!/usr/bin/env python3
"""Generate the inputs for the RT1 function cases. Use parity.py to record them."""
import argparse
import json
import os
from pathlib import Path
import sys

PARITY = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(PARITY))
from parity import store_tree, stored_paths  # noqa: E402

STATE = "docs/ai-workflow/WORKFLOW_STATE.json"
NOW = 1_767_225_600_000_000  # 2026-01-01T00:00:00Z
DAY = 86_400_000_000
ARCHIVE = "archives/project/"
REVIEW = ".ai-review/"
COMPLETE = "MILESTONE_COMPLETE"
A = "a" * 40
URL = "https://github.com/owner/project/pull/{}"
CASES = {}


def add(op, name, args=(), *, files=None, chmod=None, repo=None, env=None, defect=None, **kwargs):
    cid = f"rt1-{op}-{name}"
    assert cid not in CASES
    body = {
        "id": cid, "kind": "function", "description": name,
        "function": {"python": f"parity_wrappers.rt1_{op}", "rust_op": f"rt1.{op}",
                     "rust_shim": ["{RUST_TARGET}/workflow-core-parity-shim"]},
        "args": list(args), "kwargs": kwargs, "cwd_tree": files is not None, "env": env or {},
        "normalize": [],
    }
    for key, value in (("chmod", chmod), ("repo", repo), ("defect", defect)):
        if value is not None:
            body[key] = value
    CASES[cid] = body, files


def item(commit=A, last="2025-01-01", **entry):
    return {"phase": COMPLETE, "reviewed_implementation_head": commit, "last_transition": last, **entry}


def pr(commit, state="MERGED", number=1):
    return [{"state": state, "headRefOid": commit, "number": number, "url": URL.format(number)}]


def line(id, number, size):
    """The index line that `archive` writes for `id`."""
    return json.dumps({"archived_at": "2025-11-01T00:00:00Z", "bytes": size, "files": 1,
                       "pull_request": {"number": number, "url": URL.format(number)},
                       "work_item_id": id}, sort_keys=True) + "\n"


def state(items=(), **files):
    return {STATE: json.dumps({"work_items": dict(items)}) + "\n", **files}


def merged(ids):
    ids = list(ids)
    return ([(key, item(f"{i:040x}", f"{99 - i:02d}")) for i, key in enumerate(ids)],
            {"pulls": {f"{i:040x}": pr(f"{i:040x}", number=i + 1) for i in range(len(ids))}})


def report(name, items=(), files=None, *, root=".", archive="archives", **kwargs):
    add("report", name, (root, archive), files=state(items, **(files or {})), now=NOW, **kwargs)


def main_case(name, argv, *, files=None, **kwargs):
    add("main", name, [argv], files=files, now=NOW, **kwargs)


for name, data in {
    "valid": state(), "missing": {}, "directory": {f"{STATE}/child": ""},
    "invalid-utf8": {STATE: b'{"x":"\xff"}'},
    "empty": {STATE: ""}, "bad-json": {STATE: '{"work_items":{,}}'},
    "universal-newlines": {STATE: '{\r\n"work_items":\r\n@}'},
    "trailing": {STATE: '{"work_items":{}} false'}, "not-object": {STATE: "[]"},
    "no-items": {STATE: "{}"}, "items-not-object": {STATE: '{"work_items":[]}'},
    "bom": {STATE: '\ufeff{"work_items":{}}'},
    "int-limit": {STATE: '{"work_items":{},"x":' + "9" * 4301 + "}"},
}.items():
    add("load", name, ["."], files=data)
add("load", "permissions", ["."], files=state(), chmod={STATE: "0o000"})
add("load", "not-directory", ["."], files={"docs": "x"})
add("load", "float", ["."], files={STATE: '{"work_items":{},"metadata":1.5}'}, defect="DIV-FLOAT")
add("load", "lone-surrogate", ["."], files={STATE: '{"work_items":{},"metadata":"\\udc80"}'},
    defect="DIV-LONE-SURROGATE")

for name, entry in {
    "approval": item(technical_approval={"reviewed_content_commit": "b" * 40, "approved_review_content_id": [1]}),
    "approval-bad-head": item(technical_approval={"reviewed_content_commit": "B" * 40, "approved_review_content_id": 1}),
    "approval-empty-id": item(technical_approval={"reviewed_content_commit": "b" * 40, "approved_review_content_id": []}),
    "approval-empty-head": item(technical_approval={"reviewed_content_commit": "", "approved_review_content_id": 1}),
    "approval-other-type": item(technical_approval="filled"), "none": {},
    "newline": item(A + "\n"), "long": item(A + "a"), "wrong-type": item(7), "uppercase": item(A.upper()),
    "short": item(A[:-1]), "bad-character": item("g" + A[1:]),
}.items():
    add("anchor", name, [entry])

for name, tracked in {
    "empty": {}, "nul-filter": {"stdout": ".ai-review/a/1\0.ai-review/a/b/2\0.ai-review/b/3\0"
                                        ".ai-review/file\0other/x/y\0.ai-review/z/ending"},
    "spawn": {"errno": 2}, "failure": {"status": 128, "stderr": "\n bad index \t"},
    "replacement": {"status": 1, "stderr": " a\xffb\n"},
    "invalid-utf8": {"stdout": ".ai-review/x/a\xff\0"},
    "many": {"stdout": ".ai-review/a/1\0" * 1025},
}.items():
    add("tracked", name, ["."], settings={"tracked": tracked})

for label, pulls in {
    "merged": pr(A), "none": [], "open": pr(A, "OPEN"), "closed": pr(A, "CLOSED"),
    "unparseable": {"raw": "broken json"}, "undecidable": {"error": "ForgeUndecidableError"},
    "unavailable": {"error": "ForgeUnavailableError"}, "unexpected": {"error": "RuntimeError"},
    "base-error": {"error": "ForgeError"}, "provenance": {"error": "ForgeProvenanceRequiredError"},
    "digest": {"error": "ForgeDigestMismatchError"}, "repository-mismatch": {"error": "ForgeRepositoryMismatchError"},
}.items():
    add("query", label, [".", A], settings={"pulls": {A: pulls}})
add("query", "origin-error", [".", A], settings={"origin": {"status": 1, "stderr": "Failure"}})

report("empty")
report("unsupported-platform", platform=False)
report("bad-origin", settings={"origin": {"stdout": "git@example.invalid:owner/project.git"}})
report("missing-origin", settings={"origin": {"status": 2, "stderr": "  error: No such remote 'origin'\n"}})
report("git-not-installed", settings={"origin": {"errno": 2}})
for name, directory in (("dot", "."), ("dot-dot", "..")):
    report("project-" + name, settings={"origin": {"stdout": "https://github.com/owner/" + directory}})
report("unknown-home", archive="~rt1-no-such-user-031")
report("home-default", archive="~/archives", settings={"home": "home"})
report("home-empty", archive="~/rt1-empty-home-archives", settings={"home": ""})
NSS_USER = "rt1-nss-fixture-80f23e71"
report("home-nss", archive=f"~{NSS_USER}/archives",
       settings={"nss_home": [NSS_USER, "nss-home"]}, defect="DIV-RT1-NSS-HOME")
report("normalized", root="././", archive="./archives///.")
report("review-root-file", files={".ai-review": "file"})
report("review-root-link", files={"else/file": "x"}, setup=[{"symlink": ".ai-review", "to": "else"}])
report("review-root-denied", files={REVIEW + "a/file": "x"}, chmod={".ai-review": "0o000"})
report("archive-project-link", files={"archives/else/example.tar.zst": "x"},
       setup=[{"symlink": "archives/project", "to": "else"}])
report("archive-project-file", files={"archives/project": "x"})
report("archive-project-denied", files={ARCHIVE + "old.tar.zst": "x"}, chmod={"archives/project": "0o000"})
report("archive-removing-link", files={ARCHIVE + "other/d/x": ""}, setup=[{"symlink": ARCHIVE + ".removing", "to": "other"}])
report("archive-removing-file", files={ARCHIVE + ".removing": "x"})
report("archive-removing-denied", files={ARCHIVE + ".removing/d/x": ""}, chmod={ARCHIVE + ".removing": "0o000"})
report("removing-sorted", files={ARCHIVE + ".removing/z/x": "", ARCHIVE + ".removing/a/x": "", ARCHIVE + ".removing/file": ""},
       setup=[{"symlink": ARCHIVE + ".removing/link", "to": "z"}])
report("family", [
    ("Bad", item()), ("archive", item()), ("runtime", item()), ("", item()), ("a" * 65, item()),
    ("a" * 64, item(None)), ("broken", 42), ("open", {"phase": "REVIEW"}),
    ("bad-phase", {"phase": [COMPLETE]}), ("no-anchor", item(None)),
    ("missing-parent", item(parent_work_item_id="missing")),
    ("scalar-parent", item(parent_work_item_id=1)),
    ("parent", item()), ("child", {"phase": "OPEN", "parent_work_item_id": "parent"}),
    ("bad-parent-entry", item(parent_work_item_id="broken")), ("no-parent-phase", item(parent_work_item_id="open")),
    ("complete-parent", item()), ("complete-child", item(parent_work_item_id="complete-parent")),
    ("empty-date", item(last="")), ("nonstr-date", item(last=False)), ("b\n", item()),
], settings={"pulls": {A: pr(A)}})
for name, parent in (("list", []), ("dict", {})):
    report("unhashable-parent-" + name, [("x", item(parent_work_item_id=parent))])
report("query-reasons", [(f"x{i}", item(str(i) * 40)) for i in range(5)],
       settings={"pulls": {str(1) * 40: pr(str(1) * 40, "OPEN"), str(2) * 40: pr(str(2) * 40, "CLOSED"),
                           str(3) * 40: {"error": "ForgeUnavailableError"}, str(4) * 40: {"error": "RuntimeError"}}})
report("git-error-after-queries", [("merged", item())], settings={"pulls": {A: pr(A)}, "tracked": {"status": 1, "stderr": " index \n"}})

ITEMS, MERGED = merged(["new-a", "new-b", "new-c", "old", "left", "missing", "new-file", "new-link"])
TREE = state(ITEMS + [("open", {})], **{
    REVIEW + "old/sub/x": "one",
    REVIEW + "old/plain": "two",
    REVIEW + "new-file": "plain file",
    REVIEW + "new-a/x": "new",
    ARCHIVE + "old.tar.zst": "a",
    ARCHIVE + "new-a.tar.zst": "abc",
    ARCHIVE + "open.tar.zst": "d",
    ARCHIVE + "unrelated.tar.zst": "other",
    ARCHIVE + "future.tar.zst": "",
    ARCHIVE + "index.jsonl": line("old", 4, 1) + line("new-a", 1, 3) + line("open", 9, 1)
    + line("unrelated", 10, 5) + line("future", 11, 0),
    ARCHIVE + ".tar.zst": "ignored",
    ARCHIVE + "notes.txt": "ignored",
    ARCHIVE + "folder.tar.zst/x": "dir",
    ARCHIVE + ".removing/left/evidence": "kept",
    ARCHIVE + ".removing/z/file": "kept",
    ARCHIVE + ".removing/file": "ignored",
})
TREE.update({
    REVIEW + "new-link": {"symlink": "old"},
    REVIEW + "old/sub-link": {"symlink": "sub"},
    REVIEW + "old/file-link": {"symlink": "plain"},
    REVIEW + "old/dangling": {"symlink": "absent"},
    ARCHIVE + "link.tar.zst": {"symlink": "old.tar.zst"},
    ARCHIVE + ".removing/link": {"symlink": "left"},
})
SETUP = [
    {"fifo": REVIEW + "old/pipe"},
    {"sparse": REVIEW + "old/huge", "size": (1 << 40) + 1},
    {"mtime": ARCHIVE + "old.tar.zst", "us": NOW - 31 * DAY},
    {"mtime": ARCHIVE + "new-a.tar.zst", "us": NOW - 30 * DAY},
    {"mtime": ARCHIVE + "open.tar.zst", "us": NOW - 31 * DAY + 1},
    {"mtime": ARCHIVE + "unrelated.tar.zst", "us": NOW - 31 * DAY - 1},
    {"mtime": ARCHIVE + "future.tar.zst", "us": NOW + 100 * DAY},
]
TRACKED = {"stdout": REVIEW + "old/sub/x\0" + REVIEW + "old/staged\0" + REVIEW + "missing/staged\0"}
SETTINGS = {**MERGED, "tracked": TRACKED}
CLI = ["report", "--repo-root", ".", "--archive-root", "archives"]
add("report", "full", [".", "archives"], files=TREE, now=NOW, settings=SETTINGS, setup=SETUP)
report("review-socket", ITEMS, settings=MERGED, files={REVIEW + "old/x": "one"},
       setup=[{"socket": REVIEW + "old/socket"}])
for label, denied in (("silent", False), ("failed", True)):
    base = REVIEW + "old/"
    chmod = {base + "z-blocked": "0o000"}
    if denied:
        chmod[base + "y-target"] = "0o000"
    report("review-same-name-" + label, ITEMS, settings={**MERGED, "sorted_walk": True}, chmod=chmod, files={
        base + "a-branch/z-blocked": {"symlink": "../y-target"},
        base + "y-target/evidence": "unchanged",
        base + "z-blocked/evidence": "unreadable",
    })
report("missing-proc", ITEMS, settings={**MERGED, "missing_proc": True},
       files={REVIEW + "old/evidence": "present"}, defect="DIV-RT1-PROCFS")
report("review-pending-other-name", ITEMS, settings=MERGED, chmod={REVIEW + "old/z-blocked": "0o000"},
       files={REVIEW + "old/a-branch/other-link": {"symlink": "../y-target"},
              REVIEW + "old/y-target/evidence": "unchanged", REVIEW + "old/z-blocked/evidence": "unreadable"})
main_case("full-json", CLI + ["--json"], files=TREE, settings=SETTINGS, setup=SETUP)
main_case("full-text", CLI, files=TREE, settings=SETTINGS, setup=SETUP)
add("report", "real-index", [".", "archives"], files={k: v for k, v in TREE.items() if k != REVIEW + "old/sub/x"}, now=NOW,
    settings={**MERGED, "real_git": True},
    setup=[{"git": ["config", "remote.origin.url", "https://github.com/owner/project.git"]}, *SETUP],
    repo={"commits": [{"message": "fixture index", "files": {REVIEW + "old/sub/x": "one", REVIEW + "missing/staged": "x"}}],
          "deleted": [REVIEW + "missing/staged"], "staged": {REVIEW + "old/index": "x"}})
report("borrowed-descriptor", ITEMS, settings=MERGED, borrowed="alternate", files={
    REVIEW + "old/ignored": "irrelevant", "alternate/old/kept": "real",
})
report("review-nested-denied", ITEMS, settings=MERGED, files={REVIEW + "old/sub/hidden": "", REVIEW + "old/readable": "visible"},
       chmod={REVIEW + "old/sub": "0o000"})
report("review-item-denied", ITEMS, settings=MERGED, files={REVIEW + "old/sub/hidden": ""}, chmod={REVIEW + "old": "0o000"})
report("review-parent-not-searchable", ITEMS, settings=MERGED, files={REVIEW + "old/file": "", REVIEW + "old/sub/x": ""}, chmod={REVIEW + "old": "0o400"})
report("review-root-not-searchable", ITEMS, settings=MERGED, files={REVIEW + "old/file": ""}, chmod={".ai-review": "0o400"})
report("review-link-to-denied", ITEMS, settings=MERGED, files={REVIEW + "old/sub/x": "", "else/real": ""},
       setup=[{"symlink": REVIEW + "old/indirect", "to": "../../else"}], chmod={"else": "0o000"})
main_case("incomplete", CLI, files=TREE, settings=SETTINGS, setup=SETUP[:2], chmod={REVIEW + "old/sub": "0o000", "archives/project": "0o000"})
main_case("incomplete-json", CLI + ["--json"], files=TREE, settings=SETTINGS, setup=SETUP[2:], chmod={REVIEW + "old": "0o000"})
main_case("unicode-json", CLI + ["--json"], files=state({"álbum": {"phase": "新😀"}}))
main_case("raw-archive-name", CLI + ["--json"], files={
    **state(), "archives/project/source": "x",
    b"archives/project/.removing/odd-\xfd/x": "y",
}, setup=[{"mtime": ARCHIVE + "source", "us": NOW},
          {"link_bytes": ARCHIVE + "odd-\u00ff.tar.zst", "from": ARCHIVE + "source"}],
          defect="DIV-NONUTF8-PATH-STR")
main_case("raw-name-order", CLI + ["--json"], files={
    **state(), "archives/project/source": "x",
    b"archives/project/.removing/a\xff/x": "y", "archives/project/.removing/a/x": "y",
    ARCHIVE + "index.jsonl": line("ab", 1, 1),
}, setup=[{"mtime": ARCHIVE + "source", "us": NOW},
          {"link_bytes": ARCHIVE + "ab.tar.zst", "from": ARCHIVE + "source"},
          {"link_bytes": ARCHIVE + "a\u00ff.tar.zst", "from": ARCHIVE + "source"}],
          defect="DIV-NONUTF8-PATH-STR")
main_case("raw-name-text", CLI, files={**state(), "archives/project/source": "x"},
          setup=[{"mtime": ARCHIVE + "source", "us": NOW - 40 * DAY},
                 {"link_bytes": ARCHIVE + "odd-\u00ff.tar.zst", "from": ARCHIVE + "source"}],
          defect="DIV-RT1-NONUTF8-TEXT")
main_case("default-clock-and-repo", ["report", "--json", "--archive-root", "archives"],
          files=state(), default_clock=True, default_repo=True)
for columns in ("25", "45", "100"):
    main_case(f"help-columns-{columns}", ["--help"], columns=columns)
    main_case(f"help-report-columns-{columns}", ["report", "-h"], columns=columns)
main_case("empty-text", CLI, files=state())
main_case("missing-state", CLI)
main_case("invalid-state", CLI, files={STATE: "nonsense"})
main_case("platform", CLI, platform=False)
main_case("repository", CLI, files=state(), settings={"origin": {"stdout": "other"}})
main_case("tracked", CLI, files=state(), settings={"tracked": {"status": 1, "stderr": "bad index"}})
main_case("abbreviation", ["report", "--repo=.", "--arc=archives", "--tt", "00001", "--j"], files=state())
main_case("repeat", CLI + ["--ttl-days", "1", "--ttl-days=3650", "--json", "--json"], files=state())
main_case("default-archive", ["report", "--repo-root", ".", "--json"], files=state(), settings={"home": "home"})
main_case("empty-archive", ["report", "--repo-root", ".", "--archive-root=", "--json"], files=state())
for name, argv in {
    "no-command": [], "invalid-command": ["reports"], "invalid-global": ["--unknown"],
    "global-option": ["--repo-root", "."], "after-unknown-command": ["bad", "--unknown"],
    "extra": ["report", "extra", "--unknown"], "unknown-before-report": ["--unknown", "report"],
    "json-value": ["report", "--json=true"], "missing-ttl": ["report", "--ttl-days"],
    "missing-archive": ["report", "--archive-root", "--json"], "missing-repo": ["report", "--repo-root"],
    "end-of-options": ["report", "--", "--json"], "extra-before-help": ["report", "unused", "--help"],
    "help": ["--help"], "help-abbrev": ["--hel"], "help-report": ["report", "--help"],
    "help-missing-value": ["report", "--repo-root", "-h"], "help-value": ["--help=one"],
    "report-help-value": ["report", "--help=one"], "global-double-dash": ["--", "report", "--foo"],
    "json-global": ["--json", "report"], "root-help-with-unknown": ["--unknown", "--help"],
}.items():
    main_case(name, argv)
for name, value in {
    "zero": "0", "overflow": "3651", "negative": "-1", "decimal": "1.5", "plus": "+30",
    "unicode": "３", "too-many": "000001", "empty": "", "whitespace": " 30", "quote": "'1",
    "newline": "1\n",
}.items():
    main_case("ttl-" + name, ["report", f"--ttl-days={value}"])

for name, when in {
    "exact-ttl": NOW - 30 * DAY, "under-ttl": NOW - 30 * DAY + 1,
    "over-ttl": NOW - 30 * DAY - 1, "before-prunable": NOW - 31 * DAY + 1,
    "first-prunable": NOW - 31 * DAY, "after-prunable": NOW - 31 * DAY - 1,
    "future": NOW + DAY, "negative-epoch": -999_999,
}.items():
    add("archive", name, ["file"], files={"file": "archive"}, setup=[{"mtime": "file", "us": when}], now=NOW)
for name, timestamp in (("year-high", 300_000_000_000), ("year-low", -100_000_000_000), ("calendar-overflow", 10**17), ("time-overflow", 2**63)):
    add("archive", name, ["file"], files={"file": "archive"}, timestamp=timestamp, now=NOW)
add("archive", "rounded-day", ["file"], files={"file": "archive"}, timestamp=0, now=34_559_999_999_999_999)
add("archive", "missing", ["file"], now=NOW)
add("archive", "link", ["file"], now=NOW, files={"target": "abc"}, setup=[{"symlink": "file", "to": "target"}])
add("archive", "directory", ["file"], now=NOW, files={"file/child": ""})
add("archive", "not-directory", ["file/child"], now=NOW, files={"file": ""})
add("archive", "denied", ["dir/file"], now=NOW, files={"dir/file": ""}, chmod={"dir": "0o000"})

for label, instant, offset in [
    ("epoch", 0, 0), ("negative-microsecond", -1, 0), ("leap-date", 1_709_164_800_000_001, 330),
    ("offset-day", NOW - 1, -630), ("old-year", -62_135_596_800_000_000, 0),
]:
    add("iso", label, [instant, offset])
add("sizes", "units", [[-5, 0, 1023, 1024, 1025, 1075, 1152, 1280, (1 << 20) - 1, 1 << 20,
                          (1 << 30) - 1, 1 << 30, 1 << 40, 10**80]])
add("text", "partial-views", [{
    "repository": "owner/project", "generated_at": "1970-01-01T00:00:00Z", "archive_dir": "archives/project",
    "ttl_days": 30, "keep_recent": 3, "complete": False, "archives": [], "not_finished": [],
    "kept_recent": [], "removing": ["move"], "read_errors": [{"path": "foo", "error": "PermissionError: x"}],
    "finished": [
        {"work_item_id": "gone", "review_folder": {"present": False, "complete": False, "tracked_files": 0},
         "archive": {"present": False, "readable": False}},
        {"work_item_id": "partial", "review_folder": {"present": True, "complete": False, "bytes": 1048576,
                                                       "files": 4, "tracked_files": 0},
         "archive": {"present": False}},
        {"work_item_id": "move", "review_folder": {"present": False, "tracked_files": 4},
         "archive": {"present": True, "bytes": 1 << 30, "age_days": 31, "prunable": True}},
    ],
}])



def cli(name, *argv, defect=None):
    cid = f"rt1-cli-{name}"
    body = {
        "id": cid, "kind": "cli", "description": name,
        "argv": {"python": ["{PYTHON}", "-I", "{WF}/scripts/workflow_retention.py", *argv],
                 "rust": ["{RUST_TARGET}/workflow-core-retention-cli", *argv]},
        "cwd_tree": False, "env": {}, "normalize": [],
    }
    if defect:
        body["defect"] = defect
    CASES[cid] = body, None


cli("report-help", "report", "--help")
cli("bad-ttl", "report", "--ttl-days=0")
cli("no-command")
cli("root-help-glued-h", "-hh")
cli("root-help-glued-value", "-hx=1")
cli("root-help-glued-after-unknown", "-x", "-hh")
cli("nonutf8-help", "-h", "\udcff", defect="DIV-NONUTF8-ARGV")

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cases-dir", type=Path, default=PARITY / "cases")
    parser.add_argument("ids", nargs="*", metavar="CASE")
    args = parser.parse_args()
    dest = args.cases_dir
    for cid in args.ids or CASES:
        case, files = CASES[cid]
        folder = dest / cid
        folder.mkdir(parents=True, exist_ok=True)
        (folder / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=case["kind"] == "cli") + "\n", encoding="utf-8")
        if files is not None:
            root = folder / "input"
            for stored in stored_paths(files).values():
                path = root / os.fsdecode(stored)
                if path.is_symlink():
                    path.unlink()
            store_tree(root, files)
    print(f"{len(args.ids or CASES)} cases")


if __name__ == "__main__":
    main()
