#!/usr/bin/env python3
"""Generate the retention cases for behaviour of the Python classes `RetentionReport` and
`RetentionArchive` that no slice's cases showed.

The fixtures and the two builders (`command`, `add`) are the RT-3 generator's, imported. The
`--apply` half of a refusal it shows as a dry run is derived from the committed case, whose
`input/` is copied, so this generator writes only the ids it names.

Usage: gen_cases.py CASES_DIR        (writes CASES_DIR/<id>/case.json and input/, prints the ids)
"""
import errno
import importlib.util
import json
import shutil
import sys
from pathlib import Path

PARITY = Path(__file__).resolve().parents[2]
SOURCES = PARITY / "cases"
_spec = importlib.util.spec_from_file_location("rt3_gen_cases", PARITY / "tools" / "rt3" / "gen_cases.py")
rt3 = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(rt3)

DIR, ITEM, INDEX, FINAL, PARTIAL, STATE = rt3.DIR, rt3.ITEM, rt3.INDEX, rt3.FINAL, rt3.PARTIAL, rt3.STATE
OLD_LINE = '{"work_item_id":"old"}\n'

#: Dry-run refusals of `rt3-archive-<name>` that the Python tests also run with `--apply`: the
#: engine refuses before it writes, so the tree is unchanged (`files.json`).
APPLY_TOO = (
    "already-archived-orphan", "already-archived-with-line", "already-indexed", "archive-dir-symlink", "hardlink",
    "index-directory", "index-hardlink", "index-invalid-json", "index-symlink", "inside-repository",
    "no-origin", "partial", "review-folder-missing", "review-root-link", "selection-archive", "selection-nopr",
    "selection-open", "selection-runtime", "selection-unavailable", "selection-absent", "selection-new",
    "selection-uppercase", "tracked", "zstd-missing",
)


def stand_in(pack):
    """A `zstd` whose packing half is `pack`; it decompresses as the real program does."""
    return {"fake-zstd": '#!/bin/sh\nif [ "$1" = "-dc" ]; then exec zstd "$@"; fi\n' + pack}


