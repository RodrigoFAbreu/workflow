#!/usr/bin/env python3
"""Bounded differential fuzz of slice P5e's rows: `decide` in process (Python) against the parity
shim (Rust, {PARITY_RUST_TARGET or rust/target/debug}/workflow-core-parity-shim, built first), both
under the harness's hermetic git environment, in directories under TMPDIR (absolute `repo_root`s).
N is at most 20,000.

Every input starts from one of the fixtures of `fixture.py` (`IMPLEMENTING` with and without
registry checkpoints and `SELF_REVIEWING_IMPLEMENTATION` at `"2.1"` and `"2.2"`; the three `"2.2"`
implementation-review phases under the all-human and the default policy), built once and copied,
then draws random changes aimed at rows 22 to 30: the plan approval record (its status, its content
id, its type), a drifted plan (committed or not), HEAD detached at the base, the item's checkpoints
and `current_checkpoint_id`, the registry (absent, missing, corrupt, another file with drawn
checkpoints), the feedback file (absent, empty, not UTF-8, a directory, or a verdict with a random
status, role, work item, content id, bundle and model, each from the real vocabulary and its near
misses), HEAD moved past the bundle, the bundle (removed, its manifest removed or restaged, a file
tampered or added), a dirty protected path, the ledger (`implementation_review_stages`: keys dropped,
another content id, `null`, a list, junk values), a BLOCK pin, a stale provenance, the revision, a
policy file (the technical gate human, all human, the plan gate human, `require: []`, corrupt),
`base_commit` and `work_item_type`, the phase and `gv` switched, and the state file's
`feedback_layout`.

The oracle is exact: the Python side runs with every row `PENDING_ROWS` lists (read from
`protocol_rows.rs`) patched to raise the registry's `NotImplementedError`, so every Rust frame must
equal that patched Python frame byte for byte; whenever Rust answers JSON, the unpatched Python must
give the same frame too. The Python frames are computed in worker processes (`JOBS`, default 6).
Run it under the D-013 memory cap, wrapped in `timeout`.
Usage: fuzz.py N SEED"""
import copy, json, multiprocessing, os, pathlib, random, re, shutil, subprocess, sys, tempfile
from concurrent.futures import ProcessPoolExecutor, ThreadPoolExecutor
REPO = pathlib.Path(__file__).resolve().parents[4]
sys.path[:0] = [str(REPO / "scripts"), str(REPO / "rust/parity/adapters"), str(REPO / "rust/parity"),
                str(pathlib.Path(__file__).resolve().parent)]
sys.dont_write_bytecode = True
import workflow_protocol as p  # noqa: E402
import workflow_gate_policy as gp  # noqa: E402
import workflow_state as ws  # noqa: E402
import parity as harness  # noqa: E402
import fixture as F  # noqa: E402
import parity_wrappers as w  # noqa: E402
SHIM = str(pathlib.Path(os.environ.get("PARITY_RUST_TARGET", str(REPO / "rust/target/debug"))) / "workflow-core-parity-shim")
JOBS = int(os.environ.get("JOBS", "6"))
PENDING = dict(re.findall(r'\("([0-9a-z]+)", "(P5[a-z0-9-]+)"\)',
                         (REPO / "rust/crates/workflow-core/src/protocol_rows.rs").read_text()))
assert PENDING and set(PENDING) <= set(p.ROWS_BY_ID), sorted(PENDING)
ORIGINAL = {rid: p.ROWS_BY_ID[rid].predicate for rid in PENDING}
IMPL_P, SELF_P = "IMPLEMENTING", "SELF_REVIEWING_IMPLEMENTATION"
LOCAL_P, MANUAL_P, EXT_P = F.LOCAL_PHASE, F.MANUAL_PHASE, F.EXTERNAL_PHASE
MI = "implementation_review_stages"


def patch_pending(on):
    for rid, slice_ in PENDING.items():
        if on:
            def raiser(ctx, rid=rid, slice_=slice_):
                raise NotImplementedError(f"workflow_protocol._row_{rid} is not ported (step 6, slice {slice_})")
            p.ROWS_BY_ID[rid].predicate = raiser
        else:
            p.ROWS_BY_ID[rid].predicate = ORIGINAL[rid]


