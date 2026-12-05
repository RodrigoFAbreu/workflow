//! The parity-harness operations of the slice 3c-2 helpers (`pure_state.<function>` ops of
//! `workflow-core-parity-shim`; the dispatch continues from `pure_state_ops`). Arguments, frames
//! and the Python wrappers (`ps_*` in `rust/parity/adapters/parity_wrappers.py`) follow the
//! conventions of slice 3c-1: a `Path` travels as a string, bytes as a Latin-1 string.

use std::path::Path;

use serde_json::{json, Map, Value};

use crate::errors::WorkflowError;
use crate::fingerprint_ops::Frame;
use crate::json::compact_sorted_bytes;
use crate::pure_state::reconciliation::{EvidenceByItem, ReconTable, DEFAULT_PLAN_PATH};
use crate::pure_state::views::ItemView;
use crate::pure_state::{
    amendment, authorization, checkpoint, dispositions, file_digests, reconciliation,
};
use crate::pure_state_ops::{
    json_frame, null_frame, outcome, str_frame, strings_json, BadArgs, Call,
};
use crate::pyfmt::conv::PyInt;
use crate::pyfmt::os::path_text;
use crate::pyfmt::{py_int, py_type_name};

/// The `view` of `_history` / `_entry` / `_shows_resolved`: `null` or an item view object.
fn view_arg(v: &Value) -> Result<Option<ItemView>, BadArgs> {
    match v {
        Value::Null => Ok(None),
        Value::Object(o) => match o.get("history") {
            Some(Value::Array(history)) => Ok(Some(ItemView {
                history: history.clone(),
                amendment_base_commit: o
                    .get("amendment_base_commit")
                    .cloned()
                    .unwrap_or(Value::Null),
                state_revision: o.get("state_revision").cloned().unwrap_or(Value::Null),
            })),
            _ => Err("a view needs a history list".to_string()),
        },
        _ => Err("a view is null or an object".to_string()),
    }
}

/// `seq` of `_entry`: an `int` (a bool counts), clamped to `i64`; any other type is the
/// `TypeError` of `seq >= 1`.
fn seq_arg(v: &Value) -> Result<i64, WorkflowError> {
    match py_int(v) {
        Some((neg, digits)) => Ok(match digits.parse::<i64>() {
            Ok(n) if neg => -n,
            Ok(n) => n,
            Err(_) if neg => i64::MIN,
            Err(_) => i64::MAX,
        }),
        None => Err(WorkflowError::builtin(
            "TypeError",
            format!(
                "'>=' not supported between instances of '{}' and 'int'",
                py_type_name(v)
            ),
        )),
    }
}

/// What `py_call` answers for a value: a `str` is a `#str` frame, anything else compact JSON.
fn value_frame(v: &Value) -> Frame {
    match v {
        Value::String(s) => str_frame(s.clone()),
        other => json_frame(other),
    }
}

fn bytes_frame(payload: Vec<u8>) -> Frame {
    Frame {
        tag: "bytes",
        payload,
    }
}

fn ints_json(items: &[PyInt]) -> Value {
    let text = format!(
        "[{}]",
        items
            .iter()
            .map(|i| format!("{}{}", if i.neg { "-" } else { "" }, i.digits))
            .collect::<Vec<_>>()
            .join(",")
    );
    serde_json::from_str(&text).expect("decimal integers")
}

/// `dict[int, ...]` as `json.dumps(sort_keys=True)` writes it: the keys in numeric order.
fn int_keyed_frame(mut rows: Vec<(PyInt, String, Vec<u8>)>) -> Frame {
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = b"{".to_vec();
    for (i, (_, key, body)) in rows.iter().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        out.extend(compact_sorted_bytes(&Value::String(key.clone())).expect("a string"));
        out.push(b':');
        out.extend(body);
    }
    out.push(b'}');
    Frame {
        tag: "json",
        payload: out,
    }
}

fn table_frame(table: &ReconTable) -> Frame {
    int_keyed_frame(
        table
            .iter()
            .map(|(item, row)| {
                let body = compact_sorted_bytes(&json!({
                    "status": row.status, "owner": row.owner, "topic": row.topic,
                }))
                .expect("strings");
                (item.clone(), item.digits.clone(), body)
            })
            .collect(),
    )
}

fn evidence_frame(evidence: &EvidenceByItem) -> Frame {
    int_keyed_frame(
        evidence
            .entries
            .iter()
            .map(|(key, text)| {
                let order = PyInt::from_value(key).expect("an int key");
                let shown = match key {
                    Value::Bool(b) => b.to_string(),
                    _ => format!("{}{}", if order.neg { "-" } else { "" }, order.digits),
                };
                (
                    order,
                    shown,
                    compact_sorted_bytes(&Value::String(text.clone())).expect("a string"),
                )
            })
            .collect(),
    )
}

