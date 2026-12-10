//! Function parity entry points for slice P6.

use std::path::Path;

use serde_json::{json, Value};

use super::{
    classify, op_reconcile, read_decision, reconcile, reconcile_result, same_phase_proof,
    validate_decision,
};
use crate::fingerprint_ops::Frame;
use crate::git::SystemGit;
use crate::protocol_helpers::Raised;
use crate::protocol_next::NextActionEnv;
use crate::pure_state_ops::{json_frame, str_frame, BadArgs, Call};
use crate::pure_state_ops16::SetupEntries;
use crate::pyfmt::{py_path_str, py_type_name};
use crate::temp::SystemTempRoot;
use crate::wferr::Error;

pub(crate) fn call(name: &str, c: &Call) -> Result<Option<Frame>, BadArgs> {
    let (a0, a1, a2, a3) = (Some(0), Some(1), Some(2), Some(3));
    let out = match name {
        "read_decision" => match c.value(a0, "path")? {
            Value::String(path) => {
                let _entries = SetupEntries::create(c)?;
                read_decision(path)
            },
            other => Err(Error::builtin("TypeError", format!(
                "argument should be a str or an os.PathLike object where __fspath__ returns a str, not '{}'",
                py_type_name(other)
            )).into()),
        },
        "validate_decision" => validate_decision(c.value(a0, "decision")?).map(|id| json!(id)),
        "_same_phase_proof" => same_phase_proof(
            c.value(a0, "proof")?, c.value(a1, "decision")?, c.value(a2, "work_item")?,
            c.value(a3, "completed")?,
        ).map(Value::Bool).map_err(Raised::from),
        "_reconcile_result" => Ok(reconcile_result(
            c.string(a0, "cls")?,
            c.value(None, "source")?.clone(),
            c.value(None, "target")?.clone(),
            c.value(None, "evidence")?.clone(),
            c.value(None, "invalid_reasons")?.as_array().ok_or("invalid_reasons must be a list")?.clone(),
            c.value(None, "result_basis")?.clone(),
            c.value(None, "next_result")?.clone(),
        )),
        "_reconcile_classify" => {
            let action = c.string(None, "action_id")?;
            let allowed = c.value(None, "allowed")?.as_array().ok_or("allowed must be a list")?
                .iter().map(|value| value.as_str().ok_or("allowed must contain strings"))
                .collect::<Result<Vec<_>, _>>()?;
            let disposition = c.value(None, "disposition")?;
            let progress = c.value(None, "progress")?.as_bool().ok_or("progress must be bool")?;
            let mut reasons = c.value(None, "reasons")?.as_array().ok_or("reasons must be a list")?.clone();
            classify(action, &allowed, &mut reasons, disposition, || Ok(progress))
                .map(|class| json!({"class": class, "invalid_reasons": reasons}))
                .map_err(Raised::from)
        }
        "reconcile" | "op_reconcile" => {
            let root = py_path_str(c.string(a0, "repo_root")?);
            let root = Path::new(&root);
            let git = SystemGit::default();
            let env = NextActionEnv::new(&git, &SystemTempRoot);
            let work_item = c.get(None, "work_item_id").unwrap_or(&Value::Null);
            if name == "reconcile" {
                reconcile(env, root, c.value(a1, "decision")?, work_item)
            } else {
                op_reconcile(env, root, c.string(a1, "path")?, work_item)
            }
        }
        _ => return crate::protocol_record_ops::call(name, c),
    };
    Ok(Some(match out {
        Ok(Value::String(text)) => str_frame(text),
        Ok(value) => json_frame(&value),
        Err(Raised::Protocol(p)) => json_frame(&crate::protocol_ops::protocol_error_view(&p)),
        Err(Raised::Native(e)) => Frame {
            tag: "exception",
            payload: format!("{}: {}", e.class_name(), e.message()).into_bytes(),
        },
    }))
}
