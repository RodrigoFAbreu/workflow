//! The parity shim's operations: one per ported function, taking the JSON arguments of the
//! Python call and returning what `py_call.py` prints for it
//! (`rust/parity/components/manager/README.md`).

use serde_json::Value as Json;

use workflow_pyvalue::value::Value;

/// The key that marks a float: `{"__float__": "<Python repr>"}`.
const FLOAT_KEY: &str = "__float__";

/// The operations of each slice, by the `rust_op` of their cases.
const OPS: &[&[(&str, Op)]] = &[
    &[("parity.echo", echo)],
    crate::parity_release::OPS,
    crate::parity_package::OPS,
    crate::parity_source::OPS,
    crate::parity_retention_policy::OPS,
    crate::parity_compatibility::OPS,
    crate::parity_report::OPS,
    crate::parity_transport::OPS,
    crate::parity_advice::OPS,
    crate::parity_install::OPS,
    crate::parity_retention::OPS,
    crate::parity_retention_alert::OPS,
    crate::parity_retention_cleanup::OPS,
    crate::parity_retention_prune::OPS,
];

pub(crate) type Op = fn(&Args) -> Result<Outcome, BadRequest>;

/// What a ported function did.
#[derive(Clone, Debug)]
pub enum Outcome {
    /// It returned this value.
    Value(Value),
    /// It returned `bytes`.
    Bytes(Vec<u8>),
    /// It raised an exception class of the Manager's own. `fields` are the instance's
    /// attributes, in the order that its `__init__` sets them.
    Refusal {
        class: String,
        message: String,
        fields: Vec<(String, Value)>,
    },
    /// It raised any other Python exception.
    Exception { class: String, message: String },
}

/// The case, not the ported function, is wrong.
#[derive(Debug)]
pub struct BadRequest(pub String);

/// The decoded arguments of one call.
#[derive(Debug)]
pub struct Args {
    args: Vec<Value>,
    kwargs: Vec<(String, Value)>,
}

impl Args {
    /// The argument at `index`, or named `name`; `None` when the case leaves it out.
    pub fn optional(&self, index: usize, name: &str) -> Option<&Value> {
        self.args.get(index).or_else(|| {
            self.kwargs
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value)
        })
    }

    pub fn required(&self, index: usize, name: &str) -> Result<&Value, BadRequest> {
        self.optional(index, name)
            .ok_or_else(|| BadRequest(format!("missing argument {name}")))
    }
}

/// The demonstration operation: `manager_wrappers.parity_echo`.
fn echo(args: &Args) -> Result<Outcome, BadRequest> {
    Ok(Outcome::Value(args.required(0, "value")?.clone()))
}

/// Runs one request, `{"op", "args", "kwargs"}`, and returns the whole frame.
pub fn respond(request: &[u8]) -> Result<Vec<u8>, BadRequest> {
    let request: Json =
        serde_json::from_slice(request).map_err(|e| BadRequest(format!("bad request: {e}")))?;
    let name = request.get("op").and_then(Json::as_str).unwrap_or_default();
    let (_, op) = OPS
        .iter()
        .copied()
        .flatten()
        .find(|(known, _)| *known == name)
        .ok_or_else(|| BadRequest(format!("unknown op {name:?}")))?;
    let args = match request.get("args") {
        None => Vec::new(),
        Some(Json::Array(items)) => items.iter().map(decode).collect::<Result<_, _>>()?,
        Some(_) => return Err(BadRequest("args must be a list".to_owned())),
    };
    let kwargs = match request.get("kwargs") {
        None => Vec::new(),
        Some(Json::Object(items)) => items
            .iter()
            .map(|(key, value)| Ok((key.clone(), decode(value)?)))
            .collect::<Result<_, _>>()?,
        Some(_) => return Err(BadRequest("kwargs must be an object".to_owned())),
    };
    op(&Args { args, kwargs })
        .map(|outcome| frame(&outcome))
        .map_err(|e| BadRequest(format!("{name}: {}", e.0)))
}

