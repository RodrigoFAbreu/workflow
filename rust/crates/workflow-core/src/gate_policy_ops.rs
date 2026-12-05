//! The parity-harness operations of slice GP-1: the `gate_policy.<function>` ops of
//! `workflow-core-parity-shim`. Each takes the JSON `args`/`kwargs` of the Python call
//! (`workflow_gate_policy.<function>` itself, or a `gp_*` wrapper in
//! `rust/parity/adapters/parity_wrappers.py` where an argument is bytes, a `*parts` tuple or a
//! dict mutated in place) and answers one frame. Bytes travel as Latin-1 strings.

use serde_json::{Map, Value};

use crate::fingerprint_ops::Frame;
use crate::gate_policy as gp;
use crate::gate_policy_evidence as ev;
use crate::pure_state_ops::{
    json_frame, null_frame, outcome, str_frame, strings_json, BadArgs, Call,
};

fn bytes_frame(bytes: Vec<u8>) -> Frame {
    Frame {
        tag: "bytes",
        payload: bytes,
    }
}

fn opt_str_frame(s: Option<String>) -> Frame {
    s.map_or_else(|| json_frame(&Value::Null), str_frame)
}

fn opt_json_frame(v: Option<Value>) -> Frame {
    json_frame(&v.unwrap_or(Value::Null))
}

fn strings(v: Vec<String>) -> Frame {
    json_frame(&strings_json(v))
}

