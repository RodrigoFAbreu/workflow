//! CPython 3.14's `textwrap.wrap` with its default options (`expand_tabs`, `tabsize=8`,
//! `replace_whitespace`, `break_long_words`, `break_on_hyphens`, `drop_whitespace`, no
//! `fix_sentence_endings`, no `max_lines`): the part of `textwrap` `argparse.HelpFormatter`
//! calls. Lengths are code points, as Python's `len`.
//!
//! The chunking regex `TextWrapper.wordsep_re` is matched by hand ([`split`]): its classes are
//! `re`'s Unicode `\w` and `\d` (`pyfmt::is_word`, `pyfmt::is_decimal`, generated from Python
//! 3.14), and its lookbehinds look at the whole text, before the match start too.

use crate::pyfmt::{is_decimal, is_word, py_strip};

/// `textwrap._whitespace`: the only characters `textwrap` treats as blanks.
fn is_ws(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0b' | '\x0c' | '\r' | ' ')
}

/// `word_punct = r'[\w!"\'&.,?]'`.
fn is_wp(c: char) -> bool {
    is_word(c) || matches!(c, '!' | '"' | '\'' | '&' | '.' | ',' | '?')
}

/// `letter = r'[^\d\W]'`.
fn is_lt(c: char) -> bool {
    is_word(c) && !is_decimal(c)
}

/// `TextWrapper._munge_whitespace`: `str.expandtabs(8)` (the column restarts after `\n` and
/// `\r`), then every `textwrap._whitespace` character becomes a blank.
fn munge(text: &str, replace_whitespace: bool) -> Vec<char> {
    let mut out = Vec::with_capacity(text.len());
    let mut col = 0usize;
    for c in text.chars() {
        match c {
            '\t' => {
                let n = 8 - col % 8;
                out.extend(std::iter::repeat_n(' ', n));
                col += n;
            }
            '\n' | '\r' => {
                out.push(if replace_whitespace { ' ' } else { c });
                col = 0;
            }
            _ => {
                out.push(if replace_whitespace && is_ws(c) {
                    ' '
                } else {
                    c
                });
                col += 1;
            }
        }
    }
    out
}

/// `wordsep_re.split(text)` without the empty pieces. Every position starts a match (a blank
/// run, an em-dash run, or a lazy run of non-blanks that always ends at the next blank or the
/// end of the text), so the text between matches is always empty and the chunks are the matches.
fn split(t: &[char]) -> Vec<Vec<char>> {
    let n = t.len();
    let at = |i: usize| t.get(i).copied();
    // `(?=-{2,}\w)` at `i`: the run of hyphens is greedy and `\w` never matches `-`.
    let dashes_then_word = |i: usize| {
        let mut q = i;
        while q < n && t[q] == '-' {
            q += 1;
        }
        q - i >= 2 && at(q).is_some_and(is_word)
    };
    let mut chunks = Vec::new();
    let mut p = 0;
    while p < n {
        // `%(ws)s+`
        if is_ws(t[p]) {
            let mut q = p;
            while q < n && is_ws(t[q]) {
                q += 1;
            }
            chunks.push(t[p..q].to_vec());
            p = q;
            continue;
        }
        // `(?<=%(wp)s) -{2,} (?=\w)`
        if p > 0 && is_wp(t[p - 1]) && dashes_then_word(p) {
            let mut q = p;
            while q < n && t[q] == '-' {
                q += 1;
            }
            chunks.push(t[p..q].to_vec());
            p = q;
            continue;
        }
        // `%(nws)s+? (?: hyphenated | end of word | before an em-dash )`
        let mut k = p + 1;
        let end = loop {
            // `-(?: (?<=%(lt)s{2}-) | (?<=%(lt)s-%(lt)s-)) (?= %(lt)s -? %(lt)s)`
            if at(k) == Some('-') {
                let behind = (k >= 2 && is_lt(t[k - 2]) && is_lt(t[k - 1]))
                    || (k >= 3 && is_lt(t[k - 3]) && t[k - 2] == '-' && is_lt(t[k - 1]));
                let ahead = at(k + 1).is_some_and(is_lt)
                    && ((at(k + 2) == Some('-') && at(k + 3).is_some_and(is_lt))
                        || at(k + 2).is_some_and(is_lt));
                if behind && ahead {
                    break k + 1;
                }
            }
            // `(?=%(ws)s|\z)`
            if k == n || is_ws(t[k]) {
                break k;
            }
            // `(?<=%(wp)s) (?=-{2,}\w)`
            if is_wp(t[k - 1]) && dashes_then_word(k) {
                break k;
            }
            k += 1;
        };
        chunks.push(t[p..end].to_vec());
        p = end;
    }
    chunks
}

