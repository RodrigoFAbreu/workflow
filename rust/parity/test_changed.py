"""`changed`, `--cases-from` and `coverage --cases-from`: on a pull request CI runs
`both` only over the cases the change can affect (README.md, "Sharding")."""
import ast
import contextlib
import io
import json
import os
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import parity  # noqa: E402

PY = sys.executable
CASES = "rust/parity/cases"


def run(*argv):
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = parity.main(list(argv))
    return code, out.getvalue(), err.getvalue()


BASE = textwrap.dedent('''\
    import json
    import workflow_state as ws


    def _helper(x):
        return json.dumps(x)


    def wrap_a(x):
        return _helper(x)


    def fp_dispatch(func, *args):
        return globals()["fp_" + func](*args)


    def fp_one(x):
        return x
    ''')


class AppendedNamesTest(unittest.TestCase):
    def names(self, head, base=BASE):
        return parity.appended_names(base, head, "parity_wrappers")[0]

    def test_a_pure_appended_def_is_the_only_name(self):
        self.assertEqual(self.names(BASE + "\n\ndef wrap_b(x, y=1, *, z=(1, 'a'), w=None):\n    return x\n"),
                         {"wrap_b"})
        self.assertEqual(self.names(BASE + "\n\nasync def wrap_c():\n    pass\n"), {"wrap_c"})

    def test_a_def_may_be_appended_between_existing_statements(self):
        head = BASE.replace("\n\ndef wrap_a", "\n\ndef wrap_new(x):\n    return x\n\n\ndef wrap_a")
        self.assertEqual(self.names(head), {"wrap_new"})

    def test_a_new_import_of_a_fresh_name_is_admitted(self):
        self.assertEqual(self.names(BASE + "import json as _json  # noqa: E402\n"), {"_json"})
        self.assertEqual(self.names(BASE + "from workflow_state import load as _load\n"), {"_load"})

    def test_an_inert_class_is_admitted(self):
        head = BASE + textwrap.dedent('''
            class Box(object):
                """Doc."""
                size = 3

                @staticmethod
                def make(x=None):
                    return x
            ''')
        self.assertEqual(self.names(head), {"Box"})

    def test_comments_and_blank_lines_between_statements_change_nothing(self):
        head = BASE.replace("\n\ndef wrap_a", "\n# a comment\n\n\n\ndef wrap_a")
        self.assertEqual(self.names(head), set())

    def assert_falls_back(self, head, needle, base=BASE):
        names, why = parity.appended_names(base, head, "parity_wrappers")
        self.assertIsNone(names, why)
        self.assertIn(needle, why)

    # The four the other lane asked for.
    def test_a_shadowing_def_falls_back(self):
        self.assert_falls_back(BASE + "\n\ndef _helper(x):\n    return x\n", "_helper shadows")

    def test_a_module_level_patch_falls_back(self):
        self.assert_falls_back(BASE + "\nws.foo = wrap_a\n", "new or changed top-level Assign")

    def test_an_import_rebinding_an_existing_name_falls_back(self):
        self.assert_falls_back(BASE + "import workflow_state as json\n", "json shadows")
        self.assert_falls_back(BASE + "from workflow_state import load as wrap_a\n", "wrap_a shadows")

    def test_a_new_def_with_a_call_decorator_falls_back(self):
        self.assert_falls_back(BASE + "\n\n@register('x')\ndef wrap_b():\n    pass\n", "runs code when it is created")
        # Any decorator: a plain name runs at import too.
        self.assert_falls_back(BASE + "\n\n@_helper\ndef wrap_b():\n    pass\n", "runs code when it is created")

    def test_other_new_statements_fall_back(self):
        for stmt, kind in (("X = 1\n", "Assign"), ("X += 1\n", "AugAssign"), ("X: int = 1\n", "AnnAssign"),
                           ("print('x')\n", "Expr"), ("if True:\n    pass\n", "If"),
                           ("try:\n    pass\nexcept Exception:\n    pass\n", "Try"),
                           ("with open('x'):\n    pass\n", "With"), ("for i in []:\n    pass\n", "For")):
            with self.subTest(kind=kind):
                self.assert_falls_back(BASE + stmt, "top-level " + kind)

    def test_an_existing_statement_that_changes_moves_or_goes_falls_back(self):
        self.assert_falls_back(BASE.replace("return _helper(x)", "return _helper(x) + 1"),
                               "new wrap_a shadows")
        self.assert_falls_back(BASE.replace("import json\n", "import  json\n"), "new json shadows")
        self.assert_falls_back(BASE.replace("def fp_one(x):\n    return x\n", ""), "went")
        moved = BASE.replace("import json\nimport workflow_state as ws\n", "import workflow_state as ws\nimport json\n")
        self.assertIsNone(self.names(moved))

    def test_a_name_existing_code_already_reaches_falls_back(self):
        base = BASE + "\n\ndef wrap_late():\n    return later()\n"
        self.assert_falls_back(base + "\n\ndef later():\n    return 1\n", "later shadows or is reachable", base=base)
        base = BASE + "\n\ndef wrap_attr(m):\n    return getattr(m, 'by_name')()\n"
        self.assert_falls_back(base + "\n\ndef by_name():\n    return 1\n", "by_name shadows", base=base)

    def test_constant_key_sys_modules_of_another_module_is_not_dynamic(self):
        base = BASE + "\n\ndef w():\n    import sys\n    return sys.modules.get('other_mod')\n"
        names, _ = parity.appended_names(base, base + "\n\ndef wrap_b():\n    pass\n", "parity_wrappers")
        self.assertEqual(names, {"wrap_b"})
        for key in ("parity_wrappers", "adapters.parity_wrappers", "parity_wrappers.sub"):
            with self.subTest(key=key):
                own = BASE + "\n\ndef w():\n    import sys\n    return sys.modules['%s']\n" % key
                self.assert_falls_back(own + "\n\ndef wrap_b():\n    pass\n", "dynamically", base=own)
        via = BASE + "\n\ndef w():\n    import sys\n    return getattr(sys, 'modules')['other_mod']\n"
        self.assert_falls_back(via + "\n\ndef wrap_b():\n    pass\n", "dynamically", base=via)

    def test_a_name_under_a_globals_prefix_falls_back(self):
        self.assert_falls_back(BASE + "\n\ndef fp_two(x):\n    return x\n", "fp_two shadows")

    def test_unbounded_dynamic_lookups_admit_nothing(self):
        for extra in ("\n\ndef w(n):\n    return eval(n)\n", "\n\ndef w():\n    return vars()\n",
                      "\n\ndef w(n):\n    import sys\n    return sys.modules[__name__]\n",
                      "\n\ndef __getattr__(n):\n    return n\n",
                      "\n\ndef w(n):\n    import parity_wrappers\n    return parity_wrappers\n"):
            with self.subTest(extra=extra):
                base = BASE + extra
                self.assert_falls_back(base + "\n\ndef wrap_b():\n    pass\n", "dynamically", base=base)
        base = BASE + "\n\ndef w(n):\n    return globals()[n]\n"
        self.assert_falls_back(base + "\n\ndef wrap_b():\n    pass\n", "globals()", base=base)

    def test_creation_time_code_in_a_new_def_or_class_falls_back(self):
        for stmt in ("def wrap_b(x=_helper(1)):\n    pass\n", "def wrap_b(x=[i for i in ()]):\n    pass\n",
                     "class B(Base, metaclass=M):\n    pass\n", "class B(make()):\n    pass\n",
                     "class B:\n    ws.patch = 1\n", "class B:\n    x = _helper(1)\n",
                     "@dataclass\nclass B:\n    pass\n"):
            with self.subTest(stmt=stmt):
                self.assert_falls_back(BASE + "\n\n" + stmt, "when it is created")

    def test_an_import_that_may_run_new_code_falls_back(self):
        for stmt in ("import this\n", "import workflow_forge as forge\n", "from . import x\n",
                     "from json import *\n"):
            with self.subTest(stmt=stmt):
                self.assert_falls_back(BASE + stmt, "new import")

    def test_a_future_import_falls_back(self):  # S3: it changes how the whole module compiles
        base = "from __future__ import annotations\n" + BASE
        for b in (BASE, base):
            with self.subTest(base=b[:20]):
                self.assert_falls_back(b + "from __future__ import annotations\n", "new import", base=b)

    def test_an_append_that_may_break_the_import_falls_back(self):  # S4
        for stmt in ("def zz(y=zz_undefined):\n    pass\n", "def zz(y=json.dumps):\n    pass\n",
                     "def zz(*, y=-1):\n    pass\n", "def zz(y=(1, zz_undefined)):\n    pass\n",
                     "class Zz:\n    def m(self, y=zz_undefined):\n        pass\n"):
            with self.subTest(stmt=stmt):
                self.assert_falls_back(BASE + "\n\n" + stmt, "when it is created")
        for stmt in ("import msvcrt\n", "import hashlib\n", "from os import path as _p\n"):
            with self.subTest(stmt=stmt):
                self.assert_falls_back(BASE + stmt, "new import")

    def test_lines_split_on_newlines_only(self):  # B2
        # \x0c, \x1c and U+2028 inside a statement: str.splitlines() would break there
        # and shift every later statement off its ast line numbers.
        base = '_S = "a\x0cb\x1cc\u2028d"  # \x85\n' + BASE
        self.assertEqual(self.names(base + "\n\ndef wrap_t():\n    pass\n", base=base), {"wrap_t"})
        self.assert_falls_back(base.replace("def fp_one(x):\n    return x", "def fp_one(x):\n    return -x"),
                               "fp_one", base=base)
        # The same lines but a different AST is a change too.
        self.assertEqual(parity._segment(["x = 1"], ast.parse("x = 1").body[0])[1],
                         ast.dump(ast.parse("x = 1").body[0], include_attributes=False))
        cr = BASE.replace("\n", "\r")
        self.assertEqual(self.names(cr + "\rdef wrap_t():\r    pass\r", base=cr), {"wrap_t"})
        self.assert_falls_back(cr.replace("return x\r", "return -x\r"), "fp_one", base=cr)

    def test_a_base_or_head_that_does_not_parse_falls_back(self):
        self.assert_falls_back(BASE + "def (:\n", "does not parse")


