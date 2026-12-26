//! `argparse.HelpFormatter` of CPython 3.14 for the parsers [`super::ArgumentParser`] can
//! format (optionals, and the one `nargs='?'` positional of slice FG3): `format_usage` and
//! `format_help`, plain or coloured with `_colorize`'s default `Argparse` theme.
//!
//! CPython builds the help from deferred section items; the only state they share is
//! `_action_max_length`, which every `add_argument` raises before anything is formatted, so this
//! port computes it first and then formats the items in order. All lengths are code points, of
//! the text without its colour codes (`_decolor`).

use super::textwrap;
use super::{Action, ArgumentParser, Kind, Nargs};
use crate::pyfmt::{py_strip, py_upper};

/// `HelpFormatter._indent_increment`.
const INDENT_INCREMENT: i64 = 2;
/// `HelpFormatter`'s default `max_help_position`.
const MAX_HELP_POSITION: i64 = 24;

fn len(s: &str) -> i64 {
    s.chars().count() as i64
}

/// `_colorize.theme.argparse`: the default theme's `Argparse` section, or every field empty
/// (`get_theme(force_no_color=True)`).
struct Theme {
    usage: &'static str,
    prog: &'static str,
    heading: &'static str,
    summary_long_option: &'static str,
    summary_short_option: &'static str,
    summary_label: &'static str,
    summary_action: &'static str,
    long_option: &'static str,
    short_option: &'static str,
    label: &'static str,
    action: &'static str,
    reset: &'static str,
}

const COLOURED: Theme = Theme {
    usage: "\x1b[1;34m",
    prog: "\x1b[1;35m",
    heading: "\x1b[1;34m",
    summary_long_option: "\x1b[36m",
    summary_short_option: "\x1b[32m",
    summary_label: "\x1b[33m",
    summary_action: "\x1b[32m",
    long_option: "\x1b[1;36m",
    short_option: "\x1b[1;32m",
    label: "\x1b[1;33m",
    action: "\x1b[1;32m",
    reset: "\x1b[0m",
};

const PLAIN: Theme = Theme {
    usage: "",
    prog: "",
    heading: "",
    summary_long_option: "",
    summary_short_option: "",
    summary_label: "",
    summary_action: "",
    long_option: "",
    short_option: "",
    label: "",
    action: "",
    reset: "",
};

/// `_colorize.ColorCodes`: every attribute of `ANSIColors`, in its class order.
const COLOR_CODES: &[&str] = &[
    "\x1b[0m",
    "\x1b[30m",
    "\x1b[34m",
    "\x1b[36m",
    "\x1b[32m",
    "\x1b[90m",
    "\x1b[35m",
    "\x1b[31m",
    "\x1b[37m",
    "\x1b[33m",
    "\x1b[1m",
    "\x1b[1;30m",
    "\x1b[1;34m",
    "\x1b[1;36m",
    "\x1b[1;32m",
    "\x1b[1;35m",
    "\x1b[1;31m",
    "\x1b[1;37m",
    "\x1b[1;33m",
    "\x1b[94m",
    "\x1b[96m",
    "\x1b[92m",
    "\x1b[95m",
    "\x1b[91m",
    "\x1b[97m",
    "\x1b[93m",
    "\x1b[40m",
    "\x1b[44m",
    "\x1b[46m",
    "\x1b[42m",
    "\x1b[45m",
    "\x1b[41m",
    "\x1b[47m",
    "\x1b[43m",
    "\x1b[100m",
    "\x1b[104m",
    "\x1b[106m",
    "\x1b[102m",
    "\x1b[105m",
    "\x1b[101m",
    "\x1b[107m",
    "\x1b[103m",
];

/// `_colorize.decolor(text)`: every colour code removed, one code after the other. Python
/// iterates a `set`, whose order follows the string hash; the order matters only for a text in
/// which removing one code joins the pieces of another (`\x1b[\x1b[0m1m`), and no text the
/// Workflow parsers format holds an escape character.
fn decolor(text: &str) -> String {
    let mut out = text.to_string();
    for code in COLOR_CODES {
        if out.contains(code) {
            out = out.replace(code, "");
        }
    }
    out
}

fn spaces(n: i64) -> String {
    " ".repeat(n.max(0) as usize)
}

/// `self._whitespace_matcher.sub(' ', text).strip()`: runs of ASCII `\s` (`re.ASCII`: blank,
/// `\t`, `\n`, `\r`, `\f`, `\v`) become one blank, then `str.strip()` (Unicode).
fn collapse(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_ws = false;
    for c in text.chars() {
        if matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c' | '\x0b') {
            if !in_ws {
                out.push(' ');
            }
            in_ws = true;
        } else {
            out.push(c);
            in_ws = false;
        }
    }
    py_strip(&out).to_string()
}

