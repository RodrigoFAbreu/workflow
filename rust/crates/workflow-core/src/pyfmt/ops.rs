//! Python's behaviour of the operations the ported functions run on decoded JSON
//! values that an agent may have hand-edited: `x.get(k)`, `x[k]`, `iter(x)`,
//! `set`/`dict`/`frozenset` membership and insertion, `<` and `sorted()`. Every
//! failure is the `AttributeError`/`TypeError`/`KeyError` of CPython 3.14 with its
//! exact text (D-011, D-012: the one home of these helpers).

use std::cmp::Ordering;
use std::collections::HashSet;

use serde_json::Value;

use super::{py_eq, py_int, py_repr_str, py_type_name};
use crate::errors::WorkflowError;

fn builtin(class: &'static str, message: impl Into<String>) -> WorkflowError {
    WorkflowError::builtin(class, message)
}

/// `x.get(key)` where `x` must be a dict: any other type is `AttributeError`.
pub fn py_get<'a>(x: &'a Value, key: &str) -> Result<Option<&'a Value>, WorkflowError> {
    match x {
        Value::Object(o) => Ok(o.get(key)),
        other => Err(builtin(
            "AttributeError",
            format!("'{}' object has no attribute 'get'", py_type_name(other)),
        )),
    }
}

/// `x.items()` of a value that must be a dict.
pub fn py_items(x: &Value) -> Result<Vec<(&String, &Value)>, WorkflowError> {
    match x {
        Value::Object(o) => Ok(o.iter().collect()),
        other => Err(builtin(
            "AttributeError",
            format!("'{}' object has no attribute 'items'", py_type_name(other)),
        )),
    }
}

/// `x[key]` for a string `key`: a dict raises `KeyError`, a list, a str, `None`, an int or a
/// bool `TypeError`.
pub fn py_subscript<'a>(x: &'a Value, key: &str) -> Result<&'a Value, WorkflowError> {
    match x {
        Value::Object(o) => o
            .get(key)
            .ok_or_else(|| builtin("KeyError", py_repr_str(key))),
        Value::Array(_) => Err(builtin(
            "TypeError",
            "list indices must be integers or slices, not str",
        )),
        Value::String(_) => Err(builtin(
            "TypeError",
            "string indices must be integers, not 'str'",
        )),
        other => Err(builtin(
            "TypeError",
            format!("'{}' object is not subscriptable", py_type_name(other)),
        )),
    }
}

/// `iter(x)`: list elements, dict keys, str characters; anything else is a `TypeError`.
pub fn py_iter(x: &Value) -> Result<Vec<Value>, WorkflowError> {
    match x {
        Value::Array(a) => Ok(a.clone()),
        Value::Object(o) => Ok(o.keys().map(|k| Value::String(k.clone())).collect()),
        Value::String(t) => Ok(t.chars().map(|c| Value::String(c.to_string())).collect()),
        other => Err(builtin(
            "TypeError",
            format!("'{}' object is not iterable", py_type_name(other)),
        )),
    }
}

/// What a hashable decoded JSON value is to a `set` or a `dict`: `True` and `1` are one key,
/// `-0` and `0` too.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PyKey {
    Null,
    Int(bool, String),
    Str(String),
}

/// Which message an unhashable value gets: a `set` element or a `dict` key (CPython 3.14).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hashing {
    SetElement,
    DictKey,
}

/// The key of `value` in a set or dict; a list or a dict is `TypeError: cannot use ...`.
pub fn py_key(value: &Value, what: Hashing) -> Result<PyKey, WorkflowError> {
    match value {
        Value::Null => Ok(PyKey::Null),
        Value::String(s) => Ok(PyKey::Str(s.clone())),
        Value::Bool(_) | Value::Number(_) => {
            let (neg, digits) = py_int(value).expect("a bool or a number is an int");
            Ok(PyKey::Int(neg, digits))
        }
        Value::Array(_) | Value::Object(_) => {
            let t = py_type_name(value);
            let role = match what {
                Hashing::SetElement => "a set element",
                Hashing::DictKey => "a dict key",
            };
            Err(builtin(
                "TypeError",
                format!("cannot use '{t}' as {role} (unhashable type: '{t}')"),
            ))
        }
    }
}

/// A Python `set` of decoded JSON values: insertion order kept (Python's iteration order is the
/// hash order, which only matters where Python itself is not deterministic).
#[derive(Debug, Default, Clone)]
pub struct PySet {
    index: HashSet<PyKey>,
    items: Vec<Value>,
}

