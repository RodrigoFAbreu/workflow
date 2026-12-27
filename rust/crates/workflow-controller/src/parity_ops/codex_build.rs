//! The operation of the digest and the record of a Codex build, of the tester's bridge and of the
//! verification: `codex_build.run`, a list of `[NAME, ARG, ...]`.
//! `rust/parity/components/controller/adapters/codex_build_wrappers.py` is the Python side and
//! describes the values.

use std::collections::HashMap;
use std::ffi::OsStr;

use workflow_platform::process::Interrupts;

use super::codex_sandbox::with_plan;
use super::contract::dict;
use super::functional::{answered, flows, items, number, optional, string, strings, Answer};
use super::functional_run::{self, all_shown, kept, pair, path, shown, shown_refs, Kept};
use super::{codex_verify, text, Args, BadRequest, Op, Outcome};
use crate::codex_bridge::{self, Bridge};
use crate::codex_build as cb;
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[("codex_build.run", calls)];

fn constants() -> Value {
    dict(vec![
        ("DIGEST_VERSION", string(cb::DIGEST_VERSION)),
        ("MAX_ENTRIES", Value::int(cb::MAX_ENTRIES as i64)),
        ("RECORD_NAME", string(cb::RECORD_NAME)),
        ("LOCK_NAME", string(cb::LOCK_NAME)),
        ("SCHEMA_VERSION", Value::int(cb::SCHEMA_VERSION)),
        ("SANDBOX_LIMITS", strings(&codex_bridge::SANDBOX_LIMITS)),
    ])
}

/// The parts of a bridge.
fn shown_bridge(bridge: &Bridge) -> Value {
    let links = bridge.writable_links();
    let links = links.iter().map(|(name, to)| pair(name, to)).collect();
    let refused = bridge.refused.iter();
    let refused = refused.map(|item| pair(&item.pattern, &item.reason));
    let config: Vec<&str> = bridge.built.config_text.split('\n').collect();
    let state = ["HEAD", "config", "index"].map(OsStr::new).into_iter();
    let state = state.filter(|name| bridge.git_state.contains_key(*name));
    dict(vec![
        ("work_item_id", string(&bridge.work_item_id)),
        ("head", string(&bridge.candidate.head)),
        ("clone", shown(bridge.clone_dir())),
        ("origin", shown(bridge.origin())),
        ("out", shown(bridge.out())),
        ("writable_dir", shown(bridge.writable_dir())),
        ("check_dir", shown(bridge.check_dir())),
        ("writable", strings(&bridge.writable)),
        ("writable_links", Value::List(links)),
        ("refused", Value::List(refused.collect())),
        ("refs", shown_refs(&bridge.refs)),
        ("git_state", Value::List(state.map(shown).collect())),
        ("argv", all_shown(&bridge.built.argv)),
        ("config", strings(&config)),
    ])
}

fn call(
    name: &str,
    args: &[Value],
    keep: &mut Kept,
    bridges: &mut HashMap<String, Bridge>,
    interrupts: &Interrupts,
) -> Answer {
    let any = |index: usize| args.get(index).unwrap_or(&Value::None);
    let arg = |index: usize| text(any(index));
    Ok(match name {
        "build_constants" => constants(),
        "digest" => {
            let digest = cb::build_digest(&path(any(0))?, arg(1)?);
            string(digest.unwrap_or_else(|| "no digest".to_owned()))
        }
        "is_verified" => {
            let verified = cb::is_verified(&path(any(0))?, &path(any(1))?, arg(2)?)?;
            Value::List(vec![
                Value::Bool(verified.ok()),
                optional(verified.digest),
                optional(verified.reason),
            ])
        }
        "read_verified" => {
            let (builds, note) = cb::read_verified(&path(any(0))?)?;
            Value::List(vec![Value::Dict(builds), optional(note)])
        }
        "record_verified" => {
            let Value::Dict(entry) = any(2) else {
                return Err(BadRequest("an entry is an object".to_owned()).into());
            };
            shown(cb::record_verified(&path(any(0))?, arg(1)?, entry.clone())?)
        }
        "build_bridge" => {
            let candidate = kept(&keep.candidates, any(1))?;
            let bridge = with_plan(any(3), |plan| {
                let bridge = codex_bridge::build_bridge(candidate, arg(2)?, plan, interrupts)?;
                let shown = shown_bridge(&bridge);
                bridges.insert(arg(0)?.to_owned(), bridge);
                Ok(shown)
            });
            bridge?
        }
        "bridge_bound" => strings(&codex_bridge::check_bound(
            kept(bridges, any(0))?,
            interrupts,
        )?),
        "bridge_prompt" => {
            let bridge = kept(bridges, any(0))?;
            string(codex_bridge::prompt(
                bridge,
                &flows(any(1))?,
                number(any(2))?,
            ))
        }
        _ => match codex_verify::call(name, args, interrupts)? {
            Some(answer) => answer,
            None => functional_run::call(name, args, keep, interrupts)?,
        },
    })
}

fn calls(args: &Args) -> Result<Outcome, BadRequest> {
    let (mut keep, mut bridges) = (Kept::default(), HashMap::new());
    let interrupts = Interrupts::never();
    let mut answers = Vec::new();
    for request in items(args.required(0, "requests")?)? {
        let [name, args @ ..] = items(request)? else {
            return Err(BadRequest("a call has a name".to_owned()));
        };
        let answer = call(text(name)?, args, &mut keep, &mut bridges, &interrupts);
        answers.push(dict(vec![answered(answer)?]));
    }
    Ok(Outcome::Value(Value::List(answers)))
}
