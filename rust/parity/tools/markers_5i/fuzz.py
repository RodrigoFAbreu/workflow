#!/usr/bin/env python3
"""Bounded differential fuzz of the slice 5i functions: Python in process (through the same parity
wrappers as the cases), Rust through the shim. Text families generate Markdown-like documents from
fragments (headings of every level and spacing, markers, narrative sentences, version lists, plan
anchors and Files paragraphs, Unicode spaces and line breaks, the characters `re.IGNORECASE`
folds); the `chars` family draws from a small alphabet of the characters every pattern's boundary
cases hinge on. Needs the debug shim (`cargo build`, or PARITY_RUST_TARGET); reads the frozen
`scripts/` (the parity oracle). Prints the mismatch count and the outcome kinds; N is at most 20,000;
wrap the run in `timeout`.
Usage: fuzz.py FAMILY N SEED   (FAMILY: doc narrative gov arf plan span chars)"""
import json, os, pathlib, random, subprocess, sys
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

CUR, HIST = ws.render_marker("CURRENT"), ws.render_marker("HISTORICAL")
BREAKS = ["\n", "\n", "\n", "\r\n", "\r", "\x0b", "\x0c", "\x1c", "\x1d", "\x1e", "\x85", "\u2028", "\u2029"]
SPACES = [" ", " ", "  ", "\t", "\u00a0", "\u3000", "\u2003", "\x1f", "\u200b", "\u180e", "\ufeff"]
FOLD = ["\u212a", "\u017f", "\u0130", "\u0131", "\u03a3", "\u03c2", "\u00df", "\u1e9e", "\uff21", "\U0001F600", "\u00e9"]
DIGITS = ["0", "5", "12", "7", "3", "\u0665", "\uff15", "\u00b2", "9" * 25]


def brk():
    return rnd.choice(BREAKS)


def sp():
    return rnd.choice(SPACES)


def heading():
    return "#" * rnd.choice([1, 1, 2, 2, 3, 3, 4, 5, 6, 6, 7]) + rnd.choice(["", " ", " ", " ", "\t", "\u00a0", "\x0b", "\u3000"]) + rnd.choice(
        ["Title", "D-Alpha", "### x", "D-Beta ", "", " ", "é", "D-Gamma child", "Old plan review"]) + rnd.choice(["", "", " "])


def marker():
    return rnd.choice([CUR, HIST, CUR, HIST, "<!--review-material-lifecycle:CURRENT-->", "<!-- review-material-lifecycle: CURRENT x -->",
                       "<!--\t review-material-lifecycle:\u00a0HISTORICAL\u3000-->", "<!-- review-material-lifecycle: THIRD -->"])


def narrative():
    verbs = ["corrected", "revised", "narrowed", "widened", "reassigned", "added"]
    v = rnd.choice(verbs)
    if rnd.random() < 0.1:
        v = v.upper() if rnd.random() < 0.5 else v.replace(rnd.choice("sieko"), rnd.choice(FOLD), 1)
    mix = rnd.random() ** 0.5
    gap1 = rnd.choice([" ", ",", ""]) + "".join(rnd.choice(["x", " ", "a", "é"] + ([".", "\n"] if mix < 0.15 else [])) for _ in range(rnd.choice([0, 1, 5, 2, 3, 8, 0, 1, 117, 118, 119, 120, 121, 125])))
    gap2 = rnd.choice([" ", ",", ""]) + "".join(rnd.choice(["y", " ", "b"] + ([".", "\n"] if mix < 0.15 else [])) for _ in range(rnd.choice([0, 1, 5, 2, 3, 8, 0, 1, 157, 158, 159, 160, 161, 165])))
    rev = rnd.choice(["revision"] * 8 + ["REVISION", "Revision", "revisions", "revisio\u0131n", "revi\u017fion", "revi\u0130sion"])
    return f"{v}{gap1} {rev}{rnd.choice([' ', '  ', '\u00a0', '\n', ' ', ' ', ''])}{rnd.choice(DIGITS)}{rnd.choice(['', 'a', ' ', '.', ' ', ' '])}{gap2} {rnd.choice(['finding', 'finding', 'FINDING', 'findings', 'f\u0131nding', 'f\u0130nding'])}"


