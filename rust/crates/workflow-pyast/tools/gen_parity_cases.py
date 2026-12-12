#!/usr/bin/env python3
"""Write the parity cases of the workflow-pyast ops (`pyast.parse`, `pyast.walk`)
under rust/parity/cases/pyast-*/case.json. Their expected/ outputs are then
recorded with `python3 rust/parity/parity.py record rust/parity/cases/pyast-...`.

Usage: gen_parity_cases.py [--mutants N] [--seed S] [--real PATH ...]

The committed set is `--mutants 12 --seed 0 --real scripts/workflow_forge.py`
(77 cases): a first commit held 40 mutants (`--mutants 40`, 105 cases with
today's hand-written ones), then the set was trimmed to two mutants per base
source (see PYAST.md, "Parity ops", for the coverage and mutant runs).

The hand-written cases cover what `_static_import_closure` acts on: absolute,
relative and dynamic imports, the first hit in ast.walk's breadth-first order,
syntax errors (str(exc)), SyntaxWarnings, NUL, a BOM, the int digit limit, the
MAXSTACK MemoryError frame, the ValueError and UnicodeDecodeError ast.parse can
raise; every failure is answered as data. Seeded character mutants of a few of them follow, and a real
Workflow file per --real path (relative to the repository root). The case
files are a pure function of the arguments. Python standard library only.
"""
from __future__ import annotations

import json
import os
import pathlib
import random
import sys

HERE = pathlib.Path(__file__).resolve().parent
REPO = HERE.parents[3]
CASES = REPO / "rust" / "parity" / "cases"
FILENAME = "pkg/mod.py"

sys.path.insert(0, str(HERE))
import oracle  # noqa: E402

PARSE = {
    "import-absolute": "import a.b as c, d\nfrom e.f import g, h as i\n",
    "import-relative-one-dot": "from . import x\n",
    "import-relative-two-dots": "from ..pkg import y\n",
    "import-relative-ellipsis": "from ...a.b import c\n",
    "import-relative-in-function": "def f():\n    from .m import n\n",
    "import-future-after-docstring": "'''doc'''\nfrom __future__ import annotations\nimport x\n",
    "import-nfkc-name": "import \ufb01le\n",
    "dynamic-import-module": "import importlib\nimportlib.import_module('x')\n",
    "dynamic-dunder-import": "m = __import__('os')\n",
    "dynamic-exec": "exec('import os')\n",
    "dynamic-eval": "eval('1')\n",
    "dynamic-import-module-other-object": "loader.import_module(name)\n",
    "call-of-a-call": "f()(x)\n",
    "bfs-first-hit-order": ("def f():\n    import a\n    exec('x')\nimport b\nclass C:\n"
                            "    from .c import d\n"),
    "bfs-try-blocks": ("try:\n    import a\nexcept ImportError:\n    import b\nelse:\n    import c\n"
                       "finally:\n    __import__('d')\n"),
    "bfs-nested-calls": "x = f(g(h()), k=__import__('z'))\n",
    "crlf-source": "import a\r\nimport b\r\n",
    "empty-source": "",
    "comment-only": "# just a comment",
    "duplicate-arguments-accepted": "def f(x, x): pass\n",
    "match-and-type-params": "match x:\n    case [1, *r]: pass\ntype A[T] = list[T]\n",
    "async-await": "async def f():\n    await g()\n",
    "error-unclosed-paren": "x = (\n",
    "error-bad-def": "def f(:\n    pass\n",
    "error-print-statement": "print 'x'\n",
    "error-expected-indent": "if x:\npass\n",
    "error-unexpected-indent": "  x = 1\n",
    "error-tab-error": "if 1:\n\tx\n        y\n",
    "error-unterminated-string": "'abc\n",
    "error-unterminated-triple-string": "x = '''abc\n",
    "error-fstring-expecting-brace": "f'{'\n",
    "error-trailing-operator": "x = 1 +\n",
    "error-class-no-name": "class:\n",
    "error-invalid-character": "a $ b\n",
    "error-too-many-parens": "(" * 201 + "\n",
    "error-leading-zeros": "x = 0777\n",
    "error-invalid-decimal": "1abc\n",
    "error-import-nothing": "import\n",
    "error-from-import-nothing": "from x import\n",
    "error-star-import-mixed": "from . import *, x\n",
    "error-unindent-mismatch": "if x:\n    a\n  b\n",
    "error-non-printable": "a\u00a0= 1\n",
    "error-assign-to-literal": "1 = x\n",
    "warning-invalid-escape": "x = '\\d'\n",
    "warning-invalid-decimal-literal": "y = 1if 1 else 2\n",
    "warning-fstring-brace-escape": "f'\\{x}'\n",
    "warning-bytes-escape": "b = b'\\q'\n",
    "warning-octal-escape": "x = '\\777'\n",
    "warnings-then-error": "x = '\\d'\ny = 2if 1 else 3\nz = (\n",
    "nul-byte": "a\x00b\n",
    "bom": "\ufeffx = 1\n",
    "digit-limit-4300-ok": "x = " + "1" * 4300 + "\n",
    "digit-limit-4301-error": "x = " + "1" * 4301 + "\n",
    "maxstack-5968-ok": "-" * 5968 + "1\n",
    "maxstack-5969-memoryerror": "-" * 5969 + "1\n",
    "valueerror-none-identifier": "\U0001d40done = 1\n",
    "unicodedecodeerror-format-spec": "f'{x:\\N{NOPE}}'\n",
}

