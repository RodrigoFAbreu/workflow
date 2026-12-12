#!/usr/bin/env python3
"""Bounded differential fuzz of the slice P4 functions: Python in process, Rust through the
parity shim ({PARITY_RUST_TARGET or rust/target/debug}/workflow-core-parity-shim, built first),
both under the harness's hermetic git environment, in directories under TMPDIR (absolute
`repo_root`s, so the two sides print the same paths). N is at most 20,000. Inputs that a
registered divergence describes (a float, NaN or Infinity in a JSON file: `DIV-FLOAT`) are
counted and skipped; the generators write no lone-surrogate escape and nothing deep.
Run it under the D-013 memory cap, wrapped in `timeout`.
Usage: fuzz.py FAMILY N SEED   (FAMILY: resolvers op)"""
import json, os, pathlib, random, shutil, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor
REPO = pathlib.Path(__file__).resolve().parents[4]
sys.path.append(str(REPO / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
sys.path[:0] = [str(frozen_scripts()), str(REPO / "rust/parity/adapters"), str(REPO / "rust/parity")]
sys.dont_write_bytecode = True
import workflow_protocol as p  # noqa: E402
import workflow_state as ws  # noqa: E402
import workflow_gate_policy as gp  # noqa: E402
import workflow_test_harness as th  # noqa: E402
import parity_wrappers as w  # noqa: E402
import parity as harness  # noqa: E402
SHIM = str(pathlib.Path(os.environ.get("PARITY_RUST_TARGET", str(REPO / "rust/target/debug"))) / "workflow-core-parity-shim")
fam, N, seed = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
assert N <= 20000
rnd = random.Random(seed)
BIG = 10 ** 30
STATE = ws.DEFAULT_STATE_PATH.as_posix()

TMP = pathlib.Path(tempfile.mkdtemp(prefix="fuzz-p4-"))
HOME = TMP / "home"
HOME.mkdir()
(HOME / "empty-gitconfig").write_bytes(b"")
ENV = {"PATH": os.environ.get("PATH", "/usr/bin:/bin"), "HOME": str(HOME), "LANG": "C.UTF-8", "LC_ALL": "C.UTF-8",
       "TZ": "UTC", "PYTHONHASHSEED": "0", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": str(HOME / "empty-gitconfig"),
       "GIT_AUTHOR_NAME": "Parity", "GIT_AUTHOR_EMAIL": "parity@example.invalid",
       "GIT_COMMITTER_NAME": "Parity", "GIT_COMMITTER_EMAIL": "parity@example.invalid",
       "GIT_AUTHOR_DATE": harness.FIXED_DATE, "GIT_COMMITTER_DATE": harness.FIXED_DATE,
       "GIT_TERMINAL_PROMPT": "0", "GIT_CEILING_DIRECTORIES": str(TMP)}
os.environ.clear()
os.environ.update(ENV)


def pyframe(fn, args, kwargs):
    gp.clear_caches()
    try:
        r = fn(*args, **kwargs)
        if isinstance(r, str):
            return b"#str\n" + r.encode()
        return b"#json\n" + json.dumps(r, sort_keys=True, ensure_ascii=False, separators=(",", ":")).encode()
    except Exception as e:
        return b"#exception\n" + ("%s: %s" % (type(e).__name__, e)).encode("utf-8", "replace")


def rsframe(op, args, kwargs, cwd):
    r = subprocess.run([SHIM], input=json.dumps({"op": op, "args": args, "kwargs": kwargs}).encode(),
                       capture_output=True, timeout=60, cwd=cwd, env=ENV)
    return r.stdout


WORDS = ["wi", "other", "CP1", "COMPLETE", "IMPLEMENTING", "MILESTONE_COMPLETE", "PLANNING", "REVISING_PLAN",
         "2.1", "1", "", " ", "é２", "it's", "\U0001F600", "a b", "A", "scoped", "legacy-flat", "plan_path", "phase"]
PHASES = ["PLANNING", "AMENDING_PLAN", "AWAITING_PLAN_APPROVAL", "AWAITING_EXTERNAL_PLAN_REVIEW", "SELF_REVIEWING_PLAN",
          "REVISING_PLAN", "AWAITING_LOCAL_PLAN_REVIEW", "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW", "IMPLEMENTING",
          "MILESTONE_COMPLETE", "AWAITING_USER_ACCEPTANCE", "AWAITING_FUNCTIONAL_REVIEW", "APPLYING_REVIEW_FEEDBACK"]
IDS = ["wi", "wi", "wi", "other", "a1", "9x_-", "wi\n", "é", "A", "", "a b", "w" * 64, "w" * 65, "../x", "a/b", "-a", "wi "]
KINDS = list(p.ARTIFACT_KINDS)
PATHS = ["docs/plan.md", "docs//plan.md", "./docs/plan.md", "docs/plan.md/", "/", "//", "///x", "//x", "/nonexistent-p4",
         "/dev/null", ".", "..", "../x", "a/../docs/plan.md", "", " ", " docs/plan.md ", "dõcs/plän.md", "x" * 300,
         "plans/plan.md", "link.md", "dangling.md", "loop.md", "dirlink", "sub/plan.md", "a\u0000b", "~", "docs/plan.md\n"]
NAMES = ["REVIEW_FEEDBACK.md", "FUNCTIONAL_REVIEW.md", "", "x/y", "/abs", "//abs", "///abs", "a//b", "./x", "..", "é.md",
         "a\u0000b", "x/", "."]


def jv(depth=0):
    k = rnd.randrange(12 if depth < 2 else 8)
    if k < 4:
        return rnd.choice(WORDS)
    if k == 4:
        return None
    if k == 5:
        return rnd.choice([True, False])
    if k == 6:
        return rnd.choice([0, 1, -1, 7, BIG, -BIG])
    if k == 7:
        return rnd.choice(PHASES)
    if k in (8, 9):
        return [jv(depth + 1) for _ in range(rnd.randrange(3))]
    return {rnd.choice(WORDS[:8] + ["a", "phase"]): jv(depth + 1) for _ in range(rnd.randrange(3))}


def text_of(v):
    t = json.dumps(v, ensure_ascii=rnd.random() < 0.5, indent=rnd.choice([None, 2]))
    r = rnd.random()
    if r < 0.05:
        i = rnd.randrange(len(t) + 1)
        t = t[:i] + rnd.choice(["{", "}", ",", "\"", "x", "é", "\n", "1"]) + t[i:]
    elif r < 0.08:
        t = t[:rnd.randrange(len(t) + 1)]
    return t


def is_float_text(t):
    if isinstance(t, (bytes, bytearray)):
        try:
            t = t.decode("utf-8")
        except UnicodeDecodeError:
            return False
    try:
        json.loads(t, parse_float=lambda s: (_ for _ in ()).throw(OverflowError()),
                   parse_constant=lambda s: (_ for _ in ()).throw(OverflowError()))
    except OverflowError:
        return True
    except Exception:
        return False
    return False


def write_tree(root, files):
    for rel, content in files.items():
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        if isinstance(content, tuple):
            os.symlink(content[1], path)
        elif isinstance(content, bytes):
            path.write_bytes(content)
        else:
            path.write_text(content, encoding="utf-8")


SEQ = [0]


def fresh_root():
    SEQ[0] += 1
    root = TMP / ("t%d" % SEQ[0])
    root.mkdir()
    return root


REPOROOT = None
FIX = {"commits": [{"id": "base", "message": "commit\n", "files": {"f-base": "base\n"}}]}


def ensure_repo():
    global REPOROOT
    if REPOROOT is None:
        REPOROOT = TMP / "repo"
        REPOROOT.mkdir()
        harness.build_repo("fuzz", harness.parse_repo("fuzz", FIX), REPOROOT, ENV)
    return REPOROOT


def gen_item(wid):
    item = th.base_work_item(state_revision=rnd.choice([1, 1, 2, 7]), work_item_id=wid,
                             phase=rnd.choice(PHASES))
    r = rnd.random()
    if r < 0.5:
        item["plan_path"] = rnd.choice(PATHS)
    elif r < 0.55:
        item["plan_path"] = rnd.choice([None, "", 0, 1, True, False, ["a"], {}])
    if rnd.random() < 0.25:
        item["feedback_layout"] = rnd.choice(["scoped", "scoped", "scoped", "legacy-flat", "bogus", None, 1, "", ["scoped"]])
    if rnd.random() < 0.3:
        item["checkpoints"] = {cp: {"status": rnd.choice(["COMPLETE", "IN_PROGRESS"])}
                               for cp in rnd.sample(["CP1", "CP2", "B1"], rnd.randrange(3))}
    return item


def gen_files(wids):
    files = {}
    k = rnd.randrange(14)
    st = th.base_state(**{wid: gen_item(wid) for wid in wids}) if rnd.random() < 0.9 else {"work_items": {}}
    if k == 0:
        files[STATE] = text_of(rnd.choice([st, [], None, "x", 7, {"work_items": jv()}, {"work_items": {"wi": jv()}}]))
    elif k == 1:
        files[STATE] = rnd.choice(["", "{", b"\xff{}", "﻿{}"])
    elif k == 2:
        files["real.json"] = text_of(st)
        files[STATE] = ("symlink", rnd.choice(["../../real.json", "nowhere"]))
    elif k == 3 and rnd.random() < 0.5:
        pass
    else:
        files[STATE] = text_of(st) if rnd.random() < 0.15 else json.dumps(st, indent=2) + "\n"
    for wid in wids:
        if not isinstance(wid, str) or "\x00" in wid or "/" in wid or wid in ("", ".", ".."):
            continue
        for rel in rnd.sample([".ai-review/%s/feedback/REVIEW_FEEDBACK.md", ".ai-review/%s/feedback/FUNCTIONAL_REVIEW.md",
                               ".ai-review/%s/current/keep", ".ai-review/%s/plan-inputs/keep", ".ai-review/%s/keep",
                               ".ai-review/%s"], rnd.randrange(3)):
            files[rel % wid] = ""
    for rel in rnd.sample([".ai-review/current/keep", ".ai-review/feedback/REVIEW_FEEDBACK.md",
                           ".ai-review/feedback/FUNCTIONAL_REVIEW.md", "docs/plan.md", "docs/ACTIVE_MILESTONE.md",
                           "plans/plan.md", "dõcs/plän.md", "sub/plan.md", " docs/plan.md "], rnd.randrange(4)):
        files[rel] = "x\n"
    if rnd.random() < 0.15:
        files["link.md"] = ("symlink", "docs/plan.md")
        files["dangling.md"] = ("symlink", "nowhere")
        files["loop.md"] = ("symlink", "loop.md")
        files["dirlink"] = ("symlink", "plans")
    if rnd.random() < 0.05:
        files["docs/plan.md"] = ("symlink", "../real-missing.md")
    return files


def clean(files):
    """Drop entries that cannot coexist (a file where a directory is needed)."""
    out = {}
    for rel, content in files.items():
        if any(other != rel and rel.startswith(other + "/") for other in files):
            continue
        out[rel] = content
    return out


def ident():
    return rnd.choice(IDS) if rnd.random() < 0.85 else jv()


def gen_resolvers():
    wid = ident()
    wids = [wid] if isinstance(wid, str) else ["wi"]
    files = clean(gen_files(wids))
    root = fresh_root()
    try:
        write_tree(root, files)
    except OSError:
        shutil.rmtree(root, ignore_errors=True)
        return None
    item = rnd.choice([gen_item("wi"), gen_item("wi"), {}, {"phase": jv()}, {"plan_path": jv()}, jv(), None, []])
    which = rnd.randrange(5)
    if which == 0:
        return (w.protocol_feedback_file, "protocol._feedback_file", [rnd.choice(NAMES), str(root), wid, item], {}, root)
    fns = [(w.protocol_review_bundle, "protocol._review_bundle"), (w.protocol_plan_review_inputs, "protocol._plan_review_inputs"),
           (w.protocol_plan_document, "protocol._plan_document"), (w.protocol_functional_checklist, "protocol._functional_checklist")]
    fn, op = fns[which - 1]
    return fn, op, [str(root), wid, item], {}, root


def gen_op():
    n = rnd.choice([1, 1, 1, 2, 3])
    wids = [rnd.choice(IDS[:7]) for _ in range(n)]
    files = clean(gen_files(wids))
    if rnd.random() < 0.15:
        root = ensure_repo()
        # a repository root: the live files go in as they are (the fixture's own file stays)
        sub = fresh_root()
        harness.build_repo("fuzz", harness.parse_repo("fuzz", FIX), sub, ENV)
        root = sub
    else:
        root = fresh_root()
    try:
        write_tree(root, files)
    except OSError:
        shutil.rmtree(root, ignore_errors=True)
        return None
    kind = rnd.choice(KINDS) if rnd.random() < 0.9 else rnd.choice(
        [None, 1, True, "", "bogus", "Review_Feedback", [], {}, "plan_document ", BIG])
    wid = rnd.choice(wids) if rnd.random() < 0.85 else ident()
    return w.protocol_op_resolve_artifact, "protocol.op_resolve_artifact", [str(root), wid, kind], {}, root


GEN = {"resolvers": gen_resolvers, "op": gen_op}[fam]
(TMP / "norepo").mkdir()
bad, kinds, skipped = [], {}, 0


def flush(batch):
    with ThreadPoolExecutor(4) as ex:
        got = list(ex.map(lambda b: rsframe(b[1], b[2], b[3], str(b[4] or TMP / "norepo")), batch))
    for (fn, op, args, kwargs, root, want), rs in zip(batch, got):
        head = want.split(b"\n", 1)
        key = head[0] + b" " + (head[1][:24].split(b":")[0] if len(head) > 1 else b"")
        kinds[key] = kinds.get(key, 0) + 1
        if rs != want:
            bad.append((op, args, kwargs, want[:400], rs[:400]))


try:
    batch = []
    for _ in range(N):
        g = GEN()
        if g is None:
            skipped += 1
            continue
        fn, op, args, kwargs, root = g
        texts = [] if root is None else [f.read_bytes() for f in root.rglob("*.json") if f.is_file() and not f.is_symlink()
                                         and ".git" not in f.parts]
        if any(is_float_text(t) for t in texts):
            skipped += 1
            shutil.rmtree(root, ignore_errors=True)
            continue
        want = pyframe(fn, args, kwargs)
        batch.append((fn, op, args, kwargs, root, want))
        if len(batch) >= 100:
            flush(batch)
            for b in batch:
                if b[4] is not None:
                    shutil.rmtree(b[4], ignore_errors=True)
            batch = []
    if batch:
        flush(batch)
finally:
    harness.restore_permissions(TMP)
    shutil.rmtree(TMP, ignore_errors=True)
print(fam, "inputs", N, "seed", seed, "skipped (DIV-FLOAT or unsupported)", skipped, "mismatches", len(bad))
print("outcome kinds:", {k.decode("utf-8", "replace"): v for k, v in sorted(kinds.items())})
for b in bad[:5]:
    print(b)