def pyframe(args):
    """The shim's frame of `p5a_decide` (a ProtocolError is P2's JSON view)."""
    gp.clear_caches()
    try:
        r = w.p5a_decide(*args)
        return b"#json\n" + json.dumps(r, sort_keys=True, ensure_ascii=False, separators=(",", ":")).encode()
    except Exception as e:  # noqa: BLE001
        return b"#exception\n" + ("%s: %s" % (type(e).__name__, e)).encode("utf-8", "replace")


def frames(args):
    """(the patched Python frame, the real one), in a worker process."""
    patch_pending(True)
    try:
        want = pyframe(args)
    finally:
        patch_pending(False)
    return want, pyframe(args)


def rsframe(args, cwd, env):
    r = subprocess.run([SHIM], input=json.dumps({"op": "protocol.decide", "args": args, "kwargs": {}}).encode(),
                       capture_output=True, timeout=120, cwd=cwd, env=env)
    return r.stdout


FB = F.FB
CUR = F.CUR
STATUSES = ["APPROVE", "REVISE", "BLOCK", "BLOCK", "block", "Approve", "BLOCKED", "", None]
ROLES = [F.LOCAL, F.MANUAL, F.MANUAL, "manual_external_implementation_review", "MANUAL_EXTERNAL_PLAN_REVIEW",
         "Manual_External_Implementation_Review", F.MANUAL + " ", "x", None, None]
ITEMS = ["wi", "wi", None, "other", "WI", "wi ", ""]
MODELS = [F.CLAUDE, F.OPENAI, "openai/o3", "anthropic/x", None, None]
POLICIES = [{"schema_version": 1, "gates": {"technical_approval": {"human": True}}}, F.ALL_HUMAN,
            {"schema_version": 1, "gates": {"plan_approval": {"human": True}}},
            {"schema_version": 1, "gates": {"technical_approval": {"require": []}}},
            {"schema_version": 1, "human_approval": False}, "{bad", []]


