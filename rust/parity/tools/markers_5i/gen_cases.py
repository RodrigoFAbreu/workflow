#!/usr/bin/env python3
"""Writes the `ps5i-*` function cases of slice 5i (the marker and narrative parser, the sweeps and
the early plan checks of `workflow_state.py`) into CASESDIR: `case.json` only; `parity.py record`
writes `expected/`. Deterministic: the same inputs give byte-identical cases. It reads the
frozen `scripts/` to pick valid unit indexes and nothing else.
Usage: gen_cases.py CASESDIR"""
import json, pathlib, shutil, sys

REPO = pathlib.Path(__file__).resolve().parents[4]
sys.path.append(str(REPO / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
sys.path[:0] = [str(frozen_scripts())]
sys.dont_write_bytecode = True
import workflow_state as ws

SHIM = ["{RUST_TARGET}/workflow-core-parity-shim"]
CASES = {}
# Cases whose input holds a float (or NaN) in a JSON file the function reads: Python reads it, the
# Rust reader refuses it (DIV-FLOAT, D-007); `parity.py record-rust` pins the Rust answer.
DIV_FLOAT = {
    "ps5i-assert-plan-artifact-declaration-coverage-pin-registry-float",
    "ps5i-assert-plan-artifact-declaration-coverage-pin-registry-nan",
    "ps5i-assert-plan-checkpoint-anchors-pin-registry-float",
    "ps5i-assert-plan-checkpoint-anchors-pin-registry-nan",
    "ps5i-plan-early-check-work-item-loaded-float",
}

CUR = ws.render_marker("CURRENT")
HIST = ws.render_marker("HISTORICAL")


def add(fn, label, args=(), kwargs=None, repo=None, python=None, desc=None):
    """One case: `fn` is the function's name; a wrapper (`ps7_` prefix) is used where the result is an
    object, else the function itself."""
    wrapped = fn in WRAPPED
    base = fn[len("key_order_of_"):] if fn.startswith("key_order_of_") else fn
    py = python or (("parity_wrappers.ps7_" + fn) if wrapped else "workflow_state." + fn)
    cid = "ps5i-" + fn.strip("_").replace("_", "-") + "-" + label
    assert cid not in CASES, cid
    case = {
        "id": cid, "kind": "function", "description": desc or label,
        "function": {"python": py, "rust_op": "pure_state." + fn, "rust_shim": SHIM},
        "args": list(args), "kwargs": kwargs or {}, "env": {}, "normalize": [], "cwd_tree": False,
    }
    if repo is not None:
        case["repo"] = repo
    if cid in DIV_FLOAT:
        case["defect"] = "DIV-FLOAT"
    CASES[cid] = case


WRAPPED = {
    "parse_markdown_units", "document_level_unit", "unit_state", "find_named_top_level_units",
    "key_order_of_find_named_top_level_units", "check_narrative_content",
    "find_governing_version_occurrences", "sweep_governing_version_enumeration",
    "find_applying_review_feedback_version_claims", "sweep_applying_review_feedback_version_claims",
    "key_order_of_plan_named_paths", "_plan_early_check_work_item", "assert_plan_checkpoint_anchors",
    "assert_plan_governing_version_sweep", "assert_plan_artifact_declaration_coverage",
}

WRONG = [("none", None), ("int", 5), ("true", True), ("list", ["a"]), ("dict", {"a": 1}), ("zero", 0), ("empty-list", [])]


# ------------------------------------------------------------------------------------------ render/parse
for label, state in [("current", "CURRENT"), ("historical", "HISTORICAL"), ("lower", "current"), ("empty", ""),
                     ("weird", "WEIRD"), ("padded", "CURRENT "), ("quote", "it's"), ("dquote", 'say "hi"'),
                     ("both-quotes", "it's \"x\""), ("newline", "a\nb"), ("unicode", "É２\U0001F600"),
                     ("none", None), ("true", True), ("false", False), ("zero", 0), ("one", 1), ("neg", -1),
                     ("big", 10 ** 30), ("list", ["CURRENT"]), ("empty-list", []), ("dict", {"a": 1}),
                     ("nested", [[1, {"x": None}]]), ("backslash", "a\\b"), ("tab", "\t"), ("nul", "\x00"),
                     ("nbsp", "\u00a0"), ("emoji-list", ["\U0001F600", "x"]), ("long", "x" * 70)]:
    add("render_marker", label, [state])

MARKERS = [
    ("current", CUR), ("historical", HIST), ("empty", ""), ("prose", "no marker in this text at all"),
    ("twice", HIST + "\n" + HIST), ("current-and-historical", CUR + HIST), ("prose-around", f"Some heading\n\n{HIST}\n\nBody."),
    ("no-spaces", "<!--review-material-lifecycle:CURRENT-->"), ("many-spaces", "<!--   review-material-lifecycle:    HISTORICAL   -->"),
    ("tabs-newlines", "<!--\t\nreview-material-lifecycle:\r\nCURRENT\x0b-->"), ("unicode-spaces", "<!--\u00a0review-material-lifecycle:\u3000CURRENT\u2028-->"),
    ("separators-1c", "<!--\x1creview-material-lifecycle:\x1fCURRENT\x1d-->"), ("zero-width", "<!--\u200breview-material-lifecycle: CURRENT -->"),
    ("truncated", "<!-- review-material-lifecycle: HISTORICAL -"), ("truncated-2", "<!-- review-material-lifecycle: HISTORICAL --"),
    ("historically", "<!-- review-material-lifecycle: HISTORICALLY -->"), ("third", "<!-- review-material-lifecycle: THIRD_STATE -->"),
    ("lowercase-state", "<!-- review-material-lifecycle: current -->"), ("uppercase-key", "<!-- REVIEW-MATERIAL-LIFECYCLE: CURRENT -->"),
    ("no-colon", "<!-- review-material-lifecycle CURRENT -->"), ("space-before-colon", "<!-- review-material-lifecycle : CURRENT -->"),
    ("no-open-space", "<!- review-material-lifecycle: CURRENT -->"), ("close-space", "<!-- review-material-lifecycle: CURRENT -- >"),
    ("current-trailer", "<!-- review-material-lifecycle: CURRENT x -->"), ("overlap", "<!-- <!-- review-material-lifecycle: CURRENT -->"),
    ("overlap-close", "<!-- review-material-lifecycle: CURRENT --> -->"), ("two-overlapping-open", "<!-- review-material-lifecycle: <!-- review-material-lifecycle: CURRENT -->"),
    ("three", CUR * 3), ("embedded-comment", "<!-- a --> " + CUR + " <!-- b -->"), ("fullwidth", "<!-- review-material-lifecycle: ＣＵＲＲＥＮＴ -->"),
    ("kelvin-key", "<!-- review-material-lifecycle: CURRENT -->".replace("k", "\u212a")), ("dotless", "<!-- revıew-material-lifecycle: CURRENT -->"),
    ("newline-in-key", "<!-- review-material-\nlifecycle: CURRENT -->"), ("html-escaped", "&lt;!-- review-material-lifecycle: CURRENT --&gt;"),
    ("crlf", "# Title\r\n\r\n" + CUR + "\r\n"), ("lone-open", "<!--"), ("only-open-space", "<!-- "),
    ("marker-then-truncated", CUR + "<!-- review-material-lifecycle: CURRENT"), ("truncated-then-marker", "<!-- review-material-lifecycle: CURRENT" + HIST),
    ("long-prose", ("filler " * 200) + HIST + (" filler" * 200)), ("unicode-prose", "É２\U0001F600 " + CUR + " ñ"),
    ("state-uppercase-i", "<!-- review-material-lifecycle: HISTORİCAL -->"),
]
for label, text in MARKERS:
    add("parse_marker", label, [text])
for label, v in WRONG:
    add("parse_marker", "wrong-" + label, [v])

# ------------------------------------------------------------------------------------------ documents
def doc(*parts):
    return "".join(parts)


D = {
    "empty": "", "blank": "\n\n\n", "no-heading": "just prose\nmore prose\n", "title-only": "# Title\n", "title-no-nl": "# Title",
    "title-marker": f"# Title\n\n{CUR}\n\nIntro.\n", "title-marker-hist": f"# Title\n\n{HIST}\n\nIntro.\n",
    "title-marker-late": f"# Title\n\nIntro line.\n\n{CUR}\n", "title-marker-direct": f"# Title\n{CUR}\nIntro.\n",
    "title-marker-same-line": f"# Title {CUR}\n\nIntro.\n",
    "title-sub": f"# T\n\n{CUR}\n\nintro\n\n## S1\n\nbody\n\n## S2\n\n{HIST}\n\nold\n",
    "two-roots": f"# A\n\ntext\n\n# B\n\n{CUR}\ntext\n", "two-roots-preamble": f"pre\n\n# A\n\n{CUR}\n\n# B\n\nb\n",
    "preamble-only-subs": f"preamble line\n\n## A\n\n{CUR}\n\n## B\n\nb\n", "subs-no-title": "## A\n\na\n\n## B\n\nb\n",
    "levels-skip": "# A\n### C\n## B\n#### D\n##### E\n###### F\n", "deep-nesting": "# 1\n## 2\n### 3\n#### 4\n##### 5\n###### 6\n# 7\n",
    "h7": "####### seven\n", "h6": "###### six\n", "h7-then-h1": "####### no\n# yes\n", "hash-only": "#\n", "hash-space": "# \n",
    "hash-space-no-nl": "# ", "hash-tab": "#\tTabbed\n", "hash-nbsp": "#\u00a0Nbsp\n", "no-space": "#NoSpace\n",
    "hash-crlf": "#\r\n", "hash-cr": "#\r", "hash-lf-lf": "#\n\n", "hash-crlf-title": "#\r\n# T\r\n", "hash-then-cr-heading": "# A\r# B\r\n",
    "hash-vt": "#\x0bVT\n", "hash-ff": "#\x0cFF title\n", "hash-1f": "#\x1fUS title\n", "hash-ideographic": "#\u3000Wide\n",
    "hash-zero-width": "#\u200bZW\n", "hash-ls": "#\u2028LS title\n", "hash-then-ls-heading": "# A\u2028# B\n",
    "heading-trailing-space": "#  Spaced heading  \n", "heading-trailing-nbsp": "# Heading\u00a0\u00a0\n", "heading-inner-hashes": "# a # b ##\n",
    "heading-crlf": "# Title\r\n\r\ntext\r\n## Sub\r\n\r\nmore\r\n", "heading-cr": "# Title\r\rtext\r## Sub\rmore\r",
    "heading-nel": "# Title\x85text\x85## Sub\x85more", "heading-ps": "# Title\u2029## Sub\u2029more\u2029",
    "heading-fs": "# A\x1c## B\x1d### C\x1e#### D", "heading-vt-break": "text\x0b# Not-a-heading-start\n", "heading-after-ff": "a\x0c# H\n",
    "heading-indented": "  # Indented\n", "heading-tab-indented": "\t# Tabbed\n", "heading-in-code": "```\n# not really\n```\n",
    "setext": "Title\n=====\n\ntext\n", "heading-unicode": "# É２ \U0001F600 head\n\ntext É\n", "heading-eof": "text\n## Last",
    "heading-eof-marker": f"## Last\n{CUR}", "heading-eof-marker-nl": f"## Last\n{CUR}\n", "blank-lines-before-marker": f"## S\n\n\n\n{CUR}\n\nx\n",
    "marker-after-text": f"## S\nsome text\n{CUR}\n", "marker-then-text": f"## S\n{HIST}\ntext\n", "marker-ws-line": f"## S\n   \t \n{HIST}\n",
    "marker-nbsp-line": f"## S\n\u00a0\n{HIST}\n", "marker-indented": f"## S\n   {CUR}\n", "marker-trailing-text": f"## S\n{CUR} trailing\n",
    "marker-two-in-first": f"## S\n{CUR}{HIST}\n", "marker-in-child-only": f"## P\n\ntext\n\n### C\n\n{HIST}\n\nold\n",
    "marker-in-parent-and-child": f"## P\n\n{CUR}\n\ntext\n\n### C\n\n{HIST}\n\nold\n", "sibling-markers": f"## A\n\n{CUR}\n\n## B\n\n{HIST}\n\n## C\n\nplain\n",
    "heading-with-marker-text": f"## D-Named {CUR}\n\nbody\n", "full-vs-own": "# T\n\nt\n\n## A\n\na\n\n### A1\n\na1\n\n## B\n\nb\n",
    "doc-multi-root-lvl2": f"## One\n\n{CUR}\n\n## Two\n\n{HIST}\n\n### Child\n\nx\n", "root-then-lower-root": "## A\n\na\n\n# B\n\nb\n",
    "d-plan": f"# Plan\n\n### D-Alpha\n\n{CUR}\n\nalpha\n\n### D-Beta\n\nbeta\n\n### D-Gamma\n\n{HIST}\n\ngamma\n\n#### D-Gamma child\n\nc\n",
    "heading-start-line": "text\n\n\n## A\n\nx\n\n## B\n",
}
doc_labels = list(D)

for label, text in D.items():
    add("parse_markdown_units", label, [text])
    add("document_level_unit", label, [text])
    add("check_marker_presence_whole_document", label, [text])
    n = len(ws.parse_markdown_units(text))
    for which in sorted({0, 1, 2, n - 1} & set(range(n))) if n else []:
        add("unit_state", f"{label}-{which}", [text, which])
    add("unit_state", f"{label}-doc", [text, "doc"])
    for which in sorted({0, 1, n - 1} & set(range(n))) if n else []:
        add("check_narrative_content", f"{label}-{which}", [text, which])
    add("check_narrative_content", f"{label}-doc", [text, "doc"])
for label, v in WRONG:
    for fn in ("parse_markdown_units", "document_level_unit", "check_marker_presence_whole_document", "_first_nonblank_line"):
        add(fn, "wrong-" + label, [v])

FIRST = {
    "empty": "", "blank": "  \n\t\n", "plain": "first\nsecond", "leading-blank": "\n\n  \nfirst\nsecond", "nbsp-only": "\u00a0\n x",
    "ws-line-then-text": "   \nline two\n", "cr": "\rtext\r", "crlf": "\r\n\r\nx\r\n", "vt": "\x0b\x0bx\x0b", "ff": "\x0c\x0cx",
    "fs-gs-rs": "\x1c\x1d\x1e x \x1e", "nel": "\x85\x85x", "ls-ps": "\u2028\u2029x\u2028", "1f-is-space": "\x1fx\n", "tab-indent": "\tx\ny",
    "marker-first": CUR + "\nrest", "unicode": "\n É２ \n", "zwsp-line": "\u200b\nx", "ideographic-space-line": "\u3000\nx", "no-trailing-nl": "x",
    "keeps-indent": "   x   \ny", "us-only-line": "\x1f\x1f\nx", "us-then-text": "\x1f\n\x1f\n  x\n", "rust-trim-differs": "\x1f \n\t\x1f\nq", "text-only-nel": "a\x85b", "long": "\n" * 50 + "x",
}
for label, text in FIRST.items():
    add("_first_nonblank_line", label, [text])

# ------------------------------------------------------------------------------------------ named units
NAMES = {
    "d-alpha": ["### D-Alpha"], "bare": ["D-Beta"], "two": ["### D-Alpha", "### D-Beta"], "missing": ["### D-Nope"],
    "all": ["### D-Alpha", "### D-Beta", "### D-Gamma", "### D-Nope"], "dup": ["### D-Alpha", "### D-Alpha"],
    "prefix": ["### D-"], "overlap": ["D-Gamma", "D-Gamma child", "D-G"], "empty-list": [], "empty-name": [""], "hashes-only": ["###"],
    "hash-then-ws": ["#   D-Alpha  "], "inner-hash": ["### D-#Alpha"], "case": ["### d-alpha"], "unicode": ["É"], "ws-name": [" "],
    "str-names": "D-Alpha", "dict-names": {"D-Alpha": 1, "D-Beta": 2}, "int-names": 5, "none-names": None, "true-names": True,
    "int-member": [5], "none-member": [None], "list-member": [["D-Alpha"]], "dict-member": [{}], "mixed": ["### D-Alpha", 3], "bool-member": [False],
}
NAMED_DOCS = {
    k: D[k] for k in ("d-plan", "doc-multi-root-lvl2", "title-sub", "empty", "subs-no-title", "no-heading", "sibling-markers")
}
NAMED_DOCS["names-doc"] = (f"# T\n\n### D-Alpha\n\n{CUR}\n\nx\n\n### D-Beta\n\ny\n\n## D-Alpha duplicate\n\nz\n\n### D-Gamma\n\n{HIST}\n\n#### D-Gamma child\n\nq\n\n### É word\n")
NAMED_DOCS["names-doc-no-trailing"] = "### D-Alpha\n### D-Beta"
NAMED_DOCS["names-unterminated-heading"] = "text\n### D-Alpha"
NAMED_DOCS["names-same-start"] = "### D-Gamma child\n\nx\n\n### D-Gamma\n\ny\n"
for dlabel, text in NAMED_DOCS.items():
    for nlabel, names in NAMES.items():
        if dlabel not in ("names-doc", "d-plan") and nlabel not in ("d-alpha", "all", "empty-list", "str-names"):
            continue
        add("find_named_top_level_units", f"{dlabel}-{nlabel}", [text, names])
        add("check_marker_presence_plan_sections", f"{dlabel}-{nlabel}", [text, names])
        add("mark_missing_units_current", f"{dlabel}-{nlabel}", [text, names])
for nlabel in ("all", "dup", "overlap", "prefix", "two", "empty-name", "str-names", "dict-names"):
    add("key_order_of_find_named_top_level_units", nlabel, [NAMED_DOCS["names-doc"], NAMES[nlabel]])
for label, v in WRONG:
    add("find_named_top_level_units", "wrong-text-" + label, [v, ["### D-Alpha"]])
    add("check_marker_presence_plan_sections", "wrong-text-" + label, [v, ["### D-Alpha"]])
    add("mark_missing_units_current", "wrong-text-" + label, [v, ["### D-Alpha"]])
add("mark_missing_units_current", "idempotent-input", [ws.mark_missing_units_current(NAMED_DOCS["names-doc"], NAMES["all"]), NAMES["all"]])
add("mark_missing_units_current", "heading-eof-no-newline", ["### D-Alpha", ["### D-Alpha"]])
add("mark_missing_units_current", "crlf-doc", ["# T\r\n\r\n### D-Alpha\r\n\r\nx\r\n### D-Beta\r\ny\r\n", ["### D-Alpha", "### D-Beta"]])
add("mark_missing_units_current", "nel-doc", ["### D-Alpha\x85x\x85### D-Beta\x85y", ["### D-Alpha", "### D-Beta"]])
add("mark_missing_units_current", "same-unit-two-names", ["### D-Gamma child\n\nx\n", ["D-Gamma", "D-Gamma child"]])
add("mark_missing_units_current", "same-unit-three-names", ["### D-Gamma child\n\nx\n\n### D-Gamma two\n", ["D-Gamma", "D-Gamma child", "D-Gamma two"]])
add("mark_missing_units_current", "reverse-order-names", [NAMED_DOCS["names-doc"], ["### D-Gamma", "### D-Beta", "### D-Alpha"]])

# ------------------------------------------------------------------------------------------ narrative
NARR = {}
WORDS = ["corrected", "revised", "narrowed", "widened", "reassigned", "added"]
for w in WORDS:
    NARR["verb-" + w] = f"We {w} the scope at revision 3, closing finding F-1."
for label, text in {
    "upper": "REVISED at REVISION 12 for FINDING x", "mixed": "ReVisEd At ReViSiOn 7 FiNdInG", "kelvin": "re\u212a is not here; revised at revision 5 finding",
    "long-s": "revi\u017eed at revision 5 finding", "long-s-real": "reviſed at revision 5 finding", "long-s-finding": "revised revision 5 finding".replace("revision", "revi\u017fion"),
    "dotted-i": "revised at revi\u0130sion 5 finding".replace("\u0130", "\u0130"), "dotless-i": "revised at revision 5 f\u0131nding", "dotless-i-2": "revised at revısion 5 finding",
    "dotted-I-finding": "revised at revision 5 f\u0130nding", "fullwidth-digits": "revised at revision \uff15 finding", "arabic-digits": "revised at revision \u0665\u0666 finding",
    "mixed-digits": "revised at revision 5\u0665 finding", "nbsp-sep": "revised at revision\u00a05 finding", "tab-sep": "revised at revision\t5 finding", "nl-sep": "revised at revision\n5 finding",
    "many-spaces": "revised at revision     5 finding", "no-sep": "revised at revision5 finding", "revisions": "revised at revisions 5 finding", "revision-suffix": "revised at revision 5a finding",
    "revision-underscore": "revised at revision 5_ finding", "digit-then-dot": "revised at revision 5. finding", "digit-dot-finding": "revised at revision 5 finding.",
    "findings": "revised at revision 5 findings", "finding-prefix": "revised at revision 5 subfinding", "finding-suffix-underscore": "revised at revision 5 finding_x",
    "verb-prefix": "unrevised at revision 5 finding", "verb-suffix": "revisedly at revision 5 finding", "verb-underscore": "_revised at revision 5 finding",
    "verb-digit-prefix": "1revised at revision 5 finding", "reassigned-not-added": "reassigned at revision 1 finding", "ADDED": "ADDED at revision 1 finding",
    "dot-in-gap-1": "revised. at revision 3 finding", "dot-in-gap-2": "revised at revision 3. finding", "dot-after-number-gap": "revised at revision 3 x. finding",
    "nl-gap-1": "revised\nat revision 3 finding", "nl-gap-2": "revised at revision 3\nfinding", "cr-in-gap": "revised\rat revision 3 finding", "nel-in-gap": "revised\x85at revision 3 finding",
    "ls-in-gap": "revised\u2028at revision 3 finding", "gap-120": "revised" + "x" * 120 + " revision 3 finding".replace(" revision", " revision"),
    "gap-first-0": "revised revision 3 finding", "gap-first-exact": "revised" + "a" * 119 + " revision 3 finding", "gap-first-over": "revised" + "a" * 121 + " revision 3 finding",
    "gap-first-exact-nospace": "revised" + "a" * 120 + "revision 3 finding", "gap-second-exact": "revised revision 3" + "b" * 160 + " finding", "gap-second-over": "revised revision 3" + "b" * 161 + " finding",
    "gap-second-exact-space": "revised revision 3 " + "b" * 159 + " finding", "gap-second-0": "revised revision 3 finding",
    "two-matches": "revised at revision 1 finding A. added at revision 2 finding B.", "back-to-back": "added revision 1 finding added revision 2 finding",
    "overlapping-verbs": "added revised at revision 3 finding", "nested-verbs": "revised added revision 1 finding finding", "greedy-last-revision": "revised revision 1 and revision 2 finding",
    "greedy-last-finding": "revised revision 1 finding and finding", "revision-before-verb": "revision 3 revised finding", "no-revision": "revised the scope for finding F",
    "no-finding": "revised at revision 3", "empty": "", "unicode-gap": "revised ünïcödé \U0001F600 revision 3 émoji finding", "astral-gap": "added " + "\U0001F600" * 120 + " revision 3 finding",
    "astral-gap-over": "added " + "\U0001F600" * 125 + "revision 3 finding", "bom": "\ufeffrevised at revision 3 finding", "mid-word-start": "xrevised revision 3 finding",
    "hyphen-verb": "re-revised at revision 3 finding", "dot-verb-boundary": "text.revised at revision 3 finding", "digit-boundary-start": "5added revision 3 finding",
    "huge-number": "revised at revision " + "9" * 40 + " finding", "zero-number": "revised at revision 0 finding", "number-then-word": "revised at revision 3x finding",
    "number-letter-digit": "revised revision 3a4 finding", "finding-case-ci": "revised revision 3 FINDING", "finding-kelvin-none": "revised revision 3 finding",
    "sentence-from-docs": "The scope was narrowed at revision 4 after finding R4-001, and widened at revision 5 per finding R5-002.",
    "prose-no-hit": "Revision history: revision 3 lists finding F-1 and nothing was changed.",
}.items():
    NARR[label] = text

# exact gap lengths: `[^.\n]{0,120}` between the verb and `revision`, `[^.\n]{0,160}` between the number and `finding`
for g in (1, 2, 3, 100, 118, 119, 120, 121, 122):
    NARR[f"gap1-{g}"] = "revised" + " " + "a" * (g - 2) + " " + "revision 3 finding" if g >= 2 else "revised revision 3 finding"
for g in (1, 2, 3, 100, 158, 159, 160, 161, 162):
    NARR[f"gap2-{g}"] = "revised revision 3" + (" " + "b" * (g - 2) + " " if g >= 2 else " ") + "finding"
NARR["greedy-order-revision"] = "revised revision 1 finding " + "x " * 40 + "revision 2 " + "y " * 55 + "finding"
NARR["greedy-order-finding"] = "revised revision 1 finding and finding and finding"
NARR["revision-after-word-char"] = "revised xrevision 3 finding"
NARR["revision-after-underscore"] = "revised _revision 3 finding"
NARR["revision-after-digit"] = "revised 2revision 3 finding"
NARR["revision-after-unicode-letter"] = "revised \u00e9revision 3 finding"
NARR["revision-after-dot-gap"] = "revised .revision 3 finding"
NARR["finding-after-word-char"] = "revised revision 3 xfinding"
NARR["finding-after-underscore"] = "revised revision 3 _finding"
NARR["finding-after-hyphen"] = "revised revision 3 -finding"
NARR["gap1-newline-at-edge"] = "revised\n" + "a" * 5 + " revision 3 finding"
NARR["gap1-dot-at-edge"] = "revised." + "a" * 5 + " revision 3 finding"
NARR["gap2-newline-at-edge"] = "revised revision 3\n finding"
NARR["gap2-dot-at-edge"] = "revised revision 3. finding"
NARR["gap2-astral-160"] = "revised revision 3 " + "\U0001F600" * 158 + " finding"
NARR["gap2-astral-161"] = "revised revision 3 " + "\U0001F600" * 159 + " finding"
for label, text in NARR.items():
    add("find_forbidden_narrative", label, [text])
for label, v in WRONG:
    add("find_forbidden_narrative", "wrong-" + label, [v])

NARR_DOCS = {
    "explicit-current-hit": f"### D-X\n\n{CUR}\n\nCorrected at revision 3 finding F.\n",
    "explicit-historical-hit": f"### D-X\n\n{HIST}\n\nCorrected at revision 3 finding F.\n",
    "implicit-hit": "### D-X\n\nCorrected at revision 3 finding F.\n",
    "current-clean": f"### D-X\n\n{CUR}\n\nPlain prose.\n",
    "child-implicit-hit": f"### D-X\n\n{CUR}\n\nok\n\n#### child\n\nAdded at revision 2 finding G.\n",
    "child-explicit-hist-hit": f"### D-X\n\n{CUR}\n\nok\n\n#### child\n\n{HIST}\n\nAdded at revision 2 finding G.\n",
    "child-explicit-current-hit": f"### D-X\n\n{CUR}\n\nok\n\n#### child\n\n{CUR}\n\nAdded at revision 2 finding G.\n",
    "grandchild-implicit-hit": f"### D-X\n\n{CUR}\n\n#### c\n\ntext\n\n##### g\n\nWidened at revision 9 finding Z.\n",
    "grandchild-under-explicit-child": f"### D-X\n\n{CUR}\n\n#### c\n\n{HIST}\n\n##### g\n\nWidened at revision 9 finding Z.\n",
    "multiple-hits": f"### D-X\n\n{CUR}\n\nrevised at revision 1 finding A; added at revision 2 finding B.\n\n#### c\n\nnarrowed at revision 3 finding C.\n",
    "marker-not-first": f"### D-X\n\ntext\n\n{CUR}\n\nCorrected at revision 3 finding F.\n",
    "sibling-not-included": f"### D-X\n\n{CUR}\n\nclean\n\n### D-Y\n\nCorrected at revision 3 finding F.\n",
    "hit-in-heading-only": f"### Corrected at revision 3 finding F\n\n{CUR}\n\nclean\n",
    "nested-explicit-then-implicit": f"### D-X\n\n{CUR}\n\n#### a\n\n{CUR}\n\nclean\n\n#### b\n\nAdded revision 1 finding.\n",
    "hit-after-child-heading": f"### D-X\n\n{CUR}\n\nclean\n\n#### c\n\nclean\n\n### D-Z\n\nrevised revision 1 finding\n",
}
for label, text in NARR_DOCS.items():
    n = len(ws.parse_markdown_units(text))
    for which in sorted({0, 1} & set(range(n))):
        add("check_narrative_content", f"doc-{label}-{which}", [text, which])
    add("check_narrative_content", f"doc-{label}-doc", [text, "doc"])
    add("check_marker_presence_plan_sections", f"doc-{label}", [text, ["### D-X", "### D-Y", "### D-Z"]])

# ------------------------------------------------------------------------------------------ small helpers
for label, (text, off) in {
    "plain": ("a\nb\nc", 3), "zero": ("a\nb\nc", 0), "end": ("a\nb\nc", 5), "past-end": ("a\nb\nc", 100), "none": ("a\nb\nc", None),
    "true": ("a\nb\nc", True), "false": ("a\nb\nc", False), "neg-one": ("a\nb\nc", -1), "neg-two": ("a\nb\nc\nd", -2), "neg-huge": ("a\nb\nc", -100),
    "big": ("a\nb\nc", 10 ** 30), "neg-big": ("a\nb\nc", -10 ** 30), "str-offset": ("a\nb", "x"), "list-offset": ("a\nb", [1]), "dict-offset": ("a\nb", {}),
    "crlf": ("a\r\nb\r\nc", 6), "cr-only": ("a\rb\rc", 5), "ls-ps": ("a\u2028b\u2029c\nd", 7), "nel": ("a\x85b\nc", 4), "empty": ("", 0), "empty-none": ("", None),
    "astral": ("\U0001F600\n\U0001F600\nx", 3), "newline-at-offset": ("a\nb", 1), "newline-before-offset": ("a\nb", 2), "all-newlines": ("\n\n\n\n", 3),
    "wrong-text-none": (None, 1), "wrong-text-int": (5, 1), "wrong-text-list": (["a\n"], 1), "wrong-text-dict": ({}, None), "wrong-text-true": (True, True),
}.items():
    add("_line_number_at", label, [text, off])

for label, (off, spans) in {
    "inside": (5, [[3, 8]]), "at-start": (3, [[3, 8]]), "at-end": (8, [[3, 8]]), "before": (2, [[3, 8]]), "after": (9, [[3, 8]]), "empty-spans": (1, []),
    "second": (20, [[0, 3], [10, 30]]), "empty-range": (4, [[4, 4]]), "reversed": (4, [[8, 3]]), "negative-offset": (-1, [[-5, 0]]), "negative-start": (0, [[-1, 1]]),
    "zero-zero": (0, [[0, 0]]), "gap-between": (5, [[0, 5], [6, 9]]),
}.items():
    add("_is_allowlisted_occurrence", label, ["ignored text", off, spans])
add("_is_allowlisted_occurrence", "text-not-read", [None, 1, [[0, 3]]])
add("_is_allowlisted_occurrence", "text-int", [7, 1, [[0, 3]]])

for label, text in {**{k: v for k, v in D.items()}, **{"hist-" + k: v for k, v in NARR_DOCS.items()}}.items():
    add("_historical_spans", label, [text])
for label, v in WRONG:
    add("_historical_spans", "wrong-" + label, [v])
add("_historical_spans", "astral-offsets", [f"# \U0001F600\n\n## H\n{HIST}\n\u00e9\U0001F600 body\n\n## Next\n"])
add("_historical_spans", "crlf-offsets", [f"## H\r\n{HIST}\r\nbody\r\n## N\r\n"])
add("_historical_spans", "nel-offsets", [f"## H\x85{HIST}\x85body\x85## N\x85"])
add("_historical_spans", "heading-line-long", [f"## {'long ' * 60}\n{HIST}\n\nbody\n"])
add("_historical_spans", "child-of-historical", [f"## H\n{HIST}\nowned\n### child\nnot owned\n## next\n"])
add("_historical_spans", "last-heading-eof", [f"## H\n{HIST}"])

for label, text in {
    "none": "plain text", "star": "**bold** and *italic*", "tick": "`code` and ``double``", "underscore": "snake_case_name and __dunder__",
    "mixed": "no **`enter_applying_review_feedback`** call", "empty": "", "astral": "*\U0001F600*`x`", "only-marks": "***```", "backslash": "\\*not escaped\\*",
    "tilde": "~~strike~~ ~code~", "nbsp": "*\u00a0*", "newline": "*a*\n`b`\r\n",
}.items():
    add("_strip_markdown_emphasis", label, [text])
for label, v in WRONG:
    add("_strip_markdown_emphasis", "wrong-" + label, [v])

# ------------------------------------------------------------------------------------------ governing version
PR = "the plan review protocol"


def ctx(before=0, after=0, kw="plan review"):
    return kw


GOV = {}
FORMS = {
    "comma": '"1", "2.1"', "slash": '"1"/"2.1"', "and": '"1" and "2.1"', "or": '"1" or "2.1"', "swapped-comma": '"2.1", "1"',
    "swapped-and": '"2.1" and "1"', "swapped-or": '"2.1" or "1"', "swapped-slash": '"2.1"/"1"', "tight-and": '"1"and"2.1"', "tight-or": '"1"or"2.1"',
    "andy": '"1" andy "2.1"', "orchid": '"1" orchid "2.1"', "band": '"1" band "2.1"', "no-sep": '"1" "2.1"', "double-sep": '"1", , "2.1"', "semicolon": '"1"; "2.1"',
    "nl-sep": '"1"\n/\n"2.1"', "nbsp-sep": '"1"\u00a0,\u00a0"2.1"', "ideographic": '"1"\u3000and\u3000"2.1"', "tab-sep": '"1"\t/\t"2.1"', "ls-sep": '"1"\u2028/\u2028"2.1"',
    "upper-and": '"1" AND "2.1"', "upper-or": '"1" OR "2.1"', "dot-version": '"1", "2.10"', "wrong-quote": "'1', '2.1'", "tick": '`"1"`, `"2.1"`', "with-22": '"1", "2.1", "2.2"',
    "two": '"1", "2.1" and "1" or "2.1"', "dotless-and": '"1" \u0430nd "2.1"', "and-after-nbsp-boundary": '"1"\u00a0and\u00a0"2.1"',
    "and-digit-boundary": '"1" 2and "2.1"', "word-before-and": '"1"x and "2.1"', "under-and": '"1" _and "2.1"',
}
CTX = {
    "pr": "plan review", "pr-upper": "PLAN REVIEW", "pr-underscore": "plan_review", "pr-hyphen": "plan-review", "pr-multi": "plan \t_-review", "pr-nbsp": "plan\u00a0review",
    "pr-joined": "planreview", "pr-approval": "plan approval", "pr-approval-joined": "planapproval", "awaiting-local": "AWAITING_LOCAL_PLAN", "awaiting-manual": "AWAITING_MANUAL_EXTERNAL_PLAN",
    "awaiting-lower": "awaiting_local_plan", "awaiting-dotted-i": "AWA\u0130TING_LOCAL_PLAN", "awaiting-dotless-i": "AWA\u0131TING_LOCAL_PLAN", "awaiting-other": "AWAITING_EXTERNAL_PLAN",
    "cmd-review": "/review-plan", "cmd-review-bound": "/review-plan.", "cmd-review-word": "/review-planner", "cmd-apply": "/apply-plan-review", "cmd-apply-word": "/apply-plan-reviewer",
    "cmd-record": "/record-manual-plan-review", "cmd-record-word": "/record-manual-plan-reviews", "cmd-record-underscore": "/record-manual-plan-review_", "cmd-no-slash": "review-plan",
    "const": "TWO_STAGE_PLAN_REVIEW_VERSIONS", "const-lower": "two_stage_plan_review_versions", "const-partial": "TWO_STAGE_PLAN_REVIEW", "none": "nothing relevant here",
    "review-only": "review", "plan-only": "plan", "plan-x-review": "plan x review", "kelvin-none": "plan revie\u212a",
}
for flabel, form in FORMS.items():
    GOV[f"form-{flabel}"] = f"See the {PR} text: {form} is listed."
    GOV[f"nocontext-{flabel}"] = f"The list {form} appears here."
for clabel, cx in CTX.items():
    GOV[f"ctx-{clabel}"] = f'{cx} lists "1" and "2.1" as versions.'
    GOV[f"ctx-after-{clabel}"] = f'Versions "1" and "2.1" are named by {cx}.'
BARE = {
    "only-before": 'only "2.1"', "only-hyphen": 'only-"2.1"', "only-ticks": 'only `"2.1"`', "only-tick-left": 'only `"2.1"', "only-tick-right": 'only "2.1"`',
    "only-nbsp": 'only\u00a0"2.1"', "only-multi": 'only \t -- "2.1"'.replace("--", "-"), "only-upper": 'ONLY "2.1"', "only-mixed": 'OnLy "2.1"', "only-nospace": 'only"2.1"',
    "after-only": '"2.1" only', "after-only-hyphen": '"2.1"-only', "after-only-ticks": '`"2.1"` only', "after-only-tick-left": '`"2.1" only', "after-only-tick-right": '"2.1"` only',
    "after-only-nospace": '"2.1"only', "after-only-upper": '"2.1" ONLY', "after-only-dash-spaces": '"2.1" - - only', "scoped": 'scoped entirely to "2.1"',
    "scoped-ticks": 'scoped entirely to `"2.1"`', "scoped-upper": 'SCOPED ENTIRELY TO "2.1"', "scoped-nbsp": 'scoped entirely to\u00a0"2.1"', "scoped-nospace": 'scoped entirely to"2.1"',
    "scoped-hyphen": 'scoped entirely to-"2.1"', "scoped-double-space": 'scoped  entirely to "2.1"', "scoped-long-s": 'ſcoped entirely to "2.1"', "scoped-dotted-i": 'scoped ent\u0130rely to "2.1"',
    "scoped-dotless-i": 'scoped entırely to "2.1"', "scoped-nl": 'scoped entirely to\n"2.1"', "scoped-kelvin": 'scoped entirely to "2.1"', "only-bare": "only 2.1", "only-version-10": 'only "2.10"',
    "only-with-22": 'only "2.1" and "2.2"', "only-with-1": 'only "2.1" or "1"', "only-1-far": 'only "2.1" ' + "x" * 250 + ' "1"', "only-22-near": 'only "2.1" x "2.2"',
    "only-22-just-inside": 'only "2.1" ' + "x" * 188 + ' "2.2"', "only-22-just-outside": 'only "2.1"' + "x" * 195 + ' "2.2"', "only-1-before": '"1" before only "2.1"',
    "only-only": 'only only "2.1"', "only-after-only": 'only "2.1" only', "tick-tick": '``only "2.1"``',
}
for blabel, form in BARE.items():
    GOV[f"bare-{blabel}"] = f"In the {PR}, this is {form} for now."
    GOV[f"bare-noctx-{blabel}"] = f"Sentence with {form} here."
NEG = {
    "not": "this is not ", "never": "we never say ", "independent": "independent of ", "independently": "independently, ", "independence": "independence from ",
    "independents": "independents ", "notable": "notable ", "cannot": "cannot ", "knot": "knot ", "upper": "NOT ", "never-upper": "NEVER ", "independent-upper": "INDEPENDENT ",
    "notes": "notes ", "not-nbsp": "not\u00a0", "not-underscore": "not_", "not-hyphen": "not-", "not-dot": "not. ", "do-not": "do not ", "none": "this is ",
    "never-dotted": "n\u0130ever ", "independent-long-s": "independent", "not-far": "not " + "x" * 38, "not-at-limit": "not" + "x" * 35, "not-just-outside": "not " + "x" * 40,
    "knot-at-slice-start": "knot" + "y" * 37 + "", "ence-tail": "independenceX ", "ly-tail": "independentlyX ", "independent-then-ly": "independent ly ",
}
for nlabel, pre in NEG.items():
    GOV[f"neg-{nlabel}"] = f'The {PR}: {pre}"1", "2.1" here.'
    GOV[f"neg-bare-{nlabel}"] = f'The {PR}: {pre}only "2.1" here.'
# exact slice edges for the 40 characters before a match
for k in (36, 37, 38, 39, 40, 41, 42):
    GOV[f"neg-edge-{k}"] = "x" * 20 + "plan review " + "not" + "z" * (k - 3) + '"1", "2.1"'
    GOV[f"neg-edge-word-{k}"] = "plan review " + "y" * 5 + " " * (k - 4) + "not " + '"1", "2.1"'
for k in (37, 38):
    GOV[f"neg-slice-{k}"] = "plan review." + "not" + " " * k + '"1", "2.1"'
GOV["neg-independentence"] = f'The {PR}: independentence from "1", "2.1" here.'
GOV["neg-independent-ly"] = f'The {PR}: independently from "1", "2.1" here.'
# the plan-review context at exact distances (window = start - 200 .. end + 200)
for k in (190, 195, 198, 199, 200, 201, 202, 205):
    GOV[f"ctx-before-{k}"] = "plan review" + "." * (k - 11) + '"1", "2.1"'
    GOV[f"ctx-before-partial-{k}"] = "plan review" + "." * (k - 6) + '"1", "2.1"'
    GOV[f"ctx-after-{k}"] = '"1", "2.1"' + "." * (k - 11) + "plan review"
for k in (196, 199, 200, 201, 204):
    GOV[f"ctx-after-edge-{k}"] = '"1", "2.1"' + "." * (k - 10) + "plan review"
    GOV[f"bare-ctx-before-{k}"] = "plan review" + "." * (k - 11) + 'only "2.1"'
for label, text in {
    "line-lf": 'a\nb\nc\nplan review "1", "2.1"', "line-crlf": 'a\r\nb\r\nplan review "1", "2.1"', "line-cr": 'a\rb\rplan review "1", "2.1"',
    "line-nel": 'a\x85b\x85plan review "1", "2.1"', "line-ls": 'a\u2028plan review\n"1", "2.1"', "snippet-newlines": 'before\nplan review\n"1", "2.1"\nafter\nmore',
    "snippet-crlf": 'before\r\nplan review "1", "2.1"\r\nafter', "snippet-short": '"1", "2.1" plan review', "snippet-long": "p" * 60 + ' plan review "1", "2.1" ' + "q" * 60,
    "snippet-astral": "\U0001F600" * 30 + ' plan review "1", "2.1" ' + "\U0001F600" * 30, "empty": "", "no-match": "plain prose about plan review",
    "two-forms": 'plan review: "1", "2.1" and only "2.1" appear', "same-position-forms": 'plan review: scoped entirely to "2.1" and "1", "2.1"',
    "overlap-enum": 'plan review "1", "2.1", "1", "2.1"', "chain": 'plan review "1" and "2.1" or "1" / "2.1"', "unicode-before": "é２ " * 20 + 'plan review "1", "2.1"',
    "match-at-start": '"1", "2.1" plan review', "match-at-end": 'plan review "1", "2.1"', "only-then-enum": 'plan review only "2.1" "1", "2.1"',
}.items():
    GOV[label] = text
for label, body in {
    "hist-own": f'## Old\n{HIST}\n\nplan review "1", "2.1"\n',
    "hist-heading": f'## Old plan review "1", "2.1"\n{HIST}\n\nbody\n',
    "hist-heading-bare": f'## plan review only "2.1"\n{HIST}\n\nbody\n',
    "hist-child-outside": f'## Old\n{HIST}\n\nnothing\n### Child\n\nplan review "1", "2.1"\n',
    "hist-after": f'## Old\n{HIST}\n\nnothing\n\n## New\n\nplan review "1", "2.1"\n',
    "hist-and-current": f'## Old\n{HIST}\n\nplan review "1", "2.1"\n\n## New\n{CUR}\n\nplan review "1", "2.1"\n',
    "current-marker": f'## New\n{CUR}\n\nplan review "1", "2.1"\n',
    "hist-implicit": f'## Old\n\nplan review "1", "2.1"\n',
    "hist-last-heading-eof": f'## Old\n{HIST}\nplan review "1", "2.1"',
    "hist-bare": f'## Old\n{HIST}\n\nplan review only "2.1"\n',
    "hist-boundary-end": f'## Old\n{HIST}\n\nplan review\n## New\n"1", "2.1" plan review\n',
    "hist-astral": f'# \U0001F600\n\n## Old\n{HIST}\n\u00e9\U0001F600 plan review "1", "2.1"\n',
    "hist-crlf": f'## Old\r\n{HIST}\r\n\r\nplan review "1", "2.1"\r\n',
}.items():
    GOV[label] = body
for label, text in GOV.items():
    add("find_governing_version_occurrences", label, ["doc.md", text])
for label, path in {
    "allow-v23": "WORKFLOW_V2_3_PLAN.md", "allow-followups": "WORKFLOW_V2_3_FOLLOWUPS_PLAN.md", "allow-audit": "WORKFLOW_V2_AUDIT.md", "allow-nested": "docs/ai-workflow/WORKFLOW_V2_AUDIT.md",
    "allow-near-name": "WORKFLOW_V2_AUDIT.md.bak", "allow-case": "workflow_v2_audit.md", "allow-trailing-slash": "docs/WORKFLOW_V2_AUDIT.md/", "empty-path": "", "slash-only": "/",
    "dotted": "./a/../b.md", "unicode-path": "dócs/é.md", "backslash": "docs\\WORKFLOW_V2_AUDIT.md",
}.items():
    add("find_governing_version_occurrences", "path-" + label, [path, 'plan review "1", "2.1" lists'])
for label, v in WRONG:
    add("find_governing_version_occurrences", "wrong-path-" + label, [v, 'plan review "1", "2.1"'])
    add("find_governing_version_occurrences", "wrong-text-" + label, ["doc.md", v])
    add("find_governing_version_occurrences", "wrong-text-allowlisted-" + label, ["WORKFLOW_V2_AUDIT.md", v])
for label, allow in {
    "custom-list": ["doc.md"], "custom-empty": [], "custom-other": ["other.md"], "custom-str-sub": "my doc.md here", "custom-str-empty": "", "custom-str-exact": "doc.md",
    "custom-dict": {"doc.md": 1}, "custom-none": None, "custom-int": 5, "custom-true": True, "custom-nested": [["doc.md"]], "custom-mixed": [1, None, "doc.md"], "custom-defaults": ["WORKFLOW_V2_AUDIT.md"],
}.items():
    add("find_governing_version_occurrences", "allowlist-" + label, ["doc.md", 'plan review "1", "2.1"'], {"allowlist_whole_document": allow})
add("find_governing_version_occurrences", "allowlist-empty-name-str", ["dir/", 'plan review "1", "2.1"'], {"allowlist_whole_document": "anything"})

for label, texts in {
    "empty-dict": {}, "one": {"a.md": 'plan review "1", "2.1"'}, "two": {"a.md": 'plan review "1", "2.1"', "b.md": 'plan approval only "2.1"'},
    "allow-skips": {"WORKFLOW_V2_3_PLAN.md": 'plan review "1", "2.1"', "c.md": 'plan review "1", "2.1"'}, "order": {"z.md": 'plan review "1", "2.1"', "a.md": 'plan review "1", "2.1"'},
    "wrong-text-allow": {"WORKFLOW_V2_AUDIT.md": None, "c.md": "clean"}, "wrong-text": {"c.md": None}, "wrong-text-int": {"c.md": 5}, "wrong-text-list": {"c.md": ["x"]},
    "clean": {"a.md": "nothing", "b.md": "nothing"}, "empty-key": {"": 'plan review "1", "2.1"'}, "nested-path": {"docs/x/y.md": 'plan review "1", "2.1"'},
}.items():
    add("sweep_governing_version_enumeration", label, [texts])
for label, v in WRONG:
    add("sweep_governing_version_enumeration", "wrong-" + label, [v])
add("sweep_governing_version_enumeration", "wrong-str", ["abc"])

# ------------------------------------------------------------------------------------------ applying review feedback
REF = "enter_applying_review_feedback"
ARF = {}
CUES = {
    "v-only": '"1"/"2.1" only', "v-only-spaces": '"1"  /  "2.1"  only', "v-only-nl": '"1"\n/\n"2.1"\nonly', "v-only-nbsp": '"1"\u00a0/\u00a0"2.1"\u00a0only', "v-only-tight": '"1"/"2.1"only',
    "v-only-upper": '"1"/"2.1" ONLY', "v-only-comma": '"1", "2.1" only', "v-only-bold": '**"1"**/**"2.1"** only', "v-only-code": '`"1"`/`"2.1"` only',
    "never-needs": "never needs this call", "never-needs-upper": "Never needs this call", "never-needs-double": "never  needs this call", "never-needs-nl": "never needs\nthis call",
    "for-it": "for it at all", "for-it-upper": "FOR IT AT ALL", "for-it-extra": "for it at all, ever", "for-it-prefix": "before for it at all",
    "not-called": "not called at all", "not-called-upper": "NOT CALLED AT ALL", "not-called-partial": "not called at", "no-call": f"no {REF} call", "no-call-spaces": f"no   {REF}   call",
    "no-call-nl": f"no\n{REF}\ncall", "no-call-tight": f"no{REF}call", "no-call-half": f"no {REF}call", "no-call-half2": f"no{REF} call", "no-call-bold": f"**no** `{REF}` call",
    "no-call-bold2": f"makes **no** `{REF}` call", "no-call-upper": f"NO {REF} CALL", "no-call-nbsp": f"no\u00a0{REF}\u00a0call", "no-call-ls": f"no\u2028{REF}\u2028call",
    "none": "nothing relevant", "two-cues": f"never needs this call and for it at all", "all-cues": f'"1"/"2.1" only; never needs this call; for it at all; not called at all; no {REF} call',
    "bold-split": "n**ever needs this** call", "code-split": "for `it` at all", "dup": "for it at all for it at all", "overlap": "for it at all at all", "kelvin": "for it at all".replace("a", "a"),
}
QUAL = {
    "none": "", "terminal": " (terminal)", "terminal-upper": " TERMINAL", "escape": " escape", "phase": " phase-conditional", "finds": " finds phase", "finds-upper": " Finds Phase",
    "legal": " legal source phase", "legal-nbsp": " legal\u00a0source phase", "already": " already", "terminal-bold": " **terminal**", "terminal-split": " term**inal**", "escape-kelvin": " \u212a escape",
    "dotted-i-terminal": " term\u0130nal", "sigma": " \u03a3 escape", "far-qual": "  " + "x" * 400 + " terminal", "qual-after-far": " " * 5 + "x" * 290 + " terminal", "qual-edge": " " + "x" * 282 + " terminal",
}
for clabel, cue in CUES.items():
    ARF[f"cue-{clabel}"] = f"A claim: {cue}, about {REF}."
    ARF[f"cue-noref-{clabel}"] = f"A claim: {cue}, about nothing."
    ARF[f"cue-refafter-{clabel}"] = f"{cue} then later {REF} is named."
for qlabel, q in QUAL.items():
    ARF[f"qual-{qlabel}"] = f"A `{REF}` claim: for it at all{q}."
    ARF[f"qual-before-{qlabel}"] = f"{q.strip()} the `{REF}` command: never needs this call."
for k in (280, 290, 295, 299, 300, 301, 305, 320):
    ARF[f"ref-dist-{k}"] = REF + "." * k + " for it at all"
    ARF[f"ref-dist-after-{k}"] = "for it at all " + "." * k + REF
    ARF[f"qual-dist-{k}"] = f"{REF} for it at all " + "." * k + " terminal"
    ARF[f"qual-dist-before-{k}"] = "terminal " + "." * k + f" for it at all {REF}"
for label, text in {
    "line-numbers": "a\nb\nc\n" + f"{REF}: for it at all", "line-crlf": f"a\r\nb\r\n{REF}: for it at all", "line-cr": f"a\rb\r{REF}: for it at all", "line-markup": "*a*\n`b`\n" + f"{REF}: for it at all",
    "markup-shifts-offsets": f"**bold** `code` {REF} for it at all", "snippet-strip": f"   \t{REF} for it at all   \n", "snippet-strip-nbsp": f"\u00a0{REF} for it at all\u00a0", "empty": "",
    "two-matches": f"{REF}: for it at all.\n\n{REF}: not called at all.", "two-cues-same-pos": f"{REF} never needs this call for it at all", "astral": "\U0001F600" * 20 + f" {REF} for it at all",
    "real-row": f"| `{REF}` | a `\"2.2\"` item never needs this call for it at all |", "real-correct": f"since it finds `phase` already there, {REF} makes no call", "unicode-case": f"{REF} FOR IT AT ALL",
    "ref-not-cased": f"ENTER_APPLYING_REVIEW_FEEDBACK for it at all", "ref-split-by-markup": "enter_applying_**review**_feedback for it at all", "ref-in-code": f"`{REF}` for it at all",
}.items():
    ARF[label] = text
for label, text in ARF.items():
    add("find_applying_review_feedback_version_claims", label, ["doc.md", text])
for label, path in [("int", 5), ("none", None), ("list", ["x"]), ("dict", {"a": 1}), ("true", True), ("empty", ""), ("unicode", "é.md")]:
    add("find_applying_review_feedback_version_claims", "path-" + label, [path, f"{REF} for it at all"])
for label, v in WRONG:
    add("find_applying_review_feedback_version_claims", "wrong-text-" + label, ["doc.md", v])
for label, texts in {
    "empty-dict": {}, "one": {"a.md": f"{REF} for it at all"}, "two": {"a.md": f"{REF} for it at all", "b.md": f"{REF} not called at all"}, "clean": {"a.md": "x"},
    "wrong-text": {"a.md": None}, "wrong-text-int": {"a.md": 5}, "second-wrong": {"a.md": f"{REF} for it at all", "b.md": 5}, "order": {"z.md": f"{REF} for it at all", "a.md": f"{REF} for it at all"},
}.items():
    add("sweep_applying_review_feedback_version_claims", label, [texts])
for label, v in WRONG:
    add("sweep_applying_review_feedback_version_claims", "wrong-" + label, [v])

# ------------------------------------------------------------------------------------------ files paragraphs
SPAN = {
    "plain": "a.py", "nested": "dir/sub/a.py", "dot-slash": "./a.py", "dot-slash-twice": "././a.py", "dot-slash-many": "./././x", "dot-slash-only": "./", "dot-only": ".", "dotdot": "..",
    "dotdot-rel": "../a.py", "dotdot-inner": "a/../b.py", "dotdot-name": "..hidden", "dotfile": ".gitignore", "abs": "/etc/passwd", "tilde": "~/x", "tilde-bare": "~", "tilde-user": "~user/x",
    "url": "https://example.com/x", "url-scheme-plus": "git+ssh://host/x", "url-digit-start": "1http://x", "url-no-slashes": "mailto:a@b", "url-one-slash": "http:/x", "url-ftp-upper": "FTP://x",
    "url-dash": "a-b.c+d://x", "url-underscore": "a_b://x", "url-space-first": " https://x", "url-in-name": "dir/http://x", "url-empty-scheme-rest": "x://",
    "version": "1.2.3", "version-short": "1.0", "version-big": "10.20.30.40", "version-dots": "...", "version-digit": "7", "version-trailing-dot": "1.", "version-leading-dot": ".5", "version-v": "v1.2",
    "version-unicode-digit": "\u0661.\u0662", "version-mixed-digit": "1.\u0662", "version-mixed-digit2": "\u06611.2", "version-fullwidth": "\uff11.\uff12", "version-with-letter": "1.2a", "version-dotdot": "1..2", "version-neg": "-1.2",
    "ann-line": "a.py:12", "ann-range": "a.py:12-30", "ann-gh": "a.py#L12", "ann-gh-range": "a.py#L12-L30", "ann-gh-range-bare": "a.py#L12-30", "ann-gh-range-short": "a.py#L12-3", "ann-gh-range-one": "a.py#L1-2", "ann-two": "a.py:1:2", "ann-two-range": "a.py:1-2:3-4",
    "ann-mixed": "a.py:12#L3", "ann-mixed2": "a.py#L3:12", "ann-colon-only": "a.py:", "ann-colon-letters": "a.py:ab", "ann-dash-only": "a.py:12-", "ann-range-letters": "a.py:12-x",
    "ann-gh-no-digit": "a.py#L", "ann-gh-lower": "a.py#l12", "ann-gh-range-L-nodigit": "a.py#L1-L", "ann-gh-range-LL": "a.py#L1-LL2", "ann-hash-only": "a.py#12", "ann-unicode-digits": "a.py:\u0661\u0662",
    "ann-unicode-range": "a.py:\u0661-\u0662", "ann-fullwidth": "a.py:\uff11\uff12", "ann-only": ":12", "ann-only-gh": "#L12", "ann-only-range": ":1-2", "ann-in-middle": "a:12/b.py", "ann-trailing-space": "a.py:12 ",
    "ann-leading-space": " a.py:12", "ann-space-before": "a.py :12", "ann-triple": "a.py:1-2-3", "ann-huge": "a.py:" + "9" * 50, "ann-gh-L-range-L": "a.py#L1-L2", "ann-zero": "a.py:0", "ann-colon-colon": "a.py::12",
    "ann-name-digit": "f2.py:2", "ann-then-dot": "a.py:12.", "ann-semicolon": "a.py;12", "ann-windows": "C:\\x\\y", "ann-windows-colon": "C:/x/y", "ann-windows-digit": "1:2",
    "empty": "", "space": " ", "spaces-both": "  a.py  ", "inner-space": "a b.py", "tab": "a\tb", "nbsp": "a\u00a0b", "nbsp-edge": "\u00a0a.py\u00a0", "ideographic": "a\u3000b", "nl": "a\nb", "cr": "a\rb", "ls": "a\u2028b",
    "us": "a\x1fb", "us-edge": "\x1fa.py\x1f", "us-edge-left": "\x1fa.py", "nel-edge": "\x85a.py\x85", "nbsp-edge2": "\u00a0\u2003a.py", "ann-after-strip": " a.py:12 ", "fs": "a\x1cb", "zwsp": "a\u200bb", "zwnj": "a\u200cb",
    "glob-star": "src/*.py", "glob-q": "a?.py", "bracket": "a[1].py", "bracket-close": "a].py", "brace": "a{b,c}.py", "brace-close": "a}.py", "lt": "<name>", "gt": "a>b", "paren": "f(x)", "paren-close": "f)", "ellipsis": "a\u2026b",
    "ellipsis-only": "\u2026", "dots-three": "...", "dots-three-path": ".../x", "ellipsis-ascii-path": "a/.../b", "star-md": "**bold**", "bang": "a!b.py", "hash-mid": "a#b.py", "pct": "a%20b", "at": "a@b",
    "dollar": "$HOME/x", "caret": "a^b", "plus": "a+b.py", "eq": "a=b", "comma": "a,b", "semi": "a;b", "colon-mid": "a:b.py", "pipe": "a|b", "amp": "a&b", "quote": "a'b", "dquote": 'a"b', "backslash": "a\\b", "tilde-mid": "a~b",
    "unicode": "dócs/é.py", "astral": "\U0001F600/x.py", "long": "d/" * 100 + "x.py", "func-name": "parse_marker", "dotted-ident": "workflow_state.parse_marker", "flag": "--flag", "flag-eq": "--flag=1",
    "number": "42", "number-ann": "42:3", "negative": "-5", "trailing-slash": "docs/", "double-slash": "a//b", "leading-double-slash": "//x", "dot-prefixed-dir": "./docs/", "slash-dot-slash": "a/./b",
    "env-like": "HOME", "bare-word": "README", "hidden-dir": ".github/workflows/ci.yml", "upper": "A.PY", "ann-after-dot-slash": "./a.py:3", "ann-then-url": "http://x:80",
}
for label, span in SPAN.items():
    add("_files_paragraph_path", label, [span])
for label, v in WRONG:
    add("_files_paragraph_path", "wrong-" + label, [v])

# ------------------------------------------------------------------------------------------ plan paths
def anchored(n, body):
    return f"<!-- CP{n} -->\n{body}\n<!-- /CP{n} -->\n"


FILES = {
    "plain": "**Files:** `a.py`, `b/c.py`", "bullet": "- **Files:** `a.py`", "bullet-spaces": "-  **Files:** `a.py`", "dash-no-space": "-**Files:** `a.py`", "indented": "  **Files:** `a.py`",
    "star-bullet": "* **Files:** `a.py`", "numbered": "1. **Files:** `a.py`", "lower": "**files:** `a.py`", "no-colon": "**Files** `a.py`", "colon-outside": "**Files**: `a.py`", "single-star": "*Files:* `a.py`",
    "continuation": "**Files:** `a.py`\n`b.py` second line\n`c.py`", "continuation-blank": "**Files:** `a.py`\n\n`b.py` after blank", "two-paragraphs": "**Files:** `a.py`\n\n**Files:** `b.py`",
    "other-para-first": "Intro `x.py`\n\n**Files:** `a.py`", "after-text": "text **Files:** `a.py`", "empty-files": "**Files:**", "files-no-spans": "**Files:** none", "empty-span": "**Files:** `` `b.py`",
    "ws-span": "**Files:** ` ` `a.py`", "unclosed": "**Files:** `a.py", "unclosed-then-next": "**Files:** `a.py `b.py`", "adjacent": "**Files:** `a.py``b.py`", "triple": "**Files:** ```a.py```",
    "double-tick": "**Files:** ``a.py``", "dups": "**Files:** `a.py`, `a.py`, `./a.py`", "dups-across-lines": "**Files:** `a.py`\n`a.py`\n`b.py`", "annotated": "**Files:** `a.py:12`, `b.py#L3-L9`, `a.py:99`",
    "exempt-mix": "**Files:** `https://x`, `/abs`, `~/h`, `../out`, `1.2.3`, `*.py`, `a b`, `ok.py`", "dotslash": "**Files:** `./a.py`, `././b.py`, `./`", "unicode": "**Files:** `dócs/é.py`, `\U0001F600.py`",
    "nbsp-line-blank": "**Files:** `a.py`\n\u00a0\n`b.py`", "tab-blank": "**Files:** `a.py`\n\t\n`b.py`", "ls-blank": "**Files:** `a.py`\u2028`b.py`", "nel-line": "**Files:** `a.py`\x85`b.py`",
    "crlf": "**Files:** `a.py`\r\n`b.py`\r\n\r\n`c.py`", "cr": "**Files:** `a.py`\r`b.py`", "ff-line": "**Files:** `a.py`\x0c`b.py`", "ff-break-files": "text\x0c**Files:** `a.py`", "vt-break": "**Files:** `a.py`\x0b`b.py`",
    "ws-only-line-ends": "**Files:** `a.py`\n   \n`b.py`", "bullets-inside": "**Files:**\n- `a.py`\n- `b.py`", "bullet-line-not-files": "- `a.py`", "files-then-text": "**Files:** `a.py` and prose with `b.py`",
    "line-after-heading": "## Files\n**Files:** `a.py`", "code-block": "**Files:** `a.py`\n```\n`b.py`\n```", "long-line": "**Files:** " + ", ".join(f"`f{i}.py`" for i in range(30)),
    "span-with-newline-chars": "**Files:** `a\x0bb.py`", "span-unicode-space": "**Files:** `a\u2003b.py`", "span-us": "**Files:** `a\x1fb.py`", "ann-only": "**Files:** `:12`", "star-span": "**Files:** `**x**`",
    "path-after-colon-ann": "**Files:** `x:1:2`", "double-star-files": "**Files:** **Files:** `a.py`", "files-tab": "**Files:**\t`a.py`", "files-nbsp": "**Files:**\u00a0`a.py`", "bullet-nbsp": "-\u00a0**Files:** `a.py`",
    "bom-lead": "\ufeff**Files:** `a.py`",
}
PLANS = {}
for label, body in FILES.items():
    PLANS["f-" + label] = anchored(1, "Title\n\n" + body + "\n\nrest")
extra_plans = {
    "empty": "", "no-anchors": "**Files:** `a.py`", "two-cps": anchored(1, "**Files:** `a.py`") + anchored(2, "**Files:** `b.py`, `a.py`"),
    "cp-without-files": anchored(1, "prose only") + anchored(2, "**Files:** `b.py`"), "two-spans-one-id": anchored(1, "**Files:** `a.py`") + "gap `z.py`\n" + anchored(1, "**Files:** `b.py`\n\n**Files:** `a.py`"),
    "nested-open-dropped": "<!-- CP1 -->\n**Files:** `a.py`\n<!-- CP1 -->\n<!-- /CP1 -->\n" + anchored(2, "**Files:** `b.py`"),
    "orphan-close-dropped": "<!-- /CP1 -->\n" + anchored(2, "**Files:** `b.py`"), "unterminated-dropped": "<!-- CP1 -->\n**Files:** `a.py`\n" + anchored(2, "**Files:** `b.py`"),
    "cp-order": anchored(2, "**Files:** `b.py`") + anchored(1, "**Files:** `a.py`"), "letter-id": anchored("2B", "**Files:** `b.py`") + anchored("10", "**Files:** `z.py`"),
    "unicode-digit-id": "<!-- CP\u0661 -->\n**Files:** `a.py`\n<!-- /CP\u0661 -->\n", "anchor-spaces": "<!--   CP1   -->\n**Files:** `a.py`\n<!--\n/CP1\n-->\n", "anchor-lower": "<!-- cp1 -->\n**Files:** `a.py`\n<!-- /cp1 -->\n",
    "anchor-inline": "<!-- CP1 -->**Files:** `a.py`<!-- /CP1 -->", "anchor-same-line-body": "<!-- CP1 -->\n**Files:** `a.py` <!-- /CP1 -->", "files-outside": "**Files:** `out.py`\n" + anchored(1, "**Files:** `in.py`"),
    "anchor-crlf": "<!-- CP1 -->\r\n**Files:** `a.py`\r\n<!-- /CP1 -->\r\n", "anchor-astral-before": "\U0001F600\U0001F600\n" + anchored(1, "**Files:** `a.py`"), "span-ends-at-line-break": "<!-- CP1 -->**Files:** `a.py`\n<!-- /CP1 -->",
    "id-shape-letters": "<!-- CP1AB -->\n**Files:** `a.py`\n<!-- /CP1AB -->\n", "files-in-nested-blank": anchored(1, "\n\n\n**Files:** `a.py`\n\n\n"),
    "dup-across-spans": anchored(1, "**Files:** `a.py`") + anchored(1, "**Files:** `a.py`, `c.py`"),
}
PLANS.update(extra_plans)
for label, text in PLANS.items():
    add("plan_named_paths", label, [text])
for label in ("two-cps", "cp-order", "letter-id", "two-spans-one-id", "nested-open-dropped", "orphan-close-dropped", "unterminated-dropped", "unicode-digit-id", "empty"):
    add("key_order_of_plan_named_paths", label, [PLANS[label]])
for label, v in WRONG:
    add("plan_named_paths", "wrong-" + label, [v])
    add("plan_files_advisory", "wrong-text-" + label, [v, {"checkpoints": []}])

REGS = {
    "empty": {}, "no-checkpoints": {"plan_revision": 1}, "empty-list": {"checkpoints": []}, "null": {"checkpoints": None}, "empty-dict": {"checkpoints": {}}, "empty-str": {"checkpoints": ""},
    "one-ok": {"checkpoints": [{"id": "CP1"}]}, "one-missing": {"checkpoints": [{"id": "CP9"}]}, "two-mixed": {"checkpoints": [{"id": "CP1"}, {"id": "CP9"}, {"id": "CP2"}]},
    "all-missing": {"checkpoints": [{"id": "CP7"}, {"id": "CP8"}]}, "dup-ids": {"checkpoints": [{"id": "CP9"}, {"id": "CP9"}]}, "no-id": {"checkpoints": [{}]}, "no-id-second": {"checkpoints": [{"id": "CP1"}, {"x": 1}]},
    "null-id": {"checkpoints": [{"id": None}]}, "int-id": {"checkpoints": [{"id": 5}]}, "true-id": {"checkpoints": [{"id": True}]}, "list-id": {"checkpoints": [{"id": ["CP1"]}]}, "dict-id": {"checkpoints": [{"id": {}}]},
    "str-entry": {"checkpoints": ["CP1"]}, "int-entry": {"checkpoints": [5]}, "null-entry": {"checkpoints": [None]}, "list-entry": {"checkpoints": [["id"]]}, "str-checkpoints": {"checkpoints": "CP1"},
    "int-checkpoints": {"checkpoints": 5}, "true-checkpoints": {"checkpoints": True}, "dict-checkpoints": {"checkpoints": {"CP1": {}}}, "zero-checkpoints": {"checkpoints": 0}, "false-checkpoints": {"checkpoints": False},
    "letter-id": {"checkpoints": [{"id": "CP2B"}]}, "unicode-id": {"checkpoints": [{"id": "CP\u0661"}, {"id": "É"}]}, "empty-id": {"checkpoints": [{"id": ""}]}, "extra-keys": {"checkpoints": [{"id": "CP9", "name": "n", "depends_on": []}]},
    "float-free-big": {"checkpoints": [{"id": 10 ** 30}]}, "id-astral": {"checkpoints": [{"id": "\U0001F600"}]},
}
PLAN_FOR_ADV = {"anchored": PLANS["two-cps"], "none": "", "dups": PLANS["dup-across-spans"]}
for rlabel, reg in REGS.items():
    for plabel, plan in PLAN_FOR_ADV.items():
        if plabel != "anchored" and rlabel not in ("two-mixed", "one-ok", "empty-list", "one-missing"):
            continue
        add("plan_files_advisory", f"{plabel}-{rlabel}", [plan, reg])
add("plan_files_advisory", "anchor-without-files", [PLANS["cp-without-files"], {"checkpoints": [{"id": "CP1"}, {"id": "CP2"}]}])
for label, v in [("none", None), ("int", 5), ("list", [1]), ("str", "x"), ("true", True), ("empty-list", [])]:
    add("plan_files_advisory", "wrong-registry-" + label, [PLANS["two-cps"], v])
    add("plan_size_advisory", "wrong-registry-" + label, [v])
for rlabel, reg in REGS.items():
    add("plan_size_advisory", rlabel, [reg])
for n in (0, 1, 5, 6, 7, 8, 30):
    add("plan_size_advisory", f"count-{n}", [{"checkpoints": [{"id": f"CP{i}"} for i in range(n)]}])
    add("plan_size_advisory", f"count-str-{n}", [{"checkpoints": "x" * n}])
add("plan_size_advisory", "count-dict-7", [{"checkpoints": {f"k{i}": i for i in range(7)}}])
add("plan_size_advisory", "count-dict-6", [{"checkpoints": {f"k{i}": i for i in range(6)}}])
add("plan_size_advisory", "count-str-astral-7", [{"checkpoints": "\U0001F600" * 7}])
add("plan_size_advisory", "count-big-list", [{"checkpoints": list(range(1000))}])
add("plan_size_advisory", "extra-registry-keys", [{"checkpoints": [1] * 7, "plan_revision": 3, "work_item_id": "x"}])

# ------------------------------------------------------------------------------------------ plan checks over a repository
def state_doc(items):
    return json.dumps({"active_work_item_id": next(iter(items), None), "work_items": items}, indent=2) + "\n"


def artifacts_doc(wid="wi", plan_protected=("docs/plan.md", "docs/registry.json", "docs/mapping.json"),
                  plan_excl_paths=None, plan_prefixes=None, impl=None, extra=None):
    doc = {
        "work_item_id": wid, "schema_version": 2,
        "plan_stage": {
            "protected_paths": list(plan_protected),
            "excluded_paths": plan_excl_paths if plan_excl_paths is not None else {"docs/ai-workflow/WORKFLOW_STATE.json": "state"},
            "excluded_prefixes": plan_prefixes if plan_prefixes is not None else {"docs/ai-workflow/registry/": "declarations"},
        },
        "implementation_stage": impl if impl is not None else {
            "protected_paths": {"src/a.py": "code"}, "protected_prefixes": {"src/lib/": "code"},
            "excluded_paths": {"docs/x.md": "doc"}, "excluded_prefixes": {"build/": "out"},
        },
    }
    if extra:
        doc.update(extra)
    return json.dumps(doc, indent=2) + "\n"


def item(**over):
    base = {
        "work_item_id": "wi", "work_item_type": "process", "plan_path": "docs/plan.md", "registry_path": "docs/registry.json",
        "mapping_path": "docs/mapping.json", "base_commit": "v0", "governing_workflow_version": "2.2", "phase": "PLANNING",
    }
    base.update(over)
    return {k: v for k, v in base.items() if v is not ...}


GOOD_PLAN = "# Plan (Revision 3)\n\n" + anchored(1, "**Files:** `src/a.py`, `docs/plan.md`") + anchored(2, "**Files:** `src/lib/b.py`")
GOOD_REG = {"work_item_id": "wi", "plan_revision": 3, "checkpoints": [{"id": "CP1"}, {"id": "CP2"}]}


def repo(plan=GOOD_PLAN, registry=None, state_items=None, artifacts=None, extra_files=None, state_text=None, plan_path="docs/plan.md",
         registry_path="docs/registry.json", item_over=None, no_state=False, no_artifacts=False, files_override=None):
    reg = GOOD_REG if registry is None else registry
    items = state_items if state_items is not None else {"wi": item(plan_path=plan_path, registry_path=registry_path, **(item_over or {}))}
    files = {
        "README.md": "base\n",
    }
    c1 = {}
    if plan is not None:
        c1[plan_path] = plan
    reg_text = reg if isinstance(reg, str) else json.dumps(reg, indent=2) + "\n"
    if reg is not ...:
        c1[registry_path] = reg_text
    c1["docs/mapping.json"] = json.dumps({"work_item_id": "wi"}) + "\n"
    if not no_artifacts:
        c1["docs/ai-workflow/registry/wi-artifacts.json"] = artifacts if artifacts is not None else artifacts_doc()
    if not no_state:
        c1["docs/ai-workflow/WORKFLOW_STATE.json"] = state_text if state_text is not None else state_doc(items)
    if extra_files:
        c1.update(extra_files)
    if files_override:
        c1.update(files_override)
    return {"commits": [
        {"id": "c0", "files": files, "message": "c0\n", "tag": "v0"},
        {"id": "c1", "files": c1, "message": "c1\n"},
    ], "checkout": "main"}


ASSERTS = ("assert_plan_checkpoint_anchors", "assert_plan_governing_version_sweep", "assert_plan_artifact_declaration_coverage")


def all3(label, repo_spec, kwargs=None, fns=ASSERTS, args=(".", "wi")):
    for fn in fns:
        add(fn, label, list(args), kwargs or {}, repo=repo_spec)


# baseline and gate
all3("good", repo())
for gv in ("1", "2.1", "2.2", "2.3", "", None, 2.1 if False else "2.10", ["2.2"], {"a": 1}, 5, True, 0, "3"):
    all3("gv-" + json.dumps(gv).strip('"').replace(" ", "_").replace('"', "q").replace("[", "l").replace("]", "r").replace("{", "d").replace("}", "e").replace(":", "c").replace(",", "k") or "gv-empty",
         repo(item_over={"governing_workflow_version": gv}))
all3("gv-absent", repo(item_over={"governing_workflow_version": ...}), fns=ASSERTS)
for label, st in {
    "unknown-id": {"other": item(work_item_id="other")}, "item-null": {"wi": None}, "item-list": {"wi": []}, "item-int": {"wi": 5}, "item-str": {"wi": "x"}, "item-false": {"wi": False},
    "item-empty-dict": {"wi": {}},
}.items():
    all3("state-" + label, repo(state_items=st))
all3("state-file-absent", repo(no_state=True))
for label, text in {"empty-obj": "{}\n", "list": "[]\n", "null": "null\n", "int": "5\n", "work-items-list": '{"work_items": []}\n', "work-items-null": '{"work_items": null}\n',
                    "work-items-str": '{"work_items": "x"}\n', "work-items-int": '{"work_items": 5}\n', "work-items-empty-str": '{"work_items": ""}\n', "bad-json": "{not json\n",
                    "list-nonempty": "[1]\n", "str": '"x"\n', "true": "true\n", "zero": "0\n", "empty-file": ""}.items():
    all3("statefile-" + label, repo(state_text=text))
for label in ("two-stage-bound", "two-stage-published"):
    pass
# `state` argument (only the gate reads it)
STATE_ARGS = {
    "two-stage-bound": {"work_items": {"wi": item(phase="AWAITING_LOCAL_PLAN_REVIEW", plan_review_binding={"status": "BOUND", "at": "t", "consumed": None, "published": None, "bound": {"review_content_id": "a" * 64, "bundle_id": "b" * 64, "plan_revision": 1}})}},
    "two-stage-published": {"work_items": {"wi": item(phase="AWAITING_PLAN_APPROVAL", plan_review_binding={"status": "PUBLISHED", "at": "t", "consumed": None, "published": {"review_content_id": "a" * 64, "plan_revision": 1}, "bound": None})}},
    "one-item": {"work_items": {"wi": item(governing_workflow_version="1")}}, "empty": {}, "work-items-empty": {"work_items": {}}, "list": [], "none-items": {"work_items": None},
    "unknown": {"work_items": {"x": {}}}, "item-null": {"work_items": {"wi": None}}, "gv-list": {"work_items": {"wi": {"governing_workflow_version": []}}},
    "phase-list": {"work_items": {"wi": {"governing_workflow_version": "2.2", "phase": []}}}, "phase-dict": {"work_items": {"wi": {"governing_workflow_version": "2.2", "phase": {}}}},
    "item-list": {"work_items": {"wi": []}}, "state-str": "x", "state-int": 5, "state-true": True, "state-zero": 0, "state-empty-list": [],
}
for label, st in STATE_ARGS.items():
    for allow in (False, True):
        all3(f"statearg-{label}-{'allow' if allow else 'plain'}", repo(), {"state": st, "allow_bound_regeneration": allow})
for label in ("two-stage-bound", "two-stage-published"):
    all3(f"statearg-{label}-default-flag", repo(), {"state": STATE_ARGS[label]})
    add("_plan_early_check_work_item", f"{label}-default-flag", [".", "wi"], {"state": STATE_ARGS[label]}, repo=repo())
for fn in ("_plan_early_check_work_item",):
    for label, st in STATE_ARGS.items():
        for allow in (False, True):
            add(fn, f"{label}-{'allow' if allow else 'plain'}", [".", "wi"], {"state": st, "allow_bound_regeneration": allow}, repo=repo())
    add(fn, "loaded-two-stage", [".", "wi"], repo=repo())
    add(fn, "loaded-one", [".", "wi"], repo=repo(item_over={"governing_workflow_version": "1"}))
    add(fn, "loaded-absent-state", [".", "wi"], repo=repo(no_state=True))
    add(fn, "loaded-unknown", [".", "other"], repo=repo())
    add(fn, "loaded-list-state", [".", "wi"], repo=repo(state_text="[1]\n"))
    add(fn, "loaded-corrupt", [".", "wi"], repo=repo(state_text="{bad\n"))
    add(fn, "loaded-float", [".", "wi"], repo=repo(state_text='{"work_items": {"wi": {"governing_workflow_version": "2.2", "x": 1.5}}}\n'))
# bound regeneration
READY = ("AWAITING_LOCAL_PLAN_REVIEW", "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW", "AWAITING_PLAN_APPROVAL")
H64 = "a" * 64
B64 = "b" * 64
BINDINGS = {
    "bound": {"status": "BOUND", "at": "t", "consumed": None, "published": None, "bound": {"review_content_id": H64, "bundle_id": B64, "plan_revision": 1}},
    "published": {"status": "PUBLISHED", "at": "t", "consumed": None, "published": {"review_content_id": H64, "plan_revision": 1}, "bound": None},
    "consumed": {"status": "CONSUMED", "at": "t", "consumed": {"legacy": False, "review_content_id": H64, "plan_revision": 1}, "published": None, "bound": None},
    "bound-no-fact": {"status": "BOUND", "at": "t", "consumed": None, "published": None, "bound": None},
    "bound-bad-fact": {"status": "BOUND", "at": "t", "consumed": None, "published": None, "bound": {"review_content_id": "x", "bundle_id": B64, "plan_revision": 1}},
    "short-shape": {"status": "BOUND", "review_content_id": H64, "bundle_id": "b", "plan_revision": 1},
    "bad-status": {"status": "NOPE"}, "no-status": {}, "null": None, "list": [], "str": "BOUND", "int": 5,
}
for phase in (*READY, "PLANNING", "IMPLEMENTING", None, [], {}):
    for blabel, binding in BINDINGS.items():
        if phase not in READY and blabel not in ("bound", "null"):
            continue
        ph = "phase-" + (json.dumps(phase).strip('"').replace("[", "l").replace("]", "r").replace("{", "d").replace("}", "e") if phase is not None else "none")
        for allow in (True, False):
            if not allow and blabel != "bound":
                continue
            all3(f"bind-{ph}-{blabel}-{'allow' if allow else 'plain'}", repo(item_over={"phase": phase, "plan_review_binding": binding}), {"allow_bound_regeneration": allow})
all3("bind-no-field-allow", repo(item_over={"phase": "AWAITING_PLAN_APPROVAL"}), {"allow_bound_regeneration": True})

# anchors
PIN = lambda plan, reg, base="pin": {f"{base}/docs/plan.md": plan, f"{base}/docs/registry.json": reg if isinstance(reg, str) else json.dumps(reg)}
CP_REG = lambda *ids, **kw: {"work_item_id": "wi", "plan_revision": 3, "checkpoints": [{"id": i} for i in ids], **kw}
ANCH = {
    "missing-cp2": (anchored(1, "x"), CP_REG("CP1", "CP2")), "extra-anchor-ok": (anchored(1, "x") + anchored(2, "y") + anchored(3, "z"), CP_REG("CP1", "CP2")),
    "all-missing": ("no anchors", CP_REG("CP1", "CP2")), "nested-open": ("<!-- CP1 -->\n<!-- CP1 -->\n<!-- /CP1 -->\n", CP_REG("CP1")), "orphan-close": ("<!-- /CP1 -->\n", CP_REG("CP1")),
    "unterminated": ("<!-- CP1 -->\nx\n", CP_REG("CP1")), "bad-id-shape": (anchored(1, "x"), CP_REG("cp-1")), "bad-id-shape-lower": (anchored(1, "x"), CP_REG("CP1", "cp2")),
    "id-with-suffix": (anchored("2B", "x"), CP_REG("CP2B")), "id-int": (anchored(1, "x"), {"work_item_id": "wi", "plan_revision": 3, "checkpoints": [{"id": 1}]}),
    "id-null": (anchored(1, "x"), {"work_item_id": "wi", "plan_revision": 3, "checkpoints": [{"id": None}]}), "no-checkpoints-key": (anchored(1, "x"), {"work_item_id": "wi", "plan_revision": 3}),
    "no-id-entry": (anchored(1, "x"), {"work_item_id": "wi", "plan_revision": 3, "checkpoints": [{"id": "CP1"}, {}]}),
    "no-id-entries-two": (anchored(1, "x"), {"work_item_id": "wi", "plan_revision": 3, "checkpoints": [{}, {"id": "CP1"}, {"x": 1}]}),
    "checkpoints-null": (anchored(1, "x"), {"work_item_id": "wi", "plan_revision": 3, "checkpoints": None}), "checkpoints-empty": (anchored(1, "x"), CP_REG()),
    "checkpoints-dict": (anchored(1, "x"), {"work_item_id": "wi", "plan_revision": 3, "checkpoints": {"CP1": {}}}), "checkpoints-str": (anchored(1, "x"), {"work_item_id": "wi", "plan_revision": 3, "checkpoints": "CP1"}),
    "checkpoints-int": (anchored(1, "x"), {"work_item_id": "wi", "plan_revision": 3, "checkpoints": 5}), "entry-str": (anchored(1, "x"), {"work_item_id": "wi", "plan_revision": 3, "checkpoints": ["CP1"]}),
    "entry-list": (anchored(1, "x"), {"work_item_id": "wi", "plan_revision": 3, "checkpoints": [["id"]]}), "entry-null": (anchored(1, "x"), {"work_item_id": "wi", "plan_revision": 3, "checkpoints": [None]}),
    "rev-null": (anchored(1, "x"), {"work_item_id": "wi", "plan_revision": None, "checkpoints": [{"id": "CP1"}, {"id": "CP2"}]}),
    "rev-missing": (anchored(1, "x"), {"work_item_id": "wi", "checkpoints": [{"id": "CP1"}, {"id": "CP2"}]}),
    "rev-str": (anchored(1, "x"), {"work_item_id": "wi", "plan_revision": "r3", "checkpoints": [{"id": "CP2"}]}), "rev-true": (anchored(1, "x"), {"work_item_id": "wi", "plan_revision": True, "checkpoints": [{"id": "CP2"}]}),
    "rev-zero": (anchored(1, "x"), {"work_item_id": "wi", "plan_revision": 0, "checkpoints": [{"id": "CP2"}]}), "rev-list": (anchored(1, "x"), {"work_item_id": "wi", "plan_revision": [1, "a"], "checkpoints": [{"id": "CP2"}]}),
    "rev-dict": (anchored(1, "x"), {"work_item_id": "wi", "plan_revision": {"a": [1]}, "checkpoints": [{"id": "CP2"}]}), "rev-big": (anchored(1, "x"), {"work_item_id": "wi", "plan_revision": 10 ** 30, "checkpoints": [{"id": "CP2"}]}),
    "rev-quote": (anchored(1, "x"), {"work_item_id": "wi", "plan_revision": "it's", "checkpoints": [{"id": "CP2"}]}), "ok-many": (anchored(1, "a") + anchored(2, "b") + anchored(3, "c"), CP_REG("CP1", "CP2", "CP3")),
    "ok-order": (anchored(2, "a") + anchored(1, "b"), CP_REG("CP1", "CP2")), "duplicate-ids-registry": (anchored(1, "a"), CP_REG("CP1", "CP1")), "unicode-text": ("é\U0001F600\n" + anchored(1, "x"), CP_REG("CP1")),
}
TITLE = "# Plan (Revision 3)\n\n"
for label, (plan, reg) in ANCH.items():
    all3("anchor-" + label, repo(plan=TITLE + plan, registry=reg))
    all3("anchor-pin-" + label, repo(extra_files=PIN(plan, reg)), {"pin_dir": "pin"})
for label, hist in {
    "open": [{"resolved_at_plan_revision": None}], "closed": [{"resolved_at_plan_revision": 2}], "open-missing-key": [{}], "closed-zero": [{"resolved_at_plan_revision": 0}], "two-last-open": [{"resolved_at_plan_revision": 1}, {"resolved_at_plan_revision": None}],
    "two-last-closed": [{"resolved_at_plan_revision": None}, {"resolved_at_plan_revision": 3}], "empty": [], "null": None, "str": "abc", "dict": {"a": 1}, "int": 5, "true": True, "empty-str": "", "empty-dict": {},
    "last-null": [None], "last-str": ["x"], "last-int": [5], "last-list": [[1]], "last-false": [{"resolved_at_plan_revision": False}], "dict-keyerror": {"x": 1},
}.items():
    all3("amend-" + label, repo(plan=TITLE + anchored(1, "x"), registry=CP_REG("CP1", "CP2"), item_over={"amendment_history": hist}), fns=("assert_plan_checkpoint_anchors",))
    all3("amend-ok-" + label, repo(item_over={"amendment_history": hist}), fns=("assert_plan_checkpoint_anchors",))

# pin_dir
for label, (plan, reg) in {
    "ok": (GOOD_PLAN, GOOD_REG), "missing-anchor": (anchored(1, "x"), GOOD_REG), "registry-list": (GOOD_PLAN, []), "registry-str": (GOOD_PLAN, '"x"'), "registry-null": (GOOD_PLAN, "null"),
    "registry-int": (GOOD_PLAN, "5"), "registry-bad-json": (GOOD_PLAN, "{not json"), "registry-empty": (GOOD_PLAN, ""), "registry-obj-no-rev": (GOOD_PLAN, {"checkpoints": [{"id": "CP9"}]}),
    "registry-float": (GOOD_PLAN, '{"plan_revision": 1.5, "checkpoints": []}'), "registry-trailing": (GOOD_PLAN, '{"checkpoints": []} x'), "registry-dup-keys": (GOOD_PLAN, '{"checkpoints": [], "checkpoints": [{"id": "CP9"}]}'),
    "plan-empty": ("", GOOD_REG), "registry-nan": (GOOD_PLAN, '{"x": NaN}'),
}.items():
    all3("pin-" + label, repo(extra_files=PIN(plan, reg)), {"pin_dir": "pin"})
all3("pin-missing-plan", repo(extra_files={"pin/docs/registry.json": json.dumps(GOOD_REG)}), {"pin_dir": "pin"})
all3("pin-missing-registry", repo(extra_files={"pin/docs/plan.md": GOOD_PLAN}), {"pin_dir": "pin"})
all3("pin-dir-absent", repo(), {"pin_dir": "nope"})
all3("pin-dir-is-file", repo(), {"pin_dir": "README.md"})
all3("pin-dir-dot", repo(), {"pin_dir": "."})
all3("pin-dir-null", repo(), {"pin_dir": None})
all3("pin-dir-trailing-slash", repo(extra_files=PIN(GOOD_PLAN, GOOD_REG)), {"pin_dir": "pin/"})
all3("pin-dir-dotslash", repo(extra_files=PIN(GOOD_PLAN, GOOD_REG)), {"pin_dir": "./pin"})
all3("pin-plan-is-dir", repo(extra_files={"pin/docs/plan.md/x": "y", "pin/docs/registry.json": json.dumps(GOOD_REG)}), {"pin_dir": "pin"})
# read failures in the working tree
all3("plan-non-utf8", repo(plan=None, extra_files={"docs/plan.md": {"base64": "gP8="}}))
all3("plan-crlf", repo(plan=GOOD_PLAN.replace("\n", "\r\n")))
all3("plan-cr-only", repo(plan=GOOD_PLAN.replace("\n", "\r")))
all3("plan-bom", repo(plan="\ufeff" + GOOD_PLAN))
all3("registry-bom", repo(registry="\ufeff" + json.dumps(GOOD_REG)))
all3("registry-trailing-ws", repo(registry=json.dumps(GOOD_REG) + "\n\n  "))
# root and ids
all3("root-empty-string", repo(), args=("", "wi"))
all3("root-dot-slash", repo(), args=("./", "wi"))
all3("wrong-id", repo(), args=(".", "other"))
all3("id-empty", repo(), args=(".", ""))
all3("id-with-slash", repo(), args=(".", "a/b"))

# sweep
SW_PLAN_TXT = lambda body: "# Plan (Revision 3)\n\n" + anchored(1, "**Files:** `src/a.py`") + body
GVBAD = 'The plan review applies to "1", "2.1" only.\n'
SW_CASES = {
    "clean": SW_PLAN_TXT("nothing\n"), "one-finding": SW_PLAN_TXT(GVBAD), "two-findings": SW_PLAN_TXT(GVBAD + 'plan approval: "2.1" or "1" here\n' + "plan review: only \"2.1\"\n"),
    "historical-only": SW_PLAN_TXT(f"## Old\n{HIST}\n\n{GVBAD}"), "historical-heading": SW_PLAN_TXT(f"## Old plan review \"1\", \"2.1\"\n{HIST}\n"), "negated": SW_PLAN_TXT('plan review is not "1", "2.1" scoped\n'),
    "snippet-newline": SW_PLAN_TXT('plan review\n"1", "2.1"\nend\n'), "crlf": SW_PLAN_TXT(GVBAD).replace("\n", "\r\n"), "unicode": SW_PLAN_TXT("é\U0001F600 " + GVBAD),
    "bare": SW_PLAN_TXT("plan review is scoped entirely to \"2.1\"\n"), "long-snippet": SW_PLAN_TXT("x" * 80 + ' plan review "1", "2.1" ' + "y" * 80 + "\n"),
}
for label, plan in SW_CASES.items():
    all3("sweep-" + label, repo(plan=plan), fns=("assert_plan_governing_version_sweep", "assert_plan_checkpoint_anchors"))
for label, pth in {
    "path-top-md": "docs/ai-workflow/PLAN.md", "path-nested": "docs/ai-workflow/sub/PLAN.md", "path-other-dir": "docs/PLAN.md", "path-root": "PLAN.md", "path-not-md": "docs/ai-workflow/PLAN.txt",
    "path-md-upper": "docs/ai-workflow/PLAN.MD", "path-double-ext": "docs/ai-workflow/PLAN.md.txt", "path-dot-md": "docs/ai-workflow/.md", "path-trailing-dot": "docs/ai-workflow/PLAN.", "path-dotted": "docs/ai-workflow/a.b.md",
    "path-hidden-md": "docs/ai-workflow/.hidden.md", "path-dotslash": "./docs/ai-workflow/PLAN.md", "path-double-slash": "docs//ai-workflow/PLAN.md", "path-similar-dir": "docs/ai-workflow-x/PLAN.md",
    "path-upper-dir": "Docs/ai-workflow/PLAN.md", "path-unicode": "docs/ai-workflow/é.md",
}.items():
    plan = SW_PLAN_TXT(GVBAD)
    all3("sweep-" + label, repo(plan=plan, plan_path=pth, extra_files={}, artifacts=artifacts_doc(plan_protected=(pth, "docs/registry.json", "docs/mapping.json"))),
         fns=("assert_plan_governing_version_sweep",))
for label, plan in {"clean": SW_PLAN_TXT("nothing\n"), "negated": SW_PLAN_TXT('plan review is not "1", "2.1" scoped\n'), "historical": SW_PLAN_TXT(f"## Old\n{HIST}\n\n{GVBAD}")}.items():
    all3("sweep-docs-dir-" + label, repo(plan=plan, plan_path="docs/ai-workflow/PLAN.md", artifacts=artifacts_doc(plan_protected=("docs/ai-workflow/PLAN.md", "docs/registry.json", "docs/mapping.json"))), fns=("assert_plan_governing_version_sweep",))
all3("sweep-docs-dir-two-findings", repo(plan=SW_CASES["two-findings"], plan_path="docs/ai-workflow/PLAN.md", artifacts=artifacts_doc(plan_protected=("docs/ai-workflow/PLAN.md", "docs/registry.json", "docs/mapping.json"))), fns=("assert_plan_governing_version_sweep",))
all3("sweep-registry-bad-after-finding", repo(plan=SW_PLAN_TXT(GVBAD), extra_files=PIN(SW_PLAN_TXT(GVBAD), "{bad")), {"pin_dir": "pin"}, fns=("assert_plan_governing_version_sweep",))
all3("sweep-pin-plan-path-md", repo(plan_path="docs/ai-workflow/PLAN.md", plan=GOOD_PLAN, artifacts=artifacts_doc(plan_protected=("docs/ai-workflow/PLAN.md", "docs/registry.json", "docs/mapping.json")),
                                    extra_files={"pin/docs/ai-workflow/PLAN.md": SW_PLAN_TXT(GVBAD), "pin/docs/registry.json": json.dumps(GOOD_REG)}), {"pin_dir": "pin"}, fns=("assert_plan_governing_version_sweep",))
all3("sweep-pin-plan-md-missing", repo(plan_path="docs/ai-workflow/PLAN.md", plan=GOOD_PLAN, artifacts=artifacts_doc(plan_protected=("docs/ai-workflow/PLAN.md", "docs/registry.json", "docs/mapping.json"))),
     {"pin_dir": "pin"}, fns=("assert_plan_governing_version_sweep",))
for label, regs in {"rev-null": {"work_item_id": "wi", "checkpoints": []}, "rev-str": {"work_item_id": "wi", "plan_revision": "r", "checkpoints": []}}.items():
    all3("sweep-rev-" + label, repo(plan=SW_PLAN_TXT(GVBAD), registry=regs), fns=("assert_plan_governing_version_sweep",))

# coverage
def cov_plan(files_text, n=1):
    return "# Plan (Revision 3)\n\n" + anchored(n, files_text)


IMPL = {"protected_paths": {"src/a.py": "code"}, "protected_prefixes": {"src/lib/": "code"}, "excluded_paths": {"docs/x.md": "doc"}, "excluded_prefixes": {"build/": "out"}}
COV = {
    "all-classified": cov_plan("**Files:** `docs/plan.md`, `src/a.py`"), "plan-stage-only-missing": cov_plan("**Files:** `src/a.py`, `docs/x.md`"),
    "impl-stage-only-missing": cov_plan("**Files:** `docs/mapping.json`"), "both-missing": cov_plan("**Files:** `other/zz.py`"), "two-missing": cov_plan("**Files:** `other/zz.py`, `other/yy.py`"),
    "no-files": cov_plan("prose"), "empty-files": cov_plan("**Files:** none"), "ambient": cov_plan("**Files:** `.gitignore`, `CLAUDE.md`, `docs/ai-workflow/WORKFLOW_STATE.json`"),
    "prefix": cov_plan("**Files:** `src/lib/deep/x.py`, `build/out.o`, `docs/ai-workflow/registry/y.json`"), "exempt-spans": cov_plan("**Files:** `https://x`, `/abs`, `1.2.3`, `*.py`"),
    "annotated": cov_plan("**Files:** `src/a.py:12`, `docs/plan.md#L3`"), "dotslash": cov_plan("**Files:** `./src/a.py`"), "two-cps": cov_plan("**Files:** `src/a.py`") + anchored(2, "**Files:** `zz.py`"),
    "two-cps-two-missing": cov_plan("**Files:** `aa.py`") + anchored(2, "**Files:** `zz.py`"), "unicode-path": cov_plan("**Files:** `dócs/é.py`"), "bare-name": cov_plan("**Files:** `README.md`"),
    "plan-protected-only": cov_plan("**Files:** `docs/registry.json`"), "impl-excluded-only": cov_plan("**Files:** `build/x`"), "dup-path-two-cps": cov_plan("**Files:** `zz.py`") + anchored(2, "**Files:** `zz.py`"),
    "dir-as-file": cov_plan("**Files:** `src/lib/`"), "exact-prefix-dir": cov_plan("**Files:** `src/lib`"), "no-anchor-files": "# Plan (Revision 3)\n\n**Files:** `zz.py`\n",
}
for label, plan in COV.items():
    all3("cov-" + label, repo(plan=plan, registry=CP_REG("CP1")), fns=("assert_plan_artifact_declaration_coverage",))
for label, art in {
    "no-declaration": None, "no-impl-section": json.dumps({"work_item_id": "wi", "schema_version": 2, "plan_stage": {"protected_paths": ["docs/plan.md", "docs/registry.json", "docs/mapping.json"], "excluded_paths": {}, "excluded_prefixes": {}}}),
    "impl-null": artifacts_doc(impl=None, extra={"implementation_stage": None}), "impl-empty": artifacts_doc(impl={}), "impl-list-section": artifacts_doc(extra={"implementation_stage": []}),
    "impl-prefix-no-slash": artifacts_doc(impl={"protected_paths": {}, "protected_prefixes": {"src": "x"}, "excluded_paths": {}, "excluded_prefixes": {}}),
    "impl-prefix-int-key": artifacts_doc(impl={"protected_paths": {}, "protected_prefixes": [[1, "x"]], "excluded_paths": {}, "excluded_prefixes": {}}),
    "impl-paths-list": artifacts_doc(impl={"protected_paths": ["zz.py"], "protected_prefixes": {}, "excluded_paths": {}, "excluded_prefixes": {}}),
    "impl-paths-list-pairs": artifacts_doc(impl={"protected_paths": [["zz.py", "x"]], "protected_prefixes": {}, "excluded_paths": {}, "excluded_prefixes": {}}),
    "impl-paths-int": artifacts_doc(impl={"protected_paths": 5, "protected_prefixes": {}, "excluded_paths": {}, "excluded_prefixes": {}}),
    "plan-wide": artifacts_doc(plan_excl_paths={"zz.py": "x"}, impl={"protected_paths": {}, "protected_prefixes": {}, "excluded_paths": {"zz.py": "x"}, "excluded_prefixes": {}}),
    "plan-protected-wide": artifacts_doc(plan_protected=("docs/plan.md", "docs/registry.json", "docs/mapping.json", "zz.py"), impl={"protected_paths": {"zz.py": "y"}, "protected_prefixes": {}, "excluded_paths": {}, "excluded_prefixes": {}}),
    "bad-json": "{bad", "wrong-id": artifacts_doc(wid="other"),
}.items():
    kw = dict(plan=cov_plan("**Files:** `zz.py`"), registry=CP_REG("CP1"))
    if art is None:
        all3("cov-decl-" + label, repo(no_artifacts=True, **kw), fns=("assert_plan_artifact_declaration_coverage",))
    else:
        all3("cov-decl-" + label, repo(artifacts=art, **kw), fns=("assert_plan_artifact_declaration_coverage",))
_NOIMPL = json.dumps({"work_item_id": "wi", "schema_version": 2, "plan_stage": {"protected_paths": ["docs/plan.md", "docs/registry.json", "docs/mapping.json"], "excluded_paths": {}, "excluded_prefixes": {}}})
all3("cov-anchor-without-files-no-impl-section", repo(artifacts=_NOIMPL, plan=cov_plan("prose"), registry=CP_REG("CP1")), fns=("assert_plan_artifact_declaration_coverage",))
all3("cov-no-anchor-no-impl-section", repo(artifacts=_NOIMPL, plan="# Plan (Revision 3)\n\ntext\n", registry=CP_REG("CP1")), fns=("assert_plan_artifact_declaration_coverage",))
all3("cov-no-files-no-declaration-read", repo(no_artifacts=True, plan=cov_plan("prose"), registry=CP_REG("CP1")), fns=("assert_plan_artifact_declaration_coverage",))
all3("cov-pin-plan", repo(extra_files={"pin/docs/plan.md": cov_plan("**Files:** `zz.py`"), "pin/docs/registry.json": json.dumps(CP_REG("CP1"))}), {"pin_dir": "pin"}, fns=("assert_plan_artifact_declaration_coverage",))
all3("cov-pin-no-registry-needed", repo(extra_files={"pin/docs/plan.md": cov_plan("**Files:** `src/a.py`")}), {"pin_dir": "pin"}, fns=("assert_plan_artifact_declaration_coverage",))
all3("cov-registry-bad-after-finding", repo(plan=cov_plan("**Files:** `zz.py`"), extra_files={"pin/docs/plan.md": cov_plan("**Files:** `zz.py`"), "pin/docs/registry.json": "{bad"}), {"pin_dir": "pin"}, fns=("assert_plan_artifact_declaration_coverage",))
for label, regs in {"rev-null": {"work_item_id": "wi", "checkpoints": []}, "rev-str": {"work_item_id": "wi", "plan_revision": "r", "checkpoints": []}, "rev-list": {"work_item_id": "wi", "plan_revision": [1], "checkpoints": []}}.items():
    all3("cov-rev-" + label, repo(plan=cov_plan("**Files:** `zz.py`"), registry=regs), fns=("assert_plan_artifact_declaration_coverage",))
all3("cov-bound-regeneration-skips", repo(plan=cov_plan("**Files:** `zz.py`"), registry=CP_REG("CP1"), item_over={"phase": "AWAITING_PLAN_APPROVAL", "plan_review_binding": BINDINGS["bound"]}),
     {"allow_bound_regeneration": True}, fns=ASSERTS)


def main():
    out = pathlib.Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    for old in out.glob("ps5i-*"):
        if old.name not in CASES:
            shutil.rmtree(old)
    for cid, case in CASES.items():
        d = out / cid
        d.mkdir(exist_ok=True)
        (d / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(len(CASES), "cases")


if __name__ == "__main__":
    main()
