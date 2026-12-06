"""Translation of the C actions of Grammar/python.gram into Rust for the
workflow-pyast port.

An action is a C expression over the alternative's named items, `p`, `EXTRA`
and the helpers of Parser/action_helpers.c and Parser/pegen.h. This module
parses that expression subset and emits the matching Rust expression over the
runtime of the crate (`pegen::Parser`, `actions`), every value being an
`R` (`Option<V>`). Whatever it cannot translate raises `Untranslatable`, and the
generator then requires an entry in pyast_action_overrides.txt (fail closed).
Standard library only.
"""
from __future__ import annotations

import re

TYPE_WORDS = {"Token", "void", "AugOperator", "KeywordOrStarred", "ResultTokenWithMetadata",
              "CmpopExprPair", "NameDefaultPair", "SlashWithDefault", "StarEtc", "KeyValuePair",
              "KeyPatternPair", "PyObject"}

CONSTANTS = {
    "NULL": "None",
    "Py_None": "Some(V::Const(Const::None))",
    "Py_True": "Some(V::Const(Const::True))",
    "Py_False": "Some(V::Const(Const::False))",
    "Py_Ellipsis": "Some(V::Const(Const::Ellipsis))",
    "STAR_TARGETS": "Some(V::Int(act::STAR_TARGETS))",
    "DEL_TARGETS": "Some(V::Int(act::DEL_TARGETS))",
    "FOR_TARGETS": "Some(V::Int(act::FOR_TARGETS))",
}

RAISE = {
    "RAISE_SYNTAX_ERROR": ("raise_syntax_error", 0),
    "RAISE_INDENTATION_ERROR": ("raise_indentation_error", 0),
    "RAISE_SYNTAX_ERROR_ON_NEXT_TOKEN": ("raise_syntax_error_on_next_token", 0),
    "RAISE_SYNTAX_ERROR_KNOWN_LOCATION": ("raise_syntax_error_known_location", 1),
    "RAISE_SYNTAX_ERROR_KNOWN_RANGE": ("raise_syntax_error_known_range", 2),
    "RAISE_SYNTAX_ERROR_STARTING_FROM": ("raise_syntax_error_starting_from", 1),
}

LOCATION_FIELDS = {"lineno", "col_offset", "end_lineno", "end_col_offset", "level"}


class Untranslatable(Exception):
    pass


TOKEN_RE = re.compile(r"""
    (?P<ws>\s+)
  | (?P<str>"(?:[^"\\]|\\.)*")
  | (?P<num>\d+)
  | (?P<id>[A-Za-z_][A-Za-z_0-9]*)
  | (?P<op>->|==|!=|<=|>=|&&|\|\||[(),?:!\-+*.\[\]<>&])
""", re.X)


def tokenize(text: str) -> list[tuple[str, str]]:
    out = []
    pos = 0
    while pos < len(text):
        m = TOKEN_RE.match(text, pos)
        if not m:
            raise Untranslatable(f"bad character {text[pos]!r}")
        pos = m.end()
        if m.lastgroup != "ws":
            out.append((m.lastgroup, m.group()))
    out.append(("eof", ""))
    return out


def is_type_word(word: str) -> bool:
    return word in TYPE_WORDS or word.endswith("_ty") or word.startswith("asdl_")


