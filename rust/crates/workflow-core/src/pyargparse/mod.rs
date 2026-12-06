//! `pyargparse`: CPython 3.14.10's `argparse` (`Lib/argparse.py`), byte for byte, for the
//! features the two Workflow CLIs use (slice 5g-3a): `workflow_state.py`'s `__main__` and
//! `workflow_protocol.py`'s two-pass parser with its raising `_Parser`. The algorithm follows
//! the stdlib closely: `_parse_known_args` (the `O`/`A`/`-` pattern, `consume_optional`,
//! `consume_positionals`), `_parse_optional` and `_get_option_tuples` (prefix abbreviations),
//! `_get_values`/`_get_value`/`_check_value`, the required and mutually exclusive checks, and
//! `HelpFormatter` with `textwrap` ([`format`], [`textwrap`]).
//!
//! The supported features, the unsupported ones (refused by the builder with a panic, a
//! programming error) and the environment domain are in `docs/ARGPARSE.md`. The probe set
//! `tests/data/pyargparse_probes.json`, recorded from live CPython by
//! `rust/codegen/gen_pyargparse_probes.py`, is the gate (`tests/pyargparse_probes.rs`).

mod format;
pub mod textwrap;

use crate::pyfmt::conv::{py_int_from_str, PyInt};
use crate::pyfmt::{is_decimal, py_repr_str};

/// The type an option converts its argument with (`type=`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueType {
    /// No `type` (the identity).
    Str,
    /// `type=int`: `int(text)` ([`py_int_from_str`]); a `ValueError` is
    /// `invalid int value: <repr>`.
    Int,
    /// `type=pathlib.Path`: never fails; the value keeps the raw argument (`str(Path(raw))` is
    /// `pyfmt::py_path_str(raw)`).
    Path,
}

/// A namespace value other than `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgValue {
    Str(String),
    Int(PyInt),
    /// The raw argument of a `type=Path` option.
    Path(String),
}

impl ArgValue {
    /// The text of a `Str` value.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            ArgValue::Str(s) => Some(s),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// `_StoreAction` with `nargs=None`.
    Store,
    /// `_HelpAction` (`-h`/`--help`, added by `add_help=True`).
    Help,
}

/// An optional argument to add: `add_argument(*option_strings, ...)`.
#[derive(Debug, Clone)]
pub struct Arg {
    option_strings: Vec<String>,
    ty: ValueType,
    required: bool,
    metavar: Option<String>,
    help: Option<String>,
}

impl Arg {
    /// `add_argument(*option_strings)`: `action='store'`, `nargs=None`, `default=None`, the
    /// dest inferred from the first long option string (else the first one).
    pub fn new<S: Into<String>>(option_strings: impl IntoIterator<Item = S>) -> Self {
        Arg {
            option_strings: option_strings.into_iter().map(Into::into).collect(),
            ty: ValueType::Str,
            required: false,
            metavar: None,
            help: None,
        }
    }

    /// `type=int`.
    pub fn int(mut self) -> Self {
        self.ty = ValueType::Int;
        self
    }

    /// `type=pathlib.Path`.
    pub fn path(mut self) -> Self {
        self.ty = ValueType::Path;
        self
    }

    /// `type=` by [`ValueType`].
    pub fn value_type(mut self, ty: ValueType) -> Self {
        self.ty = ty;
        self
    }

    /// `required=`.
    pub fn required(mut self, required: bool) -> Self {
        self.required = required;
        self
    }

    /// `metavar=`.
    pub fn metavar(mut self, metavar: impl Into<String>) -> Self {
        self.metavar = Some(metavar.into());
        self
    }

    /// `help=` (no `%` in it: `%`-expansion is unsupported).
    pub fn help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }
}

#[derive(Debug, Clone)]
struct Action {
    option_strings: Vec<String>,
    dest: String,
    kind: Kind,
    ty: ValueType,
    required: bool,
    metavar: Option<String>,
    help: Option<String>,
    group: Option<usize>,
}

#[derive(Debug, Clone)]
struct Group {
    required: bool,
}

/// A mutually exclusive group of a parser (`add_mutually_exclusive_group`). It belongs to the
/// parser that returned it; passing it to another parser is a caller error (it panics when the
/// index is unknown there, and otherwise silently picks that parser's group).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupId(usize);

#[derive(Debug, Clone)]
struct Subparsers {
    dest: String,
    required: bool,
    parsers: Vec<(String, ArgumentParser)>,
}

