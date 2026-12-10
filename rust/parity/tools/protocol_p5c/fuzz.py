#!/usr/bin/env python3
"""Bounded differential fuzz of slice P5c's rows: `decide` in process (Python) against the parity
shim (Rust, {PARITY_RUST_TARGET or rust/target/debug}/workflow-core-parity-shim, built first), both
under the harness's hermetic git environment, in directories under TMPDIR (absolute `repo_root`s).
N is at most 20,000.

Every input starts from one of the twelve fixtures of `fixture.py` (the three ready plan phases,
both two-stage versions, the all-human and the default policy), built once and copied, then draws
random changes aimed at rows 10 to 16: the feedback file (absent, empty, not UTF-8, a directory, or a
verdict with a random status, role, work item, content id, bundle and model, each from the real
vocabulary and its near misses), a drifted plan document, HEAD moved past the bundle (a state-only commit), a tampered
bundle file, the ledger (`plan_review_stages`: keys dropped, legacy lowercase keys, another content
id, `null`, a list, junk values), the binding record dropped, the phase or `gv` switched, a policy
file (plan gate human, all human, `require: []`, corrupt), and the state file's `feedback_layout`.

The oracle is exact: the Python side runs with every row `PENDING_ROWS` lists (read from
`protocol_rows.rs`) patched to raise the registry's `NotImplementedError`, so every Rust frame must
equal that patched Python frame byte for byte; whenever Rust answers JSON, the unpatched Python must
give the same frame too. Run it under the D-013 memory cap, wrapped in `timeout`.
Usage: fuzz.py N SEED"""
import json, os, pathlib, random, re, shutil, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor
REPO = pathlib.Path(__file__).resolve().parents[4]
sys.path[:0] = [str(REPO / "scripts"), str(REPO / "rust/parity/adapters"), str(REPO / "rust/parity"),
                str(pathlib.Path(__file__).resolve().parent)]
sys.dont_write_bytecode = True
import workflow_protocol as p  # noqa: E402
import workflow_gate_policy as gp  # noqa: E402
import parity as harness  # noqa: E402
import fixture as F  # noqa: E402
import parity_wrappers as w  # noqa: E402
SHIM = str(pathlib.Path(os.environ.get("PARITY_RUST_TARGET", str(REPO / "rust/target/debug"))) / "workflow-core-parity-shim")
N, seed = int(sys.argv[1]), int(sys.argv[2])
assert N <= 20000
rnd = random.Random(seed)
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


TMP = pathlib.Path(tempfile.mkdtemp(prefix="fuzz-p5c-"))
ENV = F.hermetic(TMP)
LOCAL, MANUAL, APPROVAL = "AWAITING_LOCAL_PLAN_REVIEW", "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW", "AWAITING_PLAN_APPROVAL"
TEMPLATES = {}
for phase in (LOCAL, MANUAL, APPROVAL):
    for gv in ("2.1", "2.2"):
        for policy in ("human", "default"):
            spec, state, ids = F.plan_item(phase, gv, policy=policy)
            root = TMP / ("tpl-%d" % len(TEMPLATES))
            root.mkdir()
            harness.build_repo("fuzz", harness.parse_repo("fuzz", spec), root, ENV)
            TEMPLATES[(phase, gv, policy)] = (root, state, ids)
os.environ.clear()
os.environ.update(ENV)

FB = ".ai-review/wi/feedback/REVIEW_FEEDBACK.md"
STATUSES = ["APPROVE", "REVISE", "BLOCK", "BLOCK", "block", "Approve", "BLOCKED", "", None]
ROLES = [F.LOCAL, F.MANUAL, F.MANUAL, "manual_external_plan_review", "local_model_plan_review",
         "Manual_External_Plan_Review", "MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW", "x", None, None]
ITEMS = ["wi", "wi", None, "other", "WI", "wi ", ""]
MODELS = [F.CLAUDE, F.OPENAI, "openai/o3", "anthropic/x", None, None]


