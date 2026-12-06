#!/usr/bin/env python3
"""Differential oracle for the workflow-pyast crate: CPython 3.14 itself.

Usage: oracle.py tokens [--full] [--seed N]
       oracle.py ast [--full] [--seed N]
       oracle.py unicode [--seed N]

Writes a corpus of sources with what the reference C tokenizer makes of each,
for `tests/tokenizer_python.rs` to compare against the Rust lexer. Each record:

    #case <name>\\n<source byte length> <expected byte length>\\n<source><expected>

The expected text is one line per event, in order:

    T <type> <start line> <start col> <end line> <end col> <hex of the token text>
    W <category> <line> <hex of the message>
    E <class> <line> <offset> <end line> <end offset> <hex of the message>
    D <done> <line>

T is a token, W a warning, E an exception the lexer raised, D a tokenizer
status error (`tok->done`) with no exception, named as the Rust `Done` variant.
A source that warns is written twice: the second record, named `werror:...`, holds
what the tokenizer does under a `-W error` warnings filter.
Columns are characters, as `_tokenize.TokenizerIter` reports them: it derives
them from the token's text pointers, not from the C token's column fields.

The corpus:
  snippets   hand-written edge cases (below)
  stdlib     .py files of this interpreter's standard library (a seeded sample,
             or every file with --full)
  files      with --full: every .py file under PYAST_CPYTHON_LIB and under the
             directories of PYAST_CORPUS_DIRS (colon-separated)
  strings    with --full and PYAST_CPYTHON_LIB set to a CPython `Lib` directory:
             every str constant of its test_syntax, test_exceptions, test_fstring,
             test_grammar, test_string_literals, test_eof, test_tokenize, ... modules
  mutants    seeded character deletions, insertions and swaps applied to the above
  tokmut     seeded token deletions, insertions and swaps (Lib/tokenize spans)
  grammar    seeded random programs expanded from grammar/python.gram
  grammut    token mutations of those programs

`ast` writes the same corpus with what `ast.parse(source, FILENAME)` makes of
each source (FILENAME does not exist, so no error text is read from a file):

    W <category> <line> <hex of the message>        a warning, in emission order
    N <node line>                                   each node ast.walk visits, in order
    E <class> <line> <offset> <end line> <end offset> <hex of the message>
    X <class> <hex of str(exc)>                      an exception other than SyntaxError

A node line is the class name, its location `l,c,el,ec` (byte columns) when the
class has location attributes, and `field=value` for every field that is not an
AST node: `~` None, `T`/`F` booleans, `E` Ellipsis, `n<int>`, `s<hex of UTF-8>` a
str (surrogates kept), `b<hex>` bytes, `[...]` a list (`N` for a node), and for a
Constant's number value `i<hex(int)>`, `f<float.hex()>` or `c<float.hex()>` of the
imaginary part.

`unicode` writes one line per check, for `tests/unicode_python.rs`:

    N <code point> <hex of NFKC>          every code point whose NFKC form differs
    S <hex of text> <hex of NFKC>         seeded strings mixing combining marks,
                                          Hangul jamo and syllables, compatibility
                                          characters
    L <hex of name> <code point or ->     a `\\N{name}` lookup: every character's
                                          name, aliases, family members, case and
                                          spelling variants, seeded junk; - when
                                          the name is refused

Sources are text without NUL (compile() refuses NUL before tokenizing). The
reference tokenizer runs over the newline-translated text, as compile() does.
Python standard library only; run it with `python3 -I`.
"""
from __future__ import annotations

import ast
import io
import os
import random
import sys
import sysconfig
import tokenize as pytokenize
import unicodedata
import warnings

import _tokenize

DONE_MESSAGES = {
    "unexpected EOF in multi-line statement": "Eof",
    "unindent does not match any outer indentation level": "Dedent",
    "inconsistent use of tabs and spaces in indentation": "TabSpace",
    "too many levels of indentation": "TooDeep",
    "unexpected character after line continuation character": "LineCont",
}