fn blank(chunk: &[char]) -> bool {
    let s: String = chunk.iter().collect();
    py_strip(&s).is_empty()
}

/// `TextWrapper._handle_long_word`.
fn handle_long_word(
    chunks: &mut Vec<Vec<char>>,
    cur_line: &mut Vec<Vec<char>>,
    cur_len: i64,
    width: i64,
) {
    let space_left = if width < 1 { 1 } else { width - cur_len };
    if space_left > 0 {
        let chunk = chunks.last().expect("a chunk is left").clone();
        let mut end = space_left as usize;
        if chunk.len() > end {
            // `chunk.rfind('-', 0, space_left)`
            let hyphen = chunk[..end].iter().rposition(|&c| c == '-');
            if let Some(h) = hyphen {
                if h > 0 && chunk[..h].iter().any(|&c| c != '-') {
                    end = h + 1;
                }
            }
        }
        let end = end.min(chunk.len());
        cur_line.push(chunk[..end].to_vec());
        *chunks.last_mut().expect("a chunk is left") = chunk[end..].to_vec();
    } else if cur_line.is_empty() {
        cur_line.push(chunks.pop().expect("a chunk is left"));
    }
}

/// `textwrap.wrap(text, width, initial_indent=..., subsequent_indent=...)`.
///
/// Domain: `width` is larger than the length of each indent (otherwise CPython's
/// `_wrap_chunks` can loop for ever on an emptied chunk); the help formatter only calls it with
/// no indent or with a width of at least 11 past it.
pub fn wrap(text: &str, width: i64, initial_indent: &str, subsequent_indent: &str) -> Vec<String> {
    wrap_chunks(
        &munge(text, true),
        width,
        initial_indent,
        subsequent_indent,
        true,
    )
}

/// Wraps with whitespace preserved and tabs expanded to eight-column stops.
pub fn wrap_preserving_whitespace(text: &str, width: i64) -> Vec<String> {
    wrap_chunks(&munge(text, false), width, "", "", false)
}

fn wrap_chunks(
    text: &[char],
    width: i64,
    initial_indent: &str,
    subsequent_indent: &str,
    drop_whitespace: bool,
) -> Vec<String> {
    assert!(
        width > initial_indent.chars().count() as i64
            && width > subsequent_indent.chars().count() as i64,
        "textwrap::wrap needs a width past both indents"
    );
    let mut chunks = split(text);
    chunks.reverse();
    let mut lines: Vec<String> = Vec::new();
    while !chunks.is_empty() {
        let mut cur_line: Vec<Vec<char>> = Vec::new();
        let mut cur_len: i64 = 0;
        let indent = if lines.is_empty() {
            initial_indent
        } else {
            subsequent_indent
        };
        let width = width - indent.chars().count() as i64;
        if drop_whitespace && !lines.is_empty() && blank(chunks.last().expect("non-empty")) {
            chunks.pop();
        }
        while let Some(last) = chunks.last() {
            let l = last.len() as i64;
            if cur_len + l <= width {
                cur_line.push(chunks.pop().expect("non-empty"));
                cur_len += l;
            } else {
                break;
            }
        }
        if chunks.last().is_some_and(|c| c.len() as i64 > width) {
            handle_long_word(&mut chunks, &mut cur_line, cur_len, width);
        }
        // (`cur_len` is not read again: it only matters to `max_lines`.)
        if drop_whitespace && cur_line.last().is_some_and(|c| blank(c)) {
            cur_line.pop();
        }
        if !cur_line.is_empty() {
            let mut line = String::from(indent);
            for c in &cur_line {
                line.extend(c.iter());
            }
            lines.push(line);
        }
    }
    lines
}

/// `textwrap.fill`: the lines of [`wrap`] joined by `\n`.
pub fn fill(text: &str, width: i64, initial_indent: &str, subsequent_indent: &str) -> String {
    wrap(text, width, initial_indent, subsequent_indent).join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunks(text: &str) -> Vec<String> {
        split(&munge(text, true))
            .into_iter()
            .map(|c| c.into_iter().collect())
            .collect()
    }

    #[test]
    fn the_docstring_example_splits_as_cpython() {
        assert_eq!(
            chunks("Look, goof-ball -- use the -b option!"),
            [
                "Look,", " ", "goof-", "ball", " ", "--", " ", "use", " ", "the", " ", "-b", " ",
                "option!"
            ]
        );
    }

    #[test]
    fn em_dashes_and_tabs() {
        assert_eq!(chunks("foo--bar"), ["foo", "--", "bar"]);
        assert_eq!(chunks("a\tb"), ["a", "       ", "b"]);
        assert_eq!(wrap("ab cd", 3, "", ""), ["ab", "cd"]);
    }
}
