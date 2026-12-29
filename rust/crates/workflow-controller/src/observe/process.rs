use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::conv::PyInt;

use crate::{
    job::{self, JobError, Processes},
    value::Value,
    worker,
};

use super::{as_str, get, Result};

/// Judges one Controller PID using its recorded identity.
pub fn controller_liveness(process: &Value, processes: &Processes) -> &'static str {
    let Some(pid) = worker::int_of(get(process, "pid")).filter(|pid| *pid > PyInt::from_u64(0))
    else {
        return worker::UNVERIFIABLE;
    };
    let current = processes.context();
    let same = |name, current: &Option<String>| {
        current
            .as_deref()
            .is_some_and(|s| as_str(get(process, name)) == Some(s))
    };
    let boot = get(process, "boot_id");
    if matches!(boot, Value::None) || current.boot_id.is_none() {
        return worker::UNVERIFIABLE;
    }
    if !same("boot_id", &current.boot_id) {
        return if same("hostname", &current.hostname) && same("machine_id", &current.machine_id) {
            worker::INACTIVE
        } else {
            worker::UNVERIFIABLE
        };
    }
    if !same("pid_namespace", &current.pid_namespace)
        || !worker::proc_numbers_own_namespace(processes.root())
    {
        return worker::UNVERIFIABLE;
    }
    let stat = match worker::read_stat(&processes.root().join(worker::int_text(&pid)).join("stat"))
    {
        Ok(Some(stat)) => stat,
        Ok(None) => return worker::INACTIVE,
        Err(_) => return worker::UNVERIFIABLE,
    };
    let ticks = match get(process, "start_ticks") {
        Value::Bool(flag) => Some(PyInt::from_u64(u64::from(*flag))),
        value => worker::int_of(value),
    };
    if ticks
        .as_ref()
        .is_some_and(|ticks| *ticks != stat.start_ticks)
    {
        return worker::INACTIVE;
    }
    match worker::is_running(processes.root(), &pid, &stat) {
        Ok(false) => worker::INACTIVE,
        Ok(true) if ticks.is_some() => worker::ACTIVE,
        _ => worker::UNVERIFIABLE,
    }
}

/// Judges the worker group when the record carries a worker.
pub fn worker_liveness(record: &Value, processes: &Processes) -> Result<Option<&'static str>> {
    let found = job::recorded_worker(record, processes).map_err(|error| match error {
        JobError::Raised(error) => error,
        // The look at a worker refuses nothing.
        error => WorkflowError::builtin("RuntimeError", error.to_string()),
    })?;
    Ok(found.map(|found| found.verdict))
}
