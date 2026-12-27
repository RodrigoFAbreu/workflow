//! What each of the four shapes finds in the checklist section, and the regions that hold no flows.

use workflow_core::pyfmt::{py_lower, py_strip};

use super::matchers::{self, Fence, Mark, NEVER_FLOWS, REGION_WORDS};

/// How much of a bold `Flow` line that no shape reads is shown.
const UNREAD_FLOW_NAME_CHARS: usize = 40;

/// Lines from the first to before the second.
pub(super) type Span = (usize, usize);

pub(super) fn holds((start, end): Span, line: usize) -> bool {
    start <= line && line < end
}

/// The first `count` characters.
pub(crate) fn cut(text: &str, count: usize) -> &str {
    text.char_indices()
        .nth(count)
        .map_or(text, |(end, _)| &text[..end])
}

/// The lines of a section with what is inside a fence.
#[derive(Debug)]
pub(super) struct Lines<'a> {
    text: &'a [String],
    masked: Vec<bool>,
}

impl<'a> Lines<'a> {
    pub(super) fn new(text: &'a [String]) -> Self {
        let mut masked = Vec::with_capacity(text.len());
        let mut open: Option<Fence> = None;
        for line in text {
            let found = matchers::fence(line);
            masked.push(open.is_some() || found.is_some());
            match (&open, found) {
                (None, found) => open = found,
                (Some(opened), Some(found)) if found.closes(opened) => open = None,
                _ => {}
            }
        }
        Lines { text, masked }
    }

    pub(super) fn len(&self) -> usize {
        self.text.len()
    }

    pub(super) fn get(&self, index: usize) -> &'a str {
        &self.text[index]
    }

    /// The line, unless it is part of a fenced block.
    pub(super) fn open(&self, index: usize) -> Option<&'a str> {
        (!self.masked[index]).then(|| self.get(index))
    }

    pub(super) fn heading(&self, index: usize) -> Option<(usize, &'a str)> {
        self.open(index).and_then(matchers::heading)
    }

    fn is_blank(&self, index: usize) -> bool {
        py_strip(self.get(index)).is_empty()
    }

    /// The first line from `from` on for which `ends` holds, else the end.
    pub(super) fn until(&self, from: usize, ends: impl Fn(usize) -> bool) -> usize {
        (from..self.len())
            .find(|index| ends(*index))
            .unwrap_or(self.len())
    }

    /// The end of a heading's own block.
    pub(super) fn block_end(&self, index: usize, level: usize) -> usize {
        self.until(index + 1, |later| {
            self.heading(later).is_some_and(|(found, _)| found <= level)
        })
    }

    fn text(&self, (start, end): Span) -> String {
        let joined = self.text[start..end].join("\n");
        let kept = joined
            .trim_end_matches(workflow_core::pyfmt::is_space)
            .len();
        joined[..kept].to_owned()
    }
}

/// One item that a shape recognised.
#[derive(Clone, Debug)]
pub(super) struct Item {
    pub label: String,
    pub text: String,
    pub span: Span,
}

/// What one shape finds: its items, and the lines that look like one and are none.
#[derive(Debug, Default)]
pub(super) struct Found {
    pub items: Vec<Item>,
    pub unrecognised: Vec<(usize, String)>,
}

impl Found {
    fn push(&mut self, lines: &Lines, label: &str, span: Span) {
        self.items.push(Item {
            label: label.to_owned(),
            text: lines.text(span),
            span,
        });
    }

    pub(super) fn spans(&self) -> Vec<Span> {
        self.items.iter().map(|item| item.span).collect()
    }
}

/// One data row of a table.
#[derive(Debug)]
pub(super) struct Row {
    pub line: usize,
    pub table: usize,
    /// The first cell.
    pub label: String,
    /// Whether every cell is empty.
    pub blank: bool,
    pub text: String,
}

impl Row {
    pub(super) fn recognised(&self) -> bool {
        matchers::is_label(&self.label)
    }
}

pub(super) fn table_rows(lines: &Lines) -> Vec<Row> {
    let cells_of = |index: usize| lines.open(index).filter(|line| line.contains('|'));
    let mut rows = Vec::new();
    let mut tables = 0;
    let mut index = 1;
    while index < lines.len() {
        let separator = cells_of(index - 1).and(lines.open(index));
        let opens = separator.is_some_and(matchers::is_separator);
        index += 1;
        if !opens {
            continue;
        }
        tables += 1;
        while let Some(line) = (index < lines.len()).then(|| cells_of(index)).flatten() {
            let text = py_strip(line);
            let cells: Vec<&str> = text.trim_matches('|').split('|').map(py_strip).collect();
            rows.push(Row {
                line: index,
                table: tables,
                label: py_strip(cells[0].trim_matches('*')).to_owned(),
                blank: cells.iter().all(|cell| cell.is_empty()),
                text: text.to_owned(),
            });
            index += 1;
        }
    }
    rows
}

