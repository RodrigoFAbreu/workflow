//! Operations of `conventional_commit`.

use super::{text, Args, BadRequest, Op, Outcome};
use crate::conventional_commit;
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[
    ("conventional_commit.bump", bump),
    ("conventional_commit.parse", parse),
];

fn parse(args: &Args) -> Result<Outcome, BadRequest> {
    let subject = text(args.required(0, "subject")?)?;
    Ok(
        conventional_commit::parse(subject).map_or_else(Outcome::from, |parsed| {
            Outcome::Value(Value::Dict(vec![
                ("type".to_owned(), Value::Str(parsed.r#type)),
                (
                    "scope".to_owned(),
                    parsed.scope.map_or(Value::None, Value::Str),
                ),
                ("breaking".to_owned(), Value::Bool(parsed.breaking)),
                ("description".to_owned(), Value::Str(parsed.description)),
            ]))
        }),
    )
}

fn bump(args: &Args) -> Result<Outcome, BadRequest> {
    let subject = text(args.required(0, "subject")?)?;
    let Value::Dict(items) = args.required(1, "change_types")? else {
        return Err(BadRequest("change_types must be an object".to_owned()));
    };
    let types = items
        .iter()
        .map(|(key, value)| Ok((key.clone(), text(value)?.to_owned())))
        .collect::<Result<_, BadRequest>>()?;
    Ok(
        conventional_commit::bump(subject, &types).map_or_else(Outcome::from, |bump| {
            Outcome::Value(Value::Str(bump.to_owned()))
        }),
    )
}