SNIPPETS = [
    "", "\n", "x", "x = 1\n", "if x:\n    y\n  z\n", "if x:\n\ty\n        z\n",
    "if 1:\n        x\n\ty\n", "a\\\n b\n", "a \\ b\n", "a\\", "(1,\n", "[\n", "{(}\n", "(]\n",
    ")\n", "x = (\n1\n)\n", "\\\n", "  \\\n x\n", "# c\n  # d\nx\n", "x # c", "\f x\n",
    "0\n", "00\n", "007\n", "08\n", "0_0\n", "0__0\n", "1_\n", "1__2\n", "0x\n", "0xg\n",
    "0x_f\n", "0o8\n", "0o\n", "0o7_\n", "0b2\n", "0b\n", "0b1_1\n", "1e\n", "1e+\n", "1e+x\n",
    "1.e5\n", ".5\n", "1.\n", "1.5j\n", "1jx\n", "1if x else 2\n", "1else\n", "1and 2\n",
    "1or 2\n", "1not in x\n", "1in x\n", "1is x\n", "0x1for x in y\n", "0o1and 1\n",
    "0b1or 1\n", "1e5if 1 else 2\n", "1jif 1 else 2\n", "1_000.000_1e1_0\n", "1abc\n",
    "...\n", "..\n", "a.b.c\n", "x <> y\n", "x != y\n", "a->b\n", "a:=b\n", "a**=b\n",
    "a//=b\n", "a>>=b\n", "a<<=b\n", "a@=b\n", "$\n", "?\n", "`\n", "a\x01b\n", "a\x0bb\n",
    "'abc\n", "'abc", '"""abc\n', "'''abc", "'a\\'\n", "'\\\n'\n", "b'x'\n", "rb'x'\n",
    "Rb'x'\n", "bR'x'\n", "u'x'\n", "ub'x'\n", "ur'x'\n", "uf'x'\n", "bf'x'\n", "ft'x'\n",
    "tb'x'\n", "f'x'\n", "F'x'\n", "rf'x'\n", "fR'x'\n", "t'x'\n", "rt'x'\n", "Tr'x'\n",
    "f'{x}'\n", "f'{x!r}'\n", "f'{x:>10}'\n", "f'{x:{y}}'\n", "f'{x=}'\n", "f'{x = !r:^5}'\n",
    "f'{{x}}'\n", "f'}}'\n", "f'}'\n", "f'{'\n", "f'{x'\n", "f'{x}\n", "f'''{\nx\n}'''\n",
    "f'''{x:\n}'''\n", "f'{x:\n}'\n", "f'{f'{f'{x}'}'}'\n", "f'{f\"{f'{x}'}\"}'\n",
    "f'{a[\"b\"]}'\n", "f'\\{x}'\n", "rf'\\{x}'\n", "f'\\N{BULLET}'\n", "f'\\N{BULLET'\n",
    "f'{x # c\n}'\n", "f'''{x # c\n}'''\n", "f'''{x = # c\n}'''\n", "t'{x}'\n", "t'{x:{y}}'\n",
    "t'{x!r}'\n", "t'{x # c\n}'\n", "t'''{x # 'q' \"r\" \n}'''\n", "f'{)}'\n", "f'{x)}'\n",
    "f'{(}'\n", "f'{x}}'\n", "f'{{{x}}}'\n", "f'{x:{{y}}}'\n", "f'''\n{x}\n'''\n",
    "f'a' 'b' f'c'\n", "f'{1if x else 2}'\n", "f'{x!}'\n", "f'{x!r=}'\n", "f'{lambda x:1}'\n",
    "f'{x:%H:%M}'\n", "f'{x:{{}}}'\n", "f'{x\\\n}'\n", "x\ny\n\n\nz\n", "\n\n", "  \n\n x\n",
    "if x:\n  y\n\n  z\n", "class A:\n  def f(self):\n    pass\n  x = 1\n",
    "\u00e9 = 1\n", "\u00e9t\u00e9\n", "a\u00a0b\n", "\ufeffx\n", "x\u2028y\n", "\u0661\n",
    "_\u0300\n", "\u0300\n", "\ufb01le\n", "a\u200bb\n", "\U0001d518\n", "\u3042\u3044\n",
    "x = '\u00e9\n", "f'\u00e9{x}\u00e8'\n", "'\\d'\n", "b'\\d'\n", "'\\8'\n",
    "\n".join("    " * i + "if x:" for i in range(101)) + "\n" + "    " * 101 + "pass\n",
    "(" * 199 + ")" * 199 + "\n", "(" * 200 + ")" * 200 + "\n", "(" * 201 + "\n",
    "f'" + "{f'" * 148 + "x" + "'}" * 148 + "'\n", "f'" + "{f'" * 149 + "x" + "'}" * 149 + "'\n",
    "f'{x:{y:{z}}}'\n", "f'{x:{y:{z:{w}}}}'\n",
    # Parser-level cases (`ast` mode).
    "from . import x\n", "from .. import y\n", "from ...a.b import c as d\n", "import a.b as c, d\n",
    "__import__('x')\n", "importlib.import_module('x')\n", "exec('x')\n", "eval('1')\n",
    "print 'x'\n", "exec 'x'\n", "f'{x=}'\n", "f'{x = !r:>10}'\n", "f'{x=:{y}}'\n", "t'{x=}'\n",
    "t'{x!r:{y}} {z=}'\n", "f'{x:{y}}{{}}{z!s}'\n", "f'''{\nx\n=}'''\n", "f'''{x=\\\n}'''\n",
    "\ufb01le = 1\nimport \ufb01le\n", "\U0001d40done = 1\n", "x = " + "1" * 5000 + "\n",
    "x = 0x" + "f" * 5000 + "\n", "x = " + "1" * 4300 + "\n", "b'a' 'b'\n", "u'a' 'b' f'c{d}'\n",
    "'a' u'b'\n", "b'\\x4'\n", "'\\N{BULLET}\\N{bullet}'\n", "'\\777' b'\\400'\n",
    "f'{x:\\N{NOPE}}'\n", "f'{x:\\x4}'\n", "f'a\\x4{x}'\n",
    "match x:\n case [1, *r] if r: pass\n case {'k': v, **kw}: pass\n"
    " case C(a, b=c) | D(): pass\n case -1+2j | 1.5 | None | True | 'a' 'b': pass\n case _: pass\n",
    "type A[T: int = str, *Ts = (), **P = [int]] = list[T]\n",
    "def f[T](x: T, /, y=1, *a, z, **k) -> T: ...\n", "class C[T](B, metaclass=M): pass\n",
    "async def f():\n async with a as b, c: pass\n async for x in y: await z\n"
    " return [i async for i in j]\n",
    "@d1\n@d2(x)\ndef f(): pass\n", "lambda a, /, b=2, *c, d, **e: a\n", "global a, b\nnonlocal c\n",
    "try:\n pass\nexcept* (A, B) as e:\n pass\nelse:\n pass\nfinally:\n pass\n",
    "try:\n pass\nexcept A, B:\n pass\n", "del a, b[0], c.d\n", "a: int = 1\n(b): int\nc.d: int\n",
    "x += 1; y @= 2\n", "with (a as b, c as d,): pass\n", "assert x, 'm'\nraise E from F\n",
    "x = yield\n", "x = *a, *b\n", "f(**{'a': 1}, *b)\n", "f(a for a in b)\n", "f(a, b for b in c)\n",
    "a if b else c\n", "not a and b or c\n", "a < b <= c != d is not e not in f\n", "x[1:2, ::3]\n",
    "{**a, 'b': 1}\n", "{1, 2}\n{}\n[]\n()\n", "(x := 1)\n", "x = 1 <> 2\n",
    "from __future__ import barry_as_FLUFL\nx = 1 <> 2\n", "f'{x!z}'\n", "f'{x:{'\n",
    "x = 'a' 'b' \\\n 'c'\n", "if x:\n\n  # c\n  pass\n", "\n\n\n", "# only a comment",
    "x = '\\d'\ny = 1if 1 else 2\n", "def f():\n    '''doc \\q'''\n    return f'{a!r}\\{'\n",
    # Error-pass regressions: `__future__` features (Python/future.c), the
    # `*_without_invalid` rules, a repeated item name (`a='if' a=...`).
    "from __future__ import braces\n", "from __future__ import nope\n",
    "'doc'\nfrom __future__ import annotations, nope as n\n", "from __future__ import " + "\u00e9" * 60 + "\n",
    "a b (c d)\n", "d f(*): pass\n", "if (\n    a\n):\nb\n", "while (\n a\n):\nb\n",
]

