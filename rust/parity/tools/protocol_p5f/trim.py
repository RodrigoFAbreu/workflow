#!/usr/bin/env python3
"""Keep the phase/version matrix, CLI and state readers, output templates,
every measured arc and a witness for every killed mutant. By rule also every
divergence pin (`defect`), every case with a chmod map or an input that is a
symbolic link, empty or not UTF-8, and every case whose label carries a
value-level token (`VALUE_LEVEL`): the feedback layout (`flat`), the case of a
status, layout or marker (`lowercase`, `uppercase`), line ends and a BOM
(`crlf`, `cr`, `bom`), an empty file or field (`empty`), a value of another
type or `null` (`int`, `null`), a missing one (`absent`), a padded value or a
prefix (`padded`, `space`, `prefix`) and a NUL (`nul`).

Usage: trim.py CASESDIR ARCS.json MUTANTS.json KEPT.json
"""
import base64
from collections import Counter
import json
import pathlib
import re
import sys

VALUE_LEVEL = re.compile(r"(^|-)(flat|lowercase|uppercase|crlf|cr|bom|empty|int|null|absent|padded|space"
                         r"|prefix|nul)(-|$)")


def odd_bytes(raw):
    try:
        raw.decode("utf-8")
    except UnicodeDecodeError:
        return True
    return not raw


def odd_input(case_dir, case):
    for content in case.get("repo", {}).get("unstaged", {}).values():
        raw = base64.b64decode(content["base64"]) if isinstance(content, dict) else content.encode()
        if odd_bytes(raw):
            return True
    root = case_dir / "input"
    for path in root.rglob("*") if root.is_dir() else ():
        if path.is_symlink():
            return True
        # a directory where the rows expect a file (`FUNCTIONAL_REVIEW.md/`, a marker)
        if path.is_dir() and path.suffix:
            return True
        if path.is_file() and odd_bytes(path.read_bytes()):
            return True
    return False


def template(path):
    frame = path.read_text(encoding="utf-8")
    frame = re.sub(r"[0-9a-f]{40,64}", "SHA", frame)
    frame = re.sub(r"'(?:[^'\\]|\\.)*'", "''", frame)
    return re.sub(r"\d+", "N", frame)


def main(directory, arcs_path, mutants_path, kept_path):
    arcs = {cid: set(hits) for cid, hits in json.loads(arcs_path.read_text()).items()}
    mutants = json.loads(mutants_path.read_text())
    paths = sorted(directory.glob("protocol-p5f-*/expected/stdout"))
    ids = {path.parent.parent.name for path in paths}
    kept = {cid for cid in ids if cid.startswith(("protocol-p5f-evaluate-pair-", "protocol-p5f-e2e-",
                                                "protocol-p5f-op-next-action-", "protocol-p5f-evaluate-gate-",
                                                "protocol-p5f-agr-"))}
    for cid in sorted(ids):
        case = json.loads((directory / cid / "case.json").read_text())
        label = cid[len("protocol-p5f-"):].split("-", 1)[1]
        if case.get("defect") or case.get("chmod") or VALUE_LEVEL.search(label) or odd_input(directory / cid, case):
            kept.add(cid)
    by_rule = len(kept)
    # a `.gitattributes` in a case's input tree would also apply to the recorded input in this
    # repository: such a case stays in the full set only (none does: an attribute the fixture
    # needs travels in its repository spec)
    uncommittable = {cid for cid in ids if (directory / cid / "input/.gitattributes").exists()}
    assert not kept & uncommittable
    assert set(arcs) <= ids
    templates = {}
    for path in paths:
        cid = path.parent.parent.name
        if cid.startswith("protocol-p5f-decide-"):
            templates.setdefault(template(path), []).append(cid)
    for group in templates.values():
        if not kept.intersection(group):
            kept.add(group[0])

    def covered(cases):
        return set().union(*(arcs.get(cid, set()) for cid in cases))

    uncovered = covered(ids) - covered(kept)
    extra_arcs = []
    while uncovered:
        best = min(ids - kept - uncommittable, key=lambda cid: (-len(arcs.get(cid, set()) & uncovered), cid))
        kept.add(best)
        extra_arcs.append(best)
        uncovered -= arcs[best]
    extra_mutants = {}
    for name, witnesses in sorted(mutants.items()):
        if witnesses and not kept.intersection(witnesses):
            witness = min(set(witnesses) - uncommittable)
            assert witness in ids
            kept.add(witness)
            extra_mutants[name] = witness

    assert covered(kept) == covered(ids)
    assert all(not witnesses or kept.intersection(witnesses) for witnesses in mutants.values())
    kept_path.write_text(json.dumps(sorted(kept), indent=2) + "\n")
    print("full", len(ids), "kept", len(kept), "by rule", by_rule, "dropped", len(ids - kept),
          "arcs", len(covered(kept)))
    print("families", dict(sorted(Counter(
        re.match(r"protocol-p5f-(op-next-action|e2e|evaluate-gate|agr|evaluate|decide)-", cid)[1] for cid in kept).items())))
    print("added for arcs", extra_arcs)
    print("added for mutants", extra_mutants)


if __name__ == "__main__":
    main(*map(pathlib.Path, sys.argv[1:]))
