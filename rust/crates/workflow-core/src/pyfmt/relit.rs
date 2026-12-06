//! The pattern `(?<![A-Za-z0-9_-])<literal>(?![A-Za-z0-9_-])` compiled with
//! `re.IGNORECASE`, the one regex shape `validate_user_only_confirmation` builds from
//! `re.escape(text)`: search and `sub` over a `str`, reproducing CPython 3.14's case folding
//! (`_sre.unicode_tolower` on both sides, plus the `re._casefix` extra equivalences) and its
//! zero-width-match rules for an empty literal.

use super::sre_lower;

/// `re._casefix._EXTRA_CASES` of CPython 3.14: a lowercased literal and the other lowercase
/// code points it also matches.
#[rustfmt::skip]
const EXTRA_CASES: &[(u32, &[u32])] = &[
    (0x69, &[0x131]),
    (0x73, &[0x17F]),
    (0xB5, &[0x3BC]),
    (0x131, &[0x69]),
    (0x17F, &[0x73]),
    (0x345, &[0x3B9, 0x1FBE]),
    (0x390, &[0x1FD3]),
    (0x3B0, &[0x1FE3]),
    (0x3B2, &[0x3D0]),
    (0x3B5, &[0x3F5]),
    (0x3B8, &[0x3D1]),
    (0x3B9, &[0x345, 0x1FBE]),
    (0x3BA, &[0x3F0]),
    (0x3BC, &[0xB5]),
    (0x3C0, &[0x3D6]),
    (0x3C1, &[0x3F1]),
    (0x3C2, &[0x3C3]),
    (0x3C3, &[0x3C2]),
    (0x3C6, &[0x3D5]),
    (0x3D0, &[0x3B2]),
    (0x3D1, &[0x3B8]),
    (0x3D5, &[0x3C6]),
    (0x3D6, &[0x3C0]),
    (0x3F0, &[0x3BA]),
    (0x3F1, &[0x3C1]),
    (0x3F5, &[0x3B5]),
    (0x432, &[0x1C80]),
    (0x434, &[0x1C81]),
    (0x43E, &[0x1C82]),
    (0x441, &[0x1C83]),
    (0x442, &[0x1C84, 0x1C85]),
    (0x44A, &[0x1C86]),
    (0x463, &[0x1C87]),
    (0x1C80, &[0x432]),
    (0x1C81, &[0x434]),
    (0x1C82, &[0x43E]),
    (0x1C83, &[0x441]),
    (0x1C84, &[0x442, 0x1C85]),
    (0x1C85, &[0x442, 0x1C84]),
    (0x1C86, &[0x44A]),
    (0x1C87, &[0x463]),
    (0x1C88, &[0xA64B]),
    (0x1E61, &[0x1E9B]),
    (0x1E9B, &[0x1E61]),
    (0x1FBE, &[0x345, 0x3B9]),
    (0x1FD3, &[0x390]),
    (0x1FE3, &[0x3B0]),
    (0xA64B, &[0x1C88]),
    (0xFB05, &[0xFB06]),
    (0xFB06, &[0xFB05]),
];

fn extra_cases(lo: u32) -> &'static [u32] {
    EXTRA_CASES
        .binary_search_by_key(&lo, |&(k, _)| k)
        .map(|i| EXTRA_CASES[i].1)
        .unwrap_or(&[])
}

/// One literal pattern character against one text character under `re.IGNORECASE`.
pub(crate) fn literal_matches(pattern: char, text: char) -> bool {
    let lo = sre_lower(pattern) as u32;
    let t = sre_lower(text) as u32;
    t == lo || extra_cases(lo).contains(&t)
}

/// Whether `c` is in `[A-Za-z0-9_-]` compiled with `re.IGNORECASE`: the class holds the lowercase
/// of each member and their extra cases (`ı` for `i`, `ſ` for `s`), and a text character is
/// tested by its own lowercase.
fn in_id_alphabet(c: char) -> bool {
    let l = sre_lower(c);
    l.is_ascii_lowercase()
        || l.is_ascii_digit()
        || l == '_'
        || l == '-'
        || l == '\u{131}'
        || l == '\u{17f}'
}

