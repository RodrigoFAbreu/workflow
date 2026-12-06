//! `argparse.HelpFormatter` of CPython 3.14 for the parsers [`super::ArgumentParser`] can
//! format (optionals only, no colour): `format_usage` and `format_help`.
//!
//! CPython builds the help from deferred section items; the only state they share is
//! `_action_max_length`, which every `add_argument` raises before anything is formatted, so this
//! port computes it first and then formats the items in order. All lengths are code points.

use super::textwrap;
use super::{Action, ArgumentParser, Kind};
use crate::pyfmt::{py_strip, py_upper};

/// `HelpFormatter._indent_increment`.
const INDENT_INCREMENT: i64 = 2;
/// `HelpFormatter`'s default `max_help_position`.
const MAX_HELP_POSITION: i64 = 24;

fn len(s: &str) -> i64 {
    s.chars().count() as i64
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
}

impl<'a> Formatter<'a> {
    /// `HelpFormatter(prog)` with `width = shutil.get_terminal_size().columns - 2`.
    pub(super) fn new(parser: &'a ArgumentParser, columns: i64) -> Self {
        let width = columns - 2;
        Formatter {
            parser,
            width,
            max_help_position: MAX_HELP_POSITION.min((width - 20).max(INDENT_INCREMENT * 2)),
        }
    }

    /// `_format_args` for `nargs=None`: the metavar, else `dest.upper()`.
    fn metavar(action: &Action) -> String {
        match &action.metavar {
            Some(m) => m.clone(),
            None => py_upper(&action.dest),
        }
    }

    /// `_format_action_invocation` of an optional.
    fn invocation(action: &Action) -> String {
        let names = action.option_strings.join(", ");
        match action.kind {
            Kind::Help => names,
            Kind::Store => format!("{names} {}", Self::metavar(action)),
        }
    }

    /// `_get_actions_usage_parts` for optionals (the formatter is never asked for positionals).
    fn usage_parts(&self) -> Vec<String> {
        let actions = &self.parser.actions;
        // `action_groups`: insertion-ordered action -> group, popped as the parts are built.
        let mut pending: Vec<Option<Option<usize>>> =
            actions.iter().map(|a| Some(a.group)).collect();
        let mut optionals: Vec<(Option<bool>, Vec<usize>)> = Vec::new();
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
        let mut parts: Vec<String> = Vec::new();
        for (required, group) in optionals {
            let start = parts.len();
            let in_group = group.len() > 1;
            let required = required == Some(true);
            for &i in &group {
                let action = &actions[i];
                let option_string = &action.option_strings[0];
                let mut part = match action.kind {
                    Kind::Help => option_string.clone(),
                    Kind::Store => format!("{option_string} {}", Self::metavar(action)),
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
        parts
    }

    /// `_format_usage(None, actions, groups, None)`: `usage: ...` and a blank line.
    fn usage(&self) -> String {
        let prefix = "usage: ";
        let prog = self.parser.prog.as_str();
        if self.parser.actions.is_empty() {
            return format!("{prefix}{prog}\n\n");
        }
        let parts = self.usage_parts();
        let usage = std::iter::once(prog)
            .chain(parts.iter().map(String::as_str))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let text_width = self.width; // `self._width - self._current_indent`, at indent 0
        if len(prefix) + len(&usage) <= text_width {
            return format!("{prefix}{usage}\n\n");
        }
        // Every part is an optional's (`pos_start == len(parts)`): `pos_parts` is empty.
        let get_lines = |parts: &[&str], indent: &str, prefix: Option<&str>| -> Vec<String> {
            let mut lines: Vec<String> = Vec::new();
            let mut line: Vec<&str> = Vec::new();
            let indent_length = len(indent);
            let mut line_len = match prefix {
                Some(p) => len(p) - 1,
                None => indent_length - 1,
            };
            for &part in parts {
                let part_len = len(part);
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
        let opt_parts: Vec<&str> = parts.iter().map(String::as_str).collect();
        let prog_len = len(prog);
        // `len(prefix) + prog_len <= 0.75 * text_width`, exact in integers.
        let lines = if 4 * (len(prefix) + prog_len) <= 3 * text_width {
            let indent = spaces(len(prefix) + prog_len + 1);
            if opt_parts.is_empty() {
                vec![prog.to_string()]
            } else {
                let mut all = vec![prog];
                all.extend(&opt_parts);
                get_lines(&all, &indent, Some(prefix))
            }
        } else {
            // With `pos_parts` empty, the re-split of more than one line into
            // `get_lines(opt_parts) + get_lines(pos_parts)` gives the same lines.
            let indent = spaces(len(prefix));
            let mut all = vec![prog.to_string()];
            all.extend(get_lines(&opt_parts, &indent, None));
            all
        };
        // `usage.removeprefix(prog)` then `prog + usage`: the identity, as `usage` starts with
        // `prog` on both branches.
        format!("{prefix}{}\n\n", lines.join("\n"))
    }

    /// `_format_text` at indent 0 (the description).
    fn text(&self, text: &str) -> String {
        let text_width = self.width.max(11);
        format!(
            "{}\n\n",
            textwrap::fill(&collapse(text), text_width, "", "")
        )
    }

    /// `_format_action` at `current_indent`.
    fn action(&self, action: &Action, current_indent: i64, action_max_length: i64) -> String {
        let help_position = (action_max_length + 2).min(self.max_help_position);
        let help_width = (self.width - help_position).max(11);
        let action_width = help_position - current_indent - 2;
        let invocation = Self::invocation(action);
        let help = action.help.as_deref().filter(|h| !h.is_empty());
        let mut indent_first = 0;
        let header = if help.is_none() {
            format!("{}{invocation}\n", spaces(current_indent))
        } else if len(&invocation) <= action_width {
            let pad = spaces(action_width - len(&invocation));
            format!("{}{invocation}{pad}  ", spaces(current_indent))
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
    /// (always empty here) and the `options` section.
    pub(super) fn format_help(&self) -> String {
        let section_indent = INDENT_INCREMENT;
        let action_max_length = self
            .parser
            .actions
            .iter()
            .map(|a| len(&Self::invocation(a)) + section_indent)
            .max()
            .unwrap_or(0);
        let mut help = self.usage();
        if let Some(d) = &self.parser.description {
            help.push_str(&self.text(d));
        }
        let items: String = self
            .parser
            .actions
            .iter()
            .map(|a| self.action(a, section_indent, action_max_length))
            .collect();
        if !items.is_empty() {
            help.push_str(&format!("\noptions:\n{items}\n"));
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
