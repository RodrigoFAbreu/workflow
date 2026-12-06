//! Unicode 16.0.0 support the parser needs: identifier classes (PEP 3131),
//! printability, NFKC normalization of identifiers and `\N{...}` name lookup.
//!
//! The data is generated from CPython 3.14's `unicodedata` by
//! `rust/codegen/gen_pyast_tables.py`; the behaviour of each function is the
//! reference interpreter's (checked by `tests/unicode_python.rs`).

use std::sync::OnceLock;

use crate::generated::unicode_tables::{
    JAMO_L, JAMO_T, JAMO_V, NAME_FAMILIES, PRINTABLE, XID_CONTINUE, XID_START,
};

static NORM_BIN: &[u8] = include_bytes!("generated/unicode_norm.bin");
static NAMES_BIN: &[u8] = include_bytes!("generated/unicode_names.bin");

const SBASE: u32 = 0xAC00;
const LBASE: u32 = 0x1100;
const VBASE: u32 = 0x1161;
const TBASE: u32 = 0x11A7;
const LCOUNT: u32 = 19;
const VCOUNT: u32 = 21;
const TCOUNT: u32 = 28;
const NCOUNT: u32 = VCOUNT * TCOUNT;
const SCOUNT: u32 = LCOUNT * NCOUNT;