pub(super) struct Formatter<'a> {
    parser: &'a ArgumentParser,
    width: i64,
    max_help_position: i64,
    theme: &'static Theme,
}

impl<'a> Formatter<'a> {
    /// `HelpFormatter(prog)` with `width = shutil.get_terminal_size().columns - 2`.
    pub(super) fn new(parser: &'a ArgumentParser, columns: i64) -> Self {
        let width = columns - 2;
        Formatter {
            parser,
            width,
            max_help_position: MAX_HELP_POSITION.min((width - 20).max(INDENT_INCREMENT * 2)),
            theme: if parser.colorize { &COLOURED } else { &PLAIN },
        }
    }

    /// `_metavar_formatter(action, default)(1)[0]`: the metavar, else `{choice,...}`, else the
    /// default (`dest.upper()` for an optional, `dest` for the positional).
    fn metavar(action: &Action) -> String {
        match (&action.metavar, &action.choices) {
            (Some(m), _) => m.clone(),
            (None, Some(c)) => format!("{{{}}}", c.join(",")),
            (None, None) if action.is_positional() => action.dest.clone(),
            (None, None) => py_upper(&action.dest),
        }
    }

    /// `_format_args(action, default)` of a store action.
    fn format_args(action: &Action) -> String {
        match action.nargs {
            Nargs::One => Self::metavar(action),
            Nargs::Optional => format!("[{}]", Self::metavar(action)),
            Nargs::Plus => {
                let name = Self::metavar(action);
                format!("{name} [{name} ...]")
            }
            Nargs::Exactly(n) => match &action.metavars {
                Some(m) => m.join(" "),
                None => vec![Self::metavar(action); n].join(" "),
            },
        }
    }

    /// `self._decolor(text)`: [`decolor`] when colouring, else the identity (`_identity`).
    fn decolor(&self, text: &str) -> String {
        if self.parser.colorize {
            decolor(text)
        } else {
            text.to_string()
        }
    }

    /// `len(self._decolor(text))`.
    fn dlen(&self, text: &str) -> i64 {
        len(&self.decolor(text))
    }

    /// `_is_long_option`: more than two characters.
    fn is_long(s: &str) -> bool {
        len(s) > 2
    }

    /// `_format_action_invocation`, coloured with the theme.
    fn invocation(&self, action: &Action) -> String {
        let t = self.theme;
        if action.is_positional() {
            // `' '.join(self._metavar_formatter(action, default)(1))`.
            return format!("{}{}{}", t.action, Self::metavar(action), t.reset);
        }
        let names = action
            .option_strings
            .iter()
            .map(|s| {
                let colour = if Self::is_long(s) {
                    t.long_option
                } else {
                    t.short_option
                };
                format!("{colour}{s}{}", t.reset)
            })
            .collect::<Vec<_>>()
            .join(", ");
        match action.kind {
            Kind::Help | Kind::StoreTrue | Kind::Version => names,
            Kind::Store | Kind::Assignments => format!(
                "{names} {}{}{}",
                t.label,
                Self::format_args(action),
                t.reset
            ),
        }
    }

    fn subparser_metavar(&self) -> Option<String> {
        self.parser.subparsers.as_ref().map(|sub| {
            if let Some(metavar) = &sub.metavar {
                return metavar.clone();
            }
            let names: Vec<_> = sub.parsers.iter().map(|(name, _)| name.as_str()).collect();
            format!("{{{}}}", names.join(","))
        })
    }

    /// `_get_actions_usage_parts`: the parts and the index where the positional's begin (the
    /// positional is never in a group).
    fn usage_parts(&self) -> (Vec<String>, usize) {
        let actions = &self.parser.actions;
        // `action_groups`: insertion-ordered action -> group, popped as the parts are built.
        let mut pending: Vec<Option<Option<usize>>> =
            actions.iter().map(|a| Some(a.group)).collect();
        let mut optionals: Vec<(Option<bool>, Vec<usize>)> = Vec::new();
        let positionals: Vec<usize> = (0..actions.len())
            .filter(|&i| actions[i].is_positional())
            .collect();
        for &i in &positionals {
            pending[i] = None;
        }
        for i in 0..actions.len() {
            let Some(group) = pending[i].take() else {
                continue;
            };
            match group {
                Some(g) => {
                    let mut members = vec![i];
                    for (j, a) in actions.iter().enumerate() {
                        if a.group == Some(g) && pending[j].take().is_some() {
                            members.push(j);
                        }
                    }
                    optionals.push((Some(self.parser.groups[g].required), members));
                }
                None => optionals.push((None, vec![i])),
            }
        }
        let t = self.theme;
        let mut parts: Vec<String> = Vec::new();
        for (required, group) in optionals {
            let start = parts.len();
            let in_group = group.len() > 1;
            let required = required == Some(true);
            for &i in &group {
                let action = &actions[i];
                let option_string = &action.option_strings[0];
                let colour = if Self::is_long(option_string) {
                    t.summary_long_option
                } else {
                    t.summary_short_option
                };
                let mut part = match action.kind {
                    Kind::Help | Kind::StoreTrue | Kind::Version => {
                        format!("{colour}{option_string}{}", t.reset)
                    }
                    Kind::Store | Kind::Assignments => format!(
                        "{colour}{option_string} {}{}{}",
                        t.summary_label,
                        Self::format_args(action),
                        t.reset
                    ),
                };
                if !(action.required || required || in_group) {
                    part = format!("[{part}]");
                }
                parts.push(part);
            }
            if in_group {
                parts[start].insert(0, if required { '(' } else { '[' });
                let last = parts.len() - 1;
                for part in &mut parts[start..last] {
                    part.push_str(" |");
                }
                parts[last].push(if required { ')' } else { ']' });
            }
        }
        let pos_start = parts.len();
        for i in positionals {
            parts.push(format!(
                "{}{}{}",
                t.summary_action,
                Self::format_args(&actions[i]),
                t.reset
            ));
        }
        if let Some(metavar) = self.subparser_metavar() {
            parts.push(format!("{}{metavar} ...{}", t.summary_action, t.reset));
        }
        (parts, pos_start)
    }

