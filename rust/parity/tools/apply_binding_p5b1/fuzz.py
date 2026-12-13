#!/usr/bin/env python3
"""Bounded differential fuzz of the slice P5b-1 functions: Python in process (through the same
`p5b1_*` parity wrappers as the cases), Rust through the shim. Families: `applyplan`
(assert_apply_plan_review_feedback, no tree) and `tree` (_apply_review_bundle_dir,
apply_review_feedback_binding_selection, assert_apply_review_feedback_binding and
_content_bound_apply_review_feedback over a generated repository tree, absolute `repo_root`).
Inputs are drawn around the decision points: governing versions, phases, stages and publication
statuses with their near misses and wrong types; the `plan_review_binding` record of each status with
a consumed fact that is non-legacy, legacy, malformed or absent; feedback texts with each status,
work item, review content id, reviewed bundle id (often the tree's own) and base commit, label
variants and CRLF; bundle trees in the scoped or flat layout or both or none, with manifests whose
every header line is present, absent or foreign, a `bundle_id:` that is the directory's own or
stale, foreign `bundle_id:` lines, inner symbolic links, a missing manifest and a bundle directory
that is a file or a link, extra entries with drawn names (non-ASCII, combining, not UTF-8, nested) and the owner-execute
bit set at a rate. Needs the debug shim (`cargo build`, or PARITY_RUST_TARGET); reads the
frozen `scripts/` (the parity oracle). Prints the mismatch count and the outcome kinds; N is at most
20,000; wrap the run in `timeout` and the D-013 cap, with TMPDIR outside the repository.
Usage: fuzz.py FAMILY N SEED   (FAMILY: applyplan tree)"""
import copy, json, os, pathlib, random, shutil, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor
REPO = pathlib.Path(__file__).resolve().parents[4]
sys.path.append(str(REPO / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
sys.path[:0] = [str(frozen_scripts()), str(REPO / "rust/parity/adapters")]
sys.dont_write_bytecode = True
import workflow_fingerprint as fp  # noqa: E402
import parity_wrappers as w  # noqa: E402
SHIM = str(pathlib.Path(os.environ.get("PARITY_RUST_TARGET", str(REPO / "rust/target/debug"))) / "workflow-core-parity-shim")
fam, N, seed = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
assert N <= 20000 and fam in ("applyplan", "tree")
rnd = random.Random(seed)

A, B, C, D = ("a" * 64, "b" * 64, "c" * 64, "d" * 64)
BASE = "0123456789abcdef0123456789abcdef01234567"
BASE2 = "f" * 40
APPLYING = "APPLYING_REVIEW_FEEDBACK"


def near(s):
    k = rnd.randrange(8)
    return [s.upper() if s != s.upper() else s.lower(), s + " ", s + "\n", " " + s, s[:-1], s + s[-1:],
            s.replace("_", "-"), s.title()][k]


def scalar():
    return rnd.choice([None, True, False, 0, 1, "", "1", "x", [], {}, ["2.2"], {"a": 1}, 22])


def pick(common, rare, p=0.15):
    if rnd.random() < p:
        v = rnd.choice(rare)
        if isinstance(v, str) and v and rnd.random() < 0.3:
            return near(v)
        return v
    return rnd.choice(common)


def cid():
    return pick([A, A, A, B], [None, A.upper(), A + "\n", A[:-1], 5])


def consumed():
    r = rnd.random()
    if r < 0.2:
        return {"review_content_id": None, "plan_revision": 2, "legacy": True}
    if r < 0.25:
        return pick([None], [{"review_content_id": A, "plan_revision": 0, "legacy": False}, [], {"legacy": True}, 1],
                    p=0.5)
    if rnd.random() < 0.1:
        return {"review_content_id": cid(), "plan_revision": rnd.choice([1, 2, True, 0]),
                "legacy": rnd.choice([False, None, 0, True])}
    return {"review_content_id": rnd.choice([A, A, A, A, B, A + "\n"]), "plan_revision": 2, "legacy": False}


def record():
    r = rnd.random()
    if r < 0.1:
        return "@absent"
    if r < 0.13:
        return scalar()
    status = pick(["CONSUMED", "CONSUMED", "PUBLISHED", "BOUND"], ["DONE", "consumed"], p=0.03)
    rec = {"status": status, "at": "t0" if rnd.random() < 0.97 else "", "consumed": consumed() if rnd.random() < 0.85 else None,
           "published": {"review_content_id": C, "plan_revision": 3} if status != "CONSUMED" else None,
           "bound": {"review_content_id": C, "bundle_id": D, "plan_revision": 3} if status == "BOUND" else None}
    if rnd.random() < 0.05:
        rec["x"] = 1
    return rec


def item():
    if rnd.random() < 0.03:
        return scalar()
    it = {"work_item_id": "w", "plan_revision": 3}
    for key, value in [("governing_workflow_version", pick(["2.2", "2.2", "2.1", "1"], ["2.0", "2.3", None, "@absent", True, 1, "", ["2.2"], {}])),
                       ("phase", pick([APPLYING, APPLYING, "REVISING_PLAN", "IMPLEMENTING"], [None, "@absent", "", 1, [APPLYING]])),
                       ("base_commit", pick([BASE, BASE, BASE, BASE2], ["@absent", None, "", 0, BASE.upper(), [BASE]])),
                       ("plan_review_binding", record())]:
        if not (isinstance(value, str) and value == "@absent"):
            it[key] = value
    return it


def feedback(bundle_id):
    lines = ["# Review feedback", ""]
    status = pick(["REVISE", "REVISE", "REVISE", "BLOCK", "APPROVE"], [None, "revise", "REVISED"])
    if status is not None:
        lines.append(rnd.choice(["Status: ", "Status:", "Status:  "]) + status)
    wid = pick(["w", "w", "w", None], ["W", "wi-2", "w ", "ԝ"])
    if wid is not None:
        lines.append("Work item: " + wid)
    rbid = pick([None, bundle_id, bundle_id], [B, A, (bundle_id or B).upper()])
    if rbid is not None:
        lines.append("Reviewed bundle ID: " + rbid)
    rbase = pick([None, BASE, BASE], [BASE2, BASE.upper()])
    if rbase is not None:
        lines.append("Reviewed base commit: " + rbase)
    rc = pick([A, A, A, B, None], [A.upper(), A[:-1]])
    if rc is not None:
        lines.append(rnd.choice(["Reviewed review_content_id: ", "review_content_id: ", "Review content ID: ",
                                 "- Reviewed review_content_id: ", "`review_content_id`: "]) + rc)
        if rnd.random() < 0.05:
            lines.append("review_content_id: " + B)
    lines += ["", "## Findings", "", "- one", ""]
    text = "\n".join(lines)
    if rnd.random() < 0.05:
        text += "Status: REVISE\nreview_content_id: " + A + "\n"
    if rnd.random() < 0.05:
        text = text.replace("\n", "\r\n")
    return text


COH = {}  # the current input's coherent stage, or empty


def coherent_item():
    """An item the content binding accepts at COH's stage, one fact perturbed at a rate."""
    plan = COH["stage"] == "plan"
    it = {"work_item_id": "w", "plan_revision": 3, "base_commit": BASE,
          "governing_workflow_version": rnd.choice(["2.1", "2.2"]) if plan else "2.2",
          "phase": "REVISING_PLAN" if plan else APPLYING}
    if plan:
        it["plan_review_binding"] = {"status": "CONSUMED", "at": "t0", "published": None, "bound": None,
                                     "consumed": {"review_content_id": A, "plan_revision": 2, "legacy": False}}
    if rnd.random() < 0.4:
        other = item()
        if isinstance(other, dict) and other:
            key = rnd.choice(sorted(other))
            it[key] = other[key]
    return it


def manifest_text():
    lines = ["# Review bundle manifest", ""]
    stage = COH.get("stage") if COH and rnd.random() < 0.9 else pick(["plan", "implementation"], [None, "Plan", "impl"])
    for key, value in [("stage", stage),
                       ("work_item_id", pick(["w", "w", "w"], [None, "wi-2", "W"])),
                       ("base_commit", pick([BASE, BASE, None], [BASE2, BASE.upper()])),
                       ("plan_revision", pick(["3", None], ["x"])),
                       ("bundle_id", pick(["@self", "@self", "@self"], [None, B, B.upper()])),
                       ("review_content_id", pick([A, A, A, B], [None, A.upper()]))]:
        if value is not None:
            lines.append("%s: %s" % (key, "0" * 64 if value == "@self" else value))
    return "\n".join(lines) + "\n"


def write(path, content):
    path.parent.mkdir(parents=True, exist_ok=True)
    if isinstance(content, dict):
        path.symlink_to(content["symlink"])
    elif isinstance(content, bytes):
        path.write_bytes(content)
    else:
        with open(path, "w", encoding="utf-8", newline="") as h:
            h.write(content)


NAME_PARTS = ["a", "b.md", "files", "Z", "é", "日本", "ß", "ǅ", "a b", "-x", ".hidden", "x.MD", "ԝ", "1", "_",
              "e\u0301", "\u00e9", "ﬀ", "a\u200bb", "\U0001f600", "ab~", "MANIFEST.md.bak",
              "\udcff", "\udce9.txt", "a\udc80b", "\\udcff", "\\udce9.txt"]  # not UTF-8 / its literal escape


def entry_name():
    """A relative name, nested at a rate; some are not UTF-8 (a lone surrogate is the byte on disk), some
    are the literal text of such a name's escape (exact since #384)."""
    dirs = [rnd.choice(NAME_PARTS) + ".d" for _ in range(rnd.choice([0, 0, 0, 1, 2]))]  # never a leaf name
    return "/".join(dirs + [rnd.choice(NAME_PARTS)])


def bundle_into(d):
    """A bundle directory at `d`; returns its id (the manifest states it when generated so)."""
    inner = {"REVIEW_REQUEST.md": "# Review request\n"}
    man = manifest_text() if rnd.random() < 0.92 else None
    r = rnd.random()
    if r < 0.03:
        inner["NOTES.md"] = "bundle_id: " + B + "\n"
    elif r < 0.06:
        inner["link.md"] = {"symlink": "REVIEW_REQUEST.md"}
    elif r < 0.08:
        inner["MANIFEST.md"] = b"work_item_id: w\n\xff\n"
        man = None
    if man is not None:
        inner["MANIFEST.md"] = man
    for _ in range(rnd.choice([0, 0, 1, 2, 3])):
        inner.setdefault(entry_name(), rnd.choice(["x\n", "", "bundle_id: " + B + "\n", "é\r\n"]))
    for rel, content in inner.items():
        write(d / rel, content)
        if not isinstance(content, dict) and rnd.random() < 0.15:
            (d / rel).chmod(rnd.choice([0o755, 0o744, 0o654]))
    try:
        bid = fp.compute_bundle_id(d)[0]
    except Exception:  # noqa: BLE001
        return None
    if man is not None and "bundle_id: " + "0" * 64 in man:
        (d / "MANIFEST.md").write_text(man.replace("0" * 64, bid))
    return bid


def tree(root):
    root.mkdir(parents=True)
    bid = None
    layout = rnd.choice(["scoped", "scoped", "flat", "both", "none", "item-dir-only", "scoped-link", "scoped-file"])
    if COH and rnd.random() < 0.8:
        layout = "scoped" if COH["stage"] == "plan" else rnd.choice(["scoped", "flat"])
    if layout in ("scoped", "both"):
        bid = bundle_into(root / ".ai-review/w/current")
    if layout in ("flat", "both", "item-dir-only"):
        b2 = bundle_into(root / ".ai-review/current")
        bid = bid if layout == "both" and rnd.random() < 0.5 else b2
    if layout == "item-dir-only":
        (root / ".ai-review/w").mkdir(parents=True)
    if layout == "scoped-link":
        bid = bundle_into(root / "real")
        write(root / ".ai-review/w/current", {"symlink": "../../real"})
    if layout == "scoped-file":
        write(root / ".ai-review/w/current", "file\n")
    return bid


def make(base_dir, i):
    if fam == "applyplan":
        it = item()
        args = [it, pick(["w"], ["W", "", "wi-2", "it's"], p=0.05)]
        kwargs = {"feedback_content": feedback(rnd.choice([None, B])),
                  "publication_status": pick(["PUBLISHED_UNBOUND", "EDIT_IN_PROGRESS", "BOUND", "PUBLISHED"],
                                             [None, "", True, 1, ["PUBLISHED_UNBOUND"], {}, "CONSUMED"])}
        return "assert_apply_plan_review_feedback", args, kwargs
    root = base_dir / ("r%05d" % i)
    stage = pick(["plan", "implementation"], [None, "Plan", "plan\n", "", 1, True, ["plan"], "x"], p=0.06)
    COH.clear()
    if stage in ("plan", "implementation") and rnd.random() < 0.6:
        COH["stage"] = stage
    bid = tree(root)
    fn = rnd.choice(["_apply_review_bundle_dir", "apply_review_feedback_binding_selection",
                     "assert_apply_review_feedback_binding", "assert_apply_review_feedback_binding",
                     "_content_bound_apply_review_feedback"])
    wid = pick(["w"], ["W", "", "wi-2", "w/x"], p=0.04)
    if fn == "_apply_review_bundle_dir":
        return fn, [str(root), wid, stage], {}
    it = coherent_item() if COH else item()
    return fn, [str(root), it, wid], {"stage": stage, "feedback_content": feedback(bid)}


def py_frame(fn, args, kwargs):
    try:
        r = getattr(w, "p5b1_" + fn)(*copy.deepcopy(args), **copy.deepcopy(kwargs))
        if isinstance(r, str):
            return b"#str\n" + r.encode("utf-8", "surrogateescape")
        return b"#json\n" + json.dumps(r, sort_keys=True, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    except Exception as e:  # noqa: BLE001
        return b"#exception\n" + ("%s: %s" % (type(e).__name__, e)).encode("utf-8", "replace")


def rs_frame(fn, args, kwargs):
    req = json.dumps({"op": "pure_state." + fn, "args": args, "kwargs": kwargs}, ensure_ascii=False).encode("utf-8")
    p = subprocess.run([SHIM], input=req, capture_output=True)
    return p.stdout if p.returncode == 0 else b"#shim-exit-%d %s" % (p.returncode, p.stderr[:200])


bad, kinds = 0, {}
base = pathlib.Path(tempfile.mkdtemp(prefix="p5b1-fuzz-"))
try:
    for start in range(0, N, 500):
        batch_dir = base / ("b%05d" % start)
        batch_dir.mkdir()
        work = [make(batch_dir, i) for i in range(start, min(N, start + 500))]
        py = [py_frame(*it) for it in work]
        with ThreadPoolExecutor(8) as pool:
            rs = list(pool.map(lambda it: rs_frame(*it), work))
        for it, a, b in zip(work, py, rs):
            kind = it[0] + " " + a.split(b"\n", 1)[0].decode()
            body = a.split(b"\n", 1)[1] if b"\n" in a else b""
            if kind.endswith("#exception"):
                kind += " " + body.split(b":", 1)[0].decode()
            elif b'"raised"' in body:
                v = json.loads(body)
                kind += " raised %s %s" % (v["raised"].split(":")[0], v["binding"])
            elif kind.endswith("#json"):
                kind += " " + json.loads(body)["binding"]
            else:
                kind += " " + body.decode("utf-8", "replace")[:20]
            kinds[kind] = kinds.get(kind, 0) + 1
            if a != b:
                bad += 1
                if bad <= 8:
                    print("MISMATCH", it[0], json.dumps(it[1:], ensure_ascii=True)[:700])
                    print("  py:", a[:300])
                    print("  rs:", b[:300])
        shutil.rmtree(batch_dir)
finally:
    shutil.rmtree(base, ignore_errors=True)
print("family", fam, "n", N, "seed", seed, "mismatches", bad)
for k in sorted(kinds):
    print("  %6d %s" % (kinds[k], k))