class CParser:
    def __init__(self, text: str):
        self.toks = tokenize(text)
        self.i = 0

    def peek(self, k: int = 0) -> tuple[str, str]:
        return self.toks[min(self.i + k, len(self.toks) - 1)]

    def next(self) -> tuple[str, str]:
        t = self.toks[self.i]
        self.i += 1
        return t

    def expect(self, value: str):
        t = self.next()
        if t[1] != value:
            raise Untranslatable(f"expected {value!r}, got {t[1]!r}")

    def parse(self):
        e = self.ternary()
        if self.peek()[0] != "eof":
            raise Untranslatable(f"trailing {self.peek()[1]!r}")
        return e

    def ternary(self):
        c = self.logic_or()
        if self.peek()[1] == "?":
            self.next()
            a = self.ternary()
            self.expect(":")
            b = self.ternary()
            return ("ternary", c, a, b)
        return c

    def binary(self, ops, sub):
        left = sub()
        while self.peek()[1] in ops:
            op = self.next()[1]
            left = ("bin", op, left, sub())
        return left

    def logic_or(self):
        return self.binary({"||"}, self.logic_and)

    def logic_and(self):
        return self.binary({"&&"}, self.equality)

    def equality(self):
        return self.binary({"==", "!="}, self.relational)

    def relational(self):
        return self.binary({"<", ">", "<=", ">="}, self.additive)

    def additive(self):
        return self.binary({"+", "-"}, self.unary)

    def unary(self):
        t = self.peek()
        if t[1] in ("!", "-"):
            self.next()
            return ("un", t[1], self.unary())
        if t[1] == "(" and self.peek(1)[0] == "id" and is_type_word(self.peek(1)[1]):
            j = 2
            while self.peek(j)[1] == "*":
                j += 1
            if self.peek(j)[1] == ")":
                self.i += j + 1
                return ("cast", self.unary())
        return self.postfix()

    def postfix(self):
        e = self.primary()
        while True:
            t = self.peek()[1]
            if t == "(":
                self.next()
                args = []
                if self.peek()[1] != ")":
                    args.append(self.ternary_or_type())
                    while self.peek()[1] == ",":
                        self.next()
                        args.append(self.ternary_or_type())
                self.expect(")")
                e = ("call", e, args)
            elif t in ("->", "."):
                self.next()
                kind, name = self.next()
                if kind != "id":
                    raise Untranslatable("member name expected")
                e = ("member", e, name)
            elif t == "[":
                self.next()
                idx = self.ternary()
                self.expect("]")
                e = ("index", e, idx)
            else:
                return e

    def ternary_or_type(self):
        """A call argument, which may be a type (CHECK(expr_ty, ...))."""
        t = self.peek()
        if t[0] == "id" and is_type_word(t[1]):
            j = 1
            while self.peek(j)[1] == "*":
                j += 1
            if self.peek(j)[1] in (",", ")"):
                self.i += j
                return ("type", t[1])
        return self.ternary()

    def primary(self):
        kind, value = self.next()
        if kind == "id":
            return ("id", value)
        if kind == "num":
            return ("num", int(value))
        if kind == "str":
            parts = [value]
            while self.peek()[0] == "str":
                parts.append(self.next()[1])
            return ("str", "".join(c_string(x) for x in parts))
        if value == "(":
            e = self.ternary()
            self.expect(")")
            return e
        raise Untranslatable(f"unexpected {value!r}")


def c_string(lit: str) -> str:
    body = lit[1:-1]
    out = []
    i = 0
    while i < len(body):
        c = body[i]
        if c == "\\":
            n = body[i + 1]
            out.append({"n": "\n", "t": "\t", "\\": "\\", '"': '"', "'": "'"}[n])
            i += 2
        else:
            out.append(c)
            i += 1
    return "".join(out)


def rust_str(s: str) -> str:
    return '"' + s.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n") + '"'


def member_chain(e) -> tuple[object, list[str]]:
    names = []
    while e[0] == "member":
        names.append(e[2])
        e = e[1]
    return e, list(reversed(names))