fn frame(outcome: &Outcome) -> Vec<u8> {
    let (tag, payload) = match outcome {
        Outcome::Value(Value::Str(text)) => ("str", text.clone().into_bytes()),
        Outcome::Value(value) => ("json", encoded(value)),
        Outcome::Bytes(bytes) => ("bytes", bytes.clone()),
        Outcome::Refusal {
            class,
            message,
            fields,
        } => {
            let text = |s: &String| Value::Str(s.clone());
            let refusal = Value::Dict(vec![
                ("class".to_owned(), text(class)),
                ("message".to_owned(), text(message)),
                ("fields".to_owned(), Value::Dict(fields.clone())),
            ]);
            ("refusal", encoded(&refusal))
        }
        Outcome::Exception { class, message } => {
            ("exception", format!("{class}: {message}").into_bytes())
        }
    };
    let mut out = format!("#{tag}\n").into_bytes();
    out.extend(payload);
    out
}

/// Whether a dict key is `FLOAT_KEY` after any number of added underscores.
fn is_marked(key: &str) -> bool {
    key.strip_suffix(FLOAT_KEY)
        .is_some_and(|added| added.bytes().all(|b| b == b'_'))
}

fn decode(json: &Json) -> Result<Value, BadRequest> {
    Ok(match json {
        Json::Null => Value::None,
        Json::Bool(b) => Value::Bool(*b),
        Json::Number(number) => {
            let text = number.to_string();
            if text.contains(['.', 'e', 'E']) {
                return Err(BadRequest(format!(
                    "the bare number {text}; write {{\"{FLOAT_KEY}\": \"{text}\"}}"
                )));
            }
            Value::Int(if text == "-0" { "0".to_owned() } else { text })
        }
        Json::String(text) => Value::Str(text.clone()),
        Json::Array(items) => Value::List(items.iter().map(decode).collect::<Result<_, _>>()?),
        Json::Object(items) => {
            if let Some(marked) = items.get(FLOAT_KEY) {
                let number = marked
                    .as_str()
                    .filter(|_| items.len() == 1)
                    .and_then(|text| Some((text, text.parse::<f64>().ok()?)))
                    .filter(|(text, number)| float_repr(*number) == *text);
                return number.map(|(_, n)| Value::Float(n)).ok_or_else(|| {
                    BadRequest(format!(
                        "{json} is not {{\"{FLOAT_KEY}\": repr of a float}}"
                    ))
                });
            }
            let mut dict = Vec::with_capacity(items.len());
            for (key, item) in items {
                let key = if is_marked(key) { &key[1..] } else { key };
                dict.push((key.to_owned(), decode(item)?));
            }
            Value::Dict(dict)
        }
    })
}

/// Compact JSON of a value, as `py_call.py` writes it: insertion order, UTF-8.
fn encoded(value: &Value) -> Vec<u8> {
    let mut out = String::new();
    encode(value, &mut out);
    out.into_bytes()
}

fn encode(value: &Value, out: &mut String) {
    match value {
        Value::None => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Int(digits) => out.push_str(digits),
        Value::Float(number) => {
            out.push_str(&format!("{{\"{FLOAT_KEY}\":\"{}\"}}", float_repr(*number)));
        }
        Value::Str(text) => push_string(text, out),
        Value::List(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                encode(item, out);
            }
            out.push(']');
        }
        Value::Dict(items) => {
            out.push('{');
            for (i, (key, item)) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                if is_marked(key) {
                    push_string(&format!("_{key}"), out);
                } else {
                    push_string(key, out);
                }
                out.push(':');
                encode(item, out);
            }
            out.push('}');
        }
        Value::Temporal(_) => unreachable!("only a TOML reader makes a date"),
    }
}

/// serde_json escapes a string exactly as `json.dumps(ensure_ascii=False)` does.
fn push_string(text: &str, out: &mut String) {
    out.push_str(&Json::from(text).to_string());
}

