//! The operation of the supervisor lock of `job`: `jobsupervisor.call`. Its first argument names the
//! function and its second one is an object with all that the function gets.
//! `rust/parity/components/controller/adapters/job_supervisor_wrappers.py` is the Python side.

use std::process::Command;

use workflow_core::pyfmt::os::path_text;

use super::contract::{dict, interrupts};
use super::job_record::{each, number, string, Given};
use super::managed::outcome;
use super::worker::OwnNamespace;
use super::{text, Args, BadRequest, Op, Outcome};
use crate::job;
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[("jobsupervisor.call", call)];

fn call(args: &Args) -> Result<Outcome, BadRequest> {
    let name = text(args.required(0, "name")?)?;
    let given = &Given(args.required(1, "given")?);
    let shown = |(answer, holders): (&str, Vec<i64>)| {
        let holders = holders.into_iter().map(Value::int).collect();
        Value::List(vec![string(answer), Value::List(holders)])
    };
    let result = match name {
        "probe" => {
            let root = given.path("runtime_root")?;
            let probe = |record: &Value| job::supervisor_probe(root, record);
            Ok(each(given.items("records")?, probe, shown))
        }
        "judge" => {
            let (answer, proc_root) = (given.text("answer")?, given.path("proc")?);
            let holders: Result<Vec<i64>, _> = given.items("holders")?.iter().map(number).collect();
            let holders = holders?;
            let _own = OwnNamespace::new(proc_root)?;
            let judge =
                |record: &Value| Ok(job::controllers(answer, holders.clone(), record, proc_root));
            Ok(each(given.items("records")?, judge, shown))
        }
        "lock" => {
            let interrupts = interrupts(args)?;
            let taken = job::supervisor_lock(
                given.path("runtime_root")?,
                given.text("job_id")?,
                given.value("record"),
                given.text("nothing_done")?,
                &interrupts,
            );
            match taken {
                Err(error) => Err(error),
                Ok(lock) => {
                    let look = given.list("look")?;
                    let path = path_text(lock.path());
                    let held = looked(&look)?;
                    drop(lock);
                    Ok(dict(vec![
                        ("path", string(path)),
                        ("held", string(held)),
                        ("released", string(looked(&look)?)),
                    ]))
                }
            }
        }
        name => return Err(BadRequest(format!("no function {name}"))),
    };
    Ok(outcome(result))
}

/// What a child of this process sees of the lock.
fn looked(command: &[String]) -> Result<String, BadRequest> {
    let [program, args @ ..] = command else {
        return Ok(String::new());
    };
    let done = Command::new(program).args(args).output();
    let done = done.map_err(|e| BadRequest(e.to_string()))?;
    Ok(String::from_utf8_lossy(&done.stdout).into_owned())
}
