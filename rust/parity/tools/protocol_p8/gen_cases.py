#!/usr/bin/env python3
"""Write the `protocol-p8-*` CLI cases of slice P8 (`case.json` and, where a case reads a tree, its
`input/`) into OUTDIR: the full set before the trim. Deterministic. `finalize.py OUTDIR` then adds
the per-case normalizer locations and marks the cases whose operation is not ported yet;
`parity.py record OUTDIR` writes `expected/`.

Three families:
- `protocol-p8-<name>`: the argument grammar (every row of PHASE0's argv table, the major values,
  abbreviations and ambiguity, repeats, `--`, the repository roots, the operation hint, the
  unported operations' parse, the working directory gone, the arguments that are not UTF-8, and the
  value-level near misses of value_level.py);
- `protocol-p8-e2e-verify-<p3 case>`: every `protocol-p3-op-verify-*` function case of CASESDIR run
  as `--repo-root ROOT verify` (same tree, repository fixture and chmod map);
- `protocol-p8-e2e-resolve-<p4 case>`: every `protocol-p4-op-resolve-artifact-*` case with `str`
  arguments run as `--repo-root=ROOT resolve-artifact --work-item=ID --kind=KIND`.

Usage: gen_cases.py WT CASESDIR OUTDIR
"""
import json
import pathlib
import shutil
import sys

import value_level