MUTATION_ALPHABET = list("()[]{}'\"\\#:!=;,.+-*/%@<>|&^~ \t\nfFtTrRbBuU0123456789_xoje") + [
    "\u00e9", "\u00a0", "\u3042", "\\N{", "'''", '"""', "f'", "{x}", "\\\n", "    ", "if ", "1if",
]


def translate(src: str) -> str:
    """_PyTokenizer_translate_newlines(exec_input=1): \\r\\n and \\r become \\n, plus a final
    newline when missing."""
    out = src.replace("\r\n", "\n").replace("\r", "\n")
    if out and not out.endswith("\n"):
        out += "\n"
    return out


def line_spans(text: str):
    """(start, index of the newline) of each line; only \n ends a line for the C tokenizer
    (str.splitlines would also split at \f, \v, \x1c, \u2028, ...)."""
    i = 0
    while i < len(text):
        j = text.find("\n", i)
        if j < 0:
            j = len(text) - 1
        yield i, j
        i = j + 1


def hx(s: str) -> str:
    return s.encode("utf-8", "surrogatepass").hex()


def tokenize(src: str, warnings_as_errors: bool = False) -> str:
    text = translate(src)
    lines = iter(text[i:j + 1] for i, j in line_spans(text))
    out = []
    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("error" if warnings_as_errors else "always")
        seen = 0

        def flush():
            nonlocal seen
            for w in caught[seen:]:
                out.append(f"W {w.category.__name__} {w.lineno} {hx(str(w.message))}")
            seen = len(caught)

        try:
            for t in _tokenize.TokenizerIter(lambda: next(lines), extra_tokens=False):
                flush()
                typ, string, (sl, sc), (el, ec), _line = t
                out.append(f"T {typ} {sl} {sc} {el} {ec} {hx(string)}")
            flush()
        except SyntaxError as e:
            flush()
            name = DONE_MESSAGES.get(e.msg)
            if name is not None:
                out.append(f"D {name} {e.lineno}")
            else:
                out.append(f"E {type(e).__name__} {e.lineno} {e.offset} {e.end_lineno} {e.end_offset} "
                           f"{hx(e.msg)}")
    return "".join(x + "\n" for x in out)


