//! Python semantics of a decoded JSON value: `type(v).__name__`, `str()`,
//! `repr()`, truthiness and `==`. Integers only: floats are outside the domain
//! (the readers refuse them).

use serde_json::Value;

use super::text::py_repr_str;

/// `type(value).__name__` of a JSON value read by `json.loads`.
pub fn py_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// `str(value)` of a JSON value read by `json.loads`.
pub fn py_str_value(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => py_repr_value(other),
    }
}

/// `repr(value)` of a JSON value read by `json.loads`. An integer token is
/// printed as Python prints it: `-0` is `0` (the state value keeps the token
/// `-0`, D-008 canonicalises it only when writing).
pub fn py_repr_value(v: &Value) -> String {
    match v {
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::Number(n) => {
            let t = n.to_string();
            if t.trim_start_matches('-').bytes().all(|b| b == b'0') {
                "0".to_string()
            } else {
                t
            }
        }
        Value::String(s) => py_repr_str(s),
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(py_repr_value).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(o) => format!(
            "{{{}}}",
            o.iter()
                .map(|(k, v)| format!("{}: {}", py_repr_str(k), py_repr_value(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// An `int` (bool included) as sign and decimal digits, `-0` read as `0`.
pub fn py_int(v: &Value) -> Option<(bool, String)> {
    let text = match v {
        Value::Bool(b) => return Some((false, u8::from(*b).to_string())),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    let (neg, digits) = match text.strip_prefix('-') {
        Some(d) => (true, d.to_string()),
        None => (false, text),
    };
    let zero = digits.bytes().all(|b| b == b'0');
    Some((neg && !zero, if zero { "0".to_string() } else { digits }))
}

/// Python truthiness of a decoded JSON value.
pub fn py_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(_) => py_int(v).is_some_and(|(_, d)| d != "0"),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(m) => !m.is_empty(),
    }
}

/// Python `==` between two decoded JSON values: `True == 1`, `-0 == 0`, dicts
/// compare without regard to key order.
pub fn py_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| py_eq(p, q))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| py_eq(v, w)))
        }
        _ => match (py_int(a), py_int(b)) {
            (Some(p), Some(q)) => p == q,
            _ => a == b,
        },
    }
}

/// `Optional[dict] != Optional[dict]` negated.
pub fn py_eq_opt(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => py_eq(x, y),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn j(s: &str) -> Value {
        serde_json::from_str(s).unwrap()
    }

    #[test]
    fn repr_and_str() {
        let v = j(r#"{"a": [1, null, true, "x'y"], "b": -0}"#);
        assert_eq!(py_repr_value(&v), "{'a': [1, None, True, \"x'y\"], 'b': 0}");
        assert_eq!(py_str_value(&Value::String("q".into())), "q");
    }

    #[test]
    fn eq_and_truthiness_follow_python() {
        assert!(py_eq(&j("true"), &j("1")));
        assert!(py_eq(&j("-0"), &j("0")));
        assert!(!py_eq(&j("1"), &Value::Null));
        assert!(py_eq(
            &j(r#"{"a":1,"b":[true]}"#),
            &j(r#"{"b":[1],"a":true}"#)
        ));
        assert!(py_eq_opt(None, None) && !py_eq_opt(Some(&j("1")), None));
        assert!(!py_truthy(&j("-0")) && py_truthy(&j("-1")) && !py_truthy(&j("[]")));
    }
}
