//! The parity shim's operations: one per ported function, taking the JSON arguments of the
//! Python call and returning what `py_call.py` prints for it
//! (`rust/parity/components/controller/README.md`).

mod build;
mod client;
mod codex_build;
mod codex_carry;
mod codex_landing;
mod codex_review_role;
mod codex_sandbox;
mod codex_tester;
mod codex_verify;
mod codex_worker;
mod codex_worker_launch;
mod contract;
mod decision;
mod evidence;
mod forge;
mod functional;
mod functional_run;
mod generator_run;
mod gitops;
mod host;
mod identity;
mod job;
mod job_carry;
mod job_codex;
mod job_codex_review;
mod job_external;
mod job_functional;
mod job_gates;
mod job_notify;
mod job_plan;
mod job_record;
mod job_resume;
mod job_scan;
mod job_step;
mod job_supervisor;
mod job_usage;
mod managed;
mod milestone_branch;
mod model_discovery;
mod notify;
mod observe;
mod observe_follow;
mod observe_records;
mod pdecision;
mod policy;
mod release_txn;
mod review;
mod review_launch;
mod review_recorder;
mod review_run;
mod rounds;
mod routing;
mod runtime;
mod schema;
mod settings;
mod stream;
mod target;
mod telemetry;
mod titles;
mod usage;
mod usage_probe;
mod verify_command;
mod worker;

use serde_json::Value as Json;

use crate::errors::ControllerError;
use crate::pynum::float_repr;
use crate::value::Value;

/// The key that marks a float: `{"__float__": "<Python repr>"}`.
const FLOAT_KEY: &str = "__float__";

/// Every operation, by the `rust_op` of its cases: one group per slice, each in its own file.
const GROUPS: &[&[(&str, Op)]] = &[
    &[("parity.echo", echo)],
    titles::OPS,
    rounds::OPS,
    runtime::OPS,
    gitops::OPS,
    forge::OPS,
    identity::OPS,
    milestone_branch::OPS,
    policy::OPS,
    release_txn::OPS,
    review::OPS,
    review_recorder::OPS,
    schema::OPS,
    routing::OPS,
    usage::OPS,
    usage::BUDGET_OPS,
    usage::ACCOUNTING_OPS,
    usage::CALL_OPS,
    usage_probe::OPS,
    stream::OPS,
    telemetry::OPS,
    decision::OPS,
    contract::OPS,
    client::OPS,
    evidence::OPS,
    managed::OPS,
    model_discovery::OPS,
    target::OPS,
    pdecision::OPS,
    functional::OPS,
    functional_run::OPS,
    notify::OPS,
    observe::OPS,
    observe_follow::OPS,
    observe_records::OPS,
    settings::OPS,
    worker::OPS,
    review_run::OPS,
    review_launch::OPS,
    codex_review_role::OPS,
    generator_run::OPS,
    codex_sandbox::OPS,
    codex_build::OPS,
    codex_worker::OPS,
    codex_worker_launch::OPS,
    codex_tester::OPS,
    codex_carry::OPS,
    codex_landing::OPS,
    job::OPS,
    job_carry::OPS,
    job_codex::OPS,
    job_codex_review::OPS,
    job_external::OPS,
    job_functional::OPS,
    job_plan::OPS,
    job_record::OPS,
    job_supervisor::OPS,
    job_usage::OPS,
    job_notify::OPS,
    job_gates::OPS,
    job_resume::OPS,
    job_scan::OPS,
    job_step::OPS,
];

fn ops() -> impl Iterator<Item = &'static (&'static str, Op)> {
    GROUPS.iter().copied().flatten()
}

type Op = fn(&Args) -> Result<Outcome, BadRequest>;