def py_files(root: str) -> list[str]:
    out = []
    for d, dirs, files in os.walk(root):
        dirs[:] = sorted(x for x in dirs if x not in ("site-packages", "dist-packages", "__pycache__", ".git"))
        for f in sorted(files):
            if f.endswith(".py"):
                out.append(os.path.join(d, f))
    return out


def read_text(path: str) -> str | None:
    try:
        data = open(path, "rb").read()
        text = data.decode("utf-8")
    except (OSError, UnicodeDecodeError):
        return None
    if "\0" in text:
        return None
    return text


STRING_MODULES = ("test_syntax", "test_exceptions", "test_fstring", "test_grammar",
                  "test_string_literals", "test_eof", "test_tokenize", "test_pep646_syntax",
                  "test_unparse", "test_tstring", "test_named_expressions", "test_patma",
                  "test_type_params", "test_positional_only_arg", "test_keywords",
                  "test_genexps", "test_listcomps", "test_setcomps", "test_dictcomps",
                  "test_unicode_identifiers", "test_utf8source", "test_future_stmt",
                  "test_global", "test_coroutines", "test_ast")


def string_constants(lib: str) -> list[tuple[str, str]]:
    out = []
    test = os.path.join(lib, "test")
    paths = []
    for name in STRING_MODULES:
        p = os.path.join(test, name + ".py")
        if os.path.exists(p):
            paths.append(p)
        d = os.path.join(test, name)
        if os.path.isdir(d):
            for root, dirs, files in os.walk(d):
                dirs.sort()
                paths += [os.path.join(root, f) for f in sorted(files) if f.endswith(".py")]
    for p in paths:
        text = read_text(p)
        if text is None:
            continue
        try:
            tree = ast.parse(text)
        except SyntaxError:
            continue
        seen = set()
        for node in ast.walk(tree):
            if isinstance(node, ast.Constant) and isinstance(node.value, str):
                v = node.value
                if v in seen or "\0" in v or len(v) > 20000:
                    continue
                try:
                    v.encode("utf-8")
                except UnicodeEncodeError:
                    continue
                seen.add(v)
                out.append((f"str:{os.path.relpath(p, lib)}:{node.lineno}", v))
    return out


FILENAME = "/nonexistent/pyast-oracle/source.py"
MODE = "tokens"


def enc_val(v) -> str:
    if v is None:
        return "~"
    if v is True:
        return "T"
    if v is False:
        return "F"
    if v is Ellipsis:
        return "E"
    if isinstance(v, int):
        return f"n{v}"
    if isinstance(v, str):
        return "s" + hx(v)
    if isinstance(v, bytes):
        return "b" + v.hex()
    raise TypeError(f"unexpected field value {v!r}")


def enc_const(v) -> str:
    if v is None or v is Ellipsis or isinstance(v, bool):
        return enc_val(v)
    if isinstance(v, int):
        return "i" + hex(v)
    if isinstance(v, float):
        return "f" + v.hex()
    if isinstance(v, complex):
        return "c" + v.imag.hex()
    return enc_val(v)