WALK = {
    "walk-bfs-first-hit-order": PARSE["bfs-first-hit-order"],
    "walk-defs-aliases-constants": ("from a import b as c\nclass K(B, metaclass=M):\n"
                                    "    def m(self, x=1.5, *a, y=None, **k):\n        return ..., b'z', 2j\n"),
    "walk-async-def-attribute": "async def g(a):\n    x = -a + b\n    return await m.attr(k=f'{a=}')\n",
    "walk-syntax-error": "x = (\n",
    "walk-maxstack-memoryerror": PARSE["maxstack-5969-memoryerror"],
    "walk-nul-byte": PARSE["nul-byte"],
}

MUTANT_BASES = ["bfs-first-hit-order", "bfs-try-blocks", "import-absolute", "dynamic-import-module",
                "match-and-type-params", "warnings-then-error"]


def case(cid: str, op: str, source: str, filename: str = FILENAME) -> dict:
    return {
        "id": cid,
        "kind": "function",
        "description": f"ast.parse via the {op} op (workflow-pyast, D-017)",
        "function": {
            "python": f"parity_wrappers.{op.replace('.', '_')}",
            "rust_op": op,
            "rust_shim": ["{RUST_TARGET}/workflow-core-parity-shim"],
        },
        "args": [source, filename],
        "kwargs": {},
        "env": {},
        "normalize": [],
        "cwd_tree": False,
    }


def write(c: dict) -> None:
    d = CASES / c["id"]
    d.mkdir(parents=True, exist_ok=True)
    (d / "case.json").write_text(json.dumps(c, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


def real_path(path):
    """A `--real` path; one under `scripts/` is read from the frozen Python (the parity oracle,
    rust/parity/README.md, "Which Python tree"), never from the installed tree."""
    parts = pathlib.PurePosixPath(path).parts
    if parts[:1] != ("scripts",):
        return REPO / path
    import importlib.util
    spec = importlib.util.spec_from_file_location("parity_oracle", REPO / "rust" / "parity" / "oracle.py")
    parity_oracle = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(parity_oracle)
    return parity_oracle.frozen_scripts().joinpath(*parts[1:])


def main(argv: list[str]) -> int:
    n_mutants, seed, real = 0, 0, []
    i = 0
    while i < len(argv):
        if argv[i] == "--mutants":
            n_mutants = int(argv[i + 1])
            i += 2
        elif argv[i] == "--seed":
            seed = int(argv[i + 1])
            i += 2
        elif argv[i] == "--real":
            real.append(argv[i + 1])
            i += 2
        else:
            print(__doc__, file=sys.stderr)
            return 2
    for name, src in PARSE.items():
        write(case(f"pyast-parse-{name}", "pyast.parse", src))
    for name, src in WALK.items():
        write(case(f"pyast-{name}", "pyast.walk", src))
    # The closure passes repository-relative paths; a warning carries it as given.
    write(case("pyast-parse-warnings-repo-relative-filename", "pyast.parse", PARSE["warnings-then-error"],
               "scripts/workflow_state.py"))
    rng = random.Random(seed)
    for k in range(n_mutants):
        base = PARSE[MUTANT_BASES[k % len(MUTANT_BASES)]]
        src = oracle.mutate(rng, base)
        if "\0" in src:
            continue
        write(case(f"pyast-parse-mutant-{seed}-{k:03d}", "pyast.parse", src))
    for path in real:
        text = real_path(path).read_text(encoding="utf-8")
        slug = os.path.basename(path).replace(".py", "").replace("_", "-")
        write(case(f"pyast-parse-real-{slug}", "pyast.parse", text))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