class AdapterSelectionTest(unittest.TestCase):
    MODULES = {"parity_wrappers": {"wrap_a": {"c-a"}, "wrap_b": {"c-b1", "c-b2"}, "fp_dispatch": {"c-fp"}},
               "other_wrappers": {"f": {"c-o"}}}

    def select(self, rest, base, head, imports=()):
        return parity.adapter_selection(rest, base, head, self.MODULES, {"workflow_state"}, imports)[0]

    def test_an_append_selects_the_cases_calling_the_new_name_and_a_canary(self):
        # "c-a" is the canary (S4): one case of the module, so an append that breaks
        # the module's import fails somewhere.
        self.assertEqual(self.select("parity_wrappers.py", BASE, BASE + "\n\ndef wrap_b():\n    pass\n"),
                         {"c-a", "c-b1", "c-b2"})
        self.assertEqual(self.select("parity_wrappers.py", BASE, BASE + "\n\ndef unused():\n    pass\n"), {"c-a"})
        self.assertEqual(self.select("pw_common.py", "def h():\n    pass\n",
                                     "def h():\n    pass\n\n\ndef g():\n    pass\n"), set())

    def test_a_module_another_imports_selects_the_importers_cases(self):  # B1
        imports = {"parity_wrappers": {"json", "pw_common"}, "other_wrappers": {"parity_wrappers"},
                   "pw_common": {"os"}}
        old, new = "def h():\n    return 1\n", "def h():\n    return 2\n"
        every = {"c-a", "c-b1", "c-b2", "c-fp", "c-o"}
        self.assertEqual(self.select("pw_common.py", old, new, imports), every)
        self.assertEqual(self.select("pw_common.py", None, new, imports), every)
        self.assertEqual(self.select("pw_common.py", old, old + "\n\ndef g():\n    pass\n", imports), every)
        self.assertEqual(self.select("other_wrappers.py", "", "def f():\n    pass\n", imports), {"c-o"})
        # An import that cannot be followed affects every case.
        self.assertIsNone(self.select("pw_common.py", old, new, None))
        for src in ("import importlib\n", "m = __import__('pw_common')\n", "from . import pw_common\n",
                    "import sys\nm = sys.modules[name]\n", "def (:\n"):
            with self.subTest(src=src):
                self.assertIsNone(parity.adapter_imports({"parity_wrappers": src}))
        self.assertEqual(parity.adapter_imports({"parity_wrappers": "import pw_common.x as y\nfrom json import dumps\n"
                                                                    "def f():\n    import os\n"}),
                         {"parity_wrappers": {"pw_common", "json", "os"}})

    def test_constant_key_sys_modules_access_is_followed(self):
        for src in ("import sys\nm = sys.modules['pw_common.x']\n",
                    "import sys as _sys\n_sys.modules['pw_common'] = None\n",
                    "import sys\ndel sys.modules['pw_common']\n",
                    "import sys\nm = sys.modules.get('pw_common', None)\n"):
            with self.subTest(src=src):
                graph = parity.adapter_imports({"parity_wrappers": src})
                self.assertIn("pw_common", graph["parity_wrappers"])
        saved = parity.adapter_imports({"w": "import sys as _sys\ndef f(name):\n"
                                             "    s = _sys.modules.get('workflow_backlog', 0)\n"
                                             "    _sys.modules['workflow_backlog'] = None\n"
                                             "    del _sys.modules['workflow_backlog']\n"
                                             "    _sys.modules['workflow_backlog'] = s\n"})
        self.assertEqual(saved, {"w": {"sys", "workflow_backlog"}})

    def test_other_sys_modules_uses_fail_closed(self):
        for src in ("import sys\ndef f(name):\n    sys.modules[name] = None\n",
                    "import sys\ndef f(name):\n    return sys.modules.get(name)\n",
                    "import sys\ng(sys.modules)\n",
                    "import sys\nm = sys.modules\n",
                    "import sys\nfor k in sys.modules:\n    pass\n",
                    "import sys\nsys.modules.pop('x')\n",
                    "from sys import modules\n",
                    "import sys\nm = getattr(sys, 'modules')['x']\n",
                    "import sys\nm = getattr(sys, 'modules', {}).get('x')\n"):
            with self.subTest(src=src):
                self.assertIsNone(parity.adapter_imports({"parity_wrappers": src}))

    def test_computed_getattr_fails_closed_in_both_analyses(self):
        for call in ("getattr(sys, name)", "getattr(sys, f'{name}')",
                     "getattr(sys, attribute())", "getattr(*args)",
                     "getattr(sys, 'other', *args)", "getattr(sys)", "getattr()",
                     "getattr(sys, 42)"):
            with self.subTest(call=call):
                src = "import sys\nvalue = %s\n" % call
                self.assertIsNone(parity.adapter_imports({"w": src}))
                self.assertIn("getattr(computed)", parity._dynamic_uses(ast.parse(src), "w"))
        src = "import sys\nvalue = getattr(sys, 'other')\n"
        self.assertEqual(parity.adapter_imports({"w": src}), {"w": {"sys"}})
        self.assertEqual(parity._dynamic_uses(ast.parse(src), "w"), [])

    def test_aliased_getattr_and_attrgetter_fail_closed(self):
        cases = (
            ("from operator import attrgetter as ag\nf = ag(name)\n", "import(alias attrgetter)"),
            ("import operator as op\nf = op.attrgetter(name)\n", "import(alias operator)"),
            ("import builtins as b\nvalue = b.getattr(sys, name)\n", "import(alias builtins)"),
            ("from builtins import getattr as g\nvalue = g(sys, name)\n", "import(alias getattr)"),
            ("import builtins\nvalue = builtins.getattr(obj, name)\n", "getattr(computed)"),
            ("getattr\n", "getattr(alias)"),
            ("g = getattr\n", "getattr(alias)"),
            ("f(getattr)\n", "getattr(alias)"),
            ("import builtins\ng = builtins.getattr\n", "getattr(alias)"),
            ("import operator\nf = operator.attrgetter(name)\n", "attrgetter(computed)"),
            ("from operator import attrgetter\nf = attrgetter(name)\n", "attrgetter(computed)"),
            ("import operator\nf = operator.attrgetter('modules')\n", "attrgetter(computed)"),
            ("from operator import attrgetter\nf = attrgetter('a.modules.b')\n", "attrgetter(computed)"),
            ("from operator import attrgetter\ng = attrgetter\n", "attrgetter(alias)"),
            ("import operator\ng = operator.attrgetter\n", "attrgetter(alias)"),
        )
        for src, label in cases:
            with self.subTest(src=src):
                self.assertIsNone(parity.adapter_imports({"w": src}))
                self.assertIn(label, parity._dynamic_uses(ast.parse(src), "w"))

        followed = (
            ("import builtins\nvalue = builtins.getattr(obj, 'name')\n", {"builtins"}),
            ("from builtins import getattr\nvalue = getattr(obj, 'name')\n", {"builtins"}),
            ("import operator\nf = operator.attrgetter('name', 'child.value')\n", {"operator"}),
            ("from operator import attrgetter\nf = attrgetter('name')\n", {"operator"}),
        )
        for src, imports in followed:
            with self.subTest(src=src):
                self.assertEqual(parity.adapter_imports({"w": src}), {"w": imports})
                self.assertEqual(parity._dynamic_uses(ast.parse(src), "w"), [])

    def test_remaining_dynamic_name_lookups_are_refused(self):
        # Every subtest exercises a previously accepted append analysis, at both depths.
        forms = ["from sys import modules\nvalue = modules['w']",
                 "from sys import modules as m\nvalue = m['w']"]
        for name in sorted(parity._DYNAMIC_CALLS | parity._SCOPE_CALLS | {"globals"}):
            args = "" if name in parity._SCOPE_CALLS | {"globals"} else "'x'"
            forms.extend(("import builtins\nvalue = builtins.%s(%s)" % (name, args),
                          "alias = %s\nvalue = alias(%s)" % (name, args),
                          "from builtins import %s as alias\nvalue = alias(%s)" % (name, args)))
        for form in forms:
            for inside in (False, True):
                src = "def f():\n" + textwrap.indent(form, "    ") if inside else form
                with self.subTest(form=form, inside=inside):
                    self.assertTrue(parity._dynamic_uses(ast.parse(src), "w"))

    def test_safe_scope_and_unrelated_names_remain_followable(self):
        for form in ("value = vars(x)", "modules = {}\nvalue = modules['w']",
                     "value = foo.eval('x')", "import sys\nvalue = sys.modules['other']"):
            for inside in (False, True):
                src = "def f(modules):\n" + textwrap.indent(form, "    ") if inside else form
                with self.subTest(form=form, inside=inside):
                    self.assertEqual(parity._dynamic_uses(ast.parse(src), "w"), [])
        # A parameter or variable that shares a builtin's name is not the builtin, but a call by that name counts.
        for src in ("def f(dir):\n    return g(dir)\n", "def f():\n    vars = {}\n    return vars\n"):
            with self.subTest(src=src):
                self.assertEqual(parity._dynamic_uses(ast.parse(src), "w"), [])
        self.assertEqual(parity._dynamic_uses(ast.parse("def f(dir):\n    return dir()\n"), "w"), ["dir()"])

    def test_any_other_change_selects_every_case_of_the_module(self):
        self.assertEqual(self.select("parity_wrappers.py", BASE, BASE + "\nws.x = 1\n"), {"c-a", "c-b1", "c-b2", "c-fp"})
        self.assertEqual(self.select("other_wrappers.py", "", "def f():\n    pass\n"), {"c-o"})

    def test_a_new_module_selects_its_cases_unless_it_shadows(self):
        self.assertEqual(self.select("other_wrappers.py", None, "x = 1\n"), {"c-o"})
        self.assertIsNone(self.select("json.py", None, "x = 1\n"))
        self.assertIsNone(self.select("workflow_state.py", None, "x = 1\n"))
        # A shadowing module already there shadows for every case too.
        self.assertIsNone(self.select("json.py", "x = 1\n", "x = 1\n\n\ndef f():\n    pass\n"))

    def test_py_call_a_deletion_and_anything_but_a_module_affect_every_case(self):
        self.assertIsNone(self.select("py_call.py", "a\n", "b\n"))
        self.assertIsNone(self.select("parity_wrappers.py", BASE, None))
        self.assertIsNone(self.select("pkg/mod.py", None, "x = 1\n"))
        self.assertIsNone(self.select("notes.txt", None, "x\n"))


