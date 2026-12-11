#!/usr/bin/env python3
"""Self-check of the P9 recorder's repository argument (`protocol_p9/record.py`, `root_of`).

`Session.snap` takes the repository as a `ScratchRepo` (its `.root`), a `str` or an
`os.PathLike` path. A `pathlib.Path` names the repository itself, never its own `.root` attribute
(the anchor, `/`). On `TestAutomaticLifecycle`'s seeded repository, one `next-action` step is
taken with each of the three forms: the three steps hold the same repository, HEAD and answer, and
`run_history` rebuilds and replays each. A value that is no path (an `int`, `None`, `bytes`, an
object whose `.root` is no path) is refused with `TypeError`.

Usage: selfcheck_record.py SCRATCH
"""
import pathlib
import sys
from types import SimpleNamespace

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent / "protocol_p9"))

import record  # noqa: E402


def forms(rec):
    import workflow_protocol_test as t
    import workflow_test_harness as h
    with h.ScratchRepo() as repo:
        t.seed_lifecycle(repo)
        ops = [("next", t.WI, None)]
        taken = [rec.snap(repo, ops, "scratch-repo")[0], rec.snap(pathlib.Path(repo.root), ops, "path")[0],
                 rec.snap(str(repo.root), ops, "str")[0],
                 rec.snap(SimpleNamespace(root=pathlib.Path(repo.root)), ops, "root-path")[0]]
        for step in taken[1:]:
            for key in ("repo", "head", "answer"):
                assert step[key] == taken[0][key], (step["label"], key)
        for bad in (42, None, str(repo.root).encode(), SimpleNamespace(root=7)):
            try:
                rec.snap(bad, ops, "bad")
            except TypeError:
                continue
            raise AssertionError("snap(%r) was not refused" % (bad,))


def main(argv):
    scratch = pathlib.Path(argv[0]).resolve()
    steps = record.run_history(str(scratch / "path"), "path", forms)
    labels = [s["label"] for s in steps]
    assert labels == ["scratch-repo", "path", "str", "root-path"], labels
    print("Session.snap: a ScratchRepo, a Path, a str and a .root path give the same step (%d rebuilt "
          "and replayed); an int, None, bytes and a .root that is no path are refused" % len(steps))
    print("selfcheck OK")


if __name__ == "__main__":
    main(sys.argv[1:])
