# pyargparse (slice 5g-3a)

`src/pyargparse/` emulates CPython 3.14.10's `argparse` (`Lib/argparse.py`) byte for byte,
for the two Workflow CLIs that use it:

- `workflow_state.py`'s `__main__`, `_plan_review_publication_status_cli` (slice 5g-3): one
  parser, `add_help=True`, a required mutually exclusive group of six options, errors printed
  as the usage and `{prog}: error: {message}` on stderr with exit status 2;
- `workflow_protocol.py` (slice P8 of step 6): `_global_parser()` (pass 1,
  `parse_known_args`, only `--repo-root` and `--protocol-major`) and `_parser()` (pass 2,
  `parse_args`, `required=True` subparsers), both `_Parser`: `add_help=False`, and `error()`
  overridden to raise.
  `src/protocol_cli.rs` (`global_parser`, `parser`) builds both with the API below, unchanged
  (`protocol/p8.md`, "Slice P8"); its `protocol-p8-*` CLI cases run them end to end.

The code follows the stdlib algorithm, not a reimplementation of it: `_parse_known_args` (the
`O`/`A`/`-` pattern, `consume_optional` with explicit arguments and single-dash chaining,
`consume_positionals`), `_parse_optional` and `_get_option_tuples` (prefix abbreviations),
`_get_values`/`_get_value`/`_check_value`, the required and the mutually exclusive checks,
and `HelpFormatter` with `textwrap` (`src/pyargparse/format.rs`, `src/pyargparse/textwrap.rs`).

## API

```rust
use workflow_core::pyargparse::{Arg, ArgumentParser, FormatEnv, ParseError};

let mut p = ArgumentParser::new("workflow_state.py").description(DOC);
let g = p.add_mutually_exclusive_group(true);
p.add_group_argument(g, Arg::new(["--acceptance-gate"]).metavar("WORK_ITEM_ID"));
match p.parse_args(&argv, &FormatEnv::from_process()) {
    Ok(ns) => ns.get("acceptance_gate"),          // Option<&ArgValue>
    Err(ParseError::Exit { status, stdout, stderr }) => { /* write both, exit(status) */ }
    Err(ParseError::Raised(message)) => { /* only for raise_on_error() */ }
}
```

- `ArgumentParser::new(prog)`: `add_help=True`, `allow_abbrev=True`, exiting errors.
  `.add_help(bool)`, `.allow_abbrev(bool)`, `.description(text)`, `.raise_on_error()`.
  `prog` is a parameter: Python's is `os.path.basename(sys.argv[0])`.
