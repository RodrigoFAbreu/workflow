#!/usr/bin/env python3
"""Print every AST class of grammar/Python.asdl, in ASDL order, as
`<name> <_fields joined by commas> <true|false: has location _attributes>`
from the running interpreter's `ast` module, for the workflow-pyast test
`ast_kinds_have_the_reference_fields`. Standard library only."""
import ast
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import pyast_asdl  # noqa: E402

ASDL = pathlib.Path(__file__).resolve().parents[1] / "crates" / "workflow-pyast" / "grammar" / "Python.asdl"
for ctor in pyast_asdl.parse_asdl(ASDL.read_text(encoding="utf-8")):
    cls = getattr(ast, ctor.name)
    located = "true" if cls._attributes else "false"
    print(f"{ctor.name} {','.join(cls._fields)} {located}")
