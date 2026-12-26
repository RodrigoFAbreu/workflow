//! The regular expressions of the checklist reader and of the host commands, matched by hand as
//! Python's `re` matches them on one line (a line holds no `\n`).
//!
//! A pattern in which the choice between several ends matters gives all of them, in the order in
//! which `re` tries them; the caller takes the first one after which the rest matches. Every other
//! repeat here is followed by a character that it cannot match itself, so it has one end.

use workflow_core::pyfmt::{is_decimal, is_space, is_word, sre_lower};

/// The section and heading names that are never flows.
pub const NEVER_FLOWS: [&str; 4] = ["setup", "flows", "test data", "known limitations"];
/// What opens a region that holds no flows: [`NEVER_FLOWS`] without `flows`.
pub(super) const REGION_WORDS: [&str; 4] =
    ["setup", "test data", "known limitations", "out of scope"];
const OUT_OF_SCOPE: &str = "out of scope";
/// The qualifiers that a flow header may carry without a comma.
pub const QUALIFIERS: [&str; 5] = ["Optional", "Required", "Extra", "Additional", "Conditional"];
const MAX_TOKEN: usize = 24;

fn blank(byte: &u8) -> bool {
    matches!(byte, b' ' | b'\t')
}

/// The end of `[ \t]*` at `at`.
fn blanks(text: &str, at: usize) -> usize {
    at + text.as_bytes()[at..]
        .iter()
        .take_while(|b| blank(b))
        .count()
}

/// The end of `[ \t]+` at `at`.
fn some_blanks(text: &str, at: usize) -> Option<usize> {
    Some(blanks(text, at)).filter(|end| *end > at)
}

fn starts_at(text: &str, at: usize, literal: &str) -> Option<usize> {
    text.as_bytes()[at..]
        .starts_with(literal.as_bytes())
        .then_some(at + literal.len())
}

fn byte_at(text: &str, at: usize) -> Option<u8> {
    text.as_bytes().get(at).copied()
}

fn char_at(text: &str, at: usize) -> Option<char> {
    text[at..].chars().next()
}

/// The end of one `\d` at `at`: any decimal digit of Unicode.
fn digit(text: &str, at: usize) -> Option<usize> {
    let found = char_at(text, at)?;
    is_decimal(found).then_some(at + found.len_utf8())
}

/// The ends of `\d{0,most}` at `at`, the shortest first.
fn digits(text: &str, at: usize, most: usize) -> Vec<usize> {
    let mut ends = vec![at];
    while let Some(end) = digit(text, ends[ends.len() - 1]).filter(|_| ends.len() <= most) {
        ends.push(end);
    }
    ends
}

/// `(?-i:WORD)` under `(?ai:...)`: only the ASCII letters have two cases.
fn ascii_word(text: &str, at: usize, word: &str) -> Option<usize> {
    let end = at + word.len();
    let found = text.as_bytes().get(at..end)?;
    found.eq_ignore_ascii_case(word.as_bytes()).then_some(end)
}

/// A lowercase ASCII word under `re.IGNORECASE`, which also takes the Kelvin sign for `k`, the long
/// s for `s`, and the dotted capital and the dotless small I for `i`.
fn unicode_word(text: &str, at: usize, word: &str) -> Option<usize> {
    let mut found = text[at..].char_indices();
    for wanted in word.chars() {
        let (_, given) = found.next()?;
        let given = sre_lower(given);
        if given != wanted && !matches!((wanted, given), ('i', '\u{131}') | ('s', '\u{17f}')) {
            return None;
        }
    }
    Some(at + found.offset())
}

/// `\b` after a word character that ends at `at`.
fn word_ends(text: &str, at: usize) -> bool {
    !char_at(text, at).is_some_and(is_word)
}

// ------------------------------------------------------------------------------------- the labels

