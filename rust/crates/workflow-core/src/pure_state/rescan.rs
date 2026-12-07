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

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    /// SHA-256 over the little-endian code points of every non-surrogate character `f` accepts;
    /// the expected digests were computed with CPython 3.14's `re` (`\w`, `\s`, `\d`).
    fn digest(f: impl Fn(char) -> bool) -> (usize, String) {
        let mut hasher = Sha256::new();
        let mut count = 0;
        for c in (0..=0x10FFFFu32).filter_map(char::from_u32) {
            if f(c) {
                hasher.update(u32::from(c).to_le_bytes());
                count += 1;
            }
        }
        let hex: String = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        (count, hex)
    }

    #[test]
    fn the_character_classes_are_cpythons_over_every_code_point() {
        assert_eq!(
            digest(is_word),
            (
                142_940,
                "8ea98aac5bde7e347b19c1514de3494e1bfa79925994f58f91ca9b9ee43a100f".to_owned()
            )
        );
        assert_eq!(
            digest(is_space),
            (
                29,
                "31e17e445ea8b11d2e6827eaa05036090221b80cb5c0f59b40f9a2b7af9ec497".to_owned()
            )
        );
        assert_eq!(
            digest(crate::pyfmt::is_decimal),
            (
                760,
                "f3cee6abb9cf0533c888172c239c22f27fe627d82e27bd00a08f7b7818d1ca9b".to_owned()
            )
        );
    }

    #[test]
    fn ignorecase_folds_only_the_characters_re_folds() {
        // `re.compile(re.escape(L), re.I)` matches, beyond the letter in both cases, only these
        // (checked against CPython 3.14 over every code point)
        let extra = |l: char| -> Vec<char> {
            match l.to_ascii_lowercase() {
                'i' => vec!['\u{130}', '\u{131}'],
                'k' => vec!['\u{212a}'],
                's' => vec!['\u{17f}'],
                _ => vec![],
            }
        };
        // a character can match an ASCII letter only when its simple lowercase is ASCII or one of
        // the two extra cases `re._casefix` adds for `i` and `s`
        let candidates: Vec<char> = (0..=0x10FFFFu32)
            .filter_map(char::from_u32)
            .filter(|c| {
                let lower = crate::pyfmt::sre_lower(*c);
                lower.is_ascii() || lower == '\u{131}' || lower == '\u{17f}'
            })
            .collect();
        let non_ascii: Vec<char> = candidates
            .iter()
            .copied()
            .filter(|c| !c.is_ascii())
            .collect();
        assert_eq!(non_ascii, vec!['\u{130}', '\u{131}', '\u{17f}', '\u{212a}']);
        for l in ('a'..='z').chain('A'..='Z').chain('0'..='9') {
            for c in &candidates {
                let expected = *c == l.to_ascii_lowercase()
                    || *c == l.to_ascii_uppercase()
                    || extra(l).contains(c);
                assert_eq!(
                    lit_ci(&[*c], 0, &l.to_string()).is_some(),
                    expected,
                    "{l:?} {c:?}"
                );
            }
        }
    }

    #[test]
    fn only_two_non_ascii_characters_lowercase_into_ascii() {
        // the premise of the version-claim sweep's `lower()`: CPython 3.14 gives the same two
        let found: Vec<char> = (0..=0x10FFFFu32)
            .filter_map(char::from_u32)
            .filter(|c| !c.is_ascii() && c.to_lowercase().any(|l| l.is_ascii()))
            .collect();
        assert_eq!(found, vec!['\u{130}', '\u{212a}']);
        assert_eq!(crate::pyfmt::py_lower("\u{130}"), "i\u{307}");
        assert_eq!(crate::pyfmt::py_lower("\u{212a}"), "k");
    }

    #[test]
    fn finditer_skips_what_a_match_consumed() {
        let cs: Vec<char> = "aaaa".chars().collect();
        let found = finditer(&cs, |cs, i| lit(cs, i, "aa"));
        assert_eq!(found, vec![(0, 2), (2, 4)]);
        assert!(boundary(&cs, 0) && boundary(&cs, 4) && !boundary(&cs, 2));
    }
}
