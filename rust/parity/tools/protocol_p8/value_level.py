"""The value-level near misses of slice P8: one table, read by `gen_cases.py` (which writes the
cases) and by `trim.py` (which keeps them by rule).

A value-level case is the smallest input that tells a one-token change of a value rule from the
rule itself: a blank that `int()` accepts or refuses, a character `repr` shows or escapes, a sign
after a blank, a negative number that starts with a dot, an `=` inside a value or in front of it.
Each is the tail of `PROBE` behind one global option (or one operation option), so that the run
reaches the rule and the envelope shows the value back. Each row has its mutant in
`mutants.py` (the `val-*` ones), which only this case kills.

`SOLE_KILLERS` are the grammar cases that are the only kept case to kill some mutant of the
set; `trim.py` keeps them by name as well, so that a change of the other rules cannot drop them.
"""
PROBE = ["resolve-artifact", "--work-item", "wi", "--kind", "functional_checklist"]
M = "--protocol-major"

# (case name without the `protocol-p8-` prefix, argv)
ROWS = [
    # `py_int_from_str`: which ASCII characters are blank, a sign after a blank, a non-ASCII character
    # that is neither a digit nor a space
    ("major-vt-1", [M, "\x0b1", *PROBE]),
    ("major-ff-1", [M, "\x0c1", *PROBE]),
    ("major-cr-1-cr", [M, "\r1\r", *PROBE]),
    ("major-space-plus-1", [M, " +1", *PROBE]),
    ("major-space-minus-1", [M, " -1", *PROBE]),
    ("major-1-e-acute", [M, "1é", *PROBE]),
    ("major-e-acute-1", [M, "é1", *PROBE]),
    # `is_space`: the eight Unicode blanks `int()` skips beyond NBSP, EM SPACE and IDEOGRAPHIC SPACE
    # (U+0085, U+2028, U+2029, U+1680, U+2000, U+200A, U+202F, U+205F, together), the ones it does
    # not (U+200B, U+180E, U+FEFF) and an ASCII control that is not blank for `int()` (U+001C)
    ("major-all-unicode-spaces-1", [M, "\u0085       1", *PROBE]),
    ("major-zwsp-1", [M, "​1", *PROBE]),
    ("major-mongolian-vowel-sep-1", [M, "᠎1", *PROBE]),
    ("major-bom-1", [M, "﻿1", *PROBE]),
    ("major-fs-control-1", [M, "\x1c1", *PROBE]),
    # `looks_negative`: `-.5` and its Arabic-Indic form are values, not options
    ("major-neg-dot-5", [M, "-.5", *PROBE]),
    ("major-neg-dot-arabic-indic-5", [M, "-.٥", *PROBE]),
    ("root-neg-dot-5", ["--repo-root", "-.5", *PROBE]),
    # `partition`: an `=` inside a value is part of it, one in front of a value is kept
    ("major-equals-in-value", ["--protocol-major=1=1", *PROBE]),
    ("root-equals-in-value", ["--repo-root=sub=x", *PROBE]),
    ("work-item-equals-in-value", ["resolve-artifact", "--work-item=a=b", "--kind=functional_checklist"]),
    ("root-equals-prefix", ["--repo-root", "=x", *PROBE]),
    # `get_option_tuples`, the single-dash branch: `-=x` is ambiguous in both parsers
    ("ambiguous-dash-equals-x", ["-=x", *PROBE]),
    ("ambiguous-dash-equals", ["-=", *PROBE]),
    ("ambiguous-dash-equals-x-after-operation", [*PROBE, "-=x"]),
    # `py_repr_str`, seen through `invalid int value: <repr>`: the quote, the escape of a backslash,
    # `\x` against `\u` against `\U`, the hex case, what is printable
    ("major-repr-single-quote", [M, "a'b", *PROBE]),
    ("major-repr-both-quotes", [M, "a'b\"c", *PROBE]),
    ("major-repr-backslash", [M, "a\\b", *PROBE]),
    ("major-repr-del", [M, "\x7f", *PROBE]),
    ("major-repr-nbsp-x", [M, " x", *PROBE]),
    ("major-repr-astral-nonprintable", [M, "\U000e0001", *PROBE]),
    ("major-repr-private-use", [M, "", *PROBE]),
]
assert len({n for n, _ in ROWS}) == len(ROWS) == 29

# The grammar cases that are the only kept case to kill some mutant of the first round (a value-level
# mutant of a blank, an underscore, a sign, the digit limit, `--`, a kind with a trailing space or an
# operation prefix).
SOLE_KILLERS = [
    "major-ideographic-space-1", "major-nbsp-1-nbsp", "major-tab-1-newline", "major-minus-0",
    "major-1-double-underscore-0", "major-1-underscore", "major-underscore-1", "major-digits-4300",
    "major-minus-arabic-indic-1", "dashdash-dashdash-describe", "major-11", "sub-kind-space", "op-prefix",
]
assert len(set(SOLE_KILLERS)) == 13