fn in_ranges(table: &[(u32, u32)], cp: u32) -> bool {
    table
        .binary_search_by(|&(lo, hi)| {
            if hi < cp {
                std::cmp::Ordering::Less
            } else if lo > cp {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

/// `_PyUnicode_IsXidStart`.
pub fn is_xid_start(c: char) -> bool {
    in_ranges(&XID_START, c as u32)
}

/// `_PyUnicode_IsXidContinue`.
pub fn is_xid_continue(c: char) -> bool {
    in_ranges(&XID_CONTINUE, c as u32)
}

/// `Py_UNICODE_ISPRINTABLE` for a code point (`str.isprintable` of one character).
pub fn is_printable(cp: u32) -> bool {
    in_ranges(&PRINTABLE, cp)
}

/// `_PyUnicode_ScanIdentifier`: the index (in characters) of the first character
/// that breaks the identifier rules, or the length when there is none.
pub fn scan_identifier(s: &str) -> usize {
    let mut n = 0;
    for (i, c) in s.chars().enumerate() {
        let ok = if i == 0 {
            is_xid_start(c) || c == '_'
        } else {
            is_xid_continue(c)
        };
        if !ok {
            return i;
        }
        n = i + 1;
    }
    n
}

// ------------------------------------------------------------ normalization

struct Norm {
    /// (cp << 8 | ccc), sorted.
    ccc: Vec<u32>,
    /// (cp, compat << 31 | offset << 8 | len), sorted by cp.
    decomp: Vec<(u32, u32)>,
    data: Vec<u32>,
    /// (first, second, composite), sorted.
    comps: Vec<(u32, u32, u32)>,
}

fn words(bin: &[u8], magic: &[u8; 4]) -> Vec<u32> {
    assert!(
        bin.len() >= 4 && &bin[..4] == magic,
        "corrupt generated table"
    );
    bin[4..]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| u32::from_le_bytes(*c))
        .collect()
}

fn norm() -> &'static Norm {
    static NORM: OnceLock<Norm> = OnceLock::new();
    NORM.get_or_init(|| {
        let w = words(NORM_BIN, b"PYNF");
        let mut i = 0;
        let mut take = |n: usize| {
            let s = w[i..i + n].to_vec();
            i += n;
            s
        };
        let n = take(1)[0] as usize;
        let ccc = take(n);
        let n = take(1)[0] as usize;
        let d = take(2 * n);
        let decomp = d.as_chunks::<2>().0.iter().map(|c| (c[0], c[1])).collect();
        let n = take(1)[0] as usize;
        let data = take(n);
        let n = take(1)[0] as usize;
        let c = take(3 * n);
        let comps = c
            .as_chunks::<3>()
            .0
            .iter()
            .map(|c| (c[0], c[1], c[2]))
            .collect();
        Norm {
            ccc,
            decomp,
            data,
            comps,
        }
    })
}

/// The canonical combining class of a code point (`unicodedata.combining`).
pub fn combining_class(cp: u32) -> u8 {
    let t = &norm().ccc;
    match t.binary_search_by(|&e| (e >> 8).cmp(&cp)) {
        Ok(i) => (t[i] & 0xFF) as u8,
        Err(_) => 0,
    }
}

fn decompose_into(cp: u32, compat: bool, out: &mut Vec<u32>) {
    if (SBASE..SBASE + SCOUNT).contains(&cp) {
        let s = cp - SBASE;
        out.push(LBASE + s / NCOUNT);
        out.push(VBASE + (s % NCOUNT) / TCOUNT);
        let t = s % TCOUNT;
        if t != 0 {
            out.push(TBASE + t);
        }
        return;
    }
    let n = norm();
    if let Ok(i) = n.decomp.binary_search_by(|e| e.0.cmp(&cp)) {
        let info = n.decomp[i].1;
        let is_compat = info >> 31 == 1;
        if !is_compat || compat {
            let off = ((info >> 8) & 0x7F_FFFF) as usize;
            let len = (info & 0xFF) as usize;
            for &part in &n.data[off..off + len] {
                decompose_into(part, compat, out);
            }
            return;
        }
    }
    out.push(cp);
}

fn compose_pair(a: u32, b: u32) -> Option<u32> {
    if (LBASE..LBASE + LCOUNT).contains(&a) && (VBASE..VBASE + VCOUNT).contains(&b) {
        return Some(SBASE + ((a - LBASE) * VCOUNT + (b - VBASE)) * TCOUNT);
    }
    if (SBASE..SBASE + SCOUNT).contains(&a)
        && (a - SBASE).is_multiple_of(TCOUNT)
        && (TBASE + 1..TBASE + TCOUNT).contains(&b)
    {
        return Some(a + (b - TBASE));
    }
    let c = &norm().comps;
    c.binary_search_by(|e| (e.0, e.1).cmp(&(a, b)))
        .ok()
        .map(|i| c[i].2)
}

/// `unicodedata.normalize("NFKC", s)`.
pub fn nfkc(s: &str) -> String {
    if s.is_ascii() {
        return s.to_owned();
    }
    let mut d: Vec<u32> = Vec::with_capacity(s.len());
    for c in s.chars() {
        decompose_into(c as u32, true, &mut d);
    }
    // Canonical ordering: a stable sort of each run of non-starters by class.
    let mut i = 0;
    while i < d.len() {
        if combining_class(d[i]) == 0 {
            i += 1;
            continue;
        }
        let start = i;
        while i < d.len() && combining_class(d[i]) != 0 {
            i += 1;
        }
        d[start..i].sort_by_key(|&cp| combining_class(cp));
    }
    // Canonical composition.
    let mut out: Vec<u32> = Vec::with_capacity(d.len());
    let mut starter: Option<usize> = None;
    // The class of the last character kept after the starter; None when the next
    // character is adjacent to the starter.
    let mut last_class: Option<u8> = None;
    for &cp in &d {
        let class = combining_class(cp);
        if let Some(si) = starter {
            let blocked = last_class.is_some_and(|lc| lc == 0 || lc >= class);
            if !blocked {
                if let Some(comp) = compose_pair(out[si], cp) {
                    out[si] = comp;
                    continue;
                }
            }
        }
        if class == 0 {
            starter = Some(out.len());
            last_class = None;
        } else {
            last_class = Some(class);
        }
        out.push(cp);
    }
    out.into_iter()
        .map(|cp| char::from_u32(cp).unwrap_or('\u{FFFD}'))
        .collect()
}

// ------------------------------------------------------------ names

struct Names {
    count: usize,
    offsets: Vec<u32>,
    area: &'static [u8],
}

fn names() -> &'static Names {
    static NAMES: OnceLock<Names> = OnceLock::new();
    NAMES.get_or_init(|| {
        let b = NAMES_BIN;
        assert!(
            b.len() >= 12 && &b[..4] == b"PYNN",
            "corrupt generated table"
        );
        let rd = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        let count = rd(4) as usize;
        let blocks = rd(8) as usize;
        let offsets = (0..blocks).map(|k| rd(12 + 4 * k)).collect();
        Names {
            count,
            offsets,
            area: &b[12 + 4 * blocks..],
        }
    })
}

/// The entries of one block, decoded: (name, code point).
fn block_entries(n: &Names, block: usize) -> Vec<(Vec<u8>, u32)> {
    let mut out = Vec::with_capacity(16);
    let mut pos = n.offsets[block] as usize;
    let mut prev: Vec<u8> = Vec::new();
    let in_block = (n.count - block * 16).min(16);
    for _ in 0..in_block {
        let shared = n.area[pos] as usize;
        let len = n.area[pos + 1] as usize;
        let mut name = prev[..shared].to_vec();
        name.extend_from_slice(&n.area[pos + 2..pos + 2 + len]);
        let c = &n.area[pos + 2 + len..pos + 5 + len];
        let cp = u32::from(c[0]) | u32::from(c[1]) << 8 | u32::from(c[2]) << 16;
        pos += 5 + len;
        prev.clone_from(&name);
        out.push((name, cp));
    }
    out
}

fn first_name(n: &Names, block: usize) -> &'static [u8] {
    let pos = n.offsets[block] as usize;
    let len = n.area[pos + 1] as usize;
    &n.area[pos + 2..pos + 2 + len]
}