/// `argparse.ArgumentParser` (or the protocol's `_Parser` with [`ArgumentParser::raise_on_error`]).
#[derive(Debug, Clone)]
pub struct ArgumentParser {
    prog: String,
    description: Option<String>,
    allow_abbrev: bool,
    raise_errors: bool,
    is_subparser: bool,
    /// Whether the formatter colours (`color and _colorize.can_colorize()`, decided by the
    /// caller: [`ArgumentParser::colorize`]).
    colorize: bool,
    /// `_actions` in order (the help action first when `add_help`).
    actions: Vec<Action>,
    groups: Vec<Group>,
    subparsers: Option<Subparsers>,
}

/// How a parse ends other than with a namespace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    /// The `error()` override raised (the protocol's `_Parser`): the argument is `message`,
    /// i.e. `str(exc)`. Nothing was printed and no usage text was produced.
    Raised(String),
    /// `parser.exit(status)` after printing: the help (`-h`, status 0, on stdout) or an error
    /// of an exiting parser (status 2: the usage and `{prog}: error: {message}\n` on stderr).
    Exit {
        status: i32,
        stdout: String,
        stderr: String,
    },
}

/// The environment the help formatter reads: `COLUMNS` (stdout is not a terminal, so an absent
/// or invalid value means 80 columns).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FormatEnv {
    /// The raw `COLUMNS` value.
    pub columns: Option<String>,
}

impl FormatEnv {
    /// `COLUMNS` of this process; a non-UTF-8 value is invalid, as its `surrogateescape`
    /// decoding is for `int()`.
    pub fn from_process() -> Self {
        FormatEnv {
            columns: std::env::var_os("COLUMNS")
                .map(|v| v.into_string().unwrap_or_else(|_| "\u{fffd}".to_string())),
        }
    }

    /// `shutil.get_terminal_size().columns` when stdout is not a terminal: `int(COLUMNS)` when
    /// it parses to a positive integer, else the fallback 80. A value past 10**15 behaves as
    /// 10**15: the formatter compares widths only with the lengths of texts far shorter.
    pub fn columns(&self) -> i64 {
        const CAP: i64 = 1_000_000_000_000_000;
        match self.columns.as_deref().map(py_int_from_str) {
            Some(Ok(n)) if !n.neg && n.digits != "0" => {
                if n.digits.len() > 15 {
                    CAP
                } else {
                    n.digits.parse::<i64>().map_or(CAP, |v| v.min(CAP))
                }
            }
            _ => 80,
        }
    }
}

/// `_colorize.can_colorize(file=sys.stdout)` (CPython 3.14, not under `-E`): whether
/// `argparse` colours its help and usage (the formatter's `_set_color` asks it with no file, so
/// stdout decides, also for the usage an error prints on stderr). `env` reads one environment
/// variable; pass the answer to [`ArgumentParser::colorize`].
pub fn would_colorize(env: &dyn Fn(&str) -> Option<String>, stdout_is_tty: bool) -> bool {
    match env("PYTHON_COLORS").as_deref() {
        Some("0") => return false,
        Some("1") => return true,
        _ => {}
    }
    if env("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        return false;
    }
    if env("FORCE_COLOR").is_some_and(|v| !v.is_empty()) {
        return true;
    }
    if env("TERM").as_deref() == Some("dumb") {
        return false;
    }
    stdout_is_tty
}

/// [`would_colorize`] for this process: its environment (a value that is not UTF-8 is read
/// lossily, which keeps its emptiness and never equals `0`, `1` or `dumb`) and whether its
/// stdout is a terminal (`os.isatty(sys.stdout.fileno())`).
pub fn can_colorize_stdout() -> bool {
    use std::io::IsTerminal;
    let env = |k: &str| std::env::var_os(k).map(|v| v.to_string_lossy().into_owned());
    would_colorize(&env, std::io::stdout().is_terminal())
}

/// An `argparse.Namespace`: the attributes in the order `vars()` lists them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Namespace {
    items: Vec<(String, Option<ArgValue>)>,
}

impl Namespace {
    /// The attribute `dest` (`None` when it is `None` or absent).
    pub fn get(&self, dest: &str) -> Option<&ArgValue> {
        self.items
            .iter()
            .find(|(k, _)| k == dest)
            .and_then(|(_, v)| v.as_ref())
    }

