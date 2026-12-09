#!/usr/bin/env python3
"""Bounded differential fuzz of the slice P5d functions: Python in process, Rust through the parity
shim ({PARITY_RUST_TARGET or rust/target/debug}/workflow-core-parity-shim, built first), both under
the harness's hermetic git environment, in directories under TMPDIR (absolute `repo_root`s). N is at
most 20,000. Families:

- `decide`: `p5d_decide` over random items at the slice's pairs (`AWAITING_EXTERNAL_PLAN_REVIEW` at
  `"1"`, `AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW` at `"1"`/`"2.1"`, `APPLYING_REVIEW_FEEDBACK` at
  every `gv`; other phases and `gv`s at a rate): feedback layouts and files (each verdict field drawn
  from its member, near misses and absence; CRLF, empty, not UTF-8, a directory, the flat layout),
  bundles in the scoped or flat directory (a manifest of either stage stating its own id or not,
  each field wrong or absent, a `generation_head` that is or is not the HEAD, none, tampered, an
  extra entry, a symbolic link), technical-review pins (members, near misses, malformed), the
  item's `base_commit` and `implementation_revision`, and REJECTED markers.
- `steps`: `p5d_row_steps` over the same trees: random sequences of `fb`, `B`, `accepts`, `plan_fb`,
  `impl_fb`, `applied_revise`, `pinned` (each with a stage drawn from `plan`, `implementation` and
  near misses) and row predicates at the slice's rows (and, at a rate, the ported rows 6, 9 and 16,
  which do not declare most of the calls).

The oracle is exact (P5a's): the Python side runs with every row `PENDING_ROWS` lists (read from
`protocol_rows.rs`) patched to raise the registry's `NotImplementedError`, so every Rust frame must
equal that patched Python frame byte for byte; whenever Rust answers JSON, the unpatched Python must
give the same frame too. Run it under the D-013 memory cap, wrapped in `timeout`.
Usage: fuzz.py FAMILY N SEED"""
import json, os, pathlib, random, re, shutil, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor
REPO = pathlib.Path(__file__).resolve().parents[4]
sys.path[:0] = [str(REPO / "scripts"), str(REPO / "rust/parity/adapters"), str(REPO / "rust/parity")]
sys.dont_write_bytecode = True
import workflow_protocol as p  # noqa: E402
import workflow_state as ws  # noqa: E402
import workflow_fingerprint as fp  # noqa: E402
import workflow_gate_policy as gp  # noqa: E402
import workflow_test_harness as th  # noqa: E402
import parity_wrappers as w  # noqa: E402
import parity as harness  # noqa: E402
SHIM = str(pathlib.Path(os.environ.get("PARITY_RUST_TARGET", str(REPO / "rust/target/debug"))) / "workflow-core-parity-shim")
fam, N, seed = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
assert N <= 20000
rnd = random.Random(seed)
STATE = ws.DEFAULT_STATE_PATH.as_posix()
PENDING = dict(re.findall(r'\("([0-9a-z]+)", "(P5[a-z0-9-]+)"\)',
                         (REPO / "rust/crates/workflow-core/src/protocol_rows.rs").read_text()))
assert PENDING and set(PENDING) <= set(p.ROWS_BY_ID), sorted(PENDING)
ORIGINAL = {rid: p.ROWS_BY_ID[rid].predicate for rid in PENDING}


def patch_pending(on):
    for rid, slice_ in PENDING.items():
        if on:
            def raiser(ctx, rid=rid, slice_=slice_):
                raise NotImplementedError(f"workflow_protocol._row_{rid} is not ported (step 6, slice {slice_})")
            p.ROWS_BY_ID[rid].predicate = raiser
        else:
            p.ROWS_BY_ID[rid].predicate = ORIGINAL[rid]


TMP = pathlib.Path(tempfile.mkdtemp(prefix="fuzz-p5d-"))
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


def put(root, rel, content):
    path = root / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    if isinstance(content, dict):
        path.mkdir(exist_ok=True)
    elif isinstance(content, bytes):
        path.write_bytes(content)
    else:
        with open(path, "w", encoding="utf-8", newline="") as handle:
            handle.write(content)