/// The end of a match of the token starting at `at`, if there is one.
fn match_at(text: &[char], at: usize, literal: &[char]) -> Option<usize> {
    if at > 0 && in_id_alphabet(text[at - 1]) {
        return None;
    }
    let end = at + literal.len();
    if end > text.len() {
        return None;
    }
    if !literal
        .iter()
        .zip(&text[at..end])
        .all(|(p, t)| literal_matches(*p, *t))
    {
        return None;
    }
    if end < text.len() && in_id_alphabet(text[end]) {
        return None;
    }
    Some(end)
}

/// `re.compile(pattern).search(text) is not None`.
pub fn token_search(text: &str, literal: &str) -> bool {
    let text: Vec<char> = text.chars().collect();
    let literal: Vec<char> = literal.chars().collect();
    (0..=text.len()).any(|at| match_at(&text, at, &literal).is_some())
}

/// `re.compile(rf"(?<![A-Za-z0-9_-]){re.escape(literal)}", re.IGNORECASE).search(text) is not
/// None`: the same literal token with the id-alphabet boundary before it only (the release
/// sentence of `validate_checkpoint_start_release_confirmation`).
pub fn prefix_token_search(text: &str, literal: &str) -> bool {
    let text: Vec<char> = text.chars().collect();
    let literal: Vec<char> = literal.chars().collect();
    (0..=text.len()).any(|at| {
        let end = at + literal.len();
        !(at > 0 && in_id_alphabet(text[at - 1]))
            && end <= text.len()
            && literal
                .iter()
                .zip(&text[at..end])
                .all(|(p, t)| literal_matches(*p, *t))
    })
}

/// `pattern.sub(" ", text, count=count)`; `count == 0` replaces every match.
pub fn token_sub_space(text: &str, literal: &str, count: usize) -> String {
    let text: Vec<char> = text.chars().collect();
    let literal: Vec<char> = literal.chars().collect();
    let mut out = String::new();
    let mut copied = 0; // text[..copied] is in `out`
    let mut start = 0;
    let mut must_advance = false;
    let mut done = 0;
    while count == 0 || done < count {
        let found = (start..=text.len()).find_map(|at| {
            let end = match_at(&text, at, &literal)?;
            (!(must_advance && at == start && end == at)).then_some((at, end))
        });
        let Some((at, end)) = found else { break };
        out.extend(&text[copied..at]);
        out.push(' ');
        copied = end;
        done += 1;
        must_advance = end == at;
        start = end;
        if start > text.len() {
            break;
        }
    }
    out.extend(&text[copied..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_tokens_only() {
        assert!(token_search("approve milestone-8.", "milestone-8"));
        assert!(!token_search("milestone-80", "milestone-8"));
        assert!(!token_search("xmilestone-8", "milestone-8"));
        assert!(token_search("MILESTONE-8 now", "milestone-8"));
    }

    #[test]
    fn case_folding_follows_re() {
        // KELVIN SIGN matches k, U+017F matches s, U+0130 lowers to i
        assert!(token_search("\u{212a} ", "k"));
        assert!(token_search("\u{17f} ", "s"));
        assert!(token_search("\u{130} ", "i"));
        // and they are id-alphabet characters on the boundary
        assert!(!token_search("a\u{17f}", "a"));
        assert!(!token_search("a\u{131}", "a"));
    }

    #[test]
    fn prefix_only_boundary() {
        assert!(prefix_token_search("say hello world", "hello"));
        assert!(prefix_token_search("say HELLOWORLD", "hello"));
        assert!(!prefix_token_search("sayhello", "hello"));
        assert!(!prefix_token_search("say-hello", "hello"));
        assert!(prefix_token_search("", ""));
    }

    #[test]
    fn sub_follows_python_rules() {
        assert_eq!(token_sub_space("a x b x", "x", 0), "a   b  ");
        assert_eq!(token_sub_space("x x", "x", 1), "  x");
        // an empty literal matches at every position that has no id character on either side
        assert_eq!(
            token_sub_space("a  b", "", 0),
            "a  b".replacen("  ", "   ", 1)
        );
        assert_eq!(token_sub_space("", "", 0), " ");
    }
}
