#!/usr/bin/env python3
"""Exhaustive checks (over every code point, or every short text of a small alphabet) behind the
claims that the mutants listed in `mutants.EQUIVALENT` change no output of the parity domain.
Reads the frozen `scripts/` (the parity oracle) and CPython's own `re`/`str`. Prints one line per
claim; exits 1 on any failure.
Usage: prove_equivalent.py"""
import itertools, pathlib, re, sys
REPO = pathlib.Path(__file__).resolve().parents[4]
sys.path.append(str(REPO / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
sys.path[:0] = [str(frozen_scripts())]
sys.dont_write_bytecode = True
import workflow_state as ws

ok = True


def claim(name, holds, detail):
    global ok
    ok = ok and holds
    print(("PROVED " if holds else "FAILED ") + name + ": " + detail)


ALL = [chr(c) for c in range(0x110000) if not 0xD800 <= c <= 0xDFFF]
w = re.compile(r"\w")

# enum-and-start-boundary-dropped: the character before `and`/`or` is a quote or a `\s` character
space_and_word = [c for c in ALL if c.isspace() and w.match(c)]
claim("enum-and-start-boundary-dropped", not space_and_word and not w.match('"'),
      "no code point is both `\\s` (str.isspace) and `\\w`, and `\"` is not `\\w` (%d code points checked)" % len(ALL))

# arf-qualifier-ascii-lower: every non-ASCII character whose lowercase holds an ASCII character
ascii_from_non_ascii = {c: c.lower() for c in ALL if not c.isascii() and any(ord(x) < 128 for x in c.lower())}
cues = ws._APPLYING_REVIEW_FEEDBACK_QUALIFIER_CUES
only_known = set(ascii_from_non_ascii) == {"İ", "K"} and ascii_from_non_ascii["İ"] == "i̇" and ascii_from_non_ascii["K"] == "k"
no_k = all("k" not in cue for cue in cues)
# an `i` from U+0130 is followed by U+0307, which no cue holds, so a cue match could only end on it
no_i_last = all(not cue.endswith("i") for cue in cues) and all("̇" not in cue for cue in cues)
ascii_cues = all(cue.isascii() and cue == cue.lower() for cue in cues)
claim("arf-qualifier-ascii-lower", only_known and no_k and no_i_last and ascii_cues,
      "only U+0130 ('i' + U+0307) and U+212A ('k') lowercase into ASCII; the %d cues are lowercase ASCII, hold no 'k' and none ends in 'i'" % len(cues))

# hist-implicit-explicit-only: unit_state answers HISTORICAL only with explicit true
hist_unit = ws.parse_markdown_units("## H\n" + ws.render_marker("HISTORICAL") + "\n")[0]
plain = ws.parse_markdown_units("## H\nplain\n")[0]
claim("hist-implicit-explicit-only", ws.unit_state(hist_unit) == ("HISTORICAL", True) and ws.unit_state(plain) == ("CURRENT", False),
      "unit_state's only non-default state comes with explicit True (the code: `return marker, True` or `return \"CURRENT\", False`)")

# version-nonempty-dropped: on the empty text `any(digit)` is false
v = re.compile(r"^(?=.*\d)[0-9.]+\Z")
claim("version-nonempty-dropped", v.match("") is None and not any(c.isdigit() for c in ""),
      "the version pattern refuses the empty text; the dropped test is covered by the digit requirement")

# named-span-newline-allowed / named-keepends: no line holds '\n', every line terminator is whitespace
LINE_BREAKS = ["\n", "\r", "\r\n", "\x0b", "\x0c", "\x1c", "\x1d", "\x1e", "\x85", " ", " "]
no_newline_inside = all("\n" not in ln for t in map("".join, itertools.product(["a", "`", "\n", "\r", "\x0b", "\x85"], repeat=5)) for ln in t.splitlines())
terminators_blank = all(b.isspace() for b in LINE_BREAKS)
claim("named-span-newline-allowed", no_newline_inside, "str.splitlines(keepends=False) of every five-character text over six characters (7776) holds no '\\n' inside a line")
spans_same = True
for t in map("".join, itertools.product(["`", "a", "\n", "\r\n", "\x0b", " "], repeat=5)):
    a = [m.group(1) for ln in t.splitlines() for m in re.finditer(r"`([^`\n]+)`", ln)]
    b = [m.group(1) for ln in t.splitlines(True) for m in re.finditer(r"`([^`\n]+)`", ln)]
    blank_same = [bool(ln.strip()) for ln in t.splitlines()] == [bool(ln.strip()) for ln in t.splitlines(True)]
    if a != b or not blank_same:
        spans_same = False
        break
claim("named-keepends", spans_same and terminators_blank,
      "the backtick spans and the blank test of every five-character text over six characters (7776) agree with and without terminators; every line terminator is whitespace")

# enum-and-end-boundary-dropped: the character after `and`/`or` must start `\s*"`: a space or a quote
after_word = [c for c in ALL if (c.isspace() or c == '"') and w.match(c)]
claim("enum-and-end-boundary-dropped", not after_word, "no `\\s` character or quote is `\\w` (%d code points)" % len(ALL))

# annotation-rightmost: at most one start matches through the end of the span
ann = re.compile(r"(?::\d+(?:-\d+)?|#L\d+(?:-L?\d+)?)\Z")
multi = [t for t in map("".join, itertools.chain.from_iterable(itertools.product(":#L-1a", repeat=n) for n in range(0, 8)))
         if sum(1 for i in range(len(t) + 1) if ann.match(t[i:])) > 1]
claim("annotation-rightmost", not multi, "no string of up to 7 characters over `:#L-1a` has two starts that match through its end (%d checked)" % sum(6 ** n for n in range(8)))

# ctx-record-dropped / ctx-const-exact-case: the command and the constant hold a plan-review substring
ctx = re.compile(r"plan[\s_-]*review", re.I)
claim("ctx-record-dropped", all(ctx.search(x) for x in ("/record-manual-plan-review", "/apply-plan-review", "TWO_STAGE_PLAN_REVIEW_VERSIONS", "two_stage_plan_review_versions")),
      "each literal the dropped branches match holds `plan[\\s_-]*review`, which the first branch matches")

sys.exit(0 if ok else 1)