def node_line(node) -> str:
    cls = type(node).__name__
    parts = [cls]
    if node._attributes:
        parts.append(f"{node.lineno},{node.col_offset},{node.end_lineno},{node.end_col_offset}")
    for f in node._fields:
        v = getattr(node, f, None)
        if isinstance(v, ast.AST):
            continue
        if isinstance(v, list):
            parts.append(f + "=[" + ",".join("N" if isinstance(x, ast.AST) else enc_val(x) for x in v) + "]")
        elif cls in ("Constant", "MatchSingleton") and f == "value":
            parts.append(f + "=" + enc_const(v))
        else:
            parts.append(f + "=" + enc_val(v))
    return " ".join(parts)


def parse_events(src: str, warnings_as_errors: bool = False) -> str:
    out = []
    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("error" if warnings_as_errors else "always")
        try:
            tree = ast.parse(src, filename=FILENAME)
            result = [f"N {node_line(n)}" for n in ast.walk(tree)]
        except SyntaxError as e:
            result = [f"E {type(e).__name__} {e.lineno} {e.offset} {e.end_lineno} {e.end_offset} {hx(e.msg)}"]
        except (ValueError, MemoryError, SystemError, OverflowError, RecursionError) as e:
            result = [f"X {type(e).__name__} {hx(str(e))}"]
    for w in caught:
        out.append(f"W {w.category.__name__} {w.lineno} {hx(str(w.message))}")
    out += result
    return "".join(x + "\n" for x in out)


def mutate(rng: random.Random, src: str) -> str:
    s = src
    for _ in range(rng.randint(1, 3)):
        op = rng.randrange(3)
        if not s:
            op = 1
        if op == 0:
            i = rng.randrange(len(s))
            j = min(len(s), i + rng.randint(1, 4))
            s = s[:i] + s[j:]
        elif op == 1:
            i = rng.randrange(len(s) + 1)
            s = s[:i] + rng.choice(MUTATION_ALPHABET) + s[i:]
        else:
            i = rng.randrange(len(s))
            j = min(len(s), i + rng.randint(1, 6))
            k = min(len(s), j + rng.randint(1, 6))
            s = s[:i] + s[j:k] + s[i:j] + s[k:]
    return s


TOKEN_POOL = ["(", ")", "[", "]", "{", "}", ":", ",", ";", ".", "=", "==", ":=", "->", "*", "**", "@",
               "+", "-", "~", "not", "and", "or", "if", "else", "for", "in", "is", "lambda", "yield",
               "await", "async", "def", "class", "return", "import", "from", "as", "with", "try",
               "except", "finally", "match", "case", "type", "x", "y", "_", "1", "2.5", "3j", "'s'",
               "f'{x}'", "t'{y}'", "b'b'", "...", "\\\n", "\n", "\n    ", "#c\n", "!", "<>", "$"]


def token_spans(src: str) -> list[tuple[int, int]]:
    """Character spans of the tokens Lib/tokenize finds (up to its first error)."""
    starts = [0]
    for line in src.splitlines(keepends=True):
        starts.append(starts[-1] + len(line))
    spans = []
    with warnings.catch_warnings():
        warnings.simplefilter("ignore")
        try:
            for t in pytokenize.generate_tokens(io.StringIO(src).readline):
                if t.type in (pytokenize.ENDMARKER, pytokenize.DEDENT, pytokenize.INDENT) or not t.string:
                    continue
                (sl, sc), (el, ec) = t.start, t.end
                if sl - 1 < len(starts) and el - 1 < len(starts):
                    spans.append((starts[sl - 1] + sc, starts[el - 1] + ec))
        except (pytokenize.TokenError, SyntaxError, IndentationError):
            pass
    return spans


def mutate_tokens(rng: random.Random, src: str) -> str:
    """Token-level mutation: delete a token, insert one, or swap two adjacent ones."""
    s = src
    for _ in range(rng.randint(1, 3)):
        spans = token_spans(s)
        if len(spans) < 2:
            return s + rng.choice(TOKEN_POOL)
        op = rng.randrange(3)
        k = rng.randrange(len(spans) - 1)
        a, b = spans[k], spans[k + 1]
        if op == 0:
            s = s[:a[0]] + s[a[1]:]
        elif op == 1:
            s = s[:a[1]] + " " + rng.choice(TOKEN_POOL) + " " + s[a[1]:]
        else:
            s = s[:a[0]] + s[b[0]:b[1]] + s[a[1]:b[0]] + s[a[0]:a[1]] + s[b[1]:]
    return s


