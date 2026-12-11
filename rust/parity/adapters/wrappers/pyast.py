"""Parity wrappers: workflow-pyast (D-017): ast.parse as _static_import_closure calls it.

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""


# --- workflow-pyast (D-017): ast.parse as _static_import_closure calls it ------
# `ast.parse(text, filename=path)` under the warnings filter "always" with the
# warnings recorded (the closure's process prints every SyntaxWarning: the
# filter's registry is NULL, so each parse warns again). Every failure is
# answered as data, `{class, str, lineno}`: a SyntaxError or subclass (the
# closure turns it into its refusal with `str(exc)`) and any other exception
# (MemoryError at the depth limit, ValueError, UnicodeDecodeError, which pass
# through the closure's `except SyntaxError`; lineno is null for them).
# `.text` and `.offset` are not answered: CPython reads them from the file at
# `filename` when one exists, and nothing the closure does uses them.

import ast as _ast  # noqa: E402
import warnings as _warnings  # noqa: E402


def _pyast_tree(source, filename):
    with _warnings.catch_warnings(record=True) as caught:
        _warnings.simplefilter("always")
        try:
            tree, error = _ast.parse(source, filename=filename), None
        except Exception as exc:  # noqa: BLE001 - every failure is answered
            tree = None
            lineno = exc.lineno if isinstance(exc, SyntaxError) else None
            error = {"class": type(exc).__name__, "str": str(exc), "lineno": lineno}
    warnings_ = [[w.category.__name__, w.filename, w.lineno, str(w.message)] for w in caught]
    return tree, error, warnings_


def _pyast_closure_payload(node):
    """What `_static_import_closure` reads of a node, or None."""
    if isinstance(node, _ast.Import):
        return ["Import", [a.name for a in node.names]]
    if isinstance(node, _ast.ImportFrom):
        return ["ImportFrom", node.module, node.level]
    if isinstance(node, _ast.Call):
        func = node.func
        if isinstance(func, _ast.Attribute):
            return ["Call", "Attribute", func.attr]
        if isinstance(func, _ast.Name):
            return ["Call", "Name", func.id]
        return ["Call", type(func).__name__, None]
    return None


def pyast_parse(source, filename):
    """{ok, error: {class, str, lineno} | null, warnings: [[category, filename, lineno, message]],
    walk: [class names in ast.walk order], payloads: [closure payloads in walk order]}."""
    tree, error, warnings_ = _pyast_tree(source, filename)
    walk, payloads = [], []
    if tree is not None:
        for node in _ast.walk(tree):
            walk.append(type(node).__name__)
            payload = _pyast_closure_payload(node)
            if payload is not None:
                payloads.append(payload)
    return {"ok": tree is not None, "error": error, "warnings": warnings_, "walk": walk, "payloads": payloads}


def _pyast_detail(node):
    if isinstance(node, _ast.Name):
        return node.id
    if isinstance(node, _ast.Attribute):
        return node.attr
    if isinstance(node, _ast.alias):
        return [node.name, node.asname]
    if isinstance(node, _ast.ImportFrom):
        return [node.module, node.level]
    if isinstance(node, (_ast.FunctionDef, _ast.AsyncFunctionDef, _ast.ClassDef)):
        return node.name
    if isinstance(node, (_ast.arg, _ast.keyword)):
        return node.arg
    if isinstance(node, _ast.Constant):
        return type(node.value).__name__
    return None


def pyast_walk(source, filename):
    """[[class, detail]] for every node `ast.walk(ast.parse(source, filename))` visits;
    the parse's exception (SyntaxError included) propagates."""
    with _warnings.catch_warnings():
        _warnings.simplefilter("ignore")
        tree = _ast.parse(source, filename=filename)
    return [[type(n).__name__, _pyast_detail(n)] for n in _ast.walk(tree)]