/// `(?:-[A-Za-z][A-Za-z0-9]{0,15})?`
fn push_qualified(text: &str, at: usize, ends: &mut Vec<usize>) {
    let rest = &text.as_bytes()[at..];
    if rest.first() == Some(&b'-') && rest.get(1).is_some_and(u8::is_ascii_alphabetic) {
        let more = rest[2..].iter().take(15);
        let more = more.take_while(|b| b.is_ascii_alphanumeric()).count();
        ends.extend((0..=more).rev().map(|n| at + 2 + n));
    }
    ends.push(at);
}

/// The ends of `\d{1,lead}(?:\.\d{1,2})*[A-Za-z]?` and the qualifier.
fn push_number(text: &str, at: usize, lead: usize, ends: &mut Vec<usize>) {
    for first in digits(text, at, lead).into_iter().skip(1).rev() {
        // Where the dotted parts can stop. A part of one digit that another digit follows is always
        // the last one, so the parts form one chain with such side ends.
        let mut stops = vec![first];
        let mut end = first;
        while byte_at(text, end) == Some(b'.') {
            let part = digits(text, end + 1, 2);
            let Some(last) = part.get(1..).and_then(<[usize]>::last) else {
                break;
            };
            if part.len() == 3 {
                stops.push(part[1]);
            }
            end = *last;
            stops.push(end);
        }
        for stop in stops.into_iter().rev() {
            if byte_at(text, stop).is_some_and(|b| b.is_ascii_alphabetic()) {
                push_qualified(text, stop + 1, ends);
            }
            push_qualified(text, stop, ends);
        }
    }
}

/// The ends of a flow label at `at`.
fn label_ends(text: &str, at: usize) -> Vec<usize> {
    let mut ends = Vec::new();
    if byte_at(text, at).is_some_and(|b| b.is_ascii_alphabetic()) {
        for end in digits(text, at + 1, 2).into_iter().rev() {
            push_qualified(text, end, &mut ends);
        }
    }
    push_number(text, at, 2, &mut ends);
    ends
}

/// The ends of a marker token that is no label: `[A-Za-z0-9.\-]{1,24}`.
fn token_ends(text: &str, at: usize) -> impl Iterator<Item = usize> {
    let found = text.as_bytes()[at..].iter().take(MAX_TOKEN);
    let found = found.take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'));
    (1..=found.count()).rev().map(move |n| at + n)
}

/// Whether the whole of `cell` is a flow label.
pub(crate) fn is_label(cell: &str) -> bool {
    label_ends(cell, 0).contains(&cell.len())
}

/// Whether the whole of `cell` is a label as it was before the digit-led forms: one letter, or one
/// or two digits.
pub(crate) fn is_old_label(cell: &str) -> bool {
    let letter = cell.len() == 1 && cell.as_bytes()[0].is_ascii_alphabetic();
    letter || digits(cell, 0, 2)[1..].contains(&cell.len())
}

/// What a marker names: a flow label, or a token that is none.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Mark<'a> {
    Label(&'a str),
    Token(&'a str),
}

/// The first label, else the first token, at `at` after which `rest` matches.
fn mark<'a>(
    text: &'a str,
    at: usize,
    labels: Vec<usize>,
    tokens: bool,
    rest: impl Fn(usize) -> bool,
) -> Option<Mark<'a>> {
    if let Some(end) = labels.into_iter().find(|end| rest(*end)) {
        return Some(Mark::Label(&text[at..end]));
    }
    let mut ends = token_ends(text, at).filter(|_| tokens);
    ends.find(|end| rest(*end))
        .map(|end| Mark::Token(&text[at..end]))
}

/// `[.):](?!\d)`
fn closing_mark(text: &str, at: usize) -> bool {
    matches!(byte_at(text, at), Some(b'.' | b')' | b':')) && digit(text, at + 1).is_none()
}

// --------------------------------------------------------------------------------- the bold lines