    /// Whether the namespace has the attribute `dest` at all.
    pub fn has(&self, dest: &str) -> bool {
        self.items.iter().any(|(k, _)| k == dest)
    }

    /// `vars(namespace).items()`.
    pub fn items(&self) -> &[(String, Option<ArgValue>)] {
        &self.items
    }

    fn set(&mut self, dest: &str, value: Option<ArgValue>) {
        match self.items.iter_mut().find(|(k, _)| k == dest) {
            Some(slot) => slot.1 = value,
            None => self.items.push((dest.to_string(), value)),
        }
    }
}

/// `ArgumentError(argument, message)`: `argument` is `_get_action_name(argument)`.
struct ArgumentError {
    name: Option<String>,
    message: String,
}

impl ArgumentError {
    /// `str(err)`.
    fn text(&self) -> String {
        match &self.name {
            None => self.message.clone(),
            Some(name) => format!("argument {name}: {}", self.message),
        }
    }
}

enum Fail {
    Arg(ArgumentError),
    /// A `SystemExit` or a raised `error()` from the help action or a subparser.
    Done(ParseError),
}

impl From<ArgumentError> for Fail {
    fn from(e: ArgumentError) -> Self {
        Fail::Arg(e)
    }
}

/// One `(action, option_string, sep, explicit_arg)` of `_parse_optional`.
#[derive(Clone)]
struct OptionTuple {
    action: Option<usize>,
    option_string: String,
    sep: Option<String>,
    explicit_arg: Option<String>,
}

const PAT_O: u8 = b'O';
const PAT_A: u8 = b'A';
const PAT_DASH: u8 = b'-';

/// `str.partition('=')`.
fn partition(s: &str) -> (&str, Option<&str>) {
    match s.find('=') {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => (s, None),
    }
}

/// `_negative_number_matcher.match(s)`: `-\.?\d` with Unicode `\d`.
fn looks_negative(s: &str) -> bool {
    let mut c = s.chars();
    if c.next() != Some('-') {
        return false;
    }
    match c.next() {
        Some('.') => c.next().is_some_and(is_decimal),
        Some(d) => is_decimal(d),
        None => false,
    }
}

impl ArgumentParser {
    /// `ArgumentParser(prog=prog)`: `add_help=True` (the `-h`/`--help` action first),
    /// `allow_abbrev=True`, errors printed with the usage and exit status 2.
    pub fn new(prog: impl Into<String>) -> Self {
        let mut p = ArgumentParser {
            prog: prog.into(),
            description: None,
            allow_abbrev: true,
            raise_errors: false,
            is_subparser: false,
            colorize: false,
            actions: Vec::new(),
            groups: Vec::new(),
            subparsers: None,
        };
        p.set_add_help(true);
        p
    }

    fn set_add_help(&mut self, on: bool) {
        let has = self.actions.first().is_some_and(|a| a.kind == Kind::Help);
        if on && !has {
            assert!(
                !self.is_subparser,
                "a subparser with a help action is unsupported"
            );
            assert!(
                self.subparsers.is_none(),
                "help for a parser with subparsers is unsupported"
            );
            for s in ["-h", "--help"] {
                self.assert_new_option(s);
            }
            self.actions.insert(
                0,
                Action {
                    option_strings: vec!["-h".into(), "--help".into()],
                    dest: "help".into(),
                    kind: Kind::Help,
                    ty: ValueType::Str,
                    required: false,
                    metavar: None,
                    help: Some("show this help message and exit".into()),
                    group: None,
                },
            );
        } else if !on && has {
            self.actions.remove(0);
        }
    }

    /// `add_help=`.
    pub fn add_help(mut self, on: bool) -> Self {
        self.set_add_help(on);
        self
    }

    /// `allow_abbrev=`.
    pub fn allow_abbrev(mut self, on: bool) -> Self {
        self.allow_abbrev = on;
        self
    }

    /// `description=` (no `%(prog)` in it: its expansion is unsupported).
    pub fn description(mut self, text: impl Into<String>) -> Self {
        let text = text.into();
        assert!(
            !text.contains("%(prog)"),
            "%(prog) expansion is unsupported"
        );
        self.description = Some(text);
        self
    }

    /// The protocol's `_Parser.error`: errors raise ([`ParseError::Raised`]) instead of
    /// printing the usage and exiting.
    pub fn raise_on_error(mut self) -> Self {
        self.raise_errors = true;
        self
    }

