//! Which process a worker is: what is recorded at its start, and the `/proc` lines that this is
//! compared with later.
//!
//! Every function that reads `/proc` takes its root, so that a test can give a directory.

use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::pyargparse::os_args;
use workflow_core::pyfmt::conv::{py_int_from_str, PyInt};
use workflow_core::pyfmt::os::read_text;

use workflow_core::pyfmt::{is_digit, py_split_ws, py_strip};
use workflow_core::sys_access;

use crate::lock;
use crate::value::Value;

/// The root of the kernel's own `/proc`.
pub const PROC: &str = "/proc";

/// The names of [`ProcessContext`]'s fields in a record.
pub const CONTEXT_FIELDS: [&str; 4] = ["boot_id", "pid_namespace", "hostname", "machine_id"];

/// Where a process id means something. A field is `None` when it could not be read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProcessContext {
    pub boot_id: Option<String>,
    /// The pid namespace of this process.
    pub pid_namespace: Option<String>,
    pub hostname: Option<String>,
    pub machine_id: Option<String>,
}

impl ProcessContext {
    pub(super) fn items(&self) -> Vec<(String, Value)> {
        let fields = [
            &self.boot_id,
            &self.pid_namespace,
            &self.hostname,
            &self.machine_id,
        ];
        let value = |field: &Option<String>| field.clone().map_or(Value::None, Value::Str);
        std::iter::zip(CONTEXT_FIELDS, fields)
            .map(|(name, field)| (name.to_owned(), value(field)))
            .collect()
    }

    pub fn to_dict(&self) -> Value {
        Value::Dict(self.items())
    }
}

/// The context now.
pub fn read_process_context() -> ProcessContext {
    ProcessContext {
        boot_id: read_trimmed(Path::new("/proc/sys/kernel/random/boot_id")),
        pid_namespace: lock::read_pid_namespace(),
        hostname: sys_access::host_name()
            .ok()
            .and_then(|name| hostname(&name)),
        machine_id: machine_id(Path::new("/etc/machine-id")),
    }
}

/// The text of the host name; `None` for an empty one. A byte that is not UTF-8 is spelt as in the
/// paths of a record, but the rules of a path do not hold for a name.
fn hostname(name: &[u8]) -> Option<String> {
    let text = os_args::encode(OsStr::from_bytes(name));
    (!name.is_empty()).then(|| os_args::escaped(&text))
}

pub(crate) fn machine_id(path: &Path) -> Option<String> {
    read_trimmed(path).filter(|id| id != "uninitialized")
}

fn read_trimmed(path: &Path) -> Option<String> {
    let text = read_text(path).ok()?;
    Some(py_strip(&text).to_owned()).filter(|value| !value.is_empty())
}

/// What identifies a worker's process group. A field is `None` when it could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkerProcess {
    pub pid: i32,
    pub pgid: Option<i32>,
    /// When the process started, in clock ticks since the boot.
    pub start_ticks: Option<PyInt>,
    pub context: ProcessContext,
}

impl WorkerProcess {
    /// The `worker_process` of a job record.
    pub fn to_dict(&self) -> Value {
        let mut items = vec![
            ("pid".to_owned(), Value::int(self.pid.into())),
            (
                "pgid".to_owned(),
                self.pgid.map_or(Value::None, |id| Value::int(id.into())),
            ),
            (
                "start_ticks".to_owned(),
                self.start_ticks.as_ref().map_or(Value::None, int_value),
            ),
        ];
        items.extend(self.context.items());
        Value::Dict(items)
    }
}

/// The identity of `pid`, a child that has not been reaped yet.
pub fn capture_worker_process(proc_root: &Path, pid: i32) -> WorkerProcess {
    let start_ticks = proc_numbers_own_namespace(proc_root)
        .then(|| read_stat(&proc_root.join(pid.to_string()).join("stat")))
        .and_then(|stat| Some(stat.ok()??.start_ticks));
    WorkerProcess {
        pid,
        pgid: sys_access::group_of(pid).ok(),
        start_ticks,
        context: read_process_context(),
    }
}

