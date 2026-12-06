"""Python.asdl for the workflow-pyast port: a small reader of the ASDL file and
the Rust tables of the AST kinds (`src/generated/ast.rs`).

Every constructor, product type and simple-sum member becomes a `Kind`; its
fields keep the ASDL order, which is the `_fields` order `ast.walk` follows.
Standard library only.
"""
from __future__ import annotations

import re
from dataclasses import dataclass


@dataclass
class Field:
    type: str
    name: str
    opt: bool
    seq: bool


@dataclass
class Ctor:
    name: str            # the Python class name
    fields: list[Field]
    located: bool        # has the lineno/col_offset/... attributes
    simple: bool         # a member of a simple sum (expr_context, operator, ...)
    type_name: str       # the ASDL type it belongs to


BUILTINS = {"identifier", "int", "string", "constant"}


def parse_fields(text: str) -> list[Field]:
    out = []
    for part in [x.strip() for x in text.split(",") if x.strip()]:
        typ, name = part.split()
        seq = opt = False
        if typ.endswith("?*"):
            typ, opt, seq = typ[:-2], True, True
        elif typ.endswith("*"):
            typ, seq = typ[:-1], True
        elif typ.endswith("?"):
            typ, opt = typ[:-1], True
        out.append(Field(typ, name, opt, seq))
    return out


def parse_asdl(text: str) -> list[Ctor]:
    text = re.sub(r"--[^\n]*", "", text)
    body = text[text.index("{") + 1:text.rindex("}")]
    defs = re.findall(r"(\w+)\s*=\s*(.*?)(?=\n\s*\w+\s*=|\Z)", body, re.S)
    ctors: list[Ctor] = []
    for type_name, rhs in defs:
        rhs = " ".join(rhs.split())
        attrs = False
        m = re.search(r"attributes\s*\((.*)\)\s*$", rhs)
        if m:
            attrs = True
            rhs = rhs[:m.start()].strip()
        if rhs.startswith("("):
            fields = parse_fields(rhs[1:rhs.rindex(")")])
            ctors.append(Ctor(type_name, fields, attrs, False, type_name))
            continue
        alts = [a.strip() for a in split_top(rhs, "|")]
        simple = all("(" not in a for a in alts)
        for alt in alts:
            if "(" in alt:
                name = alt[:alt.index("(")].strip()
                fields = parse_fields(alt[alt.index("(") + 1:alt.rindex(")")])
            else:
                name, fields = alt, []
            ctors.append(Ctor(name, fields, attrs and not simple, simple, type_name))
    return ctors


def split_top(text: str, sep: str) -> list[str]:
    out, depth, cur = [], 0, ""
    for c in text:
        if c == "(":
            depth += 1
        elif c == ")":
            depth -= 1
        if c == sep and depth == 0:
            out.append(cur)
            cur = ""
        else:
            cur += c
    out.append(cur)
    return out


def rust_variant(name: str) -> str:
    return "".join(part[:1].upper() + part[1:] for part in name.split("_"))


def field_ty(f: Field, simple_types: set[str]) -> str:
    if f.type == "identifier":
        return "Ty::Ident"
    if f.type == "int":
        return "Ty::Int"
    if f.type == "string":
        return "Ty::Str"
    if f.type == "constant":
        return "Ty::Constant"
    if f.type in simple_types:
        return "Ty::Simple"
    return "Ty::Node"


def gen_ast_rs(ctors: list[Ctor], header: str) -> str:
    simple_types = {c.type_name for c in ctors if c.simple}
    n = len(ctors)
    out = [header, "//! The AST kinds and their fields (from `grammar/Python.asdl`).\n\n",
           "use crate::ast::{FieldSpec, Ty};\n\n",
           "/// Every AST class: constructors, product types and simple-sum members.\n",
           "#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]\n",
           "pub enum Kind {\n"]
    for c in ctors:
        out.append(f"    /// `ast.{c.name}`.\n    {rust_variant(c.name)},\n")
    out.append("}\n\n")
    out.append(f"/// The number of kinds.\npub const N_KINDS: usize = {n};\n\n")
    out.append(f"/// Every kind, in declaration order.\npub static ALL_KINDS: [Kind; {n}] = [\n")
    out += [f"    Kind::{rust_variant(c.name)},\n" for c in ctors]
    out.append("];\n\n")
    out.append(f"/// The Python class names.\npub static KIND_NAMES: [&str; {n}] = [\n")
    out += [f'    "{c.name}",\n' for c in ctors]
    out.append("];\n\n")
    out.append(f"/// The ASDL type each kind belongs to.\npub static KIND_TYPES: [&str; {n}] = [\n")
    out += [f'    "{c.type_name}",\n' for c in ctors]
    out.append("];\n\n")
    out.append(f"/// Whether a kind carries `lineno`, `col_offset`, `end_lineno`, `end_col_offset`.\n"
               f"pub static LOCATED: [bool; {n}] = [\n")
    out += [f"    {'true' if c.located else 'false'},\n" for c in ctors]
    out.append("];\n\n")
    out.append(f"/// Whether a kind is a member of a simple sum (a singleton with no fields).\n"
               f"pub static SIMPLE: [bool; {n}] = [\n")
    out += [f"    {'true' if c.simple else 'false'},\n" for c in ctors]
    out.append("];\n\n")
    out.append(f"/// The fields of each kind, in `_fields` order.\npub static FIELDS: [&[FieldSpec]; {n}] = [\n")
    for c in ctors:
        if not c.fields:
            out.append("    &[],\n")
            continue
        out.append("    &[\n")
        for f in c.fields:
            out.append(f'        FieldSpec {{ name: "{f.name}", ty: {field_ty(f, simple_types)}, '
                       f"opt: {'true' if f.opt else 'false'}, seq: {'true' if f.seq else 'false'} }},\n")
        out.append("    ],\n")
    out.append("];\n")
    return "".join(out)