/// Run the op `gate_policy.<name>`; `Ok(None)` when `op` is not one of this slice's ops.
pub fn call(
    op: &str,
    args: &[Value],
    kwargs: &Map<String, Value>,
) -> Result<Option<Frame>, BadArgs> {
    let Some(name) = op.strip_prefix("gate_policy.") else {
        return Ok(None);
    };
    let c = Call { args, kwargs };
    let (a0, a1, a2) = (Some(0), Some(1), Some(2));
    let frame = match name {
        // --- schema, resolved form, digest
        "policy_errors" => strings(gp::policy_errors(c.value(a0, "policy")?)),
        "validate_policy" => null_frame(gp::validate_policy(c.value(a0, "policy")?)),
        "resolve_policy" => outcome(gp::resolve_policy(c.value(a0, "policy")?), |v| {
            json_frame(&v)
        }),
        "resolved_errors" => strings(gp::resolved_errors(c.value(a0, "resolved")?)),
        "canonical_bytes" => outcome(gp::canonical_bytes(c.value(a0, "value")?), bytes_frame),
        "policy_digest" => outcome(gp::policy_digest(c.value(a0, "policy")?), str_frame),
        // --- stricter / looser
        "stricter" => outcome(gp::stricter(c.value(a0, "a")?, c.value(a1, "b")?), |v| {
            json_frame(&v)
        }),
        "loosened_fields" => outcome(
            gp::loosened_fields(c.value(a0, "before")?, c.value(a1, "after")?),
            strings,
        ),
        "tightened_fields" => outcome(
            gp::tightened_fields(c.value(a0, "before")?, c.value(a1, "after")?),
            strings,
        ),
        // --- confirmation, records
        "validate_gate_policy_confirmation" => null_frame(gp::validate_gate_policy_confirmation(
            c.value(a0, "text")?,
            c.value(a1, "digest")?,
        )),
        "adoption_record_errors" => {
            outcome(gp::adoption_record_errors(c.value(a0, "record")?), strings)
        }
        "floor_record_errors" => outcome(gp::floor_record_errors(c.value(a0, "record")?), strings),
        // --- byte parsers
        "_parse_gp" => outcome(gp::parse_gp(&c.bytes(a0, "raw")?), |(a, f)| {
            json_frame(&Value::Array(vec![a, f]))
        }),
        "_parse_policy_bytes" => outcome(gp::parse_policy_bytes(&c.bytes(a0, "raw")?), |v| {
            json_frame(&v)
        }),
        // --- resolved-form helpers, lowering, notice
        "_adopted_resolved" => outcome(
            gp::adopted_resolved(c.value(a0, "adoption")?),
            opt_json_frame,
        ),
        "_floor_resolved" => opt_json_frame(gp::floor_resolved(c.value(a0, "floor")?)),
        "_base_resolved" => outcome(gp::base_resolved(c.value(a0, "adoption")?), |v| {
            json_frame(&v)
        }),
        "_effective_floor_of" => outcome(
            gp::effective_floor_of(c.value(a0, "adoption")?, c.value(a1, "floor")?),
            |v| json_frame(&v),
        ),
        "adoption_lowering" => outcome(
            gp::adoption_lowering(
                c.value(a0, "adoption_before")?,
                c.value(a1, "floor_before")?,
                c.value(a2, "policy")?,
            ),
            strings,
        ),
        "adoption_merge_notice" => {
            outcome(gp::adoption_merge_notice(c.value(a0, "cause")?), str_frame)
        }
        // --- verify, gates
        "unreferenced_runs" => outcome(ev::unreferenced_runs(c.value(a0, "state")?), strings),
        "gate_mode" => outcome(
            ev::gate_mode(
                c.value(a0, "effective")?,
                c.value(a1, "gate_id")?,
                c.value(a2, "governing_version")?,
            ),
            str_frame,
        ),
        "reviewer_family" => opt_str_frame(ev::reviewer_family(c.value(a0, "value")?)),
        "distinct_reviewer_models" => outcome(
            ev::distinct_reviewer_models(c.value(a0, "local_entry")?, c.value(a1, "manual_entry")?),
            |(met, detail)| {
                json_frame(&Value::Array(vec![Value::Bool(met), Value::String(detail)]))
            },
        ),
        "ledger_entry_sha256" => outcome(
            ev::ledger_entry_sha256(c.value(a0, "entry")?),
            opt_str_frame,
        ),
        "_review_gate_requirements" => outcome(
            ev::review_gate_requirements(c.value(a0, "inputs")?, c.value(a1, "require")?),
            |v| json_frame(&Value::Array(v)),
        ),
        "_req" => json_frame(&ev::req(
            c.value(a0, "requirement_id")?,
            c.value(a1, "met")?,
            c.value(a2, "detail")?,
        )),
        "requires_pr_approved" => {
            outcome(ev::requires_pr_approved(c.value(a0, "effective")?), |b| {
                json_frame(&Value::Bool(b))
            })
        }
        // --- gate evidence
        "is_retired_legacy_item" => json_frame(&Value::Bool(ev::is_retired_legacy_item(
            c.value(a0, "work_item")?,
        ))),
        "empty_gate_evidence" => json_frame(&ev::empty_gate_evidence()),
        "gate_evidence_of" => outcome(ev::gate_evidence_of(c.value(a0, "work_item")?), |v| {
            json_frame(&v)
        }),
        "_fact_errors" => strings(ev::fact_errors(
            c.string(a0, "label")?,
            c.value(a1, "fact")?,
            c.string(a2, "source")?,
        )),
        "gate_evidence_errors" => strings(ev::gate_evidence_errors(c.value(a0, "evidence")?)),
        "key_string" => {
            let parts = c
                .value(a0, "parts")?
                .as_array()
                .ok_or("argument parts must be a list")?;
            outcome(ev::key_string(parts), str_frame)
        }
        "_work_item" => outcome(
            ev::work_item(c.value(a0, "state")?, c.value(a1, "work_item_id")?),
            |v| json_frame(&v),
        ),
        "_with_evidence" => outcome(
            ev::with_evidence(
                c.value(a0, "state")?,
                c.value(a1, "work_item_id")?,
                c.value(a2, "evidence")?,
            ),
            |v| json_frame(&v),
        ),
        "_next_seq" => {
            let mut evidence = c.value(a0, "evidence")?.clone();
            outcome(ev::next_seq(&mut evidence), |seq| {
                json_frame(&Value::Array(vec![evidence, seq]))
            })
        }
        // --- cause table, query trigger
        "cause_key" => outcome(
            ev::cause_key(c.value(a0, "cause")?, c.value(a1, "fact")?),
            opt_str_frame,
        ),
        "evidential_causes" => outcome(
            ev::evidential_causes(c.value(a0, "position")?, c.value(a1, "fact")?),
            strings,
        ),
        "pr_key_actionable" => outcome(
            ev::pr_key_actionable(
                c.value(a0, "policy")?,
                c.value(a1, "fact")?,
                c.value(a2, "cause")?,
            ),
            |b| json_frame(&Value::Bool(b)),
        ),
        "_fact_signature" => outcome(ev::fact_signature(c.value(a0, "fact")?), |v| json_frame(&v)),
        "pr_query_trigger" => outcome(
            ev::pr_query_trigger(
                c.value(a0, "state")?,
                c.value(a1, "work_item_id")?,
                c.value(a2, "policy")?,
            ),
            |b| json_frame(&Value::Bool(b)),
        ),
        _ => {
            return match crate::gate_policy_history_ops::call(name, &c)? {
                Some(f) => Ok(Some(f)),
                None => crate::gate_policy_evidence_git_ops::call(name, &c),
            }
        }
    };
    Ok(Some(frame))
}
