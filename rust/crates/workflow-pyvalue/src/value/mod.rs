//! Python's JSON and TOML values, with exact integers and floats (D-032).
//!
//! `workflow-core` refuses floats (D-008); its value type is not used for documents that hold them.
//!
//! - this file: the type, Python's `==` and `repr()`;
//! - `loads`: `json.loads`;
//! - `dumps`: `json.dumps`.
//!
//! A `str` with a lone surrogate has no [`Value`] (D-006): the readers refuse such a document, so
//! nothing here ever writes one. A document nests at most
//! [`MAX_READ_DEPTH`](workflow_core::pyjson::MAX_READ_DEPTH) levels (D-011), which keeps the
//! recursive drop, clone, compare and write inside a small stack.

use std::cmp::Ordering;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::py_repr_str;

use crate::pynum;

mod dumps;
mod loads;

pub use dumps::{dumps, dumps_with, DumpOptions};
pub use loads::{
    dict_from_pairs, duplicate_keys, loads, loads_bytes, loads_naming_files, loads_with_pairs_hook,
    HookError, Pairs,
};
pub use workflow_core::pyjson::{LoadsBytesError, LoadsError};

/// A Python value as `json.loads` or `tomllib.loads` returns it.
///
/// `==` is Python's: `1 == 1.0 == True`, a dict compares without order. See [`Value::eq`].
#[derive(Clone, Debug)]
pub enum Value {
    None,
    Bool(bool),
    /// The canonical decimal text of an arbitrary-precision integer: no leading zero, no `+`, no
    /// `-0`. Build one with [`Value::int`] or from [`pynum::Num`].
    Int(String),
    Float(f64),
    Str(String),
    List(Vec<Value>),
    /// In insertion order. Keys are unique ([`dict_from_pairs`] makes them so).
    Dict(Vec<(String, Value)>),
    /// A TOML date or time. Only a TOML reader makes one; JSON has none.
    Temporal(Temporal),
}

/// The `datetime` objects `tomllib` returns. The fields are in Python's ranges.
#[derive(Clone, Copy, Debug)]
pub enum Temporal {
    /// `datetime.date`
    Date { year: u16, month: u8, day: u8 },
    /// `datetime.datetime`; `offset_minutes` is `None` for a naive one.
    DateTime {
        year: u16,
        month: u8,
        day: u8,
        hour: u8,
        minute: u8,
        second: u8,
        microsecond: u32,
        offset_minutes: Option<i16>,
    },
    /// `datetime.time`, always naive.
    Time {
        hour: u8,
        minute: u8,
        second: u8,
        microsecond: u32,
    },
}

impl Value {
    /// The `int` of a machine integer.
    pub fn int(n: i64) -> Self {
        Value::Int(n.to_string())
    }

    /// `type(value).__name__`.
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::None => "NoneType",
            Value::Bool(_) => "bool",
            Value::Int(_) => "int",
            Value::Float(_) => "float",
            Value::Str(_) => "str",
            Value::List(_) => "list",
            Value::Dict(_) => "dict",
            Value::Temporal(Temporal::Date { .. }) => "date",
            Value::Temporal(Temporal::DateTime { .. }) => "datetime",
            Value::Temporal(Temporal::Time { .. }) => "time",
        }
    }

    /// `value.get(key)` of a dict; `None` for an absent key and for any other type.
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Dict(items) => items.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// `bool(value)`
    pub fn truthy(&self) -> bool {
        match self {
            Value::None => false,
            Value::Bool(flag) => *flag,
            Value::Int(number) => number != "0",
            Value::Float(number) => *number != 0.0,
            Value::Str(text) => !text.is_empty(),
            Value::List(items) => !items.is_empty(),
            Value::Dict(items) => !items.is_empty(),
            Value::Temporal(_) => true,
        }
    }

    /// `str(value)`, as `{value}` shows it. Not for a date or time: this gives its `repr`.
    pub fn py_str(&self) -> Result<String, WorkflowError> {
        match self {
            Value::Str(text) => Ok(text.clone()),
            other => other.py_repr(),
        }
    }

    /// `repr(value)`, as `{value!r}` shows it. A `ValueError` for an integer over the 4300-digit
    /// limit.
    pub fn py_repr(&self) -> Result<String, WorkflowError> {
        let mut out = String::new();
        self.write_repr(&mut out)?;
        Ok(out)
    }

    fn write_repr(&self, out: &mut String) -> Result<(), WorkflowError> {
        match self {
            Value::None => out.push_str("None"),
            Value::Bool(true) => out.push_str("True"),
            Value::Bool(false) => out.push_str("False"),
            Value::Int(n) => out.push_str(pynum::int_text(n)?),
            Value::Float(x) => out.push_str(&pynum::float_repr(*x)),
            Value::Str(s) => out.push_str(&py_repr_str(s)),
            Value::List(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    item.write_repr(out)?;
                }
                out.push(']');
            }
            Value::Dict(items) => {
                out.push('{');
                for (i, (key, item)) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    out.push_str(&py_repr_str(key));
                    out.push_str(": ");
                    item.write_repr(out)?;
                }
                out.push('}');
            }
            Value::Temporal(t) => out.push_str(&t.py_repr()),
        }
        Ok(())
    }
}