# ------------------------------------------------------------------ the repository template
WID = "wi"
TDIR = TMP / "template"
TDIR.mkdir()
HEAD = harness.build_repo("fuzz", harness.parse_repo(
    "fuzz", {"commits": [{"id": "base", "message": "c\n", "files": {"f-base": "base\n"}}]}), TDIR, ENV)["head"]
C64, F64 = "c" * 64, "f" * 64
OTHER_BASE = "e" * 40

# ------------------------------------------------------------------ the vocabulary
PAIRS = [("AWAITING_EXTERNAL_PLAN_REVIEW", "1")] * 4 + [("AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW", "1"),
         ("AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW", "2.1")] * 2 + \
    [("APPLYING_REVIEW_FEEDBACK", gv) for gv in ("1", "2.1", "2.2", "2.2")]
PAIRS_OTHER = [("AWAITING_EXTERNAL_PLAN_REVIEW", "2.1"), ("AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW", "2.2"),
               ("REVISING_PLAN", "2.2"), ("AWAITING_EXTERNAL_PLAN_REVIEW", "1 ")]
STATUSES = ["REVISE", "APPROVE", "BLOCK"] * 3 + ["approve", "APPROVE ", "APPROVED", None]
NAMES = [WID] * 5 + [None, "WI", "other", "w", "wi2", "o'x"]
RCIDS = [C64, C64, None, None, F64, C64.upper(), C64[:-1]]
LAYOUTS = ["scoped"] * 6 + ["@absent"] * 3 + ["flat", 1]


def verdict(bid):
    lines = ["# Review Decision", ""]
    status = rnd.choice(STATUSES)
    if status is not None:
        lines += ["Status: " + status, ""]
    if rnd.random() < 0.45:  # a verdict for the bundle as it is (the rows' "current")
        lines += ["Reviewed bundle ID: " + bid, "Reviewed base commit: " + HEAD, "Work item: " + WID]
        if rnd.random() < 0.3:
            lines.append(fp.FEEDBACK_REVIEW_CONTENT_ID_LABEL + " " + rnd.choice([C64, C64, F64]))
        return "\n".join(lines + ["", "## Blocking findings", "", "- a finding", ""])
    rbid = rnd.choice(["@bid", "@bid", "@bid", None, F64, "@BID", "@bid1"])
    if rbid is not None:
        lines.append("Reviewed bundle ID: " + {"@bid": bid, "@BID": bid.upper(), "@bid1": bid[:-1]}.get(rbid, rbid))
    rbase = rnd.choice(["@base", "@base", "@base", None, OTHER_BASE, "@BASE"])
    if rbase is not None:
        lines.append("Reviewed base commit: " + {"@base": HEAD, "@BASE": HEAD.upper()}.get(rbase, rbase))
    name = rnd.choice(NAMES)
    if name is not None:
        lines.append("Work item: " + name)
    rcid = rnd.choice(RCIDS)
    if rcid is not None:
        lines.append(fp.FEEDBACK_REVIEW_CONTENT_ID_LABEL + " " + rcid)
    rnd.shuffle(lines[2:])
    lines += ["", "## Blocking findings", "", "- a finding", ""]
    text = "\n".join(lines)
    k = rnd.random()
    if k < 0.05:
        text = text.replace("\n", "\r\n")
    elif k < 0.07:
        text = ""
    return text


def manifest(stage):
    fields = {"stage": stage, "work_item_id": WID, "base_commit": HEAD, "bundle_id": "0" * 64,
              "review_content_id": C64}
    if rnd.random() < 0.2:
        k = rnd.choice(sorted(fields))
        fields[k] = rnd.choice([None, "other", "implementation", "plan", F64, OTHER_BASE])
    k = rnd.random()
    if k < 0.15:
        fields["generation_head"] = HEAD
    elif k < 0.3:
        fields["generation_head"] = "0" * 40
    return "# Review bundle manifest\n\n" + "".join("%s: %s\n" % (k, v) for k, v in fields.items() if v is not None)