def pick_id(ids, key):
    r = rnd.random()
    if r < 0.6:
        return ids[key]
    return rnd.choice([None, ids[key].upper(), ids[key][:-1], "e" * 64, ids[key] + "0", "a" * 64])


def gen():
    phase = rnd.choice([LOCAL, MANUAL, APPROVAL])
    gv = rnd.choice(["2.1", "2.2"])
    policy = rnd.choice(["human", "default"])
    tpl, state, ids = TEMPLATES[(phase, gv, policy)]
    state = json.loads(json.dumps(state))
    item = state["work_items"]["wi"]
    root = TMP / ("t%d" % rnd.getrandbits(40))
    shutil.copytree(tpl, root, symlinks=True)

    def run(*args):
        subprocess.run(["git", *args], cwd=root, check=True, capture_output=True)
    k = rnd.random()
    fbp = root / FB
    if k < 0.12:
        if fbp.exists():
            fbp.unlink()
    elif k < 0.5:
        fbp.parent.mkdir(parents=True, exist_ok=True)
        fbp.write_text(F.verdict(rnd.choice(["APPROVE", "REVISE", "BLOCK"]), rcid=ids["P"], bundle=ids["B"],
                                 base=ids["base"], work_item=rnd.choice(["wi", None]),
                                 role=rnd.choice([F.MANUAL, F.LOCAL, "manual_external_plan_review"]),
                                 model=rnd.choice([F.OPENAI, F.CLAUDE])))
    elif k < 0.8:
        fbp.parent.mkdir(parents=True, exist_ok=True)
        fbp.write_text(F.verdict(rnd.choice(STATUSES), rcid=pick_id(ids, "P"), bundle=pick_id(ids, "B"),
                                 base=rnd.choice([ids["base"], None]), work_item=rnd.choice(ITEMS),
                                 role=rnd.choice(ROLES), model=rnd.choice(MODELS)))
    elif k < 0.85:
        fbp.parent.mkdir(parents=True, exist_ok=True)
        fbp.write_bytes(rnd.choice([b"", b"\xff\xfe", b"Status: BLOCK\r\n", "Statüs: é\n".encode()]))
    elif k < 0.87:
        if fbp.exists():
            fbp.unlink()
        (fbp / "x").parent.mkdir(parents=True, exist_ok=True)
    if rnd.random() < 0.08:
        doc = root / "docs/ai-workflow/WORKFLOW_V2_PLAN.md"
        doc.write_text(doc.read_text() + "drift\n")
    if rnd.random() < 0.06:
        (root / ".ai-review/wi/current/TEST_RESULTS.md").write_text("tampered\n")
    if rnd.random() < 0.15:
        moved = json.loads((root / F.STATE).read_text())
        moved["work_items"]["wi"]["last_transition"] = "unrelated state-only commit"
        (root / F.STATE).write_text(F.dumps(moved))
        run("add", "--", F.STATE)
        run("commit", "-q", "-m", "move head")
    if rnd.random() < 0.15:
        r = rnd.random()
        st = item.get("plan_review_stages") or {}
        if r < 0.2:
            item["plan_review_stages"] = rnd.choice([None, [], [1], "x", 0, {}])
        elif r < 0.4:
            st = dict(st)
            st.pop(rnd.choice([F.LOCAL, F.MANUAL, "review_content_id"]), None)
            item["plan_review_stages"] = st
        elif r < 0.6:
            item["plan_review_stages"] = {(k.lower() if k != "review_content_id" else k): v for k, v in st.items()}
        elif r < 0.8:
            item["plan_review_stages"] = dict(st, review_content_id=rnd.choice(["d" * 64, None, 5, ids["P"]]))
        else:
            item["plan_review_stages"] = dict(st, **{rnd.choice([F.MANUAL, "manual_external_plan_review"]):
                                                     rnd.choice([None, {"verdict": "APPROVE"}, 1, "x"])})
    if rnd.random() < 0.04:
        item.pop("plan_review_binding", None)
    if rnd.random() < 0.05:
        item["phase"] = rnd.choice([LOCAL, MANUAL, APPROVAL, "REVISING_PLAN", "PLANNING"])
    if rnd.random() < 0.04:
        item["governing_workflow_version"] = rnd.choice(["2.1", "2.2", "1"])
    if rnd.random() < 0.03:
        item["base_commit"] = rnd.choice([None, 7, "é", ids["head"]])
    if rnd.random() < 0.12:
        body = rnd.choice([{"schema_version": 1, "gates": {"plan_approval": {"human": True}}}, F.ALL_HUMAN,
                           {"schema_version": 1, "gates": {"plan_approval": {"require": []}}},
                           {"schema_version": 1, "human_approval": False}, "{bad", []])
        (root / F.POLICY).write_text(body if isinstance(body, str) else json.dumps(body))
    disk = json.loads(json.dumps(state))
    if rnd.random() < 0.04:
        disk["work_items"]["wi"]["feedback_layout"] = rnd.choice(["bogus", 7, "legacy-flat"])
    if rnd.random() < 0.04:
        disk["work_items"]["wi"].pop("feedback_layout", None)
    (root / F.STATE).write_text(F.dumps(disk))
    return [str(root), state], root


