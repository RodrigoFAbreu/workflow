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

impl Lit {
    /// The decoded JSON value of a literal (a tuple, list or set is a list, a dict an object
    /// with its `str` keys). A regex or bytes literal has no JSON form and panics.
    pub fn to_value(&self) -> serde_json::Value {
        use serde_json::Value;
        match self {
            Lit::None => Value::Null,
            Lit::Bool(b) => Value::Bool(*b),
            Lit::Int(n) => Value::from(*n),
            Lit::Str(s) => Value::String((*s).to_owned()),
            Lit::Seq(items) => Value::Array(items.iter().map(Lit::to_value).collect()),
            Lit::Map(entries) => Value::Object(
                entries
                    .iter()
                    .map(|(k, v)| match k {
                        Lit::Str(k) => ((*k).to_owned(), v.to_value()),
                        other => panic!("a non-str dict key {other:?} has no JSON form"),
                    })
                    .collect(),
            ),
            Lit::Bytes(_) | Lit::Regex(_) => panic!("{self:?} has no JSON form"),
        }
    }
}