/// Whether a bold flow ends at this line: at the next flow or heading, or at a bold line after a
/// blank one that opens a section. A blank line alone does not end it.
fn ends_bold(lines: &Lines, index: usize) -> bool {
    lines.open(index).is_some_and(|line| {
        matchers::bold_label(line).is_some()
            || matchers::heading(line).is_some()
            || (line.starts_with("**")
                && lines.is_blank(index - 1)
                && matchers::is_section_end(line))
    })
}

pub(super) fn paragraphs(lines: &Lines) -> Found {
    let mut found = Found::default();
    for index in 0..lines.len() {
        match lines.open(index).and_then(matchers::bold) {
            Some(Mark::Label(label)) => {
                let end = lines.until(index + 1, |later| ends_bold(lines, later));
                found.push(lines, label, (index, end));
            }
            Some(Mark::Token(token)) if token.contains(|c: char| c.is_ascii_digit()) => {
                found.unrecognised.push((index, token.to_owned()));
            }
            _ => {}
        }
    }
    found
}

/// The bold `Flow` lines that no shape reads, each with the span that a bold flow would have. They
/// never decide: they are only accounted for.
pub(super) fn unread_flow_lines(lines: &Lines) -> Found {
    let mut found = Found::default();
    let flow_line = |index: usize| {
        lines
            .open(index)
            .filter(|line| matchers::is_bold_flow(line))
    };
    for index in 0..lines.len() {
        let Some(line) = flow_line(index).filter(|line| matchers::bold_label(line).is_none())
        else {
            continue;
        };
        let end = lines.until(index + 1, |later| {
            ends_bold(lines, later) || flow_line(later).is_some()
        });
        let name = cut(py_strip(line), UNREAD_FLOW_NAME_CHARS);
        found.push(lines, name, (index, end));
    }
    found
}

fn starts_with_any(title: &str, words: &[&str]) -> bool {
    let title = py_lower(title);
    words.iter().any(|word| title.starts_with(word))
}

pub(super) fn headings(lines: &Lines, section_level: usize) -> Found {
    let mut found = Found::default();
    for index in 0..lines.len() {
        let Some((level, title)) = lines.heading(index).filter(|(l, _)| *l > section_level) else {
            continue;
        };
        let title = py_strip(title);
        if starts_with_any(title, &NEVER_FLOWS) {
            continue;
        }
        let label = match matchers::after_flow_word(title) {
            Some(rest) => {
                let word = Some(matchers::flow_word(rest)).filter(|word| !word.is_empty());
                matchers::flow_label(rest).or(word).unwrap_or("Flow")
            }
            None => match matchers::heading_mark(title) {
                Some(Mark::Label(label)) => label,
                Some(Mark::Token(token)) => {
                    if token.contains(|c: char| c.is_ascii_digit()) {
                        found.unrecognised.push((index, token.to_owned()));
                    }
                    continue;
                }
                None => continue,
            },
        };
        found.push(lines, label, (index, lines.block_end(index, level)));
    }
    found
}

pub(super) fn numbered(lines: &Lines) -> Found {
    // An indented or fenced line belongs to the item, and so does a blank line before one.
    let more =
        |index: usize| lines.open(index).is_none() || lines.get(index).starts_with([' ', '\t']);
    let mut found = Found::default();
    for index in 0..lines.len() {
        match lines.open(index).and_then(matchers::numbered) {
            Some(Mark::Label(label)) => {
                let end = lines.until(index + 1, |later| {
                    let before_more = later + 1 < lines.len() && more(later + 1);
                    !(more(later) || (lines.is_blank(later) && before_more))
                });
                found.push(lines, label, (index, end));
            }
            Some(Mark::Token(token)) if token.starts_with(|c: char| c.is_ascii_digit()) => {
                found.unrecognised.push((index, token.to_owned()));
            }
            _ => {}
        }
    }
    found
}

/// The regions that the checklist marks as not holding flows: below a heading that starts with one
/// of the region words, and from a bold line that opens one up to the next heading, flow header or
/// section.
pub(super) fn nonflow_regions(lines: &Lines, section_level: usize) -> Vec<Span> {
    let mut regions = Vec::new();
    for index in 0..lines.len() {
        if let Some((level, title)) = lines.heading(index) {
            if level > section_level && starts_with_any(py_strip(title), &REGION_WORDS) {
                regions.push((index, lines.block_end(index, level)));
            }
        } else if lines.open(index).is_some_and(matchers::opens_region) {
            let end = lines.until(index + 1, |later| {
                lines.open(later).is_some_and(|line| {
                    matchers::heading(line).is_some()
                        || matchers::is_section_end(line)
                        || matchers::is_bold_flows(line)
                        || matchers::is_bold_flow(line)
                })
            });
            regions.push((index, end));
        }
    }
    regions
}