    /// Whether the help and usage are coloured: Python's `color=True` (the 3.14 default) and
    /// `_colorize.can_colorize()` at formatting time, which reads the environment and asks
    /// whether stdout is a terminal (for the usage of an error on stderr too). The caller
    /// decides it once, with [`can_colorize_stdout`] for its own process or [`would_colorize`];
    /// the default is `false`, the plain text. The theme is `_colorize`'s default `Argparse`
    /// section.
    pub fn colorize(mut self, on: bool) -> Self {
        self.colorize = on;
        if let Some(sub) = self.subparsers.as_mut() {
            for (_, child) in &mut sub.parsers {
                child.colorize = on;
            }
        }
        self
    }

    /// `prog`.
    pub fn prog(&self) -> &str {
        &self.prog
    }

    fn assert_new_option(&self, s: &str) {
        assert!(
            s.starts_with('-'),
            "invalid option string {s:?}: positionals are unsupported"
        );
        assert!(
            !self
                .actions
                .iter()
                .any(|a| a.option_strings.iter().any(|o| o == s)),
            "conflicting option string: {s}"
        );
    }

    fn push_arg(&mut self, arg: Arg, group: Option<usize>) {
        assert!(
            !arg.option_strings.is_empty(),
            "positionals are unsupported"
        );
        for s in &arg.option_strings {
            self.assert_new_option(s);
        }
        if let Some(h) = &arg.help {
            assert!(!h.contains('%'), "%-expansion of help is unsupported");
        }
        let first_long = arg
            .option_strings
            .iter()
            .find(|s| s.chars().nth(1) == Some('-'))
            .unwrap_or(&arg.option_strings[0]);
        let dest = first_long.trim_start_matches('-').replace('-', "_");
        assert!(
            !dest.is_empty(),
            "dest= is required for options like {first_long:?}"
        );
        self.actions.push(Action {
            option_strings: arg.option_strings,
            dest,
            kind: Kind::Store,
            ty: arg.ty,
            required: arg.required,
            metavar: arg.metavar,
            help: arg.help,
            group,
        });
    }

    /// `add_argument(...)` for an optional.
    pub fn add_argument(&mut self, arg: Arg) -> &mut Self {
        assert!(
            self.subparsers.is_none(),
            "arguments after add_subparsers are unsupported"
        );
        self.push_arg(arg, None);
        self
    }

    /// `add_mutually_exclusive_group(required=)`.
    pub fn add_mutually_exclusive_group(&mut self, required: bool) -> GroupId {
        self.groups.push(Group { required });
        GroupId(self.groups.len() - 1)
    }

    /// `group.add_argument(...)`: a member must not be `required`.
    pub fn add_group_argument(&mut self, group: GroupId, arg: Arg) -> &mut Self {
        assert!(
            !arg.required,
            "mutually exclusive arguments must be optional"
        );
        assert!(group.0 < self.groups.len(), "unknown group");
        assert!(
            self.subparsers.is_none(),
            "arguments after add_subparsers are unsupported"
        );
        self.push_arg(arg, Some(group.0));
        self
    }

    /// `add_subparsers(dest=dest, required=required)` with the parser's own class: only a
    /// raising parser without a help action (the protocol's), as its usage is never formatted.
    pub fn add_subparsers(&mut self, dest: impl Into<String>, required: bool) -> &mut Self {
        assert!(
            self.subparsers.is_none(),
            "cannot have multiple subparser arguments"
        );
        assert!(
            self.raise_errors && !self.actions.iter().any(|a| a.kind == Kind::Help),
            "subparsers need a raising parser without a help action (usage of positionals is unsupported)"
        );
        self.subparsers = Some(Subparsers {
            dest: dest.into(),
            required,
            parsers: Vec::new(),
        });
        self
    }

    /// `subparsers.add_parser(name)`: a raising parser with no help action (`_Parser`'s
    /// `add_help=False`). Its `prog` is never printed. It returns a `&mut` into this parser's
    /// subparser table, so the child is built in place and the borrow must end before the
    /// parent is used again.
    pub fn add_parser(&mut self, name: impl Into<String>) -> &mut ArgumentParser {
        let name = name.into();
        let prog = format!("{} {name}", self.prog);
        let sub = self
            .subparsers
            .as_mut()
            .expect("add_subparsers comes first");
        assert!(
            !sub.parsers.iter().any(|(n, _)| *n == name),
            "conflicting subparser: {name}"
        );
        let mut child = ArgumentParser::new(prog).add_help(false).raise_on_error();
        child.is_subparser = true;
        child.colorize = self.colorize;
        sub.parsers.push((name, child));
        &mut sub.parsers.last_mut().expect("just pushed").1
    }