def gov():
    form = rnd.choice(['"1", "2.1"', '"1"/"2.1"', '"1" and "2.1"', '"2.1" or "1"', '"1"and"2.1"', '"1" andy "2.1"', '"2.1","1"', 'only "2.1"',
                       '"2.1" only', 'scoped entirely to "2.1"', 'only `"2.1"`', '`"2.1"`-only', 'ONLY "2.1"', '"1"\u00a0,\u00a0"2.1"', 'only "2.1" or "1"'])
    ctxs = ["plan review", "PLAN_APPROVAL", "AWAITING_LOCAL_PLAN", "/review-plan", "/review-planner", "TWO_STAGE_PLAN_REVIEW_VERSIONS",
            "plan\u00a0review", "AWA\u0130TING_MANUAL_EXTERNAL_PLAN", "/apply-plan-review", "plan x review", "plan review", "plan review", "plan-approval", "nothing"]
    neg = rnd.choice(["", "", "", "not ", "never ", "independent ", "independently ", "knot ", "NOT ", "independents "])
    pad = lambda: rnd.choice(["", " "]) + "." * rnd.choice([0, 1, 30, 150, 190, 195, 199, 200, 201, 205])
    return f"{rnd.choice(ctxs)}{pad()}{rnd.choice(['', ' ', brk()])}{neg}{form}{pad()}{rnd.choice(['', ' ', rnd.choice(ctxs)])}"


def arf():
    ref = rnd.choice(["enter_applying_review_feedback", "`enter_applying_review_feedback`", "**enter_applying_review_feedback**", "ENTER_APPLYING_REVIEW_FEEDBACK", "enter_applying_**review**_feedback"])
    cue = rnd.choice(['"1"/"2.1" only', '"1" / "2.1"\nonly', "never needs this call", "for it at all", "not called at all", f"no `enter_applying_review_feedback` call", "no  enter_applying_review_feedback\n call",
                      "**never needs** this call", "FOR IT AT ALL"])
    qual = rnd.choice(["", "", "", " terminal", " TERMINAL", " escape", " finds phase", " legal source phase", " phase-conditional", " \u212a escape", " term\u0130nal", " already"])
    pad = lambda: "." * rnd.choice([0, 10, 100, 290, 299, 300, 301, 310])
    parts = [ref, pad(), cue, pad(), qual]
    rnd.shuffle(parts) if rnd.random() < 0.3 else None
    return " ".join(parts)


def plan():
    out = []
    for _ in range(rnd.randrange(1, 5)):
        n = rnd.choice(["1", "2", "3", "1", "\u0661", "2B", "x"])
        files = rnd.choice(["**Files:**", "- **Files:**", "-  **Files:**", "**files:**", "  **Files:**", "**Files**:", "text **Files:**"])
        spans = "".join(rnd.choice(["`a.py`", "`src/b.py:12`", "`c.py#L3-L9`", "`https://x`", "`/abs`", "`1.2.3`", "`*.py`", "`a b`", "`./d.py`", "`..`", "`~/x`", "``", "` `", "`a.py:1:2`",
                                    "`é.py`", "`x`", "`.`", "`\u2026`", "`a:\u0661`", "`1:2`", "text", " "]) + rnd.choice([", ", " ", "", "\n", "\n\n", brk()]) for _ in range(rnd.randrange(0, 5)))
        open_tag = rnd.choice([f"<!-- CP{n} -->", f"<!--  CP{n}  -->", f"<!-- CP{n} -->", f"<!--\nCP{n}\n-->"])
        close_tag = rnd.choice([f"<!-- /CP{n} -->", f"<!-- /CP{n} -->", f"<!-- /CP{n} -->", "", f"<!-- CP{n} -->", f"<!-- /CP1 -->"])
        out.append(f"{open_tag}{rnd.choice(['', 'Title', brk()])}{brk()}{files} {spans}{brk()}{rnd.choice(['', brk(), 'rest'])}{close_tag}{brk()}")
    return "".join(out)