/// What a ported function did.
#[derive(Clone, Debug)]
pub enum Outcome {
    /// It returned this value.
    Value(Value),
    /// It returned `bytes`.
    Bytes(Vec<u8>),
    /// It raised a `ControllerError`.
    Refusal {
        class: String,
        code: String,
        message: String,
        evidence: Value,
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

/// The demonstration operation: `controller_wrappers.parity_echo`.
fn echo(args: &Args) -> Result<Outcome, BadRequest> {
    Ok(Outcome::Value(args.required(0, "value")?.clone()))
}

/// The text of an argument that must be a string.
fn text(value: &Value) -> Result<&str, BadRequest> {
    match value {
        Value::Str(text) => Ok(text),
        other => Err(BadRequest(format!("expected text, not {other:?}"))),
    }
}

impl From<ControllerError> for Outcome {
    fn from(error: ControllerError) -> Self {
        Outcome::Refusal {
            class: error.kind.class_name().to_owned(),
            code: error.kind.code().to_owned(),
            message: error.message,
            evidence: Value::Dict(error.evidence),
        }
    }
}

/// Runs one request, `{"op", "args", "kwargs"}`, and returns the whole frame.
pub fn respond(request: &[u8]) -> Result<Vec<u8>, BadRequest> {
    let request: Json =
        serde_json::from_slice(request).map_err(|e| BadRequest(format!("bad request: {e}")))?;
    let name = request.get("op").and_then(Json::as_str).unwrap_or_default();
    let (_, op) = ops()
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
        .and_then(|outcome| frame(&outcome))
        .map_err(|e| BadRequest(format!("{name}: {}", e.0)))
}

fn frame(outcome: &Outcome) -> Result<Vec<u8>, BadRequest> {
    let (tag, payload) = match outcome {
        Outcome::Value(Value::Str(text)) => ("str", text.clone().into_bytes()),
        Outcome::Value(value) => ("json", encoded(value)?),
        Outcome::Bytes(bytes) => ("bytes", bytes.clone()),
        Outcome::Refusal {
            class,
            code,
            message,
            evidence,
        } => {
            let text = |s: &String| Value::Str(s.clone());
            let refusal = Value::Dict(vec![
                ("class".to_owned(), text(class)),
                ("code".to_owned(), text(code)),
                ("message".to_owned(), text(message)),
                ("evidence".to_owned(), evidence.clone()),
            ]);
            ("refusal", encoded(&refusal)?)
        }
        Outcome::Exception { class, message } => {
            ("exception", format!("{class}: {message}").into_bytes())
        }
    };
    let mut out = format!("#{tag}\n").into_bytes();
    out.extend(payload);
    Ok(out)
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
fn encoded(value: &Value) -> Result<Vec<u8>, BadRequest> {
    let mut out = String::new();
    encode(value, &mut out)?;
    Ok(out.into_bytes())
}

fn encode(value: &Value, out: &mut String) -> Result<(), BadRequest> {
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
                encode(item, out)?;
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
                encode(item, out)?;
            }
            out.push('}');
        }
        Value::Temporal(_) => {
            return Err(BadRequest(format!(
                "the result holds a {}; convert it in the operation",
                value.type_name()
            )))
        }
    }
    Ok(())
}

/// serde_json escapes a string exactly as `json.dumps(ensure_ascii=False)` does.
fn push_string(text: &str, out: &mut String) {
    out.push_str(&Json::from(text).to_string());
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
        let mut seen = std::collections::HashSet::new();
        for (name, _) in ops() {
            assert!(seen.insert(name), "{name}");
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
            "2.9802322387695312e-08",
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
            class: "InvalidTitleError".to_owned(),
            code: "INVALID_TITLE".to_owned(),
            message: "no".to_owned(),
            evidence: Value::Dict(vec![("cost".to_owned(), Value::Float(0.5))]),
        };
        let expected = r#"{"class":"InvalidTitleError","code":"INVALID_TITLE","message":"no","evidence":{"cost":{"__float__":"0.5"}}}"#;
        assert_eq!(
            frame(&refusal).unwrap(),
            format!("#refusal\n{expected}").into_bytes()
        );
        let exception = Outcome::Exception {
            class: "ValueError".to_owned(),
            message: "bad".to_owned(),
        };
        assert_eq!(frame(&exception).unwrap(), b"#exception\nValueError: bad");
        assert_eq!(
            frame(&Outcome::Bytes(vec![0, 255])).unwrap(),
            b"#bytes\n\x00\xff"
        );
    }
}
