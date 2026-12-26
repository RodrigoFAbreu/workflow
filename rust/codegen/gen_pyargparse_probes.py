#!/usr/bin/env python3
"""Record the probe set of `workflow_core::pyargparse` (slice 5g-3a) from live CPython 3.14.

`pyargparse` emulates CPython 3.14's `argparse` for the two Workflow CLIs that use it:
`workflow_state.py`'s `__main__` (`_plan_review_publication_status_cli`) and `workflow_protocol.py`
(`_global_parser`, `_parser`, `_Parser`). This generator captures the REAL parser objects (the
state parser by intercepting `parse_args` inside the CLI function, the protocol parsers by calling
their builders), reads each one into a JSON spec by introspection (asserting it uses only the
features the emulation supports), runs a broad argv set through the real objects and records
every outcome: the namespace and extras, or stdout, stderr and the exit status, or the message of
the `_ArgumentError` that the protocol's `error()` override raises. Synthetic parsers built with
the same `argparse` cover the general features neither CLI exercises with every value (short
options, `required=True` options, non-required groups, `allow_abbrev=False`, Unicode and hyphen
text in the help formatter) and the features of `workflow_fingerprint.py`'s parser (slice FG3:
one `nargs='?'` positional, `store_true`, `choices`, a string `default`, an integer `nargs` with a
tuple `metavar`); `textwrap` and `_colorize.can_colorize` get probes of their own.

The Rust test (`tests/pyargparse_probes.rs`) builds each parser from its spec with the
`pyargparse` builder and compares every probe byte for byte.

Domain (rust/crates/workflow-core/docs/ARGPARSE.md): stdout is not a terminal (the in-process
probes run with `os.get_terminal_size` failing, as it does on a pipe; `--verify` and the
generation itself cross-check a set of real `python3 scripts/workflow_state.py` runs with stdout
on a pipe), no gettext catalogue. The colour variables are removed from the environment, so a
probe is plain unless it is a colour probe (`"colour": true`): those run with `PYTHON_COLORS=1`,
which `_colorize.can_colorize()` answers before it looks at stdout, and the cross-check runs the
real script with `PYTHON_COLORS=1` and with `FORCE_COLOR=1` as well.

  gen_pyargparse_probes.py --write    rewrite tests/data/pyargparse_probes.json
  gen_pyargparse_probes.py --print    print it
  gen_pyargparse_probes.py --verify   the subprocess cross-check alone

Python standard library only; CPython 3.14 required. Reads the frozen `scripts/`
(`oracle.frozen_scripts()`; rust/parity/README.md, "Which Python tree").
"""
import argparse
import contextlib
import io
import json
import os
import pathlib
import random
import subprocess
import sys
import textwrap