    /// `_format_usage(None, actions, groups, None)`: `usage: ...` and a blank line.
    fn usage(&self) -> String {
        let t = self.theme;
        let prefix = "usage: ";
        let prog = self.parser.prog.as_str();
        if self.parser.actions.is_empty() {
            return format!(
                "{}{prefix}{}{}{prog}{}\n\n",
                t.usage, t.reset, t.prog, t.reset
            );
        }
        let (parts, pos_start) = self.usage_parts();
        let usage = std::iter::once(prog)
            .chain(parts.iter().map(String::as_str))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let text_width = self.width; // `self._width - self._current_indent`, at indent 0
                                     // `usage.removeprefix(prog)`, then the coloured `prog` in front.
        let finish = |usage: &str| -> String {
            let rest = usage.strip_prefix(prog).unwrap_or(usage);
            format!(
                "{}{prefix}{}{}{prog}{}{rest}\n\n",
                t.usage, t.reset, t.prog, t.reset
            )
        };
        if len(prefix) + self.dlen(&usage) <= text_width {
            return finish(&usage);
        }
        let get_lines = |parts: &[&str], indent: &str, prefix: Option<&str>| -> Vec<String> {
            let mut lines: Vec<String> = Vec::new();
            let mut line: Vec<&str> = Vec::new();
            let indent_length = len(indent);
            let mut line_len = match prefix {
                Some(p) => len(p) - 1,
                None => indent_length - 1,
            };
            for &part in parts {
                let part_len = self.dlen(part);
                if line_len + 1 + part_len > text_width && !line.is_empty() {
                    lines.push(format!("{indent}{}", line.join(" ")));
                    line.clear();
                    line_len = indent_length - 1;
                }
                line.push(part);
                line_len += part_len + 1;
            }
            if !line.is_empty() {
                lines.push(format!("{indent}{}", line.join(" ")));
            }
            if prefix.is_some() {
                lines[0] = lines[0].chars().skip(indent_length as usize).collect();
            }
            lines
        };
        let opt_parts: Vec<&str> = parts[..pos_start].iter().map(String::as_str).collect();
        let pos_parts: Vec<&str> = parts[pos_start..].iter().map(String::as_str).collect();
        let prog_len = self.dlen(prog);
        // `len(prefix) + prog_len <= 0.75 * text_width`, exact in integers.
        let lines = if 4 * (len(prefix) + prog_len) <= 3 * text_width {
            let indent = spaces(len(prefix) + prog_len + 1);
            if !opt_parts.is_empty() {
                let mut all = vec![prog];
                all.extend(&opt_parts);
                let mut lines = get_lines(&all, &indent, Some(prefix));
                lines.extend(get_lines(&pos_parts, &indent, None));
                lines
            } else if !pos_parts.is_empty() {
                let mut all = vec![prog];
                all.extend(&pos_parts);
                get_lines(&all, &indent, Some(prefix))
            } else {
                vec![prog.to_string()]
            }
        } else {
            let indent = spaces(len(prefix));
            let both: Vec<&str> = opt_parts.iter().chain(&pos_parts).copied().collect();
            let mut lines = get_lines(&both, &indent, None);
            if lines.len() > 1 {
                lines = get_lines(&opt_parts, &indent, None);
                lines.extend(get_lines(&pos_parts, &indent, None));
            }
            let mut all = vec![prog.to_string()];
            all.extend(lines);
            all
        };
        finish(&lines.join("\n"))
    }

