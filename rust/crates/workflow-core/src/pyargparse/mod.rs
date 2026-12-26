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
pub mod os_args;
pub mod textwrap;

use crate::pyfmt::conv::{py_int_from_str, PyInt};
use crate::pyfmt::{is_decimal, py_repr_str};

/// The text of an [`Arg::version`] action, made when the option is used.
#[derive(Clone)]
struct VersionText(std::sync::Arc<dyn Fn() -> String + Send + Sync>);

impl std::fmt::Debug for VersionText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("VersionText")
    }
}

type StringValidator = fn(&str) -> Result<(), &'static str>;

/// A check with a message made for the text it refuses ([`Arg::check`]).
type TextCheck = fn(&str) -> Result<(), String>;

/// How an option that collects assignments reads one, and what it says of a name given twice
/// ([`Arg::assignments`]).
#[derive(Debug, Clone, Copy)]
struct Assignments {
    read: fn(&str) -> Result<(String, String), String>,
    twice: fn(&str) -> String,
}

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
    /// A `store_true` option's value (`False` by default).
    Bool(bool),
    /// The values of an option with an integer `nargs` (a Python `list`).
    List(Vec<ArgValue>),
    /// What a repeated option collected (a Python `dict` of strings), in the order given.
    Map(Vec<(String, String)>),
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
    /// `_StoreAction` (an optional, or the one positional).
    Store,
    /// `_StoreTrueAction` (`nargs=0`, `default=False`).
    StoreTrue,
    /// `_HelpAction` (`-h`/`--help`, added by `add_help=True`).
    Help,
    /// An action that prints a version and exits (`nargs=0`, `dest=SUPPRESS`).
    Version,
    /// A repeated option that collects its values in a dictionary ([`Arg::assignments`]).
    Assignments,
}

/// A store action's `nargs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Nargs {
    /// `nargs=None`: one argument.
    One,
    /// `nargs='?'` (the positional only).
    Optional,
    /// `nargs='+'` (a required positional list).
    Plus,
    /// An integer `nargs` of 1 or more (optionals only): a list of that many values.
    Exactly(usize),
}

/// An optional argument to add: `add_argument(*option_strings, ...)`.
#[derive(Debug, Clone)]
pub struct Arg {
    option_strings: Vec<String>,
    /// The dest of a positional (`add_argument(dest)`); `None` for an optional.
    positional: Option<String>,
    /// An explicit `dest=` of an optional.
    dest: Option<String>,
    /// `default=argparse.SUPPRESS`.
    suppress_default: bool,
    kind: Kind,
    nargs: Nargs,
    ty: ValueType,
    validator: Option<StringValidator>,
    check: Option<TextCheck>,
    assignments: Option<Assignments>,
    required: bool,
    metavar: Option<String>,
    metavars: Option<Vec<String>>,
    choices: Option<Vec<String>>,
    default: Option<String>,
    help: Option<String>,
    version: Option<VersionText>,
}

impl Arg {
    /// `add_argument(*option_strings)`: `action='store'`, `nargs=None`, `default=None`, the
    /// dest inferred from the first long option string (else the first one).
    pub fn new<S: Into<String>>(option_strings: impl IntoIterator<Item = S>) -> Self {
        Arg {
            option_strings: option_strings.into_iter().map(Into::into).collect(),
            positional: None,
            dest: None,
            suppress_default: false,
            kind: Kind::Store,
            nargs: Nargs::One,
            ty: ValueType::Str,
            validator: None,
            check: None,
            assignments: None,
            required: false,
            metavar: None,
            metavars: None,
            choices: None,
            default: None,
            help: None,
            version: None,
        }
    }

    /// `add_argument(dest, nargs="?")`: the one positional a parser may have (slice FG3),
    /// `default=None` unless [`Arg::default`] sets it.
    pub fn optional_positional(dest: impl Into<String>) -> Self {
        let mut a = Arg::new(Vec::<String>::new());
        a.positional = Some(dest.into());
        a.nargs = Nargs::Optional;
        a
    }

    /// One required positional argument.
    pub fn positional(dest: impl Into<String>) -> Self {
        let mut arg = Self::optional_positional(dest);
        arg.nargs = Nargs::One;
        arg.required = true;
        arg
    }