def main():
    N, seed = int(sys.argv[1]), int(sys.argv[2])
    assert N <= 20000
    rnd = random.Random(seed)
    TMP = pathlib.Path(tempfile.mkdtemp(prefix="fuzz-p5e-"))
    ENV = F.hermetic(TMP)
    TEMPLATES = {}
    for key, args, kw in (
            ("impl-ck-2.2", (IMPL_P, "2.2"), dict(checkpoints=F.CHECKPOINTS)),
            ("impl-ck-2.1", (IMPL_P, "2.1"), dict(checkpoints=F.CHECKPOINTS)),
            ("impl-2.2", (IMPL_P, "2.2"), {}),
            ("self-ck-2.1", (SELF_P, "2.1"), dict(checkpoints=F.CHECKPOINTS)),
            ("self-2.2", (SELF_P, "2.2"), {}),
            ("local-human", (LOCAL_P, "2.2"), {}), ("local-default", (LOCAL_P, "2.2"), dict(policy="default")),
            ("manual-human", (MANUAL_P, "2.2"), {}), ("manual-default", (MANUAL_P, "2.2"), dict(policy="default")),
            ("ext-human", (EXT_P, "2.2"), {}), ("ext-default", (EXT_P, "2.2"), dict(policy="default"))):
        spec, state, ids = F.item(*args, **kw)
        root = TMP / ("tpl-%d" % len(TEMPLATES))
        root.mkdir()
        harness.build_repo("fuzz", harness.parse_repo("fuzz", spec), root, ENV)
        TEMPLATES[key] = (root, state, ids)
    os.environ.clear()
    os.environ.update(ENV)

    def pick_id(ids, key):
        if key not in ids or rnd.random() < 0.6:
            return ids.get(key, "a" * 64)
        return rnd.choice([None, ids[key].upper(), ids[key][:-1], "e" * 64, ids[key] + "0", "a" * 64])

    def gen():
        key = rnd.choice(list(TEMPLATES))
        tpl, state, ids = TEMPLATES[key]
        state = copy.deepcopy(state)
        item = state["work_items"]["wi"]
        root = TMP / ("t%d" % rnd.getrandbits(40))
        shutil.copytree(tpl, root, symlinks=True)

        def run(*args):
            subprocess.run(["git", *args], cwd=root, check=True, capture_output=True)

        def commit_state(message):
            (root / F.STATE).write_text(F.dumps(state))
            run("add", "--", F.STATE)
            run("commit", "-q", "-m", message)
        review = key.startswith(("local", "manual", "ext"))
        if not review:
            r = rnd.random()
            if r < 0.15 and item.get("plan_approval"):
                item["plan_approval"] = dict(item["plan_approval"], status=rnd.choice(
                    ["STALE", "current", "CURRENT ", None, 1, "CURRENT"]))
            elif r < 0.2:
                item["plan_approval"] = rnd.choice([None, {}, [], "CURRENT", 0])
            elif r < 0.25 and item.get("plan_approval"):
                item["plan_approval"] = dict(item["plan_approval"], approved_review_content_id=rnd.choice(
                    ["d" * 64, None, item["plan_approval"]["approved_review_content_id"].upper()]))
            if rnd.random() < 0.08:
                doc = root / "docs/ai-workflow/WORKFLOW_V2_PLAN.md"
                doc.write_text(doc.read_text() + "drift\n")
                if rnd.random() < 0.6:
                    run("add", "-A", "--", str(doc.relative_to(root)))
                    run("commit", "-q", "-m", "edit the approved plan")
            if rnd.random() < 0.06:
                run("checkout", "-q", "--detach", ids["base"])
            if rnd.random() < 0.35:
                item["checkpoints"] = {c: {"status": rnd.choice(["COMPLETE", "IN_PROGRESS", "complete", "PENDING"])}
                                       for c in rnd.sample(["C1", "C2", "C3"], rnd.randrange(4))}
            if rnd.random() < 0.2:
                item["current_checkpoint_id"] = rnd.choice(["C1", "C2", "C9", None, 5, ""])
            if rnd.random() < 0.15:
                r = rnd.random()
                if r < 0.3:
                    item["registry_path"] = rnd.choice([None, "missing.json", 3])
                else:
                    cps = [{"id": rnd.choice(["C1", "C2", "C3", 5, None, "é"]),
                            "depends_on": rnd.sample(["C1", "C2", "Z"], rnd.randrange(3))}
                           for _ in range(rnd.randrange(4))]
                    body = rnd.choice([json.dumps({"plan_revision": 1, "checkpoints": cps}), "{bad", "[]", "null"])
                    (root / "reg.json").write_text(body)
                    item["registry_path"] = "reg.json"
        else:
            k = rnd.random()
            fbp = root / FB
            if k < 0.12:
                if fbp.exists():
                    fbp.unlink()
            elif k < 0.5:
                fbp.parent.mkdir(parents=True, exist_ok=True)
                fbp.write_text(F.verdict(rnd.choice(["APPROVE", "REVISE", "BLOCK"]), rcid=ids["I"], bundle=ids["B"],
                                         base=ids["base"], work_item=rnd.choice(["wi", None]),
                                         role=rnd.choice([F.MANUAL, F.LOCAL, "manual_external_implementation_review"]),
                                         model=rnd.choice([F.OPENAI, F.CLAUDE])))
            elif k < 0.8:
                fbp.parent.mkdir(parents=True, exist_ok=True)
                fbp.write_text(F.verdict(rnd.choice(STATUSES), rcid=pick_id(ids, "I"), bundle=pick_id(ids, "B"),
                                         base=rnd.choice([ids["base"], None]), work_item=rnd.choice(ITEMS),
                                         role=rnd.choice(ROLES), model=rnd.choice(MODELS)))
            elif k < 0.85:
                fbp.parent.mkdir(parents=True, exist_ok=True)
                fbp.write_bytes(rnd.choice([b"", b"\xff\xfe", b"Status: BLOCK\r\n", "Statüs: é\n".encode()]))
            elif k < 0.87:
                if fbp.exists():
                    fbp.unlink()
                (fbp / "x").parent.mkdir(parents=True, exist_ok=True)
            r = rnd.random()
            cur = root / CUR
            if r < 0.04:
                shutil.rmtree(cur, ignore_errors=True)
            elif r < 0.07 and (cur / "MANIFEST.md").exists():
                (cur / "MANIFEST.md").unlink()
            elif r < 0.10 and cur.exists():
                (cur / rnd.choice(["IMPLEMENTATION_SUMMARY.md", "DIFF.patch"])).write_text("tampered\n")
            elif r < 0.12 and (cur / "MANIFEST.md").exists():
                m = cur / "MANIFEST.md"
                m.write_text(m.read_text().replace("stage: implementation", rnd.choice(["stage: plan", "stage: x"])))
            if rnd.random() < 0.12:
                item["last_transition"] = "unrelated state-only commit"
                commit_state("move head")
            if rnd.random() < 0.05:
                (root / F.IMPL).write_text("dirty\n")
            if rnd.random() < 0.15:
                st = item.get(MI) or {}
                r = rnd.random()
                if r < 0.2:
                    item[MI] = rnd.choice([None, [], [1], "x", 0, {}, False])
                elif r < 0.4:
                    st = dict(st)
                    st.pop(rnd.choice([F.LOCAL, F.MANUAL, "review_content_id"]), None)
                    item[MI] = st
                elif r < 0.7:
                    item[MI] = dict(st, review_content_id=rnd.choice(["d" * 64, None, 5, ids["I"]]))
                else:
                    item[MI] = dict(st, **{rnd.choice([F.MANUAL, "manual_external_implementation_review"]):
                                           rnd.choice([None, {"verdict": "APPROVE"}, 1, "x", False])})
            if rnd.random() < 0.05:
                state["work_items"]["wi"] = ws.record_technical_review_block_pin(
                    state, "wi", bundle_id=ids["B"], review_content_id=ids["I"], now="t-pin")["work_items"]["wi"]
                item = state["work_items"]["wi"]
            if rnd.random() < 0.04:
                item["reviewed_implementation_head"] = rnd.choice([ids["base"], None, "x"])
            if rnd.random() < 0.06:
                item["implementation_revision"] = rnd.choice([2, 1, 3, True, "2", None])
            if rnd.random() < 0.12:
                body = rnd.choice(POLICIES)
                (root / F.POLICY).write_text(body if isinstance(body, str) else json.dumps(body))
            if rnd.random() < 0.03:
                item["work_item_type"] = rnd.choice(["feature", None, 3])
        if rnd.random() < 0.03:
            item["base_commit"] = rnd.choice([None, 7, "é", ids.get("head", "0" * 40)])
        if rnd.random() < 0.05:
            item["phase"] = rnd.choice([IMPL_P, SELF_P, LOCAL_P, MANUAL_P, EXT_P])
        if rnd.random() < 0.04:
            item["governing_workflow_version"] = rnd.choice(["2.1", "2.2", "1"])
        disk = copy.deepcopy(state)
        if rnd.random() < 0.04:
            disk["work_items"]["wi"]["feedback_layout"] = rnd.choice(["bogus", 7, "legacy-flat"])
        if rnd.random() < 0.04:
            disk["work_items"]["wi"].pop("feedback_layout", None)
        (root / F.STATE).write_text(F.dumps(disk))
        return [str(root), state], root

    bad, kinds, past = [], {}, 0
    try:
        with ProcessPoolExecutor(JOBS, mp_context=multiprocessing.get_context("fork")) as pool:
            for start in range(0, N, 300):
                batch = [gen() for _ in range(min(300, N - start))]
                pys = list(pool.map(frames, [b[0] for b in batch]))
                with ThreadPoolExecutor(6) as ex:
                    rss = list(ex.map(lambda b: rsframe(b[0], str(b[1]), ENV), batch))
                for (args, root), (want, want_real), rs in zip(batch, pys, rss):
                    if want.startswith(b"#json"):
                        body = json.loads(want[6:])
                        k = body.get("row") or body.get("code") or "?"
                        if body.get("reason", {}).get("code") == "condition_refused":
                            k = "refused:" + k
                    else:
                        k = want.split(b"\n", 1)[1][:40].split(b":")[0].decode("utf-8", "replace")
                    kinds[k] = kinds.get(k, 0) + 1
                    if want != want_real:
                        past += 1
                    if rs != want:
                        bad.append(("exact", args[1]["work_items"]["wi"].get("phase"), want[:300], rs[:300]))
                    elif rs.startswith(b"#json") and rs != want_real:
                        bad.append(("decided where Python differs", want_real[:300], rs[:300]))
                    harness.restore_permissions(root)
                    shutil.rmtree(root, ignore_errors=True)
    finally:
        harness.restore_permissions(TMP)
        shutil.rmtree(TMP, ignore_errors=True)
    print("decide inputs", N, "seed", seed, "past the boundary (patched Python differs from the real one)", past,
          "mismatches", len(bad))
    print("outcomes:", dict(sorted(kinds.items())))
    for b in bad[:5]:
        print(b)


if __name__ == "__main__":
    main()