/// Whether the recorded process still runs: `false` when it is gone, a zombie, or its id names
/// another process now; `None` when `/proc` cannot answer or does not number our own namespace, which never
/// means gone.
pub fn identity_alive(proc_root: &Path, pid: &Value, start_ticks: &Value) -> Option<bool> {
    let Some(pid) = int_of(pid).filter(|pid| *pid > PyInt::from_u64(0)) else {
        return Some(false);
    };
    if !proc_numbers_own_namespace(proc_root) {
        return None;
    }
    let stat = read_stat(&proc_root.join(int_text(&pid)).join("stat")).ok()?;
    Some(stat.is_some_and(|stat| {
        !stat.has_ended()
            && (matches!(start_ticks, Value::None) || int_value(&stat.start_ticks) == *start_ticks)
    }))
}

/// Whether the record names a process: by its number and its start time. A number alone can be anybody's
/// by now, so nothing is ended by it.
pub(crate) fn start_recorded(identity: &Value) -> bool {
    matches!(identity.get("start_ticks"), Some(Value::Int(_)))
}

/// `/proc` cannot answer: a listing or a read failed although the entry is there, or a line does
/// not parse. It never means that a process is gone.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct NoAnswer;

/// The fields of a `stat` line that the Controller uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProcStat {
    pub state: String,
    pub ppid: PyInt,
    pub pgrp: PyInt,
    pub session: PyInt,
    pub start_ticks: PyInt,
}

impl ProcStat {
    /// A zombie or a dead process (`x` on some kernels).
    pub fn has_ended(&self) -> bool {
        has_ended(&self.state)
    }
}

pub(crate) fn has_ended(state: &str) -> bool {
    matches!(state, "Z" | "X" | "x")
}

/// The fields are counted from the line's last `)`: the name in field 2 may hold blanks and
/// parentheses.
pub(crate) fn parse_stat(text: &str) -> Result<ProcStat, NoAnswer> {
    let (_, rest) = text.rsplit_once(')').ok_or(NoAnswer)?;
    let rest = py_split_ws(rest);
    if rest.len() < 20 {
        return Err(NoAnswer);
    }
    let int = |at: usize| py_int_from_str(rest[at]).map_err(|_| NoAnswer);
    Ok(ProcStat {
        state: rest[0].to_owned(),
        ppid: int(1)?,
        pgrp: int(2)?,
        session: int(3)?,
        start_ticks: int(19)?,
    })
}

/// `None` when the process is gone; any other failure is [`NoAnswer`]. The name in the line may be any
/// bytes.
pub(crate) fn read_stat(path: &Path) -> Result<Option<ProcStat>, NoAnswer> {
    match std::fs::read(path) {
        Ok(line) => parse_stat(&String::from_utf8_lossy(&line)).map(Some),
        Err(error) if is_vanished(&error) => Ok(None),
        Err(_) => Err(NoAnswer),
    }
}

/// `except (FileNotFoundError, ProcessLookupError)`: a process that ended before the open or
/// before the read.
pub(super) fn is_vanished(e: &io::Error) -> bool {
    const ENOENT: i32 = 2;
    const ESRCH: i32 = 3;
    matches!(e.raw_os_error(), Some(ENOENT | ESRCH))
}

/// Whether this `/proc` numbers processes as this process does: its `self` names our own id, and
/// `NSpid` there, which has our number in each namespace from that of this `/proc` to our own, has
/// only one. An old kernel has no such line.
pub(crate) fn proc_numbers_own_namespace(root: &Path) -> bool {
    let own = root.join("self");
    let names_us = std::fs::read_link(&own)
        .is_ok_and(|link| link.as_os_str() == std::process::id().to_string().as_str());
    let status = std::fs::read(own.join("status")).unwrap_or_default();
    let mut lines = status.split(|byte| *byte == b'\n');
    let numbers = lines.find_map(|line| line.strip_prefix(b"NSpid:"));
    let count = |line| String::from_utf8_lossy(line).split_whitespace().count();
    names_us && numbers.is_none_or(|line| count(line) == 1)
}