impl PartialEq for Value {
    /// Python's `==` for values of `json.loads`.
    ///
    /// NaN: `nan == nan` is false, but a list or dict compares its items by identity first, and
    /// every `NaN` of `json.loads` is one object. So `[NaN] == [NaN]` is true here as it is there.
    /// The one difference: a NaN that Python made elsewhere (each `nan` of a TOML document, a
    /// computed one) is its own object, and two lists holding two of those differ in Python.
    fn eq(&self, other: &Value) -> bool {
        match (self, other) {
            (Value::None, Value::None) => true,
            (Value::Str(a), Value::Str(b)) => a == b,
            (Value::List(a), Value::List(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same_item(x, y))
            }
            (Value::Dict(a), Value::Dict(b)) => dict_eq(a, b),
            (Value::Temporal(a), Value::Temporal(b)) => a == b,
            _ => match (pynum::Num::from_value(self), pynum::Num::from_value(other)) {
                (Some(a), Some(b)) => a.compare(&b) == Some(Ordering::Equal),
                _ => false,
            },
        }
    }
}

/// `PyObject_RichCompareBool(x, y, Py_EQ)`: identity, then `==`.
fn same_item(x: &Value, y: &Value) -> bool {
    matches!((x, y), (Value::Float(a), Value::Float(b)) if a.is_nan() && b.is_nan()) || x == y
}

fn dict_eq(a: &[(String, Value)], b: &[(String, Value)]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let by_key: std::collections::HashMap<&str, &Value> =
        b.iter().map(|(k, v)| (k.as_str(), v)).collect();
    a.iter().all(|(k, v)| {
        by_key
            .get(k.as_str())
            .is_some_and(|other| same_item(v, other))
    })
}

impl PartialEq for Temporal {
    /// `datetime`'s `==`: two aware datetimes compare as instants; a naive one never equals an
    /// aware one, and a date never equals a datetime.
    fn eq(&self, other: &Temporal) -> bool {
        match (*self, *other) {
            (
                Temporal::Date { year, month, day },
                Temporal::Date {
                    year: y,
                    month: m,
                    day: d,
                },
            ) => (year, month, day) == (y, m, d),
            (
                Temporal::Time {
                    hour,
                    minute,
                    second,
                    microsecond,
                },
                Temporal::Time {
                    hour: h,
                    minute: m,
                    second: s,
                    microsecond: us,
                },
            ) => (hour, minute, second, microsecond) == (h, m, s, us),
            (
                Temporal::DateTime {
                    offset_minutes: a, ..
                },
                Temporal::DateTime {
                    offset_minutes: b, ..
                },
            ) => a.is_some() == b.is_some() && self.utc_microseconds() == other.utc_microseconds(),
            _ => false,
        }
    }
}

impl Temporal {
    /// Microseconds from 0000-03-01 of a datetime, its offset (if any) removed.
    fn utc_microseconds(&self) -> i64 {
        let Temporal::DateTime {
            year,
            month,
            day,
            hour,
            minute,
            second,
            microsecond,
            offset_minutes,
        } = *self
        else {
            return 0;
        };
        // Years that start in March, so a leap day is the last day.
        let shifted = (i64::from(month) + 9) % 12;
        let y = i64::from(year) - i64::from(month <= 2);
        let days = 365 * y + y.div_euclid(4) - y.div_euclid(100)
            + y.div_euclid(400)
            + (153 * shifted + 2) / 5
            + i64::from(day)
            - 1;
        let minutes = (days * 24 + i64::from(hour)) * 60 + i64::from(minute)
            - i64::from(offset_minutes.unwrap_or(0));
        (minutes * 60 + i64::from(second)) * 1_000_000 + i64::from(microsecond)
    }