class SelectChangedTest(unittest.TestCase):
    HEAD = {CASES + "/" + c for c in ("a", "b", "c", "d")}
    BASE_DIRS = {CASES + "/" + c for c in ("a", "b", "c", "gone")}

    def select(self, paths, defects=None, adapters=None):
        return parity.select_changed(paths, CASES, self.HEAD, self.BASE_DIRS, defects, adapters)

    def test_every_file_of_a_case_selects_it(self):
        every, _, ids = self.select([CASES + "/a/case.json", CASES + "/b/expected/stdout",
                                     CASES + "/b/expected-rust/files/x", CASES + "/d/input/deep/file"])
        self.assertFalse(every)
        self.assertEqual(ids, ["a", "b", "d"])

    def test_a_deleted_case_selects_nothing(self):
        self.assertEqual(self.select([CASES + "/gone/case.json", CASES + "/gone/expected/stdout"]), (False, ["0 case(s) whose own files changed"], []))

    def test_a_shared_file_under_the_cases_selects_every_case(self):
        for path in (CASES + "/_sio/runner.py", CASES + "/.gitignore"):
            with self.subTest(path=path):
                every, reasons, ids = self.select([path, CASES + "/a/case.json"])
                self.assertTrue(every)
                self.assertEqual(ids, ["a", "b", "c", "d"])
                self.assertIn(path, reasons[0])

    def test_the_oracle_pin_and_the_harness_select_every_case(self):
        for path in ("rust/parity/oracle.json", ".github/workflows/rust.yml",
                     "rust/crates/workflow-pyast/tools/gen_parity_cases.py", "rust/parity/parity.py",
                     "rust/parity/fixtures/forge/gh", "rust/parity/adapters/py_call.py", "rust/parity/new.txt"):
            with self.subTest(path=path):
                self.assertTrue(self.select([path])[0])

    def test_the_ci_files_of_the_run_rule_select_every_case(self):
        for path in (".github/workflows/rust.yml", ".github/workflows/ci.yml", "rust/ci/affected_crates.py"):
            with self.subTest(path=path):
                self.assertTrue(self.select([path])[0])

    def test_files_that_change_no_result_select_nothing(self):
        for path in ("rust/parity/README.md", "rust/parity/test_shard.py", "rust/parity/tools/protocol_p1/arcs.py",
                     "rust/codegen/gen_workflow_state_tables.py", "rust/crates/workflow-core/src/lib.rs",
                     "rust/crates/workflow-pyast/tools/oracle.py",
                     "docs/x.md", "scripts/workflow_state.py", "payload/scripts/workflow_state.py", ".github/workflows/tests.yml",
                     "rust/ci/affected_crates_test.py"):
            with self.subTest(path=path):
                self.assertEqual(self.select([path])[0::2], (False, []))

    def test_a_change_under_tools_steps_selects_the_cases_naming_the_reference_steps(self):
        steps = {"a", "c"}
        every, reasons, ids = parity.select_changed(
            ["rust/parity/tools/steps/steps_a2a.py", "rust/parity/tools/protocol_p1/arcs.py"], CASES, self.HEAD,
            self.BASE_DIRS, step_cases=steps)
        self.assertFalse(every)
        self.assertEqual(ids, ["a", "c"])
        self.assertIn("2 step case(s)", " ".join(reasons))
        # with the cases beside it, and a case that no longer exists at the head dropped
        self.assertEqual(parity.select_changed(["rust/parity/tools/steps/step.py", CASES + "/b/case.json"], CASES,
                                               self.HEAD, self.BASE_DIRS, step_cases={"a", "gone"})[2], ["a", "b"])
        # not knowing which cases run the steps runs every case; the rest of tools/ selects nothing
        self.assertTrue(self.select(["rust/parity/tools/steps/step.py"])[0])
        self.assertEqual(self.select(["rust/parity/tools/steps_other/x.py"])[0::2], (False, []))

    def test_a_case_names_the_reference_steps_in_its_python_argv_only(self):
        spec = {"argv": {"python": ["sh", "-c", "x", "sh", "{PYTHON}", "{PARITY}/tools/steps/step.py", "gate"],
                         "rust": ["{RUST_TARGET}/workflow"]}}
        self.assertTrue(parity.argv_names_step_tools(spec))
        self.assertFalse(parity.argv_names_step_tools({"argv": {"python": ["{PARITY}/tools/p1/x.py"]}}))
        self.assertFalse(parity.argv_names_step_tools({"argv": {"rust": ["{PARITY}/tools/steps/step.py"]}}))
        self.assertFalse(parity.argv_names_step_tools({"kind": "function", "function": {}}))

    def test_a_side_that_runs_the_reference_steps_as_setup_gets_the_verified_oracle(self):
        # the Rust side's wrapper may run a reference step to leave a state behind (slice A2d): either
        # side's own argv decides, so the setup builds the same fixture on both sides
        spec = {"argv": {"python": ["sh", "-c", "x", "sh", "{PYTHON}", "{PARITY}/tools/steps/step.py"],
                         "rust": ["sh", "-c", "y", "sh", "{PYTHON}", "{PARITY}/tools/steps/step.py",
                                  "{RUST_TARGET}/workflow"]}}
        self.assertTrue(parity.side_names_step_tools(spec, "python"))
        self.assertTrue(parity.side_names_step_tools(spec, "rust"))
        plain = {"argv": {"python": ["{PARITY}/tools/steps/step.py"], "rust": ["{RUST_TARGET}/workflow"]}}
        self.assertTrue(parity.side_names_step_tools(plain, "python"))
        self.assertFalse(parity.side_names_step_tools(plain, "rust"))
        self.assertFalse(parity.side_names_step_tools({"kind": "function", "function": {}}, "python"))

    def test_a_run_with_the_setup_failure_sentinel_is_never_a_recording(self):
        ok = {"exit_code": 0, "stdout": b"{}", "stderr": b""}
        self.assertFalse(parity.setup_failed(ok))
        self.assertTrue(parity.setup_failed(dict(ok, exit_code=97)))
        self.assertTrue(parity.setup_failed(dict(ok, stderr=b"SETUP-FAILED\n")))
        self.assertTrue(parity.setup_failed(dict(ok, stdout="x SETUP-FAILED")))

    def test_a_changed_defects_entry_selects_the_cases_it_lists_on_either_side(self):
        base = {"defect": [{"id": "D1", "cases": ["a"]}, {"id": "D2", "cases": ["b"]}, {"id": "D3", "cases": ["gone"]}]}
        head = {"defect": [{"id": "D1", "cases": ["a"]}, {"id": "D2", "cases": ["c"]}, {"id": "D4", "cases": ["d"]}]}
        every, reasons, ids = self.select(["rust/parity/defects.toml"], defects=(base, head))
        self.assertFalse(every)
        self.assertEqual(ids, ["b", "c", "d"])
        self.assertIn("defect register entries D2, D3, D4", reasons[1])
        # Anything else in the register, or an id twice, selects every case.
        self.assertTrue(self.select(["rust/parity/defects.toml"], defects=({"x": 1}, {}))[0])
        dup = {"defect": [{"id": "D1", "cases": []}, {"id": "D1", "cases": []}]}
        self.assertTrue(self.select(["rust/parity/defects.toml"], defects=(base, dup))[0])
        self.assertTrue(self.select(["rust/parity/defects.toml"])[0])

    def test_an_adapters_path_follows_its_selection(self):
        path = "rust/parity/adapters/parity_wrappers.py"
        every, reasons, ids = self.select([path], adapters={path: ({"c", "zz"}, "appends wrap_c")})
        self.assertEqual((every, ids), (False, ["c"]))
        self.assertIn("appends wrap_c", reasons[-1])
        every, reasons, _ = self.select([path], adapters={path: (None, "why not")})
        self.assertTrue(every)
        self.assertIn("why not", reasons[0])
        self.assertTrue(self.select([path])[0])