def pins(bid):
    k = rnd.random()
    if k < 0.5:
        return "@absent"
    choices = [{"bundle_id": bid}, {"bundle_id": F64}, {"bundle_id": bid.upper()}, {"bundle_id": bid[:-1]},
               {"bundle_id": None}, {"other": bid}, "junk", {"bundle_id": 7}]
    if k < 0.9:
        return [rnd.choice(choices[:2] * 3 + choices) for _ in range(rnd.randrange(0, 3))]
    return rnd.choice([None, [], {"bundle_id": bid}, 1, "x", True])


def gen_tree():
    phase, gv = rnd.choice(PAIRS) if rnd.random() < 0.95 else rnd.choice(PAIRS_OTHER)
    it = th.base_work_item(phase=phase, governing_workflow_version=gv, state_revision=1, base_commit=HEAD,
                           work_item_id=WID)
    layout = rnd.choice(LAYOUTS)
    if layout != "@absent":
        it["feedback_layout"] = layout
    k = rnd.random()
    if k < 0.03:
        it.pop("base_commit")
    elif k < 0.06:
        it["base_commit"] = rnd.choice([7, None, HEAD.upper(), OTHER_BASE])
    if rnd.random() < 0.1:
        it["implementation_revision"] = rnd.choice([2, 1, True, "2"])
    state = th.base_state(wi=it)
    state["active_work_item_id"] = WID
    SEQ[0] += 1
    root = TMP / ("t%d" % SEQ[0])
    shutil.copytree(TDIR, root, symlinks=True)
    if rnd.random() < 0.95:
        put(root, STATE, json.dumps(state))
    where = ".ai-review/%s/current" % WID if rnd.random() < 0.8 else ".ai-review/current"
    bundle = root / where
    k = rnd.random()
    bid = F64
    if k < 0.88:
        put(bundle, "REVIEW_REQUEST.md", "# Review request\n")
        if rnd.random() < 0.05:
            put(bundle, rnd.choice(["x.md", "files/a b", "é.md"]), "x\n")
        if rnd.random() < 0.02:
            os.symlink("REVIEW_REQUEST.md", bundle / "l")
        if rnd.random() < 0.92:
            man = manifest("plan" if phase.endswith("PLAN_REVIEW") and rnd.random() < 0.9 else
                           rnd.choice(["implementation", "implementation", "plan"]))
            put(bundle, "MANIFEST.md", man)
            try:
                bid = fp.compute_bundle_id(bundle)[0]
                put(bundle, "MANIFEST.md", man.replace("bundle_id: " + "0" * 64, "bundle_id: " + bid))
            except Exception:  # noqa: BLE001
                pass
        if rnd.random() < 0.05:
            put(bundle, "REVIEW_REQUEST.md", "tampered\n")
    p_ = pins(bid)
    if p_ != "@absent":
        it["technical_review_block_pins"] = p_
        state = th.base_state(wi=it)
        state["active_work_item_id"] = WID
        if (root / STATE).exists():
            put(root, STATE, json.dumps(state))
    text = verdict(bid).replace("@bid", bid)
    k = rnd.random()
    fb_at = ".ai-review/%s/feedback/REVIEW_FEEDBACK.md" % WID if k < 0.75 else ".ai-review/feedback/REVIEW_FEEDBACK.md" \
        if k < 0.88 else None
    if fb_at is not None:
        k = rnd.random()
        put(root, fb_at, {} if k < 0.02 else b"Status: APPROVE\n\xff\n" if k < 0.04 else text)
    if rnd.random() < 0.03:
        put(root, ".ai-review/%s/REJECTED" % WID, "rejected\n")
    return root, state