class GrammarFuzzer:
    """Random programs expanded from grammar/python.gram (the port's copy of
    CPython's grammar): alternatives chosen at random, bounded by depth, the
    `invalid_*` rules and lookaheads left out, tokens laid out with the
    NEWLINE/INDENT/DEDENT structure the grammar asks for."""

    NAMES = ["a", "b", "x", "y", "f", "print", "match", "case", "type", "_", "été"]
    NUMBERS = ["0", "1", "42", "1.5", "0x1f", "0o7", "0b1", "1_000", "1e5", "2j"]
    STRINGS = ["'s'", '"t"', "b'b'", "r'\\d'", "'''x'''", "u'u'", "'\\n'", "'é'"]

    def __init__(self, rng: random.Random):
        sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "..", "codegen"))
        import pyast_grammar as g
        self.g = g
        text = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "grammar", "python.gram"),
                    encoding="utf-8").read()
        self.rules = g.parse_grammar(text).rules
        self.rng = rng
        self.cost = self.min_costs()

    def alts(self, rule):
        return [a for a in rule.rhs.alts if "invalid_" not in str(a)]

    def node_cost(self, node, cost) -> int:
        g = self.g
        if isinstance(node, g.NamedItem):
            return self.node_cost(node.item, cost)
        if isinstance(node, (g.Opt, g.Repeat0, g.PositiveLookahead, g.NegativeLookahead, g.Cut)) \
                and not isinstance(node, g.Gather):
            return 0
        if isinstance(node, (g.Repeat1, g.Forced)):
            return self.node_cost(node.node, cost)
        if isinstance(node, g.Gather):
            return self.node_cost(node.node, cost)
        if isinstance(node, (g.Group, g.Rhs)):
            rhs = node.rhs if isinstance(node, g.Group) else node
            return min(sum(self.node_cost(i, cost) for i in a.items) for a in rhs.alts)
        if isinstance(node, g.NameLeaf) and node.value in self.rules:
            return cost[node.value]
        return 1

    def min_costs(self) -> dict:
        cost = {n: 10 ** 9 for n in self.rules}
        for _ in range(60):
            for n, r in self.rules.items():
                alts = self.alts(r) or r.rhs.alts
                cost[n] = min(cost[n], min(1 + sum(self.node_cost(i, cost) for i in a.items) for a in alts))
        return cost

    def expand(self, node, depth: int, out: list):
        g = self.g
        rng = self.rng
        if len(out) > 400:
            return
        if isinstance(node, g.NamedItem):
            return self.expand(node.item, depth, out)
        if isinstance(node, (g.PositiveLookahead, g.NegativeLookahead, g.Cut)):
            return
        if isinstance(node, g.Forced):
            return self.expand(node.node, depth, out)
        if isinstance(node, g.Opt):
            if depth < 12 and rng.random() < 0.5:
                self.expand(node.node, depth + 1, out)
            return
        if isinstance(node, g.Gather):
            for i in range(1 if depth >= 12 else rng.randint(1, 3)):
                if i:
                    self.expand(node.separator, depth + 1, out)
                self.expand(node.node, depth + 1, out)
            return
        if isinstance(node, (g.Repeat0, g.Repeat1)):
            lo = 1 if isinstance(node, g.Repeat1) else 0
            for _ in range(lo if depth >= 12 else rng.randint(lo, 2)):
                self.expand(node.node, depth + 1, out)
            return
        if isinstance(node, (g.Group, g.Rhs)):
            rhs = node.rhs if isinstance(node, g.Group) else node
            alt = rng.choice(rhs.alts) if depth < 12 else min(
                rhs.alts, key=lambda a: sum(self.node_cost(i, self.cost) for i in a.items))
            for item in alt.items:
                self.expand(item, depth + 1, out)
            return
        if isinstance(node, g.StringLeaf):
            out.append(ast.literal_eval(node.value))
            return
        name = node.value
        if name in self.rules:
            rule = self.rules[name]
            alts = self.alts(rule) or rule.rhs.alts
            alt = rng.choice(alts) if depth < 16 else min(
                alts, key=lambda a: sum(self.node_cost(i, self.cost) for i in a.items))
            for item in alt.items:
                self.expand(item, depth + 1, out)
            return
        out.append({"NAME": lambda: rng.choice(self.NAMES), "NUMBER": lambda: rng.choice(self.NUMBERS),
                    "STRING": lambda: rng.choice(self.STRINGS), "SOFT_KEYWORD": lambda: rng.choice(
                        ["match", "case", "type", "_"]), "FSTRING_START": lambda: "f'",
                    "FSTRING_MIDDLE": lambda: "m", "FSTRING_END": lambda: "'", "TSTRING_START": lambda: "t'",
                    "TSTRING_MIDDLE": lambda: "m", "TSTRING_END": lambda: "'"}.get(name, lambda: f"<{name}>")())

    def program(self) -> str:
        out: list = []
        self.expand(self.g.NameLeaf("file"), 0, out)
        text, indent, at_bol = [], 0, True
        for tok in out:
            if tok == "<NEWLINE>":
                text.append("\n")
                at_bol = True
            elif tok == "<INDENT>":
                indent += 1
            elif tok == "<DEDENT>":
                indent = max(0, indent - 1)
            elif tok in ("<ENDMARKER>", "<TYPE_COMMENT>"):
                continue
            else:
                if at_bol:
                    text.append("    " * indent)
                    at_bol = False
                else:
                    text.append(" ")
                text.append(tok)
        return "".join(text)


