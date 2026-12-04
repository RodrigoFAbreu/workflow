//! The value types the generated `constants` module uses (port slice 3a).

/// A `re.compile(pattern, flags)` constant: the pattern text and the flags
/// expression exactly as written in `workflow_state.py` (`""` when none). The
/// crate has no regex engine; matching is ported with the code that uses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PyRegex {
    pub pattern: &'static str,
    pub flags: &'static str,
}

/// A literal value too structured for a plain Rust constant: a tuple, list or
/// set that is not all strings, a dict, or a container holding regexes.
/// `Seq` keeps source order (a set's order is hash-seeded in Python, so only
/// membership is meaningful for one); `Map` keeps insertion order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lit {
    None,
    Bool(bool),
    Int(i64),
    Str(&'static str),
    Bytes(&'static [u8]),
    Seq(&'static [Lit]),
    Map(&'static [(Lit, Lit)]),
    Regex(PyRegex),
}
