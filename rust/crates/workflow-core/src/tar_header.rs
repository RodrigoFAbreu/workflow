//! Numeric, text and checksum fields shared by the tar reader and writer.

pub(crate) const BLOCKSIZE: usize = 512;
pub(crate) const RECORDSIZE: usize = BLOCKSIZE * 20;

pub(crate) fn nts(field: &[u8]) -> &[u8] {
    field.split(|b| *b == 0).next().unwrap_or(&[])
}

pub(crate) fn octal_fits(value: i128, width: usize) -> bool {
    (0..1_i128 << (3 * (width - 1))).contains(&value)
}

pub(crate) fn put_octal(field: &mut [u8], value: i128) {
    let digits = field.len() - 1;
    field[..digits].copy_from_slice(format!("{value:0digits$o}").as_bytes());
}

pub(crate) fn put_text(field: &mut [u8], value: &[u8]) {
    let count = field.len().min(value.len());
    field[..count].copy_from_slice(&value[..count]);
}

pub(crate) fn checksums(header: &[u8]) -> (i128, i128) {
    header[..148].iter().chain(&header[156..]).fold(
        (8 * i128::from(b' '), 8 * i128::from(b' ')),
        |(unsigned, signed), &byte| (unsigned + i128::from(byte), signed + i128::from(byte as i8)),
    )
}

pub(crate) fn padding(size: u64, block: usize) -> usize {
    (block - (size % block as u64) as usize) % block
}

/// `int(text, 8)` after `str.strip()`, an empty text being `0`: `None` is `ValueError`.
fn int_base8(text: &str) -> Option<i128> {
    let t = crate::pyfmt::py_strip(text);
    let t = if t.is_empty() { "0" } else { t };
    let (neg, rest) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let prefix = rest.strip_prefix("0o").or_else(|| rest.strip_prefix("0O"));
    let rest = prefix.map_or(rest, |digits| digits.strip_prefix('_').unwrap_or(digits));
    if rest.is_empty() || rest.starts_with('_') || rest.ends_with('_') || rest.contains("__") {
        return None;
    }
    let mut n: i128 = 0;
    for c in rest.bytes().filter(|b| *b != b'_') {
        if !(b'0'..=b'7').contains(&c) {
            return None;
        }
        n = n.saturating_mul(8).saturating_add(i128::from(c - b'0'));
    }
    Some(if neg { -n } else { n })
}

/// `nti(s)`: a number field, octal text or the base-256 form.
pub(crate) fn number(s: &[u8]) -> Option<i128> {
    if matches!(s.first(), Some(0o200 | 0o377)) {
        let mut n: i128 = 0;
        for b in &s[1..] {
            n = n
                .checked_mul(256)
                .and_then(|x| x.checked_add(i128::from(*b)))
                .unwrap_or(i128::MAX);
        }
        if s[0] == 0o377 {
            let span = 1i128
                .checked_shl(8 * (s.len() as u32 - 1))
                .unwrap_or(i128::MAX);
            n = -(span.saturating_sub(n));
        }
        return Some(n);
    }
    let t = nts(s);
    if !t.is_ascii() {
        return None;
    }
    let text = std::str::from_utf8(t).expect("ascii");
    int_base8(text)
}