/// The ends of the qualifier before a flow label: up to two words and a comma, or one of
/// [`QUALIFIERS`].
fn qualifier_ends(text: &str) -> impl Iterator<Item = usize> + '_ {
    let word = |at: usize| {
        let found = text.as_bytes()[at..].iter();
        at + found.take_while(|b| b.is_ascii_alphabetic()).count()
    };
    let start = 2;
    let first = word(start);
    let mut end = blanks(text, first);
    if end > first {
        end = blanks(text, word(end));
    }
    let comma = first > start && byte_at(text, end) == Some(b',');
    let with_comma = comma.then(|| blanks(text, end + 1));
    let mut words = QUALIFIERS.iter();
    let known = words.find_map(|w| some_blanks(text, ascii_word(text, start, w)?));
    with_comma.into_iter().chain(known)
}

/// A bold flow header: `**`, an optional qualifier, an optional `Flow`, the label (or, with
/// `tokens`, a token) and its marker.
fn bold_header(line: &str, tokens: bool) -> Option<Mark<'_>> {
    starts_at(line, 0, "**")?;
    for start in qualifier_ends(line).chain([2]) {
        let flow = ascii_word(line, start, "Flow").and_then(|end| some_blanks(line, end));
        for (at, flow) in flow
            .map(|at| (at, true))
            .into_iter()
            .chain([(start, false)])
        {
            let rest = |end: usize| {
                closing_mark(line, end)
                    || (flow && (spaced_dash(line, end) || bold_ends(line, end)))
            };
            if let Some(found) = mark(line, at, label_ends(line, at), tokens, rest) {
                return Some(found);
            }
        }
    }
    None
}

/// `[ \t]+[-\u2013\u2014][ \t]+`
fn spaced_dash(text: &str, at: usize) -> bool {
    some_blanks(text, at)
        .and_then(|at| {
            let dash = char_at(text, at).filter(|c| matches!(c, '-' | '\u{2013}' | '\u{2014}'))?;
            some_blanks(text, at + dash.len_utf8())
        })
        .is_some()
}

/// `\*\*[ \t\r]*$`
fn bold_ends(text: &str, at: usize) -> bool {
    starts_at(text, at, "**").is_some_and(|at| {
        let mut rest = text.as_bytes()[at..].iter();
        rest.all(|b| matches!(b, b' ' | b'\t' | b'\r'))
    })
}

/// The label or the token of a bold line that is spelled as a flow header.
pub(crate) fn bold(line: &str) -> Option<Mark<'_>> {
    bold_header(line, true)
}

/// The label of a bold line that [`bold`] reads as a flow.
pub(crate) fn bold_label(line: &str) -> Option<&str> {
    match bold(line) {
        Some(Mark::Label(label)) => Some(label),
        _ => None,
    }
}

/// Whether a bold line is a flow header when only a label counts.
pub(crate) fn is_bold_labelled(line: &str) -> bool {
    bold_header(line, false).is_some()
}

/// `^\*\*[ \t]*WORD[ \t]*(?:[:.]|\*\*)` for one of `words`.
fn opens(
    line: &str,
    words: impl IntoIterator<Item = &'static str>,
    word: fn(&str, usize, &str) -> Option<usize>,
) -> bool {
    let Some(at) = starts_at(line, 0, "**").map(|at| blanks(line, at)) else {
        return false;
    };
    words.into_iter().any(|wanted| {
        word(line, at, wanted).is_some_and(|end| {
            let end = blanks(line, end);
            matches!(byte_at(line, end), Some(b':' | b'.')) || starts_at(line, end, "**").is_some()
        })
    })
}

/// Whether a bold line after a blank one ends the flow before it: it opens one of the checklist's
/// own sections, or it is a flow header.
pub(crate) fn is_section_end(line: &str) -> bool {
    opens(
        line,
        NEVER_FLOWS.into_iter().chain([OUT_OF_SCOPE]),
        ascii_word,
    ) || is_bold_labelled(line)
}

/// Whether a bold line opens a region that holds no flows.
pub(crate) fn opens_region(line: &str) -> bool {
    opens(line, REGION_WORDS, unicode_word)
}

