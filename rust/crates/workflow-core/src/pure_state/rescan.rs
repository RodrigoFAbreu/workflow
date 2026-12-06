//! The pieces of CPython's `re` that the marker, sweep and plan-check patterns of
//! `workflow_state.py` are built from, over code points (`&[char]`): a literal (exact or
//! under `re.IGNORECASE`), the Unicode `\b`, a greedy run of `\s`, and `finditer`'s
//! non-overlapping scan. Each pattern of the port is matched by hand with these, in the order the
//! `re` engine tries its branches, so a match, its end and the next scan position are Python's.
//! Offsets are code-point offsets, as `str` indexes and `Match.start()` count them.

use crate::pyfmt::relit::literal_matches;
use crate::pyfmt::{is_space, is_word};

/// A pattern's match at one position: the end of the match.
pub(crate) type MatchAt = fn(&[char], usize) -> Option<usize>;

/// `\b` at position `i` of `cs`: exactly one of the neighbours is a `\w` character (a position
/// outside the text counts as non-word).
pub(crate) fn boundary(cs: &[char], i: usize) -> bool {
    let before = i > 0 && is_word(cs[i - 1]);
    let after = i < cs.len() && is_word(cs[i]);
    before != after
}

/// The literal `pat` at `i`, exact; the end of the match.
pub(crate) fn lit(cs: &[char], i: usize, pat: &str) -> Option<usize> {
    let mut j = i;
    for p in pat.chars() {
        if cs.get(j) != Some(&p) {
            return None;
        }
        j += 1;
    }
    Some(j)
}

/// The literal `pat` at `i` under `re.IGNORECASE`; the end of the match.
pub(crate) fn lit_ci(cs: &[char], i: usize, pat: &str) -> Option<usize> {
    let mut j = i;
    for p in pat.chars() {
        if !literal_matches(p, *cs.get(j)?) {
            return None;
        }
        j += 1;
    }
    Some(j)
}

/// The end of the maximal run of characters satisfying `f` from `i` (`X*`, greedy).
pub(crate) fn run(cs: &[char], i: usize, f: impl Fn(char) -> bool) -> usize {
    let mut j = i;
    while j < cs.len() && f(cs[j]) {
        j += 1;
    }
    j
}

/// `\s*`.
pub(crate) fn spaces(cs: &[char], i: usize) -> usize {
    run(cs, i, is_space)
}

/// `finditer(text)` for a pattern whose match at one position is `match_at`: the `(start, end)`
/// of each match, scanning left to right and resuming at the end of the last match (a match is
/// never empty here).
pub(crate) fn finditer(
    cs: &[char],
    match_at: impl Fn(&[char], usize) -> Option<usize>,
) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let mut i = 0;
    while i < cs.len() {
        match match_at(cs, i) {
            Some(end) if end > i => {
                found.push((i, end));
                i = end;
            }
            _ => i += 1,
        }
    }
    found
}

/// `text[start:end]` over code points.
pub(crate) fn slice(cs: &[char], start: usize, end: usize) -> String {
    cs[start.min(cs.len())..end.min(cs.len())].iter().collect()
}