    /// `repr()` of the `datetime` object.
    pub fn py_repr(&self) -> String {
        // Python leaves out a zero microsecond, and a zero second with it.
        let clock = |hour: u8, minute: u8, second: u8, microsecond: u32| {
            let mut text = format!("{hour}, {minute}");
            if second != 0 || microsecond != 0 {
                text.push_str(&format!(", {second}"));
            }
            if microsecond != 0 {
                text.push_str(&format!(", {microsecond}"));
            }
            text
        };
        match *self {
            Temporal::Date { year, month, day } => format!("datetime.date({year}, {month}, {day})"),
            Temporal::Time {
                hour,
                minute,
                second,
                microsecond,
            } => format!(
                "datetime.time({})",
                clock(hour, minute, second, microsecond)
            ),
            Temporal::DateTime {
                year,
                month,
                day,
                hour,
                minute,
                second,
                microsecond,
                offset_minutes,
            } => {
                let zone = match offset_minutes {
                    None => String::new(),
                    Some(0) => ", tzinfo=datetime.timezone.utc".to_string(),
                    Some(offset) => {
                        let seconds = i32::from(offset) * 60;
                        let delta = if seconds < 0 {
                            format!("days=-1, seconds={}", seconds + 86_400)
                        } else {
                            format!("seconds={seconds}")
                        };
                        format!(", tzinfo=datetime.timezone(datetime.timedelta({delta}))")
                    }
                };
                format!(
                    "datetime.datetime({year}, {month}, {day}, {}{zone})",
                    clock(hour, minute, second, microsecond)
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(text: &str) -> Value {
        loads(text).unwrap()
    }

    #[test]
    fn python_equality() {
        for (a, b, equal) in [
            ("1", "1.0", true),
            ("1", "true", true),
            ("0.0", "false", true),
            ("-0.0", "0", true),
            ("9007199254740993", "9007199254740992.0", false),
            ("null", "false", false),
            ("\"1\"", "1", false),
            ("NaN", "NaN", false),
            ("[NaN]", "[NaN]", true),
            (r#"{"a": 1, "b": [2]}"#, r#"{"b": [2.0], "a": true}"#, true),
            (r#"{"a": 1}"#, r#"{"b": 1}"#, false),
            ("[1, 2]", "[2, 1]", false),
            ("[]", "{}", false),
        ] {
            assert_eq!(v(a) == v(b), equal, "{a} == {b}");
        }
    }

    #[test]
    fn repr_and_type_names() {
        assert_eq!(
            v(r#"{"a": [1, 1.0, null, true, "x'"], "b": {}}"#)
                .py_repr()
                .unwrap(),
            r#"{'a': [1, 1.0, None, True, "x'"], 'b': {}}"#
        );
        let names: Vec<_> = ["null", "true", "1", "1.0", "\"\"", "[]", "{}"]
            .iter()
            .map(|t| v(t).type_name())
            .collect();
        assert_eq!(
            names,
            ["NoneType", "bool", "int", "float", "str", "list", "dict"]
        );
        assert!(Value::Int("1".repeat(4301)).py_repr().is_err());
    }

    #[test]
    fn truth_and_str() {
        for text in [
            "null", "false", "0", "-0", "0.0", "-0.0", "\"\"", "[]", "{}",
        ] {
            assert!(!v(text).truthy(), "{text}");
        }
        for text in ["true", "-1", "0.5", "NaN", "\" \"", "[0]", "{\"a\": 0}"] {
            assert!(v(text).truthy(), "{text}");
        }
        assert_eq!(v("\"it's\"").py_str().unwrap(), "it's");
        assert_eq!(v("[\"a\", null]").py_str().unwrap(), "['a', None]");
    }

    #[test]
    fn get_and_int() {
        assert_eq!(v(r#"{"a": -5}"#).get("a"), Some(&Value::int(-5)));
        assert_eq!(v(r#"{"a": 5}"#).get("b"), None);
        assert_eq!(v("[]").get("b"), None);
    }

    #[test]
    fn aware_datetimes_compare_as_instants() {
        let at = |day, hour, offset_minutes| Temporal::DateTime {
            year: 2024,
            month: 3,
            day,
            hour,
            minute: 30,
            second: 0,
            microsecond: 0,
            offset_minutes,
        };
        assert_eq!(at(1, 0, Some(60)), at(1, 1, Some(120)));
        assert_ne!(at(1, 0, Some(0)), at(1, 0, None));
        assert_eq!(
            at(1, 0, Some(-90)).py_repr(),
            "datetime.datetime(2024, 3, 1, 0, 30, tzinfo=datetime.timezone(datetime.timedelta(days=-1, seconds=81000)))"
        );
    }
}