/// `os.listdir`, for names that `str.isdigit` accepts. The kernel writes ASCII digits only.
pub(crate) fn list_ids(directory: &Path) -> io::Result<Vec<String>> {
    let mut ids = Vec::new();
    for entry in std::fs::read_dir(directory)? {
        if let Ok(name) = entry?.file_name().into_string() {
            if !name.is_empty() && name.chars().all(is_digit) {
                ids.push(name);
            }
        }
    }
    Ok(ids)
}

/// The number of an `int`. A `bool` is not one here.
pub(crate) fn int_of(value: &Value) -> Option<PyInt> {
    let Value::Int(text) = value else {
        return None;
    };
    let digits = text.strip_prefix('-');
    Some(PyInt {
        neg: digits.is_some(),
        digits: digits.unwrap_or(text).to_owned(),
    })
}

pub(crate) fn int_text(n: &PyInt) -> String {
    format!("{}{}", if n.neg { "-" } else { "" }, n.digits)
}

pub(crate) fn int_value(n: &PyInt) -> Value {
    Value::Int(int_text(n))
}

/// The C `int` that `os` functions take, or their `OverflowError`.
pub(crate) fn c_int(n: &PyInt) -> Result<i32, WorkflowError> {
    let small = n.to_i64().and_then(|n| i32::try_from(n).ok());
    small.ok_or_else(|| {
        WorkflowError::builtin("OverflowError", "Python int too large to convert to C int")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_proc_of_an_outer_namespace_is_known_by_its_second_number() {
        let own = std::process::id().to_string();
        let root = std::env::temp_dir().join(format!("wc-c38-self-{own}"));
        std::fs::create_dir_all(root.join(&own)).unwrap();
        let numbers_own = |status: &str| {
            std::fs::write(root.join(&own).join("status"), status).unwrap();
            proc_numbers_own_namespace(&root)
        };
        assert!(!numbers_own("")); // Without `self`.
        std::os::unix::fs::symlink(&own, root.join("self")).unwrap();
        let answers = [
            "Name:\tx\n",
            &format!("NSpid:\t{own}\n"),
            &format!("Pid:\t{own}\nNSpid:\t{own}\t{own}\n"),
        ]
        .map(numbers_own);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(answers, [true, true, false]);
        assert!(proc_numbers_own_namespace(Path::new(PROC)));
    }

    #[test]
    fn the_name_of_a_process_may_be_any_bytes() {
        let path = std::env::temp_dir().join(format!("wc-c45-stat-{}", std::process::id()));
        let zeros = "0 ".repeat(15);
        let line = [b"7 (ab) \xff\xe9) S 1 2 3 ", zeros.as_bytes(), b"44 0\n"].concat();
        std::fs::write(&path, line).unwrap();
        let stat = read_stat(&path);
        std::fs::remove_file(&path).unwrap();
        let stat = stat.ok().flatten().unwrap();
        assert_eq!(
            (stat.state.as_str(), int_text(&stat.ppid)),
            ("S", "1".to_owned())
        );
        assert_eq!(int_text(&stat.start_ticks), "44");
    }

    #[test]
    fn only_these_errors_mean_that_the_process_is_gone() {
        for (errno, vanished) in [(2, true), (3, true), (13, false), (20, false), (5, false)] {
            assert_eq!(
                is_vanished(&io::Error::from_raw_os_error(errno)),
                vanished,
                "{errno}"
            );
        }
        assert!(!is_vanished(&io::Error::other("no errno")));
    }

    #[test]
    fn an_empty_host_name_is_none() {
        assert_eq!(hostname(b"a b"), Some("a b".to_owned()));
        assert_eq!(hostname(b""), None);
        assert_eq!(hostname(b"a//b\xffc/"), Some("a//b\\udcffc/".to_owned()));
    }
}