def git(repo, *args):
    subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false",
                    *args], cwd=repo, check=True, capture_output=True)


class ChangedCommandTest(unittest.TestCase):
    """`changed` against a real repository, then `both --cases-from` and `coverage`."""

    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.repo = Path(self._tmp.name) / "repo"
        self.cases = self.repo / CASES
        (self.repo / "scripts").mkdir(parents=True)
        (self.repo / "scripts/mod.py").write_text("X = 1\n")
        (self.repo / "rust/parity/adapters").mkdir(parents=True)
        (self.repo / "rust/parity/adapters/parity_wrappers.py").write_text(BASE)
        (self.repo / "rust/parity/defects.toml").write_text('[[defect]]\nid = "D1"\ndescription = "x"\n'
                                                            'link = "x"\ncases = ["a-1"]\n')
        (self.repo / "prog.py").write_text("import sys\nprint(sys.argv[1:])\n")
        for cid in ("a-1", "a-2", "b-1", "b-2"):
            self.make(cid)
        self.make_function("f-1", "parity_wrappers.wrap_a")
        self.make_function("f-2", "parity_wrappers.wrap_new")
        git(self.repo, "init", "-q", "-b", "main")
        self.commit("base")

    def make(self, cid, arg="x"):
        d = self.cases / cid
        d.mkdir(parents=True, exist_ok=True)
        argv = [PY, str(self.repo / "prog.py"), arg]
        (d / "case.json").write_text(json.dumps({"id": cid, "kind": "cli", "argv": {"python": argv, "rust": argv}}))

    def make_function(self, cid, python):
        d = self.cases / cid
        d.mkdir(parents=True)
        (d / "case.json").write_text(json.dumps({"id": cid, "kind": "function",
                                                 "function": {"python": python, "rust_op": "x", "rust_shim": None}}))

    def commit(self, message):
        git(self.repo, "add", "-A")
        git(self.repo, "commit", "-q", "--allow-empty", "-m", message)

    def changed(self):
        out = Path(self._tmp.name) / "sel.txt"
        code, stdout, stderr = run("changed", "HEAD^1", "HEAD", str(self.cases), "--out", str(out))
        self.assertEqual(code, 0, stderr)
        return stdout.strip(), out.read_text().splitlines(), stderr

    def test_a_case_change_an_append_and_a_defect_entry_select_their_cases(self):
        self.make("a-2", arg="y")
        self.make("c-new")
        with (self.repo / "rust/parity/adapters/parity_wrappers.py").open("a") as f:
            f.write("\n\ndef wrap_new(x):\n    return x\n")
        (self.repo / "rust/parity/defects.toml").write_text('[[defect]]\nid = "D1"\ndescription = "y"\n'
                                                            'link = "x"\ncases = ["b-2"]\n')
        (self.repo / "rust/parity/README.md").write_text("docs\n")
        self.commit("change")
        scope, ids, stderr = self.changed()
        self.assertEqual(scope, "changed")
        self.assertEqual(ids, ["a-1", "a-2", "b-2", "c-new", "f-1", "f-2"])  # f-1: the canary
        self.assertIn("6 of 7 case(s)", stderr)

    def test_a_deleted_case_is_dropped_and_only_the_pin_selects_every_case(self):
        subprocess.run(["rm", "-r", str(self.cases / "b-1")], check=True)
        self.commit("delete")
        self.assertEqual(self.changed()[:2], ("changed", []))
        (self.repo / "scripts/mod.py").write_text("X = 2\n")
        self.commit("installed Python")
        self.assertEqual(self.changed()[:2], ("changed", []))
        (self.repo / "rust/parity/oracle.json").write_text("{}\n")
        self.commit("oracle pin")
        scope, ids, stderr = self.changed()
        self.assertEqual(scope, "all")
        self.assertEqual(ids, ["a-1", "a-2", "b-2", "f-1", "f-2"])
        self.assertIn("rust/parity/oracle.json changes what every case runs", stderr)

    def test_a_non_append_selects_every_case_of_the_module(self):
        with (self.repo / "rust/parity/adapters/parity_wrappers.py").open("a") as f:
            f.write("\nws.patched = 1\n")
        self.commit("patch")
        self.assertEqual(self.changed()[:2], ("changed", ["f-1", "f-2"]))

    def test_a_helper_module_selects_the_cases_of_its_importers(self):  # B1
        adapters = self.repo / "rust/parity/adapters"
        (adapters / "pw_common.py").write_text("def helper(x):\n    return x\n")
        (adapters / "parity_wrappers.py").write_text(
            "import pw_common\n" + BASE + "\n\ndef wrap_new(x):\n    return pw_common.helper(x)\n")
        self.commit("add pw_common")
        self.assertEqual(self.changed()[:2], ("changed", ["f-1", "f-2"]))
        (adapters / "pw_common.py").write_text("def helper(x):\n    return [x]\n")
        self.commit("edit the helper")
        scope, ids, stderr = self.changed()
        self.assertEqual((scope, ids), ("changed", ["f-1", "f-2"]))
        self.assertIn("parity_wrappers, which import(s) it", stderr)

    def test_a_change_under_tools_steps_runs_both_over_the_cases_that_run_the_steps(self):
        steps_dir = self.repo / "rust/parity/tools/steps"
        steps_dir.mkdir(parents=True)
        (steps_dir / "step.py").write_text("X = 1\n")
        for cid in ("s-1", "s-2"):
            d = self.cases / cid
            d.mkdir(parents=True)
            argv = [PY, "{PARITY}/tools/steps/step.py", "gate"]
            (d / "case.json").write_text(json.dumps({"id": cid, "kind": "cli", "argv": {"python": argv, "rust": argv}}))
        self.commit("add the steps")
        (steps_dir / "step.py").write_text("X = 2\n")
        self.commit("change a reference step")
        scope, ids, stderr = self.changed()
        self.assertEqual((scope, ids), ("changed", ["s-1", "s-2"]))
        self.assertIn("2 step case(s)", stderr)

    def test_an_unknown_revision_is_an_error(self):
        code, _, stderr = run("changed", "nope", "HEAD", str(self.cases), "--out", str(Path(self._tmp.name) / "x"))
        self.assertEqual(code, 2)
        self.assertIn("git diff", stderr)

    def test_both_runs_the_listed_cases_and_coverage_checks_them(self):
        cli = self.cases.parent / "cli"
        cli.mkdir()
        for cid in ("a-1", "a-2", "b-1", "b-2"):
            os.rename(self.cases / cid, cli / cid)
        listed = Path(self._tmp.name) / "listed.txt"
        listed.write_text("b-2\n\na-1\n")
        reports = Path(self._tmp.name) / "reports"
        self.assertEqual(run("record", str(cli))[0], 0)
        for i in (1, 2):
            for command, extra in (("both", ["--cases-from", str(listed)]), ("check", [])):
                code, stdout, _ = run(command, str(cli), "--shard", "%d/2" % i, *extra,
                                      "--report", str(reports / ("%s-%d.json" % (command, i))))
                self.assertEqual(code, 0, stdout)
                if command == "both":
                    self.assertIn("--cases-from %s: 2 case(s)" % listed, stdout)
        ran = sorted(r[0] for i in (1, 2) for r in json.loads((reports / ("both-%d.json" % i)).read_text())["cases"])
        self.assertEqual(ran, ["a-1", "b-2"])
        code, stdout, stderr = run("coverage", str(reports), str(cli), "--commands", "check")
        self.assertEqual(code, 0, stderr)
        code, stdout, stderr = run("coverage", str(reports), str(cli), "--commands", "both", "--cases-from", str(listed))
        self.assertEqual(code, 0, stderr)
        self.assertIn("every case listed in %s ran exactly once for both (2 cases)" % listed, stdout)
        # Measured against the whole corpus, the subset run is incomplete; against a
        # longer list, the listed case no shard ran is missing; an unknown id is refused.
        code, _, stderr = run("coverage", str(reports), str(cli), "--commands", "both")
        self.assertEqual(code, 1)
        self.assertIn("both: 2 case(s) never ran: a-2, b-1", stderr)
        listed.write_text("a-1\na-2\nb-2\n")
        code, _, stderr = run("coverage", str(reports), str(cli), "--commands", "both", "--cases-from", str(listed))
        self.assertEqual(code, 1)
        self.assertIn("both: 1 case(s) never ran: a-2", stderr)
        listed.write_text("a-1\nghost\n")
        code, _, stderr = run("coverage", str(reports), str(cli), "--commands", "both", "--cases-from", str(listed))
        self.assertEqual(code, 1)
        self.assertIn("1 id(s) are not cases of", stderr)
        code, _, stderr = run("both", str(cli), "--cases-from", str(listed))
        self.assertEqual(code, 2)
        self.assertIn("1 id(s) are not cases of %s: ghost" % cli, stderr)

    def test_an_empty_list_runs_no_case(self):
        empty = Path(self._tmp.name) / "empty.txt"
        empty.write_text("")
        code, stdout, _ = run("both", str(self.cases), "--cases-from", str(empty), "--shard", "1/2")
        self.assertEqual(code, 0, stdout)
        self.assertIn("shard 1/2: 0 case(s)", stdout)


