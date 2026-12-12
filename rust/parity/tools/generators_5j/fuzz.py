#!/usr/bin/env python3
"""Bounded differential fuzz of the slice 5j functions: Python in process (through the same parity
wrappers as the cases), Rust through the shim. The families draw plausible and mistyped values:
`cfg` (the two config transforms), `md` (render_registry_markdown), `reg` (generate_registry),
`map` (generate_mapping), `decl` (generate_artifacts_declarations and _implementation_stage_default
without a repository) and `backlog` (_classify_declared_backlog and generate_artifacts_declarations
over a small working tree with random config files, declarations and declared paths). Inputs the
register pins (a non-`str` hashable path, a float in a file) are not drawn. Needs the debug shim
(`cargo build`, or PARITY_RUST_TARGET); reads the frozen `scripts/` (the parity oracle). Prints the
mismatch count and the outcome kinds; N is at most 20,000; wrap the run in `timeout` and the D-013 cap.
Usage: [FUZZ_MISTYPE=0.1] fuzz.py FAMILY N SEED   (FAMILY: cfg md reg map decl backlog)"""
import copy, json, os, pathlib, random, re, shutil, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor
REPO = pathlib.Path(__file__).resolve().parents[4]
sys.path.append(str(REPO / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
sys.path[:0] = [str(frozen_scripts()), str(REPO / "rust/parity/adapters")]
sys.dont_write_bytecode = True
import workflow_state as ws
import parity_wrappers as w
SHIM = str(pathlib.Path(os.environ.get("PARITY_RUST_TARGET", str(REPO / "rust/target/debug"))) / "workflow-core-parity-shim")
fam, N, seed = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
assert N <= 20000
rnd = random.Random(seed)

VERSIONS = ["1", "2.1", "2.2", "3", "2.10", "", "2.1 ", "x"]
STRS = ["", "a", "b", "A", "CP1", "CP2", "docs/plan.md", "docs/ROADMAP.md", "it's", 'say "hi"', "é", "\U0001F600", "a b", "x\ny", "0", "1"]
PATHS = ["docs/plan.md", "docs/registry.json", "docs/mapping.json", "docs/ROADMAP.md", "README.md", "CLAUDE.md", "docs/TECHNICAL_DECISIONS.md",
         "docs/ai-workflow/WORKFLOW_V2_PLAN.md", "docs/ai-workflow/registry/wi-artifacts.json", "build.gradle.kts", "gradlew", "docs/UX_FLOWS.md",
         "scripts/x.py", ".claude/commands/c.md", "app/Main.kt", "docs/ai-workflow/X.md", ".workflow-manager/installation.json", ".github/ci.yml", "", "a/b", "z", "é"]
IDS = ["wi", "a", "wi-1", "A", "", "wi\n", "a" * 64, "a" * 65, "x y", "é", "0"]


def scalar():
    return rnd.choice([None, True, False, 0, 1, -1, 10 ** 20, rnd.choice(STRS), rnd.choice(STRS), rnd.choice(VERSIONS)])


def value(depth=0):
    r = rnd.random()
    if depth >= 2 or r < 0.6:
        return scalar()
    if r < 0.8:
        return [value(depth + 1) for _ in range(rnd.randrange(0, 4))]
    return {rnd.choice(STRS): value(depth + 1) for _ in range(rnd.randrange(0, 3))}


SCALE = float(os.environ.get("FUZZ_MISTYPE", "1"))  # 1: the usual rate of mistyped values; 0.1: mostly well-formed inputs


def maybe(plain, mistyped, p=0.12):
    return mistyped() if rnd.random() < p * SCALE else plain()


def config():
    c = {}
    keys = ["supported_versions", "default_workflow_version", "schema_version", "extra"]
    rnd.shuffle(keys)
    for k in keys:
        if rnd.random() < 0.8:
            if k == "supported_versions":
                c[k] = maybe(lambda: [rnd.choice(VERSIONS) for _ in range(rnd.randrange(0, 4))], value)
            elif k == "default_workflow_version":
                c[k] = maybe(lambda: rnd.choice(VERSIONS), value)
            else:
                c[k] = value()
    return maybe(lambda: c, value, 0.05)


def target():
    return maybe(lambda: rnd.choice(["2.1", "2.2", "2.1", "2.2", "1", "3"]), value, 0.15)


def checkpoint(ids):
    e = {}
    for k in ["id", "name", "depends_on", "complexity", "session_target"]:
        if rnd.random() < 0.93:
            if k == "id":
                e[k] = maybe(lambda: rnd.choice(ids), value, 0.05)
            elif k == "depends_on":
                e[k] = maybe(lambda: [rnd.choice(ids) for _ in range(rnd.randrange(0, 3))], value, 0.15)
            else:
                e[k] = maybe(lambda: rnd.choice(STRS), value, 0.12)
    return maybe(lambda: e, value, 0.04)


def checkpoints(ids):
    return maybe(lambda: [checkpoint(ids) for _ in range(rnd.randrange(0, 5))], value, 0.06)


def make():
    ids = ["A", "B", "C", "D"]
    if fam == "cfg":
        fn = rnd.choice(["build_activated_config", "build_rolled_back_config"])
        args = [config()] + ([] if rnd.random() < 0.2 else [target()])
        if rnd.random() < 0.3 and isinstance(args[0], dict):
            args[0]["default_workflow_version"] = args[-1] if len(args) > 1 else "2.1"
        return fn, args, {}
    if fam == "md":
        return "render_registry_markdown", [maybe(lambda: {"checkpoints": checkpoints(ids)}, value, 0.04)], {}
    if fam == "reg":
        return "generate_registry", [maybe(lambda: rnd.choice(IDS), value, 0.08), value(), checkpoints(ids)], {}
    if fam == "map":
        reqs = maybe(lambda: {rnd.choice(["R1", "R2", "R3"]): maybe(lambda: {"checkpoint_ids": maybe(lambda: [rnd.choice(ids + ["Z"]) for _ in range(rnd.randrange(0, 4))], value, 0.1)}, value, 0.1)
                              for _ in range(rnd.randrange(0, 4))}, value, 0.06)
        reg = maybe(lambda: {"checkpoints": [{"id": i} for i in rnd.sample(ids, rnd.randrange(0, 5))]}, value, 0.06)
        return "generate_mapping", [maybe(lambda: rnd.choice(IDS), value, 0.08), reqs], {"registry": reg}
    if fam == "decl":
        def path():
            return maybe(lambda: rnd.choice(PATHS), lambda: rnd.choice([[], {}, ["a"], {"a": 1}]), 0.06)
        kind = maybe(lambda: rnd.choice(["process", "product"]), lambda: rnd.choice(["x", "", "Process", None, 5, True, [], {}, ["process"]]), 0.12)
        if rnd.random() < 0.8:
            return "generate_artifacts_declarations", [maybe(lambda: rnd.choice(IDS), value, 0.05), path(), path(), path()], {"work_item_type": kind}
        return "_implementation_stage_default", [kind, path() if rnd.random() < 0.9 else rnd.choice(PATHS), path(), path(), path()], {}
    raise SystemExit("unknown family")


# ---- the working tree of the `backlog` family: a fixed set of entries; the config file is rewritten per input
TREE = pathlib.Path(tempfile.mkdtemp(prefix="fuzz5j-", dir=os.environ.get("TMPDIR")))
BACKLOG_PATHS = ["docs/backlog.yaml", "docs/ROADMAP.md", "docs/PLAN.md", "b.yaml", "r.md", "a/b/c.yaml", "docs/items/x.md", "docs/items/b.yaml", "docs/items/",
                 ".git/x", ".GIT/x", ".ai-review/y", "docs/link.yaml", "docs/real.yaml", "docs/dir/file.yaml", "docs/Backlog.yaml", "nodir/x", "docs/a file", "/abs", "a//b", "a/../b",
                 "./a", "a\tb", "a\\b", "", "docs", "docs/dir", "docs/real.yaml/x", "é.yaml", "locked/x"]
if fam == "backlog":
    (TREE / "docs/dir").mkdir(parents=True)
    (TREE / "docs/ai-workflow").mkdir(parents=True)
    (TREE / "docs/real.yaml").write_text("x")
    (TREE / "docs/Backlog.yaml").write_text("x")
    (TREE / "docs/dir/file.yaml").write_text("x")
    (TREE / "docs/link.yaml").symlink_to("real.yaml")
    (TREE / "docs/ROADMAP.md").write_text("r")
    (TREE / "docs/items").mkdir()
    (TREE / "docs/items/x.md").write_text("i")
    os.chdir(TREE)
CFG = TREE / "docs/ai-workflow/WORKFLOW_CONFIG.json"


def backlog_decl():
    keys = ["file", "roadmap", "generator", "extra"]
    b = {}
    for k in keys:
        if rnd.random() < (0.9 if k == "file" else 0.5 if k != "extra" else 0.05):
            if k == "generator":
                b[k] = maybe(lambda: [rnd.choice(["python3", "g.py", ""]) for _ in range(rnd.randrange(0, 3))], value, 0.2)
            elif k == "extra":
                b[k] = value()
            else:
                b[k] = maybe(lambda: rnd.choice(BACKLOG_PATHS), scalar, 0.08)
    return maybe(lambda: b, value, 0.05)


def config_text():
    r = rnd.random()
    if r < 0.05:
        return rnd.choice(["", "{", "[]", "null", '{"backlog": ', '﻿{"backlog": {"file": "x"}}', "{'backlog': 1}"])
    c = {"schema_version": 1, "default_workflow_version": "2.2", "supported_versions": ["1", "2.1", "2.2"]}
    if rnd.random() < 0.9:
        c["backlog"] = backlog_decl()
    if rnd.random() < 0.1:
        c["other"] = value()
    text = json.dumps(c)
    if rnd.random() < 0.05:
        text = text.replace('"backlog"', '"backlog": 5, "backlog"')
    return text


def declarations():
    def half(impl):
        h = {}
        for k in (["protected_paths", "protected_prefixes", "excluded_paths", "excluded_prefixes"] if impl else ["protected_paths", "excluded_paths", "excluded_prefixes"]):
            if rnd.random() < 0.85:
                if k == "protected_paths":
                    h[k] = maybe(lambda: rnd.choice([[], {}, [rnd.choice(BACKLOG_PATHS)], {rnd.choice(BACKLOG_PATHS): "x"}, [rnd.choice(BACKLOG_PATHS), rnd.choice(BACKLOG_PATHS)]]), value, 0.1)
                elif k == "protected_prefixes":
                    h[k] = maybe(lambda: rnd.choice([[], {}, ["docs/"], {"docs/items/a/": "x"}, ["docs/items/", "docs/items/s/", "docs/items/s/"], [""], ["zzz/", 1]]), value, 0.1)
                else:
                    h[k] = maybe(lambda: rnd.choice([{}, {"docs/backlog.yaml": "kept"}, {"a": "b"}]), value, 0.05)
        return maybe(lambda: h, value, 0.05)
    return maybe(lambda: {"plan_stage": half(False), "implementation_stage": half(True)}, value, 0.04)


def make_backlog():
    text = config_text()
    block = rnd.random() < 0.05
    if rnd.random() < 0.6:
        return text, "_classify_declared_backlog", [declarations(), "."], {"block_import": True} if block else {}
    return text, "generate_artifacts_declarations", ["wi", rnd.choice(["docs/plan.md", "docs/backlog.yaml", "docs/ROADMAP.md"]), "r.json", rnd.choice(["m.json", "docs/items/a.md"])], \
        {"work_item_type": rnd.choice(["process", "product"]), "repo_root": ".", **({"block_import": True} if block else {})}


def py_frame(fn, args, kwargs):
    f = getattr(w, "ps8_" + fn) if fn in ("_classify_declared_backlog", "generate_artifacts_declarations") else getattr(ws, fn)
    kwargs = dict(kwargs)
    if fn not in ("_classify_declared_backlog", "generate_artifacts_declarations"):
        kwargs.pop("block_import", None)
    try:
        r = f(*copy.deepcopy(args), **kwargs)
        if isinstance(r, str):
            return b"#str\n" + r.encode("utf-8")
        return b"#json\n" + json.dumps(r, sort_keys=True, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    except Exception as e:
        return b"#exception\n" + ("%s: %s" % (type(e).__name__, e)).encode("utf-8", "replace")


def rs_frame(fn, args, kwargs, cwd=None):
    req = json.dumps({"op": "pure_state." + fn, "args": args, "kwargs": kwargs}, ensure_ascii=False).encode("utf-8", "surrogatepass")
    p = subprocess.run([SHIM], input=req, capture_output=True, cwd=cwd)
    return p.stdout if p.returncode == 0 else b"#shim-exit-%d %s" % (p.returncode, p.stderr[:200])


bad = 0
kinds = {}


UNORDERABLE = re.compile(rb"#exception\nTypeError: '<' not supported between instances of '(\w+)' and '(\w+)'$")


def str_unorderable(frame):
    m = UNORDERABLE.match(frame)
    return m is not None and b"str" in m.groups()


def report(item, a, b):
    global bad
    kinds[a.split(b"\n", 1)[0].decode()] = kinds.get(a.split(b"\n", 1)[0].decode(), 0) + 1
    # a `sorted()` of a set that mixes `str` with another type raises a TypeError whose operand order
    # follows the str hash seed (DIV-HASH-SEED-ORDER): only the error class is compared, and only
    # when one operand of both is a `str` (a set without a `str` follows the slot order exactly)
    if str_unorderable(a) and str_unorderable(b):
        kinds["unorderable"] = kinds.get("unorderable", 0) + 1
    elif a != b:
        bad += 1
        if bad <= 8:
            print("MISMATCH", item[0], json.dumps(item[1], ensure_ascii=True)[:600], item[2])
            print("  py:", a[:300])
            print("  rs:", b[:300])


if fam == "backlog":
    for _ in range(N):
        text, fn, args, kwargs = make_backlog()
        CFG.write_text(text, encoding="utf-8")
        item = (fn, args, kwargs, text)
        report((fn, args, {**kwargs, "config": text[:300]}), py_frame(fn, args, kwargs), rs_frame(fn, args, kwargs, cwd=TREE))
    shutil.rmtree(TREE)
else:
    work = []
    while len(work) < N:
        fn, args, kwargs = make()
        work.append((fn, args, kwargs))

    def one(item):
        fn, args, kwargs = item
        return item, py_frame(fn, args, kwargs), rs_frame(fn, args, kwargs)

    with ThreadPoolExecutor(8) as pool:
        for item, a, b in pool.map(one, work):
            report(item, a, b)
    shutil.rmtree(TREE, ignore_errors=True)
print("family", fam, "n", N, "seed", seed, "mismatches", bad, "kinds", kinds)
