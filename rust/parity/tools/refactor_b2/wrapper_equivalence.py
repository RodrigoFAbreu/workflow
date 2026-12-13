#!/usr/bin/env python3
"""Refactor B2's proof that splitting `parity_wrappers.py` changed no wrapper. Import the single
module from before the split (OLD) and the registry, and check every public def of OLD: the
registry answers it, with the same code (the instruction streams, so line numbers aside; a class
body's `__firstlineno__` aside), the same defaults, and the same globals, followed recursively
(a module global must be the same module object, a helper the same code, a constant equal).
Prints each difference and the totals; exit 1 on any.
Usage: git show 52b14853c6:rust/parity/adapters/parity_wrappers.py > OLD; wrapper_equivalence.py OLD"""
import ast
import builtins
import dis
import importlib.util
import pathlib
import sys
import types

R = str(pathlib.Path(__file__).resolve().parents[4])
sys.path.append(R + "/rust/parity")
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
sys.path[:0] = [str(frozen_scripts()), R + "/rust/parity/adapters"]
spec = importlib.util.spec_from_file_location("old_pw", sys.argv[1])
old = importlib.util.module_from_spec(spec); spec.loader.exec_module(old)
import parity_wrappers as new
defs = [n.name for n in ast.parse(open(sys.argv[1]).read()).body if isinstance(n, (ast.FunctionDef, ast.ClassDef))]
public = [d for d in defs if not d.startswith("_")]
memo = {}
def _ins(c):
    out = list(dis.get_instructions(c))
    keep = []
    for i, x in enumerate(out):
        if i + 1 < len(out) and out[i + 1].opname == "STORE_NAME" and out[i + 1].argval == "__firstlineno__":
            continue  # a class body stores its own first line number (3.13+)
        keep.append(x)
    return keep
def code_eq(a, b):
    if (a.co_argcount, a.co_kwonlyargcount, a.co_posonlyargcount, a.co_flags, a.co_freevars, a.co_cellvars,
        a.co_varnames, a.co_name) != \
       (b.co_argcount, b.co_kwonlyargcount, b.co_posonlyargcount, b.co_flags, b.co_freevars, b.co_cellvars,
        b.co_varnames, b.co_name): return False
    ia, ib = _ins(a), _ins(b)
    if len(ia) != len(ib): return False
    for x, y in zip(ia, ib):
        if x.opname != y.opname: return False
        if isinstance(x.argval, types.CodeType):
            if not (isinstance(y.argval, types.CodeType) and code_eq(x.argval, y.argval)): return False
        elif x.opname.startswith(("JUMP", "POP_JUMP", "FOR_ITER", "SEND", "END_ASYNC_FOR")) or x.opname in ("SETUP_FINALLY",):
            if x.arg != y.arg: return False
        elif type(x.argval) != type(y.argval) or x.argval != y.argval: return False
    return True
def all_names(c):
    out = {i.argval for i in dis.get_instructions(c) if i.opname in ("LOAD_GLOBAL", "LOAD_NAME", "STORE_GLOBAL", "DELETE_GLOBAL")}
    for k in c.co_consts:
        if isinstance(k, types.CodeType): out |= all_names(k)
    return out
MISSING = object()
def obj_eq(a, b, why):
    if a is b: return True
    key = (id(a), id(b))
    if key in memo: return memo[key]
    memo[key] = True
    ok = True
    if isinstance(a, types.FunctionType) and isinstance(b, types.FunctionType):
        ok = code_eq(a.__code__, b.__code__) and len(a.__defaults__ or ()) == len(b.__defaults__ or ()) \
            and all(obj_eq(x, y, why + "(default)") for x, y in zip(a.__defaults__ or (), b.__defaults__ or ())) \
            and a.__kwdefaults__ == b.__kwdefaults__
        if ok:
            for n in sorted(all_names(a.__code__) - {"__name__"}):
                ga = a.__globals__.get(n, MISSING); gb = b.__globals__.get(n, MISSING)
                if ga is MISSING and gb is MISSING: continue   # attribute name or builtin
                if ga is MISSING or gb is MISSING:
                    # attribute names appear in co_names too; only a real global differs
                    if (ga is MISSING and hasattr(builtins, n) and gb is getattr(builtins, n)): continue
                    print("GLOBAL presence differs", why, n, ga is MISSING, gb is MISSING); ok = False; continue
                if not obj_eq(ga, gb, why + "->" + n): ok = False
    elif isinstance(a, type) and isinstance(b, type):
        ok = a.__name__ == b.__name__ and set(vars(a)) == set(vars(b))
        for k in vars(a):
            va, vb = vars(a)[k], vars(b)[k]
            if isinstance(va, (types.FunctionType, staticmethod, classmethod)):
                va = getattr(va, "__func__", va); vb = getattr(vb, "__func__", vb)
                ok = ok and obj_eq(va, vb, why + "." + k)
    elif isinstance(a, types.ModuleType):
        ok = a is b
    else:
        try: ok = type(a) == type(b) and (a == b or repr(a) == repr(b))
        except Exception: ok = repr(a) == repr(b)
        if not ok and type(a) is object and type(b) is object: ok = True  # sentinels
    if not ok: print("DIFF", why, type(a), type(b))
    memo[key] = ok
    return ok
bad = 0
for d in defs:
    a = getattr(old, d)
    if d.startswith("_"):
        continue
    b = getattr(new, d, MISSING)
    if b is MISSING: print("MISSING in registry", d); bad += 1; continue
    if not obj_eq(a, b, d): bad += 1
newpub = {k for k, v in vars(new).items() if not k.startswith("_") and isinstance(v, (types.FunctionType, type)) and v.__module__.startswith("wrappers.")}
print("defs", len(defs), "public", len(public), "registry public callables", len(newpub), "extra", sorted(newpub - set(public)))
print("BAD", bad)
sys.exit(1 if bad else 0)