def emit(name: str, src: str) -> None:
    if MODE == "ast":
        text = parse_events(src)
        emit_one(name, src, text)
        if "\nW " in "\n" + text:
            # The same source under a `-W error` filter.
            emit_one("werror:" + name, src, parse_events(src, warnings_as_errors=True))
        return
    if not translate(src):
        # The readline-driven TokenizerIter yields nothing for an empty source, where
        # the string tokenizer compile() uses returns ENDMARKER; the Rust unit tests
        # and the ast-level comparison cover the empty source instead.
        return
    text = tokenize(src)
    emit_one(name, src, text)
    if "\nW " in "\n" + text:
        # The same source under a `-W error` filter: the warning becomes the error.
        emit_one("werror:" + name, src, tokenize(src, warnings_as_errors=True))


def emit_one(name: str, src: str, text: str) -> None:
    expected = text.encode("utf-8")
    data = src.encode("utf-8")
    label = ascii(name)[1:-1]  # one line of ASCII whatever the path holds
    sys.stdout.buffer.write(f"#case {label}\n{len(data)} {len(expected)}\n".encode() + data + expected)


def escape_lookup(name: str) -> int | None:
    """What `\\N{name}` in a string literal resolves to, or None when refused (named
    sequences included); checked against compiling the escape where it can be written."""
    try:
        r = unicodedata.lookup(name)
    except KeyError:
        r = None
    if r is not None and len(r) != 1:
        r = None
    if not any(c in name for c in "}\\\"\n\r") and name.isascii():
        try:
            e = ast.literal_eval('"\\N{%s}"' % name)
        except SyntaxError:
            e = None
        if e != r:
            raise SystemExit(f"lookup and \\N disagree on {name!r}: {r!r} {e!r}")
    return None if r is None else ord(r)