def span():
    parts = [rnd.choice(["a", "b.py", "dir/", "..", ".", "./", "~", "/", "1", "1.2", "http", "://", "x://y", ":", "#L", "-", "L", "*", "?", "[", "{", "<", "(", "\u2026", "é", "\u0661", "\uff11", " ", "\t", "\u00a0", "\x1f", "\u200b", "+", "_", "\n", "9" * 20])
             for _ in range(rnd.randrange(0, 9))]
    return "".join(parts)


def doc_text():
    parts = []
    for _ in range(rnd.randrange(0, 9)):
        r = rnd.random()
        if r < 0.45:
            parts.append(heading() + brk())
        elif r < 0.7:
            parts.append(marker() + brk())
        elif r < 0.78:
            parts.append(narrative() + brk())
        elif r < 0.85:
            parts.append(rnd.choice(["", " ", "\t", "\u00a0", "text", "É２"]) + brk())
        else:
            parts.append(sp() + rnd.choice(["text", marker(), heading()]) + brk())
    t = "".join(parts)
    return t[: rnd.randrange(len(t) + 1)] if rnd.random() < 0.1 else t


def chars_text():
    alphabet = list("#<!->/ :CURENTHISOLAK\n.rvsonfidg\"12,\u00a0") + FOLD + SPACES[:5] + BREAKS[:6] + ["`", "*", "_"]
    return "".join(rnd.choice(alphabet) for _ in range(rnd.randrange(0, 60)))


def wrong():
    return rnd.choice([None, 5, True, ["a"], {"a": 1}, 0, []])


def doc_args():
    t = doc_text() if rnd.random() < 0.97 else wrong()
    n = len(ws.parse_markdown_units(t)) if isinstance(t, str) else 0
    names = rnd.choice([["### D-Alpha"], ["D-Beta", "D-Gamma child"], ["### D-Alpha", "### D-Alpha"], [""], ["#"], ["D-G", "D-Gamma", "D-Gamma child"], ["Title", "Old plan review"], [" "], "Title", {"D-Alpha": 1}, ["###", "x"]])
    which = rnd.choice(["doc"] + (list(range(n)) if n else []))
    fn = rnd.choice(["parse_markdown_units", "document_level_unit", "check_marker_presence_whole_document", "_first_nonblank_line", "_historical_spans", "find_forbidden_narrative",
                     "parse_marker", "unit_state", "check_narrative_content", "find_named_top_level_units", "check_marker_presence_plan_sections", "mark_missing_units_current",
                     "find_governing_version_occurrences", "find_applying_review_feedback_version_claims", "_strip_markdown_emphasis", "plan_named_paths", "_line_number_at"])
    if fn in ("unit_state", "check_narrative_content"):
        return fn, [t if isinstance(t, str) else "x", which], {}
    if fn in ("find_named_top_level_units", "check_marker_presence_plan_sections", "mark_missing_units_current"):
        return fn, [t, names], {}
    if fn in ("find_governing_version_occurrences",):
        return fn, [rnd.choice(["doc.md", "WORKFLOW_V2_AUDIT.md", "a/b/doc.md", "", 5]), t], {}
    if fn == "find_applying_review_feedback_version_claims":
        return fn, ["doc.md", t], {}
    if fn == "_line_number_at":
        return fn, [t, rnd.choice([None, 0, 3, -2, 1000, True, rnd.randrange(0, 50)])], {}
    return fn, [t], {}