    /// One required positional with a metavar, or a required list when `multiple` is set.
    pub fn positional_with(dest: impl Into<String>, metavar: &str, multiple: bool) -> Self {
        let mut arg = Self::positional(dest).metavar(metavar);
        if multiple {
            arg.nargs = Nargs::Plus;
        }
        arg
    }

    /// Validate a converted string before storing it.
    pub fn validate_string(mut self, check: StringValidator) -> Self {
        self.validator = Some(check);
        self
    }

    /// `type=` a function that refuses some texts with a message of its own
    /// (`argparse.ArgumentTypeError`): the error is `argument <names>: <message>`. The value is
    /// then converted as the argument's type says, so the check decides alone what is refused.
    pub fn check(mut self, check: fn(&str) -> Result<(), String>) -> Self {
        self.check = Some(check);
        self
    }

    /// An option that may be repeated, each time with a `NAME=VALUE` text: `read` splits one or
    /// refuses it with a message (as [`Arg::check`]), and the value is an [`ArgValue::Map`],
    /// `None` when the option is not given. A name given again is refused with what `twice`
    /// says of it.
    pub fn assignments(
        mut self,
        read: fn(&str) -> Result<(String, String), String>,
        twice: fn(&str) -> String,
    ) -> Self {
        self.kind = Kind::Assignments;
        self.assignments = Some(Assignments { read, twice });
        self
    }

    /// `dest=` of an optional: the name in the namespace, and in upper case the value's name in
    /// the help when there is no metavar.
    pub fn dest(mut self, dest: impl Into<String>) -> Self {
        self.dest = Some(dest.into());
        self
    }

    /// `default=argparse.SUPPRESS`: without the option the namespace has no such attribute, so a
    /// subcommand's option leaves the value that an option of the same name before the
    /// subcommand gave.
    pub fn suppress_default(mut self) -> Self {
        self.suppress_default = true;
        self
    }

    /// `action="store_true"`: `nargs=0`, `default=False`, `True` when given.
    pub fn store_true(mut self) -> Self {
        self.kind = Kind::StoreTrue;
        self
    }

    /// An action without a value that prints what `text` gives, and a newline, on stdout and
    /// exits with status 0, at the moment the option is read. `text` is called only then. It
    /// adds nothing to the namespace.
    pub fn version(mut self, text: impl Fn() -> String + Send + Sync + 'static) -> Self {
        self.kind = Kind::Version;
        self.version = Some(VersionText(std::sync::Arc::new(text)));
        self
    }

    /// An integer `nargs=n` (1 or more): the value is a list of `n` strings.
    pub fn nargs(mut self, n: usize) -> Self {
        assert!(n >= 1, "nargs=0 is only store_true's");
        self.nargs = Nargs::Exactly(n);
        self
    }

    /// `metavar=(a, b, ...)`: one metavar per value of an integer `nargs`.
    pub fn metavars<S: Into<String>>(mut self, names: impl IntoIterator<Item = S>) -> Self {
        self.metavars = Some(names.into_iter().map(Into::into).collect());
        self
    }

    /// `choices=[...]` of strings (`type` none).
    pub fn choices<S: Into<String>>(mut self, names: impl IntoIterator<Item = S>) -> Self {
        self.choices = Some(names.into_iter().map(Into::into).collect());
        self
    }

    /// `default=` a string (`type` none): converted by the identity after the parse when the
    /// option was not given, never checked against `choices` (as Python does).
    pub fn default(mut self, value: impl Into<String>) -> Self {
        self.default = Some(value.into());
        self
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
    /// Empty for the positional.
    option_strings: Vec<String>,
    dest: String,
    kind: Kind,
    nargs: Nargs,
    ty: ValueType,
    validator: Option<StringValidator>,
    check: Option<TextCheck>,
    assignments: Option<Assignments>,
    required: bool,
    metavar: Option<String>,
    metavars: Option<Vec<String>>,
    choices: Option<Vec<String>>,
    default: Option<String>,
    help: Option<String>,
    group: Option<usize>,
    version: Option<VersionText>,
    suppress_default: bool,
}

impl Action {
    fn is_positional(&self) -> bool {
        self.option_strings.is_empty()
    }