    /// The subcommand names, in order.
    pub fn subcommand_names(&self) -> Vec<&str> {
        self.subparsers
            .iter()
            .flat_map(|s| s.parsers.iter().map(|(n, _)| n.as_str()))
            .collect()
    }

    // ---------------------------------------------------------------------------------------
    // Parsing
    // ---------------------------------------------------------------------------------------

    /// `parse_args(argv)`.
    pub fn parse_args(&self, argv: &[String], env: &FormatEnv) -> Result<Namespace, ParseError> {
        let (ns, extras) = self.parse_known_args(argv, env)?;
        if !extras.is_empty() {
            return Err(self.error(
                &format!("unrecognized arguments: {}", extras.join(" ")),
                env,
            ));
        }
        Ok(ns)
    }

    /// `parse_known_args(argv)`: the namespace and the strings no argument took.
    pub fn parse_known_args(
        &self,
        argv: &[String],
        env: &FormatEnv,
    ) -> Result<(Namespace, Vec<String>), ParseError> {
        let mut ns = Namespace::default();
        for action in &self.actions {
            if action.kind == Kind::Store {
                ns.set(&action.dest, None);
            }
        }
        if let Some(sub) = &self.subparsers {
            ns.set(&sub.dest, None);
        }
        let mut unrecognized = Vec::new();
        match self.parse_inner(argv, &mut ns, &mut unrecognized, env) {
            Ok(mut extras) => {
                extras.extend(unrecognized);
                Ok((ns, extras))
            }
            Err(Fail::Arg(e)) => Err(self.error(&e.text(), env)),
            Err(Fail::Done(d)) => Err(d),
        }
    }

    /// `error(message)`: raised, or the usage and the message on stderr with status 2.
    fn error(&self, message: &str, env: &FormatEnv) -> ParseError {
        if self.raise_errors {
            return ParseError::Raised(message.to_string());
        }
        ParseError::Exit {
            status: 2,
            stdout: String::new(),
            stderr: format!(
                "{}{}: error: {message}\n",
                self.format_usage(env),
                self.prog
            ),
        }
    }

    /// `format_usage()` (not for a parser with subparsers: positionals are never formatted).
    pub fn format_usage(&self, env: &FormatEnv) -> String {
        assert!(
            self.subparsers.is_none(),
            "usage of positionals is unsupported"
        );
        format::Formatter::new(self, env.columns()).format_usage()
    }

    /// `format_help()` (not for a parser with subparsers).
    pub fn format_help(&self, env: &FormatEnv) -> String {
        assert!(
            self.subparsers.is_none(),
            "help of positionals is unsupported"
        );
        format::Formatter::new(self, env.columns()).format_help()
    }

    /// `_option_string_actions` in insertion order.
    fn option_strings(&self) -> impl Iterator<Item = (&str, usize)> {
        self.actions
            .iter()
            .enumerate()
            .flat_map(|(i, a)| a.option_strings.iter().map(move |s| (s.as_str(), i)))
    }

    fn lookup(&self, s: &str) -> Option<usize> {
        self.option_strings().find(|(o, _)| *o == s).map(|(_, i)| i)
    }

    /// `_get_action_name` of an action.
    fn action_name(&self, i: usize) -> String {
        let a = &self.actions[i];
        a.option_strings.join("/")
    }

    /// `_parse_optional(arg_string)`.
    fn parse_optional(&self, arg: &str) -> Option<Vec<OptionTuple>> {
        if !arg.starts_with('-') {
            return None; // empty, or not a prefix character
        }
        if let Some(i) = self.lookup(arg) {
            return Some(vec![OptionTuple {
                action: Some(i),
                option_string: arg.into(),
                sep: None,
                explicit_arg: None,
            }]);
        }
        if arg.chars().count() == 1 {
            return None;
        }
        let (option_string, explicit) = partition(arg);
        if let Some(explicit) = explicit {
            if let Some(i) = self.lookup(option_string) {
                return Some(vec![OptionTuple {
                    action: Some(i),
                    option_string: option_string.into(),
                    sep: Some("=".into()),
                    explicit_arg: Some(explicit.into()),
                }]);
            }
        }
        let tuples = self.get_option_tuples(arg);
        if !tuples.is_empty() {
            return Some(tuples);
        }
        let has_negative_number_optionals = self.option_strings().any(|(o, _)| looks_negative(o));
        if looks_negative(arg) && !has_negative_number_optionals {
            return None;
        }
        if arg.contains(' ') {
            return None;
        }
        Some(vec![OptionTuple {
            action: None,
            option_string: arg.into(),
            sep: None,
            explicit_arg: None,
        }])
    }