/// Run the op `pure_state.<name>` of this slice; `Ok(None)` when `name` is not one of them.
pub(crate) fn call(name: &str, c: &Call) -> Result<Option<Frame>, BadArgs> {
    let (a0, a1, a2) = (Some(0), Some(1), Some(2));
    let frame = match name {
        "_canonical_json_bytes" => outcome(
            amendment::canonical_json_bytes(c.value(a0, "value")?),
            bytes_frame,
        ),
        "_entry" => {
            let view = view_arg(c.value(a0, "view")?)?;
            outcome(seq_arg(c.value(a1, "seq")?), |seq| {
                value_frame(amendment::entry(view.as_ref(), seq).unwrap_or(&Value::Null))
            })
        }
        "_expand_reconciliation_items_cell" => outcome(
            reconciliation::expand_reconciliation_items_cell(c.string(a0, "cell")?),
            |items| json_frame(&ints_json(&items)),
        ),
        "_finding_disposition_problems" => outcome(
            dispositions::finding_disposition_problems(c.value(a0, "key")?, c.value(a1, "entry")?),
            |p| json_frame(&strings_json(p)),
        ),
        "_history" => {
            let view = view_arg(c.value(a0, "view")?)?;
            json_frame(&Value::Array(amendment::history(view.as_ref()).to_vec()))
        }
        "_identity_repair_clause" => outcome(
            authorization::identity_repair_clause(c.value(a0, "evidence")?),
            str_frame,
        ),
        "_journal_tokens" => outcome(amendment::journal_tokens(c.value(a0, "journal")?), |t| {
            json_frame(&Value::Array(t))
        }),
        "_none_witness" => json_frame(&amendment::none_witness(c.value(a0, "work_item_id")?)),
        "_parse_reconciliation_table_text" => outcome(
            reconciliation::parse_reconciliation_table_text(c.string(a0, "text")?),
            |t| table_frame(&t),
        ),
        "_parse_reconciliation_table_working_tree" => {
            let plan = match c.get(a1, "plan_path") {
                None | Some(Value::Null) => DEFAULT_PLAN_PATH,
                Some(Value::String(s)) => s.as_str(),
                Some(_) => return Err("plan_path must be a string or null".to_string()),
            };
            outcome(
                reconciliation::parse_reconciliation_table_working_tree(
                    c.string(a0, "repo_root")?,
                    plan,
                ),
                |t| table_frame(&t),
            )
        }
        "_path_marker" => outcome(
            file_digests::path_marker(Path::new(c.string(a0, "path")?)),
            str_frame,
        ),
        "_pinned_resolution" => {
            outcome(amendment::pinned_resolution(c.value(a0, "journal")?), |r| {
                json_frame(&r.map_or(Value::Null, |(seq, entry, digest)| {
                    json!([seq, entry, digest])
                }))
            })
        }
        "_read_json_from_working_tree" => outcome(
            reconciliation::read_json_from_working_tree(
                c.string(a0, "repo_root")?,
                Path::new(c.string(a1, "rel_path")?),
            ),
            |v| value_frame(&v),
        ),
        "_reconciliation_evidence_by_item" => outcome(
            reconciliation::reconciliation_evidence_by_item(
                c.string(a0, "repo_root")?,
                c.value(a1, "work_item_id")?,
            ),
            |e| evidence_frame(&e),
        ),
        "_resolve_reconciliation_owner" => outcome(
            reconciliation::resolve_reconciliation_owner(
                c.string(a0, "status")?,
                c.string(a1, "owner_cell")?,
            ),
            str_frame,
        ),
        "_resolve_reconciliation_status" => outcome(
            reconciliation::resolve_reconciliation_status(c.string(a0, "status_cell")?),
            str_frame,
        ),
        "_resolved_witness_from" => outcome(
            amendment::resolved_witness_from(
                c.value(a0, "base")?,
                c.value(None, "entry")?,
                c.value(None, "commit")?,
            ),
            |w| json_frame(&w),
        ),
        "_shows_resolved" => {
            let view = view_arg(c.value(a0, "view")?)?;
            match seq_arg(c.value(a1, "seq")?) {
                Ok(seq) => outcome(amendment::shows_resolved(view.as_ref(), seq), |b| {
                    json_frame(&json!(b))
                }),
                Err(e) => outcome::<()>(Err(e), |()| json_frame(&Value::Null)),
            }
        }
        "_split_markdown_table_row" => json_frame(&strings_json(
            reconciliation::split_markdown_table_row(c.string(a0, "line")?),
        )),
        "_state_file_digest" => outcome(
            file_digests::state_file_digest(Path::new(c.string(a0, "repo_root")?)),
            |d| d.map_or_else(|| json_frame(&Value::Null), str_frame),
        ),
        "_table_cell" => str_frame(dispositions::table_cell(c.value(a0, "text")?)),
        "_unrecorded_local_amendment" => outcome(
            amendment::unrecorded_local_amendment(
                c.string(a0, "repo_root")?,
                c.value(a1, "work_item_id")?,
                c.value(a2, "witness")?,
            ),
            |r| r.map_or_else(|| json_frame(&Value::Null), str_frame),
        ),
        "_witness_template" => {
            let (id, fields): (&Value, Map<String, Value>) = match c.args.first() {
                Some(id) => (id, c.kwargs.clone()),
                None => {
                    let mut fields = c.kwargs.clone();
                    let id = c
                        .kwargs
                        .get("work_item_id")
                        .ok_or("missing argument work_item_id")?;
                    fields.remove("work_item_id");
                    (id, fields)
                }
            };
            outcome(amendment::witness_template(id, &fields), |w| json_frame(&w))
        }
        "abandoned_guard_recovery_authorization_literal" => outcome(
            authorization::abandoned_guard_recovery_authorization_literal(
                c.value(a0, "work_item_id")?,
                c.value(a1, "evidence")?,
            ),
            str_frame,
        ),
        "amendment_request_projection_sha256" => outcome(
            amendment::amendment_request_projection_sha256(c.value(a0, "entry")?),
            str_frame,
        ),
        "amendment_resolution_clear_literal" => {
            str_frame(amendment::amendment_resolution_clear_literal(
                c.value(a0, "work_item_id")?,
                c.value(a1, "witness_sha256")?,
            ))
        }
        "amendment_resolution_projection_sha256" => outcome(
            amendment::amendment_resolution_projection_sha256(c.value(a0, "entry")?),
            str_frame,
        ),
        "amendment_witness_clear_literal" => str_frame(amendment::amendment_witness_clear_literal(
            c.value(a0, "work_item_id")?,
            c.value(a1, "witness_sha256")?,
        )),
        "checkpoint_start_release_confirmation" => {
            str_frame(authorization::checkpoint_start_release_confirmation(
                c.value(a0, "work_item_id")?,
                c.value(a1, "checkpoint_id")?,
                c.value(a2, "claim_ref")?,
            ))
        }
        "finding_dispositions_path" => str_frame(path_text(
            &dispositions::finding_dispositions_path(c.value(a0, "work_item_id")?),
        )),
        "finding_dispositions_record_path" => str_frame(path_text(
            &dispositions::finding_dispositions_record_path(c.value(a0, "work_item_id")?),
        )),
        "finding_dispositions_report" => outcome(
            dispositions::finding_dispositions_report(
                c.string(a0, "repo_root")?,
                c.value(a1, "state")?,
                c.value(a2, "work_item_id")?,
            ),
            |r| json_frame(&Value::Array(r)),
        ),
        "read_finding_dispositions" => outcome(
            dispositions::read_finding_dispositions(
                c.string(a0, "repo_root")?,
                c.value(a1, "work_item_id")?,
            ),
            |m| json_frame(&Value::Object(m)),
        ),
        "render_finding_dispositions" => outcome(
            dispositions::render_finding_dispositions(
                c.string(a0, "repo_root")?,
                c.value(a1, "state")?,
                c.value(a2, "work_item_id")?,
            ),
            |r| r.map_or_else(|| json_frame(&Value::Null), str_frame),
        ),
        "select_next_checkpoint" => outcome(
            checkpoint::select_next_checkpoint(c.value(a0, "work_item")?, c.value(a1, "registry")?),
            |r| value_frame(&r.unwrap_or(Value::Null)),
        ),
        "takeover_authorization_literal" => outcome(
            authorization::takeover_authorization_literal(
                c.value(a0, "work_item_id")?,
                c.value(a1, "evidence")?,
                c.value(a2, "checkpoint_id")?,
            ),
            str_frame,
        ),
        "validate_checkpoint_start_release_confirmation" => null_frame(
            authorization::validate_checkpoint_start_release_confirmation(
                c.value(a0, "text")?,
                c.value(None, "work_item_id")?,
                c.value(None, "checkpoint_id")?,
                c.value(None, "claim_ref")?,
            ),
        ),
        "write_finding_dispositions_record" => outcome(
            dispositions::write_finding_dispositions_record(
                c.string(a0, "repo_root")?,
                c.value(a1, "state")?,
                c.value(a2, "work_item_id")?,
            ),
            |paths| json_frame(&strings_json(paths.iter().map(|p| path_text(p)))),
        ),
        _ => return crate::pure_state_ops3::call(name, c),
    };
    Ok(Some(frame))
}