impl PySet {
    pub fn new() -> Self {
        Self::default()
    }

    /// `set(iterable)`: each element is added; an unhashable one raises.
    pub fn of(values: &[Value]) -> Result<Self, WorkflowError> {
        let mut set = Self::new();
        for v in values {
            set.add(v)?;
        }
        Ok(set)
    }

    /// `s.add(value)`: whether it was new.
    pub fn add(&mut self, value: &Value) -> Result<bool, WorkflowError> {
        let key = py_key(value, Hashing::SetElement)?;
        if self.index.insert(key) {
            self.items.push(value.clone());
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// `value in s`.
    pub fn contains(&self, value: &Value) -> Result<bool, WorkflowError> {
        Ok(self.index.contains(&py_key(value, Hashing::SetElement)?))
    }

    /// Membership by an already computed key.
    pub fn contains_key(&self, key: &PyKey) -> bool {
        self.index.contains(key)
    }

    /// The elements, in insertion order.
    pub fn items(&self) -> &[Value] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// `needle in x` for a `str` needle: a dict holds keys, a list elements, a `str` substrings;
/// anything else is `TypeError: argument of type '...' is not a container or iterable`.
pub fn py_contains_str(x: &Value, needle: &str) -> Result<bool, WorkflowError> {
    match x {
        Value::Object(o) => Ok(o.contains_key(needle)),
        Value::Array(a) => Ok(a.iter().any(|v| v.as_str() == Some(needle))),
        Value::String(s) => Ok(s.contains(needle)),
        other => Err(builtin(
            "TypeError",
            format!(
                "argument of type '{}' is not a container or iterable",
                py_type_name(other)
            ),
        )),
    }
}

/// Python's `needle in container` for any decoded `needle`, arguments in the operator's order: a dict
/// holds keys (the needle is hashed first), a list elements (compared with `==`, nothing hashed), a
/// `str` substrings (the needle must be a `str`); anything else is
/// `TypeError: argument of type '...' is not a container or iterable` (CPython 3.14 text).
pub fn py_in(needle: &Value, container: &Value) -> Result<bool, WorkflowError> {
    let x = container;
    match x {
        Value::Object(o) => {
            let key = py_key(needle, Hashing::DictKey)?;
            Ok(matches!(key, PyKey::Str(s) if o.contains_key(&s)))
        }
        Value::Array(a) => Ok(a.iter().any(|v| py_eq(v, needle))),
        Value::String(s) => match needle {
            Value::String(n) => Ok(s.contains(n.as_str())),
            other => Err(builtin(
                "TypeError",
                format!(
                    "'in <string>' requires string as left operand, not {}",
                    py_type_name(other)
                ),
            )),
        },
        other => Err(builtin(
            "TypeError",
            format!(
                "argument of type '{}' is not a container or iterable",
                py_type_name(other)
            ),
        )),
    }
}

/// A Python `dict` of decoded JSON values (`dict(x)` of a hand-edited document): insertion order
/// kept, a key that is already there (`1` and `True` are one key) keeps its first spelling and
/// takes the last value. Held behind `MappingProxyType` by the loaders; only read afterwards.
///
/// `V` is the value type: a decoded JSON value, or (`PyDict<Cls>` of the stage baseline) a nested
/// structure whose dicts keep this one's key rules.
#[derive(Debug, Clone, PartialEq)]
pub struct PyDict<V = Value> {
    entries: Vec<(Value, V)>,
    index: std::collections::HashMap<PyKey, usize>,
}

impl<V> Default for PyDict<V> {
    fn default() -> Self {
        PyDict {
            entries: Vec::new(),
            index: std::collections::HashMap::new(),
        }
    }
}

impl<V> PyDict<V> {
    pub fn new() -> Self {
        Self::default()
    }

    /// `d[key] = value`: an unhashable key is `TypeError`.
    pub fn insert(&mut self, key: &Value, value: V) -> Result<(), WorkflowError> {
        let k = py_key(key, Hashing::DictKey)?;
        match self.index.get(&k) {
            Some(&at) => self.entries[at].1 = value,
            None => {
                self.index.insert(k, self.entries.len());
                self.entries.push((key.clone(), value));
            }
        }
        Ok(())
    }

    /// `d.get(key)`: the value, `None` when absent; an unhashable key is `TypeError`.
    pub fn get(&self, key: &Value) -> Result<Option<&V>, WorkflowError> {
        let k = py_key(key, Hashing::DictKey)?;
        Ok(self.index.get(&k).map(|&at| &self.entries[at].1))
    }

    /// The `(key, value)` pairs in insertion order.
    pub fn items(&self) -> &[(Value, V)] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The keys in insertion order.
    pub fn keys(&self) -> Vec<Value> {
        self.entries.iter().map(|(k, _)| k.clone()).collect()
    }

    /// The `str` keys, in insertion order: what `path in mapping` can ever match.
    pub fn str_keys(&self) -> Vec<&str> {
        self.entries
            .iter()
            .filter_map(|(k, _)| k.as_str())
            .collect()
    }
}

impl PyDict<Value> {
    /// `dict(x)`: a dict is copied; any other value is read as an iterable of two-element
    /// iterables (a list of pairs, a list of two-character strings, a list of two-key dicts), so
    /// every wrong shape raises CPython 3.14's own `TypeError` or `ValueError`.
    pub fn of(x: &Value) -> Result<Self, WorkflowError> {
        let mut out = Self::new();
        if let Value::Object(o) = x {
            for (k, v) in o {
                out.insert(&Value::String(k.clone()), v.clone())?;
            }
            return Ok(out);
        }
        for (n, item) in py_iter(x)?.iter().enumerate() {
            let pair = match item {
                Value::Array(_) | Value::String(_) | Value::Object(_) => py_iter(item)?,
                _ => return Err(builtin("TypeError", "object is not iterable")),
            };
            if pair.len() != 2 {
                return Err(builtin(
                    "ValueError",
                    format!(
                        "dictionary update sequence element #{n} has length {}; 2 is required",
                        pair.len()
                    ),
                ));
            }
            out.insert(&pair[0], pair[1].clone())?;
        }
        Ok(out)
    }
}

fn unsupported_lt(a: &Value, b: &Value) -> WorkflowError {
    builtin(
        "TypeError",
        format!(
            "'<' not supported between instances of '{}' and '{}'",
            py_type_name(a),
            py_type_name(b)
        ),
    )
}

fn cmp_digits(a: &str, b: &str) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

/// `a < b` for decoded JSON values: numbers (bool included) and strings order, lists order
/// lexicographically, everything else is `TypeError`.
pub fn py_lt(a: &Value, b: &Value) -> Result<bool, WorkflowError> {
    if let (Some((an, ad)), Some((bn, bd))) = (py_int(a), py_int(b)) {
        return Ok(match (an, bn) {
            (true, false) => true,
            (false, true) => false,
            (false, false) => cmp_digits(&ad, &bd) == Ordering::Less,
            (true, true) => cmp_digits(&bd, &ad) == Ordering::Less,
        });
    }
    match (a, b) {
        (Value::String(x), Value::String(y)) => Ok(x < y),
        (Value::Array(x), Value::Array(y)) => {
            for (p, q) in x.iter().zip(y) {
                if !py_eq(p, q) {
                    return py_lt(p, q);
                }
            }
            Ok(x.len() < y.len())
        }
        _ => Err(unsupported_lt(a, b)),
    }
}

/// `sorted(items, key=...)` over `(key, payload)` pairs. Below 64 items this is CPython 3.14's
/// `list.sort` exactly (`count_run` with its equal-element handling, then binary insertion; the
/// minimum run is the whole list), so the `TypeError` of an unorderable pair names the same two
/// types. From 64 items on CPython merges runs with galloping (powersort); a plain stable merge sort stands
/// in, which gives the same order for orderable keys and may name different types in the error
/// of an unorderable pair (register entry `DIV-LIST-SORT-GALLOP`).
pub fn py_sort_by_key<T: Clone>(items: Vec<(Value, T)>) -> Result<Vec<(Value, T)>, WorkflowError> {
    py_sort_with(items, &py_lt)
}

/// The same with `lt` as the `<` of the keys, for another type of value.
pub fn py_sort_with<K: Clone, T: Clone, E>(
    items: Vec<(K, T)>,
    lt: &impl Fn(&K, &K) -> Result<bool, E>,
) -> Result<Vec<(K, T)>, E> {
    let n = items.len();
    if n < 2 {
        return Ok(items);
    }
    if n >= 64 {
        return merge_sort(items, lt);
    }
    let mut v = items;
    let run = count_run(&mut v, lt)?;
    for start in run..n {
        let pivot = v[start].clone();
        let (mut lo, mut hi) = (0, start);
        while lo < hi {
            let mid = lo + ((hi - lo) >> 1);
            if lt(&pivot.0, &v[mid].0)? {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        for i in (lo..start).rev() {
            v[i + 1] = v[i].clone();
        }
        v[lo] = pivot;
    }
    Ok(v)
}

/// CPython 3.14's `count_run`: the length of the leading run, ascending or strictly descending
/// (reversed in place, runs of equal elements reversed twice so they keep their order), extended
/// by a naturally increasing suffix.
fn count_run<K, T, E>(
    v: &mut [(K, T)],
    lt: &impl Fn(&K, &K) -> Result<bool, E>,
) -> Result<usize, E> {
    let nrem = v.len();
    let mut n = 1;
    while n < nrem {
        if lt(&v[n].0, &v[n - 1].0)? {
            break;
        }
        n += 1;
    }
    if n == nrem {
        return Ok(n);
    }
    // v[n] is strictly smaller than v[n - 1]
    let mut neq = 0;
    let reverse_last_neq = |v: &mut [(K, T)], n: usize, neq: &mut usize| {
        if *neq > 0 {
            *neq += 1;
            v[n - *neq..n].reverse();
            *neq = 0;
        }
    };
    if n > 1 {
        if lt(&v[0].0, &v[n - 1].0)? {
            return Ok(n);
        }
        neq = n - 1; // the prefix is all equal: it belongs to a descending run
        reverse_last_neq(v, n, &mut neq);
    }
    n += 1;
    while n < nrem {
        if lt(&v[n].0, &v[n - 1].0)? {
            reverse_last_neq(v, n, &mut neq);
        } else if lt(&v[n - 1].0, &v[n].0)? {
            break;
        } else {
            neq += 1;
        }
        n += 1;
    }
    reverse_last_neq(v, n, &mut neq);
    v[..n].reverse();
    while n < nrem {
        if lt(&v[n].0, &v[n - 1].0)? {
            break;
        }
        n += 1;
    }
    Ok(n)
}

fn merge_sort<K: Clone, T: Clone, E>(
    v: Vec<(K, T)>,
    lt: &impl Fn(&K, &K) -> Result<bool, E>,
) -> Result<Vec<(K, T)>, E> {
    if v.len() < 2 {
        return Ok(v);
    }
    let mid = v.len() / 2;
    let right = merge_sort(v[mid..].to_vec(), lt)?;
    let left = merge_sort(v[..mid].to_vec(), lt)?;
    let mut out = Vec::with_capacity(left.len() + right.len());
    let (mut i, mut j) = (0, 0);
    while i < left.len() && j < right.len() {
        if lt(&right[j].0, &left[i].0)? {
            out.push(right[j].clone());
            j += 1;
        } else {
            out.push(left[i].clone());
            i += 1;
        }
    }
    out.extend_from_slice(&left[i..]);
    out.extend_from_slice(&right[j..]);
    Ok(out)
}

/// `sorted(values)`.
pub fn py_sorted(values: &[Value]) -> Result<Vec<Value>, WorkflowError> {
    let keyed = values.iter().map(|v| (v.clone(), ())).collect();
    Ok(py_sort_by_key(keyed)?
        .into_iter()
        .map(|(k, ())| k)
        .collect())
}

/// `int + 1` for an `int` (bool included) given as sign and digits, as sign and digits.
pub fn py_int_plus_one(neg: bool, digits: &str) -> (bool, String) {
    let mut d: Vec<u8> = digits.bytes().collect();
    if !neg {
        let mut i = d.len();
        loop {
            if i == 0 {
                d.insert(0, b'1');
                break;
            }
            i -= 1;
            if d[i] == b'9' {
                d[i] = b'0';
            } else {
                d[i] += 1;
                break;
            }
        }
        return (false, String::from_utf8(d).expect("ASCII digits"));
    }
    // -(n) + 1 = -(n - 1)
    let mut i = d.len();
    while i > 0 {
        i -= 1;
        if d[i] == b'0' {
            d[i] = b'9';
        } else {
            d[i] -= 1;
            break;
        }
    }
    let text = String::from_utf8(d).expect("ASCII digits");
    let trimmed = text.trim_start_matches('0');
    if trimmed.is_empty() {
        (false, "0".to_string())
    } else {
        (true, trimmed.to_string())
    }
}

/// `a > b` for decoded JSON values: `b < a` with the `TypeError` of the pair that cannot be
/// ordered reworded as CPython words a `>` (the operator, and the two types in `a`, `b` order;
/// a list compares its first unequal elements with the same operator).
pub fn py_gt(a: &Value, b: &Value) -> Result<bool, WorkflowError> {
    py_lt(b, a).map_err(|e| {
        let text = e.message();
        let prefix = "'<' not supported between instances of '";
        match text
            .strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix('\''))
            .and_then(|rest| rest.split_once("' and '"))
        {
            Some((first, second)) => builtin(
                "TypeError",
                format!("'>' not supported between instances of '{second}' and '{first}'"),
            ),
            None => e,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn subscript_and_get_texts() {
        assert_eq!(
            py_subscript(&json!({}), "path").unwrap_err().frame_text(),
            "KeyError: 'path'"
        );
        assert_eq!(
            py_subscript(&json!([1]), "p").unwrap_err().message(),
            "list indices must be integers or slices, not str"
        );
        assert_eq!(
            py_subscript(&json!(null), "p").unwrap_err().message(),
            "'NoneType' object is not subscriptable"
        );
        assert_eq!(
            py_get(&json!("x"), "p").unwrap_err().message(),
            "'str' object has no attribute 'get'"
        );
    }

    #[test]
    fn sets_follow_python_equality() {
        let mut s = PySet::new();
        assert!(s.add(&json!(true)).unwrap());
        assert!(!s.add(&json!(1)).unwrap());
        assert!(!s.contains(&json!(-0)).unwrap());
        assert!(s.add(&json!(0)).unwrap());
        assert!(s.contains(&json!(-0)).unwrap());
        assert_eq!(
            s.add(&json!([])).unwrap_err().message(),
            "cannot use 'list' as a set element (unhashable type: 'list')"
        );
    }

    #[test]
    fn sorting_orders_and_refuses_like_python() {
        let v = |s: &str| serde_json::from_str::<Value>(s).unwrap();
        assert_eq!(
            py_sorted(&[v("\"b\""), v("\"a\"")]).unwrap(),
            vec![v("\"a\""), v("\"b\"")]
        );
        assert_eq!(
            py_sorted(&[v("\"a\""), v("1")]).unwrap_err().message(),
            "'<' not supported between instances of 'int' and 'str'"
        );
        assert_eq!(
            py_sorted(&[v("null"), v("null")]).unwrap_err().message(),
            "'<' not supported between instances of 'NoneType' and 'NoneType'"
        );
        assert_eq!(
            py_sorted(&[v("3"), v("-10"), v("true"), v("2")]).unwrap(),
            vec![v("-10"), v("true"), v("2"), v("3")]
        );
    }

    #[test]
    fn equal_element_runs_name_pythons_pair() {
        let v = |s: &str| serde_json::from_str::<Value>(s).unwrap();
        let err = |items: &str| {
            py_sorted(&serde_json::from_str::<Vec<Value>>(items).unwrap())
                .unwrap_err()
                .message()
                .to_string()
        };
        // checked against CPython 3.14.10
        assert_eq!(
            err(r#"[2, 2, true, "a"]"#),
            "'<' not supported between instances of 'str' and 'bool'"
        );
        assert_eq!(
            py_sorted(&[v("2"), v("2"), v("true")]).unwrap(),
            vec![v("true"), v("2"), v("2")]
        );
    }

    #[test]
    fn plus_one_carries_and_crosses_zero() {
        assert_eq!(py_int_plus_one(false, "99"), (false, "100".into()));
        assert_eq!(py_int_plus_one(true, "1"), (false, "0".into()));
        assert_eq!(py_int_plus_one(true, "100"), (true, "99".into()));
        assert_eq!(py_int_plus_one(false, "0"), (false, "1".into()));
    }

    fn dict_of(text: &str) -> Result<PyDict, String> {
        PyDict::of(&serde_json::from_str::<Value>(text).unwrap())
            .map_err(|e| format!("{}: {}", e.class(), e.message()))
    }

    #[test]
    fn dict_of_reads_every_shape_the_way_cpython_3_14_does() {
        // checked against CPython 3.14.10
        let keys = |text: &str| dict_of(text).map(|d| serde_json::to_string(&d.keys()).unwrap());
        assert_eq!(keys(r#"{"a": 1}"#).unwrap(), r#"["a"]"#);
        assert_eq!(keys(r#"[["a", "b"], ["c", "d"]]"#).unwrap(), r#"["a","c"]"#);
        assert_eq!(keys(r#"["ab", "cd"]"#).unwrap(), r#"["a","c"]"#);
        assert_eq!(keys(r#"[{"x": 1, "y": 2}]"#).unwrap(), r#"["x"]"#);
        assert_eq!(keys(r#"[[1, 2], [true, 3]]"#).unwrap(), "[1]");
        assert_eq!(
            dict_of(r#"[[1, 2], [true, 3]]"#).unwrap().items()[0].1,
            serde_json::json!(3)
        );
        assert_eq!(keys(r#"[[null, 1]]"#).unwrap(), "[null]");
        assert_eq!(keys("[]").unwrap(), "[]");
        assert_eq!(keys(r#""""#).unwrap(), "[]");
        assert_eq!(
            keys(r#"[["a", "b", "c"]]"#).unwrap_err(),
            "ValueError: dictionary update sequence element #0 has length 3; 2 is required"
        );
        assert_eq!(
            keys(r#"[["a", "b"], ["c"]]"#).unwrap_err(),
            "ValueError: dictionary update sequence element #1 has length 1; 2 is required"
        );
        assert_eq!(
            keys(r#""ab""#).unwrap_err(),
            "ValueError: dictionary update sequence element #0 has length 1; 2 is required"
        );
        assert_eq!(
            keys("[5]").unwrap_err(),
            "TypeError: object is not iterable"
        );
        assert_eq!(
            keys("[null]").unwrap_err(),
            "TypeError: object is not iterable"
        );
        assert_eq!(
            keys("5").unwrap_err(),
            "TypeError: 'int' object is not iterable"
        );
        assert_eq!(
            keys("null").unwrap_err(),
            "TypeError: 'NoneType' object is not iterable"
        );
        assert_eq!(
            keys(r#"[[[1], "x"]]"#).unwrap_err(),
            "TypeError: cannot use 'list' as a dict key (unhashable type: 'list')"
        );
    }

    #[test]
    fn contains_str_follows_the_operand_type() {
        let v = |s: &str| serde_json::from_str::<Value>(s).unwrap();
        // `py_in(needle, container)`: the operator's order; swapping it must change the answer.
        assert!(py_in(&v(r#""k""#), &v(r#"{"k": "v"}"#)).unwrap());
        assert!(!py_in(&v(r#""v""#), &v(r#"{"k": "v"}"#)).unwrap());
        assert!(py_in(&v("1"), &v("[true]")).unwrap());
        assert!(py_in(&v(r#""ab""#), &v(r#""xaby""#)).unwrap());
        assert!(!py_in(&v(r#""xaby""#), &v(r#""ab""#)).unwrap());
        assert_eq!(
            py_in(&v("1"), &v("5")).unwrap_err().to_string(),
            py_in(&v(r#""k""#), &v("5")).unwrap_err().to_string()
        );
        assert!(py_contains_str(&v(r#"{"k": null}"#), "k").unwrap());
        assert!(py_contains_str(&v(r#"["k", 1]"#), "k").unwrap());
        assert!(py_contains_str(&v(r#""has k inside""#), "k").unwrap());
        assert!(!py_contains_str(&v("[]"), "k").unwrap());
        assert_eq!(
            py_contains_str(&v("null"), "k").unwrap_err().message(),
            "argument of type 'NoneType' is not a container or iterable"
        );
        assert_eq!(
            py_contains_str(&v("true"), "k").unwrap_err().message(),
            "argument of type 'bool' is not a container or iterable"
        );
    }

    #[test]
    fn py_in_takes_the_needle_first() {
        use serde_json::json;
        let d = json!({"k": "v"});
        assert!(py_in(&json!("k"), &d).unwrap());
        assert!(!py_in(&json!("v"), &d).unwrap());
        assert_eq!(
            py_in(&d, &json!("k")).unwrap_err().frame_text(),
            "TypeError: 'in <string>' requires string as left operand, not dict"
        );
        assert!(py_in(&json!("ab"), &json!("xaby")).unwrap());
        assert!(!py_in(&json!("xaby"), &json!("ab")).unwrap());
        assert!(py_in(&json!(1), &json!([true])).unwrap());
        assert_eq!(
            py_in(&json!([true]), &json!(1)).unwrap_err().frame_text(),
            "TypeError: argument of type 'int' is not a container or iterable"
        );
        assert_eq!(
            py_in(&json!(1), &json!("abc")).unwrap_err().frame_text(),
            "TypeError: 'in <string>' requires string as left operand, not int"
        );
        assert_eq!(
            py_in(&json!([1]), &json!({})).unwrap_err().frame_text(),
            "TypeError: cannot use 'list' as a dict key (unhashable type: 'list')"
        );
    }
}