def unicode_main(seed: int) -> int:
    rng = random.Random(seed)
    w = sys.stdout.write
    for cp in range(0x110000):
        if 0xD800 <= cp < 0xE000:
            continue
        c = chr(cp)
        n = unicodedata.normalize("NFKC", c)
        if n != c:
            w(f"N {cp:X} {hx(n)}\n")
    pool = [chr(c) for c in list(range(0x300, 0x370)) + list(range(0x1100, 0x1113))
            + list(range(0x1161, 0x1176)) + list(range(0x11A8, 0x11C3)) + [0xAC00, 0xAC01, 0xAC1C, 0xD7A3]
            + list(range(0x591, 0x5C8)) + [0x41, 0x61, 0x45, 0x65, 0x4F, 0x55, 0x3B1, 0x3C9, 0x1E00, 0x1E9B,
                                           0xFB01, 0x2126, 0x212B, 0xFF21, 0x2460, 0x1D400, 0x0F73, 0x0F75,
                                           0x0F81, 0x0FB3, 0x0F80, 0x0F71, 0x0F72, 0x0F74, 0x0344, 0x0340,
                                           0x0958, 0x093C, 0x0915, 0x09C7, 0x09BE, 0x09D7, 0x0B47, 0x0B3E,
                                           0x1B05, 0x1B35, 0x3099, 0x309A, 0x304B, 0x30AB, 0xFF76, 0xFF9E]]
    for _ in range(20000):
        t = "".join(rng.choice(pool) for _ in range(rng.randint(1, 7)))
        w(f"S {hx(t)} {hx(unicodedata.normalize('NFKC', t))}\n")
    probes: list[str] = []
    for cp in range(0x110000):
        name = unicodedata.name(chr(cp), None)
        if name is not None:
            probes.append(name)
            if rng.random() < 0.05:
                probes.append(name.lower())
                probes.append(name.title())
                probes.append(name[:-1])
                probes.append(name + " ")
                probes.append(name.replace(" ", "-", 1))
    alias_file = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "grammar", "name_aliases.txt")
    for line in open(alias_file, encoding="ascii"):
        if line.strip() and not line.startswith("#"):
            a = line.strip().split(";", 1)[1]
            probes += [a, a.lower(), a[:-1]]
    families = ("CJK UNIFIED IDEOGRAPH", "CJK COMPATIBILITY IDEOGRAPH", "TANGUT IDEOGRAPH",
                "KHITAN SMALL SCRIPT CHARACTER", "NUSHU CHARACTER", "EGYPTIAN HIEROGLYPH",
                "TANGUT IDEOGRAPH SUPPLEMENT", "TANGUT COMPONENT", "HANGUL SYLLABLE")
    for fam in families:
        for cp in list(range(0x3300, 0x4F00, 7)) + list(range(0xF8F0, 0xFB00, 3)) + \
                list(range(0x13450, 0x14410, 5)) + list(range(0x16FF0, 0x18D10, 11)) + \
                list(range(0x1B160, 0x1B300, 3)) + list(range(0x1FFF0, 0x32400, 97)):
            for form in ("%04X", "%04x", "%05X", "%06X", "%X", "%03X"):
                probes.append(f"{fam}-{form % cp}")
            probes.append(f"{fam} {cp:04X}")
            probes.append(f"{fam}--{cp:04X}")
    probes += ["HANGUL SYLLABLE ", "HANGUL SYLLABLE G", "HANGUL SYLLABLE GAGG", "HANGUL SYLLABLE KKWAELH",
               "HANGUL SYLLABLE GGAEGS", "HANGUL SYLLABLE A", "HANGUL SYLLABLEGA", "", " ", "-",
               "LATIN CAPITAL LETTER A WITH MACRON AND GRAVE", "KEYCAP NUMBER SIGN",
               "TAMIL CONSONANT K", "LATIN SMALL LETTER A\u00e9", "LATIN SMALL LETTER \u0391"]
    letters = "ABCDEFGHIJKLMNOPQRSTUVWXYZ -0123456789abcdef"
    for _ in range(20000):
        probes.append("".join(rng.choice(letters) for _ in range(rng.randint(1, 30))))
    for p in probes:
        r = escape_lookup(p)
        w(f"L {hx(p)} {'-' if r is None else format(r, 'X')}\n")
    return 0


def main(argv: list[str]) -> int:
    if argv and argv[0] == "unicode":
        seed = int(argv[argv.index("--seed") + 1]) if "--seed" in argv else 0
        return unicode_main(seed)
    if not argv or argv[0] not in ("tokens", "ast"):
        print(__doc__, file=sys.stderr)
        return 2
    global MODE
    MODE = argv[0]
    full = "--full" in argv
    seed = 0
    if "--seed" in argv:
        seed = int(argv[argv.index("--seed") + 1])
    rng = random.Random(seed)
    cases: list[tuple[str, str]] = [(f"snippet:{i}", s) for i, s in enumerate(SNIPPETS)]
    stdlib = sysconfig.get_path("stdlib")
    files = py_files(stdlib)
    if not full:
        files = sorted(rng.sample(files, min(120, len(files))))
    for p in files:
        text = read_text(p)
        if text is not None:
            cases.append((f"stdlib:{os.path.relpath(p, stdlib)}", text))
    lib = os.environ.get("PYAST_CPYTHON_LIB")
    if full and lib:
        cases += string_constants(lib)
    roots = ([lib] if lib else []) + [d for d in os.environ.get("PYAST_CORPUS_DIRS", "").split(":") if d]
    if full:
        for root in roots:
            for p in py_files(root):
                text = read_text(p)
                if text is not None:
                    cases.append((f"file:{p}", text))
    bases = [s for _, s in cases if len(s) < 4000] + [
        "\n".join(s.splitlines()[:30]) for _, s in cases if len(s) >= 4000]
    n_mutants = 20000 if full else 1500
    for i in range(n_mutants):
        cases.append((f"mutant:{seed}:{i}", mutate(rng, rng.choice(bases))))
    small = [b for b in bases if len(b) < 2000]
    for i in range(10000 if full else 800):
        cases.append((f"tokmut:{seed}:{i}", mutate_tokens(rng, rng.choice(small))))
    fuzzer = GrammarFuzzer(rng)
    programs = [fuzzer.program() for _ in range(5000 if full else 400)]
    for i, prog in enumerate(programs):
        cases.append((f"grammar:{seed}:{i}", prog))
    for i in range(5000 if full else 400):
        cases.append((f"grammut:{seed}:{i}", mutate_tokens(rng, rng.choice(programs))))
    for name, src in cases:
        emit(name, src)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