WT = pathlib.Path(sys.argv[1]).resolve()
sys.path.append(str(WT / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
CASES = pathlib.Path(sys.argv[2]).resolve()
OUT = pathlib.Path(sys.argv[3])
sys.path[:0] = [str(frozen_scripts())]
sys.dont_write_bytecode = True
import workflow_state as ws  # noqa: E402
import workflow_test_harness as h  # noqa: E402

PY = ["{PYTHON}", "{WF}/scripts/workflow_protocol.py"]
RS = ["{RUST_TARGET}/workflow-core-protocol-cli"]
STATE = ws.DEFAULT_STATE_PATH.as_posix()
GOOD = json.dumps(h.base_state(wi=h.base_work_item(state_revision=1)), indent=2) + "\n"
TREE = {STATE: GOOD, "sub/" + STATE: GOOD, "f": "x\n", "sub/keep": ""}
PROBE = ["resolve-artifact", "--work-item", "wi", "--kind", "functional_checklist"]
assert PROBE == value_level.PROBE
GONE = 'mkdir gone && cd gone && rmdir ../gone && exec "$@"'
cases = []
seen = set()


def add(name, argv, tree=TREE, wrap=None, defect=None, copy=None, desc=None):
    cid = "protocol-p8-" + name
    assert cid not in seen, cid
    seen.add(cid)
    cases.append({"id": cid, "argv": argv, "tree": tree, "wrap": wrap, "defect": defect, "copy": copy,
                  "desc": desc or name})


# ------------------------------------------------------------------ PHASE0's argv table
add("t-empty", [])
add("t-bogus", ["bogus"])
add("t-major-x", ["--protocol-major", "x", "describe"])
add("t-major-after-operation", ["describe", "--protocol-major", "2"])
add("t-abbrev-protocol", ["--protocol", "1", "describe"])
add("t-abbrev-work", ["next-action", "--work", "a"])
add("t-abbrev-expect", ["next-action", "--expect", "x"])
add("t-major-arabic-indic-one", ["--protocol-major", "١", "describe"])
add("t-major-underscore-1-0", ["--protocol-major", "1_0", "describe"])
add("t-h", ["-h"])
add("t-help-describe", ["--help", "describe"])
add("t-describe-extra", ["describe", "extra"])
add("t-describe-dashdash-x", ["describe", "--", "x"])
add("t-dashdash-describe", ["--", "describe"])
add("t-next-action-work-item-no-value", ["next-action", "--work-item"])
add("t-repeat-work-item", ["next-action", "--work-item", "a", "--work-item", "b"])
add("t-resolve-artifact-no-options", ["resolve-artifact"])
add("t-repo-root-nonexistent", ["--repo-root", "/nonexistent", "describe"])
add("t-reconcile-decision-nonexistent", ["reconcile", "--decision", "/nonexistent"])
# the same rows, observable past the parse for the operations not ported yet (a missing root)
add("t-abbrev-work-missing-root", ["--repo-root", "missing", "next-action", "--work", "a"])
add("t-abbrev-expect-missing-root", ["--repo-root", "missing", "next-action", "--expect", "x"])
add("t-repeat-work-item-missing-root", ["--repo-root", "missing", "next-action", "--work-item", "a", "--work-item", "b"])
add("t-reconcile-decision-missing-root", ["--repo-root", "missing", "reconcile", "--decision", "/nonexistent"])

# ------------------------------------------------------------------ describe, end to end
add("describe", ["describe"])
add("describe-major-1", ["--protocol-major", "1", "describe"])
add("describe-repo-root-slash", ["--repo-root", "/", "describe"])
add("describe-no-tree", ["describe"], tree=None)

# ------------------------------------------------------------------ --protocol-major values
MAJORS = [
    ("1", "1"), ("01", "01"), ("001", "001"), ("plus-1", "+1"), ("space-1", " 1"), ("1-space", "1 "),
    ("tab-1-newline", "\t1\n"), ("nbsp-1-nbsp", " 1 "), ("em-space-1", " 1"),
    ("ideographic-space-1", "　1"), ("ext-arabic-indic-1", "۱"), ("devanagari-1", "१"),
    ("fullwidth-1", "１"), ("math-bold-1", "\U0001d7cf"), ("superscript-1", "¹"),
    ("circled-1", "①"), ("roman-1", "Ⅰ"), ("1-0-underscore", "1_0"), ("1-underscore", "1_"),
    ("underscore-1", "_1"), ("1-double-underscore-0", "1__0"), ("0-underscore-1", "0_1"), ("0", "0"),
    ("minus-0", "-0"), ("plus-0", "+0"), ("minus-1", "-1"), ("2", "2"), ("10", "10"), ("11", "11"),
    ("big", "99999999999999999999999"), ("digits-4300", "1" + "0" * 4299), ("digits-4301", "1" + "0" * 4300),
    ("zeros-4300-then-1", "0" * 4300 + "1"), ("1-dot-0", "1.0"), ("1e0", "1e0"), ("hex", "0x1"),
    ("binary", "0b1"), ("word", "one"), ("empty", ""), ("space", " "), ("dash", "-"), ("comma", "1,"),
    ("capital-i", "I"), ("minus-space-1", "- 1"), ("arabic-indic-1-0", "١٠"),
    ("mixed-digits-1-arabic-0", "1٠"), ("arabic-indic-2", "٢"), ("minus-arabic-indic-1", "-١"),
]
for tag, value in MAJORS:
    add("major-" + tag, ["--protocol-major", value, *PROBE])
add("major-equals-1", ["--protocol-major=1", *PROBE])
add("major-equals-2", ["--protocol-major=2", *PROBE])
add("major-equals-empty", ["--protocol-major=", *PROBE])
add("major-equals-minus-1", ["--protocol-major=-1", *PROBE])
add("major-equals-space-1", ["--protocol-major= 1", *PROBE])
add("major-no-value-end", ["--protocol-major"])
add("major-no-value-option-next", ["--protocol-major", "--repo-root", ".", *PROBE])
add("major-dash-x", ["--protocol-major", "-x", *PROBE])
add("major-double-dash-1", ["--protocol-major", "--1", *PROBE])
add("major-after-operation-1", [*PROBE, "--protocol-major", "1"])
add("major-after-operation-x", [*PROBE, "--protocol-major", "x"])
add("major-after-operation-no-value", [*PROBE, "--protocol-major"])
add("major-repeat-2-then-1", ["--protocol-major", "2", "--protocol-major", "1", *PROBE])
add("major-repeat-1-then-2", ["--protocol-major", "1", "--protocol-major", "2", *PROBE])
add("major-repeat-x-then-1", ["--protocol-major", "x", "--protocol-major", "1", *PROBE])
add("major-before-and-after-operation", ["--protocol-major", "1", *PROBE, "--protocol-major", "2"])
add("major-2-missing-root", ["--repo-root", "missing", "--protocol-major", "2", "describe"])
add("major-2-bogus-operation", ["--protocol-major", "2", "bogus"])
add("major-2-no-operation", ["--protocol-major", "2"])
add("major-2-unknown-option", ["--protocol-major", "2", "describe", "--bogus"])
add("major-x-no-operation", ["--protocol-major", "x"])

# ------------------------------------------------------------------ option spellings
for tag, opt in (("protocol", "--protocol"), ("protocol-m", "--protocol-m"), ("p", "--p"), ("pro", "--pro"),
                 ("protocol-major-x", "--protocol-major-x"), ("protocol-underscore", "--protocol_major"),
                 ("protocol-upper", "--PROTOCOL-MAJOR"), ("protocol-capital", "--Protocol-major"),
                 ("single-dash-p", "-p"), ("triple-dash", "---protocol-major")):
    add("spell-%s-2" % tag, [opt, "2", *PROBE])
    add("spell-%s-1" % tag, [opt, "1", *PROBE])
for tag, opt in (("repo", "--repo"), ("repo-r", "--repo-r"), ("r", "--r"), ("re", "--re"),
                 ("repo-root-x", "--repo-root-x"), ("repo-underscore", "--repo_root"), ("repo-upper", "--REPO-ROOT"),
                 ("single-dash-r", "-r")):
    add("spell-%s-missing" % tag, [opt, "missing", *PROBE])
add("spell-r-equals-missing", ["--r=missing", *PROBE])
add("spell-p-equals-2", ["--p=2", *PROBE])
add("ambiguous-equals-x", ["--=x", *PROBE])
add("ambiguous-equals-empty", ["--=", *PROBE])
add("ambiguous-equals-x-after-operation", [*PROBE, "--=x"])
add("ambiguous-equals-x-next-action", ["next-action", "--=x"])
add("ambiguous-equals-x-record", ["record-external-result", "--=x"])
add("ambiguous-equals-x-reconcile", ["reconcile", "--=x"])
add("ambiguous-equals-x-describe", ["describe", "--=x"])
add("dash-x-before-operation", ["-x", "describe"])
add("dash-x-after-operation", ["describe", "-x"])
add("unknown-long-before-operation", ["--bogus", "describe"])
add("unknown-long-after-operation", ["describe", "--bogus"])
add("unknown-long-equals", ["--bogus=1", "describe"])
add("help-after-operation", ["describe", "--help"])
add("h-after-operation", ["describe", "-h"])
add("h-then-operation", ["-h", "describe"])
add("h-x", ["-hx", "describe"])
add("negative-number-operand", ["-1"])
add("negative-number-after-operation", ["describe", "-1"])

# ------------------------------------------------------------------ subparser options
R = ["resolve-artifact"]
add("sub-w-k", [*R, "--w", "wi", "--k", "functional_checklist"])
add("sub-work-kin", [*R, "--work", "wi", "--kin", "functional_checklist"])
add("sub-equals", [*R, "--work-item=wi", "--kind=functional_checklist"])
add("sub-abbrev-equals", [*R, "--w=wi", "--k=functional_checklist"])
add("sub-kind-first", [*R, "--kind", "functional_checklist", "--work-item", "wi"])
add("sub-no-kind", [*R, "--work-item", "wi"])
add("sub-no-work-item", [*R, "--kind", "functional_checklist"])
add("sub-kind-no-value", [*R, "--work-item", "wi", "--kind"])
add("sub-kind-option-next", [*R, "--kind", "--work-item", "wi"])
add("sub-work-item-empty", [*R, "--work-item", "", "--kind", "functional_checklist"])
add("sub-work-item-equals-empty", [*R, "--work-item=", "--kind", "functional_checklist"])
add("sub-work-item-dash-value", [*R, "--work-item", "-x", "--kind", "functional_checklist"])
add("sub-work-item-equals-dash-value", [*R, "--work-item=-x", "--kind", "functional_checklist"])
add("sub-work-item-negative-number", [*R, "--work-item", "-1", "--kind", "functional_checklist"])
add("sub-work-item-space", [*R, "--work-item", "w i", "--kind", "functional_checklist"])
add("sub-work-item-space-dash", [*R, "--work-item", "-w i", "--kind", "functional_checklist"])
add("sub-kind-repeat-last-wins", [*R, "--kind", "bogus", "--kind", "functional_checklist", "--work-item", "wi"])
add("sub-kind-repeat-last-bad", [*R, "--kind", "functional_checklist", "--kind", "bogus", "--work-item", "wi"])
add("sub-work-item-repeat-last-wins", [*R, "--work-item", "a", "--work-item", "wi", "--kind", "functional_checklist"])
add("sub-work-item-repeat-last-unknown", [*R, "--work-item", "wi", "--work-item", "a", "--kind", "functional_checklist"])
add("sub-unknown-option", [*R, "--work-item", "wi", "--kind", "functional_checklist", "--bogus"])
add("sub-extra-positional", [*R, "--work-item", "wi", "--kind", "functional_checklist", "extra"])
add("sub-global-option-after", [*R, "--work-item", "wi", "--kind", "functional_checklist", "--repo-root", "."])
add("sub-major-option-after-1", [*R, "--work-item", "wi", "--kind", "functional_checklist", "--protocol-major", "1"])
add("sub-kind-upper", [*R, "--work-item", "wi", "--kind", "FUNCTIONAL_CHECKLIST"])
add("sub-kind-space", [*R, "--work-item", "wi", "--kind", "functional_checklist "])
add("sub-kind-dash", [*R, "--work-item", "wi", "--kind", "functional-checklist"])
add("sub-kind-empty", [*R, "--work-item", "wi", "--kind", ""])
add("sub-kind-unicode", [*R, "--work-item", "wi", "--kind", "plan_documént"])
add("sub-work-item-upper", [*R, "--work-item", "WI", "--kind", "functional_checklist"])
add("sub-work-item-unicode", [*R, "--work-item", "wé", "--kind", "functional_checklist"])
add("sub-work-item-slash", [*R, "--work-item", "a/b", "--kind", "review_feedback"])
add("sub-work-item-dotdot", [*R, "--work-item", "..", "--kind", "review_feedback"])
add("sub-work-item-is-operation", [*R, "--work-item", "verify", "--kind", "functional_checklist"])
for kind in ("functional_checklist", "functional_review", "plan_document", "plan_review_inputs", "review_bundle",
             "review_feedback"):
    add("kind-" + kind.replace("_", "-"), [*R, "--work-item", "wi", "--kind", kind])
N = ["next-action"]
add("next-action-extra-missing-root", ["--repo-root", "missing", *N, "extra"])
add("next-action-expect-no-value", [*N, "--expect-state-identity"])
add("next-action-e-missing-root", ["--repo-root", "missing", *N, "--e", "x"])
add("next-action-unknown-missing-root", ["--repo-root", "missing", *N, "--kind", "x"])
add("next-action-p-2", [*N, "--e", "x", "--p", "2"])
add("next-action-ok", N)
C = ["reconcile"]
add("reconcile-no-decision", C)
add("reconcile-decision-no-value", [*C, "--decision"])
add("reconcile-work-item-only", [*C, "--work-item", "a"])
add("reconcile-d-missing-root", ["--repo-root", "missing", *C, "--d", "x"])
add("reconcile-de-equals-missing-root", ["--repo-root", "missing", *C, "--de=x", "--w", "a"])
add("reconcile-extra-missing-root", ["--repo-root", "missing", *C, "--decision", "x", "extra"])
add("reconcile-ok", [*C, "--decision", "d.json"])
E = ["record-external-result"]
add("record-no-options", E)
add("record-work-item-only", [*E, "--work-item", "a"])
add("record-kind-only", [*E, "--kind", "b"])
add("record-input-only", [*E, "--input", "c"])
add("record-no-input", [*E, "--work-item", "a", "--kind", "b"])
add("record-run-ref-no-value", [*E, "--work-item", "a", "--kind", "b", "--input", "c", "--run-ref"])
add("record-abbrev-missing-root", ["--repo-root", "missing", *E, "--w", "a", "--k", "b", "--i", "c", "--run", "r"])
add("record-r-is-run-ref", ["--repo-root", "missing", *E, "--work-item", "a", "--kind", "b", "--input", "c", "--r", "x"])
add("record-r-major-2", [*E, "--work-item", "a", "--kind", "b", "--input", "c", "--p", "2"])
add("record-ok", [*E, "--work-item", "wi", "--kind", "functional_evidence", "--input", "in.json"])

# ------------------------------------------------------------------ `--` and `-`
add("dashdash-dashdash-describe", ["--", "--", "describe"])
add("describe-dashdash", ["describe", "--"])
add("describe-dashdash-dashdash", ["describe", "--", "--"])
add("repo-root-dashdash", ["--repo-root", "--", "describe"])
add("repo-root-equals-dashdash", ["--repo-root=--", "describe"])
add("dashdash-repo-root", ["--", "--repo-root", ".", "describe"])
add("dashdash-major-2", ["--", "--protocol-major", "2", "describe"])
add("major-2-dashdash", ["--protocol-major", "2", "--", "describe"])
add("sub-dashdash-options", [*R, "--", "--work-item", "wi", "--kind", "functional_checklist"])
add("sub-work-item-dashdash", [*R, "--work-item", "--", "--kind", "functional_checklist"])
add("sub-options-dashdash", [*R, "--work-item", "wi", "--kind", "functional_checklist", "--"])
add("single-dash-operation", ["-"])
add("describe-single-dash", ["describe", "-"])
add("dashdash-only", ["--"])

# ------------------------------------------------------------------ operation names
for tag, op in (("capital", "Describe"), ("upper", "DESCRIBE"), ("trailing-space", "describe "),
                ("leading-space", " describe"), ("tab", "describe\t"), ("newline", "verify\n"),
                ("underscore", "resolve_artifact"), ("next-underscore", "next_action"), ("prefix", "descr"),
                ("empty", ""), ("unicode", "dé"), ("longer", "describes"), ("dash-prefix", "-describe")):
    add("op-" + tag, [op])
add("op-twice", ["describe", "describe"])
add("op-then-other", ["describe", "verify"])

# ------------------------------------------------------------------ the operation hint
add("hint-repo-root-value-no-operation", ["--repo-root", "describe"])
add("hint-repo-root-equals-no-operation", ["--repo-root=describe"])
add("hint-major-value", ["--protocol-major", "verify", "describe"])
add("hint-major-value-no-operation", ["--protocol-major", "verify"])
add("hint-kind-value", [*R, "--kind", "verify"])
add("hint-repo-root-value-other-operation", ["--repo-root", "next-action", "describe"])
add("hint-repo-root-value-major-2", ["--repo-root", "reconcile", "--protocol-major", "2"])
add("hint-bogus-then-repo-root-value", ["x", "--repo-root", "describe"])
add("hint-trailing-space-no-match", ["--repo-root", "describe ", "x"])
add("hint-later-token", ["bogus", "--repo-root", "x", "record-external-result"])
add("hint-after-dashdash", ["--", "bogus", "verify"])

# ------------------------------------------------------------------ repository roots
ROOTS = [
    ("dot", "."), ("dot-slash", "./"), ("dot-double-slash", ".//"), ("sub", "sub"), ("sub-slash", "sub/"),
    ("sub-double-slash", "sub//"), ("dot-sub", "./sub"), ("sub-dot", "sub/."), ("sub-dotdot", "sub/.."),
    ("missing-dotdot-sub", "missing/../sub"), ("file", "f"), ("file-slash", "f/"), ("file-double-slash", "f//"),
    ("file-dotdot", "f/.."), ("missing", "missing"), ("missing-slash", "missing/"), ("abs-missing", "/nonexistent/"),
    ("abs-missing-double", "/nonexistent//x/"), ("empty", ""), ("double-slash", "//"), ("slash", "/"),
    ("triple-slash", "///"), ("link-dir", "link-dir"), ("link-dir-slash", "link-dir/"), ("link-file", "link-file"),
    ("dangling", "dangling"), ("loop", "loop"), ("loop-slash", "loop/"), ("tilde", "~"), ("space", " "),
    ("sub-space", "sub "), ("unicode-dir", "dé"), ("long-name", "x" * 300), ("dotdot-dotdot", "../.."),
    ("abs-dev-null", "/dev/null"), ("abs-proc", "/proc/self/cwd/sub"),
]
ROOT_TREE = dict(TREE, **{"link-dir": ("symlink", "sub"), "link-file": ("symlink", "f"),
                          "dangling": ("symlink", "nowhere"), "loop": ("symlink", "loop"),
                          "dé/" + STATE: GOOD})
for tag, root in ROOTS:
    add("root-%s-verify" % tag, ["--repo-root", root, "verify"], tree=ROOT_TREE)
    add("root-%s-probe" % tag, ["--repo-root", root, *PROBE], tree=ROOT_TREE)
add("root-equals-empty", ["--repo-root=", *PROBE], tree=ROOT_TREE)
add("root-repeat-last-wins", ["--repo-root", "missing", "--repo-root", "sub", *PROBE], tree=ROOT_TREE)
add("root-repeat-last-missing", ["--repo-root", "sub", "--repo-root", "missing", *PROBE], tree=ROOT_TREE)
add("root-unreadable-dir", ["--repo-root", "sub", "verify"], tree=ROOT_TREE)
ABS = 'exec "$@" --repo-root "$PWD/%s" %s'
for tag, rel in (("sub", "sub"), ("missing", "missing"), ("file", "f"), ("sub-slash", "sub/"), ("dot", ".")):
    add("root-pwd-%s-verify" % tag, ["verify"], tree=ROOT_TREE, wrap=ABS % (rel, "verify"))
    add("root-pwd-%s-probe" % tag, PROBE, tree=ROOT_TREE, wrap=ABS % (rel, " ".join(PROBE)))
CHMOD = {"root-unreadable-dir": {"sub": "0o000"}}

# ------------------------------------------------------------------ the working directory gone
for tag, argv in (("describe", ["describe"]), ("root-dot", ["--repo-root", ".", "describe"]),
                  ("root-relative", ["--repo-root", "sub", "describe"]), ("root-empty", ["--repo-root", "", "describe"]),
                  ("root-slash", ["--repo-root", "/", "describe"]), ("root-abs-missing", ["--repo-root", "/nonexistent", "describe"]),
                  ("bogus", ["bogus"]), ("major-2", ["--protocol-major", "2", "describe"]),
                  ("probe", PROBE), ("verify", ["verify"]), ("next-action", ["next-action"])):
    add("cwd-gone-" + tag, argv, tree=None, wrap=GONE)

# ------------------------------------------------------------------ arguments that are not UTF-8
add("nonutf8-operation-divergence", ["\udcff"], defect="DIV-NONUTF8-ARGV")
add("nonutf8-major-divergence", ["--protocol-major", "\udcff", "describe"], defect="DIV-NONUTF8-ARGV")
add("nonutf8-work-item-divergence", [*R, "--work-item", "w\udcff", "--kind", "functional_checklist"],
    tree=None, defect="DIV-NONUTF8-ARGV")


# ------------------------------------------------------------------ value-level near misses
for name, argv in value_level.ROWS:
    add(name, argv)


# ------------------------------------------------------------------ end to end, from P3 and P4
def tail(cid, prefix):
    return cid[len(prefix):]


for d in sorted(CASES.glob("protocol-p3-op-verify-*")):
    c = json.loads((d / "case.json").read_text())
    if c.get("defect") or c["kwargs"] or len(c["args"]) != 1 or not isinstance(c["args"][0], str):
        continue
    add("e2e-verify-" + tail(c["id"], "protocol-p3-op-verify-"), ["--repo-root", c["args"][0], "verify"],
        copy=d, desc="protocol-p3 case %s through the CLI" % c["id"])
for d in sorted(CASES.glob("protocol-p4-op-resolve-artifact-*")):
    c = json.loads((d / "case.json").read_text())
    if c.get("defect"):
        continue
    if c["kwargs"]:
        root, wi, kind = c["kwargs"].get("repo_root"), c["kwargs"].get("work_item"), c["kwargs"].get("kind")
    elif len(c["args"]) == 3:
        root, wi, kind = c["args"]
    else:
        continue
    if not all(isinstance(v, str) and "\0" not in v for v in (root, wi, kind)):
        continue
    add("e2e-resolve-" + tail(c["id"], "protocol-p4-op-resolve-artifact-"),
        ["--repo-root=" + root, "resolve-artifact", "--work-item=" + wi, "--kind=" + kind],
        copy=d, desc="protocol-p4 case %s through the CLI" % c["id"])


def _stored(rel):
    """`rel` with each component in its portable stored form (README.md, "Portable case paths")."""
    import os as _os
    import sys as _sys
    _sys.path.insert(0, _os.path.dirname(_os.path.dirname(_os.path.dirname(_os.path.abspath(__file__)))))
    import parity as _parity
    return "/".join(_os.fsdecode(_parity.encode_component(_os.fsencode(c))) for c in str(rel).split("/"))


def put(base, rel, content):
    p = base / _stored(rel)
    p.parent.mkdir(parents=True, exist_ok=True)
    if isinstance(content, tuple) and content[0] == "symlink":
        p.symlink_to(content[1])
    else:
        p.write_text(content, encoding="utf-8")


def write(out):
    for c in cases:
        d = out / c["id"]
        d.mkdir(parents=True, exist_ok=False)
        py, rs = PY + c["argv"], RS + c["argv"]
        if c["wrap"]:
            if c["wrap"] == GONE:
                py, rs = ["sh", "-c", GONE, "sh", *py], ["sh", "-c", GONE, "sh", *rs]
            else:
                py, rs = ["sh", "-c", c["wrap"], "sh", *PY], ["sh", "-c", c["wrap"], "sh", *RS]
        case = {"id": c["id"], "kind": "cli", "description": c["desc"], "argv": {"python": py, "rust": rs},
                "cwd_tree": False, "env": {}, "normalize": []}
        src = c["copy"]
        if src is not None:
            orig = json.loads((src / "case.json").read_text())
            if (src / "input").is_dir():
                shutil.copytree(src / "input", d / "input", symlinks=True)
                case["cwd_tree"] = True
            for key in ("repo", "chmod"):
                if orig.get(key):
                    case[key] = orig[key]
        elif c["tree"]:
            for rel, content in c["tree"].items():
                put(d / "input", rel, content)
            case["cwd_tree"] = True
        if c["id"][len("protocol-p8-"):] in CHMOD:
            case["chmod"] = CHMOD[c["id"][len("protocol-p8-"):]]
        if c["defect"]:
            case["defect"] = c["defect"]
        try:
            text = json.dumps(case, indent=2, ensure_ascii=False) + "\n"
            text.encode("utf-8")
        except UnicodeEncodeError:  # a lone surrogate (an argument that is not UTF-8)
            text = json.dumps(case, indent=2) + "\n"
        (d / "case.json").write_text(text, encoding="utf-8")


if __name__ == "__main__":
    write(OUT)
    fam = {}
    for c in cases:
        k = "e2e-verify" if "-e2e-verify-" in c["id"] else "e2e-resolve" if "-e2e-resolve-" in c["id"] else "grammar"
        fam[k] = fam.get(k, 0) + 1
    print(len(cases), fam)
