//! What a parity case cannot show of the supervisor lock: a Ctrl-C while it is waited for, how long it
//! is waited for, and that it ends with its Controller, which is a real process here.

mod processes;

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::json;
use workflow_controller::errors::ErrorKind;
use workflow_controller::job::{
    supervisor_lock, supervisor_probe, JobError, SUPERVISOR_ATTACHED, SUPERVISOR_LOCK_RETRY,
    SUPERVISOR_UNATTACHED, SUPERVISOR_UNKNOWN,
};
use workflow_controller::lock::{read_pid_namespace, INIT_PID_NAMESPACE};
use workflow_controller::value::Value;
use workflow_platform::process::Interrupts;

use processes::{wait_until, Proc, Scratch, LIMIT};

const SHIM: &str = env!("CARGO_BIN_EXE_workflow-controller-parity-shim");

/// Another Controller that holds the lock of `job-1`: until `held` is gone, or it is killed.
fn controller(root: &Path) -> Proc {
    let held = root.join("held");
    let script = "touch \"$1\"; n=0; while [ -e \"$1\" ] && [ $n -lt 1200 ]; do sleep 0.05; \
                  n=$((n+1)); done";
    let request = json!({"op": "jobsupervisor.call", "args": ["lock", {
        "runtime_root": root, "job_id": "job-1", "record": null, "nothing_done": "",
        "look": ["/bin/sh", "-c", script, "sh", held],
    }]});
    let mut child = Command::new(SHIM)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let child = Proc(child);
    stdin.write_all(request.to_string().as_bytes()).unwrap();
    drop(stdin);
    wait_until("the lock is held", || held.exists());
    child
}

fn lock(root: &Path, interrupts: &Interrupts) -> Result<(), JobError> {
    let lock = supervisor_lock(root, "job-1", &Value::None, "nothing was done", interrupts)?;
    assert_eq!(lock.path(), root.join("jobs/job-1/supervisor.lock"));
    Ok(())
}

fn record() -> Value {
    let id = ("job_id".to_owned(), Value::Str("job-1".to_owned()));
    Value::Dict([id].into_iter().collect())
}

#[test]
fn a_held_lock_is_tried_for_its_time_and_the_refusal_names_the_holder() {
    let root = Scratch::new();
    let other = controller(root.path());
    let holders = vec![i64::from(other.pid())];
    let probed = supervisor_probe(root.path(), &record()).unwrap();
    assert_eq!(probed, (SUPERVISOR_ATTACHED, holders));
    let started = Instant::now();
    let refused = lock(root.path(), &Interrupts::never());
    let waited = started.elapsed();
    assert!(
        waited >= SUPERVISOR_LOCK_RETRY && waited < LIMIT,
        "{waited:?}"
    );
    let Err(JobError::Refused(error)) = refused else {
        panic!("{refused:?}");
    };
    assert_eq!(error.kind, ErrorKind::LifecycleWorkerActiveError);
    assert!(error
        .to_string()
        .contains(&format!("(pid {})", other.pid())));
}

/// The child that a killed Controller leaves behind has no copy of the lock.
#[test]
fn the_lock_ends_with_its_controller() {
    let root = Scratch::new();
    drop(controller(root.path()));
    assert!(root.path().join("held").exists(), "the child still runs");
    // `/proc/locks` shows only the processes of its own namespace, so only the first one can say "none".
    let nobody = match read_pid_namespace().as_deref() == Some(INIT_PID_NAMESPACE) {
        true => SUPERVISOR_UNATTACHED,
        false => SUPERVISOR_UNKNOWN,
    };
    let probed = supervisor_probe(root.path(), &record()).unwrap();
    assert_eq!(probed, (nobody, vec![]));
    lock(root.path(), &Interrupts::never()).unwrap();
}

#[test]
fn a_lock_that_is_released_in_time_is_taken() {
    let root = Scratch::new();
    let _other = controller(root.path());
    let held = root.path().join("held");
    let release = thread::spawn(move || {
        thread::sleep(Duration::from_millis(150));
        fs::remove_file(held).unwrap();
    });
    lock(root.path(), &Interrupts::never()).unwrap();
    release.join().unwrap();
}

#[test]
fn a_ctrl_c_ends_the_wait() {
    let root = Scratch::new();
    let _other = controller(root.path());
    let ended = lock(root.path(), &Interrupts::at_checks(&[2]));
    assert!(matches!(ended, Err(JobError::Interrupted)), "{ended:?}");
}