    /// `_get_option_tuples(option_string)`; `s` starts with `-` and has two characters or more.
    fn get_option_tuples(&self, s: &str) -> Vec<OptionTuple> {
        let mut result = Vec::new();
        let (prefix, explicit) = partition(s);
        let (sep, explicit) = match explicit {
            Some(e) => (Some("=".to_string()), Some(e.to_string())),
            None => (None, None),
        };
        if s.chars().nth(1) == Some('-') {
            if self.allow_abbrev {
                for (o, i) in self.option_strings() {
                    if o.starts_with(prefix) {
                        result.push(OptionTuple {
                            action: Some(i),
                            option_string: o.into(),
                            sep: sep.clone(),
                            explicit_arg: explicit.clone(),
                        });
                    }
                }
            }
        } else {
            let cut = s.char_indices().nth(2).map_or(s.len(), |(b, _)| b);
            let (short_prefix, short_explicit) = s.split_at(cut);
            for (o, i) in self.option_strings() {
                if o == short_prefix {
                    result.push(OptionTuple {
                        action: Some(i),
                        option_string: o.into(),
                        sep: Some(String::new()),
                        explicit_arg: Some(short_explicit.into()),
                    });
                } else if self.allow_abbrev && o.starts_with(prefix) {
                    result.push(OptionTuple {
                        action: Some(i),
                        option_string: o.into(),
                        sep: sep.clone(),
                        explicit_arg: explicit.clone(),
                    });
                }
            }
        }
        result
    }

    /// `_match_argument(action, pattern)` for an optional: `([A])` or, for the help action
    /// (`nargs=0`), `([AO]{0})`.
    fn match_argument(&self, i: usize, pattern: &[u8]) -> Result<usize, ArgumentError> {
        match self.actions[i].kind {
            Kind::Help => Ok(0),
            Kind::Store if pattern.first() == Some(&PAT_A) => Ok(1),
            Kind::Store => Err(ArgumentError {
                name: Some(self.action_name(i)),
                message: "expected one argument".into(),
            }),
        }
    }

    /// `_get_value(action, arg_string)` for an optional.
    fn get_value(&self, i: usize, arg: &str) -> Result<ArgValue, ArgumentError> {
        Ok(match self.actions[i].ty {
            ValueType::Str => ArgValue::Str(arg.into()),
            ValueType::Path => ArgValue::Path(arg.into()),
            ValueType::Int => match py_int_from_str(arg) {
                Ok(n) => ArgValue::Int(n),
                Err(_) => {
                    return Err(ArgumentError {
                        name: Some(self.action_name(i)),
                        message: format!("invalid int value: {}", py_repr_str(arg)),
                    })
                }
            },
        })
    }

