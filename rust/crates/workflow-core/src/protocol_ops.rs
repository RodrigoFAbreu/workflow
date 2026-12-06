//! The parity-harness operations of slice P1 (`protocol.<function>` ops of
//! `workflow-core-parity-shim`): each takes the JSON `args`/`kwargs` of the Python call, calls
//! the function of `protocol_lookup` and answers a harness frame. The two row methods are
//! answered through the wrappers `protocol_row_covers` and `protocol_remedy_commands_for` of
//! `rust/parity/adapters/parity_wrappers.py` (`ROWS_BY_ID[row_id].<method>(...)`).

use serde_json::{json, Map, Value};

use crate::fingerprint_ops::Frame;
use crate::protocol_lookup as lookup;
use crate::pure_state_ops::{json_frame, outcome, BadArgs, Call};

/// Run the op `protocol.<name>`; `Ok(None)` when the name is not one of this layer's ops.
pub fn call(
    op: &str,
    args: &[Value],
    kwargs: &Map<String, Value>,
) -> Result<Option<Frame>, BadArgs> {
    let Some(name) = op.strip_prefix("protocol.") else {
        return Ok(None);
    };
    let c = Call { args, kwargs };
    let (a0, a1, a2, a3) = (Some(0), Some(1), Some(2), Some(3));
    let frame = match name {
        "phase_legal_for_version" => outcome(
            lookup::phase_legal_for_version(
                c.value(a0, "phase")?,
                c.value(a1, "governing_workflow_version")?,
            ),
            |legal| json_frame(&json!(legal)),
        ),
        "edge_is_legal" => outcome(
            lookup::edge_is_legal(
                c.value(a0, "action_id")?,
                c.value(a1, "source")?,
                c.value(a2, "target")?,
                c.value(a3, "version")?,
            ),
            |legal| json_frame(&json!(legal)),
        ),
        "render_action" => outcome(
            lookup::render_action(
                c.value(a0, "action_id")?,
                c.value(a1, "work_item_id")?,
                c.get(None, "arguments").unwrap_or(&Value::Null),
            ),
            |rendered| json_frame(&rendered),
        ),
        "row_covers" => {
            let (row_id, phase, version) = (
                c.value(a0, "row_id")?,
                c.value(a1, "phase")?,
                c.value(a2, "version")?,
            );
            outcome(
                lookup::row_meta(row_id).and_then(|row| lookup::row_covers(row, phase, version)),
                |covers| json_frame(&json!(covers)),
            )
        }
        "remedy_commands_for" => {
            let (row_id, phase, version) = (
                c.value(a0, "row_id")?,
                c.value(a1, "phase")?,
                c.value(a2, "version")?,
            );
            outcome(
                lookup::row_meta(row_id)
                    .and_then(|row| lookup::remedy_commands_for(row, phase, version)),
                |commands| json_frame(&json!(commands)),
            )
        }
        "op_describe" => json_frame(&lookup::op_describe()),
        _ => return Ok(None),
    };
    Ok(Some(frame))
}
