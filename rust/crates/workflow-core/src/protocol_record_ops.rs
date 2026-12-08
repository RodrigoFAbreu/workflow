//! The parity-harness operations of slice P7 (`record-external-result` of `workflow_protocol.py`):
//! the `protocol.<function>` ops of `workflow-core-parity-shim` for `_record_evidence`,
//! `record_external_result` and `op_record_external_result`, reached from `protocol_ops`, which
//! hands on to this module any name it does not know. The Python wrappers are the
//! `protocol_*` functions of the slice P7 section of `rust/parity/adapters/parity_wrappers.py`.
//!
//! Each op runs the case's `setup` steps (slice GP-2's; the git fixtures' `origin`), then calls
//! the native function with the production seams, except two the harness fixes
//! (D-005): the clock of `_utc_now` is the case's `now` (the wrappers patch
//! `workflow_protocol._utc_now`, and nothing else), and temp names come from a `FixedRootTemp` (the
//! wrappers' `_g5c_fixed_temp`). The answer is the returned dict as its `json.dumps(indent=2)`
//! text (a `#str` frame, so the case sees the key order Python built), a raised `ProtocolError`
//! as its JSON view (as in slice P2) or any other exception as the usual exception frame. The
//! ingest's warning goes to stderr. `verdict_text`/`text` must be a `str` and `run_ref` a `str` or
//! `null`: the values the operation passes.

use std::path::Path;

use serde_json::Value;

use crate::clock::FixedClock;
use crate::fingerprint_ops::Frame;
use crate::forge::SystemEnviron;
use crate::git::SystemGit;
use crate::ids::SystemIds;
use crate::protocol_helpers::Raised;
use crate::protocol_record as rec;
use crate::pure_state_ops::{json_frame, str_frame, BadArgs, Call};
use crate::pyfmt::dumps::dumps_indent2;
use crate::pyfmt::py_path_str;
use crate::temp::FixedRootTemp;

/// The frame of one call: the result's `json.dumps(indent=2)` text, a `ProtocolError`'s view or
/// the exception frame.
fn frame(r: Result<serde_json::Value, Raised>) -> Frame {
    let r = r.and_then(|v| Ok(dumps_indent2(&v)?));
    match r {
        Ok(text) => str_frame(text),
        Err(Raised::Protocol(p)) => json_frame(&crate::protocol_ops::protocol_error_view(&p)),
        Err(Raised::Native(e)) => Frame {
            tag: "exception",
            payload: format!("{}: {}", e.class_name(), e.message()).into_bytes(),
        },
    }
}

/// `run_ref`: absent or `null` is `None`, else a `str`.
fn run_ref<'a>(c: &Call<'a>, index: usize) -> Result<Option<&'a str>, BadArgs> {
    match c.get(Some(index), "run_ref") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err("run_ref must be a str or null".into()),
    }
}

/// Run the op `protocol.<name>` of slice P7; `Ok(None)` when `name` is not one of them.
pub(crate) fn call(name: &str, c: &Call) -> Result<Option<Frame>, BadArgs> {
    if !matches!(
        name,
        "_record_evidence" | "record_external_result" | "op_record_external_result"
    ) {
        return Ok(None);
    }
    let (a0, a1, a2, a3) = (Some(0), Some(1), Some(2), Some(3));
    let root = py_path_str(c.string(a0, "repo_root")?);
    let root = Path::new(&root);
    crate::gate_policy_history_ops::run_steps(c.get(None, "setup"))?;
    let now = c.string(None, "now")?;
    let clock = FixedClock::from_stamp(now).ok_or("now must be a UTC stamp")?;
    let git = SystemGit::default();
    let temp = FixedRootTemp::new(".");
    let seams = rec::RecordSeams {
        git: &git,
        temp: &temp,
        ids: &SystemIds,
        clock: &clock,
        environ: &SystemEnviron,
    };
    let mut stderr = std::io::stderr();
    let out = match name {
        "_record_evidence" => rec::record_evidence(
            seams,
            root,
            c.value(a1, "work_item_id")?,
            c.string(a2, "kind")?,
            c.string(a3, "text")?,
            run_ref(c, 4)?,
        ),
        "record_external_result" => rec::record_external_result(
            seams,
            &mut stderr,
            root,
            c.value(a1, "work_item_id")?,
            c.value(a2, "kind")?,
            c.string(a3, "verdict_text")?,
            run_ref(c, 4)?,
        ),
        _ => rec::op_record_external_result(
            seams,
            &mut stderr,
            root,
            c.value(a1, "work_item")?,
            c.value(a2, "kind")?,
            c.string(a3, "input")?,
            run_ref(c, 4)?,
        ),
    };
    Ok(Some(frame(out)))
}