/// The end of `^\*\*[ \t]*WORD\b` under `re.IGNORECASE`.
fn bold_word(line: &str, word: &str) -> Option<usize> {
    let at = blanks(line, starts_at(line, 0, "**")?);
    unicode_word(line, at, word).filter(|end| word_ends(line, *end))
}

/// Whether the first word of a bold line is `Flow`.
pub(crate) fn is_bold_flow(line: &str) -> bool {
    bold_word(line, "flow").is_some()
}

/// Whether the first word of a bold line is `Flows`.
pub(crate) fn is_bold_flows(line: &str) -> bool {
    bold_word(line, "flows").is_some()
}

/// Whether a line is only `**Flows...**`, with at most a mark after it.
pub(crate) fn is_flows_introducer(line: &str) -> bool {
    let closed = bold_word(line, "flows").and_then(|end| {
        let star = end + line[end..].find('*')?;
        starts_at(line, star, "**")
    });
    closed.is_some_and(|end| {
        let end = blanks(line, end);
        let marked = usize::from(matches!(byte_at(line, end), Some(b':' | b'.')));
        blanks(line, end + marked) == line.len()
    })
}

// ------------------------------------------------------------ headings, items, tables, links, fences

/// The end of ` {0,3}` before anything but a space.
fn indented(line: &str) -> Option<usize> {
    let spaces = line.bytes().take_while(|b| *b == b' ').count();
    (spaces <= 3).then_some(spaces)
}

/// The level and the title of a heading.
pub(crate) fn heading(line: &str) -> Option<(usize, &str)> {
    let at = indented(line)?;
    let level = line[at..].bytes().take_while(|b| *b == b'#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let title = &line[some_blanks(line, at + level)?..];
    let end = |c: char| matches!(c, ' ' | '\t');
    let title = title.trim_end_matches(end).trim_end_matches('#');
    Some((level, title.trim_end_matches(end)))
}

/// The label or the token that a heading's title starts with.
pub(crate) fn heading_mark(title: &str) -> Option<Mark<'_>> {
    mark(title, 0, label_ends(title, 0), true, |end| {
        closing_mark(title, end)
    })
}

/// What follows the word `Flow` at the start of a title.
pub(crate) fn after_flow_word(title: &str) -> Option<&str> {
    let end = starts_at(title, 0, "Flow").filter(|end| word_ends(title, *end))?;
    Some(&title[blanks(title, end)..])
}

/// The whole label at the start of what follows `Flow`.
pub(crate) fn flow_label(rest: &str) -> Option<&str> {
    let ends = |end: usize| byte_at(rest, end).is_none_or(|b| blank(&b));
    let marked = |end: usize| matches!(byte_at(rest, end), Some(b'.' | b')' | b':'));
    let mut labels = label_ends(rest, 0).into_iter();
    let end = labels.find(|end| ends(*end) || (marked(*end) && ends(end + 1)))?;
    Some(&rest[..end])
}

/// `[^ \t.:)]*` at the start of what follows `Flow`.
pub(crate) fn flow_word(rest: &str) -> &str {
    rest.split([' ', '\t', '.', ':', ')'])
        .next()
        .unwrap_or_default()
}

/// The label or the token of a list item that something follows.
pub(crate) fn numbered(line: &str) -> Option<Mark<'_>> {
    let mut labels = Vec::new();
    push_number(line, 0, 3, &mut labels);
    mark(line, 0, labels, true, |end| {
        matches!(byte_at(line, end), Some(b'.' | b')'))
            && some_blanks(line, end + 1)
                .and_then(|at| char_at(line, at))
                .is_some_and(|c| !is_space(c))
    })
}