def cases():
    command, failure, fixture = rt3.command, rt3.failure, rt3.fixture
    stamps = [rt3.stamp(ITEM + "a"), rt3.stamp(ITEM)]

    # -- states a killed run leaves (test_a5_the_states_a_killed_run_leaves) ------------------------
    #    `partial`, `already-archived-orphan`, `already-archived-with-line` and `index-half` are the others
    for apply in (False, True):
        mode = "apply" if apply else "dry"
        command("archive", f"killed-both-names-{mode}", apply=apply, files=fixture(**{FINAL: "archive"}),
                setup=[{"link": PARTIAL, "from": FINAL}])
        command("archive", f"killed-half-line-{mode}", apply=apply,
                files=fixture(index='{"archived_at": "2026-01-01T0', **{FINAL: "archive"}))
        command("archive", f"killed-half-line-removed-{mode}", apply=apply,
                files=fixture(index="", **{FINAL: "archive"}))
        # an index that is no ordinary file (test_a15_an_index_that_is_not_an_ordinary_file)
        command("archive", f"index-fifo-{mode}", apply=apply, fifo=INDEX, files=fixture(**{DIR + "keep": ""}))
        command("archive", f"index-symlink-repository-{mode}", apply=apply,
                files=fixture(**{DIR + "keep": "", "repo/tracked.jsonl": OLD_LINE}),
                setup=[{"symlink": INDEX, "to": "../../repo/tracked.jsonl"}])
        # a folder that is a link is absent (test_a4)
        command("archive", f"review-folder-link-{mode}", apply=apply,
                files=fixture(in_place=False, **{"outside/tree/inner": "x"}),
                setup=[{"mkdir": "repo/.ai-review"}, {"symlink": ITEM.rstrip("/"), "to": "../../outside/tree"}])
        # the destination is inside the repository (test_a13_the_destination_must_be_outside)
        inside = {"repo/inside/keep": "", "outside/keep": ""}
        command("archive", f"inside-repository-new-child-{mode}", apply=apply, archive_root="repo/nope/deeper")
        command("archive", f"inside-repository-link-{mode}", apply=apply, archive_root="repo/link-in",
                files=fixture(**inside), setup=[{"symlink": "repo/link-in", "to": "inside"}])
        command("archive", f"inside-repository-outside-link-{mode}", apply=apply, archive_root="outside/pointer",
                files=fixture(**inside), setup=[{"symlink": "outside/pointer", "to": "../repo/inside"}])
        # an ancestor that can be passed but not opened (test_a13_the_chain_walk)
        command("archive", f"ancestor-execute-only-{mode}", apply=apply, archive_root="anc/root",
                files=fixture(**{"anc/root/keep": ""}), chmod={"anc": "0o311"})

    # The archive keeps the modes of what it packs. The harness copies those of the checkout, which
    # follow its umask, so the cases that record an archive name them.
    modes = {ITEM: "0o755", ITEM + "a": "0o644"}

    # -- the controls of test_a13: links on the way to the repository and to the archive root --------
    rt3.add("archive", "repository-through-a-link",
            ["archive", "--repo-root", "repo-link", "--archive-root", "archives", "--apply", "--json", "item"],
            files=fixture(), setup=[*stamps, {"symlink": "repo-link", "to": "repo"}], zstd="zstd", chmod=modes)
    command("archive", "archive-root-through-a-link", apply=True, archive_root="root-link",
            files=fixture(**{"real-root/keep": ""}), setup=[*stamps, {"symlink": "root-link", "to": "real-root"}],
            chmod=modes)

    # -- the pack (test_a5_*) ------------------------------------------------------------------------
    # a file that arrives after the selection scan is archived and counted
    # (moved in from the fixture, so that its mode can be set)
    command("archive", "late-file-is-counted", apply=True, setup=stamps, chmod={**modes, "outside/late": "0o644"},
            files=fixture(**{"outside/late": "late arrival\n"}),
            fault=failure("partial.open", None, actions=[
                {"link": ITEM + "late", "from": "outside/late"}, {"unlink": "outside/late"},
                rt3.stamp(ITEM + "late"), rt3.stamp(ITEM)]))
    command("archive", "unreadable-file", apply=True, chmod={ITEM + "a": "0o000"},
            files=fixture(**{DIR + "keep": ""}))
    for name, pack in {
        "verify-truncated-stream": 'zstd "$@" | head -c 40\n',
        "verify-wrong-content": "cat > /dev/null\nprintf x | zstd -q -c\n",
    }.items():
        command("archive", name, apply=True, zstd="./fake-zstd", setup=stamps, files=fixture(**stand_in(pack)),
                chmod={"fake-zstd": "0o755"})
    # another run's files, there for real and left alone
    command("archive", "partial-made-by-another-run", apply=True, setup=stamps, fault=failure(
        "partial.open", None, actions=[{"write": PARTIAL, "text": "another run's"}]))
    command("archive", "final-made-by-another-run", apply=True, setup=stamps, fault=failure(
        "archive.link", None, actions=[{"write": FINAL, "text": "foreign"}]))
    # an append that fails partway for want of space, after a line of another item
    for name, files in (("new", fixture()), ("existing", fixture(index=OLD_LINE))):
        command("archive", f"append-no-space-{name}", apply=True, setup=stamps, files=files,
                fault=failure("index.write", errno.ENOSPC))

    # -- the folder moves after the verification (test_a11); a change that keeps the size and the time
    #    shows only in the change-time, which moves in ticks: a unit test repeats it until it does
    for name, actions in {
        "added": [{"write": ITEM + "added", "text": "new"}],
        "removed": [{"unlink": ITEM + "a"}],
    }.items():
        command("archive", f"changed-after-verification-{name}", apply=True, setup=stamps,
                fault=failure("archive.rescan", None, actions=actions))

    # -- the index is replaced between the selection and its open (test_a15_the_substitutions) -------
    for name, actions in {
        "symlink": [{"unlink": INDEX}, {"symlink": INDEX, "to": "../../outside/other.jsonl"}],
        "hardlink": [{"link": "outside/shared.jsonl", "from": INDEX}],
        "directory": [{"unlink": INDEX}, {"mkdir": INDEX}],
    }.items():
        command("archive", f"index-replaced-{name}", apply=True, setup=stamps,
                files=fixture(index=OLD_LINE, **{"outside/other.jsonl": '{"work_item_id":"elsewhere"}\n'}),
                fault=failure("index.open", None, actions=actions))

    # -- a state file that is not UTF-8, in every command (test_w37_t7) ------------------------------
    broken = {STATE: b'{"work_items": "\xff"}'}
    for verb in ("report", "archive", "remove", "prune"):
        for apply in (False, True) if verb in ("archive", "remove") else (False,):
            argv = [verb, "--repo-root", "repo", "--archive-root", "archives", *(["--apply"] if apply else [])]
            rt3.add(verb, "state-not-utf8" + ("-apply" if apply else ""),
                    argv + ([] if verb == "report" else ["item"]), files=broken)

    # -- the report ----------------------------------------------------------------------------------
    report = ["report", "--repo-root", "repo", "--archive-root", "archives", "--json"]
    done = rt3.ITEMS["item"]
    items = {
        # equal times are ordered by id, newest first; the stored fact of the pull request is ignored
        "tie-b": {**done, "last_transition": "2025-06-01"}, "tie-a": {**done, "last_transition": "2025-06-01"},
        "late": {**done, "last_transition": "2025-05-01"}, "early": {**done, "last_transition": "2025-01-01"},
        "stale-merged": {**rt3.ITEMS["unmerged"], "gate_evidence": {"pr": {"state": "merged"}}},
        "stale-open": {**done, "gate_evidence": {"pr": {"state": "open"}}},
        # a complete child of a complete parent whose other child is open: only the parent waits
        "parent": done, "kid": {**done, "parent_work_item_id": "parent"},
        "slow-kid": {"phase": "PLANNING", "parent_work_item_id": "parent"},
        # an approval names the anchor only with its content id
        "with-id": {**done, "technical_approval": {"reviewed_content_commit": "b" * 40,
                                                   "approved_review_content_id": "c" * 64}},
        "without-id": {**done, "technical_approval": {"reviewed_content_commit": "b" * 40}},
    }
    archives = {DIR + f"{name}.tar.zst": "x" for name in ("early", "stale-open")}
    ages = [rt3.stamp(name, 40) for name in archives]
    pulls = {**rt3.SETTINGS["pulls"], "b" * 40: [{"state": "OPEN", "headRefOid": "b" * 40, "number": 45,
                                                  "url": "https://example.invalid/pr/45"}]}
    rt3.add("report", "selection", report, settings={"pulls": pulls}, files=fixture(items=items, **archives), setup=ages)
    # the same facts written in the opposite order give the same bytes (test_t10)
    rt3.add("report", "selection-other-order", report, settings={"pulls": pulls}, setup=ages[::-1],
            files=fixture(items=dict(reversed(items.items())), **dict(reversed(archives.items()))))
    # the repository names that cannot be a directory, in both modes (test_a4, test_a8)
    for apply in (False, True):
        command("archive", f"project-dot-dot-{'apply' if apply else 'dry'}", apply=apply,
                settings={"origin": {"stdout": "https://github.com/owner/...git\n"}})

    # -- the real programs, with no origin (test_a9, test_t8c) ---------------------------------------
    for verb, args in (("report", []), ("archive", ["item"])):
        rt3.add("exec", f"{verb}-no-repository",
                [verb, "--repo-root", "repo", "--archive-root", "archives", *args], files=fixture(), executable=True)


def main():
    out = Path(sys.argv[1])
    cases()
    trees = {}
    for name in APPLY_TOO:
        source = SOURCES / f"rt3-archive-{name}"
        case = json.loads((source / "case.json").read_text())
        case["id"] = f"rt3-archive-{name}-apply"
        case["description"] = f"{case['description']} with --apply"
        argv = case["args"][0]["argv"]
        argv.insert(argv.index("--json"), "--apply")
        assert case["id"] not in rt3.CASES
        rt3.CASES[case["id"]] = case, source / "input"
        trees[case["id"]] = source / "input"
    for cid, (case, files) in sorted(rt3.CASES.items()):
        path = out / cid
        if (path / "input").exists():
            shutil.rmtree(path / "input")
        path.mkdir(parents=True, exist_ok=True)
        (path / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
        if cid in trees:
            shutil.copytree(files, path / "input", symlinks=True)
        else:
            rt3.store_tree(path / "input", files)
        print(cid)


if __name__ == "__main__":
    main()
