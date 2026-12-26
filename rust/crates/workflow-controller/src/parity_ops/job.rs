//! The operation of `job`: `job.call`, whose first argument names the function.
//! `rust/parity/components/controller/adapters/job_wrappers.py` is the Python side.

use std::path::Path;

use super::contract::{dict, entries, interrupts, list, text_option};
use super::managed::outcome;
use super::{text, Args, BadRequest, Op, Outcome};
use crate::decision::{phase_to_wire, Phase};
use crate::job::{self, RuntimeRoots};
use crate::managed_repo::{ManagedRepository, ManagerRun, TargetProtocol};
use crate::milestone_branch::{
    Gate, Outcome as Preflight, Proceed, GATE_CHECKS_PENDING, GATE_DIRTY_TREE,
};
use crate::target_state;
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[("job.call", call)];

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn wire(phase: Phase) -> Value {
    string(phase_to_wire(&phase))
}

fn call(args: &Args) -> Result<Outcome, BadRequest> {
    let name = text(args.required(0, "name")?)?;
    let root = Path::new(text(args.required(1, "root")?)?);
    let interrupts = &interrupts(args)?;
    let work_item = text_option(args, "work_item")?;
    Ok(outcome(match name {
        "capture_pre_state" => (|| {
            let snapshot = target_state::read(root)?;
            let item = target_state::select_work_item(&snapshot, work_item)?;
            let captured = job::PreState::capture(root, &snapshot, item, interrupts)?;
            Ok(captured.to_record())
        })(),
        "observe_post_phase" => {
            let pre_state = args.required(2, "pre_state")?;
            job::observe_post_phase(root, work_item, pre_state).map(wire)
        }
        "installed_release" => job::installed_release(root).map(|found| match found {
            Ok(release) => Value::List(vec![string(release), Value::None]),
            Err(error) => {
                let error = dict(vec![
                    ("code", string(error.code)),
                    ("message", string(error.message)),
                ]);
                Value::List(vec![Value::None, error])
            }
        }),
        "refuse_changed_release" => {
            let preflight = preflight(args.required(2, "preflight")?)?;
            let events = list(args.required(3, "events")?)?;
            let repo = admitted(root, args.required(4, "admitted")?)?;
            job::refuse_changed_release(&repo, &preflight, &events, interrupts)
                .map(|()| Value::None)
        }
        "usage_limit_of" => {
            let record = args.required(2, "record")?;
            Ok(job::usage_limit_of(record).unwrap_or(Value::None))
        }
        "resolution" | "ending" => {
            let record = args.required(2, "record")?;
            let runtime = Path::new(text(args.required(3, "runtime_root")?)?);
            let write = text_option(args, "write_root")?.map_or(runtime, Path::new);
            let roots = RuntimeRoots {
                read: runtime,
                write,
            };
            let outcome = args.required(4, "worker_outcome")?;
            let resolve = match name {
                "ending" => job::job_ending,
                _ => job::protocol_resolution,
            };
            resolve(record, root, roots, outcome, interrupts).map(Value::Dict)
        }
        name => return Err(BadRequest(format!("no function {name}"))),
    }))
}

/// The repository that a case states: `{"version", "release", "digests"}`. Without a release it has
/// no protocol.
fn admitted(root: &Path, stated: &Value) -> Result<ManagedRepository, BadRequest> {
    let word = |key: &str| match stated.get(key) {
        None | Some(Value::None) => Ok(None),
        Some(found) => text(found).map(|found| Some(found.to_owned())),
    };
    let nothing = || ManagerRun {
        returncode: 0,
        stdout: String::new(),
        stderr: String::new(),
    };
    let digests = stated.get("digests").map(entries).transpose()?;
    Ok(ManagedRepository {
        root: root.to_owned(),
        manifest: Value::None,
        workflow_version: word("version")?.unwrap_or_default(),
        profile: String::new(),
        verify: nothing(),
        status: nothing(),
        target_protocol: word("release")?.map(|release| TargetProtocol {
            version: "1.0".to_owned(),
            release,
        }),
        script_digests: digests.map(|digests| digests.into_iter().collect()),
        protocol_action_ids: None,
        drift: None,
    })
}

/// `{"gate": CODE}` or `{"action": ACTION}`.
fn preflight(value: &Value) -> Result<Preflight, BadRequest> {
    if let Some(code) = value.get("gate") {
        let code = text(code)?;
        let known = [GATE_CHECKS_PENDING, GATE_DIRTY_TREE];
        let code = known.into_iter().find(|known| *known == code);
        return Ok(Preflight::Gate(Gate {
            code: code.ok_or_else(|| BadRequest("not a gate of this operation".to_owned()))?,
            work_item_id: None,
            branch: None,
            message: String::new(),
            exits: Vec::new(),
            merge_method: "squash",
            waitable: false,
        }));
    }
    let action = value.get("action").map(text).transpose()?;
    let known = ["none", "closed_out", "bound"];
    let action = known.into_iter().find(|known| Some(*known) == action);
    Ok(Preflight::Proceed(Proceed {
        action: action.ok_or_else(|| BadRequest("not an action of this operation".to_owned()))?,
        ..Proceed::default()
    }))
}