HERE = pathlib.Path(__file__).resolve().parent
REPO = HERE.parents[1]
sys.path.append(str(REPO / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402
SCRIPTS = frozen_scripts()
OUT = REPO / "rust" / "crates" / "workflow-core" / "tests" / "data" / "pyargparse_probes.json"

for _name in ("FORCE_COLOR", "PYTHON_COLORS", "NO_COLOR", "TERM", "COLUMNS", "LINES"):
    os.environ.pop(_name, None)
sys.path.insert(0, str(SCRIPTS))
import workflow_protocol as wp  # noqa: E402
import workflow_state as ws  # noqa: E402

STATE_PROG = "workflow_state.py"


def _no_terminal(fd=None):
    raise OSError("not a terminal (the pyargparse domain)")


os.get_terminal_size = _no_terminal


# ---------------------------------------------------------------------------
# The real parsers
# ---------------------------------------------------------------------------

class _Captured(Exception):
    pass


def state_parser():
    """The parser `_plan_review_publication_status_cli` builds, captured at its `parse_args`."""
    original = argparse.ArgumentParser.parse_args

    def grab(self, args=None, namespace=None):
        raise _Captured(self)

    argparse.ArgumentParser.parse_args = grab
    try:
        ws._plan_review_publication_status_cli([])
    except _Captured as exc:
        parser = exc.args[0]
        # `prog` is `basename(sys.argv[0])`: the script's name when the CLI runs as one.
        parser.prog = STATE_PROG
        return parser
    finally:
        argparse.ArgumentParser.parse_args = original
    raise AssertionError("the state CLI never called parse_args")


class PrintVersion(argparse.Action):
    """An action that prints a version as it is and exits (`action="version"` would wrap it)."""

    def __init__(self, option_strings, dest=argparse.SUPPRESS, default=argparse.SUPPRESS,
                 version="", help=None):
        super().__init__(option_strings, dest=dest, default=default, nargs=0, help=help)
        self.version = version

    def __call__(self, parser, namespace, values, option_string=None):
        print(self.version)
        parser.exit()


def percent(text):
    """A `type=` whose messages are made for the text (`ArgumentTypeError`)."""
    try:
        value = int(text)
    except ValueError:
        raise argparse.ArgumentTypeError(f"invalid percentage: {text!r}") from None
    if not 1 <= value <= 100:
        raise argparse.ArgumentTypeError(f"must be from 1 to 100, not {value}")
    return value


def word(text):
    """A `type=` that keeps its text, or refuses it."""
    if not text or text.startswith("-"):
        raise argparse.ArgumentTypeError(f"{text!r} is not a word")
    return text


def pair(text):
    """A `type=` that splits `NAME=VALUE`."""
    name, equals, value = text.partition("=")
    if not equals or not value:
        raise argparse.ArgumentTypeError(f"expected NAME=VALUE, not {text!r}")
    return name, value


class Collect(argparse.Action):
    """A repeated option that collects its pairs in a dict and refuses a name given twice."""

    def __call__(self, parser, namespace, values, option_string=None):
        name, value = values
        pairs = dict(getattr(namespace, self.dest, None) or {})
        if name in pairs:
            raise argparse.ArgumentError(self, f"{name!r} is given twice")
        pairs[name] = value
        setattr(namespace, self.dest, pairs)


# ---------------------------------------------------------------------------
# Spec by introspection
# ---------------------------------------------------------------------------

def _type_name(t):
    if t is None:
        return "str"
    if t is int:
        return "int"
    if t is pathlib.Path:
        return "path"
    if t in (percent, word, pair):
        return t.__name__
    raise AssertionError(f"unsupported type {t!r}")


def spec_of(p, *, sub=False):
    """The JSON spec of parser `p`, asserting every attribute outside the supported set."""
    assert type(p) in (argparse.ArgumentParser, wp._Parser), type(p)
    assert p.formatter_class in (argparse.HelpFormatter, argparse.RawDescriptionHelpFormatter)
    assert p.prefix_chars == "-" and p.fromfile_prefix_chars is None
    assert p.argument_default is None and p.conflict_handler == "error"
    assert p.usage is None
    assert p.epilog is None or "%(prog)" not in p.epilog
    assert p.exit_on_error is True and p.suggest_on_error is False and p.color is True
    assert p._defaults == {}
    assert [g.title for g in p._action_groups] == ["positional arguments", "options"]
    assert all(g.description is None for g in p._action_groups)
    assert p.description is None or "%(prog)" not in p.description
    groups = p._mutually_exclusive_groups
    arguments = []
    arguments_seen = []
    subparsers = None
    actions = list(p._actions)
    if p.add_help:
        h = actions.pop(0)
        assert type(h) is argparse._HelpAction and h.option_strings == ["-h", "--help"]
        assert h.help == "show this help message and exit"
        assert not any(h in g._group_actions for g in groups)
    for a in actions:
        assert not a.deprecated
        if isinstance(a, argparse._SubParsersAction):
            assert subparsers is None and a is p._actions[-1]
            assert a in p._positionals._group_actions
            assert a.option_strings == [] and a.help is None and a._deprecated == set()
            summaries = {c.dest: c.help for c in a._choices_actions}
            assert all(c.metavar == c.dest and "%" not in c.help for c in a._choices_actions)
            assert a._parser_class is type(p)
            parsers = []
            seen = set()
            for name, child in a._name_parser_map.items():
                assert id(child) not in seen  # no aliases
                seen.add(id(child))
                parsers.append([name, spec_of(child, sub=True)])
                if name in summaries:
                    parsers[-1][1]["summary"] = summaries[name]
            subparsers = {"dest": a.dest, "required": a.required, "parsers": parsers}
            if a.metavar is not None:
                subparsers["metavar"] = a.metavar
            continue
        assert a.help is None or "%" not in a.help
        member = [i for i, g in enumerate(groups) if a in g._group_actions]
        if type(a) is PrintVersion:
            assert a.option_strings and not member and not a.required
            arguments.append({"option_strings": a.option_strings, "kind": "version", "nargs": None,
                              "version": a.version, "type": "str", "required": False, "metavar": None,
                              "choices": None, "default": None, "help": a.help, "group": None})
            continue
        if type(a) is argparse._StoreTrueAction:
            assert a.option_strings and a.metavar is None and a.choices is None and not a.required
            assert a.nargs == 0 and a.const is True and a.type is None
            assert a.default is False or a.default is argparse.SUPPRESS
            kind, nargs = "store_true", None
        elif type(a) is Collect:
            assert a.option_strings and a.nargs is None and a.const is None and a.type is pair
            assert a.default is None and a.choices is None and type(a.metavar) is not tuple
            kind, nargs = "assignments", None
        else:
            assert type(a) is argparse._StoreAction, type(a)
            assert a.const is None
            assert a.nargs is None or a.nargs == "?" or (type(a.nargs) is int and a.nargs >= 1)
            assert a.nargs != "?" or not a.option_strings, "nargs='?' on the positional only"
            assert a.default in (None, argparse.SUPPRESS) or (type(a.default) is str and a.type is None)
            assert a.choices is None or (type(a.choices) is list and a.type is None
                                         and all(type(c) is str for c in a.choices))
            assert type(a.metavar) is not tuple or a.nargs == len(a.metavar)
            kind, nargs = "store", a.nargs
        if not a.option_strings:
            assert a in p._positionals._group_actions and not member and a.nargs in (None, "?")
            assert a.metavar is None and not any(not b.option_strings for b in arguments_seen)
            arguments_seen.append(a)
        else:
            assert a in p._optionals._group_actions
            inferred = next((s for s in a.option_strings if s.startswith("--")), a.option_strings[0])
            explicit_dest = a.dest != inferred.lstrip("-").replace("-", "_")
        spec = {
            "option_strings": a.option_strings, "type": _type_name(a.type), "required": a.required,
            "metavar": a.metavar, "help": a.help, "group": member[0] if member else None,
        }
        if kind != "store" or nargs is not None or a.default is not None or a.choices is not None \
                or not a.option_strings or type(a.metavar) is tuple:
            spec.update({"kind": kind, "nargs": nargs, "default": a.default, "choices": a.choices,
                         "dest": a.dest, "metavar": list(a.metavar) if type(a.metavar) is tuple
                         else a.metavar})
        if a.option_strings and explicit_dest:
            spec["explicit_dest"] = a.dest
        if a.default is argparse.SUPPRESS:
            spec.update({"default": None, "suppressed": True})
        arguments.append(spec)
    extra = {}
    if p.epilog is not None:
        extra["epilog"] = p.epilog
    if p.formatter_class is argparse.RawDescriptionHelpFormatter:
        extra["raw"] = True
    return {
        **extra,
        "prog": p.prog, "mode": "raise" if type(p) is wp._Parser else "exit",
        "description": p.description, "add_help": p.add_help, "allow_abbrev": p.allow_abbrev,
        "groups": [{"required": g.required} for g in groups], "arguments": arguments,
        "subparsers": subparsers,
    }


# ---------------------------------------------------------------------------
# Synthetic parsers
# ---------------------------------------------------------------------------

TEXT_MIX = (
    "Look, goof-ball -- use the -b option! e-mail x-ray a-b-c well--known --long-option-name "
    "---triple -x ab--cd A-1 1-a éa-bc ﬁ-ab ١-٢ ab-١c naïve-café "
    "über--schön a—b supercalifragilisticexpialidocious-antidisestablishmentarianism-"
    "pneumonoultramicroscopicsilicovolcanoconiosis 'quoted'--x .--y x!--z  nbsp  "
    "tab\there\nnewline\r\n\x0bvt\x0cff  emsp 　ideo \x1c fs -- end. x_y-z_w a--_b "
    "\U0001d400\U0001d401-\U0001d402\U0001d403 ab-cd-ef-gh -a-b- --- - a- -a"
)
TEXT_LONG_WORDS = (
    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-bbbbbbbbbbbbbbbbbbbbb "
    "c-------------------------------------------------d ------------------------------------- "
    "xy-zw-qr-st-uv-wx-yz-ab-cd-ef-gh-ij-kl-mn-op-qr-st-uv-wx-yz-ab-cd-ef-gh-ij-kl-mn-op short"
)


def synthetic():
    out = {}
    p = argparse.ArgumentParser(prog="syn", description=TEXT_MIX)
    p.add_argument("-v", "--value", help=TEXT_LONG_WORDS)
    p.add_argument("--count", type=int, required=True, metavar="N", help="how many é-léments")
    p.add_argument("--path", type=pathlib.Path)
    p.add_argument("-k", metavar="K", help="a short-only option")
    g = p.add_mutually_exclusive_group()
    g.add_argument("--alpha", help="b")
    g.add_argument("--beta", type=int)
    solo = p.add_mutually_exclusive_group(required=True)
    solo.add_argument("--solo")
    p.add_argument("--x-y-z")
    p.add_argument("-long", metavar="L")
    out["syn_exit"] = p

    p = argparse.ArgumentParser(prog="na", add_help=False, allow_abbrev=False)
    p.add_argument("--alpha")
    p.add_argument("--alpine")
    p.add_argument("-a")
    p.add_argument("--b")
    p.add_argument("-c", type=int)
    p.add_argument("-abc")
    out["syn_noabbrev"] = p

    p = argparse.ArgumentParser(prog="lw", description=TEXT_LONG_WORDS)
    p.add_argument("--o", help=" \u2003 ")
    p.add_argument("--a-very-long-option-name-indeed", metavar="SOME_VERY_LONG_METAVAR",
                   help=TEXT_MIX)
    p.add_argument("--\u00e9-\u00df")
    out["syn_long"] = p

    p = wp._Parser(prog="r", allow_abbrev=False)
    p.add_argument("--opt")
    p.add_argument("-n", type=int)
    p.add_argument("-5", metavar="FIVE")
    sub = p.add_subparsers(dest="cmd")
    q = sub.add_parser("go")
    q.add_argument("--fast-mode")
    q.add_argument("--fast-lane", required=True)
    q.add_argument("-z")
    sub.add_parser("stop")
    out["syn_raise"] = p

    # Slice FG3: the features of workflow_fingerprint.py's parser, with texts of its shape.
    p = argparse.ArgumentParser(prog="workflow_fingerprint.py", description=TEXT_MIX)
    p.add_argument("base", nargs="?", default=None, help="base commit/ref override -- " + TEXT_LONG_WORDS)
    p.add_argument("--write-manifest", action="store_true", help="write MANIFEST.md")
    p.add_argument("--work-item-id", default=None, help="work item to resolve")
    p.add_argument("--rebind", action="store_true")
    p.add_argument("--stage", choices=["plan", "implementation"], default="plan", help=TEXT_MIX)
    p.add_argument("--finalize-bundle", nargs=2, metavar=("BUNDLE_DIR", "ARCHIVE_PATH"), help="close")
    p.add_argument("--generation-stage", choices=["plan", "implementation", "post-fix", "functional-review"],
                   default="plan")
    p.add_argument("--resolve-feedback-path", metavar="WORK_ITEM_ID", default=None)
    p.add_argument("--one", nargs=1)
    p.add_argument("-s", action="store_true")
    p.add_argument("-p", nargs=2)
    out["syn_fg"] = p

    # A positional with a default and choices, and no optionals but help.
    p = argparse.ArgumentParser(prog="pos", add_help=False)
    p.add_argument("where", nargs="?", default="here", choices=["here", "there", "x y"])
    out["syn_pos"] = p
    p = argparse.ArgumentParser(prog="pos-help-and-a-long-program-name")
    p.add_argument("target", nargs="?", help="the target")
    out["syn_pos_help"] = p
    # Subcommands with help lines under a metavar, a description and an epilog kept as written,
    # an epilog that is wrapped, an action that prints a version, and required positionals.
    p = argparse.ArgumentParser(prog="tool", description="A tool.\n\n    tool one <x>\n    tool two\n\n\n\n" + TEXT_MIX,
                                epilog="Options go first. " + TEXT_LONG_WORDS,
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--root", type=pathlib.Path, help="a root " + TEXT_MIX)
    p.add_argument("--version", action=PrintVersion, version="tool 1.0 " + TEXT_MIX, help="print the version")
    p.add_argument("--quiet", action="store_true", help="say less")
    sub = p.add_subparsers(dest="command", required=True, metavar="COMMAND")
    q = sub.add_parser("list", help="list things", description="List them. " + TEXT_MIX, epilog="Options go first.")
    q = sub.add_parser("a-very-long-subcommand-name-indeed", help=TEXT_MIX)
    q.add_argument("target", type=pathlib.Path, help="the target")
    q.add_argument("--confirm", metavar="TEXT", help=TEXT_LONG_WORDS)
    q = sub.add_parser("pack", help="pack and unpack", description="Pack.", epilog=TEXT_MIX)
    inner = q.add_subparsers(dest="action", required=True, metavar="ACTION")
    r = inner.add_parser("build", help="build it", description="Build.")
    r.add_argument("folder", help="the folder")
    r.add_argument("--out", required=True, help="where")
    inner.add_parser("check", help="check it")
    sub.add_parser("hidden")
    out["syn_commands"] = p
    p = argparse.ArgumentParser(prog="bare")
    sub = p.add_subparsers(dest="what")
    sub.add_parser("x", help="the x")
    sub.add_parser("y")
    out["syn_choices"] = p
    # Checks with a message made for the text, a repeated option that collects pairs, an explicit
    # dest and a suppressed default beside options of the same names before the subcommand.
    p = argparse.ArgumentParser(prog="checked")
    p.add_argument("--cap", type=percent, metavar="PERCENT", help="a cap")
    p.add_argument("--model", type=word, help="a model")
    p.add_argument("--role-model", type=pair, action=Collect, metavar="ROLE=MODEL", help="one role's " + TEXT_MIX)
    p.add_argument("--plain-pair", type=pair, action=Collect)
    p.add_argument("--json", action="store_true")
    p.add_argument("--note", default="none")
    sub = p.add_subparsers(dest="command", required=True)
    q = sub.add_parser("use", help="use it")
    q.add_argument("--json", action="store_true", default=argparse.SUPPRESS, help="print JSON")
    q.add_argument("--note", default=argparse.SUPPRESS)
    mode = q.add_mutually_exclusive_group()
    mode.add_argument("--check", action="store_true", default=False)
    mode.add_argument("--pair", type=pair, action=Collect)
    q.add_argument("--model", dest="use_model", type=word, default=None)
    q.add_argument("-m", dest="many")
    q.add_argument("where", nargs="?", default=".")
    out["syn_checked"] = p
    return out


# ---------------------------------------------------------------------------
# Running a probe
# ---------------------------------------------------------------------------

def enc(v):
    if v is None:
        return None
    if isinstance(v, bool):
        return {"bool": v}
    if isinstance(v, dict):
        return {"map": [[k, x] for k, x in v.items()]}
    if isinstance(v, list):
        return {"list": [enc(x) for x in v]}
    if isinstance(v, int):
        return {"int": str(v)}
    if isinstance(v, str):
        return {"str": v}
    if isinstance(v, pathlib.PurePath):
        return {"path": str(v)}
    raise AssertionError(f"unexpected value {v!r}")


def run(parser, call, argv, columns, prog=None, colour=False):
    if columns is None:
        os.environ.pop("COLUMNS", None)
    else:
        os.environ["COLUMNS"] = columns
    if colour:
        os.environ["PYTHON_COLORS"] = "1"
    if prog is not None:
        parser.prog = prog
    out, err = io.StringIO(), io.StringIO()
    try:
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            if call == "known":
                ns, extras = parser.parse_known_args(argv)
            else:
                ns, extras = parser.parse_args(argv), None
    except SystemExit as exc:
        return {"exit": exc.code, "stdout": out.getvalue(), "stderr": err.getvalue()}
    except wp._ArgumentError as exc:
        assert out.getvalue() == "" and err.getvalue() == ""
        return {"raised": str(exc)}
    finally:
        os.environ.pop("COLUMNS", None)
        os.environ.pop("PYTHON_COLORS", None)
    assert out.getvalue() == "" and err.getvalue() == ""
    result = {"namespace": [[k, enc(v)] for k, v in vars(ns).items()]}
    if extras is not None:
        result["extras"] = extras
    return result


# ---------------------------------------------------------------------------
# The argv sets
# ---------------------------------------------------------------------------

OPS = ["describe", "verify", "resolve-artifact", "next-action", "reconcile", "record-external-result"]

PROTOCOL_HAND = [
    [], ["bogus"], ["--protocol-major", "x", "describe"], ["describe", "--protocol-major", "2"],
    ["describe", "--protocol-major", "1"], ["--protocol", "1", "describe"],
    ["next-action", "--work", "a"], ["next-action", "--expect", "x"],
    ["--protocol-major", "١", "describe"], ["--protocol-major", "1_0", "describe"],
    ["-h"], ["-h", "describe"], ["describe", "-h"], ["--help"], ["--help", "describe"],
    ["describe", "--help"], ["next-action", "-h", "--work-item", "a"], ["--h"], ["-help"],
    ["describe", "extra"], ["describe", "--", "x"], ["--", "describe"], ["--", "--", "describe"],
    ["next-action", "--work-item"], ["next-action", "--work-item", "a", "--work-item", "b"],
    ["resolve-artifact"], ["resolve-artifact", "--work-item", "a"], ["resolve-artifact", "--kind", "k"],
    ["resolve-artifact", "--work-item", "a", "--kind", "k"], ["resolve-artifact", "--w=a", "--k=b"],
    ["--repo-root", "/nonexistent", "describe"], ["--repo-root=/x", "verify"], ["--repo-root=", "verify"],
    ["reconcile", "--decision", "/nonexistent"], ["reconcile"], ["reconcile", "--d", "f", "--w", "a"],
    ["record-external-result", "--work-item", "a", "--kind", "k", "--input", "f"],
    ["record-external-result", "--work-item", "a", "--kind", "k", "--input", "f", "--run-ref", "r"],
    ["record-external-result", "--work-item", "a", "--kind", "k", "--input", "f", "--r", "r"],
    ["record-external-result", "--in", "f", "--k", "k", "--wo", "a", "--run", "r"],
    ["--repo-root", "describe", "verify", "--bogus"], ["--protocol-major", "-1", "describe"],
    ["--protocol-major", "-١", "describe"], ["--protocol-major=-1", "describe"],
    ["--protocol-major", " 1 ", "describe"], ["--protocol-major", "1" * 4301, "describe"],
    ["--protocol-major", "²", "describe"], ["--protocol-major", "", "describe"],
    ["--protocol-major", "+1", "describe"], ["--protocol-major", "0x1", "describe"],
    ["--protocol-major", "1__0", "describe"], ["--protocol-major", "1", "--protocol-major", "2", "describe"],
    ["--=x", "describe"], ["--protocol-major"], ["describe", "--protocol-major"],
    ["--work-item", "a", "describe"], ["--bogus", "describe", "x"], ["describe", "x", "--bogus"],
    ["-x", "describe"], ["-1", "describe"], ["describe", "-1"], ["a b", "describe"], ["-a b", "describe"],
    ["-.5", "describe"], ["-.x", "describe"], ["-", "describe"], ["", "describe"], ["describe", ""],
    ["DESCRIBE"], ["descr"], ["describe", "verify"], ["next-action", "--work-item=a=b"],
    ["next-action", "--work-item="], ["next-action", "--work-item", "--expect-state-identity", "x"],
    ["next-action", "--work-item", "-1"], ["next-action", "--work-item", "-x"],
    ["next-action", "--work-item", "--"], ["next-action", "--", "--work-item", "a"],
    ["next-action", "--expect-state-identity=", "--work-item=b"], ["next-action", "---work-item", "a"],
    ["next-action", "-work-item", "a"], ["next-action", "--work-item", "a b"],
    ["--repo-root", "x", "--protocol-major", "1", "next-action", "--work-item", "a"],
    ["next-action", "--work-item", "a", "--repo-root", "x"], ["--repo", "x", "--proto", "1", "verify"],
    ["--re", "x", "verify"], ["--r", "x", "verify"], ["--p", "1", "verify"], ["--", "x"],
    ["--protocol-major", "--repo-root", "x"], ["--repo-root", "--protocol-major", "1", "verify"],
    ["verify", "--=x"], ["reconcile", "--decision"], ["reconcile", "--decision=f", "--work-item=w"],
    ["١"], ["describe", "١"], ["--repo-root", "rép", "verify"], ["--repo-root", "a//b/./", "verify"],
]

PROTOCOL_POOL = [
    "describe", "verify", "resolve-artifact", "next-action", "reconcile", "record-external-result",
    "bogus", "--work-item", "--work", "--w", "--wo", "a", "--", "-h", "--help", "--protocol-major",
    "--protocol", "--p", "--pro", "1", "x", "-1", "--repo-root", "--repo", "--r", "--repo-root=/x",
    "--protocol-major=1", "--protocol-major=", "--kind", "--k", "-x", "--expect", "--e",
    "--expect-state-identity", "--decision", "--d", "--input", "--in", "--run-ref", "--run", "=",
    "-", "", "١", "1_0", " 1 ", "-١", "--work-item=a", "--work-item=", "-p", "-p1", "--=x",
    "---", "--work-item=a=b", "a b", "-a b", "-.5", "2", "-w", "--bogus", "-hx", "--h", "1'", "x\ny",
    "'\"",
]

STATE_OPTIONS = [
    "--plan-review-publication-status", "--finding-dispositions", "--acceptance-gate",
    "--satisfy-acceptance", "--write-findings-record", "--commit-gate-policy-floor",
]

STATE_HAND = [
    [], ["-h"], ["--help"], ["--he"], ["--h"], ["-hx"], ["-h=x"], ["--help=x"], ["--h=x"], ["-h", "-h"],
    ["--acceptance-gate"], ["--acceptance-gate", "-h"], ["-h", "--acceptance-gate"],
    ["--acceptance-gate", "a", "-h"], ["--bogus", "-h"], ["--acceptance-gate", "a"],
    ["--acceptance-gate=a"], ["--acceptance-gate="], ["--acceptance-gate", ""],
    ["--acc", "a"], ["--a", "a"], ["--p", "a"], ["--f", "a"], ["--s", "a"], ["--w", "a"], ["--c", "a"],
    ["--commit-gate", "a"], ["--plan-review-publication-status", "a", "--acceptance-gate", "b"],
    ["--acceptance-gate", "a", "--acceptance-gate", "b"], ["--acceptance-gate", "a", "extra"],
    ["--acceptance-gate", "a", "--bogus"], ["--acceptance-gate", "a", "--", "x"], ["--", "--acceptance-gate", "a"],
    ["--acceptance-gate", "-1"], ["--acceptance-gate", "-x"], ["--acceptance-gate", "--"],
    ["--acceptance-gate", "a b"], ["--acceptance-gate", "-a b"], ["--=x"], ["--", "-h"], ["-"],
    ["--satisfy-acceptance", "é", "--fin", "x"], ["--write", "w"], ["--write-findings-record=w=v"],
    ["x"], ["-x"], ["--plan-review-publication-status", "١"], ["--plan=", "-h"], ["-hh"], ["-h-"],
    ["--plan-review-publication-statusx", "a"], ["--acceptance-gate", "a", "--finding-dispositions"],
    ["-hh=x"], ["-hh-"], ["-hhx"], ["-hh="], ["-h="], ["--help="],
] + [[o, "id"] for o in STATE_OPTIONS]

STATE_POOL = STATE_OPTIONS + [
    "--plan", "--p", "--f", "--a", "--acc", "--s", "--sat", "--w", "--c", "--commit-gate", "--h", "--he",
    "--help", "-h", "-hx", "-h=x", "--help=x", "a", "", "-x", "-1", "--", "--=x", "--acceptance-gate=a",
    "--acceptance-gate=", "x y", "--fin=a", "--p=a", "١", "id", "--bogus", "-",
]

SYN_POOLS = {
    "syn_exit": ["-v", "--value", "--val", "--v", "-vx", "-v=x", "--count", "--co", "--c", "1", "x",
                 "١", "--path", "--pa", "a//b/", "-k", "-kx", "-k=y", "--alpha", "--al", "--a",
                 "--beta", "--b", "-1", "--solo", "--so", "--s", "--x-y-z", "--x", "--", "",
                 "--count=2", "--beta=1_0", "-vk", "-lo", "-long", "-lon=3", "-l", "-longx"],
    "syn_noabbrev": ["--alpha", "--alp", "--alpine", "-a", "-ax", "-a=x", "--b", "--b=1", "-c", "-c1",
                     "-c=1", "-cx", "1", "x", "-1", "--", "-ca", "--a", "--alpha=z", "-ab", "-abc", "-ab=1", "-abc=1", "-abcd"],
    "syn_raise": ["--opt", "--op", "-n", "-n1", "-n=x", "1", "x", "go", "stop", "--fast-mode",
                  "--fast-lane", "--fast", "--fast-l", "-z", "-zq", "--", "-h", "-1", "--opt=go", "-5", "-5x",
                  "-6", "-.5", "-5=1"],
    "syn_fg": ["abc", "def", "--", "--write-manifest", "--write", "--w", "--work-item-id", "--work", "x",
               "--rebind", "--re", "--stage", "--st", "--sta", "plan", "implementation", "impl", "bogus",
               "--finalize-bundle", "--fin", "a", "b", "--generation-stage", "--gen", "post-fix",
               "--staging-token", "--resolve-feedback-path", "--res", "--one", "-s", "-p", "-sp", "-ps",
               "-h", "--help", "-", "", "-1", "--stage=plan", "--rebind=", "--one=a", "-sx"],
    "syn_pos": ["here", "there", "x y", "--", "-x", "-1", "", "nowhere"],
    "syn_pos_help": ["t", "u", "--", "-h", "--h", "-x", "--help"],
    "syn_commands": ["list", "pack", "build", "check", "hidden", "a-very-long-subcommand-name-indeed", "t",
                     "--root", "--ro", "r", "--version", "--vers", "--version=1", "--quiet", "--q", "-h", "--help",
                     "--confirm", "--out", "o", "--", "", "-x", "--root=r", "bogus"],
    "syn_choices": ["x", "y", "z", "-h", "--", "-x"],
    "syn_checked": ["use", "use", "--cap", "--cap=7", "50", "0", "101", "x", "--model", "--mod=m", "m", "",
                    "--role-model", "--role-model=a=b", "a=b", "a=c", "b=c", "=x", "a=", "--plain-pair", "--json",
                    "--js", "--note", "--check", "--pair", "--pair=p=q", "-m", "-mm", "-h", "--", "-1", "-x"],
}


SYN_HAND = {
    "syn_exit": [
        ["--count", "3", "--solo", "s"], ["--count=-2", "--solo=", "--path", "a//b/./c", "-k", "kk"],
        ["--count", "1", "--solo", "s", "--alpha", "a", "--beta", "2"],
        ["--count", "1", "--solo", "s", "--beta", "\u0662", "-v", "v", "--x-y-z", "z", "-long", "l"],
        ["--count", "1", "--solo", "s", "-kv"], ["--count", "1", "--solo", "s", "-vk=1"],
        ["--count", "1", "--solo", "s", "--path", ""], ["--count", "1", "--solo", "s", "-lo", "x"],
        ["--count", "x"], ["--solo", "s"], ["--count", "1"], ["--count", "1", "--alpha", "a"],
    ],
    "syn_noabbrev": [["--alpha", "a", "--alpine", "b", "-a", "c", "--b", "d", "-c", "4", "-abc", "e"], ["-ab"],
                     ["-c-1"], ["-c", "-1"], ["-ab=", "-a="], ["--alp", "x"], ["-abx"], []],
    "syn_raise": [["go", "--fast-lane", "l"], ["--opt", "o", "-n", "3", "-5", "5", "stop"], ["-5", "-6"],
                  ["-n", "-6"], ["-n=-6", "go", "--fast-lane=x", "--fast-mode", "m", "-z", "q"],
                  ["go", "--fast", "x"], ["go"], ["stop", "go"], [], ["-n", "x"], ["--opt"]],
    "syn_fg": [[], ["abc"], ["abc", "def"], ["--write-manifest", "abc", "--work-item-id", "x"],
               ["--work-item-id", "x", "abc"], ["--", "--x"], ["abc", "--", "def"], ["--", "abc"],
               ["--stage", "bogus"], ["--stage", "impl"], ["--stage=implementation"], ["--finalize-bundle", "a"],
               ["--finalize-bundle", "a", "b"], ["--finalize-bundle", "--rebind", "b"], ["--finalize-bundle=a"],
               ["--finalize-bundle", "a", "--"], ["--rebind=x"], ["--rebind="], ["-sx"], ["-s=x"], ["-ss"],
               ["-sp", "a", "b"], ["-pa", "b"], ["-p", "a"], ["--one", "a"], ["--one"], ["--one=a"],
               ["--w"], ["--wr"], ["--st", "plan"], ["--sta", "plan"], ["--stagi"], ["--g", "x"],
               ["--generation-stage", "post-fix", "--finalize-bundle", "d", "a"], ["-"], [""], ["--", ""],
               ["abc", "--rebind", "def"], ["--rebind", "--", "abc"], ["--", "abc", "--rebind"],
               ["-1"], ["--", "-1"], ["abc", "--stage"], ["--resolve-feedback-path", "x", "y"],
               ["--work-item-id", "--", "x"], ["-h", "abc"], ["--rebind", "-h"]],
    "syn_pos": [[], ["here"], ["there"], ["x y"], ["nowhere"], ["--"], ["--", "there"], ["here", "x"],
                ["-x"], ["--", "-x"], ["-1"], [""]],
    "syn_pos_help": [[], ["t"], ["-h"], ["t", "u"], ["--", "-h"], ["--x"]],
    "syn_commands": [[], ["--version"], ["--version", "list"], ["list", "--version"], ["list", "--quiet"],
                     ["list", "--root", "x"], ["list", "-h"], ["pack"], ["pack", "-h"], ["pack", "build"],
                     ["pack", "build", "-h"], ["pack", "build", "f", "--out", "o"], ["pack", "bogus"],
                     ["pack", "check", "-h"], ["hidden"], ["hidden", "-h"], ["bogus"], ["--root", "r"],
                     ["a-very-long-subcommand-name-indeed", "-h"], ["a-very-long-subcommand-name-indeed"],
                     ["a-very-long-subcommand-name-indeed", "t", "u"], ["--version=1"], ["--root", "--version"],
                     ["--version", "--bogus"], ["--bogus", "--version"], ["--version", "bogus"],
                     ["bogus", "--version"], ["--quiet=1", "--version"], ["--version", "--quiet=1"]],
    "syn_choices": [[], ["x"], ["y"], ["z"], ["-h"]],
    "syn_checked": [["use"], ["--json", "use"], ["use", "--json"], ["--json", "use", "--json"], ["--note", "n", "use"],
                    ["use", "--note", "n"], ["--note", "n", "use", "--note", "o"], ["use", "x"], ["use", "x", "y"],
                    ["use", ""], ["use", "--", "-x"], ["use", "--model", "m"], ["--model", "a", "use", "--model", "b"],
                    ["--model", "-a", "use"], ["--model=-a", "use"], ["--model=", "use"], ["use", "--model=-1"],
                    ["use", "-m", "k"], ["use", "--use-model", "m"], ["use", "--use_model", "m"]]
    + [["--cap", v, "use"] for v in ("1", "100", "0", "101", "-1", "x", "", " 7 ", "1_0", "\u0667", "7.5", "+7", "007",
                                     "it's", "\u00e9", "\n", "9" * 30, "9" * 4301)]
    + [["--cap=" + v, "use"] for v in ("-1", "-x", "")]
    + [["--role-model", v, "use"] for v in ("a=b", "a", "=b", "a=", "a=b=c", "", "\u00e9=\u00df", "it's")]
    + [["--role-model", "a=b", "--role-model", w, "use"] for w in ("b=c", "a=b", "a=c", "a", "it's=1")]
    + [["--role-model", "it's=b", "--role-model", "it's=b", "use"], ["--role-model", "a=b", "--plain-pair", "a=b", "use"],
       ["--role", "a=b", "--role=a=c", "use"], ["use", "--check", "--pair", "a"], ["use", "--check", "--pair", "a=b"],
       ["use", "--pair", "a=b", "--check"], ["use", "--pair", "a=b", "--pair", "c=d"], ["use", "--check", "--check"],
       ["use", "--pair", "a=b", "--pair", "a=d"], ["-h"], ["use", "-h"], ["--role-model"], ["--cap"]],
}


def random_argvs(pool, count, seed, max_len=5):
    rng = random.Random(seed)
    return [[rng.choice(pool) for _ in range(rng.randint(0, max_len))] for _ in range(count)]


COLUMN_VALUES = [None, "", "abc", "0", "-3", " 4_0 ", "٤٠", "1", "2", "11", "12",
                 "99999999999999999999999999", "+60", "7.5"]
PROGS = [STATE_PROG, "x", "", "a-very-long-program-name-that-goes-on-and-on-forever-and-ever.py",
         "prog with spaces", "wörk·prog"]


def probes(parsers):
    out = []

    def add(name, call, argv, columns=None, prog=None, colour=False):
        outcome = run(parsers[name], call, argv, columns, prog, colour)
        probe = {"parser": name, "call": call, "argv": argv, "outcome": outcome}
        if columns is not None:
            probe["columns"] = columns
        if prog is not None:
            probe["prog"] = prog
        if colour:
            probe["colour"] = True
        if name == "protocol":  # Python's own `_operation_hint(argv)` over the same argv
            probe["hint"] = wp._operation_hint(argv)
        out.append(probe)

    # The protocol: pass 1 (`parse_known_args` of the global parser) and pass 2 (`parse_args`
    # of the full parser) over the same argv, as `run` does.
    for argv in PROTOCOL_HAND + random_argvs(PROTOCOL_POOL, 1500, 1):
        add("protocol_global", "known", argv)
        add("protocol", "args", argv)
    for argv in random_argvs(PROTOCOL_POOL, 200, 2):
        add("protocol", "known", argv)
        add("protocol_global", "args", argv)

    # The state CLI: errors and help print usage, so the width and prog vary.
    rng = random.Random(3)
    for argv in STATE_HAND:
        add("state", "args", argv, prog=STATE_PROG)
    for argv in random_argvs(STATE_POOL, 800, 4, max_len=4):
        add("state", "args", argv, rng.choice(COLUMN_VALUES[:1] + ["80", "40", "120", "1", "60"]),
            STATE_PROG)
    for argv in random_argvs(STATE_POOL, 100, 5, max_len=4):
        add("state", "known", argv, prog=STATE_PROG)
    for prog in PROGS:
        for width in range(1, 201) if prog == STATE_PROG else range(1, 201, 10):
            add("state", "args", [], str(width), prog)
        help_widths = [*range(1, 121), *range(121, 201, 4)] if prog == STATE_PROG else range(1, 201, 15)
        for width in help_widths:
            add("state", "args", ["-h"], str(width), prog)
    for columns in COLUMN_VALUES:
        add("state", "args", ["-h"], columns, STATE_PROG)
        add("state", "args", [], columns, STATE_PROG)

    # The synthetic parsers.
    for name, argvs in SYN_HAND.items():
        for argv in argvs:
            add(name, "args", argv)
            add(name, "known", argv)
    for name, pool in SYN_POOLS.items():
        for i, argv in enumerate(random_argvs(pool, 600, 10 + len(name))):
            add(name, "known" if i % 3 == 0 else "args", argv, rng.choice(["80", "30", "200", "5"]))
    for name in ("syn_exit", "syn_long", "syn_fg", "syn_pos_help"):
        for width in range(1, 201, 3):
            add(name, "args", ["-h"], str(width))
    for name in ("syn_fg", "syn_pos", "syn_pos_help"):
        for width in range(1, 201, 5):
            add(name, "args", ["--bogus"], str(width))
    for prog in PROGS:
        for width in range(1, 201, 9):
            add("syn_fg", "args", ["-h"], str(width), prog)
            add("syn_fg", "args", ["--bogus"], str(width), prog)
    parsers["syn_fg"].prog = "workflow_fingerprint.py"  # `run` leaves the last prog set
    for width in [*range(1, 100, 3), *range(100, 201, 10), 40, 80, 200]:
        for argv in (["-h"], ["list", "-h"], ["a-very-long-subcommand-name-indeed", "-h"], ["pack", "-h"],
                     ["pack", "build", "-h"], ["pack", "check", "-h"], ["--bogus"], []):
            add("syn_commands", "args", argv, str(width))
        add("syn_choices", "args", ["-h"], str(width))
        add("syn_checked", "args", ["-h"], str(width))
        add("syn_checked", "args", ["use", "-h"], str(width))
    for argv in SYN_HAND["syn_commands"]:
        add("syn_commands", "args", argv, colour=True)
    for width in range(1, 121, 7):
        add("syn_noabbrev", "args", ["--bogus"], str(width))
        add("syn_exit", "args", [], str(width))

    # Colour (`PYTHON_COLORS=1`): the usage and help of every parser that prints them, over the
    # widths, the progs and the error and help paths.
    for argv in STATE_HAND:
        add("state", "args", argv, prog=STATE_PROG, colour=True)
    for argv in random_argvs(STATE_POOL, 200, 6, max_len=4):
        add("state", "args", argv, rng.choice(COLUMN_VALUES[:1] + ["80", "40", "120", "1", "60"]),
            STATE_PROG, colour=True)
    for prog in PROGS + ["\x1b[0m", "p\x1b[1;35mq", "p\x1b[104mq\x1b[1;33m"]:
        for width in range(1, 201, 1 if prog == STATE_PROG else 10):
            add("state", "args", [], str(width), prog, colour=True)
        for width in [*range(1, 121), *range(121, 201, 4)] if prog == STATE_PROG else range(1, 201, 15):
            add("state", "args", ["-h"], str(width), prog, colour=True)
    for columns in COLUMN_VALUES:
        add("state", "args", ["-h"], columns, STATE_PROG, colour=True)
    for name in ("syn_exit", "syn_long", "syn_fg", "syn_pos_help"):
        for width in range(1, 201, 3):
            add(name, "args", ["-h"], str(width), colour=True)
    for name in ("syn_fg", "syn_pos", "syn_pos_help"):
        for width in range(1, 201, 5):
            add(name, "args", ["--bogus"], str(width), colour=True)
    for width in range(1, 121, 7):
        add("syn_noabbrev", "args", ["--bogus"], str(width), colour=True)
        add("syn_exit", "args", [], str(width), colour=True)
    for name, pool in SYN_POOLS.items():
        for argv in random_argvs(pool, 100, 20 + len(name)):
            add(name, "args", argv, rng.choice(["80", "30", "200", "5"]), colour=True)
    for prog in ["\x1b[0m", "p\x1b[1;35mq"]:  # an escape in prog: the plain lengths count it
        for width in range(1, 61, 3):
            add("state", "args", [], str(width), prog)
    return out


# ---------------------------------------------------------------------------
# textwrap and can_colorize
# ---------------------------------------------------------------------------

def textwrap_probes():
    rng = random.Random(7)
    alphabet = ["a", "b", "c", "-", "--", " ", " ", " ", "é", "1", "١", ".", "!", '"', "'",
                "x", "_", " ", "—", "?", ",", "&", "\U0001d400", "\x1c", "ab", " "]
    texts = [TEXT_MIX, TEXT_LONG_WORDS, "", " ", "a", "-", "--", "---a", "a-", "a--b", " a b ", "\x1c",
             "ab-c-de-f-gh i-j-k xy-z-w-v-u ab-c--d e-fg-h-i"]
    for _ in range(80):
        texts.append("".join(rng.choice(alphabet) for _ in range(rng.randint(1, 120))))
    out = []
    for i, text in enumerate(texts):
        widths = sorted({1, 2, 3, 4, 5, 6, 8, 11, 13, 20, 40, 79, rng.randint(1, 60)}) if i < 13 else \
            sorted(rng.sample(range(1, 50), 6))
        for width in widths:
            indent = rng.choice(["", "", "  ", "      "])
            if len(indent) >= width:  # textwrap never ends when no column is left after the indent
                indent = ""
            lines = textwrap.wrap(text, width, initial_indent=indent, subsequent_indent=indent)
            out.append({"text": text, "width": width, "indent": indent, "lines": lines})
    return out


def colour_probes():
    import _colorize
    master, slave = os.openpty()
    rd, wr = os.pipe()

    class F:
        def __init__(self, fd):
            self.fd = fd

        def fileno(self):
            return self.fd

    out = []
    saved = {k: os.environ.get(k) for k in ("PYTHON_COLORS", "NO_COLOR", "FORCE_COLOR", "TERM")}
    try:
        for pc in (None, "0", "1", "2", ""):
            for nc in (None, "", "1"):
                for fc in (None, "", "1", "0"):
                    for term in (None, "dumb", "xterm", ""):
                        env = {"PYTHON_COLORS": pc, "NO_COLOR": nc, "FORCE_COLOR": fc, "TERM": term}
                        for k, v in env.items():
                            if v is None:
                                os.environ.pop(k, None)
                            else:
                                os.environ[k] = v
                        for tty in (False, True):
                            got = _colorize.can_colorize(file=F(slave if tty else wr))
                            out.append({"env": {k: v for k, v in env.items() if v is not None},
                                        "tty": tty, "colorize": got})
    finally:
        for k, v in saved.items():
            if v is None:
                os.environ.pop(k, None)
            else:
                os.environ[k] = v
        for fd in (master, slave, rd, wr):
            os.close(fd)
    return out


# ---------------------------------------------------------------------------
# The subprocess cross-check: real CLI runs with stdout on a pipe
# ---------------------------------------------------------------------------

CROSS_ARGVS = [["-h"], [], ["--bogus"], ["--acceptance-gate"], ["--acc", "a", "--plan", "b"], ["-h=x"]]


def cross_check(parsers):
    failures = []
    for colour in (None, "PYTHON_COLORS", "FORCE_COLOR"):
        for columns in COLUMN_VALUES:
            for argv in CROSS_ARGVS:
                env = {k: v for k, v in os.environ.items()}
                env.pop("COLUMNS", None)
                if columns is not None:
                    env["COLUMNS"] = columns
                if colour is not None:
                    env[colour] = "1"
                proc = subprocess.run([sys.executable, "-B", str(SCRIPTS / "workflow_state.py"), *argv],
                                      capture_output=True, text=True, env=env, stdin=subprocess.DEVNULL)
                real = {"exit": proc.returncode, "stdout": proc.stdout, "stderr": proc.stderr}
                mine = run(parsers["state"], "args", argv, columns, STATE_PROG, colour is not None)
                if real != mine:
                    failures.append((colour, columns, argv, real, mine))
    return failures


def build():
    assert sys.version_info[:2] == (3, 14), sys.version
    parsers = {"state": state_parser(), "protocol_global": wp._global_parser(), "protocol": wp._parser()}
    parsers.update(synthetic())
    specs = {name: spec_of(p) for name, p in parsers.items()}
    sub_action = next(a for a in parsers["protocol"]._actions
                      if isinstance(a, argparse._SubParsersAction))
    operations = list(wp.OPERATIONS)
    assert operations == list(sub_action.choices), (operations, list(sub_action.choices))
    failures = cross_check(parsers)
    if failures:
        for f in failures[:5]:
            print("cross-check mismatch:", repr(f), file=sys.stderr)
        raise SystemExit("the in-process probes disagree with real CLI runs")
    doc = {
        "python": "%d.%d.%d" % sys.version_info[:3],
        "operations": operations,
        "parsers": specs,
        "probes": probes(parsers),
        "textwrap": textwrap_probes(),
        "colorize": colour_probes(),
    }
    lines = ["{"]
    keys = list(doc)
    for n, key in enumerate(keys):
        value = doc[key]
        tail = "," if n + 1 < len(keys) else ""
        if isinstance(value, list):
            lines.append(f"{json.dumps(key)}: [")
            for i, item in enumerate(value):
                lines.append(json.dumps(item, sort_keys=True) + ("," if i + 1 < len(value) else ""))
            lines.append("]" + tail)
        else:
            lines.append(f"{json.dumps(key)}: {json.dumps(value, sort_keys=True)}{tail}")
    lines.append("}")
    return "\n".join(lines) + "\n"


def main(argv):
    if argv == ["--write"]:
        OUT.write_text(build(), encoding="utf-8")
        return 0
    if argv == ["--print"]:
        sys.stdout.write(build())
        return 0
    if argv == ["--verify"]:
        parsers = {"state": state_parser()}
        failures = cross_check(parsers)
        for f in failures:
            print("cross-check mismatch:", repr(f))
        return 1 if failures else 0
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