- `Arg::new(option_strings)` with `.int()`, `.path()`, `.required(bool)`, `.metavar(..)`,
  `.help(..)`; `add_argument`, `add_mutually_exclusive_group(required)` and
  `add_group_argument`. Slice FG3 (`workflow_fingerprint.py`'s parser) added
  `Arg::optional_positional(dest)` (`nargs='?'`), `.store_true()`, `.nargs(n)` (an integer),
  `.metavars([..])` (a tuple `metavar`), `.choices([..])` and `.default(text)`.
- `add_subparsers(dest, required)` and `add_parser(name) -> &mut ArgumentParser` (a raising
  parser without a help action, as the protocol's `parser_class=_Parser` makes). `add_parser`
  returns a `&mut` into the parent, so end that borrow before using the parent again. A
  `GroupId` belongs to the parser that returned it; do not pass it to another parser.
- `parse_args` and `parse_known_args`; `Namespace::get/has/items` (`vars()` order);
  `ArgValue::{Str, Int(PyInt), Path(raw), Bool, List}` (`str(Path(raw))` is
  `pyfmt::py_path_str(raw)`; `Bool` a `store_true` value, `List` an integer `nargs`'s values).
- `format_usage` and `format_help`; `operation_hint(argv, parser)`, the protocol's
  `_operation_hint` (the first argv token equal to a subcommand name, even an option's value);
  `would_colorize(env, stdout_is_tty)`, `_colorize.can_colorize` (below), and
  `can_colorize_stdout()` for the process; `.colorize(bool)` on the parser (below).

## Supported features

- Optionals, long and short option strings (single-dash multi-character ones too), the
  `store` action with `nargs=None`, the help action (`-h`/`--help`, `nargs=0`); `required=`,
  `metavar=`, `help=`; `default=None` only; the dest inferred as Python does; `type` = none,
  `int` (`pyfmt::conv::py_int_from_str`: Unicode digits, underscores, blanks, the 4300-digit
  limit) or `pathlib.Path` (never fails).
- Slice FG3: one positional with `nargs='?'` (not in a group, no `metavar`, never with
  subparsers), consumed as CPython 3.14 does (`(-*A?-*)`, a zero-length match before an option
  left for later, the first `--` dropped); `store_true` (`nargs=0`, default `False`); an
  integer `nargs` on an optional (`[AO]{n}`: an option string is taken as a value), with a tuple
  `metavar`; `choices` of strings (the `invalid choice: %r (choose from %r, ...)` text, checked
  after the conversion, and shown as `{a,b}` where no metavar is given); a string `default`
  (never checked against `choices`). The help's `positional arguments` section, the usage's
  positional part (`[base]`, after the optionals, wrapped on its own line group as CPython
  does) and the theme's `summary_action` and `action` colours.
- Mutually exclusive groups, required or not.
- One subparsers action (`nargs=PARSER`) as the parser's only positional, `required=` either
  way, with the choices check, the sub-namespace merged into the parent's, and the
  subparser's extras appended after the parent's.
- Prefix abbreviations (`allow_abbrev`), ambiguity in `_option_string_actions` order,
  `--opt=value`, `-xVALUE`, `-x=VALUE`, single-dash chaining (`-hx`), last-wins repeats,
  `--` (and the subparsers action dropping a leading `--`), the negative-number rule
  (`-\.?\d` with Unicode `\d`, and its switch when an option string looks negative), the
  blank-in-argument rule.
- The texts of `expected one argument`, `expected N argument(s)`, `ignored explicit argument %r`, `invalid int value:
  %r`, `invalid choice: %r (choose from ...)`, `not allowed with argument ...`, `ambiguous
  option: ... could match ...`, `the following arguments are required: ...`, `one of the
  arguments ... is required`, `unrecognized arguments: ...`.
- The help formatter: the usage (its wrapping, the 0.75 rule, the group brackets and
  pipes), the description through `textwrap.fill`, the `options` section, the invocation
  column (`max_help_position` 24), help lines through `textwrap.wrap`, Unicode `strip()`.

## Commands with their help (the second `workflow` CLI shape)

- `.epilog(text)` and `.raw_description()` (`RawDescriptionHelpFormatter`: the description and
  the epilog as written; without it both are wrapped); `set_description` and `set_epilog` for a
  parser `add_parser` made.
- `set_subparsers_metavar(name)` after `add_subparsers`: it stands for the choices in the usage,
  the help and the `required` and `invalid choice` errors. `set_summary(text)` on a child is
  `add_parser(help=)`: the parent's help lists the child with it. A child without it is not
  listed. A child has its parent's help action, raise mode and colour, and may have subparsers
  of its own.
- `Arg::version(function)`: a flag that, at the moment it is read, calls the function, prints
  its text and a newline as they are and exits with status 0, with nothing in the namespace (a
  custom action that calls `print`, not `action="version"`, which wraps its text). An error
  earlier on the command line wins; anything after it is not read.
- `usage_error(message, env)` is `parser.error(message)` for a caller's own check.
  `ParseError::with_hint` appends a program's own line to either kind of error, as an overridden
  `error()` does.
- `parse_args_os(argv, env)` takes `OsString`s ([`os_args`]): `os_args::decode` gives a value's
  bytes back, and the usage errors show a byte that is not UTF-8 as `\udcXX`, as Python's
  stderr does. Two differences, only in the text of an error: the texts `\U0010ff80` to
  `\U0010ffff` typed as text are shown as `\udc80` to `\udcff`, and a real character U+10FF80 to
  U+10FFFF is shown as its four bytes.

## Options with checks of their own (the Controller's command line)

- `Arg::check(function)`: a `type=` function that raises `ArgumentTypeError` with a message made
  for the text (`argument --cap: must be from 1 to 100, not 0`). The value is converted afterwards
  as the argument's type says, so `.int()` beside it gives the number.
- `Arg::assignments(read, twice)`: an option that may be repeated with `NAME=VALUE`. The value is
  `ArgValue::Map` in the order given; a name given again is refused with `twice(name)`, after the
  check of the mutually exclusive group, as an action's own `ArgumentError` is.
- `Arg::dest(name)`: `dest=` of an optional.
- `Arg::suppress_default()`: `default=argparse.SUPPRESS`; without the option the namespace has no
  such attribute, so a subcommand's option does not reset the parent's option of the same name.

## Raise mode contract (`raise_on_error`, the protocol's `_Parser`)

Every error ends the parse with `ParseError::Raised(message)`, where `message` is `str(exc)`
of the `_ArgumentError` that `_Parser.error(message)` raises. Nothing is printed, and no usage
text is produced or formatted. `{names}` is the action's option strings joined by `/`; `%r`
is Python's `repr` of a `str` (`pyfmt::py_repr_str`):

| error | `message` |
|---|---|
| a value is missing | `argument {names}: expected one argument` |
| `int()` fails | `argument {names}: invalid int value: {%r of the argument}` |
| an explicit argument for the help action | `argument -h/--help: ignored explicit argument {%r}` |
| an unknown subcommand | `argument {dest}: invalid choice: {%r} (choose from {%r}, {%r}, ...)` |
| a group mate was given before | `argument {names}: not allowed with argument {mate's names}` |
| an ambiguous prefix | `ambiguous option: {the argv string} could match {o1}, {o2}, ...` |
| required arguments are missing | `the following arguments are required: {a}, {b}` (options by names, the subparsers action by its dest, in `_actions` order) |
| a required group has no member | `one of the arguments {a} {b} is required` |
| leftover strings (`parse_args` only) | `unrecognized arguments: {the strings joined by a blank}` |

A subparser's error is raised by the subparser's own `error()` and reaches the caller
unchanged. The help action still prints and exits (`Exit` with status 0) in raise mode; the
protocol's parsers have none, so `-h` there is an unknown option: `the following arguments are
required: operation` with no operation, else `unrecognized arguments: -h`.

Exit mode: `Exit { status: 2, stdout: "", stderr: usage + "{prog}: error: {message}\n" }`,
with `message` as in the table; `-h` gives `Exit { status: 0, stdout: help, stderr: "" }`.

## Unsupported (refused by the builder with a panic)

More than one positional (the subparsers action counts as one); subparser keyword arguments
other than `help` (aliases, title, `prog`); choices and defaults other than
strings on a plain string store; `set_defaults`; the actions `store_const`, `store_false`,
`append`, `append_const`, `count`, `extend`, the stdlib's `version`, `BooleanOptionalAction`; `nargs`
`'*'`, `'+'`, `REMAINDER` and `'?'` on an optional;
`%` in help (its expansion) and `%(prog)` in the description or epilog; `usage=`,
`parents=`, other formatter classes, `prefix_chars`, `fromfile_prefix_chars`,
`argument_default`, `conflict_handler='resolve'` (a conflicting option string panics),
arguments added after `add_subparsers` (they panic), `exit_on_error=False`, `parse_intermixed_args`, `deprecated=`, argument groups with titles.

## Domain (environment)

- **Colour (slice 5g-3b).** 3.14 defaults `color=True`, and each formatter asks
  `_colorize.can_colorize()` with no file, so `sys.stdout` decides, also for the usage an
  error prints on stderr: `PYTHON_COLORS=0`/`1` decides, else a non-empty `NO_COLOR` turns it
  off, a non-empty `FORCE_COLOR` on, `TERM=dumb` off, else stdout is a terminal.
  `would_colorize` ports the check (checked against `can_colorize` over 480 environments) and
  `can_colorize_stdout()` applies it to the process (its environment, read lossily, and
  `IsTerminal` of stdout). `ArgumentParser::colorize(bool)` takes the answer (default `false`,
  so existing callers stay plain): the usage and help then carry the default theme's
  `Argparse` codes exactly where CPython puts them (`usage:`, `prog`, each usage part's option
  and metavar, the `options:` heading, each invocation's option strings and metavar), and every
  width is measured on the text without its codes (`_decolor`, only when colouring, as CPython
  uses the identity otherwise). The message line of an error stays plain. `decolor` removes the
  codes in `ANSIColors`' class order, where CPython iterates a `set` in string-hash order; the
  order matters only for a text in which removing one code joins another
  (`\x1b[\x1b[0m1m`), and the Workflow parsers' texts hold no escape character. 1,360
  colour probes (recorded with `PYTHON_COLORS=1`, cross-checked against real runs of the script
  under `PYTHON_COLORS=1` and `FORCE_COLOR=1`) pin it, with progs that hold escape codes
  coloured and plain.
- **Width.** `HelpFormatter` takes `shutil.get_terminal_size().columns - 2`. `COLUMNS` is
  read with `int()` (Unicode digits, underscores, blanks); a missing, invalid, zero or
  negative value queries the terminal of stdout. The domain is stdout not a terminal, so that
  falls back to 80. On a terminal (with `COLUMNS` unset) CPython uses the terminal's width,
  which needs `ioctl(TIOCGWINSZ)`; the emulation has no `unsafe` call for it (D-020) and keeps
  80, so a coloured help on a terminal can wrap differently (out of the parity domain: no
  case runs on a terminal; issue #346 tracks it). `FormatEnv::from_process()` reads `COLUMNS` (non-UTF-8 is invalid);
  values past 10**15 behave as 10**15, which changes nothing, as every text the formatter
  measures is far shorter.
- **`suggest_on_error`** defaults to `False` in 3.14: no "maybe you meant".
- **gettext.** `argparse`'s `_()` looks for a `messages` catalogue under
  `sys.base_prefix/share/locale`; none is installed, so the texts are untranslated.
- **argv** is Unicode text (`&[String]`); a non-UTF-8 argument is the caller's concern.
- `textwrap.wrap` is only called with a width larger than its indent (CPython can loop for
  ever otherwise); the formatter guarantees it.

## Verification

`rust/codegen/gen_pyargparse_probes.py --write` records `tests/data/pyargparse_probes.json`
from live CPython 3.14: the specs of the REAL parsers (the state parser captured at its
`parse_args`, the protocol's from `_global_parser()` and `_parser()`), read by introspection
with an assertion on every unsupported attribute, and of seven synthetic parsers built with the
same `argparse` (slice FG3 added `syn_fg`, the features of `workflow_fingerprint.py`'s parser
with texts of its shape, and two one-positional parsers); then every probe's outcome on the real
objects. The real fingerprint parser itself is checked by the `fg3-*` CLI cases (help and usage
at several widths, coloured and plain, against the oracle's script). In-process probes run with
`os.get_terminal_size` failing (stdout not a terminal); the generator cross-checks a set of
real `python3 scripts/workflow_state.py` runs (stdout on a pipe, `COLUMNS` unset and invalid)
against them and refuses to write on any difference.

`tests/pyargparse_probes.rs` builds each parser from its spec with the builder and compares
every probe: namespace and extras, or stdout, stderr and status, or the raised message; the
`textwrap` and `can_colorize` probes on their own; and the committed file against a fresh
`--print` (skipped without CPython 3.14, a failure when `CI` is `true`).