def make():
    if fam == "doc":
        return doc_args()
    if fam == "chars":
        t = chars_text()
        fn = rnd.choice(["parse_marker", "find_forbidden_narrative", "parse_markdown_units", "find_governing_version_occurrences", "find_applying_review_feedback_version_claims", "_first_nonblank_line", "_files_paragraph_path", "plan_named_paths", "_historical_spans"])
        return fn, (["doc.md", t] if fn.startswith("find_") and "claims" in fn or fn == "find_governing_version_occurrences" else [t]), {}
    if fam == "narrative":
        t = "".join(rnd.choice([narrative(), narrative(), " ", ". ", "\n", "revised", "finding"]) for _ in range(rnd.randrange(1, 4)))
        return "find_forbidden_narrative", [t], {}
    if fam == "gov":
        t = "".join(rnd.choice([gov(), gov(), brk(), heading() + brk(), marker() + brk()]) for _ in range(rnd.randrange(1, 4)))
        return "find_governing_version_occurrences", [rnd.choice(["doc.md", "doc.md", "WORKFLOW_V2_AUDIT.md"]), t], {}
    if fam == "arf":
        t = "".join(rnd.choice([arf(), arf(), brk(), ". "]) for _ in range(rnd.randrange(1, 4)))
        return "find_applying_review_feedback_version_claims", ["doc.md", t], {}
    if fam == "plan":
        return rnd.choice(["plan_named_paths", "plan_files_advisory"]), None, {}
    if fam == "span":
        return "_files_paragraph_path", [span()], {}
    raise SystemExit("unknown family")


def py_frame(fn, args, kwargs):
    wrapped = fn in {"parse_markdown_units", "document_level_unit", "unit_state", "find_named_top_level_units", "check_narrative_content", "find_governing_version_occurrences",
                     "sweep_governing_version_enumeration", "find_applying_review_feedback_version_claims", "sweep_applying_review_feedback_version_claims"}
    f = getattr(w, "ps7_" + fn) if wrapped else getattr(ws, fn)
    try:
        r = f(*args, **kwargs)
        if isinstance(r, str):
            return b"#str\n" + r.encode("utf-8")
        return b"#json\n" + json.dumps(r, sort_keys=True, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    except Exception as e:
        return b"#exception\n" + ("%s: %s" % (type(e).__name__, e)).encode("utf-8", "replace")


def rs_frame(fn, args, kwargs):
    req = json.dumps({"op": "pure_state." + fn, "args": args, "kwargs": kwargs}, ensure_ascii=False).encode("utf-8", "surrogatepass")
    p = subprocess.run([SHIM], input=req, capture_output=True)
    return p.stdout if p.returncode == 0 else b"#shim-exit-%d %s" % (p.returncode, p.stderr[:200])


work = []
while len(work) < N:
    fn, args, kwargs = make()
    if fam == "plan":
        t = plan()
        if fn == "plan_files_advisory":
            args = [t, {"checkpoints": [{"id": rnd.choice(["CP1", "CP2", "CP3", "CP\u0661", "CP2B", "CPx"])} for _ in range(rnd.randrange(0, 4))]}]
        else:
            args = [t]
    work.append((fn, args, kwargs))


def one(item):
    fn, args, kwargs = item
    a, b = py_frame(fn, args, kwargs), rs_frame(fn, args, kwargs)
    return item, a, b


bad = 0
kinds = {}
with ThreadPoolExecutor(8) as pool:
    for item, a, b in pool.map(one, work):
        kinds[a.split(b"\n", 1)[0].decode()] = kinds.get(a.split(b"\n", 1)[0].decode(), 0) + 1
        if a != b:
            bad += 1
            if bad <= 8:
                print("MISMATCH", item[0], json.dumps(item[1], ensure_ascii=True)[:600])
                print("  py:", a[:300])
                print("  rs:", b[:300])
print("family", fam, "n", N, "seed", seed, "mismatches", bad, "kinds", kinds)