SEQ = [0]
ROWS = ["16a", "17", "18", "19", "20", "20a", "21", "30a", "31", "31a", "32", "35a", "36"]
CALLS = ["fb", "B", "accepts", "plan_fb", "impl_fb", "applied_revise", "pinned", "predicate", "predicate", "predicate"]
STAGES = ["plan", "implementation"] * 4 + ["Plan", "plan ", "", "post-fix"]
PLAN_ROWS = ("16a", "17", "18", "19", "20", "20a", "21")
_FB = ["fb", "B", "accepts", "applied_revise", "predicate", "predicate"]
FITTING = {"16a": ["B", "predicate"], "30a": ["B", "predicate"], "35a": ["fb", "predicate"],
           **{r: _FB + ["plan_fb"] for r in ("17", "18", "19", "20", "20a")},
           **{r: _FB + ["impl_fb", "pinned"] for r in ("31", "31a", "32")}}


def gen_decide():
    root, state = gen_tree()
    return w.p5d_decide, "protocol.p5d_decide", [str(root), state, WID if rnd.random() < 0.5 else None], {}, root


def gen_steps():
    root, state = gen_tree()
    steps = []
    for _ in range(rnd.randrange(1, 8)):
        row = rnd.choice(ROWS) if rnd.random() < 0.93 else rnd.choice(["6", "9", "16"])
        step = {"row": row, "call": rnd.choice(CALLS)}
        if rnd.random() < 0.7:  # a call the row declares, at its stage
            step["call"] = rnd.choice(FITTING.get(row, ["predicate"]))
        if step["call"] in ("B", "accepts", "applied_revise"):
            step["stage"] = rnd.choice(STAGES)
            if rnd.random() < 0.7:
                step["stage"] = "plan" if row in PLAN_ROWS else "implementation"
        steps.append(step)
    return w.p5d_row_steps, "protocol.p5d_row_steps", [str(root), state, WID, steps], {}, root


GEN = {"decide": gen_decide, "steps": gen_steps}[fam]
bad, kinds, unported = [], {}, 0


def flush(batch):
    global unported
    with ThreadPoolExecutor(4) as ex:
        got = list(ex.map(lambda b: rsframe(b[1], b[2], b[3], str(b[4])), batch))
    for (fn, op, args, kwargs, root, want, want_real), rs in zip(batch, got):
        head = want.split(b"\n", 1)
        body = head[1] if len(head) > 1 else b""
        m = re.search(rb'"row":"([0-9a-z]+)"', body) if head[0] == b"#json" and fam == "decide" else None
        key = head[0] + b" " + (m.group(1) if m else body[:24].split(b":")[0])
        kinds[key] = kinds.get(key, 0) + 1
        if fam == "steps" and head[0] == b"#json":
            for st in json.loads(body)["steps"]:
                k = ("match:%s" % (st["match"] or {}).get("reason", {}).get("code") if "match" in st else
                     "B:%s" % st["B"]["ok"] if "B" in st else "fb:%s" % st.get("current") if "current" in st else
                     "%s:%s" % next(iter(st.items())) if isinstance(next(iter(st.values())), bool) else next(iter(st)))
                kinds[k.encode()] = kinds.get(k.encode(), 0) + 1
        if want != want_real:
            unported += 1
        if rs != want:
            bad.append(("exact", op, args, kwargs, want[:400], rs[:400]))
        elif rs.startswith(b"#json") and rs != want_real:
            bad.append(("decided where Python differs", op, args, kwargs, want_real[:400], rs[:400]))


try:
    batch = []
    for _ in range(N):
        fn, op, args, kwargs, root = GEN()
        patch_pending(True)
        try:
            want = pyframe(fn, args, kwargs)
        finally:
            patch_pending(False)
        want_real = pyframe(fn, args, kwargs)
        batch.append((fn, op, args, kwargs, root, want, want_real))
        if len(batch) >= 100:
            flush(batch)
            for b in batch:
                harness.restore_permissions(b[4])
                shutil.rmtree(b[4], ignore_errors=True)
            batch = []
    if batch:
        flush(batch)
finally:
    harness.restore_permissions(TMP)
    shutil.rmtree(TMP, ignore_errors=True)
print(fam, "inputs", N, "seed", seed, "past the boundary (patched Python differs from the real one)", unported,
      "mismatches", len(bad))
print("outcome kinds:", {k.decode("utf-8", "replace")[:60]: v for k, v in sorted(kinds.items())})
for b in bad[:5]:
    print(b)