class Translator:
    """Emit Rust for one action. `variables` are the alternative's named items
    (bound as `v_<name>: R`); `kinds` maps C kind names (`Name`, `Load`,
    `Tuple_kind`'s `Tuple`) to Rust `Kind` variants; `kind_fields` gives each
    kind's field count."""

    def __init__(self, variables: set[str], kinds: dict[str, str], kind_fields: dict[str, int]):
        self.variables = variables
        self.kinds = kinds
        self.kind_fields = kind_fields
        self.counter = 0

    def tmp(self) -> str:
        self.counter += 1
        return f"t{self.counter}"

    def call_with(self, func: str, args: list[str]) -> str:
        """`func(p, args...)` with every argument evaluated first, so that no
        argument borrows `p` while the call holds it."""
        if not args:
            return f"{func}(p)"
        binds = []
        names = []
        for a in args:
            if re.fullmatch(r"v_\w+\.clone\(\)|None|loc|Some\(V::\w+\([\w:]+\)\)|\"(?:[^\"\\\\]|\\\\.)*\"|-?\d+", a):
                names.append(a)
            else:
                t = self.tmp()
                binds.append(f"let {t} = {a};")
                names.append(t)
        call = f"{func}(p, {', '.join(names)})"
        if not binds:
            return call
        return "{ " + " ".join(binds) + f" {call} }}"

    def translate(self, text: str) -> str:
        return self.expr(CParser(text).parse())

    def expr(self, e) -> str:
        tag = e[0]
        if tag == "id":
            return self.ident(e[1])
        if tag == "num":
            return f"Some(V::Int({e[1]}))"
        if tag == "str":
            return f"Some(V::Str({rust_str(e[1])}.into()))"
        if tag == "cast":
            return self.expr(e[1])
        if tag == "ternary":
            return f"(if act::truthy(&{self.expr(e[1])}) {{ {self.expr(e[2])} }} else {{ {self.expr(e[3])} }})"
        if tag == "un":
            if e[1] == "-" and e[2][0] == "num":
                return f"Some(V::Int(-{e[2][1]}))"
            if e[1] == "!":
                return f"act::not(&{self.expr(e[2])})"
            raise Untranslatable(f"unary {e[1]}")
        if tag == "bin":
            op = e[1]
            left, right = self.expr(e[2]), self.expr(e[3])
            if op == "==":
                return f"act::eq(&{left}, &{right})"
            if op == "!=":
                return f"act::ne(&{left}, &{right})"
            if op == "-":
                return f"act::sub(&{left}, &{right})"
            if op == "&&":
                return f"Some(V::Int(i64::from(act::truthy(&{left}) && act::truthy(&{right}))))"
            if op == "||":
                return f"Some(V::Int(i64::from(act::truthy(&{left}) || act::truthy(&{right}))))"
            raise Untranslatable(f"operator {op}")
        if tag == "member":
            return self.member(e)
        if tag == "index":
            base, names = member_chain(e[1])
            if base == ("id", "p") and names == ["tokens"]:
                return self.call_with("act::token_at", [self.expr(e[2])])
            raise Untranslatable("indexing")
        if tag == "call":
            return self.call(e)
        raise Untranslatable(f"node {tag}")

    def ident(self, name: str) -> str:
        if name in self.variables:
            return f"v_{name}.clone()"
        if name in CONSTANTS:
            return CONSTANTS[name]
        if name.endswith("_kind") and name[:-5] in self.kinds:
            return f"Some(V::Simple(Kind::{self.kinds[name[:-5]]}))"
        if name in self.kinds:
            return f"Some(V::Simple(Kind::{self.kinds[name]}))"
        raise Untranslatable(f"identifier {name}")

    def member(self, e) -> str:
        base, names = member_chain(e)
        if base == ("id", "p"):
            if names == ["mark"]:
                return "act::mark(p)"
            raise Untranslatable(f"p->{'.'.join(names)}")
        obj = self.expr(base)
        if len(names) == 3 and names[0] == "v":
            if names[1] == "Name" and names[2] == "id":
                return self.call_with("act::name_id", [obj])
            return self.call_with(f'act::node_field', [obj, rust_str(names[2])])
        if names == ["kind"]:
            return self.call_with("act::kind_of", [obj])
        if names in (["key"], ["value"]):
            return self.call_with("act::aux_field", [obj, rust_str(names[0])])
        if len(names) == 1 and names[0] in LOCATION_FIELDS:
            return self.call_with("act::attr_int", [obj, rust_str(names[0])])
        raise Untranslatable(f"member {'.'.join(names)}")

    def message(self, e) -> str:
        if e[0] == "str":
            return rust_str(e[1])
        if e[0] == "ternary":
            return (f"(if act::truthy(&{self.expr(e[1])}) {{ {self.message(e[2])} }} "
                    f"else {{ {self.message(e[3])} }})")
        raise Untranslatable("message must be a string literal")

    def args_vec(self, args) -> str:
        return "vec![" + ", ".join(self.expr(a) for a in args) + "]"

    def call(self, e) -> str:
        func = e[1]
        args = e[2]
        if func[0] != "id":
            raise Untranslatable("call of an expression")
        name = func[1]
        if name.startswith("_PyAST_"):
            kind = name[len("_PyAST_"):]
            if kind not in self.kinds:
                raise Untranslatable(f"unknown node {kind}")
            last = args[-1] if args else None
            if last == ("id", "EXTRA"):
                fields, loc = args[:-1], "loc"
            elif last is not None and member_chain(last) == (("id", "p"), ["arena"]):
                fields, loc = args[:-1], "Loc::default()"
            else:
                raise Untranslatable(f"{name} without EXTRA or p->arena")
            if len(fields) != self.kind_fields[self.kinds[kind]]:
                raise Untranslatable(f"{name}: {len(fields)} fields")
            values = [self.expr(a) for a in fields]
            binds = []
            names = []
            for v in values:
                if re.fullmatch(r"v_\w+\.clone\(\)|None|Some\(V::[\w]+\([\w:]+\)\)", v):
                    names.append(v)
                else:
                    t = self.tmp()
                    binds.append(f"let {t} = {v};")
                    names.append(t)
            call = f"p.mk(Kind::{self.kinds[kind]}, vec![{', '.join(names)}], {loc})"
            return "{ " + " ".join(binds) + f" {call} }}" if binds else call
        if name in ("CHECK", "CHECK_NULL_ALLOWED"):
            fn = "act::check" if name == "CHECK" else "act::check_null_allowed"
            return self.call_with(fn, [self.expr(args[1])])
        if name == "CHECK_VERSION":
            ver = args[1]
            if ver[0] != "num":
                raise Untranslatable("CHECK_VERSION version")
            return self.call_with("act::check_version", [str(ver[1]), self.message(args[2]), self.expr(args[3])])
        if name == "NEW_TYPE_COMMENT":
            return self.call_with("act::new_type_comment", [self.expr(args[1])])
        if name in RAISE:
            fn, nloc = RAISE[name]
            locs = [self.expr(a) for a in args[:nloc]]
            msg = self.message(args[nloc])
            rest = self.args_vec(args[nloc + 1:])
            return self.call_with(f"act::{fn}", locs + [msg, rest])
        if name == "RAISE_ERROR_KNOWN_LOCATION":
            if args[0] != ("id", "p") or args[1] != ("id", "PyExc_SyntaxError"):
                raise Untranslatable("RAISE_ERROR_KNOWN_LOCATION type")
            locs = [self.expr(a) for a in args[2:6]]
            return self.call_with("act::raise_error_known_location",
                                  locs + [self.message(args[6]), self.args_vec(args[7:])])
        if name == "RAISE_SYNTAX_ERROR_INVALID_TARGET":
            return self.call_with("act::raise_syntax_error_invalid_target", [self.expr(args[0]), self.expr(args[1])])
        if name in ("PyPegen_first_item", "PyPegen_last_item"):
            fn = "act::first_item" if name == "PyPegen_first_item" else "act::last_item"
            return self.call_with(fn, [self.expr(args[0])])
        if name == "asdl_seq_LEN":
            return self.call_with("act::seq_len", [self.expr(args[0])])
        if name == "asdl_seq_GET":
            return self.call_with("act::seq_get", [self.expr(args[0]), self.expr(args[1])])
        if name == "PyErr_Occurred" and not args:
            return "act::err_occurred(p)"
        if name == "PyBytes_AS_STRING":
            base, names = member_chain(args[0])
            if names != ["bytes"]:
                raise Untranslatable("PyBytes_AS_STRING of a non-token")
            return self.call_with("act::token_str", [self.expr(base)])
        if name == "_PyPegen_dummy_name":
            return "act::dummy_name(p)"
        if name.startswith("_PyPegen_"):
            helper = name[len("_PyPegen_"):]
            if args and args[0] == ("id", "p"):
                args = args[1:]
            out = []
            for a in args:
                if a == ("id", "EXTRA"):
                    out.append("loc")
                else:
                    out.append(self.expr(a))
            return self.call_with(f"act::{helper}", out)
        raise Untranslatable(f"call of {name}")