/// `repr(float)`. The shim has its own, so that a defect in the ported number formatting
/// cannot hide in the encoding that is meant to show it.
fn float_repr(number: f64) -> String {
    if number.is_nan() {
        return "nan".to_owned();
    }
    if number.is_infinite() {
        return if number > 0.0 { "inf" } else { "-inf" }.to_owned();
    }
    let scientific = format!("{number:e}");
    let (digits, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    if (-4..16).contains(&exponent) {
        let plain = number.to_string();
        return if plain.contains('.') {
            plain
        } else {
            plain + ".0"
        };
    }
    let sign = if exponent < 0 { '-' } else { '+' };
    format!("{digits}e{sign}{:02}", exponent.abs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn respond_text(request: &str) -> Result<String, String> {
        respond(request.as_bytes())
            .map(|bytes| String::from_utf8(bytes).unwrap())
            .map_err(|e| e.0)
    }

    fn echoed(value: &str) -> Result<String, String> {
        respond_text(&format!(r#"{{"op":"parity.echo","args":[{value}]}}"#))
    }

    #[test]
    fn op_names_are_unique() {
        let ops: Vec<_> = OPS.iter().copied().flatten().collect();
        for (i, (name, _)) in ops.iter().enumerate() {
            assert!(ops[..i].iter().all(|(other, _)| other != name), "{name}");
        }
    }

    #[test]
    fn values_survive_in_order() {
        for value in [
            "null",
            "[true,false,-123456789012345678901234567890]",
            r#"{"z":1,"a":{"é":[],"b":{}}}"#,
            r#"{"___float__":"kept","____float__":1}"#,
            r#"["\"\\\b\f\n\r\t\u0001\u001f\u007f/😀"]"#,
        ] {
            let expected = value.replace(r"\u007f", "\u{7f}");
            assert_eq!(echoed(value).unwrap(), format!("#json\n{expected}"));
        }
        assert_eq!(echoed(r#""a\nb""#).unwrap(), "#str\na\nb");
    }

    #[test]
    fn floats_are_python_reprs() {
        for repr in [
            "0.0",
            "-0.0",
            "0.1",
            "1.0",
            "1e-05",
            "0.0001",
            "1e+16",
            "1234567890123456.0",
            "9999999999999998.0",
            "1.7976931348623157e+308",
            "5e-324",
            "-2.5e-07",
            "1e+100",
            "nan",
            "inf",
            "-inf",
        ] {
            let value = format!(r#"{{"__float__":"{repr}"}}"#);
            assert_eq!(echoed(&value).unwrap(), format!("#json\n{value}"));
        }
    }

    #[test]
    fn a_wrong_case_gives_no_frame() {
        for value in [
            "1.5",
            "1e3",
            r#"{"__float__":"1"}"#,
            r#"{"__float__":1}"#,
            r#"{"__float__":"1.0","x":1}"#,
        ] {
            assert!(echoed(value).is_err(), "{value}");
        }
        assert!(respond_text(r#"{"op":"no.such"}"#).is_err());
        assert!(respond_text(r#"{"op":"parity.echo"}"#).is_err());
        assert!(respond_text("{").is_err());
    }

    #[test]
    fn failures_have_their_own_frames() {
        let refusal = Outcome::Refusal {
            class: "ReleaseIntegrityError".to_owned(),
            message: "no".to_owned(),
            fields: vec![("kind".to_owned(), Value::None)],
        };
        let expected = r#"{"class":"ReleaseIntegrityError","message":"no","fields":{"kind":null}}"#;
        assert_eq!(
            frame(&refusal),
            format!("#refusal\n{expected}").into_bytes()
        );
        let exception = Outcome::Exception {
            class: "ValueError".to_owned(),
            message: "bad".to_owned(),
        };
        assert_eq!(frame(&exception), b"#exception\nValueError: bad");
        assert_eq!(frame(&Outcome::Bytes(vec![0, 255])), b"#bytes\n\x00\xff");
    }
}