/// Whether a line separates the header of a table from its rows.
pub(crate) fn is_separator(line: &str) -> bool {
    // `[ \t]*:?-{3,}:?[ \t]*`
    let cell = |at: usize| {
        let at = blanks(line, at);
        let at = starts_at(line, at, ":").unwrap_or(at);
        let dashes = line[at..].bytes().take_while(|b| *b == b'-').count();
        let end = at + dashes;
        let end = starts_at(line, end, ":").unwrap_or(end);
        (dashes >= 3).then(|| blanks(line, end))
    };
    let at = blanks(line, 0);
    let Some(mut at) = cell(starts_at(line, at, "|").unwrap_or(at)) else {
        return false;
    };
    while let Some(bar) = starts_at(line, at, "|") {
        match cell(bar) {
            Some(end) => at = end,
            None => return blanks(line, bar) == line.len(),
        }
    }
    at == line.len()
}

/// The target of a line that is only one link.
pub(crate) fn link_target(content: &str) -> Option<&str> {
    let bullet = matches!(byte_at(content, 0), Some(b'-' | b'*'));
    let at = if bullet { some_blanks(content, 1)? } else { 0 };
    let name = starts_at(content, at, "[")?;
    let open = starts_at(content, name + content[name..].find(']')?, "](")?;
    let target = &content[open..];
    let target = &target[..target.find(|c| c == ')' || is_space(c))?];
    let end = starts_at(content, open + target.len(), ")")?;
    (!target.is_empty() && matches!(&content[end..], "" | ".")).then_some(target)
}

/// A fence line: its character, how many of it, and the text after them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Fence<'a> {
    pub mark: u8,
    pub length: usize,
    pub info: &'a str,
}

impl Fence<'_> {
    /// Whether this line closes the block that `opened` opened.
    pub(super) fn closes(&self, opened: &Fence) -> bool {
        self.mark == opened.mark && self.length >= opened.length && self.info.chars().all(is_space)
    }
}

fn fence_at(line: &str, at: usize) -> Option<Fence<'_>> {
    let mark = byte_at(line, at).filter(|b| matches!(b, b'`' | b'~'))?;
    let length = line[at..].bytes().take_while(|b| *b == mark).count();
    (length >= 3).then(|| Fence {
        mark,
        length,
        info: &line[at + length..],
    })
}

/// The fence line that the reader takes as one.
pub(crate) fn fence(line: &str) -> Option<Fence<'_>> {
    fence_at(line, indented(line)?)
}

/// A fence line at any indentation, also after list markers and `>`.
pub(crate) fn loose_fence(line: &str) -> Option<Fence<'_>> {
    let mut at = blanks(line, 0);
    loop {
        let marker = match byte_at(line, at) {
            Some(b'>') => Some(at + 1),
            Some(b'-' | b'*' | b'+') => Some(at + 1).filter(|end| blanks(line, *end) > *end),
            _ => {
                let number = digits(line, at, 9);
                let end = number[number.len() - 1];
                let closed = matches!(byte_at(line, end), Some(b'.' | b')'));
                (number.len() > 1 && closed && blanks(line, end + 1) > end + 1).then_some(end + 1)
            }
        };
        match marker {
            Some(end) => at = blanks(line, end),
            None => return fence_at(line, at),
        }
    }
}

/// Whether a line is only fence characters.
pub(crate) fn is_only_fence(line: &str) -> bool {
    fence_at(line, 0).is_some_and(|found| found.info.is_empty())
}

/// `(?:exit|return)(?![\w./-])`
pub(crate) fn starts_with_exit(line: &str) -> bool {
    ["exit", "return"].into_iter().any(|word| {
        starts_at(line, 0, word).is_some_and(|end| {
            !char_at(line, end).is_some_and(|c| is_word(c) || matches!(c, '.' | '/' | '-'))
        })
    })
}

/// The command without a last `; echo rc=$?`.
pub(crate) fn without_echo(command: &str) -> &str {
    let end = |c: char| matches!(c, ' ' | '\t');
    let cut = || {
        let rest = command.trim_end_matches(end).strip_suffix("rc=$?")?;
        let rest = rest.strip_suffix(end)?.trim_end_matches(end);
        let rest = rest.strip_suffix("echo")?.trim_end_matches(end);
        rest.strip_suffix(';')
    };
    cut().unwrap_or(command)
}