    fn parse_inner(
        &self,
        args: &[String],
        ns: &mut Namespace,
        unrecognized: &mut Vec<String>,
        env: &FormatEnv,
    ) -> Result<Vec<String>, Fail> {
        // `action_conflicts`: an action's group mates, before and after it.
        let conflicts = |i: usize| -> Vec<usize> {
            match self.actions[i].group {
                None => Vec::new(),
                Some(g) => (0..self.actions.len())
                    .filter(|&j| j != i && self.actions[j].group == Some(g))
                    .collect(),
            }
        };
        // The pattern: `O` an option, `A` an argument, `-` the first `--`.
        let mut option_indices: Vec<Option<Vec<OptionTuple>>> = vec![None; args.len()];
        let mut pattern: Vec<u8> = Vec::with_capacity(args.len());
        let mut i = 0;
        while i < args.len() {
            if args[i] == "--" {
                pattern.push(PAT_DASH);
                pattern.extend(std::iter::repeat_n(PAT_A, args.len() - i - 1));
                break;
            }
            match self.parse_optional(&args[i]) {
                None => pattern.push(PAT_A),
                Some(t) => {
                    option_indices[i] = Some(t);
                    pattern.push(PAT_O);
                }
            }
            i += 1;
        }
        let is_option = |k: usize| option_indices.get(k).is_some_and(Option::is_some);

        let mut seen: Vec<bool> = vec![false; self.actions.len()];
        let mut seen_non_default: Vec<bool> = vec![false; self.actions.len()];
        let mut sub_seen = false;
        let mut extras: Vec<String> = Vec::new();
        let mut positional_left = self.subparsers.is_some();

        // `take_action` for an optional.
        let take_action = |i: usize,
                           values: &[String],
                           ns: &mut Namespace,
                           seen: &mut Vec<bool>,
                           seen_non_default: &mut Vec<bool>|
         -> Result<(), Fail> {
            seen[i] = true;
            let value = match self.actions[i].kind {
                Kind::Store => Some(self.get_value(i, &values[0])?),
                Kind::Help => None,
            };
            seen_non_default[i] = true;
            for c in conflicts(i) {
                if seen_non_default[c] {
                    return Err(ArgumentError {
                        name: Some(self.action_name(i)),
                        message: format!("not allowed with argument {}", self.action_name(c)),
                    }
                    .into());
                }
            }
            match self.actions[i].kind {
                Kind::Store => ns.set(&self.actions[i].dest, value),
                Kind::Help => {
                    return Err(Fail::Done(ParseError::Exit {
                        status: 0,
                        stdout: self.format_help(env),
                        stderr: String::new(),
                    }))
                }
            }
            Ok(())
        };

        // `consume_optional(start_index)`.
        let consume_optional = |start: usize,
                                ns: &mut Namespace,
                                extras: &mut Vec<String>,
                                seen: &mut Vec<bool>,
                                seen_non_default: &mut Vec<bool>|
         -> Result<usize, Fail> {
            let tuples = option_indices[start].as_ref().expect("an option index");
            if tuples.len() > 1 {
                let options: Vec<&str> = tuples.iter().map(|t| t.option_string.as_str()).collect();
                return Err(ArgumentError {
                    name: None,
                    message: format!(
                        "ambiguous option: {} could match {}",
                        args[start],
                        options.join(", ")
                    ),
                }
                .into());
            }
            let OptionTuple {
                action,
                mut option_string,
                mut sep,
                mut explicit_arg,
            } = tuples[0].clone();
            let mut action = action;
            let mut action_tuples: Vec<(usize, Vec<String>)> = Vec::new();
            let stop;
            loop {
                let Some(a) = action else {
                    extras.push(args[start].clone());
                    return Ok(start + 1);
                };
                if let Some(explicit) = explicit_arg.clone() {
                    let arg_count = self.match_argument(a, b"A")?;
                    let second = option_string.chars().nth(1);
                    if arg_count == 0 && second != Some('-') && !explicit.is_empty() {
                        if sep.as_deref().is_some_and(|s| !s.is_empty())
                            || explicit.starts_with('-')
                        {
                            return Err(ArgumentError {
                                name: Some(self.action_name(a)),
                                message: format!(
                                    "ignored explicit argument {}",
                                    py_repr_str(&explicit)
                                ),
                            }
                            .into());
                        }
                        action_tuples.push((a, Vec::new()));
                        let first = explicit.chars().next().expect("non-empty");
                        option_string = format!("-{first}");
                        if let Some(next) = self.lookup(&option_string) {
                            action = Some(next);
                            let rest = &explicit[first.len_utf8()..];
                            if rest.is_empty() {
                                sep = None;
                                explicit_arg = None;
                            } else if let Some(r) = rest.strip_prefix('=') {
                                sep = Some("=".into());
                                explicit_arg = Some(r.into());
                            } else {
                                sep = Some(String::new());
                                explicit_arg = Some(rest.into());
                            }
                        } else {
                            extras.push(format!("-{explicit}"));
                            stop = start + 1;
                            break;
                        }
                    } else if arg_count == 1 {
                        stop = start + 1;
                        action_tuples.push((a, vec![explicit]));
                        break;
                    } else {
                        return Err(ArgumentError {
                            name: Some(self.action_name(a)),
                            message: format!(
                                "ignored explicit argument {}",
                                py_repr_str(&explicit)
                            ),
                        }
                        .into());
                    }
                } else {
                    let from = start + 1;
                    let arg_count = self.match_argument(a, &pattern[from.min(pattern.len())..])?;
                    stop = from + arg_count;
                    action_tuples.push((a, args[from..stop].to_vec()));
                    break;
                }
            }
            for (a, values) in action_tuples {
                take_action(a, &values, ns, seen, seen_non_default)?;
            }
            Ok(stop)
        };

        // `consume_positionals(start_index)`: the only positional is the subparsers action,
        // `nargs=PARSER`, pattern `(-*A[-AO]*)`.
        let consume_positionals = |start: usize,
                                   ns: &mut Namespace,
                                   positional_left: &mut bool,
                                   sub_seen: &mut bool,
                                   unrecognized: &mut Vec<String>|
         -> Result<usize, Fail> {
            if !*positional_left {
                return Ok(start);
            }
            let rest = &pattern[start.min(pattern.len())..];
            let dashes = rest.iter().take_while(|&&c| c == PAT_DASH).count();
            if rest.get(dashes) != Some(&PAT_A) {
                return Ok(start); // no match: no positional consumed
            }
            let mut values: Vec<String> = args[start..].to_vec();
            if rest[0] == PAT_DASH {
                values.remove(0); // the first `--`
            }
            *positional_left = false;
            *sub_seen = true;
            let sub = self.subparsers.as_ref().expect("a subparsers action");
            // `_get_values` for PARSER: `_check_value` of the first value.
            let name = &values[0];
            let Some((_, parser)) = sub.parsers.iter().find(|(n, _)| n == name) else {
                let choices: Vec<String> =
                    sub.parsers.iter().map(|(n, _)| py_repr_str(n)).collect();
                return Err(ArgumentError {
                    name: Some(sub.dest.clone()),
                    message: format!(
                        "invalid choice: {} (choose from {})",
                        py_repr_str(name),
                        choices.join(", ")
                    ),
                }
                .into());
            };
            // `_SubParsersAction.__call__`.
            ns.set(&sub.dest, Some(ArgValue::Str(name.clone())));
            let (sub_ns, sub_extras) = parser
                .parse_known_args(&values[1..], env)
                .map_err(Fail::Done)?;
            for (k, v) in sub_ns.items {
                ns.set(&k, v);
            }
            unrecognized.extend(sub_extras);
            Ok(args.len())
        };

        let max_option_index = (0..args.len()).rev().find(|&k| is_option(k));
        let mut start = 0usize;
        if let Some(max) = max_option_index {
            while start <= max {
                let mut next = start;
                while next <= max && !is_option(next) {
                    next += 1;
                }
                if start != next {
                    let end = consume_positionals(
                        start,
                        ns,
                        &mut positional_left,
                        &mut sub_seen,
                        unrecognized,
                    )?;
                    if end > start {
                        start = end;
                        continue;
                    }
                    start = end;
                }
                if !is_option(start) {
                    extras.extend(args[start..next].iter().cloned());
                    start = next;
                }
                start = consume_optional(start, ns, &mut extras, &mut seen, &mut seen_non_default)?;
            }
        }
        let stop =
            consume_positionals(start, ns, &mut positional_left, &mut sub_seen, unrecognized)?;
        extras.extend(args[stop..].iter().cloned());

        // The required actions, in `_actions` order (the subparsers action is last).
        let mut required: Vec<String> = Vec::new();
        for (i, a) in self.actions.iter().enumerate() {
            if !seen[i] && a.required {
                required.push(self.action_name(i));
            }
        }
        if let Some(sub) = &self.subparsers {
            if !sub_seen && sub.required {
                required.push(sub.dest.clone());
            }
        }
        if !required.is_empty() {
            return Err(ArgumentError {
                name: None,
                message: format!(
                    "the following arguments are required: {}",
                    required.join(", ")
                ),
            }
            .into());
        }
        for (g, group) in self.groups.iter().enumerate() {
            let members: Vec<usize> = (0..self.actions.len())
                .filter(|&i| self.actions[i].group == Some(g))
                .collect();
            if group.required && !members.iter().any(|&i| seen_non_default[i]) {
                let names: Vec<String> = members.iter().map(|&i| self.action_name(i)).collect();
                return Err(ArgumentError {
                    name: None,
                    message: format!("one of the arguments {} is required", names.join(" ")),
                }
                .into());
            }
        }
        Ok(extras)
    }
}

/// The protocol's `_operation_hint(argv)`: the first argv token equal to a subcommand name of
/// `parser`, even when it is an option's value.
pub fn operation_hint<'a>(argv: &'a [String], parser: &ArgumentParser) -> Option<&'a str> {
    let names = parser.subcommand_names();
    argv.iter().map(String::as_str).find(|t| names.contains(t))
}
