//! Translate parity calls for protocol schemas.

use super::{text, Args, BadRequest, Op, Outcome};
use crate::protocol_schema::{self, Schema, SchemaError, ValidationError};
use crate::value::Value;

/// The protocol schema parity operations.
pub(super) const OPS: &[(&str, Op)] = &[
    ("protocol_schema.enum_at", enum_at),
    ("protocol_schema.validate_envelope", validate_envelope),
    ("protocol_schema.validate_result", validate_result),
    ("protocol_schema.enum_rules", enum_rules),
];

fn with_schema<F>(value: &Value, call: F) -> Outcome
where
    F: FnOnce(&Schema) -> Result<Value, ValidationError>,
{
    let owned;
    let schema = if matches!(value, Value::None) {
        protocol_schema::schema()
    } else {
        owned = match Schema::new(value.clone()) {
            Ok(schema) => schema,
            Err(error) => return schema_error(error),
        };
        &owned
    };
    match call(schema) {
        Ok(value) => Outcome::Value(value),
        Err(ValidationError::Schema(error)) => schema_error(error),
        Err(ValidationError::Violation(error)) => Outcome::Exception {
            class: "SchemaViolation".into(),
            message: error.to_string(),
        },
        Err(ValidationError::Value(error)) => Outcome::Exception {
            class: error.class().into(),
            message: error.message().into(),
        },
    }
}

fn schema_error(error: SchemaError) -> Outcome {
    Outcome::Exception {
        class: "SchemaError".into(),
        message: error.to_string(),
    }
}

fn enum_at(args: &Args) -> Result<Outcome, BadRequest> {
    let schema = args.required(0, "schema")?;
    let pointer = text(args.required(1, "pointer")?)?;
    Ok(with_schema(schema, |s| {
        s.enum_at(pointer)
            .map(Value::List)
            .map_err(ValidationError::Schema)
    }))
}

fn validate_envelope(args: &Args) -> Result<Outcome, BadRequest> {
    let schema = args.required(0, "schema")?;
    let document = args.required(1, "document")?;
    Ok(with_schema(schema, |s| {
        s.validate_envelope(document).map(|()| Value::None)
    }))
}

fn validate_result(args: &Args) -> Result<Outcome, BadRequest> {
    let schema = args.required(0, "schema")?;
    let operation = text(args.required(1, "operation")?)?;
    let result = args.required(2, "result")?;
    Ok(with_schema(schema, |s| {
        s.validate_result(operation, result).map(|()| Value::None)
    }))
}

fn enum_rules(_: &Args) -> Result<Outcome, BadRequest> {
    let rules = protocol_schema::ENUM_RULES
        .iter()
        .map(|(p, r)| ((*p).into(), Value::Str((*r).into())))
        .collect();
    let sorted = |mut items: Vec<&str>| {
        items.sort_unstable();
        Value::List(items.into_iter().map(|s| Value::Str(s.into())).collect())
    };
    Ok(Outcome::Value(Value::List(vec![
        Value::Dict(rules),
        sorted(protocol_schema::open_enums()),
        sorted(protocol_schema::previously_open_enums()),
    ])))
}
