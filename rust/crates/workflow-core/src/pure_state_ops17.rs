//! The parity-harness operations of slice R1 (the gate-evidence recorders of
//! `workflow_state.py`, step 6): the `pure_state.<function>` ops of `workflow-core-parity-shim`,
//! dispatched from `pure_state_ops15`, which hands on to this module any name it does not know,
//! with the unstripped name; this module hands its own unknown names on to `pure_state_ops16`. The Python wrappers are the `ps17_*`
//! functions of `rust/parity/adapters/parity_wrappers.py`.
//!
//! Both ops run the `setup` steps (slice GP-2's) in the working directory, then the call against
//! the real git with one [`GpCache`] and a `FixedRootTemp`, as the wrappers do, and answer a list
//! of outcomes, one per call: `{"result": <the returned dict as json.dumps(indent=2)>}` (so a
//! case sees the key order Python built) or `{"raised": "<Class>: <message>"}`. Each entry of
//! the optional `then` list is a further call (its own `setup` steps first; `work_item_id`, the
//! record or payload, `now` and `repository` default to the first call's), so a case sees the
//! state file the earlier call left on disk being read again inside the next transaction.

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::fingerprint_ops::Frame;
use crate::forge::Forge;
use crate::gate_evidence_recorders as r;
use crate::gate_policy_history::{Gp, GpCache};
use crate::gate_policy_history_ops::run_steps;
use crate::git::{GitRunner, SystemGit};
use crate::pure_state_ops::{json_frame, BadArgs, Call};
use crate::pyfmt::dumps::dumps_indent2;
use crate::pyfmt::os::py_normalize;
use crate::temp::FixedRootTemp;
use crate::wferr::Error;

/// One call's outcome entry.
fn entry(r: Result<Value, Error>) -> Value {
    match r.and_then(|v| Ok(dumps_indent2(&v)?)) {
        Ok(text) => json!({"result": text}),
        Err(e) => json!({"raised": format!("{}: {}", e.class_name(), e.message())}),
    }
}

/// The `k` of a `then` step, else the first call's value.
fn pick<'a>(step: &'a Map<String, Value>, k: &str, first: &'a Value) -> &'a Value {
    step.get(k).unwrap_or(first)
}

/// Run the op `pure_state.<name>` of this slice; `Ok(None)` when `name` is not one of them. The
/// name arrives unstripped: an `ordered_` prefix is not an alias of these ops.
pub(crate) fn call(name: &str, c: &Call) -> Result<Option<Frame>, BadArgs> {
    let pr = match name {
        "record_functional_evidence" => false,
        "record_pr_fact" => true,
        _ => return crate::pure_state_ops16::call(name, c),
    };
    let root: PathBuf = py_normalize(Path::new(c.string(Some(0), "repo_root")?));
    let git = SystemGit::default();
    let cache = GpCache::new();
    let cx = Gp::new(&git as &dyn GitRunner, &cache);
    let temp = FixedRootTemp::new(".");
    let environ = crate::forge::SystemEnviron;
    let forge = Forge {
        git: &git,
        temp: &temp,
        environ: &environ,
    };
    let payload_key = if pr { "payload" } else { "record" };
    let null = Value::Null;
    let (first_id, first_payload) = (
        c.value(Some(1), "work_item_id")?,
        c.value(Some(2), payload_key)?,
    );
    let (first_now, first_repo) = (
        c.value(None, "now")?,
        c.get(None, "repository").unwrap_or(&null),
    );
    let then: &[Value] = match c.get(None, "then") {
        None | Some(Value::Null) => &[],
        Some(Value::Array(steps)) => steps,
        Some(_) => return Err("then must be a list".into()),
    };
    run_steps(c.get(None, "setup"))?;
    let mut out = Vec::new();
    for n in 0..=then.len() {
        let empty = Map::new();
        let step = match n.checked_sub(1) {
            None => &empty,
            Some(i) => then[i].as_object().ok_or("a then step is an object")?,
        };
        run_steps(step.get("setup"))?;
        let (id, now) = (
            pick(step, "work_item_id", first_id),
            pick(step, "now", first_now),
        );
        let payload = pick(step, payload_key, first_payload);
        let result = if pr {
            r::record_pr_fact(
                cx,
                &forge,
                &temp,
                &root,
                id,
                payload,
                now,
                pick(step, "repository", first_repo),
            )
        } else {
            r::record_functional_evidence(cx, &temp, &root, id, payload, now)
        };
        out.push(entry(result));
    }
    Ok(Some(json_frame(&Value::Array(out))))
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Map};

    use crate::pure_state_ops::call;

    /// The ops of slice R1 are reached through ops8 to ops15 with the name unstripped, so they do
    /// not answer to `pure_state.ordered_<op>`: the dispatcher refuses those as it refuses any
    /// unknown op. (A missing argument is a bad request, not an unknown op.)
    #[test]
    fn ordered_prefix_is_not_an_alias_of_a_slice_r1_op() {
        let kwargs = Map::new();
        let args = [json!("."), json!("w"), json!({}), json!("t")];
        for op in ["record_functional_evidence", "record_pr_fact"] {
            let err = call(&format!("pure_state.{op}"), &args[..1], &kwargs).err();
            assert_eq!(err, Some("missing argument work_item_id".into()), "{op}");
        }
        for op in [
            "ordered_record_functional_evidence",
            "ordered_record_pr_fact",
        ] {
            let full = format!("pure_state.{op}");
            let err = call(&full, &args, &kwargs).err();
            assert_eq!(err, Some(format!("unknown op {full}")), "{op}");
        }
    }
}