fn lookup_explicit(name: &[u8]) -> Option<u32> {
    let n = names();
    if n.offsets.is_empty() {
        return None;
    }
    // The last block whose first name is <= name.
    let (mut lo, mut hi) = (0usize, n.offsets.len());
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        if first_name(n, mid) <= name {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    block_entries(n, lo)
        .into_iter()
        .find(|(nm, _)| nm.as_slice() == name)
        .map(|(_, cp)| cp)
}

fn lookup_hangul(rest: &[u8]) -> Option<u32> {
    for (l, ls) in JAMO_L.iter().enumerate() {
        let Some(r1) = rest.strip_prefix(ls.as_bytes()) else {
            continue;
        };
        for (v, vs) in JAMO_V.iter().enumerate() {
            let Some(r2) = r1.strip_prefix(vs.as_bytes()) else {
                continue;
            };
            for (t, ts) in JAMO_T.iter().enumerate() {
                if r2 == ts.as_bytes() {
                    return Some(SBASE + ((l as u32) * VCOUNT + v as u32) * TCOUNT + t as u32);
                }
            }
        }
    }
    None
}

fn lookup_family(name: &[u8]) -> Option<u32> {
    for (prefix, ranges) in NAME_FAMILIES.iter() {
        let Some(rest) = name.strip_prefix(prefix.as_bytes()) else {
            continue;
        };
        let Some(hex) = rest.strip_prefix(b"-") else {
            continue;
        };
        if hex.is_empty() || hex.len() > 6 || !hex.iter().all(u8::is_ascii_hexdigit) {
            continue;
        }
        let text = std::str::from_utf8(hex).ok()?;
        let cp = u32::from_str_radix(text, 16).ok()?;
        if format!("{cp:04X}").as_bytes() == hex && in_ranges(ranges, cp) {
            return Some(cp);
        }
    }
    None
}

/// The code point of a character name or name alias, as `\N{...}` in a string
/// literal resolves it (CPython's `_getcode` without named sequences). The match
/// ignores ASCII case.
pub fn lookup_name(name: &[u8]) -> Option<u32> {
    let upper: Vec<u8> = name.iter().map(u8::to_ascii_uppercase).collect();
    if let Some(rest) = upper.strip_prefix(b"HANGUL SYLLABLE ") {
        return lookup_hangul(rest);
    }
    if let Some(cp) = lookup_family(&upper) {
        return Some(cp);
    }
    lookup_explicit(&upper)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_resolve() {
        assert_eq!(lookup_name(b"LATIN SMALL LETTER A"), Some(0x61));
        assert_eq!(lookup_name(b"latin small letter a"), Some(0x61));
        assert_eq!(lookup_name(b"BYTE ORDER MARK"), Some(0xFEFF));
        assert_eq!(lookup_name(b"NOPE"), None);
        assert_eq!(lookup_name(b"HANGUL SYLLABLE GA"), Some(0xAC00));
        assert_eq!(lookup_name(b"hangul syllable ggag"), Some(0xAE4D));
        assert_eq!(lookup_name(b"CJK UNIFIED IDEOGRAPH-4e00"), Some(0x4E00));
        assert_eq!(lookup_name(b"CJK UNIFIED IDEOGRAPH-04E00"), None);
        assert_eq!(lookup_name(b"TANGUT IDEOGRAPH-17000"), Some(0x17000));
        assert_eq!(
            lookup_name(b"LATIN CAPITAL LETTER A WITH MACRON AND GRAVE"),
            None
        );
    }

    #[test]
    fn nfkc_basics() {
        assert_eq!(nfkc("\u{FB01}le"), "file");
        assert_eq!(nfkc("e\u{301}"), "\u{E9}");
        assert_eq!(nfkc("\u{1100}\u{1161}\u{11A8}"), "\u{AC01}");
        assert_eq!(nfkc("abc"), "abc");
    }

    #[test]
    fn identifier_classes() {
        assert_eq!(scan_identifier("abc"), 3);
        assert_eq!(scan_identifier("_x"), 2);
        assert_eq!(scan_identifier("1x"), 0);
        assert_eq!(scan_identifier("a\u{A0}"), 1);
        assert!(!is_printable(0xFEFF));
        assert!(is_printable(0xE9));
    }
}