    /// The namespace value before the parse (`action.default`).
    fn initial(&self) -> Option<ArgValue> {
        match self.kind {
            Kind::StoreTrue => Some(ArgValue::Bool(false)),
            _ => self.default.clone().map(ArgValue::Str),
        }
    }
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
    metavar: Option<String>,
    parsers: Vec<(String, ArgumentParser)>,
}

/// `argparse.ArgumentParser` (or the protocol's `_Parser` with [`ArgumentParser::raise_on_error`]).
#[derive(Debug, Clone)]
pub struct ArgumentParser {
    prog: String,
    description: Option<String>,
    epilog: Option<String>,
    /// `formatter_class=RawDescriptionHelpFormatter`: the description and epilog as written.
    raw_description: bool,
    /// `add_parser(help=)`: the line that lists this subcommand in its parent's help.
    summary: Option<String>,
    allow_abbrev: bool,
    raise_errors: bool,
    usage_error_prefix: Option<&'static str>,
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

impl ParseError {
    /// An overridden `error(message)` that appends a line: after the usage and the message of an
    /// error (status 2), `hint` of the message is written too. Help, a version and a raised
    /// message stay as they are. It serves a parse's errors and [`ArgumentParser::usage_error`]
    /// alike.
    pub fn with_hint(mut self, hint: impl FnOnce(&str) -> String) -> Self {
        if let ParseError::Exit {
            status: 2, stderr, ..
        } = &mut self
        {
            if let Some((_, message)) = stderr.split_once(": error: ") {
                let line = hint(message.strip_suffix('\n').unwrap_or(message));
                stderr.push_str(&line);
            }
        }
        self
    }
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

impl Subparsers {
    /// `_get_action_name` of the subparsers action.
    fn name(&self) -> String {
        self.metavar.clone().unwrap_or_else(|| self.dest.clone())
    }
}

impl ArgumentParser {
    /// `ArgumentParser(prog=prog)`: `add_help=True` (the `-h`/`--help` action first),
    /// `allow_abbrev=True`, errors printed with the usage and exit status 2.
    pub fn new(prog: impl Into<String>) -> Self {
        let mut p = ArgumentParser {
            prog: prog.into(),
            description: None,
            epilog: None,
            raw_description: false,
            summary: None,
            allow_abbrev: true,
            raise_errors: false,
            usage_error_prefix: None,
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
            for s in ["-h", "--help"] {
                self.assert_new_option(s);
            }
            self.actions.insert(
                0,
                Action {
                    option_strings: vec!["-h".into(), "--help".into()],
                    dest: "help".into(),
                    kind: Kind::Help,
                    nargs: Nargs::One,
                    ty: ValueType::Str,
                    validator: None,
                    check: None,
                    assignments: None,
                    required: false,
                    metavar: None,
                    metavars: None,
                    choices: None,
                    default: None,
                    help: Some("show this help message and exit".into()),
                    group: None,
                    version: None,
                    suppress_default: false,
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

    /// Replace the default parser error prefix.
    pub fn usage_error_prefix(mut self, prefix: &'static str) -> Self {
        self.usage_error_prefix = Some(prefix);
        self
    }

    /// Whether the help and usage are coloured: Python's `color=True` (the 3.14 default) and
    /// `_colorize.can_colorize()` at formatting time, which reads the environment and asks
    /// whether stdout is a terminal (for the usage of an error on stderr too). The caller
    /// decides it once, with [`can_colorize_stdout`] for its own process or [`would_colorize`];
    /// the default is `false`, the plain text. The theme is `_colorize`'s default `Argparse`
    /// section.
    pub fn colorize(mut self, on: bool) -> Self {
        self.set_colorize(on);
        self
    }

    fn set_colorize(&mut self, on: bool) {
        self.colorize = on;
        for (_, child) in self.subparsers.iter_mut().flat_map(|s| &mut s.parsers) {
            child.set_colorize(on);
        }
    }

    /// `prog`.
    pub fn prog(&self) -> &str {
        &self.prog
    }

    /// `epilog=` (no `%(prog)` in it).
    pub fn epilog(mut self, text: impl Into<String>) -> Self {
        self.set_epilog(text);
        self
    }

    /// `formatter_class=argparse.RawDescriptionHelpFormatter`.
    pub fn raw_description(mut self) -> Self {
        self.raw_description = true;
        self
    }

    /// `description=` of a parser [`ArgumentParser::add_parser`] made.
    pub fn set_description(&mut self, text: impl Into<String>) -> &mut Self {
        self.description = Some(text.into());
        self
    }

    /// `epilog=` of a parser [`ArgumentParser::add_parser`] made.
    pub fn set_epilog(&mut self, text: impl Into<String>) -> &mut Self {
        self.epilog = Some(text.into());
        self
    }

    /// `add_parser(help=)`: the parent's help lists the subcommand with this line (no `%` in it).
    pub fn set_summary(&mut self, text: impl Into<String>) -> &mut Self {
        let text = text.into();
        assert!(!text.contains('%'), "%-expansion of help is unsupported");
        self.summary = Some(text);
        self
    }

    /// `add_subparsers(metavar=)`, after [`ArgumentParser::add_subparsers`].
    pub fn set_subparsers_metavar(&mut self, metavar: impl Into<String>) -> &mut Self {
        let sub = self
            .subparsers
            .as_mut()
            .expect("add_subparsers comes first");
        sub.metavar = Some(metavar.into());
        self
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
        if let Some(h) = &arg.help {
            assert!(!h.contains('%'), "%-expansion of help is unsupported");
        }
        if arg.default.is_some() || arg.choices.is_some() {
            assert!(
                arg.ty == ValueType::Str && arg.kind == Kind::Store,
                "default= and choices= are supported on a plain store of strings only"
            );
        }
        if let Some(m) = &arg.metavars {
            assert!(
                arg.nargs == Nargs::Exactly(m.len()),
                "length of metavar tuple does not match nargs"
            );
            assert!(arg.metavar.is_none(), "metavar given twice");
        }
        if matches!(arg.kind, Kind::StoreTrue | Kind::Version) {
            assert!(
                arg.nargs == Nargs::One
                    && arg.metavar.is_none()
                    && arg.metavars.is_none()
                    && arg.ty == ValueType::Str
                    && !arg.required,
                "a flag takes no nargs, metavar, type or required"
            );
        }
        assert!(
            !arg.suppress_default || arg.default.is_none(),
            "default given twice"
        );
        if arg.kind == Kind::Assignments {
            assert!(
                arg.nargs == Nargs::One && arg.ty == ValueType::Str,
                "an option of assignments takes one text at a time"
            );
            assert!(
                arg.check.is_none() && arg.validator.is_none(),
                "an option of assignments checks its text when it reads it"
            );
        }
        if let Some(dest) = arg.positional {
            assert!(
                arg.dest.is_none() && !arg.suppress_default && arg.kind == Kind::Store,
                "a positional has no dest=, no suppressed default and no action"
            );
            assert!(
                arg.option_strings.is_empty() && group.is_none(),
                "a positional has no option strings and no group"
            );
            assert!(
                self.subparsers.is_none() && !self.actions.iter().any(Action::is_positional),
                "only one positional is supported, and not with subparsers"
            );
            assert!(
                arg.metavars.is_none()
                    && match arg.nargs {
                        Nargs::Optional => arg.metavar.is_none(),
                        Nargs::One => true,
                        Nargs::Plus => arg.required && arg.default.is_none(),
                        Nargs::Exactly(_) => false,
                    },
                "expected an optional positional, a single value, or a required list without a default"
            );
            self.actions.push(Action {
                option_strings: Vec::new(),
                dest,
                kind: Kind::Store,
                nargs: arg.nargs,
                ty: arg.ty,
                validator: arg.validator,
                check: arg.check,
                assignments: arg.assignments,
                required: arg.required,
                metavar: arg.metavar,
                metavars: None,
                choices: arg.choices,
                default: arg.default,
                help: arg.help,
                group: None,
                version: None,
                suppress_default: false,
            });
            return;
        }
        assert!(
            !arg.option_strings.is_empty(),
            "positionals are unsupported"
        );
        assert!(
            arg.nargs != Nargs::Optional,
            "nargs='?' is supported on the positional only"
        );
        for s in &arg.option_strings {
            self.assert_new_option(s);
        }
        let first_long = arg
            .option_strings
            .iter()
            .find(|s| s.chars().nth(1) == Some('-'))
            .unwrap_or(&arg.option_strings[0]);
        let dest = arg
            .dest
            .unwrap_or_else(|| first_long.trim_start_matches('-').replace('-', "_"));
        assert!(
            !dest.is_empty(),
            "dest= is required for options like {first_long:?}"
        );
        self.actions.push(Action {
            option_strings: arg.option_strings,
            dest,
            kind: arg.kind,
            nargs: arg.nargs,
            ty: arg.ty,
            validator: arg.validator,
            check: arg.check,
            assignments: arg.assignments,
            required: arg.required,
            metavar: arg.metavar,
            metavars: arg.metavars,
            choices: arg.choices,
            default: arg.default,
            help: arg.help,
            group,
            version: arg.version,
            suppress_default: arg.suppress_default,
        });
    }

    /// `add_argument(...)` for an optional, or for the one positional
    /// ([`Arg::optional_positional`]).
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

    /// `add_subparsers(dest=dest, required=required)` with the parser's own class.
    pub fn add_subparsers(&mut self, dest: impl Into<String>, required: bool) -> &mut Self {
        assert!(
            self.subparsers.is_none(),
            "cannot have multiple subparser arguments"
        );
        assert!(
            !self.actions.iter().any(Action::is_positional),
            "subparsers after a positional are unsupported"
        );
        self.subparsers = Some(Subparsers {
            dest: dest.into(),
            required,
            metavar: None,
            parsers: Vec::new(),
        });
        self
    }

    /// `subparsers.add_parser(name)` with this parser's help and error settings.
    /// The child is built in place in the subparser table.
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
        let mut child =
            ArgumentParser::new(prog).add_help(self.actions.iter().any(|a| a.kind == Kind::Help));
        child.raise_errors = self.raise_errors;
        child.usage_error_prefix = self.usage_error_prefix;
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
            if !matches!(action.kind, Kind::Help | Kind::Version) && !action.suppress_default {
                ns.set(&action.dest, action.initial());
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

    /// `parse_args` of the process's arguments, which need not be UTF-8: each is read through
    /// [`os_args::encode`], so a value is read back with [`os_args::decode`], and an error shows
    /// a byte that is not UTF-8 as its surrogate's escape, as Python's stderr does.
    pub fn parse_args_os(
        &self,
        argv: &[std::ffi::OsString],
        env: &FormatEnv,
    ) -> Result<Namespace, ParseError> {
        let argv: Vec<String> = argv.iter().map(|a| os_args::encode(a)).collect();
        self.parse_args(&argv, env).map_err(|error| match error {
            ParseError::Raised(message) => ParseError::Raised(os_args::escaped(&message)),
            ParseError::Exit {
                status,
                stdout,
                stderr,
            } => ParseError::Exit {
                status,
                stdout,
                stderr: os_args::escaped(&stderr),
            },
        })
    }

    /// `parser.error(message)`, for a check a caller makes after the parse.
    pub fn usage_error(&self, message: &str, env: &FormatEnv) -> ParseError {
        self.error(message, env)
    }

    /// `error(message)`: raised, or the usage and the message on stderr with status 2.
    fn error(&self, message: &str, env: &FormatEnv) -> ParseError {
        if self.raise_errors {
            return ParseError::Raised(message.to_string());
        }
        let prefix = self
            .usage_error_prefix
            .map_or_else(|| format!("{}: error: ", self.prog), str::to_owned);
        ParseError::Exit {
            status: 2,
            stdout: String::new(),
            stderr: format!("{}{prefix}{message}\n", self.format_usage(env)),
        }
    }

    /// `format_usage()`.
    pub fn format_usage(&self, env: &FormatEnv) -> String {
        format::Formatter::new(self, env.columns()).format_usage()
    }

    /// `format_help()`.
    pub fn format_help(&self, env: &FormatEnv) -> String {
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

    /// `_get_action_name` of an action: the option strings joined by `/`, or the
    /// positional's dest (it has no metavar).
    fn action_name(&self, i: usize) -> String {
        let a = &self.actions[i];
        if a.is_positional() {
            return a.metavar.clone().unwrap_or_else(|| a.dest.clone());
        }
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

    /// `_match_argument(action, pattern)` for an optional: `([A])` for `nargs=None`,
    /// `([AO]{n})` for an integer `nargs` (an option string is taken as a value), and `()` for
    /// the help and `store_true` actions (`nargs=0`).
    fn match_argument(&self, i: usize, pattern: &[u8]) -> Result<usize, ArgumentError> {
        let a = &self.actions[i];
        if !matches!(a.kind, Kind::Store | Kind::Assignments) {
            return Ok(0);
        }
        let (ok, count) = match a.nargs {
            Nargs::One => (pattern.first() == Some(&PAT_A), 1),
            Nargs::Exactly(n) => (
                pattern.len() >= n && pattern[..n].iter().all(|&c| c != PAT_DASH),
                n,
            ),
            Nargs::Optional | Nargs::Plus => unreachable!("positional nargs"),
        };
        if ok {
            return Ok(count);
        }
        let message = match a.nargs {
            Nargs::Exactly(1) => "expected 1 argument".to_string(),
            Nargs::Exactly(n) => format!("expected {n} arguments"),
            _ => "expected one argument".to_string(),
        };
        Err(ArgumentError {
            name: Some(self.action_name(i)),
            message,
        })
    }

    /// `_check_value(action, value)`: a value outside `choices` is
    /// `invalid choice: %r (choose from %r, %r, ...)`.
    fn check_value(&self, i: usize, value: &str) -> Result<(), ArgumentError> {
        let Some(choices) = &self.actions[i].choices else {
            return Ok(());
        };
        if choices.iter().any(|c| c == value) {
            return Ok(());
        }
        let listed: Vec<String> = choices.iter().map(|c| py_repr_str(c)).collect();
        Err(ArgumentError {
            name: Some(self.action_name(i)),
            message: format!(
                "invalid choice: {} (choose from {})",
                py_repr_str(value),
                listed.join(", ")
            ),
        })
    }

    /// `_get_values(action, arg_strings)` of a store action.
    fn get_values(&self, i: usize, values: &[String]) -> Result<Option<ArgValue>, ArgumentError> {
        let a = &self.actions[i];
        match a.nargs {
            Nargs::Optional if values.is_empty() => {
                // The positional's default: `None`, or a string converted by the identity.
                Ok(a.default.clone().map(ArgValue::Str))
            }
            Nargs::One | Nargs::Optional => {
                let v = self.get_value(i, &values[0])?;
                self.check_value(i, &values[0])?;
                Ok(Some(v))
            }
            Nargs::Exactly(_) | Nargs::Plus => {
                let mut out = Vec::with_capacity(values.len());
                for v in values {
                    out.push(self.get_value(i, v)?);
                }
                for v in values {
                    self.check_value(i, v)?;
                }
                Ok(Some(ArgValue::List(out)))
            }
        }
    }

    /// `_get_value(action, arg_string)` for an optional.
    fn get_value(&self, i: usize, arg: &str) -> Result<ArgValue, ArgumentError> {
        if let Some(check) = self.actions[i].validator {
            check(arg).map_err(|message| ArgumentError {
                name: Some(self.action_name(i)),
                message: message.to_owned(),
            })?;
        }
        if let Some(check) = self.actions[i].check {
            check(arg).map_err(|message| ArgumentError {
                name: Some(self.action_name(i)),
                message,
            })?;
        }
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

    /// `_get_values` and the call of an action that collects assignments, split as Python
    /// splits them: the text is read first, a name given again is refused only when the action
    /// runs.
    fn read_assignment(
        &self,
        i: usize,
        values: &[String],
    ) -> Result<(String, String), ArgumentError> {
        let how = self.actions[i].assignments.expect("an assignments action");
        (how.read)(&values[0]).map_err(|message| ArgumentError {
            name: Some(self.action_name(i)),
            message,
        })
    }

    fn collect_assignment(
        &self,
        i: usize,
        (name, value): (String, String),
        ns: &mut Namespace,
    ) -> Result<(), ArgumentError> {
        let action = &self.actions[i];
        let mut collected = match ns.get(&action.dest) {
            Some(ArgValue::Map(items)) => items.clone(),
            _ => Vec::new(),
        };
        if collected.iter().any(|(given, _)| *given == name) {
            let how = action.assignments.expect("an assignments action");
            return Err(ArgumentError {
                name: Some(self.action_name(i)),
                message: (how.twice)(&name),
            });
        }
        collected.push((name, value));
        ns.set(&action.dest, Some(ArgValue::Map(collected)));
        Ok(())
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
        let positional = self.actions.iter().position(Action::is_positional);
        let mut positional_left = self.subparsers.is_some() || positional.is_some();

        // `take_action` for an optional.
        let take_action = |i: usize,
                           values: &[String],
                           ns: &mut Namespace,
                           seen: &mut Vec<bool>,
                           seen_non_default: &mut Vec<bool>|
         -> Result<(), Fail> {
            seen[i] = true;
            let mut assignment = None;
            let value = match self.actions[i].kind {
                Kind::Store => self.get_values(i, values)?,
                Kind::Assignments => {
                    assignment = Some(self.read_assignment(i, values)?);
                    None
                }
                Kind::StoreTrue => Some(ArgValue::Bool(true)),
                Kind::Help | Kind::Version => None,
            };
            if !self.actions[i].is_positional() || !values.is_empty() {
                seen_non_default[i] = true;
            }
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
                Kind::Store | Kind::StoreTrue => ns.set(&self.actions[i].dest, value),
                Kind::Assignments => {
                    if let Some(assignment) = assignment {
                        self.collect_assignment(i, assignment, ns)?;
                    }
                }
                Kind::Help | Kind::Version => {
                    let stdout = match &self.actions[i].version {
                        Some(version) => format!("{}\n", (version.0)()),
                        None => self.format_help(env),
                    };
                    return Err(Fail::Done(ParseError::Exit {
                        status: 0,
                        stdout,
                        stderr: String::new(),
                    }));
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
        // `nargs=PARSER`, pattern `(-*A[-AO]*)`, or a store action taking one, zero or one,
        // or one or more values.
        let consume_positionals = |start: usize,
                                   ns: &mut Namespace,
                                   positional_left: &mut bool,
                                   sub_seen: &mut bool,
                                   unrecognized: &mut Vec<String>,
                                   seen: &mut Vec<bool>,
                                   seen_non_default: &mut Vec<bool>|
         -> Result<usize, Fail> {
            if !*positional_left {
                return Ok(start);
            }
            let rest = &pattern[start.min(pattern.len())..];
            if let Some(pi) = positional {
                // Match the positional before the next option. A zero-length optional match
                // followed by an option leaves the positional available for later arguments.
                let mut end = rest.iter().take_while(|&&c| c == PAT_DASH).count();
                let action = &self.actions[pi];
                if action.required && rest.get(end) != Some(&PAT_A) {
                    return Ok(start);
                }
                if action.nargs == Nargs::Plus {
                    end = rest.iter().take_while(|&&c| c != PAT_O).count();
                } else {
                    if rest.get(end) == Some(&PAT_A) {
                        end += 1;
                    }
                    end += rest[end..].iter().take_while(|&&c| c == PAT_DASH).count();
                }
                if end == 0 && rest.first() == Some(&PAT_O) {
                    return Ok(start);
                }
                let mut values: Vec<String> = args[start..start + end].to_vec();
                if rest[..end].contains(&PAT_DASH) {
                    let at = values.iter().position(|v| v == "--").expect("the first --");
                    values.remove(at);
                }
                *positional_left = false;
                take_action(pi, &values, ns, seen, seen_non_default)?;
                return Ok(start + end);
            }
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
                    name: Some(sub.name()),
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
                        &mut seen,
                        &mut seen_non_default,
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
        let stop = consume_positionals(
            start,
            ns,
            &mut positional_left,
            &mut sub_seen,
            unrecognized,
            &mut seen,
            &mut seen_non_default,
        )?;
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
                required.push(sub.name());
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