class WrapperModulesTest(unittest.TestCase):
    """`changed` over the split wrappers: the registry `parity_wrappers.py` imports every slice
    module `wrappers/<slice>.py` (README.md, "Wrapper modules")."""

    REGISTRY = "from wrappers.a import *  # noqa: F401,F403\nfrom wrappers.b import *  # noqa: F401,F403\n"

    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.repo = Path(self._tmp.name) / "repo"
        self.cases = self.repo / CASES
        self.wrappers = self.repo / "rust/parity/adapters/wrappers"
        self.wrappers.mkdir(parents=True)
        (self.repo / "scripts").mkdir()
        (self.repo / "scripts/mod.py").write_text("X = 1\n")
        (self.wrappers.parent / "parity_wrappers.py").write_text(self.REGISTRY)
        (self.wrappers / "_common.py").write_text("import json\n\n\ndef _dump(x):\n    return json.dumps(x)\n")
        (self.wrappers / "a.py").write_text('"""Slice a."""\nimport workflow_state as ws\nfrom wrappers._common import _dump\n'
                                            "\n\ndef a_one(x):\n    return _dump(x)\n")
        (self.wrappers / "b.py").write_text("def b_one(x):\n    return x\n")
        for cid, name in (("f-1", "a_one"), ("f-2", "b_one"), ("f-3", "a_new"), ("f-4", "c_one")):
            d = self.cases / cid
            d.mkdir(parents=True)
            (d / "case.json").write_text(json.dumps({"id": cid, "kind": "function", "function": {
                "python": "parity_wrappers." + name, "rust_op": "x", "rust_shim": None}}))
        d = self.cases / "c-1"
        d.mkdir()
        (d / "case.json").write_text(json.dumps({"id": "c-1", "kind": "cli", "argv": {"python": ["x"], "rust": None}}))
        git(self.repo, "init", "-q", "-b", "main")
        self.commit("base")

    def commit(self, message):
        git(self.repo, "add", "-A")
        git(self.repo, "commit", "-q", "--allow-empty", "-m", message)

    def changed(self):
        out = Path(self._tmp.name) / "sel.txt"
        code, stdout, stderr = run("changed", "HEAD^1", "HEAD", str(self.cases), "--out", str(out))
        self.assertEqual(code, 0, stderr)
        return stdout.strip(), out.read_text().splitlines(), stderr

    def append(self, name, text):
        with (self.wrappers / name).open("a") as f:
            f.write(text)

    def test_an_append_to_a_slice_module_selects_the_callers_and_a_canary(self):
        self.append("a.py", "\n\ndef a_new(x):\n    return [x]\n")
        self.commit("append")
        scope, ids, stderr = self.changed()
        self.assertEqual((scope, ids), ("changed", ["f-1", "f-3"]))  # f-1: the canary
        self.assertIn("appends a_new, plus a canary case", stderr)

    def test_an_append_to_common_selects_a_canary(self):
        self.append("_common.py", "\n\ndef _other(x):\n    return x\n")
        self.commit("append")
        self.assertEqual(self.changed()[:2], ("changed", ["f-1"]))

    def test_any_other_change_to_a_slice_module_selects_every_function_case(self):
        self.append("b.py", "\nws.patched = 1\n")
        self.commit("edit")
        scope, ids, stderr = self.changed()
        self.assertEqual((scope, ids), ("changed", ["f-1", "f-2", "f-3", "f-4"]))
        self.assertIn("every function case", stderr)

    def test_a_def_shadowing_another_slices_name_selects_that_names_callers(self):
        # registered after a.py, b.py's a_one replaces a's under the registry's name
        # (test_wrappers.py refuses it; the selection stays sound without that test)
        self.append("b.py", "\n\ndef a_one(x):\n    return x\n")
        self.commit("shadow")
        self.assertEqual(self.changed()[:2], ("changed", ["f-1"]))

    def test_an_import_another_module_already_runs_is_admitted(self):
        self.append("b.py", "import workflow_state as ws\n\n\ndef b_two(x):\n    return ws\n")
        self.commit("append")
        self.assertEqual(self.changed()[:2], ("changed", ["f-1"]))

    def test_a_new_registered_module_selects_its_callers_and_a_canary(self):
        (self.wrappers / "c.py").write_text('"""Slice c."""\nfrom wrappers._common import _dump\n\n\n'
                                            "def c_one(x):\n    return _dump(x)\n")
        (self.wrappers.parent / "parity_wrappers.py").write_text(
            self.REGISTRY + "from wrappers.c import *  # noqa: F401,F403\n")
        self.commit("new slice")
        scope, ids, stderr = self.changed()
        self.assertEqual((scope, ids), ("changed", ["f-1", "f-4"]))
        self.assertIn("registers the new wrapper module(s) c", stderr)
        self.assertIn("a new wrapper module binding _dump, c_one, plus a canary case", stderr)

    def test_a_new_module_running_code_at_import_selects_every_function_case(self):
        (self.wrappers / "c.py").write_text("import workflow_state as ws\nws.patched = 1\n\n\ndef c_one(x):\n    return x\n")
        (self.wrappers.parent / "parity_wrappers.py").write_text(
            self.REGISTRY + "from wrappers.c import *  # noqa: F401,F403\n")
        self.commit("new slice")
        self.assertEqual(self.changed()[:2], ("changed", ["f-1", "f-2", "f-3", "f-4"]))

    def test_any_other_registry_change_selects_every_function_case(self):
        for text in ("from wrappers.b import *  # noqa: F401,F403\nfrom wrappers.a import *  # noqa: F401,F403\n",
                     self.REGISTRY + "from wrappers.a import *  # noqa: F401,F403\n",
                     self.REGISTRY + "from wrappers.nope import *  # noqa: F401,F403\n"):
            with self.subTest(text=text):
                (self.wrappers.parent / "parity_wrappers.py").write_text(text)
                self.commit("registry")
                self.assertEqual(self.changed()[:2], ("changed", ["f-1", "f-2", "f-3", "f-4"]))

    def test_a_deleted_module_or_a_file_that_is_not_a_slice_module_selects_every_case(self):
        (self.wrappers / "notes.txt").write_text("x\n")
        self.commit("notes")
        self.assertEqual(self.changed()[0], "all")
        (self.wrappers / "b.py").unlink()
        self.commit("delete")
        self.assertEqual(self.changed()[:2], ("all", ["c-1", "f-1", "f-2", "f-3", "f-4"]))


if __name__ == "__main__":
    unittest.main()