    /// The subcommands that have a `help=` line, in the order they were added.
    fn summaries(&self) -> impl Iterator<Item = (&str, &str)> {
        let parsers = self.parser.subparsers.iter().flat_map(|s| s.parsers.iter());
        parsers.filter_map(|(name, p)| Some((name.as_str(), p.summary.as_deref()?)))
    }

    /// `_format_text` at indent 0 (the description and the epilog).
    fn text(&self, text: &str) -> String {
        if self.parser.raw_description {
            return format!("{text}\n\n");
        }
        let text_width = self.width.max(11);
        format!(
            "{}\n\n",
            textwrap::fill(&collapse(text), text_width, "", "")
        )
    }

    /// `_format_action` at `current_indent`, of the invocation and `help`.
    fn action(
        &self,
        invocation: String,
        help: Option<&str>,
        current_indent: i64,
        action_max_length: i64,
    ) -> String {
        let help_position = (action_max_length + 2).min(self.max_help_position);
        let help_width = (self.width - help_position).max(11);
        let action_width = help_position - current_indent - 2;
        let plain = self.decolor(&invocation);
        let help = help.filter(|h| !h.is_empty());
        let mut indent_first = 0;
        let header = if help.is_none() {
            format!("{}{invocation}\n", spaces(current_indent))
        } else if len(&plain) <= action_width {
            // `'%*s%-*s  '` over the plain header, then `.replace(plain, coloured)`.
            let pad = spaces(action_width - len(&plain));
            format!("{}{plain}{pad}  ", spaces(current_indent)).replace(&plain, &invocation)
        } else {
            indent_first = help_position;
            format!("{}{invocation}\n", spaces(current_indent))
        };
        let mut out = header.clone();
        match help {
            Some(h) if !py_strip(h).is_empty() => {
                // `_expand_help`: no `%` in the text (checked at build), so the text itself.
                let lines = textwrap::wrap(&collapse(h), help_width, "", "");
                if let Some((first, rest)) = lines.split_first() {
                    out.push_str(&format!("{}{first}\n", spaces(indent_first)));
                    for line in rest {
                        out.push_str(&format!("{}{line}\n", spaces(help_position)));
                    }
                }
            }
            _ => {
                if !header.ends_with('\n') {
                    out.push('\n');
                }
            }
        }
        out
    }

    /// `ArgumentParser.format_usage`.
    pub(super) fn format_usage(&self) -> String {
        finish(self.usage())
    }

    /// `ArgumentParser.format_help`: usage, description, the `positional arguments` section
    /// (the one positional, when there is one) and the `options` section.
    pub(super) fn format_help(&self) -> String {
        let section_indent = INDENT_INCREMENT;
        let subparser_metavar = self.subparser_metavar();
        let action_max_length = self
            .parser
            .actions
            .iter()
            .map(|a| self.dlen(&self.invocation(a)) + section_indent)
            .chain(
                subparser_metavar
                    .iter()
                    .map(|name| len(name) + section_indent),
            )
            .chain(
                self.summaries()
                    .map(|(name, _)| len(name) + 2 * section_indent),
            )
            .max()
            .unwrap_or(0);
        let mut help = self.usage();
        if let Some(d) = &self.parser.description {
            help.push_str(&self.text(d));
        }
        let t = self.theme;
        for (heading, positional) in [("positional arguments", true), ("options", false)] {
            let mut items: String = self
                .parser
                .actions
                .iter()
                .filter(|a| a.is_positional() == positional)
                .map(|a| {
                    let invocation = self.invocation(a);
                    let help = a.help.as_deref();
                    self.action(invocation, help, section_indent, action_max_length)
                })
                .collect();
            if let Some(name) = subparser_metavar.as_ref().filter(|_| positional) {
                items.push_str(&format!("  {}{name}{}\n", t.action, t.reset));
                for (name, help) in self.summaries() {
                    let invocation = format!("{}{name}{}", t.action, t.reset);
                    let indent = 2 * section_indent;
                    items.push_str(&self.action(invocation, Some(help), indent, action_max_length));
                }
            }
            if !items.is_empty() {
                help.push_str(&format!("\n{}{heading}:{}\n{items}\n", t.heading, t.reset));
            }
        }
        if let Some(epilog) = &self.parser.epilog {
            help.push_str(&self.text(epilog));
        }
        finish(help)
    }
}

/// The end of `HelpFormatter.format_help`: `\n\n\n+` becomes `\n\n`, then the text loses its
/// surrounding newlines and gets one.
fn finish(help: String) -> String {
    if help.is_empty() {
        return help;
    }
    let mut out = String::with_capacity(help.len());
    let mut newlines = 0;
    for c in help.chars() {
        if c == '\n' {
            newlines += 1;
            continue;
        }
        out.push_str(&"\n".repeat(newlines.min(2)));
        newlines = 0;
        out.push(c);
    }
    format!("{}\n", out.trim_matches('\n'))
}