def pyframe(args):
    """The shim's frame of `p5a_decide` (a ProtocolError is P2's JSON view)."""
    gp.clear_caches()
    try:
        r = w.p5a_decide(*args)
        return b"#json\n" + json.dumps(r, sort_keys=True, ensure_ascii=False, separators=(",", ":")).encode()
    except Exception as e:  # noqa: BLE001
        return b"#exception\n" + ("%s: %s" % (type(e).__name__, e)).encode("utf-8", "replace")


def rsframe(args, cwd):
    r = subprocess.run([SHIM], input=json.dumps({"op": "protocol.decide", "args": args, "kwargs": {}}).encode(),
                       capture_output=True, timeout=120, cwd=cwd, env=ENV)
    return r.stdout


bad, kinds, past = [], {}, 0


def flush(batch):
    global past
    with ThreadPoolExecutor(8) as ex:
        got = list(ex.map(lambda b: rsframe(b[0], str(b[1])), batch))
    for (args, root, want, want_real), rs in zip(batch, got):
        if want.startswith(b"#json"):
            body = json.loads(want[6:])
            key = body.get("row") or body.get("code") or "?"
        else:
            key = want.split(b"\n", 1)[1][:40].split(b":")[0].decode("utf-8", "replace")
        kinds[key] = kinds.get(key, 0) + 1
        if want != want_real:
            past += 1
        if rs != want:
            bad.append(("exact", args[1]["work_items"]["wi"].get("phase"), want[:300], rs[:300]))
        elif rs.startswith(b"#json") and rs != want_real:
            bad.append(("decided where Python differs", want_real[:300], rs[:300]))


try:
    batch = []
    for n in range(N):
        args, root = gen()
        patch_pending(True)
        try:
            want = pyframe(args)
        finally:
            patch_pending(False)
        want_real = pyframe(args)
        batch.append((args, root, want, want_real))
        if len(batch) >= 200:
            flush(batch)
            for b in batch:
                harness.restore_permissions(b[1])
                shutil.rmtree(b[1], ignore_errors=True)
            batch = []
    if batch:
        flush(batch)
finally:
    harness.restore_permissions(TMP)
    shutil.rmtree(TMP, ignore_errors=True)
print("decide inputs", N, "seed", seed, "past the boundary (patched Python differs from the real one)", past,
      "mismatches", len(bad))
print("outcomes:", dict(sorted(kinds.items())))
for b in bad[:5]:
    print(b)
